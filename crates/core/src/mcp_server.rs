//! `wingsuit mcp`: the pilot as an MCP server over stdio, for other agents such as Claude Code.
//!
//! Newline-delimited JSON-RPC 2.0, one message per line. Tasks come in as typed text and run
//! through the same pilot, so the commit thresholds, risk rules and confirm countdowns apply
//! exactly as they do for the user's voice.
//!
//! **Where tasks run.** Before each `do_task` the server checks whether Wingsuit.app's core
//! answers on `core.sock` (at startup it only looks, and says so in the log). If it does, the
//! server relays through it as an agent client ([`crate::relay`]): the user's overlay shows the
//! task, and the user's Stop and Esc Esc stop it. A relay with nothing out is let go after
//! [`RELAY_IDLE`], so idle servers never hold the app's agent slots. Otherwise the server runs
//! its own headless core, started on first need, which has no shell to show a countdown, so
//! the pilot refuses every risky step there ("Open Wingsuit to confirm …").
//!
//! **Privacy.** Through the app, `status` shows only this server's own tasks and each agent's
//! state: never what the user said, typed or dictated, the user's own steps, or window titles.
//!
//! **One task, one id.** Each `do_task` gets a task id, and its `dry_run` travels with its text
//! in the same message, so it applies to that task only. A waiting call waits for its own id
//! and returns only its own outcomes.
//!
//! **stdout carries only JSON-RPC.** The server writes replies and nothing else to its
//! writer; logs go through `tracing`, which the binary points at stderr.
//!
//! Three tools:
//! - `do_task {text, wait = true, dry_run = false}` runs the text as a task and, with `wait`,
//!   returns when it is done (or `wait_timeout` passes) with the outcome of each of its steps.
//!   Without `wait` it returns `{accepted: true, task_id}` at once.
//! - `status {}` is what the pilot is doing right now, as far as this server may see.
//! - `stop {agent?}` is the Stop button: every agent, or the named one.
//!
//! `tools/call` requests run concurrently, so `stop` and `status` are answered while a
//! `do_task` is still waiting. `notifications/cancelled` for a waiting `do_task` stops its task
//! and suppresses its reply. Closing the input ends the server: requests still running are
//! dropped, the server's own core shuts down, the relay hangs up (so the app's core cancels
//! what it still had from us), and nothing is clicked afterwards.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{OnceCell, mpsc};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{
    AgentSummary, OutcomeLine, ShellMsg, StatusReport, TaskLine, TaskOverrides,
};

use crate::config::Config;
use crate::convert;
use crate::link::Inbound;
use crate::relay::{self, Relay};
use crate::runtime::{EarsChoice, RunOpts, Runtime};
use crate::{paths, server};

/// The MCP revision this server speaks: the same one the driver's MCP client speaks
/// (`docs/reference/cua-driver-mcp.md`), so both sides of Wingsuit move together.
pub use wingsuit_hands::mcp::PROTOCOL_VERSION;
/// Older versions a client may ask for: the three tools mean the same in all of them.
const ALSO_SUPPORTED: [&str; 2] = ["2025-03-26", "2024-11-05"];
/// How long `do_task` waits for its task.
pub const WAIT_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a relay with nothing out is kept before it is let go.
pub const RELAY_IDLE: Duration = Duration::from_secs(30);

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

#[derive(Debug, Clone, PartialEq)]
pub struct McpOptions {
    /// How long a waiting `do_task` gives its task.
    pub wait_timeout: Duration,
    /// The app's core socket. Before each `do_task`, a core answering there takes the task.
    /// `None` never relays (tests).
    pub core_socket: Option<PathBuf>,
    /// How long a relay with nothing out is kept.
    pub relay_idle: Duration,
}

/// [`WAIT_TIMEOUT`], [`RELAY_IDLE`], and no relay.
impl Default for McpOptions {
    fn default() -> Self {
        Self {
            wait_timeout: WAIT_TIMEOUT,
            core_socket: None,
            relay_idle: RELAY_IDLE,
        }
    }
}

