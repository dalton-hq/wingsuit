//! Every cloud model fails: the task goes on with a model on this Mac, or ends as it always did.

use wingsuit_llm::compat::ListedModel;
use wingsuit_pilot::status::Progress;

use super::*;

/// The local planner of `llm_router`.
const LOCAL_MODEL: &str = "qwen3.5:9b";

/// A local model server that lists `models` and answers through `then`.
struct Installed {
    models: Vec<ListedModel>,
    then: Arc<ScriptLlm>,
}

impl Installed {
    fn with(names: &[&str], then: &Arc<ScriptLlm>) -> Arc<Self> {
        Self::reading(names, true, then)
    }

    /// `vision`: whether the models read images.
    fn reading(names: &[&str], vision: bool, then: &Arc<ScriptLlm>) -> Arc<Self> {
        Arc::new(Self {
            models: names
                .iter()
                .map(|name| ListedModel {
                    id: (*name).into(),
                    vision,
                    ..Default::default()
                })
                .collect(),
            then: then.clone(),
        })
    }
}

#[async_trait]
impl LlmClient for Installed {
    async fn models(&self) -> Result<Vec<ListedModel>, LlmError> {
        Ok(self.models.clone())
    }

    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.then.complete(model, req).await
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.then.stream(model, req, tx).await
    }

    fn provider(&self) -> &'static str {
        "ollama"
    }
}

/// A drive in the Notes window over `cloud`, with `local` on this Mac.
fn over(cloud: Arc<dyn LlmClient>, local: Arc<Installed>) -> (S, Arc<Menus>) {
    let fake = mail_driver();
    fake.add_window(notes());
    let new = menu(&["File", "New Note"], None);
    let menus = Menus::new(fake.clone(), vec![new], new_note);
    let router = llm_router(cloud, local, true);
    let s = llm_step_harness_with_driver(fake, menus.clone(), PilotConfig::default(), router);
    (s, menus)
}

fn phase(host: &RecHost, phase: Progress) -> bool {
    host.phases.lock().unwrap().contains(&phase)
}

/// The step the cloud planned ran once. The local model reads it in the history and finishes.
#[tokio::test(start_paused = true)]
async fn a_task_goes_on_here_without_repeating_its_steps() {
    let press = act(json!({"do": "menu", "path": ["File", "New Note"]}));
    // Every call after the first one fails.
    let cloud = ScriptLlm::new(vec![says(turn("New note", vec![press], false))]);
    let script = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let (s, menus) = over(cloud, Installed::with(&[LOCAL_MODEL], &script));
    let host = RecHost::default();
    let out = drive(&s.ctx, &notes_win(), &goal("new note"), &host).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(menus.pressed.lock().unwrap().len(), 1);
    let models: Vec<String> = script.requests().into_iter().map(|(m, _)| m).collect();
    assert_eq!(models, [LOCAL_MODEL]);
    let seen = script.seen(0);
    let ran = |line: &str| line.contains("New Note") && line.contains('→');
    assert!(seen.lines().any(ran), "{seen}");
    assert!(phase(&host, Progress::PlanLocal));
}

/// A picture of what the last step changed only helps, so a model that reads text can go on.
#[tokio::test(start_paused = true)]
async fn a_text_model_goes_on_after_a_step_that_changed_the_window() {
    let click: Turn = Box::new(|seen: &str| {
        let n = n_of(seen, "Item 1");
        turn("Settling", vec![act(json!({"do": "click", "n": n}))], false).to_string()
    });
    let cloud = ScriptLlm::new(vec![click]);
    let script = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let (mut h, _, win) = ledger_harness(cloud.clone(), true);
    let local = Installed::reading(&[LOCAL_MODEL], false, &script);
    Arc::get_mut(&mut h.s.ctx).unwrap().llm = Some(llm_router(cloud.clone(), local, true));
    drive(&h.s.ctx, &win, &goal("settle the account"), h.host.as_ref()).await;
    assert_eq!(images(&cloud.requests()[1].1), [(1600, 1200)]);
    let reqs = script.requests();
    assert!(!reqs.is_empty());
    assert!(reqs.iter().all(|(_, r)| images(r).is_empty()));
    assert!(phase(&h.host, Progress::PlanLocal));
}

/// A long cooldown moves the task at once, and the turn that got no answer is not counted.
#[tokio::test(start_paused = true)]
async fn a_long_cooldown_moves_the_task_here_at_once() {
    let cloud = Outage::new(
        vec![LlmError::Unavailable(Duration::from_secs(600))],
        ScriptLlm::new(vec![]),
    );
    let script = ScriptLlm::new(vec![says(answer_turn("Checked the window."))]);
    let (s, _) = over(cloud.clone(), Installed::with(&[LOCAL_MODEL], &script));
    let host = RecHost::default();
    let started = tokio::time::Instant::now();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
    assert!(started.elapsed() < Duration::from_secs(600));
    assert_eq!(cloud.asked(), [PLAN_MODEL]);
    assert_eq!(out.turns, 1);
    assert!(phase(&host, Progress::PlanLocal));
    assert!(!phase(&host, Progress::WaitModel));
}

/// A cloud model back in a few seconds is waited for.
#[tokio::test(start_paused = true)]
async fn a_short_cooldown_stays_in_the_cloud() {
    let planner = ScriptLlm::new(vec![says(answer_turn("Checked the window."))]);
    let cloud = Outage::new(
        vec![LlmError::Unavailable(Duration::from_secs(5))],
        planner.clone(),
    );
    let script = ScriptLlm::new(vec![]);
    let (s, _) = over(cloud, Installed::with(&[LOCAL_MODEL], &script));
    let host = RecHost::default();
    drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
    assert_eq!(planner.requests().len(), 1);
    assert!(script.requests().is_empty());
    assert!(phase(&host, Progress::WaitModel));
}

/// With no suitable model installed the person reads the usual error.
#[tokio::test(start_paused = true)]
async fn no_installed_model_ends_with_the_usual_error() {
    let script = ScriptLlm::new(vec![]);
    let local = Installed::with(&["another:4b"], &script);
    let (s, _) = over(ScriptLlm::new(vec![]), local);
    let host = RecHost::default();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_NO_MODEL.into()));
    assert!(script.requests().is_empty());
    assert!(!phase(&host, Progress::PlanLocal));
}

/// A refusal is never taken to another model.
#[tokio::test(start_paused = true)]
async fn a_refusal_stays_a_refusal() {
    let cloud = Outage::new(vec![LlmError::Refused(None)], ScriptLlm::new(vec![]));
    let script = ScriptLlm::new(vec![]);
    let (s, _) = over(cloud, Installed::with(&[LOCAL_MODEL], &script));
    let host = RecHost::default();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
    assert!(matches!(out.end, DriveEnd::Stopped(_)), "{:?}", out.end);
    assert!(script.requests().is_empty());
}
