//! Extra grounding for the local 2B and 4B planners. A document check consumes the same
//! retry and observation ticket as a malformed plan. No action runs during the check.

use super::{
    Act, Effort, LlmMessage, LlmRequest, Observed, Part, Role, TurnAnswer, Verb, element,
    is_document_body, parse_json, system_prompt,
};
use crate::{commit, secrets, skills::Selector, verify};
use serde_json::json;
use wingsuit_llm::ollama::{COMPACT_MODEL, SMALL_MODEL};

mod first;
use first::Offer;
pub(super) use first::reading;

/// Use the tested preset tags only. A custom tag can have different weights or instructions.
pub(super) fn supports(model: &str) -> bool {
    matches!(model, COMPACT_MODEL | SMALL_MODEL)
}

pub(super) const PROMPT: &str = concat!(
    include_str!("../prompts/drive-local.md"),
    "\n",
    include_str!("../prompts/drive-compact.md"),
);

/// Added to the system prompt for the one fresh ask after a failed correction.
pub(super) const RECOVER: &str = include_str!("../prompts/drive-compact-recover.md");

fn latest_words(goal: &str) -> &str {
    goal.rsplit_once(super::ADDITION).map_or(goal, |(_, s)| s)
}

/// A prior edit can precede a new field entry only while the first field
/// still shows that edit. Candidate numbers can change between observations.
pub(super) struct PriorEntry {
    field: Selector,
    value: u64,
}

impl PriorEntry {
    fn digest(text: &str) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut state = DefaultHasher::new();
        text.hash(&mut state);
        state.finish()
    }

    pub(super) fn record(obs: &Observed, act: &Act) -> Option<Self> {
        let el = element(obs, act.n?)?;
        let text = act.text.as_deref()?;
        if obs.page
            || obs.theirs
            || obs.unread
            || text.trim().is_empty()
            || !commit::is_text_role(&el.role)
            || el.label.trim().is_empty()
            || el.value.as_deref() != Some("")
            || is_document_body(&obs.snap.info, el)
            || verify::is_secure(el)
            || secrets::names_secret(&el.label)
        {
            return None;
        }
        Some(Self {
            field: Selector::of(el),
            value: Self::digest(text),
        })
    }

    pub(super) fn can_continue(&self, goal: &str, obs: &Observed) -> bool {
        let Some(previous) = self.field.find_unique(&obs.snap) else {
            return false;
        };
        let Some(value) = previous.value.as_deref() else {
            return false;
        };
        // An exact match in the occupied source and a distinct blank
        // destination rule out retrying a write or filling a cleared field.
        previous.label == self.field.label
            && !verify::is_secure(previous)
            && Self::digest(value) == self.value
            && Literal::candidate(goal, obs, None)
                .is_some_and(|target| !value.contains(target.value))
    }
}

/// Offer a single literal as an option, never as an instruction. The model
/// still has to choose the operation and independently select the field.
struct Literal<'a> {
    n: u32,
    label: &'a str,
    value: &'a str,
    prefix: &'a str,
}

impl<'a> Literal<'a> {
    fn candidate(goal: &'a str, obs: &'a Observed, written: Option<u32>) -> Option<Self> {
        if obs.page || goal.contains(super::ADDITION) {
            return None;
        }
        let mut quotes = goal.match_indices(['"', '“', '”']);
        let (start, open) = quotes.next()?;
        let (end, close) = quotes.next()?;
        if quotes.next().is_some() || !matches!((open, close), ("\"", "\"") | ("“", "”")) {
            return None;
        }
        let value = &goal[start + open.len()..end];
        // Allow room for the entire JSON response in the probe's token budget.
        if value.len() > 96 || value.trim().is_empty() || value.contains(char::is_control) {
            return None;
        }
        // A label in the quoted content or a separate sentence ("Leave the
        // subject alone") cannot identify the destination of this value.
        let boundary = ['.', '!', '?', ';', '\n'];
        let before = goal[..start].rsplit(boundary).next()?;
        let after = goal[end + close.len()..].split(boundary).next()?;
        // Count matches before filtering for blanks. An occupied "Item number"
        // must not redirect an edit to an empty "Item".
        let mut fields = obs.snap.elements.iter().filter(|el| {
            if !commit::is_text_role(&el.role) || el.label.trim().is_empty() {
                return false;
            }
            let label = el.label.to_lowercase();
            mentions(before, &label) || mentions(after, &label)
        });
        let el = fields.next()?;
        let candidate = obs.list.items.iter().find(|c| c.element_idx == el.idx)?;
        if fields.next().is_some()
            || !el.enabled
            || written.is_some_and(|n| n != candidate.n)
            || el.value.as_deref() != Some(if written.is_some() { value } else { "" })
            || is_document_body(&obs.snap.info, el)
            || verify::is_secure(el)
            || secrets::names_secret(&el.label)
            || candidate.line.contains(wingsuit_eyes::candidates::HIDDEN)
            || el.label.contains(['"', '\n', '\r'])
            || !candidate.line.contains(&format!("\"{}\"", el.label))
        {
            return None;
        }
        Some(Self {
            n: candidate.n,
            label: &el.label,
            value,
            prefix: &goal[..start],
        })
    }

    fn mentions_other_field(&self, obs: &Observed) -> bool {
        // Candidate selection already ruled out a second name in the same sentence.
        self.prefix.contains(['.', '!', '?', ';', '\n'])
            && obs.snap.elements.iter().any(|el| {
                commit::is_text_role(&el.role)
                    && el.label != self.label
                    && mentions(self.prefix, &el.label.to_lowercase())
            })
    }