/// Serves MCP on this process's stdin and stdout until stdin closes. Tasks go through the
/// running app's core when it answers on the default socket; otherwise through a headless
/// core of our own (real driver, no ears), started when it is first needed.
pub async fn serve_stdio(cfg: Config) -> Result<()> {
    let options = McpOptions {
        core_socket: Some(paths::socket_path()),
        ..McpOptions::default()
    };
    serve_on(
        tokio::io::stdin(),
        tokio::io::stdout(),
        Own::Start(Box::new(cfg)),
        options,
    )
    .await
}

/// [`serve_with`] with the default options.
pub async fn serve<R, W>(reader: R, writer: W, runtime: Runtime) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_with(reader, writer, runtime, McpOptions::default()).await
}

/// Serves MCP on `reader` and `writer` until the reader ends, then shuts `runtime` down.
/// `runtime` is the server's own core: it runs the tasks whenever no app core answers on
/// `options.core_socket`.
pub async fn serve_with<R, W>(
    reader: R,
    writer: W,
    runtime: Runtime,
    options: McpOptions,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_on(reader, writer, Own::Ready(runtime), options).await
}

/// The server's own core: given, or started on first use.
enum Own {
    Ready(Runtime),
    Start(Box<Config>),
}

async fn serve_on<R, W>(reader: R, writer: W, own: Own, options: McpOptions) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (own, start) = match own {
        Own::Ready(rt) => (OnceCell::new_with(Some(rt)), None),
        Own::Start(cfg) => (OnceCell::new(), Some(*cfg)),
    };
    let server = Arc::new(Server {
        own,
        start,
        relay: tokio::sync::Mutex::new(None),
        core_socket: options.core_socket,
        wait_timeout: options.wait_timeout,
        relay_idle: options.relay_idle,
        calls: Mutex::new(HashMap::new()),
        earlier: Mutex::new(Vec::new()),
        next_task: AtomicU64::new(0),
    });
    // At startup: only look. The relay (or our own core) is made when a task needs it.
    if let Some(path) = &server.core_socket {
        if server::core_running(path).await {
            tracing::info!("Wingsuit is running: tasks will go through it");
        } else {
            tracing::info!("Wingsuit is not running: tasks run headless, risky steps refused");
        }
    }
    let reaper = server
        .core_socket
        .is_some()
        .then(|| tokio::spawn(release_idle(Arc::downgrade(&server))));
    let (out, lines) = mpsc::unbounded_channel::<String>();
    let mut writer_task = tokio::spawn(write_lines(writer, lines));
    let mut input = BufReader::new(reader);
    let mut calls: JoinSet<()> = JoinSet::new();
    let mut buf = Vec::new();
    let mut result: Result<()> = Ok(());

    let mut client_gone = false;
    loop {
        // `buf` keeps a partial line across wake-ups; it is cleared once a line is handled.
        tokio::select! {
            read = input.read_until(b'\n', &mut buf) => match read {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => {
                    result = Err(e).context("reading the client's input");
                    break;
                }
            },
            // The client is gone: nothing more can be said to it.
            _ = &mut writer_task => {
                client_gone = true;
                break;
            }
            Some(done) = calls.join_next(), if !calls.is_empty() => {
                if let Err(e) = done && e.is_panic() {
                    tracing::error!("a tool call panicked: {e}");
                }
                continue;
            }
        }
        let text = String::from_utf8_lossy(&buf).into_owned();
        buf.clear();
        let line = text.trim();
        if line.is_empty() {
            continue;
        }
        match parse(line) {
            Parsed::Reply(reply) => {
                let _ = out.send(reply);
            }
            Parsed::Ignore => {}
            Parsed::Cancelled { request } => server.cancel_call(&request),
            Parsed::Call { id, name, args } => {
                let key = id.to_string();
                let cancel = server.track_call(&key);
                let (server, out) = (server.clone(), out.clone());
                calls.spawn(async move {
                    let answer = server.call_tool(&name, args, &cancel).await;
                    server.untrack_call(&key, &cancel);
                    // A cancelled call gets no reply.
                    let reply = match answer {
                        None => return,
                        Some(Ok(result)) => success(&id, result),
                        Some(Err(rpc)) => failure(&id, rpc.code, &rpc.message),
                    };
                    let _ = out.send(reply);
                });
            }
            Parsed::Request { id, method, params } => {
                let reply = match server.request(&method, &params) {
                    Ok(result) => success(&id, result),
                    Err(rpc) => failure(&id, rpc.code, &rpc.message),
                };
                let _ = out.send(reply);
            }
        }
    }

    // End of input: what is still running is dropped, what was answered is flushed.
    if let Some(reaper) = reaper {
        reaper.abort();
        let _ = reaper.await;
    }
    calls.abort_all();
    while calls.join_next().await.is_some() {}
    drop(out);
    if !client_gone {
        let _ = writer_task.await;
    }
    match Arc::try_unwrap(server) {
        Ok(server) => {
            // The relay hangs up with the server: the app's core cancels what is left of ours.
            let Server { own, relay, .. } = server;
            drop(relay);
            if let Some(rt) = own.into_inner() {
                rt.shutdown().await;
            }
        }
        Err(_) => {
            tracing::warn!("the MCP server is still referenced; the runtime was not shut down")
        }
    }
    result
}

