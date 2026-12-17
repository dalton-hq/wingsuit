//! Resolve requests that name a destination indirectly before inspecting any app.
use super::{
    AgentCtx, Effort, LlmMessage, LlmRequest, LlmRole, Part, Role, StepOutcome, StopReason, Value,
    copy, deadline, json, names, said_words, unled, web,
};
use crate::web::{Browser, WebRequest};
use serde::{Deserialize, de::DeserializeOwned};

/// Conservative on a changing transcript. Hold unfamiliar launches and
/// compound goals for the final while keeping explicit native commands fast.
pub(crate) fn possible(text: &str) -> bool {
    let shape = crate::spans::command_shape(text);
    let raw = said_words(&shape);
    let words = unled(&raw);
    if matches!(words.first().map(String::as_str), Some("in" | "on")) {
        return web::browser_goal(&shape)
            .is_some_and(|(_, rest)| possible_command(&said_words(&rest)));
    }
    possible_command(&raw)
}

/// A tentative activity is still a request for that activity. Never unwrap
/// arbitrary payloads, local commands or app launches in this step.
fn activity(words: &[String]) -> Option<&[String]> {
    let words = match words {
        [verb, to, rest @ ..] if verb == "try" && to == "to" => rest,
        _ => words,
    };
    matches!(
        words.first().map(String::as_str),
        Some("play" | "visit" | "solve" | "win" | "browse" | "beat" | "finish" | "complete")
    )
    .then_some(words)
}

fn introduces_text(word: &str) -> bool {
    matches!(word, "type" | "write" | "dictate" | "paste" | "say")
}

/// Use the pilot's shared request and question recognizers for a named
/// public source. A website mentioned in text to write, a control to click,
/// or a reference to the page already on screen doesn't name a new source.
fn public_source(raw: &[String], words: &[String]) -> bool {
    let [first, object, ..] = words else {
        return false;
    };
    let Some(site) = words.iter().position(|w| {
        matches!(
            w.as_str(),
            "website" | "site" | "web" | "internet" | "online"
        )
    }) else {
        return false;
    };
    if crate::spans::COMMAND_VERBS.contains(&first.as_str())
        || super::TO_ME_VERBS.contains(&first.as_str())
        || super::CHANGE_VERBS.contains(&first.as_str())
        || introduces_text(first)
        || super::plans_own(words)
        || super::says_you(words)
        || words.iter().any(|w| {
            matches!(
                w.as_str(),
                "this"
                    | "that"
                    | "these"
                    | "those"
                    | "my"
                    | "our"
                    | "selected"
                    | "current"
                    | "here"
            )
        })
    {
        return false;
    }
    let request = words.join(" ");
    if crate::sources::read_only(&request)
        && (super::asks_for_something(words)
            || super::is_question(words)
            || super::TELL_ME.iter().any(|q| super::starts_with(words, q)))
    {
        return true;
    }
    // Even an unfamiliar task can identify its source and desired output.
    // Require an explicit location plus an addressed request or result clause.
    super::OBJECT_STARTS.contains(&object.as_str())
        && words[..site]
            .iter()
            .any(|w| matches!(w.as_str(), "on" | "from" | "at" | "using"))
        && (super::says_you(&raw[..raw.len() - words.len()])
            || super::TELL_ME
                .iter()
                .any(|q| super::holds(&words[site..], q)))
        && crate::plan::hint_for(&request, false).is_none()
}

fn possible_command(raw: &[String]) -> bool {
    let words = unled(raw);
    let Some(first) = words.first() else {
        return false;
    };
    if activity(words).is_some() {
        return true;
    }
    match first.as_str() {
        "open" | "launch" | "navigate" => true,
        "go" | "take" => words.iter().take(3).any(|w| w == "to"),
        "find" | "use" | "get" | "start" | "run" | "look" | "search" | "try" => {
            words.iter().any(|w| {
                matches!(
                    w.as_str(),
                    "website"
                        | "site"
                        | "page"
                        | "online"
                        | "browser"
                        | "way"
                        | "web"
                        | "internet"
                        | "tool"
                        | "game"
                )
            })
        }
        _ => public_source(raw, words),
    }
}

