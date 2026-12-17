//! From the user's [`Config`] to what the pilot, the LLM router and the panel take, and the
//! CLI's public JSON for a step's outcome.

use std::collections::BTreeSet;

use serde::Serialize;
use wingsuit_llm::router::{LlmConfig, ModelRef, Provider};
use wingsuit_pilot::commit::Thresholds;
use wingsuit_pilot::config::{ListenMode as PilotListenMode, PilotConfig};
use wingsuit_pilot::copy;
use wingsuit_pilot::risk::RiskCategory;
use wingsuit_pilot::status::{PilotStatus, TaskRecord};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_proto::messages::{self as proto, AgentSummary, StatusReport};
use wingsuit_proto::screen::ActionKind;

use crate::config::{Config, ListenMode, SttEngine};
use crate::paths;

/// The training log's file name in [`paths::logs_dir`].
pub const TRAINING_LOG: &str = "training.jsonl";

/// The pilot's settings. `dry_run` is always off here; `wingsuit do --dry-run` sets it.
pub fn pilot_config(cfg: &Config) -> PilotConfig {
    let s = &cfg.safety;
    let mut confirm = BTreeSet::from([RiskCategory::Other]);
    for (on, cat) in [
        (s.confirm_send, RiskCategory::Send),
        (s.confirm_delete, RiskCategory::Delete),
        (s.confirm_pay, RiskCategory::Pay),
        (s.confirm_post, RiskCategory::Post),
    ] {
        if on {
            confirm.insert(cat);
        }
    }
    PilotConfig {
        thresholds: Thresholds {
            safe: s.safe_threshold as f32,
            state: s.state_threshold as f32,
            ask: s.ask_threshold as f32,
            risky_score: s.risky_score,
        },
        countdown_ms: s.countdown_ms,
        confirm,
        cursor_speed_ms: cfg.bar.cursor_speed_ms,
        mark_ttl_ms: cfg.bar.mark_ttl_ms,
        decide_timeout_ms: cfg.models.decide_timeout_ms,
        llm_pick_timeout_ms: cfg.models.llm_pick_timeout_ms,
        vision_timeout_ms: cfg.models.vision_timeout_ms,
        loop_limit: cfg.agents.loop_limit as usize,
        max_agents: cfg.agents.max_agents as usize,
        capture_only_leased: s.capture_only_leased,
        blackout: s.blackout.clone(),
        listen_mode: match cfg.general.listen_mode {
            ListenMode::Hold => PilotListenMode::Hold,
            ListenMode::Tap => PilotListenMode::Tap,
            ListenMode::Always => PilotListenMode::Always,
        },
        dry_run: false,
        picker_name: model_name(&cfg.models.picker_model)
            .split(' ')
            .next()
            .unwrap_or("Kev")
            .to_string(),
        speak_confirms: cfg.general.speak_confirms,
        training_log: cfg
            .general
            .training_log
            .then(|| paths::logs_dir().join(TRAINING_LOG)),
        instructions: cfg.instructions.custom.clone(),
        ..PilotConfig::default()
    }
}

/// Each role's `(cloud, local)` pair from `models.llm_*` and `models.local_*`.
pub fn llm_config(cfg: &Config) -> LlmConfig {
    let m = &cfg.models;
    let pair = |cloud: &str, local: &str| {
        (
            ModelRef::cloud(cloud),
            ModelRef {
                provider: Provider::Ollama,
                model: local.to_string(),
            },
        )
    };
    LlmConfig {
        compose: pair(&m.llm_compose, &m.local_compose),
        plan: pair(&m.llm_plan, &m.local_plan),
        deep: pair(&m.llm_deep, &m.local_deep),
        reason: pair(&m.llm_reason, &m.local_plan),
        reason_sees: m.llm_reason_sees,
        backup: (!m.llm_backup.is_empty()).then(|| ModelRef::cloud(&m.llm_backup)),
    }
}

/// True when the LLM router may use the cloud: the user consented and local-only is off.
pub fn cloud_allowed(cfg: &Config) -> bool {
    cfg.privacy.cloud_consent && !cfg.privacy.local_only
}