/// Lets go of the relay once it has had nothing out for the server's `relay_idle`, until the
/// server is gone.
async fn release_idle(server: std::sync::Weak<Server>) {
    let tick = match server.upgrade() {
        Some(s) => (s.relay_idle / 4).clamp(Duration::from_millis(10), Duration::from_secs(1)),
        None => return,
    };
    loop {
        tokio::time::sleep(tick).await;
        let Some(server) = server.upgrade() else {
            return;
        };
        server.release_if_idle().await;
    }
}

/// Writes each line to `writer`, flushed, until the senders are gone or a write fails.
async fn write_lines<W: AsyncWrite + Unpin>(
    mut writer: W,
    mut lines: mpsc::UnboundedReceiver<String>,
) {
    while let Some(mut line) = lines.recv().await {
        line.push('\n');
        if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
            return;
        }
    }
    let _ = writer.shutdown().await;
}

// ---------------------------------------------------------------- JSON-RPC

/// What one input line is.
enum Parsed {
    /// Answer with this line now (a parse error or an invalid request).
    Reply(String),
    /// Nothing to answer: a notification, or a response to a request we never made.
    Ignore,
    /// `notifications/cancelled`: the client gave up on request `request` (its id as JSON).
    Cancelled { request: String },
    /// A request with a quick answer.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// `tools/call`: runs on its own task.
    Call {
        id: Value,
        name: String,
        args: Value,
    },
}

struct RpcError {
    code: i64,
    message: String,
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

fn parse(line: &str) -> Parsed {
    let value: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            let excerpt: String = line.chars().take(60).collect();
            tracing::warn!("input line is not valid JSON ({e}): {excerpt}");
            return Parsed::Reply(failure(
                &Value::Null,
                PARSE_ERROR,
                &format!("parse error: {e}"),
            ));
        }
    };
    let Some(obj) = value.as_object() else {
        tracing::warn!("input line is not a JSON-RPC message");
        return Parsed::Reply(failure(
            &Value::Null,
            INVALID_REQUEST,
            "invalid request: expected a JSON object (batches are not supported)",
        ));
    };
    let id = obj.get("id").filter(|id| !id.is_null()).cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // A response to something we never sent is ignorable; anything else is not a request.
        if id.is_some() && (obj.contains_key("result") || obj.contains_key("error")) {
            return Parsed::Ignore;
        }
        tracing::warn!("input line has no method");
        return Parsed::Reply(failure(
            &id.unwrap_or(Value::Null),
            INVALID_REQUEST,
            "invalid request: missing method",
        ));
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    let Some(id) = id else {
        // Notifications (`notifications/initialized`, `notifications/cancelled`, ...) get no
        // answer.
        tracing::debug!("notification {method}");
        if method == "notifications/cancelled"
            && let Some(request) = params.get("requestId").filter(|r| !r.is_null())
        {
            return Parsed::Cancelled {
                request: request.to_string(),
            };
        }
        return Parsed::Ignore;
    };
    if method == "tools/call" {
        let name = params.get("name").and_then(Value::as_str);
        return match name {
            Some(name) => Parsed::Call {
                id,
                name: name.to_string(),
                args: params.get("arguments").cloned().unwrap_or(Value::Null),
            },
            None => Parsed::Reply(failure(&id, INVALID_PARAMS, "tools/call needs a tool name")),
        };
    }
    Parsed::Request {
        id,
        method: method.to_string(),
        params,
    }
}

