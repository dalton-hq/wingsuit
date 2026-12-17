//! Sends the quick and pick bundles to their deciders, concurrently.

use crate::bundles::{pick_questions, quick_questions, risk_question, state_text};
use crate::decision::{Decision, Pick, QuickAnswers, parse_pick, parse_quick, parse_risk};
use crate::wire::{SystemOneRequest, SystemOneResponse};
use crate::{DecideError, Decider, Question};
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

    /// Routing or addressed speech only. An action would be discarded by
    /// the caller, but a queued request would still occupy the server.
    pub async fn quick(&self, req: DecideInput<'_>) -> Result<QuickAnswers, DecideError> {
        self.ask_quick(&req, quick_questions(req.window_titles), parse_quick)
            .await
    }

    /// An already routed step needs the risk score and the action/target.
    /// Keep separate rows in flight so long choices cannot pad the risk row.
    pub async fn action(
        &self,
        req: DecideInput<'_>,
    ) -> Result<(Result<Pick, DecideError>, u8), DecideError> {
        let (risk, pick) = tokio::join!(
            self.ask_quick(&req, risk_question(), parse_risk),
            self.ask_pick(&req)
        );
        Ok((pick, risk?))
    }

    /// Asks both bundles at once (two requests, so Kev does not pad the short rows).
    ///
    /// - When the quick decider is `Unavailable`, the quick bundle is asked once more on the
    ///   picker.
    /// - A quick failure fails the decision. That includes answers that do not parse.
    /// - A pick failure leaves `pick` as `None`; the quick answers still stand.
    /// - Every failure is recorded on its `decide` span as `error`.
    pub async fn decide(&self, req: DecideInput<'_>) -> Result<Decision, DecideError> {
        let (quick, pick) = tokio::join!(
            self.ask_quick(&req, quick_questions(req.window_titles), parse_quick),
            self.ask_pick(&req)
        );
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

    async fn ask_quick<P>(
        &self,
        input: &DecideInput<'_>,
        questions: BTreeMap<String, Question>,
        parse: fn(&SystemOneResponse) -> Result<P, DecideError>,
    ) -> Result<P, DecideError> {
        let req = SystemOneRequest {
            state: state_text(input.transcript, input.screen_text),
            model: String::new(),
            questions,
        };
        match self
            .ask(
                self.quick.as_ref(),
                &req,
                "quick",
                input.utterance,
                false,
                parse,
            )
            .await
        {
            Err(DecideError::Unavailable(_)) if !self.same_decider() => {
                self.ask(
                    self.pick.as_ref(),
                    &req,
                    "quick",
                    input.utterance,
                    true,
                    parse,
                )
                .await
            }
            other => other,
        }
    }

    async fn ask_pick(&self, input: &DecideInput<'_>) -> Result<Pick, DecideError> {
        let req = SystemOneRequest {
            state: state_text(input.transcript, input.screen_text),
            model: String::new(),
            questions: pick_questions(input.options),
        };
        self.ask(
            self.pick.as_ref(),
            &req,
            "pick",
            input.utterance,
            false,
            parse_pick,
        )
        .await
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
        let response = decider.ask(req).await;
        if let Ok(reply) = &response
            && let Some(ms) = reply.server_ms
        {
            span = span.attr("server_ms", json!(ms));
        }
        let out = response.and_then(|r| parse(&r));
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
