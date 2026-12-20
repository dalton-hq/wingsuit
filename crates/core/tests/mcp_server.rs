//! Task 39: `wingsuit mcp`, the MCP server that lets other agents drive the pilot over stdio.
//!
//! The client uses a `tokio::io::duplex` pair. Reviews use a `FakeShell` over a private
//! Unix socket. The driver and deciders are fakes. No network, mic or real app is used.
//! `WINGSUIT_HOME` is process-wide, so every test holds [`ENV`].

#[path = "support/clicker.rs"]
mod clicker;

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::task::JoinHandle;
use wingsuit_core::config::Config;
use wingsuit_core::convert;
use wingsuit_core::mcp_server::{McpOptions, serve, serve_with};
use wingsuit_core::runtime::{
    CredentialChoice, DriverChoice, EarsChoice, LlmClients, RunOpts, Runtime, TraceChoice,
};
use wingsuit_core::testing::FakeShell;
use wingsuit_decide::{
    Answer, DecideError, Decider, FakeDecider, Question, SystemOneRequest, SystemOneResponse,
};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_pilot::copy;
use wingsuit_proto::messages::{BarKind, CoreMsg, Mark};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::MemorySink;

/// The fake planner on this Mac ([`clicker::Clicker`]); the cloud client refuses, so no path
/// may reach a real model.
fn no_llm(target: &'static str) -> Option<LlmClients> {
    Some(LlmClients {
        anthropic: Arc::new(wingsuit_llm::fake::FakeLlm::new(Vec::new())),
        ollama: clicker::Clicker::new(target),
    })
}

const T: Duration = Duration::from_secs(10);

/// Serializes the tests: they set process-wide environment variables.
static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ---------------------------------------------------------------- fixture

const MAIL: WindowRef = WindowRef {
    pid: 1,
    window_id: 2,
};

fn el(idx: u32, label: &str, x: f64) -> Element {
    Element {
        selected: false,
        idx,
        token: format!("s1:{idx}"),
        role: "AXButton".into(),
        label: label.into(),
        value: None,
        frame: Rect {
            x,
            y: 20.0,
            w: 80.0,
            h: 24.0,
        },
        enabled: true,
        focused: false,
        path: format!("0/{idx}"),
        secure: false,
    }
}

fn mail() -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: MAIL,
            app_name: "Mail".into(),
            bundle_id: "com.apple.mail".into(),
            title: "Re: Thursday".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            other_desktop: false,
            focused: true,
        },
        elements: vec![
            el(0, "Save draft", 100.0),
            el(1, "Send", 200.0),
            el(2, "Reply", 300.0),
            el(3, "Flag", 400.0),
        ],
        t_ns: 1,
    }
}

fn label_of(token: &str) -> String {
    mail()
        .elements
        .into_iter()
        .find(|e| e.token == token)
        .map(|e| e.label)
        .unwrap_or_else(|| token.to_string())
}

fn choice(criteria: &wingsuit_decide::wire::Criteria, best: &str, p: f32) -> Answer {
    let rest = if criteria.len() > 1 {
        (1.0 - p) / (criteria.len() - 1) as f32
    } else {
        0.0
    };
    Answer::Choice {
        best: best.to_string(),
        probs: criteria
            .keys()
            .map(|k| (k.clone(), if k == best { p } else { rest.min(p - 0.01) }))
            .collect(),
    }
}

/// A picker that clicks the element the user named ("click flag" clicks Flag), or `target`
/// when the words name none.
fn respond(
    target: &'static str,
) -> impl Fn(&SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
    move |req| {
        let said = req.state.lines().next().unwrap_or_default().to_lowercase();
        let named = ["Send", "Reply", "Flag", "Save draft"]
            .into_iter()
            .find(|l| said.contains(&l.to_lowercase()))
            .unwrap_or(target);
        let needle = format!("\"{named}\"");
        let mut answers = BTreeMap::new();
        for (id, q) in &req.questions {
            let a = match (id.as_str(), q) {
                ("element", Question::Choice { criteria, .. }) => {
                    let best = criteria
                        .iter()
                        .find(|(_, line)| line.contains(&needle))
                        .map(|(k, _)| k.clone())
                        .unwrap_or_else(|| criteria.keys().next().unwrap().clone());
                    choice(criteria, &best, 0.95)
                }
                ("action", Question::Choice { criteria, .. }) => choice(criteria, "click", 0.95),
                ("kind", Question::Choice { criteria, .. }) => choice(criteria, "command", 0.9),
                (_, Question::Choice { criteria, .. }) => {
                    choice(criteria, &criteria.keys().next().unwrap().clone(), 0.9)
                }
                ("for_me", Question::Noul { .. }) => Answer::Noul { yes: 0.9 },
                (_, Question::Noul { .. }) => Answer::Noul { yes: 0.1 },
                (_, Question::Score { criteria, .. }) => Answer::Score {
                    best: 1,
                    probs: (0..criteria.len())
                        .map(|i| if i == 1 { 0.8 } else { 0.05 })
                        .collect(),
                },
            };
            answers.insert(id.clone(), a);
        }
        Ok(SystemOneResponse {
            answers,
            server_ms: None,
        })
    }
}

fn clicks(driver: &FakeDriver) -> Vec<String> {
    driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { target, .. } => Some(label_of(&target.token)),
            _ => None,
        })
        .collect()
}

/// A runtime on fakes, a client on the other end of a duplex pipe, and the server
/// task between them.
struct Rig {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    _home: tempfile::TempDir,
    driver: Arc<FakeDriver>,
    client: Client,
    server: JoinHandle<anyhow::Result<()>>,
}

async fn rig(target: &'static str) -> Rig {
    rig_full(target, false).await
}

/// Takes the env lock and points `WINGSUIT_HOME` at a fresh short dir.
async fn home() -> (tokio::sync::MutexGuard<'static, ()>, tempfile::TempDir) {
    let guard = ENV.lock().await;
    let home = tempfile::Builder::new()
        .prefix("wsmcp-")
        .tempdir_in("/tmp")
        .unwrap();
    // SAFETY: every test holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    (guard, home)
}

