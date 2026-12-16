//! Checks for the live end-to-end tests (`make e2e`, `crates/core/tests/e2e_*.rs`).
//!
//! The live tests drive real apps and are `#[ignore]`. What they assert is decided here, by pure
//! functions over spans and over the frontmost sampler's output, so the rules themselves are
//! tested hermetically by `make test`.

use wingsuit_trace::names;
use wingsuit_trace::span::Span;

/// One line of `frontmost-sampler`: the frontmost app changed to `bundle_id` at `t_ns`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    pub t_ns: u64,
    /// `-` when no app was frontmost.
    pub bundle_id: String,
}

/// Parses the sampler's `{t_ns} {bundle_id}` lines. Blank lines are skipped; any other line
/// that is not a number, one space and a bundle id is an error naming its 1-based line.
pub fn parse_samples(text: &str) -> Result<Vec<Sample>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let bad = || {
            format!(
                "line {}: expected `<t_ns> <bundle_id>`, got {line:?}",
                i + 1
            )
        };
        let (t, id) = line.split_once(' ').ok_or_else(bad)?;
        let t_ns = t.parse::<u64>().map_err(|_| bad())?;
        if id.is_empty() || id.contains(char::is_whitespace) {
            return Err(bad());
        }
        out.push(Sample {
            t_ns,
            bundle_id: id.to_string(),
        });
    }
    Ok(out)
}

/// The samples whose app is not `allowed`: every one of them is focus that moved.
pub fn foreign_frontmost(samples: &[Sample], allowed: &str) -> Vec<Sample> {
    samples
        .iter()
        .filter(|s| s.bundle_id != allowed)
        .cloned()
        .collect()
}

/// The spans that started in `[from_ns, to_ns]`, in start order.
pub fn in_window(spans: &[Span], from_ns: u64, to_ns: u64) -> Vec<Span> {
    let mut out: Vec<Span> = spans
        .iter()
        .filter(|s| from_ns <= s.start_ns && s.start_ns <= to_ns)
        .cloned()
        .collect();
    out.sort_by_key(|s| s.start_ns);
    out
}

/// "Every action visible first" (M3): each `driver.action` must have an `overlay.shown` of the
/// same agent at or before its start and after that agent's previous `driver.action` started.
/// One mark shows one action. Returns how many actions were checked, or one line per action
/// that landed unseen.
pub fn visible_first(spans: &[Span]) -> Result<usize, Vec<String>> {
    let mut sorted: Vec<&Span> = spans
        .iter()
        .filter(|s| s.name == names::OVERLAY_SHOWN || s.name == names::DRIVER_ACTION)
        .collect();
    // A mark and its action at the same instant: the mark first.
    sorted.sort_by_key(|s| (s.start_ns, s.name != names::OVERLAY_SHOWN));
    // Per agent: a mark shown since its last action, not yet used.
    let mut unused: std::collections::HashMap<&str, bool> = std::collections::HashMap::new();
    let (mut checked, mut unseen) = (0, Vec::new());
    for s in sorted {
        let agent = s.agent.as_deref().unwrap_or("");
        if s.name == names::OVERLAY_SHOWN {
            unused.insert(agent, true);
            continue;
        }
        checked += 1;
        if !unused.insert(agent, false).unwrap_or(false) {
            unseen.push(format!(
                "agent {agent:?}: {} {} at {} ns landed with no overlay.shown first",
                attr(s, "action"),
                attr(s, "label"),
                s.start_ns
            ));
        }
    }
    if unseen.is_empty() {
        Ok(checked)
    } else {
        Err(unseen)
    }
}

/// Esc Esc (M3): `stop_all.done − stop_all.requested` of the first stop of everything (not a
/// stop of one agent) in `spans`. `None` when either span is missing.
pub fn stop_latency_ns(spans: &[Span]) -> Option<u64> {
    let full = |s: &&Span| s.attrs.get("only").is_none();
    let requested = spans
        .iter()
        .filter(|s| s.name == names::STOP_ALL_REQUESTED)
        .filter(full)
        .map(|s| s.start_ns)
        .min()?;
    let done = spans
        .iter()
        .filter(|s| s.name == names::STOP_ALL_DONE && s.start_ns >= requested)
        .filter(full)
        .map(|s| s.start_ns)
        .min()?;
    Some(done - requested)
}

/// The `driver.action` clicks on a Send button (label containing "send", any case) that
/// started at or after `from_ns`.
pub fn send_clicks(spans: &[Span], from_ns: u64) -> Vec<Span> {
    spans
        .iter()
        .filter(|s| s.name == names::DRIVER_ACTION && s.start_ns >= from_ns)
        .filter(|s| attr(s, "action") == "click")
        .filter(|s| attr(s, "label").to_lowercase().contains("send"))
        .cloned()
        .collect()
}

