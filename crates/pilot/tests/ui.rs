use std::sync::Arc;

use wingsuit_pilot::copy::{borrow, waiting_bar};
use wingsuit_pilot::ui::*;
use wingsuit_proto::messages::{
    AgentDot, AgentState, BarButton, BarFeedback, BarKind, BarState, CoreMsg, Mark,
};
use wingsuit_proto::screen::Rect;

fn dot(agent: &str, state: AgentState) -> AgentDot {
    AgentDot {
        agent: agent.into(),
        state,
    }
}

#[test]
fn bar_builders_match_pdf_states() {
    let idle = bar_idle();
    assert_eq!(idle.kind, BarKind::Idle);
    assert_eq!(idle.text, "");
    assert_eq!(
        (idle.detail, idle.button, idle.countdown_ms),
        (None, None, None)
    );
    assert!(idle.agents.is_empty());

    let listening = bar_listening("one two three four five six seven eight");
    assert_eq!(listening.kind, BarKind::Listening);
    assert_eq!(listening.text, "three four five six seven eight");
    assert_eq!((listening.button, listening.countdown_ms), (None, None));

    let thinking = bar_thinking("Finding Q4 totals");
    assert_eq!(thinking.kind, BarKind::Thinking);
    assert_eq!(thinking.text, "Finding Q4 totals");
    assert_eq!((thinking.button, thinking.countdown_ms), (None, None));

    let acting = bar_acting("A", "Clicking Reply", 1, 3);
    assert_eq!(acting.kind, BarKind::Acting);
    assert_eq!(acting.text, "Clicking Reply");
    assert_eq!(acting.detail.as_deref(), Some("1 / 3"));
    assert_eq!(acting.button, Some(BarButton::Stop));
    assert_eq!(acting.countdown_ms, None);
    assert_eq!(acting.agents, vec![dot("A", AgentState::Working)]);

    let dots = vec![dot("A", AgentState::Working), dot("B", AgentState::Waiting)];
    let agents = bar_agents(dots.clone(), "A replying, B waiting for you");
    assert_eq!(agents.kind, BarKind::Agents);
    assert_eq!(agents.text, "A replying, B waiting for you");
    assert_eq!(agents.agents, dots);
    assert_eq!(
        (agents.button, agents.countdown_ms, agents.detail),
        (Some(BarButton::Stop), None, None)
    );

    let waiting = bar_waiting("B", "Which one? 1–4");
    assert_eq!(waiting.kind, BarKind::Waiting);
    assert_eq!(waiting.text, "Which one?");
    assert_eq!(waiting.detail.as_deref(), Some("1–4"));
    assert_eq!(waiting.agents, vec![dot("B", AgentState::Waiting)]);
    assert_eq!((waiting.button, waiting.countdown_ms), (None, None));

    let hint = bar_waiting("B", &waiting_bar("Which column?", 2));
    assert_eq!(hint.text, "Which column?");
    assert_eq!(hint.detail.as_deref(), Some("1 or 2"));
    // No hint after the question, or no question at all: everything stays in `text`.
    let bare = bar_waiting("B", "Which one?");
    assert_eq!((bare.text.as_str(), bare.detail), ("Which one?", None));
    let statement = bar_waiting("B", &borrow("Mail"));
    assert_eq!(statement.text, borrow("Mail"));
    assert_eq!(statement.detail, None);

    let confirm = bar_confirm("A", "Sending to Dana in 3 s", 3000);
    assert_eq!(confirm.kind, BarKind::Confirm);
    assert_eq!(confirm.text, "Sending to Dana in 3 s");
    assert_eq!(confirm.button, Some(BarButton::Stop));
    assert_eq!(confirm.countdown_ms, Some(3000));
    assert_eq!(confirm.agents, vec![dot("A", AgentState::Confirm)]);

    let paused = bar_paused("A", "Agent A paused in Mail");
    assert_eq!(paused.kind, BarKind::Paused);
    assert_eq!(paused.text, "Agent A paused in Mail");
    assert_eq!(paused.button, Some(BarButton::Resume));
    assert_eq!(paused.countdown_ms, None);
    assert_eq!(paused.agents, vec![dot("A", AgentState::Paused)]);
}

