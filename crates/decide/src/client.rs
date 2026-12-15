//! HTTP client for `POST /v1/systemone` (Kev, Verdict, laya-serve).

use crate::wire::{Question, SystemOneRequest, SystemOneResponse, parse_response};
use crate::{DecideError, Decider};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;
use url::Url;

/// Idle keep-alive connections are kept this long, so each decision skips the TCP handshake.
const POOL_IDLE: Duration = Duration::from_secs(90);

/// A [`Decider`] backed by one `/v1/systemone` endpoint.
pub struct HttpDecider {
    http: reqwest::Client,
    endpoint: Url,
    model: String,
    timeout: Duration,
    api_key: Option<String>,
}

/// The body as sent: the request with an empty `model` replaced by the decider's.
#[derive(Serialize)]
struct Body<'a> {
    state: &'a str,
    model: &'a str,
    questions: &'a BTreeMap<String, Question>,
}

impl HttpDecider {
    /// `endpoint` is the full URL, e.g. `http://localhost:8080/v1/systemone`. `timeout` covers
    /// the whole request, from connecting to reading the body. `api_key` is sent as a bearer
    /// token (Kev's `KEV_API_KEY`; Verdict ignores it).
    pub fn new(endpoint: Url, model: String, timeout: Duration, api_key: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .pool_idle_timeout(POOL_IDLE)
            // A redirect or an environment proxy could carry loopback traffic off the machine.
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .expect("TLS backend initialises");
        Self {
            http,
            endpoint,
            model,
            timeout,
            api_key,
        }
    }

    /// `Ok` when the server is up and accepts our key. Tries `GET /v1/models` next to the
    /// endpoint (Kev); on a 404 tries `GET /health` (Verdict).
    pub async fn health(&self) -> Result<(), DecideError> {
        match self.get_ok(self.sibling(&["models"], 1)).await {
            Err(DecideError::Status(404, _)) => self.get_ok(self.sibling(&["health"], 2)).await,
            other => other,
        }
    }

    /// The endpoint with its last `pop` path segments replaced by `push`.
    fn sibling(&self, push: &[&str], pop: usize) -> Url {
        let mut url = self.endpoint.clone();
        url.set_query(None);
        url.set_fragment(None);
        if let Ok(mut segs) = url.path_segments_mut() {
            segs.pop_if_empty();
            for _ in 0..pop {
                segs.pop();
            }
            segs.extend(push);
        }
        url
    }

    async fn get_ok(&self, url: Url) -> Result<(), DecideError> {
        let mut rb = self.http.get(url).timeout(self.timeout);
        if let Some(key) = &self.api_key {
            rb = rb.bearer_auth(key);
        }
        let resp = rb.send().await.map_err(map_reqwest)?;
        let status = resp.status();
        // Read the body so the connection goes back to the pool.
        let text = resp.text().await.map_err(map_reqwest)?;
        if status.is_success() {
            Ok(())
        } else {
            Err(DecideError::from_status(status.as_u16(), &text))
        }
    }
}

#[async_trait]
impl Decider for HttpDecider {
    async fn ask(&self, req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
        let body = Body {
            state: &req.state,
            model: if req.model.is_empty() {
                &self.model
            } else {
                &req.model
            },
            questions: &req.questions,
        };
        let mut rb = self
            .http
            .post(self.endpoint.clone())
            .json(&body)
            .timeout(self.timeout);
        if let Some(key) = &self.api_key {
            rb = rb.bearer_auth(key);
        }
        let resp = rb.send().await.map_err(map_reqwest)?;
        let status = resp.status();
        let text = resp.text().await.map_err(map_reqwest)?;
        if !status.is_success() {
            return Err(DecideError::from_status(status.as_u16(), &text));
        }
        let raw: Value = serde_json::from_str(&text)
            .map_err(|e| DecideError::Parse(format!("the response is not JSON: {e}")))?;
        parse_response(&raw, req)
    }

    /// The model this decider asks for.
    fn name(&self) -> &str {
        &self.model
    }
}

fn map_reqwest(e: reqwest::Error) -> DecideError {
    if e.is_connect() {
        DecideError::Unavailable(describe(&e))
    } else if e.is_timeout() {
        DecideError::Timeout
    } else {
        DecideError::Http(describe(&e))
    }
}

/// The error and its causes, without the URL.
fn describe(e: &reqwest::Error) -> String {
    let mut msg = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        source = s.source();
    }
    msg
}
