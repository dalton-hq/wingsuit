//! End-to-end web tasks with a real pilot and a simulated, changing document.
use super::*;
use wingsuit_proto::screen::WindowSnapshot;

fn stage(url: &str, stage: u32) -> WindowSnapshot {
    let mut s = link_page(url, "Example", "Start");
    s.elements.truncate(2);
    s.elements[0].frame = s.info.frame;
    let status = ["Introduction", "Exercise started", "Exercise completed"][stage as usize];
    let mut e = el(33, "AXStaticText", status, r(20., 115.));
    e.path = "AXWindow/AXWebArea/AXStaticText".into();
    s.elements.push(e);
    let choices: &[(&str, u32)] = match stage {
        0 => &[("Start", 34), ("Instructions", 36)],
        1 => &[("Blue", 35), ("Red", 37)],
        _ => &[("Again", 38)],
    };
    if stage == 1 {
        let mut e = el(
            40,
            "AXStaticText",
            "Which color is the ocean?",
            r(20., 154.),
        );
        e.path = "AXWindow/AXWebArea/AXStaticText".into();
        s.elements.push(e);
    }
    for (idx, (label, id)) in choices.iter().enumerate() {
        let mut button = el(*id, "AXButton", label, r(40. + 100. * idx as f64, 209.));
        button.path = "AXWindow/AXWebArea/AXButton".into();
        s.elements.push(button);
    }
    s
}

fn attach(p: &P, url: &str) {
    for (token, next) in [("m:34", 1), ("m:35", 2), ("m:38", 0)] {
        let url = url.to_owned();
        p.fake
            .on_click(token, move |snap| *snap = stage(&url, next));
    }
    p.fake.add_window(stage(url, 0));
}

const TASK: &str = "Open a way to practice colors and complete one exercise for me";

/// Exercises the actual production model and prompts against synthetic AX
/// observations. No real application, personal screen or website is involved.
/// Run explicitly with --ignored. The provider may charge for this test.
#[tokio::test]
#[ignore = "makes paid Anthropic calls with synthetic text and the configured credential"]
async fn cloud_model_finishes_the_actual_exercise_and_verifies_it() {
    let (p, opener) = cloud_pilot().await;
    let start = std::time::Instant::now();
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let page = opener
        .opened()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("No destination: {:?}", outcomes(&p)));
    attach(&p, &page.0);
    idle(&p).await;
    let result = outcomes(&p);
    let elapsed = start.elapsed();
    println!("Provider + synthetic UI, elapsed {elapsed:.1?}, result {result:?}");
    assert_eq!(clicks(&p.fake), ["m:34", "m:35"]);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert!(
        matches!(result.as_slice(),[StepOutcome::Answered{text}] if text.to_lowercase().contains("complet"))
    );
}

fn prices(url: &str) -> WindowSnapshot {
    let mut s = link_page(url, "Example", "Buy");
    s.elements.truncate(2);
    s.elements[0].frame = s.info.frame;
    for (i, label) in [
        "Morning pass $12",
        "All-day pass $20",
        "Today's hours 09:00–16:30",
    ]
    .iter()
    .enumerate()
    {
        let mut e = el(
            70 + i as u32,
            "AXStaticText",
            label,
            r(112., 125. + i as f64 * 38.),
        );
        e.path = "AXWindow/AXWebArea/AXStaticText".into();
        s.elements.push(e);
    }
    s
}

// Only used by ignored opt-in tests with entirely synthetic inputs.
struct SyntheticObserver(Arc<dyn wingsuit_llm::LlmClient>);
#[async_trait]
impl wingsuit_llm::LlmClient for SyntheticObserver {
    async fn complete(
        &self,
        m: &str,
        q: &wingsuit_llm::LlmRequest,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        let answer = self.0.complete(m, q).await?;
        println!("Synthetic decision: {}", answer.text);
        Ok(answer)
    }
    async fn stream(
        &self,
        model: &str,
        req: &wingsuit_llm::LlmRequest,
        _: tokio::sync::mpsc::Sender<wingsuit_llm::LlmEvent>,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        self.complete(model, req).await
    }
    fn provider(&self) -> &'static str {
        self.0.provider()
    }
}

async fn cloud_pilot() -> (P, Arc<FakeOpener>) {
    use wingsuit_llm::{anthropic::AnthropicClient, credentials, router::LlmConfig};
    let credential = tokio::task::spawn_blocking(credentials::resolve)
        .await
        .unwrap()
        .expect("Anthropic credential");
    let cloud = Arc::new(AnthropicClient::new(
        url::Url::parse("https://api.anthropic.com").unwrap(),
        credential,
        false,
    ));
    let router = Arc::new(LlmRouter::new(
        LlmConfig::default(),
        Some(Arc::new(SyntheticObserver(cloud))),
        Arc::new(FakeLlm::new(vec![])),
        true,
    ));
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(router),
    );
    (p, opener)
}

/// An actual planner and reviewer, entirely synthetic visitor information.
/// The fake opener does not launch the destination the planner proposes.
#[tokio::test]
#[ignore = "makes paid Anthropic calls with synthetic text and the configured credential"]
async fn cloud_model_compares_admission_prices_and_checks_the_difference() {
    let (p, opener) = cloud_pilot().await;
    let start = std::time::Instant::now();
    type_in(&p,"Compare the visitor passes on the Louvre museum website and tell me which is cheaper and by how much").await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let (url, _) = opener
        .opened()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("No destination: {:?}", outcomes(&p)));
    p.fake.add_window(prices(&url));
    idle(&p).await;
    let result = outcomes(&p);
    println!(
        "Provider + synthetic prices, elapsed {:.1?}, result {result:?}",
        start.elapsed()
    );
    assert!(
        matches!(result.as_slice(),[StepOutcome::Answered{text}] if text.to_lowercase().contains("morning") && text.contains('8'))
    );
    assert!(clicks(&p.fake).is_empty() && typed(&p.fake).is_empty());
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}

#[path = "current.rs"]
mod current;