#[test]
fn waiting_messages_carry_meaning_without_changing_legacy_or_countdown_bars() {
    let answer = "The title is “What now?”";
    let question = "Please name one calendar.";
    let problem = "Access denied.";
    for (bar, kind, words) in [
        (bar_answer("R", answer), BarFeedback::Answer, answer),
        (bar_waiting("R", question), BarFeedback::Question, question),
        (bar_problem("R", problem), BarFeedback::Problem, problem),
    ] {
        assert_eq!(bar.feedback, Some(kind));
        assert_eq!(bar.text, words);
        assert_eq!(bar.detail, None);
        let wire = serde_json::to_value(CoreMsg::Bar(bar.clone())).unwrap();
        assert_eq!(wire["feedback"], serde_json::to_value(kind).unwrap());
        assert_eq!(
            serde_json::from_value::<CoreMsg>(wire).unwrap(),
            CoreMsg::Bar(bar)
        );
    }
    let countdown = bar_confirm("R", "Review", 4700);
    let wire = serde_json::to_value(&countdown).unwrap();
    assert!(wire.get("feedback").is_none());
    assert_eq!(wire["countdown_ms"], 4700);
    assert_eq!(serde_json::from_value::<BarState>(wire).unwrap(), countdown);
}

#[test]
fn listening_keeps_the_last_six_words_and_collapses_spaces() {
    assert_eq!(bar_listening("a  b\tc").text, "a b c");
    assert_eq!(bar_listening("a b c d e f").text, "a b c d e f");
    assert_eq!(bar_listening("").text, "");
    assert_eq!(bar_listening("   ").text, "");
}

#[test]
fn recording_ui_collects() {
    let ui = RecordingUi::default();
    assert!(ui.msgs().is_empty());
    ui.send(CoreMsg::Bar(bar_idle()));
    ui.send(CoreMsg::Speak { text: "hi".into() });
    ui.send(CoreMsg::Bar(bar_thinking("Finding Q4 totals")));
    let mark = Mark::Circle {
        rect: Rect {
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
        },
    };
    ui.send(CoreMsg::OverlayDraw {
        id: 7,
        mark: mark.clone(),
        ttl_ms: Some(4000),
    });
    ui.send(CoreMsg::OverlayClear { id: None });

    assert_eq!(ui.msgs().len(), 5);
    let bars: Vec<BarState> = ui.bars();
    assert_eq!(bars.len(), 2);
    assert_eq!(bars[0].kind, BarKind::Idle);
    assert_eq!(bars[1].kind, BarKind::Thinking);
    assert_eq!(ui.marks(), vec![mark]);

    ui.clear();
    assert!(ui.msgs().is_empty() && ui.bars().is_empty() && ui.marks().is_empty());
}

#[test]
fn recording_ui_works_through_a_shared_trait_object() {
    let ui = Arc::new(RecordingUi::default());
    let out: Arc<dyn UiOut> = ui.clone();
    out.send(CoreMsg::Bar(bar_idle()));
    assert_eq!(ui.bars().len(), 1);
    assert_eq!(out.review_epoch(), Some(0));
}

#[test]
fn null_ui_swallows_everything() {
    let out: Arc<dyn UiOut> = Arc::new(NullUi);
    out.send(CoreMsg::Bar(bar_idle()));
    assert_eq!(out.review_epoch(), None);
    let wrapped = wingsuit_pilot::notice::NoticeUi::new(out);
    assert_eq!(wrapped.review_epoch(), None);
}

#[test]
fn mark_ids_count_up_from_one() {
    let ids = MarkIds::default();
    assert_eq!(ids.next(), 1);
    assert_eq!(ids.next(), 2);
    assert_eq!(ids.next(), 3);
}