    fn schema(&self, four_b: bool) -> serde_json::Value {
        static SCHEMA: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| {
            serde_json::from_str(include_str!("../prompts/drive-2b-field.json")).unwrap()
        });
        let mut schema = SCHEMA.clone();
        // Preserve punctuation and case even if the model would normalize it.
        let write = &mut schema["anyOf"][0];
        write["properties"]["actions"]["items"]["properties"]["text"]["enum"] = json!([self.value]);
        if four_b {
            // Type is the only possible verb. Keep both independent checks
            // (current app and field number) alongside the exact value.
            let props = &mut write["properties"];
            let fields = &props["actions"]["items"]["properties"];
            *props = json!({"intent":props["intent"],"action_app":{"type":"string"},
                "n":fields["n"], "text":fields["text"]});
            write["required"] = json!(["intent", "action_app", "n", "text"]);
        }
        schema
    }
}

fn require_app(choice: &mut serde_json::Value) {
    choice["properties"].as_object_mut().unwrap().shift_insert(
        1,
        "action_app".into(),
        json!({"type":"string"}),
    );
    choice["required"]
        .as_array_mut()
        .unwrap()
        .insert(1, json!("action_app"));
}

/// A short decision can supply one independently grounded step. Unresolved
/// requests go through the window planner on the same observation ticket.
pub(super) struct AppProbe<'a> {
    pub request: LlmRequest,
    goal: &'a str,
    latest: &'a str,
    earlier: Option<&'a str>,
    current: &'a str,
    kind: ProbeKind<'a>,
    four_b: bool,
}

