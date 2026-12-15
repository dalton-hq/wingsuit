//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

/// A loopback server that answers every connection with `status` and a `Content-Length` it never
/// fulfils: the headers arrive, the first bytes of the body arrive, then the connection stalls
/// for `stall`. wiremock can only delay a whole response, so a stalled *body* needs a raw socket.
pub async fn stalled_body_server(status: u16, stall: Duration) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                let _ = sock.read(&mut buf).await;
                let head = format!(
                    "HTTP/1.1 {status} Test\r\ncontent-type: application/json\r\ncontent-length: 4096\r\n\r\n{{\"error\""
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.flush().await;
                tokio::time::sleep(stall).await;
            });
        }
    });
    url
}
