//! One lookup of the local Ollama's installed models (`GET /api/tags`), shared by the doctor's
//! Ollama check and the settings page's `models.report`.
//!
//! Ollama always runs on this Mac, whatever the privacy mode: an address off it is never
//! contacted. The client takes no proxy and follows no redirect, and gives up after the doctor's
//! [`HTTP_TIMEOUT`].

use serde_json::Value;
use url::Url;
use wingsuit_llm::ollama::model_memory;
use wingsuit_proto::messages::{ModelMemory, OllamaModel};

use crate::config::is_loopback_url;
use crate::doctor::HTTP_TIMEOUT;

/// Why a tags lookup has no list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagsError {
    /// The address is off this Mac (or not an address at all), so it was never contacted.
    NotLoopback,
    /// The address passed the loopback rule but has no `api/tags` beside it.
    NotUrl,
    /// The HTTP client could not be built.
    Client(String),
    /// Something answered with this status.
    Status(u16),
    /// Something answered, but not with JSON.
    NotTags,
    /// Nothing answered in time.
    NoAnswer,
}

/// `GET {raw_url}/api/tags`, on loopback only.
pub async fn fetch(raw_url: &str) -> Result<Value, TagsError> {
    if !is_loopback_url(raw_url) {
        return Err(TagsError::NotLoopback);
    }
    let url = Url::parse(raw_url)
        .and_then(|base| base.join("api/tags"))
        .map_err(|_| TagsError::NotUrl)?;
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|e| TagsError::Client(e.to_string()))?;
    let resp = http
        .get(url)
        .send()
        .await
        .map_err(|_| TagsError::NoAnswer)?;
    if !resp.status().is_success() {
        return Err(TagsError::Status(resp.status().as_u16()));
    }
    resp.json().await.map_err(|_| TagsError::NotTags)
}

/// The installed models in a tags answer, in Ollama's order. A model's name is its `name`, or its
/// `model` when that is missing. `vision` is true when its `capabilities` list `"vision"`; older
/// Ollama versions list none, so their models read as text-only.
pub fn installed(tags: &Value) -> Vec<OllamaModel> {
    // Compare every installed tag against the same physical RAM budget.
    let ram = crate::sysinfo::total_ram_bytes();
    let text = |m: &Value, key: &str| {
        m.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    tags.get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let name = text(m, "name").or_else(|| text(m, "model"))?;
            let vision = m
                .get("capabilities")
                .and_then(Value::as_array)
                .is_some_and(|caps| caps.iter().any(|c| c.as_str() == Some("vision")));
            let memory = memory_report(&name, ram);
            Some(OllamaModel {
                name,
                vision,
                memory,
            })
        })
        .collect()
}

/// Send the runtime decision to Settings, with display sizes rounded to whole MiB.
pub fn memory_report(name: &str, ram: u64) -> Option<ModelMemory> {
    // An unknown model size must stay distinct from a model that fits.
    let usage = model_memory(name, ram)?;
    Some(ModelMemory {
        estimate_mib: (usage.estimate_gib * 1024.0).round() as u64,
        limit_mib: (usage.limit_gib * 1024.0).round() as u64,
        fits: usage.fits(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wingsuit_proto::messages::OllamaModel;

    fn model(name: &str, vision: bool) -> OllamaModel {
        OllamaModel {
            name: name.into(),
            vision,
            memory: memory_report(name, crate::sysinfo::total_ram_bytes()),
        }
    }

    /// The same Mac can run Qwen 4B and still reject Holo 9B.
    #[test]
    fn memory_report_for_a_16_gib_mac() {
        let ram = 16 << 30;
        let qwen = memory_report("qwen3.5:4b", ram).unwrap();
        assert!(qwen.fits);
        assert_eq!(qwen.estimate_mib, 3482);
        let holo = memory_report("hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M", ram).unwrap();
        assert!(!holo.fits);
        assert_eq!(holo.estimate_mib, 6554);
        assert_eq!(holo.limit_mib, 5734);
        assert_eq!(qwen.limit_mib, holo.limit_mib);
        assert_eq!(memory_report("custom", ram), None);
        assert_eq!(memory_report("qwen3.5:4b", 0), None);
    }

    /// The reference capture (`docs/reference/ollama-http.md` §4), with Qwen listing no vision.
    #[test]
    fn installed_lists_names_and_vision() {
        let tags = json!({"models": [
            {"name": "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M",
             "model": "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M",
             "details": {"parameter_size": "8.95B"},
             "capabilities": ["tools", "thinking", "completion", "vision"]},
            {"name": "qwen3.5:9b", "model": "qwen3.5:9b", "capabilities": ["completion"]}
        ]});
        assert_eq!(
            installed(&tags),
            [
                model("hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M", true),
                model("qwen3.5:9b", false),
            ]
        );
    }

    /// Older Ollama versions list no capabilities, and a body that is not a list lists nothing.
    #[test]
    fn installed_without_capabilities_is_not_vision() {
        assert_eq!(
            installed(&json!({"models": [{"name": "llava:7b"}]})),
            [model("llava:7b", false)]
        );
        assert_eq!(installed(&json!({})), []);
        assert_eq!(installed(&json!({"models": 3})), []);
        assert_eq!(
            installed(
                &json!({"models": [{"model": "gemma3:4b", "capabilities": ["vision"]}, {"size": 1}]})
            ),
            [model("gemma3:4b", true)]
        );
    }

    /// The address is checked before anything is parsed or contacted.
    #[tokio::test]
    async fn fetch_refuses_a_remote_address() {
        assert_eq!(
            fetch("http://example.com:11434").await,
            Err(TagsError::NotLoopback)
        );
        assert_eq!(fetch("not a url").await, Err(TagsError::NotLoopback));
    }

    #[tokio::test]
    async fn fetch_reports_each_failure() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert_eq!(
            fetch(&format!("http://127.0.0.1:{closed}")).await,
            Err(TagsError::NoAnswer)
        );

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(ResponseTemplate::new(500))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(fetch(&server.uri()).await, Err(TagsError::Status(500)));

        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/plain")
                    .set_body_string("Ollama is running"),
            )
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(fetch(&server.uri()).await, Err(TagsError::NotTags));

        let body = json!({"models": [{"name": "qwen3.5:9b", "capabilities": ["completion"]}]});
        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body.clone()))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(fetch(&server.uri()).await, Ok(body));
    }
}