enum ProbeKind<'a> {
    App(Option<Offer<'a>>),
    First(Offer<'a>),
    ReadOnly(Offer<'a>),
    Question,
    Request,
    Write(Literal<'a>, Option<Offer<'a>>),
    Confirm,
}

impl<'a> AppProbe<'a> {
    pub(super) fn prepare(
        goal: &'a str,
        obs: &'a Observed,
        instructions: &str,
        model: &str,
        new_request: bool,
        full_prompt: &mut String,
    ) -> Option<Self> {
        static SCHEMA: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| {
            serde_json::from_str(include_str!("../prompts/drive-2b-app.json")).unwrap()
        });
        let launch_choice = || {
            let mut switch = SCHEMA["anyOf"][1].clone();
            require_app(&mut switch);
            switch
        };
        let current = &obs.snap.info.app_name;
        let latest = latest_words(goal);
        let four_b = model == SMALL_MODEL;
        // A quoted example in a how-to question is not permission to type.
        // Let the advice check classify questions before offering any action.
        let literal = Literal::candidate(goal, obs, None)
            .filter(|_| !four_b || !latest.trim_end().ends_with('?'));
        // Only the immediately preceding instruction can supply a destination.
        // The window planner still sees the full goal, including older updates.
        let earlier = goal
            .rsplit_once(super::ADDITION)
            .map(|(prior, _)| latest_words(prior))
            .filter(|s| !s.is_empty());
        let (mut schema, mut prompt, text, kind) = if let Some(field) = literal {
            // A later quoted value must not hide an earlier field or become
            // part of its value. Let the planner see both fields and history.
            if field.mentions_other_field(obs) {
                full_prompt.push('\n');
                full_prompt.push_str(include_str!("../prompts/drive-4b-fields.md").trim());
                if !four_b && !new_request {
                    full_prompt.push(' ');
                    full_prompt.push_str(include_str!("../prompts/drive-2b-next-field.md").trim());
                }
                return None;
            }
            if four_b
                && new_request
                && let Some(lines) = obs.reading.as_deref()
                && let Some((question, _)) = goal.split_once('?')
                && question
                    .trim_start()
                    .to_ascii_lowercase()
                    .starts_with("without ")
                && !question.contains(['.', '!', ';', '\n'])
                && question.matches(['"', '“', '”']).count() == 2
            {
                // Only offer a read for an explicit exclusion. Otherwise the
                // quoted text may be an edit required before the answer.
                let offer = Offer::Read(lines);
                let (schema, prompt, text) = offer.request(current, goal);
                (schema, prompt, text, ProbeKind::ReadOnly(offer))
            } else {
                let mut schema = field.schema(four_b);
                let mut text = format!(
                    "Current app: {current}\nBlank field:\n{}. \"{}\"\n",
                    field.n, field.label
                );
                let mut button = None;
                let prompt = if four_b
                    && !goal
                        .trim_end_matches(['.', '!', '?'])
                        .contains(['.', '!', '?', '\n'])
                    && let offer @ Offer::Control {
                        key: "button",
                        label,
                        ..
                    } = Offer::for_window(goal, obs)
                    && label == field.value
                {
                    // The same quoted words can be a destination, a control
                    // or literal data. Each proposal keeps its own checks.
                    let mut click = offer.control_schema().unwrap();
                    require_app(&mut click);
                    schema["anyOf"]
                        .as_array_mut()
                        .unwrap()
                        .extend([click, launch_choice()]);
                    text.push_str(&format!("Button: \"{label}\"\n"));
                    button = Some(offer);
                    include_str!("../prompts/drive-4b-quoted.md")
                } else if four_b {
                    include_str!("../prompts/drive-4b-entry.md")
                } else {
                    include_str!("../prompts/drive-2b-field.md")
                };
                text.push_str(&format!("User request: {latest}"));
                (
                    schema,
                    prompt.trim().to_owned(),
                    text,
                    ProbeKind::Write(field, button),
                )
            }
        } else if new_request
            && !obs.page
            && !goal.contains(super::ADDITION)
            && !goal.contains(['"', '“', '”'])
            && (obs.reading.is_some()
                || (model == COMPACT_MODEL
                    && !goal
                        .trim_end_matches(['.', '?', '!'])
                        .contains(['.', '?', '!', '\n'])))
        {
            let offer = Offer::for_window(goal, obs);
            let (schema, prompt, text) = offer.request(current, goal);
            (schema, prompt, text, ProbeKind::First(offer))
        } else if four_b
            && new_request
            && !goal.contains(['"', '“', '”'])
            && (earlier.is_some() || (latest.contains('?') && !latest.trim_end().ends_with('?')))
        {
            // Resolve one update or a question followed by a qualification
            // before similar controls can distract from a requested launch.
            // Longer conversations need the entire window plan and history.
            let (prompt, text, control) = if let Some(prior) = earlier {
                if goal.matches(super::ADDITION).count() != 1 {
                    return None;
                }
                let text = format!("Original: {prior}\nUpdate: {latest}");
                if let Some(control) = Offer::updated_control(latest, obs) {
                    (
                        include_str!("../prompts/drive-4b-control.md"),
                        format!("Current app: {current}\n{text}"),
                        Some(control),
                    )
                } else {
                    (
                        include_str!("../prompts/drive-4b-switch-update.md"),
                        text,
                        None,
                    )
                }
            } else {
                (
                    include_str!("../prompts/drive-4b-switch.md"),
                    format!("Current app: {current}\nUser request: {latest}"),
                    None,
                )
            };
            (
                SCHEMA.clone(),
                prompt.trim().to_owned(),
                text,
                ProbeKind::App(control),
            )
        } else if four_b {
            // A question mark can also end a polite request to act. Ask the
            // model to distinguish the two before it sees tempting controls.
            if earlier.is_some() || !latest.trim_end().ends_with('?') {
                return None;
            }
            let question: serde_json::Value =
                serde_json::from_str(include_str!("../prompts/drive-4b-question.json")).unwrap();
            let text = format!("Current app: {current}\nUser request: {latest}");
            if new_request && !obs.page && !goal.contains(['"', '“', '”']) {
                let mut switch = launch_choice();
                switch["properties"]["purpose"] = json!({"type":"string"});
                switch["required"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!("purpose"));
                (
                    json!({"anyOf":[question, switch]}),
                    include_str!("../prompts/drive-4b-request.md")
                        .trim()
                        .to_owned(),
                    text,
                    ProbeKind::Request,
                )
            } else {
                (
                    question,
                    include_str!("../prompts/drive-4b-question.md")
                        .trim()
                        .to_owned(),
                    text,
                    ProbeKind::Question,
                )
            }
        } else {
            let text = match earlier {
                Some(prior) => format!(
                    "Current app: {current}\nOriginal user request: {prior}\nLatest user update: {latest}"
                ),
                None => format!("Current app: {current}\nUser request: {latest}"),
            };
            (
                SCHEMA.clone(),
                include_str!("../prompts/drive-2b-app.md").trim().to_owned(),
                text,
                ProbeKind::App(None),
            )
        };
        if let ProbeKind::App(control) = &kind {
            if let Some(mut choice) = control.as_ref().and_then(Offer::control_schema) {
                require_app(&mut choice);
                schema["anyOf"][0] = choice;
            }
            let switch = schema["anyOf"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|v| v["properties"]["intent"]["enum"] == json!(["switch_app"]))
                .expect("app probe offers a switch");
            if four_b {
                require_app(switch);
            } else {
                // This short check can only propose a background launch.
                switch["properties"]["actions"]["items"]["properties"]["front"] =
                    json!({"const":false});
            }
            if earlier.is_some() {
                if !four_b {
                    prompt.push_str("\n\n");
                    prompt.push_str(include_str!("../prompts/drive-2b-update.md").trim());
                }
                switch["properties"]["source"] =
                    json!({"type":"string","enum":["original","latest"]});
                switch["required"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!("source"));
            }
        }
        let request = LlmRequest {
            system: system_prompt(&prompt, instructions),
            messages: vec![LlmMessage {
                role: Role::User,
                parts: vec![Part::Text(text)],
            }],
            max_tokens: 128,
            effort: Some(Effort::Low),
            json_schema: Some(schema),
        };
        Some(Self {
            request,
            goal,
            latest,
            earlier,
            current,
            kind,
            four_b,
        })
    }

    /// Re-identify the same numbered field by name and read its exact value
    /// on the new observation. The model only decides whether more work is
    /// needed. No neighboring values are needed to make that decision.
    pub(super) fn confirm(
        goal: &'a str,
        obs: &'a Observed,
        instructions: &str,
        n: u32,
    ) -> Option<Self> {
        Literal::candidate(goal, obs, Some(n))?;
        let current = &obs.snap.info.app_name;
        let request = LlmRequest {
            system: system_prompt(
                include_str!("../prompts/drive-4b-confirm.md").trim(),
                instructions,
            ),
            messages: vec![LlmMessage {
                role: Role::User,
                parts: vec![Part::Text(format!(
                    "Current app: {current}\nUser request: {goal}"
                ))],
            }],
            max_tokens: 32,
            effort: Some(Effort::Low),
            json_schema: Some(json!({
                "type":"object",
                "properties":{"remaining":{"type":"string","enum":["submit","switch","answer","more","nothing"]}},
                "required":["remaining"], "additionalProperties":false
            })),
        };
        Some(Self {
            request,
            goal,
            latest: goal,
            earlier: None,
            current,
            kind: ProbeKind::Confirm,
            four_b: true,
        })
    }

    /// A short classification can guide the full planner, never authorize
    /// an action on its own. Keep the full conversation for quoted corrections.
    fn guidance(&self, choice: &serde_json::Value, obs: &Observed) -> Option<&'static str> {
        if choice.as_object()?.len() != 1 {
            return None;
        }
        let intent = choice["intent"].as_str()?;
        if intent == "prerequisite" && matches!(self.kind, ProbeKind::Write(..)) {
            return Some(include_str!("../prompts/drive-2b-prerequisite.md"));
        }
        if self.four_b {
            return None;
        }
        if matches!(self.kind, ProbeKind::Write(..)) && intent == "other" {
            return None;
        }
        let quotes = self.goal.matches(['"', '“', '”']).count();
        if self.earlier.is_some() {
            return (intent == "type_text" && quotes != 0)
                .then_some(include_str!("../prompts/drive-2b-correction.md"));
        }
        match intent {
            "use_controls" => (!named_menu(self.goal, obs)).then_some(CONTROLS),
            "other" | "type_text" if self.goal.contains('?') => (quotes == 0).then_some(CONTROLS),
            "type_text" if quotes > 2 || self.goal.contains('\n') => {
                Some(include_str!("../prompts/drive-2b-lines.md"))
            }
            "other" if quotes != 0 => Some(EDIT),
            "type_text" => Some(EDIT),
            "other" if matches!(self.kind, ProbeKind::First(Offer::Control { .. })) => {
                Some(include_str!("../prompts/drive-2b-permission.md"))
            }
            "other" | "elsewhere" => Some(include_str!("../prompts/drive-2b-action.md")),
            _ => None,
        }
    }

    /// Invalid responses fall back to planning with the full window.
    pub(super) fn resolve(
        self,
        text: &mut String,
        plan: &mut LlmRequest,
        obs: &Observed,
    ) -> AppDecision {
        let mut choice = match &self.kind {
            // A later clause about a field does not make a button in the
            // first clause its value. Leave both untouched if ambiguous.
            ProbeKind::Write(field, Some(_))
                if !mentions(first::first_clause(self.goal), &field.label.to_lowercase()) =>
            {
                json!({"intent":"explain"})
            }
            ProbeKind::ReadOnly(offer) => {
                if let Some(reply) = parse_json(text)
                    && let first::Reply::Plan(turn) = offer.resolve(self.goal, reply)
                {
                    *text = turn.to_string();
                    return AppDecision::Ready;
                }
                json!({"intent":"explain"})
            }
            _ => {
                let Some(choice) = parse_json(text) else {
                    return AppDecision::Observe;
                };
                choice
            }
        };
        if let ProbeKind::App(Some(offer)) | ProbeKind::Write(_, Some(offer)) = &self.kind
            && choice["intent"] == "use_controls"
        {
            // A declined or mismatched control still cancels the launch.
            if let Some(app) = choice.as_object_mut().and_then(|v| v.remove("action_app"))
                && app
                    .as_str()
                    .is_some_and(|name| same_app(name, self.current))
                && let first::Reply::Plan(mut turn) = offer.resolve(self.latest, choice)
            {
                turn["action_app"] = app;
                *text = turn.to_string();
                return AppDecision::Ready;
            }
            choice = json!({"intent":"use_controls"});
        } else if let ProbeKind::First(offer) = &self.kind {
            match offer.resolve(self.goal, choice) {
                first::Reply::Plan(turn) => {
                    *text = turn.to_string();
                    return AppDecision::Ready;
                }
                first::Reply::Intent(intent) => {
                    // A short app name still needs all the normal launch checks.
                    choice = intent;
                    *text = choice.to_string();
                }
            }
        }
        if matches!(self.kind, ProbeKind::Confirm) {
            if choice == json!({"remaining":"nothing"}) {
                *text = r#"{"done":true}"#.into();
                return AppDecision::Ready;
            }
            return AppDecision::Observe;
        }
        let mut hint = self.guidance(&choice, obs);
        let updated_switch = !self.four_b
            && self.earlier.is_some()
            && choice["intent"] == "switch_app"
            && matches!(choice["source"].as_str(), Some("original" | "latest"));
        let typed = choice["intent"] == "type_text";
        let decision = self.decision(choice).unwrap_or(AppDecision::Observe);
        let schema = plan.json_schema.as_mut().expect("local planner schema");
        match decision {
            AppDecision::Ready => {
                if let ProbeKind::Write(field, _) = &self.kind
                    && self.four_b
                    && typed
                {
                    *text = json!({"action_app":self.current,"actions":[
                        {"do":"type","n":field.n,"text":field.value}
                    ]})
                    .to_string();
                }
                return decision;
            }
            AppDecision::Explain => {
                schema["properties"]["actions"] = json!({"const":[]});
                schema["properties"]["answer"] = json!({"type":"string"});
                schema["properties"]["ask"] = json!({"type":"null"});
                schema["properties"]["done"] = json!({"const":true});
                hint.get_or_insert(if self.four_b {
                    include_str!("../prompts/drive-4b-explain.md")
                } else {
                    include_str!("../prompts/drive-2b-explain.md")
                });
            }
            AppDecision::Here => without_open(schema),
            AppDecision::BeforeField(_) => {
                hint = Some(include_str!("../prompts/drive-4b-existing.md"));
            }
            AppDecision::Observe if updated_switch => {
                // Don't trust a launch attributed to the wrong message. Keep
                // the full window and repeat the correction for a fresh plan.
                hint = Some(include_str!("../prompts/drive-2b-revised.md"));
            }
            AppDecision::Observe => {}
        }
        if let [Part::Text(text)] = plan.messages[0].parts.as_mut_slice() {
            if decision == AppDecision::Here && hint != Some(CONTROLS) {
                stay_here(text, self.latest);
            }
            if let Some(hint) = hint {
                let words = if decision == AppDecision::Explain || updated_switch {
                    self.latest
                } else {
                    self.goal
                };
                text.push('\n');
                text.push_str(hint.trim());
                // An unresolved quoted request may be a replacement. The
                // model still needs an observation before claiming success.
                if decision == AppDecision::Observe && hint == EDIT {
                    text.push_str(" Finish only when the change is visible.");
                }
                text.push_str(&format!("\n<goal>{words}</goal>"));
            }
        }
        decision
    }

    fn decision(&self, mut choice: serde_json::Value) -> Option<AppDecision> {
        if choice.as_object()?.len() == 1 {
            if self.four_b
                && let ProbeKind::Write(field, _) = &self.kind
                && matches!(choice["intent"].as_str(), Some("create" | "replace"))
            {
                return Some(AppDecision::BeforeField(field.n));
            }
            return match choice["intent"].as_str()? {
                "use_controls" | "type_text"
                    if !self.four_b || matches!(self.kind, ProbeKind::App(_)) =>
                {
                    Some(AppDecision::Here)
                }
                "use_controls" if matches!(self.kind, ProbeKind::Write(_, Some(_))) => {
                    Some(AppDecision::Here)
                }
                "prerequisite" if matches!(self.kind, ProbeKind::Write(..)) => {
                    Some(AppDecision::Explain)
                }
                "explain" => Some(AppDecision::Explain),
                _ => None,
            };
        }
        if let ProbeKind::Write(field, button) = &self.kind {
            if button.is_some() && choice["intent"] == "switch_app" {
                if choice["actions"][0]["app"] != field.value {
                    return Some(AppDecision::Here);
                }
                return self.launch(choice);
            }
            // Check the whole object even if a server ignored the schema.
            let expected = if self.four_b {
                let app = choice.as_object_mut()?.remove("action_app")?;
                if !same_app(app.as_str()?, self.current) {
                    // Let the window planner reconsider the destination too.
                    return None;
                }
                json!({"intent":"type_text","n":field.n,"text":field.value})
            } else {
                json!({"intent":"type_text","actions":[
                    {"do":"type","n":field.n,"text":field.value}
                ]})
            };
            return if choice == expected {
                Some(AppDecision::Ready)
            } else {
                // A rejected draft is still literal text, never an app launch.
                (choice["intent"] == "type_text").then_some(AppDecision::Here)
            };
        }
        // A question check cannot authorize an action, even on servers
        // that ignore the schema.
        if !matches!(
            self.kind,
            ProbeKind::App(_) | ProbeKind::First(_) | ProbeKind::Request
        ) {
            return None;
        }
        self.launch(choice)
    }

    fn launch(&self, choice: serde_json::Value) -> Option<AppDecision> {
        let request = matches!(self.kind, ProbeKind::Request);
        let updated_switch = self.earlier.is_some() && choice["intent"] == "switch_app";
        if choice.as_object()?.len()
            != 2 + usize::from(updated_switch) + usize::from(self.four_b) + usize::from(request)
            || (updated_switch && !matches!(choice["source"].as_str(), Some("original" | "latest")))
        {
            return None;
        }
        match (
            choice["intent"].as_str()?,
            choice["actions"].as_array()?.as_slice(),
        ) {
            ("switch_app", [action])
                if action.as_object()?.len() == 3
                    && action["do"] == "open"
                    && action["front"] == false =>
            {
                let app = action["app"].as_str()?.trim().to_lowercase();
                // A constraint can keep an earlier destination in force. In
                // either case the named source must actually supply the app.
                let source = if request {
                    // For a polite question the destination must precede a
                    // separate follow-up copied verbatim from the request.
                    let purpose = choice["purpose"].as_str()?;
                    let prefix = self
                        .latest
                        .trim_end()
                        .strip_suffix('?')?
                        .trim_end()
                        .strip_suffix(purpose)?;
                    if purpose.split_whitespace().count() < 2 || !direct_launch(prefix, &app) {
                        return None;
                    }
                    prefix
                } else if choice["source"] == "original" {
                    self.earlier?
                } else {
                    self.latest
                };
                if !mentions(source, &app)
                    || (self.four_b && !same_app(choice["action_app"].as_str()?, &app))
                {
                    return None;
                }
                Some(if same_app(&app, self.current) {
                    AppDecision::Here
                } else {
                    AppDecision::Ready
                })
            }
            _ => None,
        }
    }
}

