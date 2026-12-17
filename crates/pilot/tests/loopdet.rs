use wingsuit_pilot::loopdet::{LoopDetector, LoopVerdict};

#[test]
fn third_repeat_is_loop() {
    let mut d = LoopDetector::new(3);
    assert_eq!(d.observe(1, "click:Save"), LoopVerdict::Ok);
    assert_eq!(d.observe(1, "click:Save"), LoopVerdict::Ok);
    assert_eq!(d.observe(1, "click:Save"), LoopVerdict::Loop { repeats: 3 });
}

#[test]
fn limit_is_honored_for_consecutive_repeats() {
    let mut d = LoopDetector::new(5);
    for _ in 0..4 {
        assert_eq!(d.observe(7, "scroll"), LoopVerdict::Ok);
    }
    assert_eq!(d.observe(7, "scroll"), LoopVerdict::Loop { repeats: 5 });
}

#[test]
fn different_actions_ok() {
    let mut d = LoopDetector::new(3);
    assert_eq!(d.observe(1, "click:A"), LoopVerdict::Ok);
    assert_eq!(d.observe(1, "click:B"), LoopVerdict::Ok);
    assert_eq!(d.observe(1, "click:C"), LoopVerdict::Ok);
    assert_eq!(d.observe(2, "click:A"), LoopVerdict::Ok);
    assert_eq!(d.observe(3, "click:A"), LoopVerdict::Ok);
}

#[test]
fn cycle_detected() {
    // State A, action x -> state B -> back to A, action x again.
    let mut d = LoopDetector::new(5);
    assert_eq!(d.observe(0xA, "x"), LoopVerdict::Ok);
    assert_eq!(d.observe(0xB, "y"), LoopVerdict::Ok);
    assert_eq!(d.observe(0xA, "x"), LoopVerdict::Loop { repeats: 2 });
}

#[test]
fn same_state_different_action_after_cycle_is_ok() {
    let mut d = LoopDetector::new(5);
    d.observe(0xA, "x");
    d.observe(0xB, "y");
    assert_eq!(d.observe(0xA, "z"), LoopVerdict::Ok);
}

#[test]
fn reset_clears() {
    let mut d = LoopDetector::new(3);
    d.observe(1, "a");
    d.observe(1, "a");
    d.reset();
    assert_eq!(d.observe(1, "a"), LoopVerdict::Ok);
    assert_eq!(d.observe(1, "a"), LoopVerdict::Ok);
    assert_eq!(d.observe(1, "a"), LoopVerdict::Loop { repeats: 3 });
}

#[test]
fn reset_clears_cycle_memory() {
    let mut d = LoopDetector::new(5);
    d.observe(0xA, "x");
    d.observe(0xB, "y");
    d.reset();
    assert_eq!(d.observe(0xA, "x"), LoopVerdict::Ok);
}

/// Breaks if a task the model works (another round of a game, a step back to a list) is
/// stopped for coming back to a screen it saw before: only the model can tell a new round
/// from going in circles, and it sees its own history.
#[test]
fn a_model_driven_round_that_comes_back_to_the_same_screens_is_no_loop() {
    let mut d = LoopDetector::new(3);
    for round in 0..4 {
        assert_eq!(
            d.observe_in_a_row(0xA, "click:Start"),
            LoopVerdict::Ok,
            "{round}"
        );
        assert_eq!(
            d.observe_in_a_row(0xB, "click:Blue"),
            LoopVerdict::Ok,
            "{round}"
        );
        assert_eq!(
            d.observe_in_a_row(0xC, "click:Again"),
            LoopVerdict::Ok,
            "{round}"
        );
    }
}

/// Breaks if the model can press the same control on a screen it does not change, again and
/// again: that is stuck, whatever the model believes.
#[test]
fn a_model_driven_action_that_changes_nothing_is_a_loop_on_the_limit() {
    let mut d = LoopDetector::new(3);
    assert_eq!(d.observe_in_a_row(0xA, "click:Save"), LoopVerdict::Ok);
    assert_eq!(d.observe_in_a_row(0xA, "click:Save"), LoopVerdict::Ok);
    assert_eq!(
        d.observe_in_a_row(0xA, "click:Save"),
        LoopVerdict::Loop { repeats: 3 }
    );
}

#[test]
fn another_action_in_between_starts_the_count_again() {
    let mut d = LoopDetector::new(3);
    d.observe_in_a_row(0xA, "click:Save");
    d.observe_in_a_row(0xA, "click:Save");
    assert_eq!(d.observe_in_a_row(0xA, "type:Name"), LoopVerdict::Ok);
    assert_eq!(d.observe_in_a_row(0xA, "click:Save"), LoopVerdict::Ok);
    assert_eq!(d.observe_in_a_row(0xA, "click:Save"), LoopVerdict::Ok);
}

#[test]
fn reset_clears_the_run_in_a_row() {
    let mut d = LoopDetector::new(3);
    d.observe_in_a_row(0xA, "click:Save");
    d.observe_in_a_row(0xA, "click:Save");
    d.reset();
    assert_eq!(d.observe_in_a_row(0xA, "click:Save"), LoopVerdict::Ok);
}