/// A bare name may be a local file or an installed application. Only use
/// this route when neither local resolver could identify the destination.
/// Do not turn a command about an existing control or its payload into a
/// site name, even if it starts with "open".
pub(crate) fn unresolved_name(text: &str) -> bool {
    let Some(name) = super::requested_app(text) else {
        return false;
    };
    let Some(candidate) = crate::files::parse(&format!("open {name}")) else {
        return false;
    };
    if candidate.app.is_some()
        || candidate.folder.is_some()
        || candidate.ext.is_some()
        || candidate.kind.is_some()
        || candidate.name.len() > 6
        || crate::sources::confidential(text)
        || crate::teach::is_how_to(text)
        || web::parse(text).is_some()
        || super::web_target(text).is_some()
        || super::link::Request::parse(text).is_some()
    {
        return false;
    }
    if name.split_whitespace().any(|word| {
        matches!(
            word,
            "a" | "an"
                | "the"
                | "my"
                | "our"
                | "this"
                | "that"
                | "it"
                | "here"
                | "current"
                | "recent"
                | "selected"
                | "next"
                | "last"
                | "previous"
                | "inbox"
                | "draft"
                | "editor"
                | "note"
                | "message"
                | "email"
                | "private"
                | "confidential"
                | "application"
                | "clipboard"
                | "in"
                | "using"
                | "with"
                | "from"
                | "to"
                | "on"
                | "not"
                | "never"
                | "don't"
                | "cancel"
                | "type"
                | "write"
                | "paste"
        )
    }) {
        return false;
    }
    super::joined_clauses(&crate::text::unfilled(text)).is_none_or(|(_, tail)| {
        let words = said_words(tail);
        matches!(
            unled(&words).first().map(String::as_str),
            Some("find" | "look" | "check" | "search" | "click" | "select" | "scroll")
        )
    })
}

/// Native launches, explicit addresses, local documents, commands in a
/// particular app, and quoted/dictated content have their own routes.
pub(crate) fn needs_plan(text: &str) -> bool {
    if !possible(text)
        || crate::sources::confidential(text)
        || crate::teach::is_how_to(text)
        || crate::files::explicit(text).is_some()
        || crate::files::follow_up(text).is_some()
        || super::local_document(text).is_some()
        || web::parse(text).is_some()
        || super::web_target(text).is_some()
        || super::link::Request::parse(text).is_some()
    {
        return false;
    }
    let raw = said_words(text);
    let words = unled(&raw);
    let activity = activity(words);
    let words = activity.unwrap_or(words);
    let has = |set: &[&str]| words.iter().any(|w| set.contains(&w.as_str()));
    if words.len() < 2
        || has(&[
            "file",
            "files",
            "document",
            "folder",
            "finder",
            "tab",
            "window",
            "desktop",
            "password",
            "credential",
            "clipboard",
            "private",
            "confidential",
            "don't",
            "dont",
            "not",
            "never",
            "cancel",
        ])
        || words.windows(2).any(|p| {
            matches!(p[0].as_str(), "next" | "last" | "previous")
                && matches!(p[1].as_str(), "page" | "one" | "app" | "screen")
        })
    {
        return false;
    }
    // A longer name is not evidence of a public destination. Even an unavailable
    // app or a file with no extension belongs to the local resolver first.
    let target = match words {
        [verb, me, to, target @ ..] if verb == "take" && me == "me" && to == "to" => target,
        [verb, up, target @ ..] if verb == "open" && up == "up" => target,
        [verb, to, target @ ..] if matches!(verb.as_str(), "go" | "navigate") && to == "to" => {
            target
        }
        [_, target @ ..] => target,
        [] => return false,
    };
    // "Open the editor and type 'visit a website'" is a request for an editor.
    // Only the destination clause, or an explicit follow-up activity, can opt in.
    let end = target
        .iter()
        .position(|w| matches!(w.as_str(), "and" | "then") || introduces_text(w))
        .unwrap_or(target.len());
    let (target, mut next) = target.split_at(end);
    if matches!(
        target.first().map(String::as_str),
        None | Some("it" | "this" | "that" | "these" | "those" | "my" | "our")
    ) {
        return false;
    }
    if target.iter().any(|t| {
        matches!(
            t.as_str(),
            "app"
                | "application"
                | "draft"
                | "editor"
                | "note"
                | "notes"
                | "inbox"
                | "email"
                | "attachment"
                | "message"
                | "selection"
        )
    }) {
        return false;
    }
    if (activity.is_some()
        && (!matches!(words[0].as_str(), "finish" | "complete")
            || matches!(target[0].as_str(), "a" | "an")
            || (target[0] == "the" && super::holds(target, "for me"))))
        || super::holds(target, "way to")
        || target.iter().any(|w| {
            matches!(
                w.as_str(),
                "website" | "site" | "online" | "browser" | "web" | "internet" | "tool" | "game"
            )
        })
    {
        return true;
    }
    while let [join, rest @ ..] = next
        && matches!(join.as_str(), "and" | "then")
    {
        next = rest;
    }
    let next = unled(next);
    let next = if super::starts_with(next, "try to") {
        &next[2..]
    } else {
        next
    };
    // Unknown activities with a stated outcome need reasoning. Concrete
    // native manipulations, messages and text payloads stay local.
    if let Some(verb) = next.first() {
        if matches!(words[0].as_str(), "go" | "navigate" | "take")
            && matches!(
                verb.as_str(),
                "find" | "check" | "look" | "read" | "search" | "show"
            )
        {
            return true;
        }
        return !matches!(
            verb.as_str(),
            "type"
                | "write"
                | "paste"
                | "dictate"
                | "say"
                | "edit"
                | "find"
                | "organize"
                | "search"
                | "open"
                | "click"
                | "scroll"
                | "press"
                | "select"
                | "send"
                | "reply"
                | "make"
                | "create"
                | "save"
                | "close"
                | "show"
                | "tell"
                | "read"
                | "summarize"
                | "check"
                | "compare"
        );
    }
    false
}