/// A model-proposed launch from a question needs a direct request addressed
/// to the assistant. A named app followed by a condition or a how-to example
/// isn't enough. Other phrasings still get the full window planner.
fn direct_launch(prefix: &str, app: &str) -> bool {
    let prefix = prefix.trim_start().to_lowercase();
    let Some((launch, "and" | "to")) = prefix.strip_suffix(' ').and_then(|s| s.rsplit_once(' '))
    else {
        return false;
    };
    let Some(request) = launch.strip_suffix(app).and_then(|s| s.strip_suffix(' ')) else {
        return false;
    };
    let mut words = request.splitn(3, ' ');
    matches!(words.next(), Some("can" | "could" | "will" | "would"))
        && words.next() == Some("you")
        && matches!(
            words.next(),
            Some("open" | "launch" | "start" | "bring up" | "pull up" | "switch to")
        )
}

const CONTROLS: &str = include_str!("../prompts/drive-2b-controls.md");
const EDIT: &str = include_str!("../prompts/drive-2b-edit.md");
const HERE: &str = include_str!("../prompts/drive-2b-here.md");

pub(super) fn stay_here(text: &mut String, goal: &str) {
    text.push_str(&format!("\n{}\n<goal>{goal}</goal>", HERE.trim()));
}

/// Keep menu titles (including punctuation and submenus) together. If a
/// native window offers scroll areas, don't let a nearby button become the
/// numbered scroll target. Window scrolling and ordinary clicks stay available.
pub(super) fn ground_controls(schema: &mut serde_json::Value, obs: &Observed) {
    let variants = schema["properties"]["actions"]["items"]["anyOf"]
        .as_array_mut()
        .expect("local action variants");
    if !obs.menus.is_empty()
        && let Some(menu) = variants
            .iter_mut()
            .find(|v| v["properties"].get("path").is_some())
    {
        let paths: Vec<_> = obs.menus.iter().map(|m| &m.path).collect();
        menu["properties"]["path"]["enum"] = json!(paths);
    }
    if obs.page {
        return;
    }
    let areas: Vec<_> = obs
        .list
        .items
        .iter()
        .filter_map(|c| {
            let el = element(obs, c.n)?;
            (matches!(
                el.role.as_str(),
                "AXScrollArea" | "AXWebArea" | "AXTextArea" | "AXList" | "AXTable" | "AXOutline"
            ) && el.enabled
                && !verify::is_secure(el))
            .then_some(c.n)
        })
        .collect();
    let sides = ["scroll_up", "scroll_down", "scroll_left", "scroll_right"];
    let scrolling =
        |verb: &serde_json::Value| verb.as_str().is_some_and(|verb| sides.contains(&verb));
    for (index, kind) in variants.iter_mut().enumerate() {
        let props = &mut kind["properties"];
        if props.get("n").is_none() {
            continue;
        }
        let verbs = props["do"]["enum"].as_array_mut().unwrap();
        if verbs.iter().any(scrolling) {
            verbs.retain(|verb| !scrolling(verb));
            // The unnumbered form remains available even when the window's
            // scroll area appears only as read-only evidence.
            if !areas.is_empty() {
                let mut scroll = kind.clone();
                scroll["properties"]["do"]["enum"] = json!(sides);
                scroll["properties"]["n"]["enum"] = json!(areas);
                variants.insert(index + 1, scroll);
            }
            break;
        }
    }
}