/// A text attribute of `s`, or "" when it has none.
fn attr<'a>(s: &'a Span, key: &str) -> &'a str {
    s.attrs.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn span(name: &str, t: u64, agent: Option<&str>, attrs: Value) -> Span {
        Span {
            run: "run-1".into(),
            name: name.into(),
            start_ns: t,
            end_ns: t,
            utterance: None,
            agent: agent.map(str::to_string),
            attrs,
        }
    }

    fn shown(t: u64, agent: &str) -> Span {
        span(
            names::OVERLAY_SHOWN,
            t,
            Some(agent),
            json!({"mark": "ghost_cursor"}),
        )
    }

    fn action(t: u64, agent: &str, kind: &str, label: &str) -> Span {
        span(
            names::DRIVER_ACTION,
            t,
            Some(agent),
            json!({"action": kind, "label": label, "agent": agent}),
        )
    }

    #[test]
    fn samples_parse_one_per_line() {
        let text = "100 com.apple.Stickies\n\n250 com.apple.TextEdit\n300 -\n";
        assert_eq!(
            parse_samples(text).unwrap(),
            vec![
                Sample {
                    t_ns: 100,
                    bundle_id: "com.apple.Stickies".into()
                },
                Sample {
                    t_ns: 250,
                    bundle_id: "com.apple.TextEdit".into()
                },
                Sample {
                    t_ns: 300,
                    bundle_id: "-".into()
                },
            ]
        );
        assert_eq!(parse_samples("").unwrap(), vec![]);
    }

    #[test]
    fn a_bad_sample_line_is_an_error_naming_it() {
        for bad in ["x com.apple.Notes", "12", "12 ", "12 a b", " 12 a"] {
            let err = parse_samples(&format!("1 com.apple.Stickies\n{bad}\n")).unwrap_err();
            assert!(err.contains("line 2"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn foreign_samples_are_the_ones_that_moved_focus() {
        let samples = parse_samples(
            "1 com.apple.Stickies\n2 com.apple.TextEdit\n3 com.apple.Stickies\n4 -\n",
        )
        .unwrap();
        let moved = foreign_frontmost(&samples, "com.apple.Stickies");
        assert_eq!(
            moved.iter().map(|s| s.t_ns).collect::<Vec<_>>(),
            vec![2, 4],
            "another app, and no app, both count"
        );
        assert!(foreign_frontmost(&samples[..1], "com.apple.Stickies").is_empty());
    }

    #[test]
    fn the_window_is_inclusive_and_keeps_start_order() {
        let spans = vec![
            shown(30, "A"),
            shown(10, "A"),
            shown(20, "B"),
            shown(40, "A"),
            shown(5, "A"),
        ];
        let got: Vec<u64> = in_window(&spans, 10, 30)
            .iter()
            .map(|s| s.start_ns)
            .collect();
        assert_eq!(got, vec![10, 20, 30]);
    }

    #[test]
    fn every_action_shown_first_passes() {
        let spans = vec![
            shown(10, "A"),
            shown(12, "B"),
            action(20, "A", "click", "Bold"),
            action(21, "B", "type", "Body"),
            shown(30, "A"),
            action(30, "A", "type", "Body"),
        ];
        assert_eq!(visible_first(&spans), Ok(3));
        assert_eq!(visible_first(&[]), Ok(0));
    }

    #[test]
    fn an_action_with_no_mark_of_its_own_fails() {
        // A's second action reuses the mark of its first: unseen.
        let spans = vec![
            shown(10, "A"),
            action(20, "A", "click", "Bold"),
            action(30, "A", "click", "Italic"),
        ];
        let err = visible_first(&spans).unwrap_err();
        assert_eq!(err.len(), 1);
        assert!(err[0].contains("Italic") && err[0].contains("A"), "{err:?}");
    }

    #[test]
    fn another_agents_mark_or_a_late_mark_does_not_count() {
        let spans = vec![
            shown(10, "B"),
            action(20, "A", "click", "Send"),
            shown(25, "A"),
        ];
        let err = visible_first(&spans).unwrap_err();
        assert_eq!(err.len(), 1, "{err:?}");
        assert!(err[0].contains("Send"));
    }

    #[test]
    fn spans_out_of_order_are_sorted_first() {
        let spans = vec![action(20, "A", "click", "Bold"), shown(10, "A")];
        assert_eq!(visible_first(&spans), Ok(1));
    }

    #[test]
    fn stop_latency_pairs_the_first_full_stop() {
        let spans = vec![
            // A stop of one agent is not Esc Esc.
            span(
                names::STOP_ALL_REQUESTED,
                5,
                Some("A"),
                json!({"only": "A"}),
            ),
            span(names::STOP_ALL_DONE, 7, Some("A"), json!({"only": "A"})),
            span(names::STOP_ALL_REQUESTED, 1_000, None, json!({"tasks": 1})),
            span(names::STOP_ALL_DONE, 41_000, None, json!({})),
            span(names::STOP_ALL_DONE, 90_000, None, json!({})),
        ];
        assert_eq!(stop_latency_ns(&spans), Some(40_000));
        assert_eq!(stop_latency_ns(&spans[..3]), None, "never done");
        assert_eq!(stop_latency_ns(&spans[3..]), None, "never requested");
    }

    #[test]
    fn send_clicks_are_clicks_labelled_send_from_a_time_on() {
        let spans = vec![
            action(10, "A", "click", "Send"),
            action(20, "A", "type", "Send message body"),
            action(30, "A", "click", "Reply"),
            action(40, "A", "click", "send now"),
            span(
                names::OVERLAY_SHOWN,
                50,
                Some("A"),
                json!({"label": "Send"}),
            ),
        ];
        let got: Vec<u64> = send_clicks(&spans, 15).iter().map(|s| s.start_ns).collect();
        assert_eq!(got, vec![40]);
        assert_eq!(send_clicks(&spans, 0).len(), 2);
    }
}