#[derive(Deserialize, Clone, Copy, Eq, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Intent {
    Open,
    Read,
    Act,
}

/// The user's request sets the minimum evidence for success. A planner can
/// suggest a destination but cannot erase a second instruction or call a
/// requested activity complete when only the landing page has loaded.
fn required_intent(text: &str, proposed: Intent) -> Intent {
    let command = web::browser_goal(text);
    let text = command.as_ref().map_or(text, |(_, words)| words);
    let raw = said_words(text);
    let words = unled(&raw);
    let verb = words.first().map_or("", String::as_str);
    if matches!(
        verb,
        "play" | "solve" | "win" | "beat" | "finish" | "complete" | "run" | "start" | "use" | "try"
    ) {
        return Intent::Act;
    }
    let mut read = public_source(&raw, words)
        || matches!(verb, "find" | "look" | "search")
            && !words
                .iter()
                .any(|w| matches!(w.as_str(), "website" | "site" | "tool" | "way" | "game"));
    let request = crate::text::unfilled(text);
    let mut clause = request.as_str();
    while let Some((_, tail)) = super::joined_clauses(clause) {
        clause = tail;
        let words = said_words(tail);
        let next = match unled(&words) {
            [then, rest @ ..] if then == "then" => unled(rest),
            next => next,
        };
        // A follow-up question can qualify the same reading. Inspect each
        // later clause too, so a subsequent action still requires new evidence.
        if read {
            let question = match next {
                [prep, rest @ ..]
                    if matches!(
                        prep.as_str(),
                        "at" | "by" | "for" | "from" | "in" | "on" | "to" | "until" | "with"
                    ) =>
                {
                    rest
                }
                _ => next,
            };
            if super::is_question(question)
                || matches!(question, [first, _, ..] if matches!(first.as_str(), "how" | "whether"))
            {
                continue;
            }
        }
        match next.first().map(String::as_str) {
            Some(
                "find" | "read" | "tell" | "report" | "check" | "show" | "list" | "look"
                | "summarize" | "compare" | "contrast" | "explain" | "describe",
            ) => read = true,
            Some("thanks" | "thank") | None => (),
            Some(_) => return Intent::Act,
        }
    }
    if read && proposed == Intent::Open {
        Intent::Read
    } else {
        proposed
    }
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    service: String,
    #[serde(default)]
    success: String,
    kind: String,
    target: String,
    #[serde(default)]
    alternatives: Vec<String>,
    #[serde(default)]
    choose_method: bool,
    intent: Intent,
    count: usize,
}

#[derive(Debug)]
pub(crate) struct Plan {
    pub pages: Vec<WebRequest>,
    /// The user delegated a result. This only affects planning, never
    /// authorization, credentials, or the per-action scope checks.
    pub choose_method: bool,
    pub intent: Intent,
    pub count: usize,
}

