//! Local-only mode and the web rule: an address or a lookup the user asks for is their own
//! browsing, in their own browser, so local-only does not block it. Wingsuit itself sends
//! nothing: no model is asked.
//!
//! Hermetic: a fake opener, driver, picker and language models.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use wingsuit_core::config::Config;
use wingsuit_core::convert;
use wingsuit_decide::{DecideError, FakeDecider, Router};
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::router::LlmRouter;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::pilot::{Pilot, PilotDeps};
use wingsuit_pilot::ui::RecordingUi;
use wingsuit_pilot::web::{Browser, OpenMode, Opener};
use wingsuit_proto::clock::now_ns;
use wingsuit_trace::{MemorySink, Tracer};

#[derive(Default)]
struct FakeOpener(Mutex<Vec<String>>);

#[async_trait]
impl Opener for FakeOpener {
    async fn open(
        &self,
        url: &str,
        _browser: Option<Browser>,
        _mode: OpenMode,
    ) -> Result<(), String> {
        self.0.lock().unwrap().push(url.into());
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn local_only_still_opens_the_page_the_user_asks_for() {
    let mut cfg = Config::default();
    cfg.privacy.local_only = true;
    cfg.privacy.cloud_consent = true;
    assert!(!convert::cloud_allowed(&cfg));

    let cloud = Arc::new(FakeLlm::new(vec![]));
    let local = Arc::new(FakeLlm::new(vec![]));
    let llm = Arc::new(LlmRouter::new(
        convert::llm_config(&cfg),
        Some(cloud.clone()),
        local.clone(),
        convert::cloud_allowed(&cfg),
    ));
    let decider = Arc::new(FakeDecider::new(|_| {
        Err(DecideError::Http("no picker in this test".into()))
    }));
    let tracer = Tracer::new("test", Arc::new(MemorySink::new()));
    let opener = Arc::new(FakeOpener::default());
    let pilot = Pilot::spawn_opening(
        PilotDeps {
            driver: Arc::new(FakeDriver::default()),
            router: Arc::new(Router::new(
                decider.clone(),
                decider.clone(),
                tracer.clone(),
            )),
            ui: Arc::new(RecordingUi::default()),
            tracer,
            cfg: Arc::new(convert::pilot_config(&cfg)),
            llm: Some(tokio::sync::watch::channel(llm).1),
            ocr: None,
            skills: None,
            facts: None,
        },
        Some(opener.clone()),
    );

    for text in ["open example.com", "look up octopus on wikipedia"] {
        pilot
            .tx
            .send(PilotEvent::Typed {
                text: text.into(),
                t_ns: now_ns(),
                task: None,
            })
            .await
            .unwrap();
        assert!(pilot.idle(Duration::from_secs(60)).await);
    }

    assert_eq!(
        *opener.0.lock().unwrap(),
        [
            "https://example.com",
            "https://en.wikipedia.org/wiki/Special:Search?search=octopus"
        ]
    );
    assert!(decider.requests().is_empty());
    assert!(cloud.requests().is_empty() && local.requests().is_empty());
}