fn success(id: &Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

fn failure(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

// ---------------------------------------------------------------- the server

struct Server {
    /// The server's own core, for when the app is not running.
    own: OnceCell<Runtime>,
    /// How to start `own` on first use (`None` when it was given).
    start: Option<Config>,
    /// The link to the app's core while it answers, and when it last had something out.
    relay: tokio::sync::Mutex<Option<Held>>,
    core_socket: Option<PathBuf>,
    wait_timeout: Duration,
    relay_idle: Duration,
    /// Calls in flight, by request id (as JSON): cancelling one tells its call.
    calls: Mutex<HashMap<String, CancellationToken>>,
    /// Tasks that finished on relays since let go: a new relay is a new client, and the core
    /// shows a client only its own tasks. The last [`relay::FINISHED_KEPT`], oldest first.
    earlier: Mutex<Vec<TaskLine>>,
    /// Ids of tasks sent through relays so far.
    next_task: AtomicU64,
}

/// The relay, and when it was last in use.
struct Held {
    relay: Arc<Relay>,
    used: Instant,
}

/// Where tasks run.
enum Backend<'a> {
    /// The server's own headless core.
    Own(&'a Runtime),
    /// The running app's core.
    Relay(Arc<Relay>),
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Server {
    /// The app's core when it answers, else the server's own.
    async fn backend(&self) -> Result<Backend<'_>, String> {
        if let Some(relay) = self.relay().await? {
            return Ok(Backend::Relay(relay));
        }
        self.own().await.map(Backend::Own)
    }

    /// The link to the app's core: kept while it lives, otherwise made when a core answers.
    async fn relay(&self) -> Result<Option<Arc<Relay>>, String> {
        let Some(path) = &self.core_socket else {
            return Ok(None);
        };
        let mut slot = self.relay.lock().await;
        if let Some(held) = slot.as_mut().filter(|h| h.relay.is_alive()) {
            held.used = Instant::now();
            return Ok(Some(held.relay.clone()));
        }
        if let Some(gone) = slot.take() {
            self.retire(&gone);
        }
        if !server::core_running(path).await {
            return Ok(None);
        }
        // A core is running: it takes the task, or nobody does. Acting on our own here would
        // bypass the user's overlay and Stop.
        let relay = Relay::connect(path)
            .await
            .map_err(|e| format!("Wingsuit is running but did not take the task: {e}"))?;
        let relay = Arc::new(relay);
        *slot = Some(Held {
            relay: relay.clone(),
            used: Instant::now(),
        });
        Ok(Some(relay))
    }

    /// Lets go of the relay once nothing has used it for `relay_idle`: no call holds it, no
    /// task is out on it, and no status is awaited. Hanging up then cancels nothing.
    async fn release_if_idle(&self) {
        let mut slot = self.relay.lock().await;
        let Some(held) = slot.as_mut() else {
            return;
        };
        // Calls take their copy under this lock, so the count is exact here.
        let in_use = Arc::strong_count(&held.relay) > 1 || !held.relay.is_idle();
        if in_use {
            held.used = Instant::now();
        } else if (!held.relay.is_alive() || held.used.elapsed() >= self.relay_idle)
            && let Some(gone) = slot.take()
        {
            self.retire(&gone);
        }
    }

    /// Keeps a relay's finished tasks before it is let go, whether idle or dead.
    fn retire(&self, held: &Held) {
        let mut earlier = lock(&self.earlier);
        earlier.extend(held.relay.finished());
        let extra = earlier.len().saturating_sub(relay::FINISHED_KEPT);
        earlier.drain(..extra);
    }

    /// The next id for a task sent through a relay. Numbered here, not per relay, so ids
    /// never repeat across the relays this server makes (own-core ids are `local-N`).
    fn relay_task_id(&self) -> String {
        format!("t{}", self.next_task.fetch_add(1, Ordering::SeqCst) + 1)
    }

    /// The server's own core, started on first use.
    async fn own(&self) -> Result<&Runtime, String> {
        self.own
            .get_or_try_init(|| async {
                let cfg = self
                    .start
                    .clone()
                    .ok_or_else(|| "no runtime to start".to_string())?;
                Runtime::start(
                    cfg,
                    RunOpts {
                        socket: None,
                        ears: EarsChoice::Off,
                        // No shell will ever show this core's countdowns.
                        headless: true,
                        ..RunOpts::default()
                    },
                )
                .await
                .map_err(|e| format!("starting Wingsuit: {e:#}"))
            })
            .await
    }

    fn track_call(&self, key: &str) -> CancellationToken {
        let token = CancellationToken::new();
        lock(&self.calls).insert(key.to_string(), token.clone());
        token
    }

    fn untrack_call(&self, key: &str, token: &CancellationToken) {
        let mut calls = lock(&self.calls);
        // The id may have been reused by a newer call: remove only our own entry.
        if calls.get(key).is_some_and(|t| t == token) {
            calls.remove(key);
        }
    }

    /// The client cancelled request `key`: its call stops its task and sends no reply.
    fn cancel_call(&self, key: &str) {
        if let Some(token) = lock(&self.calls).get(key) {
            token.cancel();
        }
    }

    /// Everything but `tools/call`.
    fn request(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str);
                let version = asked
                    .filter(|v| *v == PROTOCOL_VERSION || ALSO_SUPPORTED.contains(v))
                    .unwrap_or(PROTOCOL_VERSION);
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "wingsuit", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "Wingsuit is a voice pilot for macOS. do_task runs a request like \"click reply\" in the user's apps without taking focus. With Wingsuit open, the user sees each step and can stop it; risky steps (send, delete, pay, post) wait for the user's confirm, and are refused while Wingsuit is not open.",
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tool_list()})),
            other => Err(RpcError::new(
                METHOD_NOT_FOUND,
                format!("method not found: {other}"),
            )),
        }
    }

    /// `Err` is a protocol error (an unknown tool); a failing call is an `isError` result.
    /// `None`: the call was cancelled and gets no reply.
    async fn call_tool(
        &self,
        name: &str,
        args: Value,
        cancel: &CancellationToken,
    ) -> Option<Result<Value, RpcError>> {
        // Arguments are an object, or absent.
        let args = if args.is_null() { json!({}) } else { args };
        let outcome = match name {
            "do_task" => self.do_task(args, cancel).await?,
            "status" => tokio::select! {
                r = self.status() => r,
                () = cancel.cancelled() => return None,
            },
            "stop" => self.stop(args).await,
            other => {
                return Some(Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("unknown tool: {other}"),
                )));
            }
        };
        Some(Ok(match outcome {
            Ok(Reply { value, is_error }) => tool_result(&value.to_string(), is_error),
            Err(message) => tool_result(&message, true),
        }))
    }

    /// Submits the task with its own id and settings, then (with `wait`) waits for that id.
    /// `None` when cancelled: the task is cancelled too, after its submission, never before.
    async fn do_task(
        &self,
        args: Value,
        cancel: &CancellationToken,
    ) -> Option<Result<Reply, String>> {
        #[derive(Deserialize)]
        struct Args {
            text: String,
            #[serde(default = "yes")]
            wait: bool,
            #[serde(default)]
            dry_run: bool,
        }
        let Args {
            text,
            wait,
            dry_run,
        } = match serde_json::from_value(args) {
            Ok(a) => a,
            Err(e) => return Some(Err(format!("invalid arguments for do_task: {e}"))),
        };
        if text.trim().is_empty() {
            return Some(Err("invalid arguments for do_task: text is empty".into()));
        }
        let overrides = TaskOverrides {
            dry_run: Some(dry_run),
            ..Default::default()
        };
        let backend = tokio::select! {
            b = self.backend() => b,
            () = cancel.cancelled() => return None,
        };
        let backend = match backend {
            Ok(b) => b,
            Err(e) => return Some(Err(e)),
        };
        if cancel.is_cancelled() {
            return None;
        }
        let limit = self.wait_timeout;
        match backend {
            Backend::Own(rt) => {
                let id = rt.task_id();
                rt.submit_as(&id, &text, overrides).await;
                if !wait {
                    return Some(Ok(accepted(&id)));
                }
                let report = tokio::select! {
                    r = rt.wait_task(&id, limit) => r,
                    () = cancel.cancelled() => {
                        rt.cancel_task(&id).await;
                        return None;
                    }
                };
                let agents = convert::agent_summaries(&rt.pilot().status.borrow());
                let outcomes = convert::outcome_lines(&report.outcomes);
                Some(Ok(task_reply(
                    &outcomes,
                    json!(agents),
                    report.finished,
                    None,
                )))
            }
            Backend::Relay(relay) => {
                let ticket = match relay.submit_as(&self.relay_task_id(), &text, overrides) {
                    Ok(t) => t,
                    Err(e) => return Some(Err(e.to_string())),
                };
                if !wait {
                    return Some(Ok(accepted(&ticket.id)));
                }
                let report = tokio::select! {
                    r = relay.wait_task(&ticket, limit) => r,
                    () = cancel.cancelled() => {
                        relay.cancel_task(&ticket.id).await;
                        return None;
                    }
                };
                let gone = (!report.finished && !relay.is_alive())
                    .then_some("Wingsuit closed before the task finished");
                Some(Ok(task_reply(
                    &report.outcomes,
                    agent_states_json(&report.agents),
                    report.finished,
                    gone,
                )))
            }
        }
    }

    async fn status(&self) -> Result<Reply, String> {
        Ok(Reply::ok(match self.backend().await? {
            // Our own core only ever ran our text: the full view.
            Backend::Own(rt) => {
                let mut report = convert::status_report(&rt.pilot().status.borrow());
                self.with_earlier(&mut report);
                status_json(&report)
            }
            // The app's core: only our own tasks, and each agent's state.
            Backend::Relay(relay) => {
                let mut report = relay.status().await.map_err(|e| e.to_string())?;
                self.with_earlier(&mut report);
                private_status_json(&report)
            }
        }))
    }

    /// Puts the tasks that finished on earlier relays before the report's own.
    fn with_earlier(&self, report: &mut StatusReport) {
        let earlier = lock(&self.earlier);
        let mut tasks: Vec<TaskLine> = earlier
            .iter()
            .filter(|e| !report.tasks.iter().any(|t| t.task == e.task))
            .cloned()
            .collect();
        tasks.append(&mut report.tasks);
        report.tasks = tasks;
    }

    /// The Stop button, everywhere our tasks may run: the app's core and our own.
    async fn stop(&self, args: Value) -> Result<Reply, String> {
        #[derive(Deserialize)]
        struct Args {
            agent: Option<String>,
        }
        let Args { agent } =
            serde_json::from_value(args).map_err(|e| format!("invalid arguments for stop: {e}"))?;
        let named = agent.clone();
        let relay = self.relay().await;
        if let Ok(Some(relay)) = &relay {
            relay.stop(agent.clone()).await;
        }
        if let Some(rt) = self.own.get() {
            // The same event the shell's Stop button sends.
            rt.push_shell(Inbound::Msg(ShellMsg::UiStop {
                agent,
                t_ns: now_ns(),
            }))
            .await;
        } else {
            // Nowhere to stop anything: say why when the app's core could not be reached.
            relay?;
        }
        Ok(Reply::ok(
            json!({"stopping": named.as_deref().unwrap_or("all")}),
        ))
    }
}