/// A runtime on fakes. `socket`: the app's core, serving a shell; `None`: the MCP server's
/// own core, `headless` when no shell will ever show it.
async fn runtime(
    target: &'static str,
    socket: Option<std::path::PathBuf>,
    headless: bool,
) -> (Runtime, Arc<FakeDriver>) {
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(mail());
    driver.set_apps(vec!["Mail".into()]);
    let decider = Arc::new(FakeDecider::new(respond(target))) as Arc<dyn Decider>;
    let rt = Runtime::start(
        Config::default(),
        RunOpts {
            socket,
            driver: DriverChoice::Fake(driver.clone()),
            deciders: Some((decider.clone(), decider)),
            llm: None,
            llm_clients: no_llm(target),
            trace: TraceChoice::Memory(Arc::new(MemorySink::new())),
            ears: EarsChoice::Off,
            credentials: CredentialChoice::Env(HashMap::new()),
            headless,
            voxtral: Default::default(),
        },
    )
    .await
    .unwrap();
    (rt, driver)
}

async fn rig_full(target: &'static str, headless: bool) -> Rig {
    let (guard, home) = home().await;
    let (rt, driver) = runtime(target, None, headless).await;

    let (theirs, ours) = tokio::io::duplex(64 * 1024);
    let (server_read, server_write) = tokio::io::split(theirs);
    let server = tokio::spawn(serve(server_read, server_write, rt));
    let (read, write) = tokio::io::split(ours);
    Rig {
        _guard: guard,
        _home: home,
        driver,
        client: Client {
            read: BufReader::new(read),
            write,
            next_id: 1,
        },
        server,
    }
}

/// Keep the shell connected for the full lifetime of the pending Send. The server
/// still owns its runtime, so the local status, timeout and cancellation paths run.
async fn send_rig(options: McpOptions) -> (Rig, FakeShell) {
    let (guard, home) = home().await;
    let socket = home.path().join("core.sock");
    let (rt, driver) = runtime("Send", Some(socket.clone()), false).await;
    let shell = attached_shell(&socket).await;
    (serve_rig(guard, home, rt, driver, options), shell)
}

/// Wait for the real confirmation messages before racing the task with Stop,
/// cancellation or EOF. A transient busy flag could precede a refused review.
async fn pending_send(rig: &mut Rig, shell: &mut FakeShell) -> Value {
    let bar = shell
        .recv_until(
            |m| matches!(m, CoreMsg::Bar(b) if b.kind == BarKind::Confirm),
            T,
        )
        .await;
    assert!(bar.is_some(), "no confirmation on the pill");
    assert!(
        shell.received().iter().any(is_confirm),
        "no overlay confirmation"
    );
    assert!(clicks(&rig.driver).is_empty(), "Send landed before review");
    let status = payload(&rig.client.tool("status", json!({})).await);
    assert_eq!(status["busy"], true, "{status}");
    assert!(!status["agents"].as_array().unwrap().is_empty(), "{status}");
    status
}

/// The server on `rt` with `options`, and a client.
fn serve_rig(
    guard: tokio::sync::MutexGuard<'static, ()>,
    home: tempfile::TempDir,
    rt: Runtime,
    driver: Arc<FakeDriver>,
    options: McpOptions,
) -> Rig {
    let (theirs, ours) = tokio::io::duplex(64 * 1024);
    let (server_read, server_write) = tokio::io::split(theirs);
    let server = tokio::spawn(serve_with(server_read, server_write, rt, options));
    let (read, write) = tokio::io::split(ours);
    Rig {
        _guard: guard,
        _home: home,
        driver,
        client: Client {
            read: BufReader::new(read),
            write,
            next_id: 1,
        },
        server,
    }
}

struct Client {
    read: BufReader<ReadHalf<DuplexStream>>,
    write: WriteHalf<DuplexStream>,
    next_id: u64,
}

impl Client {
    async fn send_raw(&mut self, line: &str) {
        self.write.write_all(line.as_bytes()).await.unwrap();
        self.write.write_all(b"\n").await.unwrap();
    }

    async fn send(&mut self, v: Value) {
        self.send_raw(&v.to_string()).await;
    }

    /// The next line the server wrote, which must be one JSON object.
    async fn recv(&mut self) -> Value {
        let mut line = String::new();
        let n = tokio::time::timeout(T, self.read.read_line(&mut line))
            .await
            .expect("the server answers in time")
            .unwrap();
        assert!(n > 0, "the server closed the pipe");
        serde_json::from_str(line.trim_end())
            .unwrap_or_else(|e| panic!("stdout carries only JSON, got {line:?}: {e}"))
    }

    async fn notify(&mut self, method: &str) {
        self.send(json!({"jsonrpc": "2.0", "method": method})).await;
    }

    /// Sends a request and returns its id.
    async fn request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        id
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.request(method, params).await;
        let reply = self.recv().await;
        assert_eq!(reply["id"], id, "{reply}");
        assert_eq!(reply["jsonrpc"], "2.0", "{reply}");
        reply
    }

    async fn tool(&mut self, name: &str, args: Value) -> Value {
        self.call("tools/call", json!({"name": name, "arguments": args}))
            .await
    }

    async fn handshake(&mut self) {
        let r = self
            .call(
                "initialize",
                json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
            )
            .await;
        assert!(r["result"].is_object(), "{r}");
        self.notify("notifications/initialized").await;
    }
}