/// A provider suggestion can launch only a public HTTPS landing page. Never
/// hand a model-supplied scheme, port, userinfo, query or arbitrary payload
/// to LaunchServices. User-supplied URLs take the separate explicit route.
pub(super) fn landing(raw: &str) -> Option<String> {
    let (domain, path) = web::https_parts(raw)?;
    if raw.len() > 192
        || domain.len() > 90
        || !raw.is_ascii()
        || !domain.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 48
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    let (_, tld) = domain.rsplit_once('.')?;
    if tld.len() < 2
        || !tld.bytes().all(|b| b.is_ascii_alphabetic())
        || matches!(
            tld.to_ascii_lowercase().as_str(),
            "local"
                | "internal"
                | "test"
                | "invalid"
                | "localhost"
                | "home"
                | "lan"
                | "corp"
                | "arpa"
                | "onion"
        )
    {
        return None;
    }
    if path.split('/').count() > 6
        || path.contains("//")
        || path.split('/').any(|s| {
            s.len() > 42
                || s.starts_with('.')
                || !s
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
                || s.to_ascii_lowercase().split(['.', '-', '_']).any(|p| {
                    matches!(
                        p,
                        "logout"
                            | "signout"
                            | "delete"
                            | "remove"
                            | "pay"
                            | "checkout"
                            | "confirm"
                            | "unsubscribe"
                            | "authorize"
                            | "send"
                            | "redirect"
                            | "callback"
                            | "reset"
                            | "install"
                            | "download"
                            | "invite"
                    )
                })
        })
    {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    (url.domain()?.eq_ignore_ascii_case(domain) && url.scheme() == "https").then(|| url.into())
}

fn schema() -> Value {
    json!({
        "type":"object","additionalProperties":false,
        "properties":{
            "service":{"type":"string"},"success":{"type":"string"},
            "kind":{"type":"string","enum":["web","ask","here"]},"target":{"type":"string"},
            "alternatives":{"type":"array","items":{"type":"string"}},
            "choose_method":{"type":"boolean"},
            "intent":{"type":"string","enum":["open","read","act"]},"count":{"type":"integer"}
        },
        "required":["service","success","kind","target","alternatives","intent","count","choose_method"]
    })
}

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
        deadline(ctx, llm, phase == "destination", super::Mind::Quick)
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

pub(crate) const COUNT_ASK: &str =
    "How many times should I repeat it? I can do up to ten in one request.";
pub(crate) const SITE_ASK: &str = "Which website should I use? Please include its address.";

/// A proposed count is never authority for repetitions. Keep a prepared
/// plan while waiting for the user's answer so no new prediction is needed.
pub(crate) enum Resolution {
    Ready(Plan),
    Count(Plan),
    /// The user's words point at something already open in front of them ("the game on the
    /// screen"), not at a site to find: work in the window in front.
    Here,
}

impl Plan {
    fn authorize(mut self, original: &str) -> Resolution {
        if self.intent == Intent::Act {
            let Ok(count) = permitted_count(original, self.count) else {
                return Resolution::Count(self);
            };
            self.count = count;
        } else {
            self.count = 1;
        }
        Resolution::Ready(self)
    }
}

/// An explicit destination supplied in response to a question is the
/// only site to use. Do not relay the address or invent alternative hosts.
pub(crate) fn at_address(request: &str, browser: Browser, address: &str) -> Option<Resolution> {
    let address = address.trim().trim_end_matches(['.', ',', '!']);
    let url = landing(&format!(
        "https://{}",
        address.strip_prefix("https://").unwrap_or(address)
    ))?;
    let plan = Plan {
        choose_method: false,
        pages: vec![WebRequest {
            url,
            browser: Some(browser),
        }],
        intent: required_intent(request, Intent::Open),
        count: 1,
    };
    Some(plan.authorize(request))
}

/// The planner gets the user's words alone, never a window: from them it can tell a request
/// about what is already in front of the user ([`Resolution::Here`]) from one about a site.
pub(crate) async fn resolve(
    ctx: &AgentCtx,
    utterance: u64,
    text: &str,
    original: &str,
    browser: Browser,
) -> Result<Resolution, StepOutcome> {
    let ask = || StepOutcome::Question(SITE_ASK.into());
    if ctx
        .typed_secrets()
        .iter()
        .any(|s| !s.is_empty() && text.contains(s))
        || crate::sources::confidential(text)
    {
        return Err(ask());
    }
    let plan: Choice = decide(
        ctx,
        utterance,
        "destination",
        include_str!("../prompts/destination.md"),
        text.to_owned(),
        schema(),
        None,
    )
    .await?;
    if plan.kind == "here" {
        return Ok(Resolution::Here);
    }
    if plan.kind == "ask" && !plan.target.trim().is_empty() && plan.target.len() < 250 {
        return Err(StepOutcome::Question(plan.target));
    }
    if plan.kind != "web"
        || plan.service.trim().is_empty()
        || plan.success.trim().is_empty()
        || plan.success.len() > 800
    {
        return Err(ask());
    }
    let intent = required_intent(original, plan.intent);
    let pages = candidate_pages(&plan, text, original, browser);
    if pages.is_empty() {
        return Err(ask());
    }
    Ok(Plan {
        choose_method: plan.choose_method && intent == Intent::Act,
        pages,
        intent,
        count: plan.count,
    }
    .authorize(original))
}

fn candidate_pages(plan: &Choice, text: &str, original: &str, browser: Browser) -> Vec<WebRequest> {
    // The first proposal and later retries have the same provider scope.
    // Never promote a model's fallback over a user-selected destination.
    let delegated = text == original && flexible(original);
    let requested = specified_site(original);
    let mut pages = Vec::<WebRequest>::new();
    let mut deferred = Vec::new();
    let alternates = if delegated || requested.is_some() {
        2
    } else {
        0
    };
    for url in std::iter::once(&plan.target)
        .chain(plan.alternatives.iter().take(alternates))
        .filter_map(|s| landing(s))
    {
        let page = WebRequest {
            url,
            browser: Some(browser),
        };
        if let Some(site) = &requested
            && (!site.host().eq_ignore_ascii_case(page.host())
                || (web::https_parts(&site.url).is_none_or(|(_, path)| !path.is_empty())
                    && !web::matches_destination(&site.url, &page.url)))
        {
            continue;
        }
        if pages.contains(&page) || deferred.contains(&page) {
            continue;
        }
        // Preserve the planner's provider order. A host resembling words
        // in the request or service name says nothing about its controls.
        // Try other providers before another path at the same provider.
        if pages
            .iter()
            .any(|old| old.host().eq_ignore_ascii_case(page.host()))
        {
            deferred.push(page);
        } else {
            pages.push(page);
        }
        if !delegated {
            break;
        }
    }
    pages.extend(deferred);
    pages
}

/// Only when an alternate provider is actually needed. A familiar fallback
/// may offer the same service with the wrong frequency or access policy.
/// This pass can veto one public suggestion. It receives no observations,
/// and has no capability to suggest a new address or approve a click.
pub(crate) async fn incompatible_alternative(
    ctx: &AgentCtx,
    utterance: u64,
    request: &str,
    candidate: &WebRequest,
) -> Result<bool, StepOutcome> {
    #[derive(Deserialize)]
    struct Check {
        incompatible: bool,
    }
    if !flexible(request) || landing(&candidate.url).as_ref() != Some(&candidate.url) {
        return Ok(false);
    }
    let check: Check = decide(
        ctx,
        utterance,
        "provider",
        "Check one proposed substitute against the user's full request. Identify this provider's actual usage limit or access requirement in at most eight words. Set incompatible true if the service is known to conflict with the required mode, access, or frequency. A one-time event or a daily-only service cannot support repeating the activity freely in this session. Never assume a premium account or unused limited attempt. For an unknown provider without a clear conflict leave incompatible false. Do not invent features.",
        json!({"request":request,"candidate":candidate.url}).to_string(),
        json!({"type":"object","additionalProperties":false,
          "properties":{"constraint":{"type":"string"},"incompatible":{"type":"boolean"}},
          "required":["constraint","incompatible"]}),
        None,
    )
    .await?;
    Ok(check.incompatible)
}

/// A failed page is untrusted. Plan at most once more from the user's
/// request and the original model's public hosts. Never feed page text,
/// links, failure messages, or a URL supplied in a user clarification back
/// into destination selection. Keep the original result and count.
pub(crate) async fn alternatives(
    ctx: &AgentCtx,
    utterance: u64,
    request: &str,
    tried: &[WebRequest],
    browser: Browser,
) -> Result<Vec<WebRequest>, StepOutcome> {
    let excluded: Vec<_> = tried.iter().map(WebRequest::host).collect();
    let input = format!(
        "Original user request: {request:?}\nThese providers were unsuitable: {excluded:?}. Find a different public provider with the requested capabilities. Do not repeat these domains, suggest a different variant, or change the goal. If none are known, return kind ask."
    );
    let choice: Choice = decide(
        ctx,
        utterance,
        "destination",
        include_str!("../prompts/destination.md"),
        input,
        schema(),
        None,
    )
    .await?;
    if choice.kind != "web" {
        return Ok(Vec::new());
    }
    let mut additional = Vec::<WebRequest>::new();
    for url in std::iter::once(&choice.target)
        .chain(choice.alternatives.iter().take(2))
        .filter_map(|s| landing(s))
    {
        let page = WebRequest {
            url,
            browser: Some(browser),
        };
        if !tried
            .iter()
            .chain(&additional)
            .any(|old| old.host().eq_ignore_ascii_case(page.host()))
        {
            additional.push(page);
        }
    }
    Ok(additional)
}

fn specified_site(request: &str) -> Option<WebRequest> {
    request
        .split_whitespace()
        .filter(|word| word.contains('.'))
        .find_map(web::parse)
}

pub(crate) fn flexible(request: &str) -> bool {
    let browser_goal = web::browser_goal(request);
    let words = said_words(
        browser_goal
            .as_ref()
            .map_or(request, |(_, goal)| goal.as_str()),
    );
    if request.contains("://")
        || specified_site(request).is_some()
        || words
            .iter()
            .any(|s| matches!(s.as_str(), "only" | "specifically" | "exclusively"))
        || words.windows(2).any(|w| {
            matches!(w[0].as_str(), "at" | "via" | "using" | "on" | "from")
                && !w[1].starts_with(|c: char| c.is_ascii_digit())
        })
    {
        return false;
    }
    let unspecified_activity = activity(unled(&words)).is_some_and(|a| {
        !matches!(a[0].as_str(), "browse" | "visit")
            && !a
                .iter()
                .any(|w| matches!(w.as_str(), "with" | "site" | "website"))
    });
    let generic_site = match unled(&words) {
        [_, article, rest @ ..] if matches!(article.as_str(), "a" | "an" | "any" | "some") => rest
            .iter()
            .take_while(|w| !matches!(w.as_str(), "and" | "then"))
            .any(|w| matches!(w.as_str(), "site" | "website" | "tool")),
        _ => false,
    };
    // Indefinite online tools leave provider choice to Wingsuit. Do not
    // generalize that permission to a named domain or an explicit source.
    let unbound_tool = ["an online", "any online", "an internet", "a web based"]
        .iter()
        .any(|term| super::holds(&words, term));
    unspecified_activity
        || generic_site
        || unbound_tool
        || [
            "a way to",
            "some way to",
            "a site to",
            "a website to",
            "a tool to",
            "any website",
            "any site",
            "any tool",
        ]
        .iter()
        .any(|term| super::holds(&words, term))
}

fn permitted_count(text: &str, wanted: usize) -> Result<usize, StepOutcome> {
    let raw = said_words(text);
    let words = raw.join(" ");
    let many = [
        "as many as",
        "as much as",
        "keep going",
        "keep playing",
        "as often as",
        "over and over",
        "as many times",
    ]
    .iter()
    .any(|p| words.contains(p));
    let ask = || StepOutcome::Question(COUNT_ASK.into());
    let numerals = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
        "eleven", "twelve",
    ];
    let mut requested = None;
    for (i, word) in raw.iter().enumerate() {
        let count = match word.as_str() {
            "twice" => 2,
            "thrice" => 3,
            _ if raw.get(i + 1).is_some_and(|unit| {
                matches!(
                    unit.as_str(),
                    "times"
                        | "rounds"
                        | "runs"
                        | "games"
                        | "puzzles"
                        | "attempts"
                        | "sessions"
                        | "tries"
                        | "repetitions"
                        | "exercises"
                        | "lessons"
                )
            }) =>
            {
                let Some(n) = word
                    .parse::<usize>()
                    .ok()
                    .or_else(|| numerals.iter().position(|w| *w == word))
                else {
                    continue;
                };
                n
            }
            _ => continue,
        };
        if !(1..=10).contains(&count) || requested.is_some_and(|prior| prior != count) {
            return Err(ask());
        }
        requested = Some(count);
    }
    if let Some(count) = requested {
        return Ok(count);
    }
    if many {
        return Ok(5);
    }
    if wanted == 1 {
        return Ok(1);
    }
    Err(ask())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_question_about_the_first_answer_still_needs_a_reading() {
        for text in [
            "Compare the visitor passes on the Louvre museum website and tell me which is cheaper and by how much",
            "Open the transit site and compare the fares, then tell me which is lower and by what percentage",
            "Find the public schedule online and tell me when the doors open and at what time they close",
            "Open the forecast website and check tomorrow's temperatures and how they differ",
            "Read the course listings on the school website and tell me which is longer and whether it has prerequisites",
        ] {
            for proposed in [Intent::Open, Intent::Read] {
                assert_eq!(required_intent(text, proposed), Intent::Read, "{text}");
            }
            assert_eq!(required_intent(text, Intent::Act), Intent::Act, "{text}");
        }
        for text in [
            "Open the site and compare the fares and select the cheaper one",
            "Find the schedule online and tell me when it opens and then set a timer",
            "Open the transit site and check the fares and by how much they differ, then buy the cheaper pass",
            "Open the website and tell me how much it costs and chart the options",
        ] {
            assert_eq!(required_intent(text, Intent::Read), Intent::Act, "{text}");
        }
    }

    #[test]
    fn a_page_load_or_existing_text_cannot_prove_requested_work() {
        for text in [
            "win a geography challenge for me",
            "open the science museum site and chart the exhibits",
            "open a website and then try to configure a new map",
            "in Chrome, solve a geography challenge",
            "open a website and find the exhibit then select its schedule",
        ] {
            for predicted in [Intent::Open, Intent::Read] {
                assert_eq!(required_intent(text, predicted), Intent::Act, "{text}");
            }
        }
        for text in [
            "open a gallery site and read the schedule",
            "find the gallery's opening hours online",
            "How much is admission on the gallery website?",
            "Compare the visitor passes on the museum website and tell me which is cheaper",
            "In Safari, compare the visitor passes on the museum website",
        ] {
            assert_eq!(required_intent(text, Intent::Open), Intent::Read, "{text}");
        }
        for text in [
            "open an online drawing tool",
            "open a way to practice drawing",
            "open a gallery website in Chrome",
        ] {
            assert_eq!(required_intent(text, Intent::Open), Intent::Open, "{text}");
        }
    }
    #[test]
    fn inference_is_not_permission_for_a_private_address_or_an_arbitrary_query() {
        for url in [
            "http://planner.app",
            "https://localhost/",
            "https://127.1/",
            "https://[::1]",
            "https://my.mac.local",
            "https://redirect.example.com/path?q=hi",
            "https://x.test@other.com/",
            "https://site.org:8888/",
            "https://site.org/%2f",
            "https://site.org/../delete",
            "https://example.net/login#data",
            "file:///tmp/docs",
            "https://example.net/logout",
            "https://example.net/delete/all",
            "https://example.net/send/now",
            "https://example.net\\@other.net/",
        ] {
            assert!(landing(url).is_none(), "{url}");
        }
        assert_eq!(
            landing("https://www.example.org").unwrap(),
            "https://www.example.org/"
        );
        assert_eq!(
            landing("https://tools.example.org/en/speed-test/").unwrap(),
            "https://tools.example.org/en/speed-test/"
        );
    }

    #[test]
    fn local_launches_do_not_send_file_or_app_instructions_to_destination_planning() {
        for text in [
            "open my favorite notes",
            "open up my favorite notes",
            "please open the blue swatch",
            "open blue swatch with BadViewer",
            "open the latest draft in the editor",
            "open Mail and organize my inbox",
            "open the design app and create a new project",
            "open my notes.txt and find a website",
            "open the editor and type 'visit an online tool'",
            "open the editor, type 'visit an online tool'",
            "go to my favorite notes",
            "launch the calendar app",
        ] {
            assert!(!needs_plan(text) && !unresolved_name(text), "{text}");
        }
    }

    #[test]
    fn public_destinations_and_activity_goals_can_be_named_indirectly() {
        for text in [
            "open a way to practice Italian for me",
            "open a time zone converter on the web",
            "open a puzzle and solve it",
            "open a puzzle and then solve it",
            "go ahead and open an online metronome",
            "go to an online stopwatch and start it",
            "open a way to play a game and win as much as possible",
        ] {
            assert!(needs_plan(text), "{text}");
        }
    }

    #[test]
    fn mentions_are_not_launch_requests() {
        for words in [
            "type open an online clock and set the alarm",
            "write that I can play games",
            "reply that I won",
            "open my notes.txt and edit it",
            "open a private site with my password",
            "how do I open an online calculator?",
            "play it again",
            "open the last tab",
            "go to the next page",
            "open the file in Finder and export it",
        ] {
            assert!(!needs_plan(words) && !unresolved_name(words), "{words}");
        }
        for words in [
            "get an online conversion tool",
            "open an online metronome and set it to 96 BPM",
            "Find a way to practice the capitals of Europe",
            "Can you play chess for me?",
            "Open a way to draw a triangle for me",
            "visit an online stopwatch and start it",
        ] {
            assert!(needs_plan(words), "{words}");
        }
    }
}

