//! McpClient against a scripted in-process server over `tokio::io::duplex`.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};
use wingsuit_hands::error::DriverError;
use wingsuit_hands::mcp::McpClient;

struct Server {
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    w: WriteHalf<DuplexStream>,
}

impl Server {
    async fn recv(&mut self) -> Value {
        let line = self
            .lines
            .next_line()
            .await
            .unwrap()
            .expect("client closed early");
        assert!(!line.contains('\n'));
        serde_json::from_str(&line).unwrap()
    }

    async fn send(&mut self, msg: Value) {
        let mut line = serde_json::to_string(&msg).unwrap();
        line.push('\n');
        self.w.write_all(line.as_bytes()).await.unwrap();
        self.w.flush().await.unwrap();
    }

    async fn reply(&mut self, id: &Value, result: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}))
            .await;
    }

    /// Answers `initialize` and swallows `notifications/initialized`.
    async fn handshake(&mut self) {
        let init = self.recv().await;
        assert_eq!(init["jsonrpc"], "2.0");
        assert_eq!(init["method"], "initialize");
        assert!(init["params"]["protocolVersion"].is_string());
        assert_eq!(init["params"]["clientInfo"]["name"], "wingsuit");
        // A stray server notification must be ignored by the client.
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/message", "params": {}}))
            .await;
        self.reply(
            &init["id"],
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "cua-driver", "version": "0.76.3"}
            }),
        )
        .await;
        let note = self.recv().await;
        assert_eq!(note["method"], "notifications/initialized");
        assert!(note.get("id").is_none());
    }
}

fn pair() -> (ReadHalf<DuplexStream>, WriteHalf<DuplexStream>, Server) {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (cr, cw) = tokio::io::split(client);
    let (sr, sw) = tokio::io::split(server);
    (
        cr,
        cw,
        Server {
            lines: BufReader::new(sr).lines(),
            w: sw,
        },
    )
}

#[tokio::test]
async fn initialize_then_call() {
    let (r, w, mut server) = pair();
    let srv = tokio::spawn(async move {
        server.handshake().await;
        let call = server.recv().await;
        assert_eq!(call["method"], "tools/call");
        assert_eq!(call["params"]["name"], "list_windows");
        assert_eq!(call["params"]["arguments"], json!({"pid": 1}));
        server
            .reply(
                &call["id"],
                json!({"content": [], "structuredContent": {"windows": []}}),
            )
            .await;
        let list = server.recv().await;
        assert_eq!(list["method"], "tools/list");
        server
            .reply(
                &list["id"],
                json!({"tools": [{"name": "click"}, {"name": "scroll"}]}),
            )
            .await;
        server
    });

    let client = McpClient::connect(r, w).await.unwrap();
    assert_eq!(client.server_info()["version"], "0.76.3");
    let result = client
        .call_tool("list_windows", json!({"pid": 1}))
        .await
        .unwrap();
    assert_eq!(result["structuredContent"]["windows"], json!([]));
    let tools = client.list_tools().await.unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[1]["name"], "scroll");
    srv.await.unwrap();
}

#[tokio::test]
async fn concurrent_calls_matched_by_id() {
    let (r, w, mut server) = pair();
    let srv = tokio::spawn(async move {
        server.handshake().await;
        let mut calls = Vec::new();
        for _ in 0..3 {
            calls.push(server.recv().await);
        }
        let ids: Vec<&Value> = calls.iter().map(|c| &c["id"]).collect();
        assert_ne!(ids[0], ids[1]);
        assert_ne!(ids[1], ids[2]);
        assert_ne!(ids[0], ids[2]);
        // Answer in reverse order, echoing each call's arguments.
        for call in calls.iter().rev() {
            server
                .reply(&call["id"], json!({"echo": call["params"]["arguments"]}))
                .await;
        }
        server
    });

    let client = McpClient::connect(r, w).await.unwrap();
    let (a, b, c) = tokio::join!(
        client.call_tool("t", json!({"n": 1})),
        client.call_tool("t", json!({"n": 2})),
        client.call_tool("t", json!({"n": 3})),
    );
    assert_eq!(a.unwrap()["echo"]["n"], 1);
    assert_eq!(b.unwrap()["echo"]["n"], 2);
    assert_eq!(c.unwrap()["echo"]["n"], 3);
    srv.await.unwrap();
}

#[tokio::test]
async fn error_response_maps_protocol() {
    let (r, w, mut server) = pair();
    let srv = tokio::spawn(async move {
        server.handshake().await;
        let call = server.recv().await;
        server
            .send(json!({
                "jsonrpc": "2.0",
                "id": call["id"],
                "error": {"code": -32601, "message": "Unknown method: no/such/method"}
            }))
            .await;
        server
    });

    let client = McpClient::connect(r, w).await.unwrap();
    match client.call_tool("anything", json!({})).await {
        Err(DriverError::Protocol(msg)) => assert!(msg.contains("-32601"), "{msg}"),
        other => panic!("expected Protocol, got {other:?}"),
    }
    srv.await.unwrap();
}

#[tokio::test]
async fn timeout() {
    let (r, w, mut server) = pair();
    let srv = tokio::spawn(async move {
        server.handshake().await;
        let slow = server.recv().await;
        let fast = server.recv().await;
        // Never answer `slow`; answer `fast`, then a late reply for `slow`.
        server.reply(&fast["id"], json!({"ok": true})).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        server.reply(&slow["id"], json!({"late": true})).await;
        server
    });

    let client = McpClient::connect(r, w)
        .await
        .unwrap()
        .with_timeout(Duration::from_millis(150));
    let (slow, fast) = tokio::join!(client.call_tool("slow", json!({})), async {
        // Make sure `slow` is written first.
        tokio::time::sleep(Duration::from_millis(20)).await;
        client.call_tool("fast", json!({})).await
    });
    assert_eq!(slow, Err(DriverError::Timeout));
    assert_eq!(fast.unwrap()["ok"], true);
    let _server = srv.await.unwrap();
    // The late reply for a timed-out id is dropped and the client keeps working.
    assert_eq!(client.server_info()["name"], "cua-driver");
}

#[tokio::test]
async fn closed_connection_fails_pending_calls() {
    let (r, w, mut server) = pair();
    let srv = tokio::spawn(async move {
        server.handshake().await;
        let _call = server.recv().await;
        drop(server);
    });

    let client = McpClient::connect(r, w).await.unwrap();
    assert!(matches!(
        client.call_tool("t", json!({})).await,
        Err(DriverError::Io(_))
    ));
    srv.await.unwrap();
    assert!(matches!(
        client.call_tool("t", json!({})).await,
        Err(DriverError::Io(_))
    ));
}

#[test]
fn rpc_result_shapes() {
    use wingsuit_hands::mcp::rpc_result;
    assert_eq!(
        rpc_result(&json!({"jsonrpc": "2.0", "id": 1, "result": {"a": 1}})),
        Ok(json!({"a": 1}))
    );
    assert!(matches!(
        rpc_result(
            &json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32600, "message": "bad"}})
        ),
        Err(DriverError::Protocol(_))
    ));
    assert!(matches!(
        rpc_result(&json!({"jsonrpc": "2.0", "id": 1})),
        Err(DriverError::Protocol(_))
    ));
}