/// The JSON a tool result carries as its one text block.
fn payload(reply: &Value) -> Value {
    let result = &reply["result"];
    assert_eq!(result["content"][0]["type"], "text", "{reply}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap())
        .unwrap_or_else(|e| panic!("the text block holds JSON: {e}: {reply}"))
}

async fn until_status(client: &mut Client, pred: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let s = payload(&client.tool("status", json!({})).await);
        if pred(&s) {
            return s;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "status never matched: {s}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Closes the pipe the way a client hanging up does, and waits for the server to return.
async fn hang_up(rig: Rig) {
    let Rig { client, server, .. } = rig;
    drop(client);
    let done = tokio::time::timeout(T, server)
        .await
        .expect("the server stops at end of input")
        .unwrap();
    assert!(done.is_ok(), "{done:?}");
}

// ---------------------------------------------------------------- tests

#[tokio::test]
async fn initialize_handshake() {
    let mut rig = rig("Reply").await;
    let r = rig
        .client
        .call(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "claude-code", "version": "2"}}),
        )
        .await;
    let result = &r["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(result["serverInfo"]["name"], "wingsuit");
    assert!(result["serverInfo"]["version"].is_string());
    assert!(result["capabilities"]["tools"].is_object(), "{r}");

    // A notification gets no answer: the next line is the answer to the next request.
    rig.client.notify("notifications/initialized").await;
    let pong = rig.client.call("ping", json!({})).await;
    assert_eq!(pong["result"], json!({}));

    hang_up(rig).await;
}

#[tokio::test]
async fn initialize_with_an_unknown_version_answers_with_ours() {
    let mut rig = rig("Reply").await;
    let r = rig
        .client
        .call("initialize", json!({"protocolVersion": "1999-01-01"}))
        .await;
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18", "{r}");
    hang_up(rig).await;
}

#[tokio::test]
async fn tools_list_has_three_tools_with_schemas() {
    let mut rig = rig("Reply").await;
    rig.client.handshake().await;
    let r = rig.client.call("tools/list", json!({})).await;
    let tools = r["result"]["tools"].as_array().unwrap();
    let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["do_task", "status", "stop"]);
    for t in tools {
        assert!(
            t["description"].as_str().is_some_and(|d| !d.is_empty()),
            "{t}"
        );
        assert_eq!(t["inputSchema"]["type"], "object", "{t}");
    }
    let do_task = &tools[0]["inputSchema"];
    assert_eq!(do_task["required"], json!(["text"]));
    assert_eq!(do_task["properties"]["text"]["type"], "string");
    assert_eq!(do_task["properties"]["wait"]["type"], "boolean");
    assert_eq!(do_task["properties"]["wait"]["default"], true);
    assert_eq!(do_task["properties"]["dry_run"]["type"], "boolean");
    assert_eq!(do_task["properties"]["dry_run"]["default"], false);
    assert_eq!(tools[1]["inputSchema"]["properties"], json!({}));
    assert_eq!(
        tools[2]["inputSchema"]["properties"]["agent"]["type"],
        "string"
    );
    assert!(tools[2]["inputSchema"].get("required").is_none());
    // Over the relay, status is private: it never says what the user said.
    let status = tools[1]["description"].as_str().unwrap();
    assert!(!status.contains("heard"), "{status}");
    hang_up(rig).await;
}

#[tokio::test]
async fn do_task_returns_outcomes() {
    let mut rig = rig("Reply").await;
    rig.client.handshake().await;
    let r = rig
        .client
        .tool("do_task", json!({"text": "click reply"}))
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    let out = payload(&r);
    let outcomes = out["outcomes"].as_array().unwrap();
    assert_eq!(outcomes.len(), 1, "{out}");
    assert_eq!(outcomes[0]["task"], "click reply");
    assert_eq!(outcomes[0]["outcome"], "done");
    assert_eq!(outcomes[0]["action"], "click");
    assert_eq!(outcomes[0]["label"], "Reply");
    assert!(out["agents"].is_array(), "{out}");
    assert_eq!(clicks(&rig.driver), ["Reply"]);

    // The same per-step shape `wingsuit do --json` prints.
    let line: Value = serde_json::from_str(&convert::outcome_json(
        "click reply",
        &wingsuit_pilot::step::StepOutcome::Done {
            action: wingsuit_proto::screen::ActionKind::Click,
            label: "Reply".into(),
            n: 1,
            changed: true,
        },
    ))
    .unwrap();
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&outcomes[0]), keys(&line));

    // A second task gets its own outcomes, not the first one's.
    let again = payload(
        &rig.client
            .tool("do_task", json!({"text": "click flag"}))
            .await,
    );
    let again = again["outcomes"].as_array().unwrap();
    assert_eq!(again.len(), 1, "{again:?}");
    assert_eq!(again[0]["task"], "click flag");
    assert_eq!(again[0]["label"], "Flag");
    assert_eq!(clicks(&rig.driver), ["Reply", "Flag"]);
    hang_up(rig).await;
}

/// A question's answer reaches the MCP caller: in its outcome line and on its own.
#[tokio::test]
async fn do_task_returns_an_answer() {
    let mut rig = rig("Reply").await;
    rig.client.handshake().await;
    let r = rig
        .client
        .tool("do_task", json!({"text": "what is 1299 times 3"}))
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    let out = payload(&r);
    let outcomes = out["outcomes"].as_array().unwrap();
    assert_eq!(outcomes.len(), 1, "{out}");
    assert_eq!(outcomes[0]["outcome"], "answered");
    assert_eq!(outcomes[0]["answer"], "1299 × 3 is 3897");
    assert!(outcomes[0].get("action").is_none(), "{out}");
    assert_eq!(out["answer"], "1299 × 3 is 3897");
    assert!(clicks(&rig.driver).is_empty());
    hang_up(rig).await;
}

#[tokio::test]
async fn do_task_dry_run_acts_on_nothing_and_the_next_task_acts() {
    let mut rig = rig("Reply").await;
    rig.client.handshake().await;
    let out = payload(
        &rig.client
            .tool("do_task", json!({"text": "click reply", "dry_run": true}))
            .await,
    );
    assert_eq!(out["outcomes"][0]["outcome"], "would_do", "{out}");
    assert!(clicks(&rig.driver).is_empty());

    let out = payload(
        &rig.client
            .tool("do_task", json!({"text": "click reply"}))
            .await,
    );
    assert_eq!(out["outcomes"][0]["outcome"], "done", "{out}");
    assert_eq!(clicks(&rig.driver), ["Reply"]);
    hang_up(rig).await;
}