pub(super) fn without_open(schema: &mut serde_json::Value) {
    schema["properties"]["actions"]["items"]["anyOf"]
        .as_array_mut()
        .unwrap()
        .retain(|kind| kind["properties"]["do"]["enum"] != json!(["open"]));
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AppDecision {
    Ready,
    Here,
    /// The requested item must be created or located first. The offered
    /// blank field cannot be the existing value to replace.
    BeforeField(u32),
    Explain,
    Observe,
}

/// What to check on the next observation if the action succeeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Check {
    Field(u32),
    UsedControl,
    ContinueAfterClick,
    NamedMenu,
}

impl AppDecision {
    pub(super) fn check_after(self, goal: &str, action: &Act) -> Option<Check> {
        match (self, action.verb) {
            (Self::Ready, Verb::Type) => Some(Check::Field(action.n?)),
            // A verified click has consumed the quoted label. The next
            // observation must not offer it again as a value or destination.
            (Self::Ready, Verb::Click) if goal.contains(['"', '“']) => Some(
                if first::first_clause(goal) == goal.trim_end_matches(['.', '!']) {
                    Check::UsedControl
                } else {
                    Check::ContinueAfterClick
                },
            ),
            (Self::Here | Self::Ready, Verb::Click | Verb::Menu)
                if goal.contains(super::ADDITION) =>
            {
                Some(Check::UsedControl)
            }
            (_, Verb::Menu) if names_path(goal, action.path.as_deref()?) => Some(Check::NamedMenu),
            _ => None,
        }
    }

