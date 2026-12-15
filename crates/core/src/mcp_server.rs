//! `wingsuit mcp`: the pilot as an MCP server over stdio, for other agents such as Claude Code.
//!
//! Newline-delimited JSON-RPC 2.0, one message per line. Tasks come in as typed text and run
//! through the same pilot, so the commit thresholds, risk rules and confirm countdowns apply
//! exactly as they do for the user's voice.
//!
//! **stdout carries only JSON-RPC.** The server writes replies and nothing else to its
//! writer; logs go through `tracing`, which the binary points at stderr.
//!
//! Three tools:
//! - `do_task {text, wait = true, dry_run = false}` types the text to the pilot and, with
//!   `wait`, returns when it is idle (or `wait_timeout` passes) with the outcome of every step.
//! - `status {}` is what the pilot is doing right now.
//! - `stop {agent?}` is the Stop button: every agent, or the named one.
//!
//! `tools/call` requests run concurrently, so `stop` and `status` are answered while a
//! `do_task` is still waiting. Closing the input ends the server: requests still running are
//! dropped, the runtime shuts down and nothing is clicked afterwards.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinSet;
use tokio::time::Instant;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::status::PilotStatus;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{AgentState, ShellMsg, StepLine};

use crate::config::Config;
use crate::convert::{OutcomeLine, pilot_config};
use crate::link::Inbound;
use crate::runtime::{EarsChoice, RunOpts, Runtime};

/// The protocol version this server speaks (the same one the driver's MCP side uses).
pub const PROTOCOL_VERSION: &str = "2025-06-18";
/// Older versions a client may ask for: the three tools mean the same in all of them.
const ALSO_SUPPORTED: [&str; 2] = ["2025-03-26", "2024-11-05"];
/// How long `do_task` waits for the pilot to go idle.
pub const WAIT_TIMEOUT: Duration = Duration::from_secs(300);

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

pub struct McpOptions {
    /// The pilot's settings between calls. Each `do_task` sends these with its own `dry_run`.
    pub base: PilotConfig,
    /// How long a waiting `do_task` gives the pilot.
    pub wait_timeout: Duration,
}

/// The default settings and [`WAIT_TIMEOUT`].
impl Default for McpOptions {
    fn default() -> Self {
        Self {
            base: pilot_config(&Config::default()),
            wait_timeout: WAIT_TIMEOUT,
        }
    }
}