#[tokio::test]
async fn do_task_without_wait_returns_at_once() {
    let (mut rig, mut shell) = send_rig(McpOptions::default()).await;
    rig.client.handshake().await;
    let r = rig
        .client
        .tool("do_task", json!({"text": "click send", "wait": false}))
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    let out = payload(&r);
    assert_eq!(out["accepted"], true, "{out}");
    assert!(
        out["task_id"].as_str().is_some_and(|t| !t.is_empty()),
        "{out}"
    );
    assert!(out.get("outcomes").is_none(), "no outcomes yet: {out}");
    let s = pending_send(&mut rig, &mut shell).await;
    assert_eq!(s["you_said"], "click send");
    rig.client.tool("stop", json!({})).await;
    until_status(&mut rig.client, |s| s["busy"] == false).await;
    assert!(clicks(&rig.driver).is_empty());
    hang_up(rig).await;
}

#[tokio::test]
async fn do_task_that_outlasts_the_timeout_says_so() {
    let options = McpOptions {
        wait_timeout: Duration::ZERO,
        ..McpOptions::default()
    };
    let (mut rig, mut shell) = send_rig(options).await;
    rig.client.handshake().await;
    let r = rig
        .client
        .tool("do_task", json!({"text": "click send"}))
        .await;
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert_eq!(payload(&r)["timed_out"], true);
    pending_send(&mut rig, &mut shell).await;
    rig.client.tool("stop", json!({})).await;
    until_status(&mut rig.client, |s| s["busy"] == false).await;
    assert!(clicks(&rig.driver).is_empty());
    hang_up(rig).await;
}