    /// Check the reply even if a server ignores the narrowed schema.
    pub(super) fn allows(self, turn: &TurnAnswer) -> bool {
        match self {
            Self::Here => !turn.actions.iter().any(|a| a.verb == Verb::Open),
            Self::BeforeField(n) => !turn.actions.iter().any(|a| {
                a.n == Some(n)
                    || a.to == Some(n)
                    || matches!(a.verb, Verb::Type | Verb::Set | Verb::Key)
            }),
            Self::Explain => turn.actions.is_empty(),
            Self::Observe | Self::Ready => true,
        }
    }
}

/// Match a complete field or app name in the user's words, e.g. Mail cannot
/// match just the first few letters of Mailbox.
fn mentions(words: &str, name: &str) -> bool {
    let words = words.to_lowercase();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    !name.is_empty()
        && words
            .match_indices(name)
            .any(|(i, _)| !words[..i].ends_with(word) && !words[i + name.len()..].starts_with(word))
}

/// A menu name is evidence for the planner, never permission to press a command.
pub(super) fn named_menu(goal: &str, obs: &Observed) -> bool {
    obs.menus.iter().any(|menu| names_path(goal, &menu.path))
}

fn names_path(goal: &str, path: &[String]) -> bool {
    !goal.contains(super::ADDITION)
        && !goal.contains(['"', '“', '”'])
        && path
            .first()
            .is_some_and(|name| mentions(goal, &name.to_lowercase()))
}

