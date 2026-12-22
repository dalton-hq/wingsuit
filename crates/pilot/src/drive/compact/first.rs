//! Resolve a native control or a visible number during the app check.
//! Never let a reply supply an element number or a menu path.
use super::{Observed, mentions, names_path};
use crate::{risk, secrets, verify};
use serde_json::{Value, json};
use wingsuit_eyes::candidates::HIDDEN;

static FORMATS: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("../../prompts/drive-2b-first.json")).unwrap()
});

// Ignore incidental numbers on unrelated screens. In table rows, [n] is
// an element reference supplied by the driver, never evidence for an answer.
pub(in crate::drive) fn reading<T>(goal: &str, lines: &[(String, T)]) -> Option<String> {
    const MAX_BYTES: usize = 1024;
    if lines.iter().map(|(s, _)| s.len() + 1).sum::<usize>() > MAX_BYTES + 1
        || lines
            .iter()
            .any(|(s, _)| s.contains(HIDDEN) || s.contains(['[', ']']))
        || !lines
            .iter()
            .any(|(s, _)| s.bytes().any(|b| b.is_ascii_digit()) && relevant(goal, s))
    {
        return None;
    }
    Some(
        lines
            .iter()
            .map(|(s, _)| s.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn relevant(goal: &str, line: &str) -> bool {
    let question = goal.split('?').next().unwrap_or("");
    line.split(|c: char| !c.is_alphanumeric())
        .any(|word| word.chars().count() >= 4 && mentions(question, &word.to_lowercase()))
}

pub(super) enum Offer<'a> {
    App,
    Control {
        key: &'static str,
        label: &'a str,
        action: Value,
    },
    Scroll,
    Read(&'a str),
}

pub(super) enum Reply {
    Plan(Value),
    Intent(Value),
}

impl<'a> Offer<'a> {
    pub(super) fn for_window(goal: &str, obs: &'a Observed) -> Self {
        if goal.contains('?') {
            return obs.reading.as_deref().map_or(Self::App, Self::Read);
        }
        // Don't turn a later step or a condition into the first operation.
        Self::for_target(goal, first_clause(goal), obs)
    }

    /// An update can begin by canceling the previous request. Only the
    /// update itself may identify a replacement control.
    pub(super) fn updated_control(latest: &str, obs: &'a Observed) -> Option<Self> {
        if obs.page || latest.contains('?') {
            return None;
        }
        // Ambiguous or unavailable buttons still need the permission check.
        // In that case for_target returns App, which offers no direct press.
        if super::named_menu(latest, obs)
            || obs
                .snap
                .elements
                .iter()
                .any(|el| el.role == "AXButton" && mentions(latest, &el.label.to_lowercase()))
        {
            return Some(Self::for_target(latest, latest, obs));
        }
        None
    }

    fn for_target(goal: &str, clause: &str, obs: &'a Observed) -> Self {
        if super::named_menu(goal, obs) {
            let mut named = obs.menus.iter().chain(&obs.unlisted).filter_map(|m| {
                let label = m.path.last()?.trim_end_matches('…');
                (m.path.len() > 1
                    && names_path(goal, &m.path)
                    && mentions(goal, &label.to_lowercase()))
                .then_some((m, label))
            });
            if let Some((menu, label)) = named.next()
                && named.next().is_none()
                && mentions(clause, &label.to_lowercase())
                && obs.menus.contains(menu)
                && menu.enabled
                && !label.contains(HIDDEN)
                && risk::command(menu).is_none()
            {
                return Self::Control {
                    key: "command",
                    label,
                    action: json!({"do":"menu","path":menu.path}),
                };
            }
            return Self::App;
        }

        // Count duplicates before filtering to enabled, visible candidates.
        let mut buttons = obs
            .snap
            .elements
            .iter()
            .filter(|el| el.role == "AXButton" && mentions(goal, &el.label.to_lowercase()));
        if let Some(el) = buttons.next() {
            if buttons.next().is_none()
                && mentions(clause, &el.label.to_lowercase())
                && el.enabled
                && !verify::is_secure(el)
                && !secrets::names_secret(&el.label)
                && !el.label.contains(['"', '\n', '\r'])
                && !risk::rule_floor(&el.label, None)
                && let Some(c) = obs.list.items.iter().find(|c| c.element_idx == el.idx)
                && !c.line.contains(HIDDEN)
                && c.line.contains(&format!("\"{}\"", el.label))
            {
                return Self::Control {
                    key: "button",
                    label: &el.label,
                    action: json!({"do":"click","n":c.n}),
                };
            }
            return Self::App;
        }

        // Match the driver's unnumbered scroll target. A native scroll area
        // can be read-only and have no candidate number.
        let mut regions = obs
            .snap
            .elements
            .iter()
            .filter(|el| el.role.to_lowercase().contains("scroll"));
        if let Some(area) = regions.next()
            && regions.next().is_none()
            && area.role == "AXScrollArea"
            && area.enabled
            && area.frame.intersects(&obs.snap.info.frame)
            && !verify::is_secure(area)
        {
            return Self::Scroll;
        }
        Self::App
    }

    pub(super) fn control_schema(&self) -> Option<Value> {
        let Self::Control { key, label, .. } = self else {
            return None;
        };
        let mut control = FORMATS["control"].clone();
        let props = &mut control["properties"];
        props["button"]["enum"] = json!(["", label]);
        *props = json!({"intent":props["intent"], (*key):props["button"], "risk":props["risk"]});
        control["required"][1] = json!(key);
        control["properties"]["placement"] =
            crate::drive::LOCAL_SCHEMA["properties"]["placement"].clone();
        control["required"]
            .as_array_mut()
            .unwrap()
            .push(json!("placement"));
        Some(control)
    }

    pub(super) fn request(&self, current: &str, goal: &str) -> (Value, String, String) {
        if let Self::Read(lines) = self {
            return (
                FORMATS["read"].clone(),
                include_str!("../../prompts/drive-2b-read.md")
                    .trim()
                    .to_owned(),
                format!("Current app: {current}\n<text>\n{lines}\n</text>\nUser request: {goal}"),
            );
        }
        let text = format!("Current app: {current}\nUser request: {goal}");
        let instructions = if matches!(self, Self::Control { .. }) {
            format!(
                "{} ",
                include_str!("../../prompts/drive-2b-press.md").trim()
            )
        } else {
            String::new()
        };
        let mut prompt = include_str!("../../prompts/drive-2b-first.md")
            .trim()
            .replace("{{control}}", &instructions);
        let mut schema = FORMATS["app"].clone();
        if let Some(control) = self.control_schema() {
            schema["anyOf"][0] = control;
        } else if matches!(self, Self::Scroll) {
            schema = json!({"anyOf":[FORMATS["scroll"],schema["anyOf"][1]]});
            prompt = include_str!("../../prompts/drive-2b-scroll.md")
                .trim()
                .to_owned();
        }
        (schema, prompt, text)
    }

    pub(super) fn resolve(&self, goal: &str, choice: Value) -> Reply {
        let intent = choice["intent"].as_str();
        if let Self::Read(lines) = self {
            // No screen-derived text can authorize an action or become an app name.
            if let Some(answer) = choice["answer"].as_str()
                && choice == json!({"intent":"answer","answer":answer})
                && lines
                    .lines()
                    .any(|line| relevant(goal, line) && visible_number(line, answer))
            {
                return Reply::Plan(json!({"actions":[],"answer":answer,"done":true}));
            }
            return Reply::Intent(if choice == json!({"intent":"explain"}) {
                choice
            } else {
                json!({"intent":"other"})
            });
        }
        if let Some(app) = choice["app"].as_str()
            && choice == json!({"intent":"switch_app","app":app})
        {
            return Reply::Intent(
                json!({"intent":"switch_app","actions":[{"app":app,"do":"open","front":false}]}),
            );
        }
        if let Self::Control { key, label, action } = self
            && intent == Some("use_controls")
        {
            let mut choice = choice;
            let placement = choice
                .as_object_mut()
                .and_then(|v| v.remove("placement"))
                .unwrap_or(json!("none"));
            if choice == json!({"intent":"use_controls",(*key):label,"risk":"none"}) {
                return Reply::Plan(json!({"actions":[action],"done":false,"placement":placement}));
            }
            return Reply::Intent(json!({"intent":"use_controls"}));
        }
        if matches!(self, Self::Scroll)
            && matches!(intent, Some("scroll_up" | "scroll_down"))
            && choice == json!({"intent":intent})
        {
            return Reply::Plan(json!({"actions":[{"do":intent}],"done":false}));
        }
        Reply::Intent(if choice.as_object().is_some_and(|v| v.len() == 1) {
            choice
        } else {
            Value::Null
        })
    }
}

pub(super) fn first_clause(goal: &str) -> &str {
    goal.split(['.', ',', '!', ';', ':', '\n'])
        .next()
        .unwrap_or("")
}

// A suffix of a decimal, a row identifier or part of a signed amount is
// insufficient evidence. Let the full planner handle more complex formats.
fn visible_number(lines: &str, answer: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let valid = answer
        .split_once('.')
        .map_or_else(|| digits(answer), |(a, b)| digits(a) && digits(b));
    valid
        && lines
            .split(|c: char| !c.is_alphanumeric() && !"_.,+−-:/".contains(c))
            .any(|part| part.trim_end_matches([',', '.']) == answer)
}