#[tokio::test]
async fn status_reports_agents() {
    let mut rig = rig("Reply").await;
    rig.client.handshake().await;
    let before = payload(&rig.client.tool("status", json!({})).await);
    assert_eq!(before["busy"], false);
    assert_eq!(before["you_said"], "");
    assert_eq!(before["agents"], json!([]));
    assert_eq!(before["outcomes"], json!([]));

    rig.client
        .tool("do_task", json!({"text": "click reply"}))
        .await;
    let after = payload(&rig.client.tool("status", json!({})).await);
    assert_eq!(after["busy"], false);
    assert_eq!(after["you_said"], "click reply");
    let agents = after["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 1, "{after}");
    let agent = &agents[0];
    assert_eq!(agent["state"], "done", "{after}");
    assert_eq!(agent["app"], "Mail");
    assert!(agent["name"].as_str().is_some_and(|n| !n.is_empty()));
    assert!(agent["steps"].is_array());
    assert_eq!(after["outcomes"][0]["outcome"], "done");
    assert_eq!(after["outcomes"][0]["label"], "Reply");
    // Its own core keeps the full view, and lists the tasks it ran.
    assert_eq!(after["tasks"].as_array().unwrap().len(), 1, "{after}");
    assert_eq!(after["tasks"][0]["state"], "done", "{after}");
    assert_eq!(
        after["tasks"][0]["outcomes"][0]["label"], "Reply",
        "{after}"
    );
    hang_up(rig).await;
}

#[tokio::test]
async fn stop_cancels() {
    let (mut rig, mut shell) = send_rig(McpOptions::default()).await;
    rig.client.handshake().await;
    // A waiting do_task must not block the server: `stop` is answered while it waits.
    let task_id = rig
        .client
        .request(
            "tools/call",
            json!({"name": "do_task", "arguments": {"text": "click send"}}),
        )
        .await;
    pending_send(&mut rig, &mut shell).await;
    let stop_id = rig
        .client
        .request("tools/call", json!({"name": "stop", "arguments": {}}))
        .await;
    // Both replies arrive, in either order.
    let mut replies = HashMap::new();
    for _ in 0..2 {
        let r = rig.client.recv().await;
        replies.insert(r["id"].as_u64().unwrap(), r);
    }
    assert_eq!(replies[&stop_id]["result"]["isError"], false, "{replies:?}");
    let out = payload(&replies[&task_id]);
    assert_eq!(out["outcomes"][0]["outcome"], "cancelled", "{out}");
    assert!(clicks(&rig.driver).is_empty(), "{:?}", rig.driver.calls());
    hang_up(rig).await;
}

#[tokio::test]
async fn stop_with_another_agents_name_leaves_the_task_running() {
    let (mut rig, mut shell) = send_rig(McpOptions::default()).await;
    rig.client.handshake().await;
    rig.client
        .tool("do_task", json!({"text": "click send", "wait": false}))
        .await;
    pending_send(&mut rig, &mut shell).await;
    let r = rig.client.tool("stop", json!({"agent": "Z"})).await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let s = payload(&rig.client.tool("status", json!({})).await);
    assert_eq!(
        s["busy"], true,
        "a stop for someone else is not a stop for us: {s}"
    );
    // Naming the agent stops it.
    let name = s["agents"][0]["name"].as_str().unwrap().to_string();
    rig.client.tool("stop", json!({"agent": name})).await;
    until_status(&mut rig.client, |s| s["busy"] == false).await;
    assert!(clicks(&rig.driver).is_empty());
    hang_up(rig).await;
}

#[tokio::test]
async fn unknown_tool_is_error() {
    let mut rig = rig("Reply").await;
    rig.client.handshake().await;
    let r = rig.client.tool("launch_missiles", json!({})).await;
    assert_eq!(r["error"]["code"], -32602, "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("launch_missiles")
    );
    assert!(r.get("result").is_none());
    // The server carries on.
    let ok = rig.client.tool("status", json!({})).await;
    assert!(ok["result"].is_object());
    hang_up(rig).await;
}

#[tokio::test]
async fn bad_tool_arguments_are_an_error_result_not_a_crash() {
    let mut rig = rig("Reply").await;
    rig.client.handshake().await;
    for (name, args) in [
        ("do_task", json!({})),
        ("do_task", json!({"text": 7})),
        ("do_task", json!({"text": "x", "wait": "yes"})),
        ("do_task", json!({"text": "x", "dry_run": 1})),
        ("do_task", json!("click reply")),
        ("stop", json!({"agent": 3})),
    ] {
        let r = rig.client.tool(name, args.clone()).await;
        assert_eq!(r["result"]["isError"], true, "{name} {args}: {r}");
        assert_eq!(r["result"]["content"][0]["type"], "text");
        assert!(
            !r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .is_empty()
        );
    }
    // Missing arguments entirely is the same as {}.
    let r = rig
        .client
        .call("tools/call", json!({"name": "do_task"}))
        .await;
    assert_eq!(r["result"]["isError"], true, "{r}");
    let r = rig
        .client
        .call("tools/call", json!({"name": "status"}))
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    // Nothing was run.
    assert!(
        rig.driver
            .calls()
            .iter()
            .all(|c| !matches!(c, DriverCall::Click { .. }))
    );
    hang_up(rig).await;
}

#[tokio::test]
async fn malformed_json_gets_a_parse_error_and_the_server_keeps_going() {
    let mut rig = rig("Reply").await;
    rig.client.send_raw("{this is not json").await;
    let r = rig.client.recv().await;
    assert_eq!(r["error"]["code"], -32700, "{r}");
    assert_eq!(r["id"], Value::Null);
    assert_eq!(r["jsonrpc"], "2.0");

    // Blank lines are skipped, not answered.
    rig.client.send_raw("").await;
    rig.client.send_raw("   ").await;
    // JSON that is not a request is an invalid request.
    rig.client.send_raw("[1,2]").await;
    let r = rig.client.recv().await;
    assert_eq!(r["error"]["code"], -32600, "{r}");
    rig.client.send_raw(r#"{"jsonrpc":"2.0","id":9}"#).await;
    let r = rig.client.recv().await;
    assert_eq!(r["error"]["code"], -32600, "{r}");
    assert_eq!(r["id"], 9);

    rig.client.handshake().await;
    let r = rig.client.call("tools/list", json!({})).await;
    assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 3);
    hang_up(rig).await;
}

#[tokio::test]
async fn unknown_method_is_method_not_found() {
    let mut rig = rig("Reply").await;
    rig.client.handshake().await;
    let r = rig.client.call("resources/list", json!({})).await;
    assert_eq!(r["error"]["code"], -32601, "{r}");
    // A string id comes back as it came.
    rig.client
        .send(json!({"jsonrpc": "2.0", "id": "abc", "method": "nope"}))
        .await;
    let r = rig.client.recv().await;
    assert_eq!(r["id"], "abc");
    assert_eq!(r["error"]["code"], -32601);
    // An unknown notification is ignored: the next answer is the next request's.
    rig.client.notify("notifications/whatever").await;
    let pong = rig.client.call("ping", json!({})).await;
    assert!(pong["result"].is_object());
    hang_up(rig).await;
}

/// A tracing subscriber whose writer is a shared buffer standing in for stderr.
#[derive(Clone, Default)]
struct StderrBuf(Arc<Mutex<Vec<u8>>>);

impl io::Write for StderrBuf {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for StderrBuf {
    type Writer = StderrBuf;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// The process-wide subscriber (a thread-local one would race the other tests over tracing's
/// callsite cache). Its buffer stands in for stderr.
fn stderr() -> StderrBuf {
    static BUF: std::sync::OnceLock<StderrBuf> = std::sync::OnceLock::new();
    BUF.get_or_init(|| {
        let buf = StderrBuf::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        buf
    })
    .clone()
}

#[tokio::test]
async fn logs_go_to_stderr_and_never_to_the_writer() {
    let stderr = stderr();
    let mut rig = rig("Reply").await;

    // Provoke the server's own logging: a bad line, an unknown method, a bad call, a real task.
    rig.client.send_raw("not json at all, marker-4f1c").await;
    let r = rig.client.recv().await;
    assert_eq!(r["error"]["code"], -32700);
    rig.client.handshake().await;
    rig.client.call("nope", json!({})).await;
    rig.client.tool("do_task", json!({})).await;
    rig.client
        .tool("do_task", json!({"text": "click reply"}))
        .await;

    // Everything the server wrote parses as JSON-RPC (`recv` panics on anything else), and
    // nothing else is waiting on the pipe. Then it closes cleanly.
    let Rig {
        mut client, server, ..
    } = rig;
    client.write.shutdown().await.unwrap();
    let mut rest = String::new();
    tokio::time::timeout(
        T,
        tokio::io::AsyncReadExt::read_to_string(&mut client.read, &mut rest),
    )
    .await
    .expect("the server closes its end at end of input")
    .unwrap();
    assert_eq!(rest, "", "the writer carried more than answers");
    server.await.unwrap().unwrap();

    let logged = String::from_utf8(stderr.0.lock().unwrap().clone()).unwrap();
    assert!(
        logged.contains("not valid JSON") && logged.contains("marker-4f1c"),
        "the parse failure is logged, to stderr: {logged:?}"
    );
}

#[tokio::test]
async fn input_that_ends_mid_wait_stops_cleanly() {
    let (mut rig, mut shell) = send_rig(McpOptions::default()).await;
    rig.client.handshake().await;
    rig.client
        .request(
            "tools/call",
            json!({"name": "do_task", "arguments": {"text": "click send"}}),
        )
        .await;
    pending_send(&mut rig, &mut shell).await;
    // The client goes away with a task waiting: the server stops, the runtime shuts down and
    // nothing is clicked.
    let driver = rig.driver.clone();
    hang_up(rig).await;
    assert!(clicks(&driver).is_empty());
}

#[test]
fn options_default_to_five_minutes_and_no_relay() {
    let o = McpOptions::default();
    assert_eq!(o.wait_timeout, Duration::from_secs(300));
    assert_eq!(o.core_socket, None, "tests never find a real app");
    assert_eq!(o.relay_idle, Duration::from_secs(30));
}

#[test]
fn the_server_speaks_the_drivers_mcp_revision() {
    assert_eq!(
        wingsuit_core::mcp_server::PROTOCOL_VERSION,
        wingsuit_hands::mcp::PROTOCOL_VERSION
    );
}

// ---------------------------------------------------------------- fix round 1

/// Reads `n` replies, by id.
async fn replies(client: &mut Client, n: usize) -> HashMap<u64, Value> {
    let mut out = HashMap::new();
    for _ in 0..n {
        let r = client.recv().await;
        out.insert(r["id"].as_u64().unwrap(), r);
    }
    out
}

fn call(id: u64, name: &str, args: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}})
}