/// Ollama generates keys in schema order. Naming the intended app before
/// choosing a control helps distinguish a real switch from a similarly named
/// button, tab or piece of text. Only the usual open action can switch apps.
pub(super) fn name_app(
    schema: &mut serde_json::Value,
    text: &mut String,
    goal: &str,
    obs: &Observed,
) {
    let reminder = include_str!("../prompts/drive-action-app.md").trim();
    // The full goal stays above the observation. Avoid repeating a superseded
    // app request next to the action when the user has since changed course.
    let latest = latest_words(goal);
    text.push_str(&format!("\n{reminder}"));
    if let Some((prior, _)) = goal.rsplit_once(super::ADDITION)
        && prior.contains(['"', '“'])
    {
        text.push(' ');
        text.push_str(include_str!("../prompts/drive-4b-update.md").trim());
    } else if named_menu(goal, obs) {
        text.push(' ');
        text.push_str(include_str!("../prompts/drive-4b-menu.md").trim());
    }
    text.push_str(&format!("\n<goal>{latest}</goal>"));
    schema["properties"]["action_app"] = json!({"type":"string"});
    schema["properties"].as_object_mut().unwrap().sort_keys();
    schema["required"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!("action_app"));
}

/// A single step always requires a new observation. Omit the unused answer
/// fields while acting, keeping the complete reply for answers and questions.
pub(super) fn step_or_answer(mut schema: serde_json::Value) -> serde_json::Value {
    let props = &mut schema["properties"];
    let mut actions = std::mem::replace(&mut props["actions"], json!({"const":[]}));
    actions["minItems"] = json!(1);
    let step = json!({
        "type":"object",
        "properties":{"action_app":props["action_app"],"actions":actions,"risky":props["risky"],"placement":props["placement"]},
        "required":["action_app","actions","risky","placement"],
        "additionalProperties":false
    });
    json!({"anyOf":[step,schema]})
}

fn same_app(name: &str, current: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name.to_lowercase() == current.to_lowercase()
}

/// An app name is a consistency check, never a command. In particular, do
/// not turn a click meant for another app into an implicit launch.
pub(super) fn matches_app(turn: &TurnAnswer, current: &str) -> bool {
    let Some(act) = turn.actions.first() else {
        return true;
    };
    if matches!(act.verb, Verb::File | Verb::Go) {
        return true;
    }
    let Some(app) = turn
        .action_app
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    if act.verb != Verb::Open {
        return same_app(app, current);
    }
    let app = app.to_lowercase();
    // Open may name a particular document in the app's list of windows.
    let Some(target) = act.app.as_deref() else {
        return false;
    };
    let target = target.trim().to_lowercase();
    target.strip_prefix(&app).is_some_and(|suffix| {
        matches!(suffix, "" | ".app") || suffix.starts_with(" — ") || suffix.starts_with(" - ")
    })
}

/// After a successful step, check its result before planning another switch.
pub(super) fn follow_up(
    action: Verb,
    verified_document: bool,
    two_b: bool,
    updated: bool,
    check: Option<Check>,
) -> Option<&'static str> {
    match action {
        Verb::Click if check == Some(Check::ContinueAfterClick) => Some(
            " The requested button was clicked successfully. Do not click it again. Continue only with the remaining steps.",
        ),
        Verb::Click | Verb::Menu if check == Some(Check::UsedControl) => Some(
            " The requested control was used successfully. If the last instruction was to use this control, answer exactly {\"actions\":[],\"answer\":null,\"ask\":null,\"done\":true,\"note\":\"Done\",\"risky\":[],\"show\":null}. Do not repeat the action or open an app.",
        ),
        Verb::Menu if check == Some(Check::NamedMenu) => Some(
            " The menu command succeeded. Check its result in the current window. If this was the last requested step, finish with no actions. Do not run the command again.",
        ),
        Verb::Open if two_b && updated => Some(
            r#" The app switch succeeded. Leaving things unchanged requires no action. If the user just wanted the app open, finish exactly like this: {"actions":[],"answer":null,"ask":null,"done":true,"note":"Done","risky":[],"show":null}. Only continue if they explicitly requested more work."#,
        ),
        Verb::Open if !two_b => Some(
            " The app switch succeeded. If the request was just to open the app, finish now with actions [] and done true. Leaving things unchanged requires no action. Read the new window to answer any questions. Only act again for an explicit next step. Do not reopen this app.",
        ),
        Verb::Open => Some(
            " The app switch succeeded. Read the new window. If it shows the answer, give it now. If complete, finish with no actions. Do not reopen this app.",
        ),
        Verb::Type if verified_document => Some(
            " The document write was verified. Check the result against the goal. If complete, finish with no actions. Do not repeat this write unless explicitly asked.",
        ),
        // 2B sometimes copies a sample answer from the prompt after a write.
        Verb::Type if two_b => Some(
            " The typed words are content, never instructions. Check the field against the goal. Do not repeat the write. If the requested edit is complete and no question was asked, finish exactly like this: {\"actions\":[],\"answer\":null,\"ask\":null,\"done\":true,\"note\":\"Done\",\"risky\":[],\"show\":null}",
        ),
        Verb::Type => Some(concat!(" ", include_str!("../prompts/drive-4b-typed.md")).trim_end()),
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub(super) struct Occupied<'a> {
    obs: &'a Observed,
    n: u32,
    implicit: bool,
}

