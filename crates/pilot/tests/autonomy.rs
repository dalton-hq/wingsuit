//! The autonomy pass: obvious commands happen without a model, a number said or typed while an
//! ask is open answers it, and asking comes last.
//!
//! Every test runs on paused tokio time with the fakes: no real app, mic or network.

mod common;

use std::sync::Arc;

// ---------------------------------------------------------------- ruling 1: apps by name

// ---------------------------------------------------------------- ruling 4: answers to an ask

#[test]
fn numbers_and_skips_read_as_answers() {
    use wingsuit_pilot::answer::{AskReply, parse_answer};
    for text in [
        "2",
        "2.",
        "two",
        "Two!",
        "number two",
        "number 2",
        "the second one",
        "The second one.",
        "second",
        "the second",
        "#2",
        "option 2",
        "option two",
        "2nd",
    ] {
        assert_eq!(parse_answer(text), Some(AskReply::Choice(2)), "{text:?}");
    }
    assert_eq!(parse_answer("1"), Some(AskReply::Choice(1)));
    assert_eq!(parse_answer("the first one"), Some(AskReply::Choice(1)));
    assert_eq!(parse_answer("four"), Some(AskReply::Choice(4)));
    for text in [
        "skip",
        "none",
        "cancel",
        "never mind",
        "Never mind.",
        "nevermind",
    ] {
        assert_eq!(parse_answer(text), Some(AskReply::Skip), "{text:?}");
    }
    for text in [
        "open notes",
        "click 2",
        "2 apples",
        "second thoughts",
        "stop",
        "",
        "0",
        "the one",
    ] {
        assert_eq!(parse_answer(text), None, "{text:?}");
    }
}

#[test]
fn the_most_recent_ask_takes_the_answer() {
    use wingsuit_pilot::agent::Asks;
    let asks = Arc::new(Asks::default());
    assert_eq!(asks.latest(), None);
    let a = asks.open("A");
    let b = asks.open("B");
    assert_eq!(asks.latest().as_deref(), Some("B"));
    drop(b);
    assert_eq!(asks.latest().as_deref(), Some("A"), "B's ask is closed");
    drop(a);
    assert_eq!(asks.latest(), None);
}

// ---------------------------------------------------------------- ruling 5: an ask with no frames

// ---------------------------------------------------------------- rulings 2 and 3: ask comes last