/// Important 1: a dry run's setting travels with its text, so a task right behind it can
/// never turn it into a real send.
#[tokio::test]
async fn pipelined_calls_keep_their_own_dry_run() {
    let mut rig = rig("Reply").await;
    rig.client.handshake().await;
    // Back to back, without waiting for either answer.
    rig.client
        .send(call(
            101,
            "do_task",
            json!({"text": "click send", "dry_run": true, "wait": false}),
        ))
        .await;
    rig.client
        .send(call(102, "do_task", json!({"text": "click reply"})))
        .await;
    let got = replies(&mut rig.client, 2).await;
    assert_eq!(payload(&got[&101])["accepted"], true, "{got:?}");
    let second = payload(&got[&102]);
    let outcomes = second["outcomes"].as_array().unwrap();
    assert_eq!(outcomes.len(), 1, "only its own outcome: {second}");
    assert_eq!(outcomes[0]["task"], "click reply");
    assert_eq!(outcomes[0]["outcome"], "done");
    // The reply task ran after the dry run: had the send been real, it would be here.
    assert_eq!(clicks(&rig.driver), ["Reply"], "send is never clicked");
    hang_up(rig).await;
}

/// Minor 3: concurrent waiting calls each get only their own outcomes.
#[tokio::test]
async fn each_waiting_call_returns_only_its_own_outcomes() {
    let mut rig = rig("Reply").await;
    rig.client.handshake().await;
    rig.client
        .send(call(201, "do_task", json!({"text": "click reply"})))
        .await;
    rig.client
        .send(call(202, "do_task", json!({"text": "click flag"})))
        .await;
    let got = replies(&mut rig.client, 2).await;
    let labels = |id: u64| -> Vec<String> {
        payload(&got[&id])["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["label"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(labels(201), ["Reply"]);
    assert_eq!(labels(202), ["Flag"]);
    hang_up(rig).await;
}

/// A non-headless configuration cannot stand in for an actual review channel.
#[tokio::test]
async fn a_missing_review_channel_blocks_send_even_without_the_headless_flag() {
    let mut rig = rig("Send").await;
    rig.client.handshake().await;
    let result = payload(
        &rig.client
            .tool("do_task", json!({"text": "click send"}))
            .await,
    );
    assert_eq!(result["outcomes"][0]["outcome"], "blocked", "{result}");
    assert_eq!(result["outcomes"][0]["reason"], copy::REVIEW_LOST);
    assert!(clicks(&rig.driver).is_empty());
    hang_up(rig).await;
}

/// Important 2b: with no shell attached, a send is refused, never counted down unseen.
#[tokio::test]
async fn headless_send_is_blocked_and_says_where_to_confirm() {
    let mut rig = rig_full("Send", true).await;
    rig.client.handshake().await;
    let r = rig
        .client
        .tool("do_task", json!({"text": "click send"}))
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    let out = payload(&r);
    assert_eq!(out["outcomes"][0]["outcome"], "blocked", "{out}");
    assert_eq!(out["outcomes"][0]["reason"], copy::HEADLESS_RISKY);
    // Safe and state-change steps run as before.
    let r = payload(
        &rig.client
            .tool("do_task", json!({"text": "click reply"}))
            .await,
    );
    assert_eq!(r["outcomes"][0]["outcome"], "done", "{r}");
    assert_eq!(clicks(&rig.driver), ["Reply"], "send never clicked");
    hang_up(rig).await;
}

/// Minor 1: cancelling a waiting do_task stops its task, and the cancelled id gets no reply.
#[tokio::test]
async fn cancelling_a_call_stops_its_task_and_sends_no_reply() {
    let (mut rig, mut shell) = send_rig(McpOptions::default()).await;
    rig.client.handshake().await;
    rig.client
        .send(call(301, "do_task", json!({"text": "click send"})))
        .await;
    pending_send(&mut rig, &mut shell).await;
    rig.client
        .send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 301, "reason": "user pressed Esc"}}))
        .await;
    // Not busy: the task's turn returned, so nothing of it can land any more.
    until_status(&mut rig.client, |s| s["busy"] == false).await;
    assert!(clicks(&rig.driver).is_empty(), "{:?}", rig.driver.calls());
    // The next line is the ping's answer: nothing came for 301.
    let pong = rig.client.call("ping", json!({})).await;
    assert!(pong["result"].is_object());
    hang_up(rig).await;
}

/// Cancelling a queued call drops only that task; the running one goes on.
#[tokio::test]
async fn cancelling_a_queued_call_leaves_the_running_task_alone() {
    let (mut rig, mut shell) = send_rig(McpOptions::default()).await;
    rig.client.handshake().await;
    rig.client
        .send(call(401, "do_task", json!({"text": "click send"})))
        .await;
    pending_send(&mut rig, &mut shell).await;
    rig.client
        .send(call(402, "do_task", json!({"text": "click reply"})))
        .await;
    rig.client
        .send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 402}}))
        .await;
    let r = rig.client.recv().await;
    assert_eq!(r["id"], 401, "only the send answers: {r}");
    assert_eq!(payload(&r)["outcomes"][0]["outcome"], "done", "{r}");
    // Had the reply only been unanswered rather than dropped, it would run now.
    until_status(&mut rig.client, |s| s["busy"] == false).await;
    assert_eq!(clicks(&rig.driver), ["Send"], "the reply never ran");
    let pong = rig.client.call("ping", json!({})).await;
    assert!(pong["result"].is_object(), "nothing came for 402");
    hang_up(rig).await;
}