#[cfg(test)]
mod requested_outcomes {
    use super::*;
    #[test]
    fn an_explicit_limit_outweighs_the_guess() {
        for (words, guess, permitted) in [
            ("Complete two exercises", 1, 2),
            ("Repeat this three times", 7, 3),
            ("Play the lesson twice", 1, 2),
            ("Complete two rounds then tell me the time", 1, 2),
            ("Set a timer for three minutes", 1, 1),
            ("Set a tempo of 90 beats per minute", 1, 1),
            ("Repeat as much as possible", 1, 5),
        ] {
            assert_eq!(permitted_count(words, guess).unwrap(), permitted, "{words}");
        }
        for words in [
            "do 12 rounds",
            "practice this eleven times",
            "do two rounds or three rounds",
        ] {
            assert!(permitted_count(words, 1).is_err(), "{words}");
        }
    }
}

#[cfg(test)]
mod delegated_choice {
    use super::{Browser, Choice, Intent, candidate_pages};

    fn candidates(text: &str, original: &str, urls: &[&str]) -> Vec<String> {
        let plan = Choice {
            choose_method: false,
            service: "Interval timer".into(),
            success: "Start the timer".into(),
            kind: "web".into(),
            target: urls[0].into(),
            alternatives: urls[1..].iter().map(|url| (*url).into()).collect(),
            intent: Intent::Act,
            count: 1,
        };
        candidate_pages(&plan, text, original, Browser::Safari)
            .into_iter()
            .map(|page| {
                assert_eq!(page.browser, Some(Browser::Safari));
                page.url
            })
            .collect()
    }