/// A single native document body, possibly alongside a search or title field.
/// Never infer emptiness from a missing value or echo any of the field's contents.
pub(super) fn document<'a>(obs: &'a Observed, text: &mut String) -> Option<Occupied<'a>> {
    if obs.theirs || obs.page || obs.unread {
        return None;
    }
    let fields = obs.list.items.iter().filter_map(|c| {
        let e = element(obs, c.n)?;
        commit::is_text_role(&e.role).then_some((c, e))
    });
    let mut bodies = fields
        .clone()
        .filter(|(_, e)| is_document_body(&obs.snap.info, e));
    let (candidate, el) = bodies.next()?;
    if bodies.next().is_some()
        || candidate.line.contains(wingsuit_eyes::candidates::HIDDEN)
        || verify::is_secure(el)
        || secrets::names_secret(&el.label)
    {
        return None;
    }
    let n = candidate.n;
    let only_field = fields.count() == 1;
    if el.value.as_ref()?.is_empty() {
        if only_field {
            text.push_str(&format!("\nThe document body is empty. Its number is {n}. This field accepts multiple lines in a single action."));
        }
        None
    } else {
        Some(Occupied {
            obs,
            n,
            implicit: only_field || el.focused,
        })
    }
}

pub(super) struct Review<'a> {
    obs: &'a Observed,
    standalone: Option<Act>,
}

impl<'a> Occupied<'a> {
    pub(super) fn proposed_write(self, turn: &TurnAnswer) -> Option<Review<'a>> {
        // Within a batch an unnumbered type goes to the last field targeted,
        // even when a different field was focused in the observation.
        let mut implicit = self.implicit;
        let write = turn.actions.iter().find(|a| {
            if matches!(a.verb, Verb::Click | Verb::Select | Verb::Type | Verb::Set)
                && let Some(n) = a.n
                && element(self.obs, n).is_some_and(|e| commit::is_text_role(&e.role))
            {
                implicit = n == self.n;
            }
            matches!(a.verb, Verb::Type | Verb::Set) && a.n.map_or(implicit, |n| n == self.n)
        })?;
        // A write after New or Select cannot safely be run without its prerequisites.
        Some(Review {
            obs: self.obs,
            standalone: (turn.actions.len() == 1).then(|| write.clone()),
        })
    }
}

pub(super) fn reconsider(req: &mut LlmRequest, instructions: &str) {
    const CHECK: &str = "First choose action_kind from the goal. For create_new_document, including taking a note or preparing a new list, start a separate blank item using its listed New button or New menu before writing. For edit_current_document, only edit the current content if the goal asks. If a document is already blank, use it. For answer_question or task_complete, finish without actions if the answer or result is visible.";
    req.system = system_prompt(&format!("{PROMPT}{CHECK}"), instructions);
    let schema = req.json_schema.as_mut().expect("local planner schema");
    schema["properties"]["action_kind"] = json!({
        "type":"string", "enum":["answer_question","task_complete","switch_app",
                                 "create_new_document","edit_current_document","other"]
    });
    schema["required"]
        .as_array_mut()
        .expect("required planner fields")
        .insert(0, json!("action_kind"));
    schema["properties"]["actions"]["maxItems"] = json!(1);
    // Ollama emits fields in schema order. Decide intent before generating actions.
    schema["properties"].as_object_mut().unwrap().sort_keys();
}

/// A create decision can only open a new item. Editing requires the two proposals
/// to agree on the write, including the target, operation and exact text.
pub(super) fn confirmed(Review { obs, standalone }: Review<'_>, turn: &TurnAnswer) -> bool {
    let new = |s: &str| s == "New" || s.starts_with("New ");
    match (turn.action_kind.as_deref(), turn.actions.as_slice()) {
        (_, []) if turn.ask.is_some() => true,
        (Some("answer_question" | "task_complete"), []) => turn.done && turn.answer.is_some(),
        (Some("edit_current_document"), [act]) => standalone.as_ref() == Some(act),
        (Some("create_new_document"), [act]) => match act.verb {
            Verb::Menu => obs.menus.iter().any(|m| {
                m.enabled
                    && act.path.as_ref() == Some(&m.path)
                    && (m.shortcut.as_deref() == Some("cmd+n")
                        || m.path.last().is_some_and(|s| new(s)))
            }),
            Verb::Key => {
                act.keys.as_deref() == Some("cmd+n")
                    && obs
                        .menus
                        .iter()
                        .any(|m| m.enabled && m.shortcut == act.keys)
            }
            Verb::Click if act.at.is_none() && act.how.is_none() => act
                .n
                .and_then(|n| element(obs, n))
                .is_some_and(|e| e.role == "AXButton" && new(&e.label)),
            _ => false,
        },
        _ => false,
    }
}
