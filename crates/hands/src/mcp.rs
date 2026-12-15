//! A minimal MCP client: newline-delimited JSON-RPC 2.0 over a byte stream
//! (a child's stdio, or an in-memory duplex in tests).
//!
//! Requests are matched to responses by `id`, so several calls can be in
//! flight on one connection. Each call has its own timeout. Server
//! notifications and server-to-client requests are ignored.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::error::DriverError;

/// Per-call timeout unless [`McpClient::with_timeout`] says otherwise.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// The MCP revision we speak (the "legacy" initialize flow cua-driver accepts).
pub const PROTOCOL_VERSION: &str = "2025-06-18";

type Reply = Result<Value, DriverError>;
/// In-flight requests by id; `None` once the connection has closed.
type Pending = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Reply>>>>>;
type Writer = Box<dyn AsyncWrite + Unpin + Send>;

pub struct McpClient {
    writer: tokio::sync::Mutex<Writer>,
    pending: Pending,
    next_id: AtomicU64,
    timeout: Duration,
    server_info: Value,
    reader: JoinHandle<()>,
    stderr: Option<JoinHandle<()>>,
    /// Kept so the child lives (and is killed) with the client.
    _child: Option<Child>,
}

/// Turns one JSON-RPC response object into its `result`, or a
/// [`DriverError::Protocol`] for a JSON-RPC `error`.
pub fn rpc_result(response: &Value) -> Result<Value, DriverError> {
    if let Some(err) = response.get("error").filter(|e| !e.is_null()) {
        let code = err.get("code").map(Value::to_string).unwrap_or_default();
        let message = err.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(DriverError::Protocol(format!(
            "json-rpc error {code}: {message}"
        )));
    }
    response
        .get("result")
        .cloned()
        .ok_or_else(|| DriverError::Protocol("response has neither result nor error".into()))
}

fn lock(p: &Pending) -> std::sync::MutexGuard<'_, Option<HashMap<u64, oneshot::Sender<Reply>>>> {
    p.lock().unwrap_or_else(|e| e.into_inner())
}

fn closed() -> DriverError {
    DriverError::Io("mcp connection closed".into())
}

async fn read_loop(reader: impl AsyncRead + Unpin, pending: Pending) {
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        // Server notifications and server->client requests carry `method`.
        if msg.get("method").is_some() {
            continue;
        }
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            continue;
        };
        let waiter = lock(&pending).as_mut().and_then(|m| m.remove(&id));
        if let Some(tx) = waiter {
            // The caller may have timed out and gone; that is fine.
            let _ = tx.send(rpc_result(&msg));
        }
    }
    if let Some(waiters) = lock(&pending).take() {
        for (_, tx) in waiters {
            let _ = tx.send(Err(closed()));
        }
    }
}

impl McpClient {
    /// Spawn `program args…` with `env` added to ours, speak MCP over its
    /// stdio, and drain (never parse) its stderr. The child is killed when the
    /// client is dropped.
    pub async fn spawn<A: AsRef<OsStr>>(
        program: &Path,
        args: impl IntoIterator<Item = A>,
        env: &[(&str, &str)],
    ) -> Result<Self, DriverError> {
        let mut child = Command::new(program)
            .args(args)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| DriverError::Io(format!("spawn {}: {e}", program.display())))?;
        let stdin = child.stdin.take().ok_or_else(closed)?;
        let stdout = child.stdout.take().ok_or_else(closed)?;
        let stderr = child.stderr.take().map(|err| {
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(_)) = lines.next_line().await {}
            })
        });
        let mut client = Self::connect(stdout, stdin).await?;
        client.stderr = stderr;
        client._child = Some(child);
        Ok(client)
    }

    /// Speak MCP over an existing stream pair and run the `initialize` handshake.
    pub async fn connect(
        reader: impl AsyncRead + Unpin + Send + 'static,
        writer: impl AsyncWrite + Unpin + Send + 'static,
    ) -> Result<Self, DriverError> {
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let reader = tokio::spawn(read_loop(reader, pending.clone()));
        let mut client = Self {
            writer: tokio::sync::Mutex::new(Box::new(writer)),
            pending,
            next_id: AtomicU64::new(1),
            timeout: DEFAULT_TIMEOUT,
            server_info: Value::Null,
            reader,
            stderr: None,
            _child: None,
        };
        let init = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "wingsuit", "version": env!("CARGO_PKG_VERSION")},
                }),
            )
            .await?;
        client.server_info = init.get("serverInfo").cloned().unwrap_or(Value::Null);
        client
            .send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await?;
        Ok(client)
    }

    /// Use `timeout` for every later call instead of [`DEFAULT_TIMEOUT`].
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// `serverInfo` from the `initialize` reply (`{name, version}`).
    pub fn server_info(&self) -> &Value {
        &self.server_info
    }

    /// `tools/call`. Returns the raw MCP result (`content`, `structuredContent`,
    /// `isError`); interpreting tool-level errors is the caller's job.
    pub async fn call_tool(&self, name: &str, args: Value) -> Result<Value, DriverError> {
        self.request("tools/call", json!({"name": name, "arguments": args}))
            .await
    }

    pub async fn list_tools(&self) -> Result<Vec<Value>, DriverError> {
        let result = self.request("tools/list", json!({})).await?;
        result
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| DriverError::Protocol("tools/list without tools".into()))
    }

    /// One JSON-RPC request; waits for the response with the same id.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, DriverError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.pending)
            .as_mut()
            .ok_or_else(closed)?
            .insert(id, tx);
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let exchange = async {
            self.send(&msg).await?;
            rx.await.unwrap_or_else(|_| Err(closed()))
        };
        let outcome = tokio::time::timeout(self.timeout, exchange).await;
        if !matches!(outcome, Ok(Ok(_)))
            && let Some(m) = lock(&self.pending).as_mut()
        {
            m.remove(&id);
        }
        outcome.unwrap_or(Err(DriverError::Timeout))
    }

    async fn send(&self, msg: &Value) -> Result<(), DriverError> {
        let mut line = serde_json::to_vec(msg).map_err(|e| DriverError::Protocol(e.to_string()))?;
        line.push(b'\n');
        let mut w = self.writer.lock().await;
        w.write_all(&line)
            .await
            .map_err(|e| DriverError::Io(format!("mcp write: {e}")))?;
        w.flush()
            .await
            .map_err(|e| DriverError::Io(format!("mcp flush: {e}")))
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.reader.abort();
        if let Some(t) = &self.stderr {
            t.abort();
        }
    }
}