/// The panel footer: "Speech: Apple Speech, on device · Picker: Kev 0.8B on /v1/systemone ·
/// LLM: Claude".
pub fn footer(cfg: &Config) -> String {
    let speech = match cfg.models.stt {
        SttEngine::Apple => "Apple Speech",
        SttEngine::Voxtral => "Voxtral",
    };
    let llm = if cloud_allowed(cfg) {
        "Claude".to_string()
    } else {
        format!("{}, local", cfg.models.local_compose)
    };
    copy::footer(speech, &model_name(&cfg.models.picker_model), &llm)
}

/// "jaredpalmer/kev-0.8b" → "Kev 0.8B"; "laya" → "Laya". The last path segment, its name
/// capitalized and a size suffix upper-cased.
pub fn model_name(model: &str) -> String {
    let leaf = model.rsplit('/').next().unwrap_or(model);
    let (name, size) = match leaf.split_once('-') {
        Some((n, s)) => (n, Some(s)),
        None => (leaf, None),
    };
    let mut chars = name.chars();
    let name: String = match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    };
    match size {
        Some(s) if !s.is_empty() => format!("{name} {}", s.to_uppercase()),
        _ => name,
    }
}

/// One line of `wingsuit do --json`: `task`, `outcome` and, when the outcome has them,
/// `action`, `label`, `n`, `changed`, `reason`, `answer`, in that order. This shape is the CLI's public
/// contract, independent of the pilot's enum.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutcomeLine {
    pub task: String,
    pub outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
}

impl OutcomeLine {
    pub fn new(task: &str, outcome: &StepOutcome) -> Self {
        let mut line = OutcomeLine {
            task: task.to_string(),
            outcome: outcome.kind(),
            action: None,
            label: None,
            n: None,
            changed: None,
            reason: None,
            answer: None,
        };
        match outcome {
            StepOutcome::Done {
                action,
                label,
                n,
                changed,
            } => {
                line.action = Some(action_name(*action));
                line.label = Some(label.clone());
                line.n = Some(*n);
                line.changed = Some(*changed);
            }
            StepOutcome::WouldDo { action, label, n } => {
                line.action = Some(action_name(*action));
                line.label = Some(label.clone());
                line.n = Some(*n);
            }
            StepOutcome::Question(reason)
            | StepOutcome::Waiting(reason)
            | StepOutcome::Blocked(reason)
            | StepOutcome::NeedsForeground(reason)
            | StepOutcome::Failed(reason) => line.reason = Some(reason.clone()),
            StepOutcome::Asked { answered } => {
                line.reason = Some(if *answered { "answered" } else { "skipped" }.into());
            }
            StepOutcome::Stuck { skipped } => {
                line.reason = Some(if *skipped { "skipped" } else { "shown" }.into());
            }
            StepOutcome::Answered { text } => line.answer = Some(text.clone()),
            StepOutcome::Deferred | StepOutcome::Cancelled => {}
        }
        line
    }

    /// The line as compact JSON.
    pub fn to_json_line(&self) -> String {
        serde_json::to_string(self).expect("plain data always serializes")
    }
}

/// [`OutcomeLine::new`] as a JSON line.
pub fn outcome_json(task: &str, outcome: &StepOutcome) -> String {
    OutcomeLine::new(task, outcome).to_json_line()
}

impl From<OutcomeLine> for proto::OutcomeLine {
    fn from(l: OutcomeLine) -> Self {
        Self {
            task: l.task,
            outcome: l.outcome.to_string(),
            action: l.action.map(str::to_string),
            label: l.label,
            n: l.n,
            changed: l.changed,
            reason: l.reason,
            answer: l.answer,
        }
    }
}

/// `(step text, outcome)` pairs as wire outcome lines.
pub fn outcome_lines(outcomes: &[(String, StepOutcome)]) -> Vec<proto::OutcomeLine> {
    outcomes
        .iter()
        .map(|(task, outcome)| OutcomeLine::new(task, outcome).into())
        .collect()
}