/// Important 2a: with the app running, do_task goes through its core: the user's overlay
/// shows it and the user's Stop stops it. Nothing runs in the server's own core.
#[tokio::test]
async fn with_the_app_running_tasks_go_through_its_core() {
    let (guard, home) = home().await;
    let socket = home.path().join("core.sock");
    let (app, app_driver) = runtime("Reply", Some(socket.clone()), false).await;
    let mut shell = attached_shell(&socket).await;
    let (own, own_driver) = runtime("Reply", None, true).await;
    let mut rig = serve_rig(
        guard,
        home,
        own,
        own_driver.clone(),
        McpOptions {
            core_socket: Some(socket),
            ..McpOptions::default()
        },
    );
    rig.client.handshake().await;

    let out = payload(
        &rig.client
            .tool("do_task", json!({"text": "click reply"}))
            .await,
    );
    assert_eq!(out["outcomes"][0]["outcome"], "done", "{out}");
    assert_eq!(out["outcomes"][0]["label"], "Reply");
    assert_eq!(clicks(&app_driver), ["Reply"]);
    assert!(own_driver.calls().is_empty(), "{:?}", own_driver.calls());
    let ghost = |m: &CoreMsg| {
        matches!(
            m,
            CoreMsg::OverlayDraw {
                mark: Mark::GhostCursor { .. },
                ..
            }
        )
    };
    assert!(shell.received().iter().any(ghost), "on the user's overlay");

    // A send counts down on the user's screen, and the user's Stop stops it.
    rig.client
        .send(call(501, "do_task", json!({"text": "click send"})))
        .await;
    let confirm = |m: &CoreMsg| {
        matches!(
            m,
            CoreMsg::OverlayDraw {
                mark: Mark::Confirm { .. },
                ..
            }
        )
    };
    assert!(shell.recv_until(confirm, T).await.is_some());
    let s = payload(&rig.client.tool("status", json!({})).await);
    assert_eq!(s["busy"], true, "status comes from the app's core: {s}");
    shell
        .send(wingsuit_proto::messages::ShellMsg::UiStop {
            agent: None,
            t_ns: wingsuit_proto::clock::now_ns(),
        })
        .await
        .unwrap();
    let r = rig.client.recv().await;
    assert_eq!(r["id"], 501);
    assert_eq!(payload(&r)["outcomes"][0]["outcome"], "cancelled", "{r}");
    // Its task is done: its turn returned, so nothing of it can land any more.
    assert_eq!(clicks(&app_driver), ["Reply"], "the send never landed");
    hang_up(rig).await;
    app.shutdown().await;
}

/// The check runs before every do_task: an app that starts later takes the next task.
#[tokio::test]
async fn an_app_that_starts_later_takes_the_next_task() {
    let (guard, home) = home().await;
    let socket = home.path().join("core.sock");
    let (own, own_driver) = runtime("Reply", None, true).await;
    let mut rig = serve_rig(
        guard,
        home,
        own,
        own_driver.clone(),
        McpOptions {
            core_socket: Some(socket.clone()),
            ..McpOptions::default()
        },
    );
    rig.client.handshake().await;
    rig.client
        .tool("do_task", json!({"text": "click reply"}))
        .await;
    assert_eq!(clicks(&own_driver), ["Reply"], "no app: its own core");

    let (app, app_driver) = runtime("Reply", Some(socket), false).await;
    let out = payload(
        &rig.client
            .tool("do_task", json!({"text": "click flag"}))
            .await,
    );
    assert_eq!(out["outcomes"][0]["label"], "Flag", "{out}");
    assert_eq!(clicks(&app_driver), ["Flag"]);
    assert_eq!(clicks(&own_driver), ["Reply"]);
    hang_up(rig).await;
    app.shutdown().await;
}

// ---------------------------------------------------------------- fix round 2

/// A shell the app's core has taken (its settings snapshot came).
async fn attached_shell(socket: &std::path::Path) -> FakeShell {
    let mut shell = FakeShell::connect(socket).await.unwrap();
    shell.hello().await.unwrap();
    assert!(
        shell
            .recv_until(|m| matches!(m, CoreMsg::Settings { .. }), T)
            .await
            .is_some()
    );
    shell
}