fn yes() -> bool {
    true
}

/// A tool's answer: the JSON that goes in its text block.
struct Reply {
    value: Value,
    is_error: bool,
}

impl Reply {
    fn ok(value: Value) -> Self {
        Self {
            value,
            is_error: false,
        }
    }
}

fn tool_result(text: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

// ---------------------------------------------------------------- views

/// `wait: false`: the task is in, and this is its id. Its outcomes come with `status`.
fn accepted(id: &str) -> Reply {
    Reply::ok(json!({"accepted": true, "task_id": id}))
}

/// `{outcomes, agents}` for one task: its own steps, in the `do --json` shape, and the agents
/// (their cards from our own core; only their states from the app's), with `answer` when a
/// step answered a question. Not finished:
/// `timed_out`, or `error` when the app went away.
fn task_reply(
    outcomes: &[OutcomeLine],
    agents: Value,
    finished: bool,
    gone: Option<&str>,
) -> Reply {
    let mut value = json!({
        "outcomes": outcomes.iter().map(convert::outcome_value).collect::<Vec<_>>(),
        "agents": agents,
    });
    // A question's answer, on its own: what the caller asked for.
    let answers: Vec<&str> = outcomes
        .iter()
        .filter_map(|o| o.answer.as_deref())
        .collect();
    if !answers.is_empty() {
        value["answer"] = json!(answers.join("\n"));
    }
    if !finished {
        match gone {
            Some(why) => value["error"] = json!(why),
            None => value["timed_out"] = json!(true),
        }
    }
    Reply {
        value,
        is_error: !finished,
    }
}

/// Our own core's status as the `status` tool prints it: everything, since it only ever ran
/// our text.
fn status_json(s: &StatusReport) -> Value {
    json!({
        "busy": s.busy,
        "you_said": s.you_said,
        "agents": s.agents,
        "outcomes": s.outcomes.iter().map(convert::outcome_value).collect::<Vec<_>>(),
        "tasks": tasks_json(s),
    })
}

/// The app's status as the `status` tool prints it: busy, each agent's state, and our own
/// tasks. Nothing of the user's.
fn private_status_json(s: &StatusReport) -> Value {
    json!({
        "busy": s.busy,
        "agents": agent_states_json(&s.agents),
        "tasks": tasks_json(s),
    })
}

/// `[{name, state}]`.
fn agent_states_json(agents: &[AgentSummary]) -> Value {
    agents
        .iter()
        .map(|a| json!({"name": a.name, "state": a.state}))
        .collect()
}

/// `[{task_id, state, outcomes}]`.
fn tasks_json(s: &StatusReport) -> Value {
    s.tasks
        .iter()
        .map(|t| {
            json!({
                "task_id": t.task,
                "state": t.state,
                "outcomes": t.outcomes.iter().map(convert::outcome_value).collect::<Vec<_>>(),
            })
        })
        .collect()
}

// ---------------------------------------------------------------- tool list

fn tool_list() -> Value {
    json!([
        {
            "name": "do_task",
            "description": "Do one request in the user's apps, like saying it to Wingsuit: \"click reply\", \"open Notes\", \"type hello\". Works in the background without taking focus. With Wingsuit open the user sees each step and can stop it, and risky steps (send, delete, pay, post) wait for the user's confirm; while Wingsuit is not open, risky steps are refused. Asks too: \"what's 18% of 245\", \"which macOS is this\". Returns the outcome of each of this task's steps, the answer to a question in `answer`, and the agents' cards. Cancelling the call stops the task.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "What the user would have said."},
                    "wait": {"type": "boolean", "default": true, "description": "Wait until this task is done (up to 5 minutes) and return its outcomes. When false, return {accepted, task_id} at once and follow with status."},
                    "dry_run": {"type": "boolean", "default": false, "description": "Decide, but never act. Applies to this task only."}
                },
                "required": ["text"]
            }
        },
        {
            "name": "status",
            "description": "What Wingsuit is doing now: whether it is busy, each agent's state, and the tasks you sent with the outcome of each of their steps. It never shows what the user said or did.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "stop",
            "description": "Stop what Wingsuit is doing: every agent, or only the named one. Same as the Stop button.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": "An agent's name from status. Omit to stop everything."}
                }
            }
        }
    ])
}