/// A wire outcome line as `wingsuit do --json` prints it: the fields it lacks are left out.
pub fn outcome_value(line: &proto::OutcomeLine) -> serde_json::Value {
    let mut v = serde_json::to_value(line).expect("plain data always serializes");
    if let Some(map) = v.as_object_mut() {
        map.retain(|_, field| !field.is_null());
    }
    v
}

/// Every agent's card, without its window.
pub fn agent_summaries(s: &PilotStatus) -> Vec<AgentSummary> {
    s.agents
        .iter()
        .map(|a| AgentSummary {
            name: a.name.clone(),
            app: a.app.clone(),
            title: a.title.clone(),
            state: a.state,
            steps: a.steps.clone(),
        })
        .collect()
}

/// Every agent's name and state, and nothing of what it works on: no app, window title or
/// step text. What an agent client may see of agents that are not only its own.
pub fn agent_states(s: &PilotStatus) -> Vec<AgentSummary> {
    s.agents
        .iter()
        .map(|a| AgentSummary {
            name: a.name.clone(),
            app: String::new(),
            title: String::new(),
            state: a.state,
            steps: Vec::new(),
        })
        .collect()
}

fn task_line(r: &TaskRecord, id: &str) -> proto::TaskLine {
    proto::TaskLine {
        task: id.to_string(),
        state: r.state,
        outcomes: outcome_lines(&r.outcomes),
    }
}

/// Everything the pilot is doing: for `wingsuit mcp`'s own headless core, which only ever ran
/// MCP text.
pub fn status_report(s: &PilotStatus) -> StatusReport {
    StatusReport {
        busy: s.busy,
        you_said: s.you_said.clone(),
        agents: agent_summaries(s),
        outcomes: outcome_lines(&s.outcomes),
        tasks: s.tasks.iter().map(|r| task_line(r, &r.id)).collect(),
    }
}

/// What an agent client may see: whether the pilot is busy, each agent's state, and its own
/// tasks (those whose pilot id starts with `prefix`, under the id it gave them). Never what
/// the user said, typed or dictated, the user's own steps, or window titles.
pub fn agent_status_report(s: &PilotStatus, prefix: &str) -> StatusReport {
    StatusReport {
        busy: s.busy,
        you_said: String::new(),
        agents: agent_states(s),
        outcomes: Vec::new(),
        tasks: s
            .tasks
            .iter()
            .filter_map(|r| r.id.strip_prefix(prefix).map(|id| task_line(r, id)))
            .collect(),
    }
}

/// A wire outcome line as one line of `wingsuit do --json`: the same text as
/// [`outcome_json`] gives for the step it came from.
pub fn wire_json_line(line: &proto::OutcomeLine) -> String {
    #[derive(Serialize)]
    struct Line<'a> {
        task: &'a str,
        outcome: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        action: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        n: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        changed: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        answer: Option<&'a str>,
    }
    serde_json::to_string(&Line {
        task: &line.task,
        outcome: &line.outcome,
        action: line.action.as_deref(),
        label: line.label.as_deref(),
        n: line.n,
        changed: line.changed,
        reason: line.reason.as_deref(),
        answer: line.answer.as_deref(),
    })
    .expect("plain data always serializes")
}

/// True for wire outcomes that count as success for `wingsuit do`.
pub fn wire_outcome_ok(line: &proto::OutcomeLine) -> bool {
    matches!(line.outcome.as_str(), "done" | "would_do" | "answered")
}

/// True for the outcomes that count as success for `wingsuit do`.
pub fn outcome_ok(outcome: &StepOutcome) -> bool {
    matches!(
        outcome,
        StepOutcome::Done { .. } | StepOutcome::WouldDo { .. } | StepOutcome::Answered { .. }
    )
}