/// Starts a headless runtime with the real driver (no shell socket, no ears) and serves MCP on
/// this process's stdin and stdout until stdin closes.
pub async fn serve_stdio(cfg: Config) -> Result<()> {
    let options = McpOptions {
        base: pilot_config(&cfg),
        ..McpOptions::default()
    };
    let rt = Runtime::start(
        cfg,
        RunOpts {
            socket: None,
            ears: EarsChoice::Off,
            ..RunOpts::default()
        },
    )
    .await?;
    serve_with(tokio::io::stdin(), tokio::io::stdout(), rt, options).await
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
    let server = Arc::new(Server {
        rt: runtime,
        base: options.base,
        wait_timeout: options.wait_timeout,
        start: Mutex::new(()),
    });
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
            Parsed::Call { id, name, args } => {
                let (server, out) = (server.clone(), out.clone());
                calls.spawn(async move {
                    let reply = match server.call_tool(&name, args).await {
                        Ok(result) => success(&id, result),
                        Err(rpc) => failure(&id, rpc.code, &rpc.message),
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
    calls.abort_all();
    while calls.join_next().await.is_some() {}
    drop(out);
    if !client_gone {
        let _ = writer_task.await;
    }
    match Arc::try_unwrap(server) {
        Ok(server) => server.rt.shutdown().await,
        Err(_) => {
            tracing::warn!("the MCP server is still referenced; the runtime was not shut down")
        }
    }
    result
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
    rt: Runtime,
    base: PilotConfig,
    wait_timeout: Duration,
    /// Held while a `do_task` sets the pilot's settings and hands it the text, so two calls
    /// never interleave their `dry_run` with each other's task.
    start: Mutex<()>,
}

impl Server {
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
                    "instructions": "Wingsuit is a voice pilot for macOS. do_task runs a request like \"click reply\" in the user's apps without taking focus; risky steps (send, delete, pay, post) wait for the user's confirm.",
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
    async fn call_tool(&self, name: &str, args: Value) -> Result<Value, RpcError> {
        // Arguments are an object, or absent.
        let args = if args.is_null() { json!({}) } else { args };
        let outcome = match name {
            "do_task" => self.do_task(args).await,
            "status" => Ok(self.status()),
            "stop" => self.stop(args).await,
            other => {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("unknown tool: {other}"),
                ));
            }
        };
        Ok(match outcome {
            Ok(Reply { value, is_error }) => tool_result(&value.to_string(), is_error),
            Err(message) => tool_result(&message, true),
        })
    }

    async fn do_task(&self, args: Value) -> Result<Reply, String> {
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
        } = serde_json::from_value(args)
            .map_err(|e| format!("invalid arguments for do_task: {e}"))?;
        if text.trim().is_empty() {
            return Err("invalid arguments for do_task: text is empty".into());
        }
        let deadline = Instant::now() + self.wait_timeout;
        let pilot = self.rt.pilot();

        let mut status = pilot.status.clone();
        let taken = {
            let _start = self.start.lock().await;
            status.borrow_and_update();
            let cfg = PilotConfig {
                dry_run,
                ..self.base.clone()
            };
            let _ = pilot.tx.send(PilotEvent::Config(Arc::new(cfg))).await;
            self.rt
                .push_shell(Inbound::Msg(ShellMsg::UserTyped {
                    text: text.clone(),
                    t_ns: now_ns(),
                }))
                .await;
            if !wait {
                return Ok(Reply::ok(snapshot(&pilot.status.borrow())));
            }
            // The core hands the text to the pilot on its own task: see it picked up before
            // asking whether the pilot is idle.
            tokio::time::timeout_at(deadline, async {
                loop {
                    if status.changed().await.is_err() {
                        return;
                    }
                    let s = status.borrow_and_update();
                    if s.busy || s.you_said == text {
                        return;
                    }
                }
            })
            .await
            .is_ok()
        };
        let finished = taken
            && pilot
                .idle(deadline.saturating_duration_since(Instant::now()))
                .await;
        let mut value = snapshot(&pilot.status.borrow());
        if !finished {
            value["timed_out"] = json!(true);
        }
        Ok(Reply {
            value,
            is_error: !finished,
        })
    }

    fn status(&self) -> Reply {
        let s = self.rt.pilot().status.borrow().clone();
        let view = StatusView::new(&s);
        Reply::ok(serde_json::to_value(view).expect("plain data always serializes"))
    }

    async fn stop(&self, args: Value) -> Result<Reply, String> {
        #[derive(Deserialize)]
        struct Args {
            agent: Option<String>,
        }
        let Args { agent } =
            serde_json::from_value(args).map_err(|e| format!("invalid arguments for stop: {e}"))?;
        // The same event the shell's Stop button sends.
        let named = agent.clone();
        self.rt
            .push_shell(Inbound::Msg(ShellMsg::UiStop {
                agent,
                t_ns: now_ns(),
            }))
            .await;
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

/// `{outcomes, agents}`: the steps in the CLI's `do --json` shape and the agents' cards.
fn snapshot(s: &PilotStatus) -> Value {
    json!({
        "outcomes": outcome_lines(s),
        "agents": agent_views(s),
    })
}

fn outcome_lines(s: &PilotStatus) -> Vec<OutcomeLine> {
    s.outcomes
        .iter()
        .map(|(task, outcome)| OutcomeLine::new(task, outcome))
        .collect()
}

fn agent_views(s: &PilotStatus) -> Vec<AgentView> {
    s.agents
        .iter()
        .map(|a| AgentView {
            name: a.name.clone(),
            app: a.app.clone(),
            title: a.title.clone(),
            state: a.state,
            steps: a.steps.clone(),
        })
        .collect()
}

/// The pilot's status as the `status` tool prints it.
#[derive(Serialize)]
struct StatusView {
    busy: bool,
    you_said: String,
    agents: Vec<AgentView>,
    outcomes: Vec<OutcomeLine>,
}

impl StatusView {
    fn new(s: &PilotStatus) -> Self {
        Self {
            busy: s.busy,
            you_said: s.you_said.clone(),
            agents: agent_views(s),
            outcomes: outcome_lines(s),
        }
    }
}

#[derive(Serialize)]
struct AgentView {
    name: String,
    app: String,
    title: String,
    state: AgentState,
    steps: Vec<StepLine>,
}

// ---------------------------------------------------------------- tool list

fn tool_list() -> Value {
    json!([
        {
            "name": "do_task",
            "description": "Do one request in the user's apps, like saying it to Wingsuit: \"click reply\", \"open Notes\", \"type hello\". Works in the background without taking focus. Risky steps (send, delete, pay, post) wait for the user's confirm. Returns the outcome of every step and the agents' cards.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "What the user would have said."},
                    "wait": {"type": "boolean", "default": true, "description": "Wait until the pilot is idle (up to 5 minutes) and return the outcomes. When false, return at once and follow with status."},
                    "dry_run": {"type": "boolean", "default": false, "description": "Decide and show, but never act."}
                },
                "required": ["text"]
            }
        },
        {
            "name": "status",
            "description": "What Wingsuit is doing now: whether it is busy, what it last heard, each agent's card and the outcome of every step of the current request.",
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