/// Re-review Important 4: through the app, `status` shows only this server's own tasks, and
/// never what the user said or typed, or window titles.
#[tokio::test]
async fn over_the_relay_status_shows_only_our_own_tasks() {
    let (guard, home) = home().await;
    let socket = home.path().join("core.sock");
    let (app, app_driver) = runtime("Reply", Some(socket.clone()), false).await;
    let mut shell = attached_shell(&socket).await;
    shell
        .send(wingsuit_proto::messages::ShellMsg::UserTyped {
            text: "click reply".into(),
            t_ns: wingsuit_proto::clock::now_ns(),
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + T;
    while clicks(&app_driver).is_empty() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(app.pilot().idle(T).await);
    // Another agent's task: not ours either.
    let other = wingsuit_core::relay::Relay::connect(&socket).await.unwrap();
    let theirs = other
        .submit(
            "click send",
            wingsuit_proto::messages::TaskOverrides {
                dry_run: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(other.wait_task(&theirs, T).await.finished);

    let (own, own_driver) = runtime("Reply", None, true).await;
    let mut rig = serve_rig(
        guard,
        home,
        own,
        own_driver,
        McpOptions {
            core_socket: Some(socket),
            ..McpOptions::default()
        },
    );
    rig.client.handshake().await;
    let r = payload(
        &rig.client
            .tool("do_task", json!({"text": "click flag", "dry_run": true}))
            .await,
    );
    assert_eq!(r["outcomes"][0]["outcome"], "would_do", "{r}");
    let text = r.to_string();
    assert!(!text.contains("Re: Thursday"), "{text}");

    let s = payload(&rig.client.tool("status", json!({})).await);
    let text = s.to_string();
    for private in [
        "click reply",
        "Re: Thursday",
        "Clicked Reply",
        "you_said",
        "click send",
    ] {
        assert!(!text.contains(private), "{private:?} leaked: {text}");
    }
    let tasks = s["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1, "{s}");
    assert_eq!(tasks[0]["state"], "done");
    assert_eq!(tasks[0]["outcomes"][0]["task"], "click flag");
    assert_eq!(s["agents"][0]["state"], "done", "{s}");
    hang_up(rig).await;
    drop(other);
    app.shutdown().await;
}

/// Minor 2: the startup check takes no agent slot, a relay is made when a task needs it,
/// and an idle one is let go, so idle servers never fill the app's four slots. A relay that
/// still has a task out is kept.
#[tokio::test]
async fn startup_takes_no_slot_and_an_idle_relay_is_released() {
    let (guard, home) = home().await;
    let socket = home.path().join("core.sock");
    let (app, app_driver) = runtime("Send", Some(socket.clone()), false).await;
    let mut shell = attached_shell(&socket).await;
    let (own, own_driver) = runtime("Send", None, true).await;
    let mut rig = serve_rig(
        guard,
        home,
        own,
        own_driver.clone(),
        McpOptions {
            core_socket: Some(socket),
            relay_idle: Duration::from_millis(300),
            ..McpOptions::default()
        },
    );
    rig.client.handshake().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(app.link().agent(1).is_none(), "startup only looks");

    // A task out without a wait keeps the relay, well past the idle time.
    rig.client
        .tool("do_task", json!({"text": "click send", "wait": false}))
        .await;
    assert!(shell.recv_until(is_confirm, T).await.is_some());
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert!(app.link().agent(1).is_some(), "a task is still out");
    rig.client.tool("stop", json!({})).await;

    // Done and idle: let go.
    let deadline = tokio::time::Instant::now() + T;
    while app.link().agent(1).is_some() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the idle relay was kept"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The next task connects again.
    let r = payload(
        &rig.client
            .tool("do_task", json!({"text": "click send", "dry_run": true}))
            .await,
    );
    assert_eq!(r["outcomes"][0]["outcome"], "would_do", "{r}");
    assert!(app.link().agent(2).is_some());
    assert!(clicks(&app_driver).is_empty());
    assert!(own_driver.calls().is_empty());
    hang_up(rig).await;
    app.shutdown().await;
}

fn is_confirm(m: &CoreMsg) -> bool {
    matches!(
        m,
        CoreMsg::OverlayDraw {
            mark: Mark::Confirm { .. },
            ..
        }
    )
}

/// Re-review 2, Minor 1: a task sent without a wait is still in `status` after the idle relay
/// is let go, so an agent that checks back later learns what it did.
#[tokio::test]
async fn a_finished_task_stays_in_status_after_the_relay_is_let_go() {
    let (guard, home) = home().await;
    let socket = home.path().join("core.sock");
    let (app, _app_driver) = runtime("Send", Some(socket.clone()), false).await;
    let _shell = attached_shell(&socket).await;
    let (own, own_driver) = runtime("Send", None, true).await;
    let mut rig = serve_rig(
        guard,
        home,
        own,
        own_driver.clone(),
        McpOptions {
            core_socket: Some(socket),
            relay_idle: Duration::from_millis(300),
            ..McpOptions::default()
        },
    );
    rig.client.handshake().await;
    let r = payload(
        &rig.client
            .tool(
                "do_task",
                json!({"text": "click send", "wait": false, "dry_run": true}),
            )
            .await,
    );
    let id = r["task_id"].as_str().unwrap().to_string();
    // Done, idle, let go.
    assert!(app.pilot().idle(T).await);
    let deadline = tokio::time::Instant::now() + T;
    while app.link().agent(1).is_some() {
        assert!(tokio::time::Instant::now() < deadline, "the relay was kept");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let s = payload(&rig.client.tool("status", json!({})).await);
    let task = s["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["task_id"] == id.as_str())
        .unwrap_or_else(|| panic!("{id} is gone: {s}"))
        .clone();
    assert_eq!(task["state"], "done", "{s}");
    assert_eq!(task["outcomes"][0]["outcome"], "would_do", "{s}");
    assert!(own_driver.calls().is_empty());
    hang_up(rig).await;
    app.shutdown().await;
}

/// Re-review 3, Important 1: task ids never repeat across relays, so `status` lists every
/// finished task once, each under its own id.
#[tokio::test]
async fn task_ids_stay_unique_across_relays() {
    let (guard, home) = home().await;
    let socket = home.path().join("core.sock");
    let (app, _app_driver) = runtime("Send", Some(socket.clone()), false).await;
    let _shell = attached_shell(&socket).await;
    let (own, own_driver) = runtime("Send", None, true).await;
    let mut rig = serve_rig(
        guard,
        home,
        own,
        own_driver.clone(),
        McpOptions {
            core_socket: Some(socket),
            relay_idle: Duration::from_millis(300),
            ..McpOptions::default()
        },
    );
    rig.client.handshake().await;
    let mut ids = Vec::new();
    for agent in [1, 2] {
        let r = payload(
            &rig.client
                .tool(
                    "do_task",
                    json!({"text": "click send", "wait": false, "dry_run": true}),
                )
                .await,
        );
        ids.push(r["task_id"].as_str().unwrap().to_string());
        assert!(app.pilot().idle(T).await);
        let deadline = tokio::time::Instant::now() + T;
        while app.link().agent(agent).is_some() {
            assert!(tokio::time::Instant::now() < deadline, "the relay was kept");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert_ne!(ids[0], ids[1], "{ids:?}");
    let s = payload(&rig.client.tool("status", json!({})).await);
    let listed: Vec<&str> = s["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["task_id"].as_str().unwrap())
        .collect();
    assert_eq!(listed, [ids[0].as_str(), ids[1].as_str()], "{s}");
    hang_up(rig).await;
    app.shutdown().await;
}

/// Re-review 3, Minor 1: when the app quits, the tasks that finished on its relay are still
/// in `status` (now from the server's own core).
#[tokio::test]
async fn finished_tasks_outlive_the_app() {
    let (guard, home) = home().await;
    let socket = home.path().join("core.sock");
    let (app, _app_driver) = runtime("Send", Some(socket.clone()), false).await;
    let _shell = attached_shell(&socket).await;
    let (own, own_driver) = runtime("Send", None, true).await;
    let mut rig = serve_rig(
        guard,
        home,
        own,
        own_driver.clone(),
        McpOptions {
            core_socket: Some(socket),
            ..McpOptions::default()
        },
    );
    rig.client.handshake().await;
    let r = payload(
        &rig.client
            .tool(
                "do_task",
                json!({"text": "click send", "wait": false, "dry_run": true}),
            )
            .await,
    );
    let id = r["task_id"].as_str().unwrap().to_string();
    assert!(app.pilot().idle(T).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    app.shutdown().await;
    let s = payload(&rig.client.tool("status", json!({})).await);
    assert!(
        s["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["task_id"] == id.as_str()),
        "{id} is gone: {s}"
    );
    hang_up(rig).await;
}