fn action_name(a: ActionKind) -> &'static str {
    match a {
        ActionKind::Click => "click",
        ActionKind::Type => "type",
        ActionKind::Scroll => "scroll",
        ActionKind::Open => "open",
        ActionKind::Select => "select",
        ActionKind::Drag => "drag",
        ActionKind::Shortcut => "shortcut",
        ActionKind::Focus => "focus",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pilot_config_follows_the_settings() {
        let mut cfg = Config::default();
        cfg.safety.safe_threshold = 0.9;
        cfg.safety.countdown_ms = 5000;
        cfg.safety.confirm_pay = false;
        cfg.general.listen_mode = ListenMode::Always;
        cfg.bar.cursor_speed_ms = 0;
        cfg.agents.loop_limit = 5;
        let p = pilot_config(&cfg);
        assert_eq!(p.thresholds.safe, 0.9);
        assert_eq!(p.thresholds.ask, 0.45);
        assert_eq!(p.countdown_ms, 5000);
        assert!(!p.confirm.contains(&RiskCategory::Pay));
        assert!(p.confirm.contains(&RiskCategory::Send));
        assert!(p.needs_confirm(RiskCategory::Other));
        assert_eq!(p.listen_mode, PilotListenMode::Always);
        assert_eq!(p.cursor_speed_ms, 0);
        assert_eq!(p.loop_limit, 5);
        assert_eq!(p.max_agents, 4);
        cfg.agents.max_agents = 2;
        assert_eq!(pilot_config(&cfg).max_agents, 2);
        assert_eq!(p.blackout, cfg.safety.blackout);
        assert_eq!(p.picker_name, "Kev");
        assert!(!p.dry_run);
        assert_eq!(p.training_log, None, "off unless the user opts in");

        cfg.general.training_log = true;
        let p = pilot_config(&cfg);
        assert!(p.training_log.unwrap().ends_with("logs/training.jsonl"));
    }

    #[test]
    fn model_deadlines_follow_the_settings() {
        let mut cfg = Config::default();
        assert_eq!(cfg.models.llm_pick_timeout_ms, 10_000);
        assert_eq!(cfg.models.vision_timeout_ms, 20_000);
        cfg.models.llm_pick_timeout_ms = 4_000;
        cfg.models.vision_timeout_ms = 9_000;
        let p = pilot_config(&cfg);
        assert_eq!(p.llm_pick_timeout_ms, 4_000);
        assert_eq!(p.vision_timeout_ms, 9_000);
    }

    #[test]
    fn llm_config_pairs_cloud_and_local() {
        let mut cfg = Config::default();
        // The stock Config is the small-Mac set: the 4B writer and planner.
        let l = llm_config(&cfg);
        assert_eq!(l.compose.1.model, "qwen3.5:4b");
        assert_eq!(l.plan.1.model, "qwen3.5:4b");
        cfg.models.local_compose = "qwen3.5:9b".into();
        cfg.models.local_plan = "qwen3.5:9b".into();
        // The config's backup is Haiku; the router's bare default has none.
        assert_eq!(
            llm_config(&cfg),
            LlmConfig {
                backup: Some(ModelRef::cloud("claude-haiku-5-5")),
                ..LlmConfig::default()
            }
        );
        cfg.models.local_plan = "llama4:8b".into();
        let l = llm_config(&cfg);
        assert_eq!(l.plan.1.model, "llama4:8b");
        assert_eq!(l.plan.1.provider, Provider::Ollama);
        assert_eq!(l.plan.0.provider, Provider::Anthropic);
        // A hard loop turn escalates to the reasoning model, and offline to the local planner.
        cfg.models.llm_reason = "claude-fable-5-2".into();
        let l = llm_config(&cfg);
        assert_eq!(l.reason.0.model, "claude-fable-5-2");
        assert_eq!(l.reason.0.provider, Provider::Anthropic);
        assert_eq!(l.reason.1.model, "llama4:8b");
        assert_eq!(l.reason.1.provider, Provider::Ollama);
    }

    #[test]
    fn footer_names_the_stack() {
        let mut cfg = Config::default();
        assert_eq!(
            footer(&cfg),
            "Speech: Apple Speech, on device · Picker: Kev 0.8B on /v1/systemone · LLM: qwen3.5:4b, local"
        );
        cfg.privacy.cloud_consent = true;
        cfg.privacy.local_only = false;
        cfg.models.stt = SttEngine::Voxtral;
        cfg.models.picker_model = "jaredpalmer/kev-4b".into();
        assert_eq!(
            footer(&cfg),
            "Speech: Voxtral, on device · Picker: Kev 4B on /v1/systemone · LLM: Claude"
        );
        assert_eq!(model_name("laya"), "Laya");
    }

    #[test]
    fn outcome_json_shape_is_pinned() {
        let done = StepOutcome::Done {
            action: ActionKind::Click,
            label: "Reply".into(),
            n: 1,
            changed: true,
        };
        assert_eq!(
            outcome_json("click reply", &done),
            r#"{"task":"click reply","outcome":"done","action":"click","label":"Reply","n":1,"changed":true}"#
        );
        let would = StepOutcome::WouldDo {
            action: ActionKind::Type,
            label: "Your reply".into(),
            n: 2,
        };
        assert_eq!(
            outcome_json("write hi", &would),
            r#"{"task":"write hi","outcome":"would_do","action":"type","label":"Your reply","n":2}"#
        );
        assert_eq!(
            outcome_json("x", &StepOutcome::Failed("no such button".into())),
            r#"{"task":"x","outcome":"failed","reason":"no such button"}"#
        );
        assert_eq!(
            outcome_json("x", &StepOutcome::Cancelled),
            r#"{"task":"x","outcome":"cancelled"}"#
        );
        assert_eq!(
            outcome_json("x", &StepOutcome::Asked { answered: false }),
            r#"{"task":"x","outcome":"asked","reason":"skipped"}"#
        );
        let ask = StepOutcome::Question("Which budget?".into());
        let wire: proto::OutcomeLine = OutcomeLine::new("x", &ask).into();
        assert_eq!(
            wire_json_line(&wire),
            r#"{"task":"x","outcome":"asked","reason":"Which budget?"}"#
        );
        assert_eq!(wire_json_line(&wire), outcome_json("x", &ask));
        assert!(!wire_outcome_ok(&wire));
        assert!(outcome_ok(&done) && outcome_ok(&would));
        assert!(!outcome_ok(&StepOutcome::Deferred));
    }

    /// An answer is its own outcome, never a click: the caller reads it in `answer`.
    #[test]
    fn an_answer_prints_as_an_answer() {
        let ans = StepOutcome::Answered {
            text: "18% of 245 is 44.1".into(),
        };
        assert_eq!(
            outcome_json("what's 18% of 245", &ans),
            r#"{"task":"what's 18% of 245","outcome":"answered","answer":"18% of 245 is 44.1"}"#
        );
        assert!(outcome_ok(&ans));
        let wire: proto::OutcomeLine = OutcomeLine::new("q", &ans).into();
        assert_eq!(wire.answer.as_deref(), Some("18% of 245 is 44.1"));
        assert_eq!(wire_json_line(&wire), outcome_json("q", &ans));
        assert!(wire_outcome_ok(&wire));
        assert_eq!(outcome_value(&wire)["answer"], "18% of 245 is 44.1");
    }

    /// `wingsuit do --json` prints the same line whether the step ran here or in the app.
    #[test]
    fn a_wire_line_prints_like_its_step() {
        let steps = [
            StepOutcome::Done {
                action: ActionKind::Click,
                label: "Reply".into(),
                n: 1,
                changed: true,
            },
            StepOutcome::WouldDo {
                action: ActionKind::Type,
                label: "Your reply".into(),
                n: 2,
            },
            StepOutcome::Blocked(copy::HEADLESS_RISKY.into()),
            StepOutcome::Cancelled,
            StepOutcome::Deferred,
            StepOutcome::Answered { text: "4".into() },
        ];
        for out in steps {
            let wire: proto::OutcomeLine = OutcomeLine::new("x", &out).into();
            assert_eq!(wire_json_line(&wire), outcome_json("x", &out));
            assert_eq!(wire_outcome_ok(&wire), outcome_ok(&out), "{out:?}");
        }
    }
}