    #[test]
    fn matching_request_or_service_words_never_promotes_an_alternative() {
        let request = "Open an online stopwatch and start it";
        let urls = [
            "https://example.org/tools/clock",
            "https://stopwatch.example.net/",
            "https://interval-timer.example.com/",
        ];
        assert_eq!(candidates(request, request, &urls), urls);
    }

    #[test]
    fn different_providers_precede_second_routes_without_losing_or_repeating_a_route() {
        let request = "Open an online timer and start it";
        let first = "https://example.org/timer";
        let second = "https://www.example.org/tools";
        let other = "https://example.net/timer";
        assert_eq!(
            candidates(request, request, &[first, second, other]),
            [first, other, second]
        );
        assert_eq!(
            candidates(request, request, &[first, second, second]),
            [first, second]
        );
        assert_eq!(
            candidates(request, request, &[first, first, other]),
            [first, other]
        );
    }

    #[test]
    fn provider_order_keeps_address_and_clarification_limits() {
        let request = "Open an online timer and start it";
        let named = "Start the timer on https://example.org/timer";
        let chosen = "https://example.org/timer";
        let other = "https://example.net/timer";
        let wrong_path = "https://example.org/other";
        assert_eq!(
            candidates(named, named, &[other, wrong_path, chosen]),
            [chosen]
        );
        assert!(candidates(named, named, &[other, wrong_path]).is_empty());
        assert_eq!(
            candidates("Use the first site", request, &[chosen, other]),
            [chosen]
        );
        assert!(
            candidates(
                "Use the first site",
                request,
                &["https://localhost/", other]
            )
            .is_empty()
        );
        assert_eq!(
            candidates(
                request,
                request,
                &[
                    "https://localhost/",
                    "https://example.org/?q=x",
                    chosen,
                    other
                ]
            ),
            [chosen]
        );
    }

    #[test]
    fn a_browser_or_quantity_does_not_name_a_provider_but_a_source_does() {
        for request in [
            "Open a language practice website",
            "In Safari, open an online tuner and start it",
            "Open an online tool at 96 BPM",
        ] {
            assert!(super::flexible(request), "{request}");
        }
        for request in [
            "Open a way to practice on Example",
            "Open an online exercise using Example",
            "Open a way to practice at example.org",
            "Open a map using only the Example website",
        ] {
            assert!(!super::flexible(request), "{request}");
        }
    }

    #[test]
    fn unsited_activities_let_the_pilot_look_for_a_working_provider() {
        for s in [
            "win an unlimited geography challenge for me",
            "play rapid chess",
            "open a way to practice colors",
            "solve a crossword",
            "Open an online stopwatch and start it",
            "Find an online tool to convert a date",
        ] {
            assert!(super::flexible(s), "{s}");
        }
        for s in [
            "play rapid chess on Example",
            "find the price on the museum website",
            "open https://example.com/",
            "visit the museum",
            "use only the original site",
            "Open an online quiz on example.org",
            "play rapid chess at example.com",
        ] {
            assert!(!super::flexible(s), "{s}");
        }
    }
}
