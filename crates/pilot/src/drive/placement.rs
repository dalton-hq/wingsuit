//! Distinguish adding an item for later from acting on the current item.
use super::*;

pub(super) const GUIDE: &str = "If the exact item is already visible, use its row directly. Otherwise search for it. For an unnumbered search box, mouse_click the box and type a short lowercase search query without n in the same batch. Check suggestions before pressing Return. Right-click the matching row title using its image coordinates. In its menu choose the exact add action, using its displayed shortcut while open if available. Never advance, start, skip or replace the current item to do this. Check the destination once before finishing. Do not add twice.";
pub(super) const PROOF: &str = "Require the requested item in the destination at the requested position, or a clear app confirmation tied to that item and destination. A search result, changed current item, shortcut, or the agent's own report is insufficient. Cite the item and the visible destination or confirmation in reason. If unsure, inspect the destination without repeating the action.";

pub(super) fn requested(text: &str) -> bool {
    let lower = text.to_lowercase();
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let has = |choices: &[&str]| words.iter().any(|word| choices.contains(word));
    if has(&[
        "add", "put", "place", "insert", "append", "move", "schedule",
    ]) && has(&["queue", "later", "playlist", "backlog", "watchlist"])
    {
        return true;
    }
    if has(&["put", "set"]) && words.windows(2).any(|w| w == ["up", "next"]) {
        return true;
    }
    if let Some(play) = words.iter().position(|w| *w == "play") {
        let item = &words[play + 1..];
        if let Some(next) = item.iter().position(|w| *w == "next") {
            let before = &item[..next];
            let after = item.get(next + 1).copied();
            if before.is_empty()
                || before.ends_with(&["as", "the"])
                || (before != ["the"]
                    && matches!(after, None | Some("on" | "in" | "please" | "after")))
            {
                return true;
            }
        }
    }
    // A queue named as the object of a read or removal is not an insertion.
    words.iter().enumerate().any(|(i, word)| {
        matches!(*word, "queue" | "enqueue" | "cue")
            && i + 1 < words.len()
            && (i == 0
                || !matches!(
                    words[i - 1],
                    "the"
                        | "a"
                        | "my"
                        | "our"
                        | "this"
                        | "in"
                        | "from"
                        | "show"
                        | "open"
                        | "clear"
                        | "read"
                        | "view"
                ))
    })
}

pub(super) fn menu<'a>(obs: &'a Observed, act: &'a Act) -> Option<&'a [String]> {
    match act.verb {
        Verb::Menu => act.path.as_deref(),
        Verb::Key => command_of(obs, act.keys.as_deref()?).map(|m| m.path.as_slice()),
        _ => None,
    }
}

pub(super) fn repeatable(path: &[String]) -> bool {
    path.last().is_some_and(|label| {
        matches!(
            label.trim().trim_end_matches('…').to_lowercase().as_str(),
            "search" | "find" | "filter" | "select all"
        )
    })
}

pub(super) fn conflicts(obs: &Observed, act: &Act, picture: Option<Picture>) -> bool {
    let label = match act.verb {
        Verb::Click if press_of(act) != Some(Press::Right) => {
            let target = act.n.and_then(|n| element(obs, n)).or_else(|| {
                let (x, y) = picture?.point(act.at?)?;
                obs.at(x, y)
            });
            if target.is_some_and(candidates::window_button) {
                return true;
            }
            target.map(|e| e.label.as_str())
        }
        _ => menu(obs, act).and_then(|p| p.last()).map(String::as_str),
    };
    label.is_some_and(|s| {
        matches!(
            s.trim().to_lowercase().as_str(),
            "next"
                | "previous"
                | "skip"
                | "advance"
                | "start now"
                | "play"
                | "play now"
                | "next item"
                | "next track"
                | "next song"
                | "skip to next"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{Picture, Rect, repeatable, requested};

    #[test]
    fn label_centers_use_the_current_picture_on_offset_displays() {
        let image = Picture {
            area: Rect {
                x: -400.,
                y: 60.,
                w: 300.,
                h: 200.,
            },
            size: (600, 400),
        };
        let label = Rect {
            x: -300.,
            y: 80.,
            w: 60.,
            h: 20.,
        };
        assert_eq!(image.label_center(label), Some([260, 60]));
        assert_eq!(image.point([260., 60.]), Some(label.center()));
        assert_eq!(image.label_center(Rect::default()), None);
    }

    #[test]
    fn allow_repeated_search_edits_but_not_repeated_adds() {
        assert!(repeatable(&["Edit".into(), "Search".into()]));
        assert!(repeatable(&["Edit".into(), "Select All".into()]));
        assert!(!repeatable(&["Jobs".into(), "Add to queue".into()]));
    }

    #[test]
    fn distinguish_placement_from_navigation_and_reading() {
        for request in [
            "Queue the report next",
            "In the task manager, queue job 42",
            "Could you cue the first recording?",
            "Add the issue to the backlog",
            "Put the job up next",
            "Play the morning report as the next recording",
            "Please play the second episode next on my laptop",
        ] {
            assert!(requested(request), "{request}");
        }
        for request in [
            "What is next in the queue?",
            "Open the queue and show the next job",
            "Move to the next page",
            "Set a reminder for next week",
            "Advance to the next job",
            "Play the next song",
            "Play the next episode",
            "Play a recording next week",
        ] {
            assert!(!requested(request), "{request}");
        }
    }
}
