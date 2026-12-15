//! Sends the quick and pick bundles to their deciders, concurrently.

use crate::bundles::{pick_questions, quick_questions, state_text};
use crate::decision::{Decision, parse_pick, parse_quick};
use crate::wire::{SystemOneRequest, SystemOneResponse};
use crate::{DecideError, Decider};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use wingsuit_proto::clock::now_ns;
use wingsuit_trace::{Tracer, names};

/// One round of questions about what the user just said.
pub struct DecideInput<'a> {
    pub transcript: &'a str,
    pub utterance: u64,
    /// Titles of the windows the user might mean. A `window` question is asked for 2 or more.
    pub window_titles: &'a [String],
    /// Numbered elements: `{n: line}`. They go only into the `element` question.
    pub options: &'a BTreeMap<String, String>,
    /// The app, the window and the focused element. Never the numbered element list.
    pub screen_text: &'a str,
}

/// Routes quick questions and picks to their deciders. With no quick server, pass the picker
/// for both.
pub struct Router {
    quick: Arc<dyn Decider>,
    pick: Arc<dyn Decider>,
    tracer: Tracer,
}

impl Router {
    pub fn new(quick: Arc<dyn Decider>, pick: Arc<dyn Decider>, tracer: Tracer) -> Self {
        Self {
            quick,
            pick,
            tracer,
        }
    }

    /// Asks both bundles at once (two requests, so Kev does not pad the short rows).
    ///
    /// - When the quick decider is `Unavailable`, the quick bundle is asked once more on the
    ///   picker.
    /// - A quick failure fails the decision. That includes answers that do not parse.
    /// - A pick failure leaves `pick` as `None`; the quick answers still stand.
    /// - Every failure is recorded on its `decide` span as `error`.
    pub async fn decide(&self, req: DecideInput<'_>) -> Result<Decision, DecideError> {
        let state = state_text(req.transcript, req.screen_text);
        // An empty model means "the decider's own" (see `HttpDecider`).
        let quick_req = SystemOneRequest {
            state: state.clone(),
            model: String::new(),
            questions: quick_questions(req.window_titles),
        };
        let pick_req = SystemOneRequest {
            state,
            model: String::new(),
            questions: pick_questions(req.options),
        };
        let utt = req.utterance;

        let quick = async {
            let first = self.quick.as_ref();
            match self
                .ask(first, &quick_req, "quick", utt, false, parse_quick)
                .await
            {
                Err(DecideError::Unavailable(_)) if !self.same_decider() => {
                    let pick = self.pick.as_ref();
                    self.ask(pick, &quick_req, "quick", utt, true, parse_quick)
                        .await
                }
                other => other,
            }
        };
        let pick = self.ask(
            self.pick.as_ref(),
            &pick_req,
            "pick",
            utt,
            false,
            parse_pick,
        );
        let (quick, pick) = tokio::join!(quick, pick);
        let (pick, pick_error) = match pick {
            Ok(p) => (Some(p), None),
            Err(e) => (None, Some(e)),
        };

        Ok(Decision {
            quick: quick?,
            pick,
            pick_error,
            t_ns: now_ns(),
        })
    }

    /// Asks one bundle and reads the answers, inside a `decide` span. Any failure, from the
    /// transport to an answer that does not parse, is recorded on the span as `error`.
    async fn ask<P>(
        &self,
        decider: &dyn Decider,
        req: &SystemOneRequest,
        role: &str,
        utterance: u64,
        fallback: bool,
        parse: fn(&SystemOneResponse) -> Result<P, DecideError>,
    ) -> Result<P, DecideError> {
        let mut span = self
            .tracer
            .start(names::DECIDE)
            .utterance(utterance)
            .attr("model", json!(decider.name()))
            .attr("questions", json!(req.questions.len()))
            .attr("role", json!(role));
        if fallback {
            span = span.attr("fallback", json!(true));
        }
        let out = decider.ask(req).await.and_then(|r| parse(&r));
        if let Err(e) = &out {
            span = span.attr("error", json!(e.to_string()));
        }
        span.end();
        out
    }

    /// True when no separate quick server is configured, so a fallback would retry the same one.
    fn same_decider(&self) -> bool {
        std::ptr::addr_eq(Arc::as_ptr(&self.quick), Arc::as_ptr(&self.pick))
    }
}
