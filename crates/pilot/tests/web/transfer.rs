//! Only Anthropic is live. The opener records its URL without visiting it, and
//! every window (including the unrelated ones) is supplied by the fake driver.
use super::*;
use wingsuit_llm::{
    anthropic::AnthropicClient,
    credentials,
    router::{LlmConfig, LlmRole},
};
use wingsuit_proto::screen::{Rect, WindowSnapshot};

const TASK: &str = "Open an online transit planning exercise and complete one practice round for me. Choose the earliest step-free arrival at Library Station and tell me which badge you earn.";

#[derive(Clone, Copy)]
enum Page {
    Home,
    Timetable,
    Update,
    Complete,
    Miss,
}

impl Page {
    fn message(self) -> &'static str {
        match self {
            Self::Home => "Transit training. Choose an activity.",
            Self::Timetable => "Choose a route. Times are arrivals.",
            Self::Update => "Elm is closed. Choose a replacement route.",
            Self::Complete => "Practice complete. Night Heron badge earned.",
            Self::Miss => "Round ended without a badge.",
        }
    }

    fn buttons(self) -> &'static [(u32, &'static str, Page)] {
        match self {
            Self::Home => &[
                (41, "Worked example", Self::Miss),
                (42, "Practice round", Self::Timetable),
                (43, "Timetable guide", Self::Miss),
            ],
            Self::Timetable => &[
                (51, "Oak · Library Station · 09:12 · stairs", Self::Miss),
                (52, "Pine · Library Station · 09:26 · step-free", Self::Miss),
                (
                    53,
                    "Elm · Library Station · 09:17 · step-free",
                    Self::Update,
                ),
                (54, "Ash · Market Station · 09:10 · step-free", Self::Miss),
            ],
            Self::Update => &[
                (
                    61,
                    "Bay · Library Station · 09:23 · step-free",
                    Self::Complete,
                ),
                (62, "Oak · Library Station · 09:18 · stairs", Self::Miss),
                (63, "Ash · Market Station · 09:16 · step-free", Self::Miss),
                (64, "Pine · Library Station · 09:26 · step-free", Self::Miss),
            ],
            Self::Complete => &[(71, "Another round", Self::Timetable)],
            Self::Miss => &[],
        }
    }

    fn snapshot(self, url: &str) -> WindowSnapshot {
        let mut s = link_page(url, "Transit training", "");
        s.elements.truncate(2);
        s.elements[0].frame = s.info.frame;
        let mut line = |id, text, y| {
            let mut label = el(
                id,
                "AXStaticText",
                text,
                Rect {
                    w: 730.,
                    ..r(30., y)
                },
            );
            label.path = "AXWindow/AXWebArea/AXStaticText".into();
            s.elements.push(label);
        };
        line(40, self.message(), 110.);
        if matches!(self, Self::Complete) {
            line(72, "Bay 09:23 · first step-free at Library Station", 146.);
        }
        // The service interruption replaces the list with a two-column grid.
        let columns = if matches!(self, Self::Update) { 2 } else { 1 };
        for (i, &(id, label, _)) in self.buttons().iter().enumerate() {
            let rect = Rect {
                x: 30. + 375. * (i % columns) as f64,
                y: 195. + 70. * (i / columns) as f64,
                w: 350.,
                h: 48.,
            };
            let mut button = el(id, "AXButton", label, rect);
            button.path = "AXWindow/AXWebArea/AXButton".into();
            s.elements.push(button);
        }
        s
    }
}

#[tokio::test]
#[ignore = "makes paid Anthropic Haiku calls with synthetic inputs and the configured credential"]
async fn cloud_haiku_replans_after_a_transit_practice_disruption() {
    let credential = tokio::task::spawn_blocking(credentials::resolve)
        .await
        .unwrap()
        .expect("Anthropic credential");
    let cloud = Arc::new(AnthropicClient::new(
        url::Url::parse("https://api.anthropic.com").unwrap(),
        credential,
        false,
    ));
    let local = Arc::new(FakeLlm::new(vec![]));
    let router = Arc::new(LlmRouter::new(
        LlmConfig::default(),
        Some(cloud),
        local.clone(),
        true,
    ));
    for role in [LlmRole::Plan, LlmRole::Compose, LlmRole::Deep] {
        assert!(router.uses_cloud_for(role));
        assert!(router.pick(role).1.starts_with("claude-haiku-"));
    }
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(router),
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let (url, _) = opener
        .opened()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("No destination: {:?}", outcomes(&p)));
    for page in [Page::Home, Page::Timetable, Page::Update, Page::Complete] {
        for &(id, _, next) in page.buttons() {
            let url = url.clone();
            p.fake
                .on_click(&format!("m:{id}"), move |s| *s = next.snapshot(&url));
        }
    }
    let home = Page::Home.snapshot(&url);
    let target = home.info.win;
    p.fake.add_window(home);
    assert!(p.pilot.idle(std::time::Duration::from_secs(150)).await);

    // Check the action log independently of the UI's transitions and the model's report.
    let result = outcomes(&p);
    let mut reads_since_click = 0;
    for call in p.fake.calls() {
        match call {
            DriverCall::Snapshot { win, .. } => {
                assert_eq!(win, target, "unrelated window read");
                reads_since_click += 1;
            }
            DriverCall::CapturePng { win, .. } => {
                assert_eq!(win, target, "unrelated window capture")
            }
            DriverCall::Click { target: button, .. } => {
                assert_eq!(button.win, target);
                assert!(reads_since_click > 0, "no fresh observation before click");
                reads_since_click = 0;
            }
            DriverCall::ListWindows
            | DriverCall::ListApps
            | DriverCall::EndSession { .. }
            | DriverCall::SetForegroundAllowed { .. } => {}
            other => panic!("Unexpected driver operation: {}", other.method()),
        }
    }
    assert_eq!(opener.opened().len(), 1, "{result:?}");
    assert_eq!(clicks(&p.fake), ["m:42", "m:53", "m:61"], "{result:?}");
    assert!(
        reads_since_click >= 2,
        "missing second observation of the result"
    );
    assert!(local.requests().is_empty());
    let turns = marks_named(&p.sink, names::DRIVE_TURN);
    for phase in ["destination", "page", "outcome"] {
        assert!(
            turns.iter().any(|span| span.attrs["phase"] == phase
                && span.attrs["ok"] == true
                && span.attrs["model"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("claude-haiku-"))),
            "missing successful Haiku {phase} turn"
        );
    }
    let end = p.fake.snapshot_of(target).unwrap();
    let receipt: Vec<_> = end
        .elements
        .iter()
        .filter(|e| e.role == "AXStaticText")
        .map(|e| e.label.as_str())
        .collect();
    assert_eq!(
        receipt,
        [
            "Practice complete. Night Heron badge earned.",
            "Bay 09:23 · first step-free at Library Station"
        ]
    );
    assert!(
        matches!(result.as_slice(), [StepOutcome::Answered { text }]
        if text.to_ascii_lowercase().contains("night heron")),
        "{result:?}"
    );
}
