//! The backup model: a turn the main model can't start goes to the backup instead.

use async_trait::async_trait;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::{self, Sender};
use wingsuit_llm::backup::WithBackup;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::router::{LlmConfig, LlmRole, LlmRouter, ModelRef};
use wingsuit_llm::{
    LlmClient, LlmError, LlmEvent, LlmMessage, LlmRequest, LlmResponse, Part, Role, StopReason,
};

fn req() -> LlmRequest {
    LlmRequest {
        system: "s".into(),
        messages: vec![LlmMessage {
            role: Role::User,
            parts: vec![Part::Text("hi".into())],
        }],
        max_tokens: 64,
        effort: None,
        json_schema: None,
    }
}

fn ok(text: &str) -> Result<LlmResponse, LlmError> {
    Ok(LlmResponse {
        text: text.into(),
        stop: StopReason::EndTurn,
        input_tokens: 1,
        cached_tokens: 0,
        output_tokens: 1,
        answered_by: None,
    })
}

/// Waits `wait`, sends `events`, then returns `end`. Records the models it was called with.
struct Script {
    wait: Duration,
    events: Vec<LlmEvent>,
    end: Mutex<Option<Result<LlmResponse, LlmError>>>,
    models: Mutex<Vec<String>>,
}

impl Script {
    fn new(wait: Duration, events: Vec<LlmEvent>, end: Result<LlmResponse, LlmError>) -> Arc<Self> {
        Arc::new(Self {
            wait,
            events,
            end: Mutex::new(Some(end)),
            models: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl LlmClient for Script {
    async fn complete(&self, model: &str, _req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.models.lock().unwrap().push(model.into());
        tokio::time::sleep(self.wait).await;
        self.end.lock().unwrap().take().unwrap()
    }

    async fn stream(
        &self,
        model: &str,
        _req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.models.lock().unwrap().push(model.into());
        tokio::time::sleep(self.wait).await;
        for e in &self.events {
            let _ = tx.send(e.clone()).await;
        }
        self.end.lock().unwrap().take().unwrap()
    }

    fn provider(&self) -> &'static str {
        "script"
    }
}

const OPEN: Duration = Duration::from_millis(200);

async fn stream(c: &WithBackup) -> (Result<LlmResponse, LlmError>, Vec<LlmEvent>) {
    let (tx, mut rx) = mpsc::channel(64);
    let res = c.stream("main-model", &req(), tx).await;
    let mut got = Vec::new();
    while let Ok(e) = rx.try_recv() {
        got.push(e);
    }
    (res, got)
}

#[tokio::test]
async fn a_main_model_that_fails_before_writing_hands_the_turn_to_the_backup() {
    for err in [
        LlmError::Status(529, "overloaded_error: Overloaded".into()),
        LlmError::Status(429, "rate_limit_error".into()),
        LlmError::Status(500, "api_error".into()),
        LlmError::Status(401, "authentication_error".into()),
        LlmError::Http("connection reset".into()),
        LlmError::Timeout,
    ] {
        let main = Script::new(Duration::ZERO, vec![LlmEvent::Working], Err(err.clone()));
        let backup = Arc::new(FakeLlm::new(vec![ok("from the backup")]));
        let c = WithBackup::new(main.clone(), backup.clone(), "backup-model".into(), OPEN);
        let (res, events) = stream(&c).await;
        assert_eq!(res.unwrap().text, "from the backup", "{err:?}");
        assert_eq!(*main.models.lock().unwrap(), ["main-model"]);
        assert_eq!(backup.requests()[0].0, "backup-model");
        let text: String = events
            .iter()
            .filter_map(|e| match e {
                LlmEvent::TextDelta(t) => Some(t.as_str()),
                LlmEvent::Working => None,
            })
            .collect();
        assert_eq!(text, "from the backup");
    }
}

#[tokio::test]
async fn a_main_model_that_already_wrote_keeps_its_error() {
    let main = Script::new(
        Duration::ZERO,
        vec![LlmEvent::TextDelta("{\"act".into())],
        Err(LlmError::Http(
            "stream ended before the message finished".into(),
        )),
    );
    let backup = Arc::new(FakeLlm::new(vec![ok("never")]));
    let c = WithBackup::new(main, backup.clone(), "backup-model".into(), OPEN);
    let (res, _) = stream(&c).await;
    assert!(matches!(res, Err(LlmError::Http(_))), "{res:?}");
    assert!(
        backup.requests().is_empty(),
        "half an answer can't be finished by another model"
    );
}

#[tokio::test]
async fn a_refusal_or_local_only_is_not_retried_elsewhere() {
    for err in [
        LlmError::Refused(None),
        LlmError::Blocked("api.example.com".into()),
    ] {
        let main = Script::new(Duration::ZERO, vec![], Err(err.clone()));
        let backup = Arc::new(FakeLlm::new(vec![ok("never")]));
        let c = WithBackup::new(main, backup.clone(), "backup-model".into(), OPEN);
        let (res, _) = stream(&c).await;
        assert_eq!(res, Err(err));
        assert!(backup.requests().is_empty());
    }
}

#[tokio::test]
async fn a_main_model_that_never_answers_gives_way_to_the_backup() {
    let main = Script::new(Duration::from_secs(30), vec![], ok("too late"));
    let backup = Arc::new(FakeLlm::new(vec![ok("on time")]));
    let c = WithBackup::new(main, backup.clone(), "backup-model".into(), OPEN);
    let started = std::time::Instant::now();
    let (res, events) = stream(&c).await;
    assert_eq!(res.unwrap().text, "on time");
    assert!(started.elapsed() < Duration::from_secs(2));
    // The caller hears that a server is at work the moment the backup takes over.
    assert_eq!(events.first(), Some(&LlmEvent::Working));
}

#[tokio::test]
async fn a_main_model_that_answered_may_think_past_the_opening_wait() {
    let main = Arc::new(Slow {
        open: Duration::from_millis(400),
    });
    let backup = Arc::new(FakeLlm::new(vec![ok("never")]));
    let c = WithBackup::new(main, backup.clone(), "backup-model".into(), OPEN);
    let (res, _) = stream(&c).await;
    assert_eq!(res.unwrap().text, "thought it through");
    assert!(backup.requests().is_empty());
}

/// Says it's working at once, then thinks for `open` before it answers.
struct Slow {
    open: Duration,
}

#[async_trait]
impl LlmClient for Slow {
    async fn complete(&self, _: &str, _: &LlmRequest) -> Result<LlmResponse, LlmError> {
        unreachable!()
    }
    async fn stream(
        &self,
        _: &str,
        _: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let _ = tx.send(LlmEvent::Working).await;
        tokio::time::sleep(self.open).await;
        let _ = tx
            .send(LlmEvent::TextDelta("thought it through".into()))
            .await;
        ok("thought it through")
    }
    fn provider(&self) -> &'static str {
        "slow"
    }
}

#[tokio::test]
async fn complete_falls_back_too() {
    let main = Script::new(
        Duration::ZERO,
        vec![],
        Err(LlmError::Status(503, "busy".into())),
    );
    let backup = Arc::new(FakeLlm::new(vec![ok("backup")]));
    let c = WithBackup::new(main, backup.clone(), "backup-model".into(), OPEN);
    let res = c.complete("main-model", &req()).await.unwrap();
    assert_eq!(res.text, "backup");
    assert_eq!(res.answered_by.as_deref(), Some("backup-model"));
}

/// An answer says which model wrote it when the backup took the turn, so a trace names the
/// model that judged, not the one that was asked. Live 2026-12-19: an audit traced as
/// gemini-3-flash-preview had been answered by the backup, Haiku.
#[tokio::test(start_paused = true)]
async fn an_answer_from_the_backup_names_it() {
    let quota = || Err(LlmError::Status(429, "quota".into()));
    let main = Arc::new(FakeLlm::new(vec![quota(), ok("main")]));
    let backup = Arc::new(FakeLlm::new(vec![ok("b1"), ok("b2"), ok("b3"), ok("b4")]));
    let c = WithBackup::new(main.clone(), backup.clone(), "backup-model".into(), OPEN);
    // Turned away, then resting: the backup answers both, streamed and whole.
    let (res, _) = stream(&c).await;
    assert_eq!(res.unwrap().answered_by.as_deref(), Some("backup-model"));
    let (res, _) = stream(&c).await;
    assert_eq!(res.unwrap().answered_by.as_deref(), Some("backup-model"));
    let res = c.complete("main-model", &req()).await.unwrap();
    assert_eq!(res.answered_by.as_deref(), Some("backup-model"));
    assert_eq!(main.requests().len(), 1);
    // Rested: the main model answers for itself.
    tokio::time::advance(wingsuit_llm::backup::FIRST_REST).await;
    let (res, _) = stream(&c).await;
    let res = res.unwrap();
    assert_eq!((res.text.as_str(), res.answered_by), ("main", None));
}

// ------------------------------------------------------------------ router

fn cfg(backup: Option<&str>) -> LlmConfig {
    LlmConfig {
        backup: backup.map(ModelRef::cloud),
        ..LlmConfig::default()
    }
}

/// The Gemini 4 rule also applies to a backup the user named, so the busy error is returned.
#[tokio::test]
async fn a_fixed_backup_cannot_retry_on_gemini_four() {
    let busy = LlmError::Status(503, "busy".into());
    let main = Arc::new(FakeLlm::new(vec![Err(busy.clone())]));
    let backup = Arc::new(FakeLlm::new(vec![ok("unexpected")]));
    let router = LlmRouter::new(
        cfg(Some("openrouter:google/gemini-4-neon@low")),
        Some(main),
        Arc::new(FakeLlm::new(vec![])),
        true,
    )
    .with_compat("openrouter", backup.clone());
    let (client, model) = router.pick(LlmRole::Plan);
    assert_eq!(client.complete(&model, &req()).await, Err(busy));
    assert!(backup.requests().is_empty());
}

#[tokio::test]
async fn the_router_puts_the_backup_behind_every_cloud_role() {
    let claude = Arc::new(FakeLlm::new(vec![Err(LlmError::Status(
        529,
        "overloaded".into(),
    ))]));
    let or = Arc::new(FakeLlm::new(vec![ok("openrouter answered")]));
    let r = LlmRouter::new(
        cfg(Some("openrouter:google/gemini-3.5-flash")),
        Some(claude.clone()),
        Arc::new(FakeLlm::new(vec![])),
        true,
    )
    .with_compat("openrouter", or.clone());
    let (client, model) = r.pick(LlmRole::Plan);
    assert_eq!(model, "claude-haiku-5-5");
    let res = client.complete(&model, &req()).await.unwrap();
    assert_eq!(res.text, "openrouter answered");
    assert_eq!(or.requests()[0].0, "google/gemini-3.5-flash");
}

/// One turn of `role` through the router, streamed as the loop does: the answer's text.
async fn ask(r: &LlmRouter, role: LlmRole) -> String {
    let (client, model) = r.pick(role);
    let (tx, _rx) = mpsc::channel(256);
    client.stream(&model, &req(), tx).await.unwrap().text
}

/// A model turned away for its rate or its quota (429) rests: its turns go straight to the
/// backup, with no call sure to fail first. It is asked again after the rest, which doubles each
/// time it is still turned away, and works as before once it answers. Live 2026-12-19: Gemini's
/// free tier ran out of the day's 20 requests at 01:35, and every picture turn and audit until
/// 10:00 first spent a call on it. Another model on the same provider is not resting.
#[tokio::test(start_paused = true)]
async fn a_model_turned_away_for_its_quota_rests_while_the_backup_answers() {
    let quota = || {
        Err(LlmError::Status(
            429,
            "You exceeded your current quota, please check your plan and billing details.".into(),
        ))
    };
    let claude = Arc::new(FakeLlm::new(vec![
        quota(),
        ok("opus answered"),
        quota(),
        ok("main is back"),
        ok("main again"),
    ]));
    let or = Arc::new(FakeLlm::new(vec![ok("b1"), ok("b2"), ok("b3"), ok("b4")]));
    let r = LlmRouter::new(
        cfg(Some("openrouter:google/gemini-3.5-flash")),
        Some(claude.clone()),
        Arc::new(FakeLlm::new(vec![])),
        true,
    )
    .with_compat("openrouter", or.clone());
    let called = || -> Vec<String> { claude.requests().into_iter().map(|(m, _)| m).collect() };
    let rest = wingsuit_llm::backup::FIRST_REST;

    assert_eq!(ask(&r, LlmRole::Plan).await, "b1");
    assert_eq!(
        ask(&r, LlmRole::Reason).await,
        "opus answered",
        "not resting"
    );
    assert_eq!(
        ask(&r, LlmRole::Plan).await,
        "b2",
        "resting: straight to the backup"
    );
    assert_eq!(called(), ["claude-haiku-5-5", "claude-opus-5-5"]);

    tokio::time::advance(rest + Duration::from_secs(1)).await;
    assert_eq!(
        ask(&r, LlmRole::Plan).await,
        "b3",
        "asked again, still turned away"
    );
    tokio::time::advance(rest + Duration::from_secs(1)).await;
    assert_eq!(ask(&r, LlmRole::Plan).await, "b4", "the rest doubled");
    assert_eq!(called().len(), 3);

    tokio::time::advance(rest).await;
    assert_eq!(ask(&r, LlmRole::Plan).await, "main is back");
    assert_eq!(
        ask(&r, LlmRole::Plan).await,
        "main again",
        "no rest once it answered"
    );
    assert_eq!(called().len(), 5);
}

#[test]
fn no_backup_when_unset_the_same_model_without_a_key_or_local() {
    let claude: Arc<dyn LlmClient> = Arc::new(FakeLlm::new(vec![]));
    let local: Arc<dyn LlmClient> = Arc::new(FakeLlm::new(vec![]));
    let same = |a: &Arc<dyn LlmClient>, b: &Arc<dyn LlmClient>| Arc::ptr_eq(a, b);

    let r = LlmRouter::new(cfg(None), Some(claude.clone()), local.clone(), true);
    assert!(same(&r.pick(LlmRole::Plan).0, &claude), "unset");

    let r = LlmRouter::new(
        cfg(Some("claude-haiku-5-5")),
        Some(claude.clone()),
        local.clone(),
        true,
    );
    assert!(
        same(&r.pick(LlmRole::Plan).0, &claude),
        "the backup is the main model"
    );
    assert!(
        !same(&r.pick(LlmRole::Reason).0, &claude),
        "Opus backs onto Haiku"
    );

    let r = LlmRouter::new(
        cfg(Some("groq:llama-4-scout")),
        Some(claude.clone()),
        local.clone(),
        true,
    );
    assert!(same(&r.pick(LlmRole::Plan).0, &claude), "no Groq key");

    let r = LlmRouter::new(
        cfg(Some("claude-haiku-5-5")),
        Some(claude.clone()),
        local.clone(),
        false,
    );
    assert!(
        same(&r.pick(LlmRole::Plan).0, &local),
        "no consent: local, never the backup"
    );
}

/// The same model on another account of its provider backs it up, with the account removed.
#[tokio::test]
async fn the_same_model_on_another_account_is_a_backup() {
    let account = "openrouter#3f2b8c1e-9a4d-4e6f-b2a1-0c9d8e7f6a5b";
    let primary = Arc::new(FakeLlm::new(vec![Err(LlmError::Status(
        529,
        "overloaded".into(),
    ))]));
    let other = Arc::new(FakeLlm::new(vec![ok("other account answered")]));
    let mut c = cfg(Some(&format!("{account}:google/gemini-3.5-flash")));
    c.plan.0 = ModelRef::cloud("openrouter:google/gemini-3.5-flash");
    let r = LlmRouter::new(c, None, Arc::new(FakeLlm::new(vec![])), true)
        .with_compat("openrouter", primary.clone())
        .with_compat(account, other.clone());
    assert_eq!(ask(&r, LlmRole::Plan).await, "other account answered");
    assert_eq!(primary.requests()[0].0, "google/gemini-3.5-flash");
    assert_eq!(other.requests()[0].0, "google/gemini-3.5-flash");
}

/// A 429 rests the model on that account only: the same model on another account is still asked.
#[tokio::test(start_paused = true)]
async fn a_rest_holds_for_one_account_only() {
    let account = "openrouter#3f2b8c1e-9a4d-4e6f-b2a1-0c9d8e7f6a5b";
    let quota = || Err(LlmError::Status(429, "quota".into()));
    let primary = Arc::new(FakeLlm::new(vec![quota()]));
    let other = Arc::new(FakeLlm::new(vec![ok("other account answered")]));
    let claude = Arc::new(FakeLlm::new(vec![ok("b1"), ok("b2")]));
    let mut c = cfg(Some("claude-haiku-5-5"));
    c.plan.0 = ModelRef::cloud("openrouter:google/gemini-3.5-flash");
    c.reason.0 = ModelRef::cloud(&format!("{account}:google/gemini-3.5-flash"));
    let r = LlmRouter::new(c, Some(claude), Arc::new(FakeLlm::new(vec![])), true)
        .with_compat("openrouter", primary.clone())
        .with_compat(account, other.clone());
    assert_eq!(ask(&r, LlmRole::Plan).await, "b1", "turned away");
    assert_eq!(ask(&r, LlmRole::Reason).await, "other account answered");
    assert_eq!(ask(&r, LlmRole::Plan).await, "b2", "resting");
    assert_eq!((primary.requests().len(), other.requests().len()), (1, 1));
}

#[test]
fn older_configs_have_no_backup() {
    let mut v = serde_json::to_value(LlmConfig::default()).unwrap();
    v.as_object_mut().unwrap().remove("backup");
    let c: LlmConfig = serde_json::from_value(v).unwrap();
    assert_eq!(c.backup, None);
}
