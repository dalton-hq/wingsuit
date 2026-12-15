//! Task 39: `wingsuit mcp`, the MCP server that lets other agents drive the pilot over stdio.
//!
//! Hermetic: the client is a `tokio::io::duplex` pair, the runtime is headless on a
//! `FakeDriver` and a `FakeDecider`, and nothing touches the network, a mic or a real app.
//! `WINGSUIT_HOME` is process-wide, so every test holds [`ENV`].

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::task::JoinHandle;
use wingsuit_core::config::Config;
use wingsuit_core::convert::{self, pilot_config};
use wingsuit_core::mcp_server::{McpOptions, serve, serve_with};
use wingsuit_core::runtime::{
    CredentialChoice, DriverChoice, EarsChoice, RunOpts, Runtime, TraceChoice,
};
use wingsuit_decide::{
    Answer, DecideError, Decider, FakeDecider, Question, SystemOneRequest, SystemOneResponse,
};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::MemorySink;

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

/// A picker that clicks the element whose label is `target`.
fn respond(
    target: &'static str,
) -> impl Fn(&SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
    move |req| {
        let needle = format!("\"{target}\"");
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

/// A headless runtime on fakes, a client on the other end of a duplex pipe, and the server
/// task between them.
struct Rig {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    _home: tempfile::TempDir,
    driver: Arc<FakeDriver>,
    client: Client,
    server: JoinHandle<anyhow::Result<()>>,
}

async fn rig(target: &'static str) -> Rig {
    rig_with(target, None).await
}

async fn rig_with(target: &'static str, options: Option<McpOptions>) -> Rig {
    let guard = ENV.lock().await;
    let home = tempfile::Builder::new()
        .prefix("wsmcp-")
        .tempdir_in("/tmp")
        .unwrap();
    // SAFETY: every test holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(mail());
    driver.set_apps(vec!["Mail".into()]);
    let decider = Arc::new(FakeDecider::new(respond(target))) as Arc<dyn Decider>;
    let rt = Runtime::start(
        Config::default(),
        RunOpts {
            socket: None,
            driver: DriverChoice::Fake(driver.clone()),
            deciders: Some((decider.clone(), decider)),
            llm: None,
            trace: TraceChoice::Memory(Arc::new(MemorySink::new())),
            ears: EarsChoice::Off,
            credentials: CredentialChoice::Env(HashMap::new()),
        },
    )
    .await
    .unwrap();

    let (theirs, ours) = tokio::io::duplex(64 * 1024);
    let (server_read, server_write) = tokio::io::split(theirs);
    let server = tokio::spawn(async move {
        match options {
            Some(o) => serve_with(server_read, server_write, rt, o).await,
            None => serve(server_read, server_write, rt).await,
        }
    });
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
            .tool("do_task", json!({"text": "click reply"}))
            .await,
    );
    assert_eq!(again["outcomes"].as_array().unwrap().len(), 1, "{again}");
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
    let mut rig = rig("Send").await;
    rig.client.handshake().await;
    let r = rig
        .client
        .tool("do_task", json!({"text": "click send", "wait": false}))
        .await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    let out = payload(&r);
    assert_eq!(out["outcomes"], json!([]), "{out}");
    // Sending is risky: it sits in its countdown, and `status` shows the agent.
    let s = until_status(&mut rig.client, |s| {
        s["busy"] == true && !s["agents"].as_array().unwrap().is_empty()
    })
    .await;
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
    let mut rig = rig_with("Send", Some(options)).await;
    rig.client.handshake().await;
    let r = rig
        .client
        .tool("do_task", json!({"text": "click send"}))
        .await;
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert_eq!(payload(&r)["timed_out"], true);
    rig.client.tool("stop", json!({})).await;
    until_status(&mut rig.client, |s| s["busy"] == false).await;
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
    hang_up(rig).await;
}

#[tokio::test]
async fn stop_cancels() {
    let mut rig = rig("Send").await;
    rig.client.handshake().await;
    // A waiting do_task must not block the server: `stop` is answered while it waits.
    let task_id = rig
        .client
        .request(
            "tools/call",
            json!({"name": "do_task", "arguments": {"text": "click send"}}),
        )
        .await;
    // Sending is risky, so the step sits in its countdown (3 s) until it is stopped.
    // (`status` calls interleave with the do_task reply, so read by id.)
    let stop_id = loop {
        let id = rig
            .client
            .request("tools/call", json!({"name": "status", "arguments": {}}))
            .await;
        let r = rig.client.recv().await;
        assert_eq!(r["id"], id, "no do_task reply yet: {r}");
        let s = payload(&r);
        if s["busy"] == true && !s["agents"].as_array().unwrap().is_empty() {
            break rig
                .client
                .request("tools/call", json!({"name": "stop", "arguments": {}}))
                .await;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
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
    let mut rig = rig("Send").await;
    rig.client.handshake().await;
    rig.client
        .tool("do_task", json!({"text": "click send", "wait": false}))
        .await;
    until_status(&mut rig.client, |s| s["busy"] == true).await;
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
    let mut rig = rig("Send").await;
    rig.client.handshake().await;
    rig.client
        .request(
            "tools/call",
            json!({"name": "do_task", "arguments": {"text": "click send"}}),
        )
        .await;
    until_status_or_skip(&mut rig).await;
    // The client goes away with a task waiting: the server stops, the runtime shuts down and
    // nothing is clicked.
    let driver = rig.driver.clone();
    hang_up(rig).await;
    assert!(clicks(&driver).is_empty());
}

/// `status` while a do_task reply is still pending: read replies by id.
async fn until_status_or_skip(rig: &mut Rig) {
    loop {
        let id = rig
            .client
            .request("tools/call", json!({"name": "status", "arguments": {}}))
            .await;
        let r = rig.client.recv().await;
        assert_eq!(r["id"], id);
        if payload(&r)["busy"] == true {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn options_default_to_the_pilots_own_settings() {
    // `serve` uses the default settings; `serve_with` takes the user's.
    let o = McpOptions::default();
    assert_eq!(o.wait_timeout, Duration::from_secs(300));
    assert_eq!(
        o.base.countdown_ms,
        pilot_config(&Config::default()).countdown_ms
    );
}
