//! One structured model call for the document and file tools: a JSON answer to a schema, with
//! one repair attempt for the phases that may run long.
use super::{
    AgentCtx, Effort, LlmMessage, LlmRequest, LlmRole, Part, Role, StepOutcome, StopReason, Value,
    copy, deadline, json, names,
};
use serde::de::DeserializeOwned;

/// Only a consented recovery on an already verified page may use pixels.
/// Destination resolution is unconditionally text-only, including on retry.
pub(super) fn content(
    llm: &super::LlmRouter,
    phase: &str,
    text: String,
    image: Option<Vec<u8>>,
) -> (LlmRole, Vec<Part>) {
    if matches!(phase, "page" | "outcome")
        && llm.uses_cloud_for(LlmRole::Plan)
        && llm.uses_cloud_for(LlmRole::Deep)
        && let Some(png) = image.filter(|bytes| !bytes.is_empty())
    {
        (LlmRole::Deep, vec![Part::ImagePng(png), Part::Text(text)])
    } else {
        (LlmRole::Plan, vec![Part::Text(text)])
    }
}

/// Only counts, timings and the chosen role are traced. Never log the
/// destination, user prompt, model output, evidence rows or pixels.
pub(crate) async fn decide<T: DeserializeOwned>(
    ctx: &AgentCtx,
    utterance: u64,
    phase: &str,
    prompt: &str,
    text: String,
    schema: Value,
    image: Option<Vec<u8>>,
) -> Result<T, StepOutcome> {
    let fail = |msg: &str| StepOutcome::Failed(msg.to_owned());
    let llm = ctx.llm.as_ref().ok_or_else(|| fail(copy::DRIVE_NO_MODEL))?;
    let (role, parts) = content(llm, phase, text, image);
    let (client, model) = llm.pick(role);
    // Larger ledgers can legitimately exceed the short action budget. Keep
    // this limit specific to structured data, including its independent audit.
    let structured = matches!(
        phase.split('.').next(),
        Some("assembly" | "calculation" | "fields" | "coverage")
    );
    let mut req = LlmRequest {
        system: prompt.into(),
        messages: vec![LlmMessage {
            role: Role::User,
            parts,
        }],
        max_tokens: if structured { 4096 } else { 2048 },
        effort: Some(Effort::Low),
        json_schema: Some(schema),
    };
    let budget = if structured && llm.uses_cloud_for(role) {
        let limits = &ctx.cfg.drive;
        std::time::Duration::from_millis(
            limits
                .cloud_calculation_ms
                .min(limits.cloud_total_ms)
                .into(),
        )
    } else {
        deadline(ctx, llm, phase == "destination", LlmRole::Plan)
    };
    // A malformed or incomplete transcript is never evidence. One fresh
    // attempt can repair a missing reader without rerunning its successful
    // sibling or inviting another vote on a disagreement or refusal.
    let mut retry = matches!(
        phase,
        "assembly"
            | "assembly.audit"
            | "assembly.sequence"
            | "assembly.sequence.audit"
            | "coverage"
            | "coverage.audit"
    );
    let mut repaired = false;
    loop {
        if ctx.cancel.is_cancelled() {
            return Err(StepOutcome::Cancelled);
        }
        let span = ctx
            .tracer
            .start(names::DRIVE_TURN)
            .utterance(utterance)
            .agent(&ctx.name)
            .attr("phase", json!(phase))
            .attr("visual", json!(role == LlmRole::Deep))
            .attr("model", json!(model))
            .attr("retry", json!(repaired));
        let res = tokio::select! {
            biased;
            ()=ctx.cancel.cancelled()=>return Err(StepOutcome::Cancelled),
            result=tokio::time::timeout(budget, client.complete(&model,&req))=>result,
        };
        let Ok(Ok(response)) = res else {
            span.attr(
                "outcome",
                json!(if res.is_err() { "timeout" } else { "error" }),
            )
            .end();
            return Err(fail(if res.is_err() {
                copy::DRIVE_SLOW
            } else {
                copy::DRIVE_NO_MODEL
            }));
        };
        let parsed = (response.stop == StopReason::EndTurn)
            .then(|| crate::fallback::parse_json(&response.text))
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok());
        span.attr("input_tokens", json!(response.input_tokens))
            .attr("output_tokens", json!(response.output_tokens))
            .attr("truncated", json!(response.stop == StopReason::MaxTokens))
            .attr("ok", json!(parsed.is_some()))
            .end();
        if let Some(parsed) = parsed {
            return Ok(parsed);
        }
        if !retry || !matches!(response.stop, StopReason::MaxTokens | StopReason::EndTurn) {
            return Err(fail(copy::DRIVE_CONFUSED));
        }
        retry = false;
        repaired = true;
        req.system.push_str("\nRebuild only the complete compact JSON from the supplied evidence. Follow the schema exactly and omit explanations.");
    }
}
