//! Cooperation across explicitly named documents. Each agent independently
//! verifies one body. The coordinator can report only after every reader succeeded.
use super::*;
use crate::drive::append::{Binding, Bindings, WriteMode};
use crate::sources::{self, Query, Source};
use crate::ui::bar_driving;
use futures::future::{select_all, try_join_all};

/// Reject any additional launch before reading the user's documents.
/// Running only the final command, or silently dropping all of them, would
/// turn a partial answer into an apparent success.
fn additional_launch(text: &str) -> bool {
    let shape = crate::spans::command_shape(text);
    let plain = crate::text::words(&shape);
    let words = plain.split_whitespace().collect::<Vec<_>>();
    words.iter().enumerate().any(|(i, word)| {
        let next = words.get(i + 1).copied();
        match *word {
            "open" | "launch" => !matches!(
                words[..i].last(),
                Some(
                    &("an"
                        | "the"
                        | "my"
                        | "both"
                        | "two"
                        | "three"
                        | "four"
                        | "already"
                        | "currently"
                        | "still"
                        | "left"
                        | "is"
                        | "are")
                )
            ),
            "bring" | "pull" | "fire" | "boot" => next == Some("up"),
            "switch" | "go" => next == Some("to"),
            _ => false,
        }
    })
}

/// The launch must be a separate imperative in the user's original words.
/// Neither the text we read nor a model is allowed to provide a target.
fn follow_on(text: &str, docs: &[Source]) -> Option<(String, String, bool)> {
    let shape = crate::spans::command_shape(text).to_ascii_lowercase();
    // A final sentence can describe how to present the answer. Bind the
    // launch separately and give the calculation the complete format. Do
    // not mistake a second task or conditional for presentation.
    let split = shape
        .trim_end_matches(['.', '!', ' '])
        .rfind(['.', '?', '!', ';'])
        .map(|i| i + 1)
        .filter(|&i| {
            let tail = shape[i..].trim_start();
            [
                "reply with ",
                "answer with ",
                "report ",
                "give me ",
                "tell me ",
            ]
            .iter()
            .any(|form| tail.starts_with(form))
                && additional_launch(&shape[..i])
        });
    let (command, format) = text.split_at(split.unwrap_or(text.len()));
    if !format.is_empty() {
        let clean = crate::text::words(format);
        let words = clean.split_whitespace().collect::<Vec<_>>();
        if words.len() > 50
            || sources::requests_change(&words)
            || additional_launch(format)
            || !sources::references(format).is_empty()
            || words.iter().any(|w| {
                matches!(
                    *w,
                    "then"
                        | "cancel"
                        | "close"
                        | "run"
                        | "move"
                        | "rename"
                        | "order"
                        | "edit"
                        | "stop"
                        | "also"
                        | "skip"
                        | "except"
                        | "copy"
                        | "email"
                )
            })
        {
            return None;
        }
    }
    let shape = &shape[..command.len()];
    let (at, sep) = [
        ". ",
        "? ",
        "! ",
        "; ",
        ", then ",
        " and then ",
        " then ",
        " and ",
    ]
    .iter()
    .filter_map(|s| shape.rfind(s).map(|i| (i, *s)))
    .max_by_key(|(i, _)| *i)?;
    let before = text[..at].trim_end_matches([',', ';']).trim();
    let after = shape[at + sep.len()..].trim();
    if !sources::read_only(before)
        || additional_launch(before)
        || sources::references(before) != docs
        || crate::text::words(text).split_whitespace().any(|s| {
            matches!(
                s,
                "if" | "unless"
                    | "never"
                    | "don't"
                    | "don’t"
                    | "dont"
                    | "not"
                    | "avoid"
                    | "instead"
            )
        })
    {
        return None;
    }
    let after = after.strip_prefix("also ").unwrap_or(after);
    let after = if let Some((command, purpose)) = after.split_once(" so i can ") {
        let purpose = crate::text::words(purpose);
        let words = purpose.split_whitespace().collect::<Vec<_>>();
        if words.is_empty() || sources::requests_change(&words) || additional_launch(&purpose) {
            return None;
        }
        command
    } else {
        after
    };
    let launch = after
        .trim_end_matches(['.', '!'])
        .trim_end_matches(" too")
        .trim();
    let quiet = drive::background_open(launch);
    let launch = quiet.as_deref().unwrap_or(launch);
    let command = launch
        .strip_prefix("bring up ")
        .map(|name| format!("open {name}"));
    let requested = command.as_deref().unwrap_or(launch);
    let app = native_launch::request(requested)?;
    if app.contains(['/', ':', '.', ',', '?', ';'])
        || app.is_empty()
        || app.split_whitespace().count() > 6
        || drive::joined_clauses(requested).is_some()
        || crate::web::parse(requested).is_some()
    {
        return None;
    }
    let question = if format.is_empty() {
        before.to_owned()
    } else {
        format!("{before}. {}", format.trim())
    };
    Some((question, app, quiet.is_some()))
}

type ResultText = Result<String, StepOutcome>;

struct Evidence {
    answer: String,
    originals: Vec<String>,
}

enum Completion {
    Answer(String),
    Action {
        outcome: StepOutcome,
        receipt: Option<(String, String)>,
    },
}

/// Echo only a complete filename in the request. A shortened reference can
/// resolve to a much more private title. Never use a path or the window as copy.
fn requested_filename<'a>(
    request: &'a str,
    stem: &str,
    title: &str,
    secrets: &[String],
) -> Option<&'a str> {
    let (base, _) = title.rsplit_once('.')?;
    let needle = title.to_ascii_lowercase();
    if base.to_lowercase() != stem
        || title.chars().count() > 64
        || !title
            .chars()
            .all(|c| c.is_alphanumeric() || " .-_".contains(c))
        || sources::confidential(title)
        || secrets
            .iter()
            .any(|s| !s.is_empty() && needle.contains(&s.to_ascii_lowercase()))
    {
        return None;
    }
    // ASCII folding preserves byte offsets in the original request.
    request
        .to_ascii_lowercase()
        .rmatch_indices(&needle)
        .find_map(|(start, _)| {
            let end = start + title.len();
            let before = request[..start].chars().next_back();
            let tail = &request[end..];
            let after = tail.strip_prefix('.').unwrap_or(tail).chars().next();
            (before.is_none_or(|c| c.is_whitespace() || "/(\"'“‘".contains(c))
                && after.is_none_or(|c| c.is_whitespace() || ",;!?)\"'”’".contains(c)))
            .then_some(&request[start..end])
        })
}

struct Output<'a> {
    name: &'a Source,
    win: &'a WindowInfo,
    writer: &'a Turn,
    mode: WriteMode,
}

struct ReadTeam<'a> {
    readers: &'a [&'a Turn],
    group: &'a Group,
    bindings: Option<&'a Bindings>,
}

impl Turn {
    pub(super) async fn replace_document(&self) {
        let windows = match windows_for(
            &self.shared,
            self.cancel(),
            sources::replacement::hidden_scope(&self.text),
        )
        .await
        {
            Ok(windows) => windows,
            Err(None) => return,
            Err(Some(e)) => {
                self.show_documents(Err(StepOutcome::Failed(e.to_string())));
                return;
            }
        };
        let resolved = sources::replacement::resolve(&self.text, &windows, &self.cfg);
        let result = match resolved {
            Ok((inputs, output)) => {
                self.ctx.undo.lock().await.begin_task();
                lock(&self.shared.last_agents).clear();
                self.combine(
                    &self.text,
                    &inputs,
                    &windows,
                    Some((&output, WriteMode::Replace)),
                )
                .await
            }
            Err(q) => Err(StepOutcome::Question(q.into())),
        };
        self.show_documents(result);
    }

    pub(super) async fn compare_documents(&mut self, docs: &[Source], windows: &[WindowInfo]) {
        let request = sources::without_preservation(&self.text);
        if let Some((question, app, background)) = follow_on(request, docs) {
            if let Some(reason) = native_launch::blocked(&app, windows, &self.cfg) {
                self.show_documents(Err(StepOutcome::Blocked(reason)));
                return;
            }
            let result = self.combine(&question, docs, windows, None).await;
            let Ok(Completion::Answer(text)) = result else {
                self.show_documents(result);
                return;
            };
            let answer = StepOutcome::Answered { text };
            self.shared
                .push_outcome(self.task.as_deref(), &question, &answer);
            if !self.checkpoint().await {
                return;
            }
            if background {
                self.open_mode = OpenMode::Background;
            }
            if self.open_mode == OpenMode::Visible {
                *lock(&self.requested_app) = Some(app.clone());
            }
            let out = match list_windows(&self.shared, self.cancel()).await {
                Ok(now) => match self.native_start(&app, &now, None, false).await {
                    Ok(win) => {
                        self.reveal_app(&win.app_name, Some(&win)).await;
                        StepOutcome::Done {
                            action: ActionKind::Open,
                            label: win.app_name,
                            n: 0,
                            changed: true,
                        }
                    }
                    Err(out) => out,
                },
                Err(None) => return,
                Err(Some(e)) => StepOutcome::Failed(e.to_string()),
            };
            self.shared
                .push_outcome(self.task.as_deref(), &format!("Open {app}"), &out);
            self.finish(Some(if matches!(out, StepOutcome::Done { .. }) {
                &answer
            } else {
                &out
            }));
            return;
        }
        if additional_launch(request) {
            self.show_documents(Err(StepOutcome::Question(
                "Which one app should I open after answering the question?".into(),
            )));
            return;
        }
        let result = self.combine(request, docs, windows, None).await;
        self.show_documents(result);
    }

    pub(super) async fn handoff_documents(
        &self,
        request: Result<sources::handoff::Request, &'static str>,
        windows: &[WindowInfo],
    ) {
        let result = match request {
            Ok(req) => {
                self.combine(
                    &req.question,
                    &req.docs,
                    windows,
                    Some((&req.destination, WriteMode::Append)),
                )
                .await
            }
            Err(why) => Err(StepOutcome::Question(why.into())),
        };
        self.show_documents(result);
    }

    fn show_documents(&self, result: Result<Completion, StepOutcome>) {
        let out = match result {
            Ok(Completion::Answer(text)) => StepOutcome::Answered { text },
            Ok(Completion::Action { outcome, receipt }) => {
                if let Some((writer, text)) = receipt {
                    lock(&self.cant_tell).get_or_insert_with(|| bar_answer(&writer, &text));
                }
                outcome
            }
            Err(StepOutcome::Cancelled) if !self.cancel().is_cancelled() => {
                StepOutcome::Failed("One reader stopped. I didn't use a partial result.".into())
            }
            Err(end) => end,
        };
        self.show_unresolved(&out);
        self.shared
            .push_outcome(self.task.as_deref(), &self.text, &out);
        self.finish(Some(&out));
    }

    async fn combine(
        &self,
        question: &str,
        docs: &[Source],
        windows: &[WindowInfo],
        output: Option<(&Source, WriteMode)>,
    ) -> Result<Completion, StepOutcome> {
        if docs.len() > 4 {
            return Err(StepOutcome::Question(
                "Which four documents should I compare first?".into(),
            ));
        }
        let (destination, mode) = output.unzip();
        let query = if mode == Some(WriteMode::Replace) {
            Query::Assemble
        } else if docs.len() == 1 {
            if sources::confidential(&self.text) {
                return Err(StepOutcome::Blocked(
                    "I can't read out private fields.".into(),
                ));
            }
            Query::Synthesize
        } else {
            Query::parse(question, docs).map_err(|q| StepOutcome::Question(q.into()))?
        };
        if docs.is_empty() || (query == Query::Synthesize && sources::unfinished_list(question)) {
            return Err(StepOutcome::Question(
                "Which documents should I include?".into(),
            ));
        }
        // Resolve every source before touching the first one. A partially resolved
        // comparison should not disclose even one document to the planner.
        let mut targets: Vec<&WindowInfo> = Vec::new();
        for doc in docs {
            let Some(win) = doc.window(windows, &self.cfg) else {
                return Err(StepOutcome::Question(
                    Source::off_screen_group(docs.iter().chain(destination), windows, &self.cfg)
                        .unwrap_or_else(|| {
                            format!(
                                "I need one open document matching “{}”. Which one should I read?",
                                doc.name
                            )
                        }),
                ));
            };
            if targets.iter().any(|t| t.win == win.win) {
                return Err(StepOutcome::Question(
                    "Those names point to the same window. Which other document should I read?"
                        .into(),
                ));
            }
            if !drive::edit::plain(win) {
                return Err(StepOutcome::Waiting(
                    "I can verify multiple documents together in plain-text TextEdit windows."
                        .into(),
                ));
            }
            targets.push(win);
        }
        let destination = if let Some(name) = destination {
            let Some(win) = name
                .window(windows, &self.cfg)
                .filter(|w| drive::edit::plain(w))
            else {
                return Err(StepOutcome::Question(
                    name.off_screen_hint(windows, &self.cfg).unwrap_or_else(|| {
                        "Which open plain-text document should receive the result?".into()
                    }),
                ));
            };
            if targets.iter().any(|source| source.win == win.win) {
                return Err(StepOutcome::Question(
                    "Please choose a separate document for the result.".into(),
                ));
            }
            if self.cfg.headless && !self.cfg.dry_run {
                return Err(StepOutcome::Blocked(copy::HEADLESS_RISKY.into()));
            }
            Some((name, win))
        } else {
            None
        };
        let count = self
            .shared
            .agents
            .max_agents()
            .max(1)
            .min(docs.len() + usize::from(destination.is_some()));
        let names = (0..count)
            .map(|i| ((b'A' + i as u8) as char).to_string())
            .collect::<Vec<_>>();
        let group = self.start_group(&names);
        // A helper stays registered until its evidence has been consumed. Otherwise
        // a stop while another reader or the summarizer is busy would be ignored.
        let mut helpers = Vec::new();
        for name in names.iter().skip(1) {
            let Some(reader) = self.helper(name, &group).await else {
                break;
            };
            helpers.push(reader);
        }
        let readers: Vec<_> = std::iter::once(self).chain(&helpers).collect();
        let output = destination.map(|(name, win)| Output {
            name,
            win,
            writer: readers.get(docs.len()).copied().unwrap_or(self),
            mode: mode.expect("a bound writer always has a write mode"),
        });
        let source_readers = &readers[..readers.len().min(docs.len())];
        let calculated = matches!(query, Query::Sum(_) | Query::Compare(_));
        let joined = if readers.len() == count {
            // These reads produce one answer. Dropping this future on any stop
            // cancels dependent work, including a slow model call, in the same poll.
            tokio::select! {
                biased;
                _ = select_all(readers.iter().map(|r| Box::pin(r.cancel().cancelled()))) => Err(StepOutcome::Cancelled),
                _ = select_all(readers.iter().map(|r| Box::pin(r.ctx.gate.wait_paused()))) =>
                    Err(StepOutcome::Waiting("You took over a document. Ask me again when it's ready.".into())),
                answer = async {
                    let mut brief = std::borrow::Cow::Borrowed(question);
                    let pending = if let Some(out) = &output {
                        out.writer.shared.card(out.writer.name(), out.win, &self.cfg);
                        out.writer.progress(Progress::CheckDestination);
                        let bindings = out.bind(question, source_readers, docs, &targets).await?;
                        if out.mode == WriteMode::Replace {
                            // Verify the original destination before reading any body.
                            // Only the brief without its local path goes to assembly.
                            brief = bindings.destination.saved_url()
                                .and_then(|url| sources::replacement::model_request(question, url))
                                .ok_or_else(|| StepOutcome::Question(
                                    "The open document doesn't match that folder. Which saved document should I replace?".into()
                                ))?;
                        }
                        let before = out.writer.read_bound(out.win, Some(&bindings.destination)).await?;
                        if out.mode == WriteMode::Replace && !sources::replacement::allows_content(&brief, &before) {
                            return Err(StepOutcome::Question(
                                "The document doesn't contain exactly one line. Which single-line document should I replace?".into()
                            ));
                        }
                        Some((bindings, before))
                    } else { None };
                    let team = ReadTeam {
                        readers: source_readers,
                        group: &group,
                        bindings: pending.as_ref().map(|(bindings, _)| bindings),
                    };
                    let evidence = self.join_documents(&brief, docs, &targets, query, team).await?;
                    if mode == Some(WriteMode::Replace) && !sources::replacement::allows_content(&brief, &evidence.answer) {
                        return Err(StepOutcome::Failed("I couldn't verify a single-line replacement.".into()));
                    }
                    Ok((evidence, pending))
                } => answer,
            }
        } else {
            Err(StepOutcome::Cancelled)
        };
        let joined = match (joined, output) {
            (Ok((evidence, Some((bindings, before)))), Some(out)) => {
                let transfer = drive::append::Handoff {
                    bindings,
                    originals: evidence.originals,
                    mode: out.mode,
                    preview: if out.mode == WriteMode::Replace {
                        format!(
                            "the contents of {} with {} lines",
                            out.win.title,
                            evidence.answer.lines().count()
                        )
                    } else if self.task.is_none()
                        && out.win.title.chars().count() <= 55
                        && !out.win.title.contains(char::is_control)
                    {
                        // Only a locally computed amount can go into a status
                        // line. Never show generated prose or document contents.
                        let what = calculated
                            .then(|| evidence.answer.split_once(" · "))
                            .flatten()
                            .map_or("the result", |(lead, _)| lead);
                        format!("{what} to {}", out.win.title)
                    } else {
                        "the result".into()
                    },
                };
                let action = out
                    .write(&readers, transfer, before, &evidence.answer)
                    .await;
                let log = out.writer.ctx.undo.lock().await;
                if log.last_task() == Some(log.task()) {
                    // The other contributors only read. Undo can target exactly
                    // this writer, even if the save after the edit failed.
                    let name = out.writer.name().to_owned();
                    *lock(&self.shared.last_agents) = vec![name.clone()];
                    *lock(&self.shared.addressed) = Some(name);
                }
                // Handoff returns the final shortcut only after Save verification.
                // Keep this receipt local to the completed team, never a CLI answer.
                let receipt = (self.task.is_none()
                    && !self.cfg.headless
                    && !self.cfg.dry_run
                    && matches!(
                        action,
                        StepOutcome::Done {
                            action: ActionKind::Shortcut,
                            ..
                        }
                    ))
                .then(|| {
                    let label = requested_filename(
                        &self.text,
                        &out.name.name,
                        &out.win.title,
                        &self.ctx.typed_secrets(),
                    )
                    .unwrap_or("the document");
                    (out.writer.name().to_owned(), format!("Saved {label}."))
                });
                Ok(Completion::Action {
                    outcome: action,
                    receipt,
                })
            }
            (Ok((evidence, _)), _) => Ok(Completion::Answer(evidence.answer)),
            (Err(reason), _) => Err(reason),
        };
        let stopped = readers.iter().any(|r| r.cancel().is_cancelled());
        for reader in &readers {
            // A stopped future cannot run its normal line cleanup.
            if let Some(line) = lock(&reader.ui.line).take() {
                self.shared
                    .set_line(&line, StepStatus::Failed, None, Some(AgentState::Failed));
            }
            if stopped {
                self.shared.agent_state(reader.name(), AgentState::Failed);
                group.ended(reader.name());
                group.set(
                    reader.name(),
                    Some("stopped".into()),
                    Some(AgentState::Failed),
                );
            }
            self.shared.agents.release_all(reader.name());
        }
        // A cancelled coordinator cannot update the bar. A remaining
        // reader can retire the group. Stop-all keeps its own "Stopped" bar.
        if self.cancel().is_cancelled()
            && let Some(helper) = helpers.iter().find(|r| !r.cancel().is_cancelled())
        {
            helper.ui.summary(&group);
        }
        for helper in helpers {
            self.shared.agents.unregister(helper.seat);
        }
        *lock(&self.ui.group) = None;
        *lock(&self.shared.group) = None;
        if stopped {
            Err(StepOutcome::Cancelled)
        } else {
            joined
        }
    }

    async fn join_documents(
        &self,
        question: &str,
        docs: &[Source],
        targets: &[&WindowInfo],
        query: Query,
        team: ReadTeam<'_>,
    ) -> Result<Evidence, StepOutcome> {
        let ReadTeam {
            readers,
            group,
            bindings,
        } = team;
        let mut bodies = Vec::with_capacity(docs.len());
        for chunk in targets.chunks(readers.len()) {
            let start = bodies.len();
            let tasks = readers
                .iter()
                .zip(chunk)
                .enumerate()
                .map(|(i, (reader, win))| {
                    let label = (docs.len() > 1 && !self.cfg.headless)
                        .then(|| docs[start + i].spoken_label(question))
                        .flatten();
                    reader.read_one(win, group, bindings.map(|b| &b.inputs[start + i]), label)
                });
            // try_join_all preserves the requested order and drops siblings on
            // any failed read. A later wave never starts with incomplete evidence.
            bodies.extend(try_join_all(tasks).await?);
        }
        if bodies.len() != docs.len() || !self.checkpoint().await {
            return Err(StepOutcome::Cancelled);
        }
        let recheck = || async {
            self.progress(Progress::CheckSources);
            if let Some(bound) = bindings {
                return bound
                    .current(&self.ctx, &bodies)
                    .await
                    .then_some(())
                    .ok_or_else(|| StepOutcome::Waiting(drive::edit::CHANGED.into()));
            }
            self.check_sources(readers, docs, targets, &bodies).await
        };
        if docs.len() > 1 || bindings.is_some() {
            recheck().await?;
        }
        if query != Query::Assemble
            && let ([source], [body]) = (docs, bodies.as_slice())
            && let Some(text) = sources::literal_read(question, source, body)
        {
            return Ok(Evidence {
                answer: text,
                originals: bodies,
            });
        }
        let label = match query {
            Query::Assemble => "Checking the revised order and values",
            Query::Synthesize if sources::reasoning::needed(question) => {
                Progress::CheckCalculation.label()
            }
            _ if docs.len() == 1 => "Checking the document",
            Query::Sum(_) => "Adding the verified amounts",
            _ => "Comparing the documents",
        };
        let line = self
            .shared
            .push_line(self.name(), label, StepStatus::Active);
        self.ui.send(CoreMsg::Bar(bar_driving(self.name(), label)));
        self.ui.set_line(Some(line.clone()));
        let answer = match query {
            Query::Assemble => {
                let anonymous = (0..docs.len()).map(Source::anonymous).collect::<Vec<_>>();
                let answer = sources::assembly::assemble(
                    &self.ctx,
                    self.utterance,
                    question,
                    &anonymous,
                    &bodies,
                )
                .await?;
                recheck().await?;
                Ok(answer)
            }
            Query::Synthesize if sources::reasoning::needed(question) => {
                let answer =
                    sources::reasoning::solve(&self.ctx, self.utterance, question, docs, &bodies)
                        .await?;
                recheck().await?;
                Ok(answer)
            }
            Query::Synthesize => {
                let answer = sources::summarize(&self.ctx, question, docs, &bodies)
                    .await
                    .map_err(|why| StepOutcome::Failed(why.into()))?;
                recheck().await?;
                Ok(answer)
            }
            _ => query
                .calculate(docs, &bodies)
                .map_err(|why| StepOutcome::Question(why.into())),
        };
        self.shared.set_line(
            &line,
            if answer.is_ok() {
                StepStatus::Done
            } else {
                StepStatus::Failed
            },
            None,
            None,
        );
        self.ui.set_line(None);
        answer.map(|answer| Evidence {
            answer,
            originals: bodies,
        })
    }

    /// A lease excludes other agents, not user edits, renames or closes.
    /// Re-resolve the names and compare complete AX values with the originals.
    /// This avoids a second full screen snapshot and never switches windows.
    async fn check_sources(
        &self,
        readers: &[&Turn],
        docs: &[Source],
        targets: &[&WindowInfo],
        bodies: &[String],
    ) -> Result<(), StepOutcome> {
        let changed = || {
            StepOutcome::Waiting(
                "I couldn't recheck the same documents. Ask me again when they're ready.".into(),
            )
        };
        let check = async {
            let windows = self
                .ctx
                .driver
                .list_windows()
                .await
                .map_err(|_| changed())?;
            for (doc, win) in docs.iter().zip(targets) {
                let same = doc.window(&windows, &self.cfg).is_some_and(|w| {
                    w.win == win.win && w.title == win.title && w.bundle_id == win.bundle_id
                });
                if !same {
                    return Err(Source::off_screen_group(docs.iter(), &windows, &self.cfg)
                        .map_or_else(changed, StepOutcome::Waiting));
                }
            }
            // The original reader still owns this window, even if its other
            // sources were collected in later waves.
            let checks = readers.iter().cycle().zip(targets).zip(bodies).map(
                |((reader, win), body)| async move {
                    if !drive::edit::leased(&reader.ctx, win.win)
                        || reader.ctx.driver.read_only_document(win).await.as_ref() != Some(body)
                    {
                        return Err(changed());
                    }
                    Ok(())
                },
            );
            try_join_all(checks).await.map(|_| ())
        };
        tokio::time::timeout(Duration::from_secs(6), check)
            .await
            .map_err(|_| changed())?
    }

    async fn read_one(
        &self,
        win: &WindowInfo,
        group: &Group,
        bound: Option<&Binding>,
        label: Option<&str>,
    ) -> ResultText {
        self.shared.card(self.name(), win, &self.cfg);
        let text = Progress::ReadDocument.label();
        let line = self.shared.push_line(self.name(), text, StepStatus::Active);
        // The transient pill can distinguish the readers. Keep the stored
        // progress line anonymous even when a reference is available.
        let current = label.map(|word| format!("Reading {word}"));
        self.ui.send(CoreMsg::Bar(bar_driving(
            self.name(),
            current.as_deref().unwrap_or(text),
        )));
        self.ui.set_line(Some(line.clone()));
        let result = self.read_bound(win, bound).await;
        self.ui.set_line(None);
        let (status, state, note) = if result.is_ok() {
            (StepStatus::Done, AgentState::Done, "verified")
        } else {
            (StepStatus::Failed, AgentState::Failed, "stopped")
        };
        self.shared.set_line(&line, status, None, Some(state));
        group.set(self.name(), Some(note.to_owned()), Some(state));
        self.ui.summary(group);
        result
    }

    async fn acquire_document(&self, win: &WindowInfo) -> Result<(), StepOutcome> {
        if !matches!(
            self.shared
                .agents
                .acquire(self.name(), win.win, self.cancel(), |_| {})
                .await,
            Leased::Yes
        ) || !self.checkpoint().await
        {
            return Err(StepOutcome::Cancelled);
        }
        Ok(())
    }

    pub(super) async fn read_body(&self, win: &WindowInfo) -> ResultText {
        self.read_bound(win, None).await
    }

    async fn read_bound(&self, win: &WindowInfo, bound: Option<&Binding>) -> ResultText {
        let body = self.read_local_body(win, bound).await?;
        if sources::confidential(&body) {
            return Err(StepOutcome::Blocked(
                "One document contains private fields. I didn't share it.".into(),
            ));
        }
        Ok(body)
    }

    /// For a structural comparison, an identifier is opaque. Keep all row
    /// contents on this device, including words that can name secret fields.
    /// Typed secrets and protected controls are still denied by read_source.
    pub(super) async fn read_for_index(&self, win: &WindowInfo) -> ResultText {
        self.read_local_body(win, None).await
    }

    async fn read_local_body(&self, win: &WindowInfo, bound: Option<&Binding>) -> ResultText {
        if bound.is_none() {
            self.acquire_document(win).await?;
        }
        let failure = || {
            StepOutcome::Failed(
                "I couldn't verify all the documents, so I left the comparison incomplete.".into(),
            )
        };
        let read = async {
            if let Some(binding) = bound
                && !binding.readable(&self.ctx, win).await
            {
                return Err(StepOutcome::Waiting(drive::edit::CHANGED.into()));
            }
            let snap = drive::edit::read_source(&self.ctx, win)
                .await
                .map_err(|_| failure())?;
            if snap.info.title != win.title
                || snap.info.bundle_id != win.bundle_id
                || !drive::edit::leased(&self.ctx, win.win)
            {
                return Err(failure());
            }
            if let Some(binding) = bound
                && !binding.readable(&self.ctx, win).await
            {
                return Err(StepOutcome::Waiting(drive::edit::CHANGED.into()));
            }
            let body = snap
                .elements
                .into_iter()
                .find(|e| e.role == "AXTextArea")
                .and_then(|e| e.value)
                .ok_or_else(failure)?;
            Ok(body)
        };
        let held = self.ctx.gate.held_for();
        let span = self
            .ctx
            .tracer
            .start("team.read")
            .agent(self.name())
            .utterance(self.utterance);
        let result = tokio::select! {
            biased;
            ()=self.cancel().cancelled()=>Err(StepOutcome::Cancelled),
            result=tokio::time::timeout(Duration::from_secs(6),read)=>result.unwrap_or_else(|_|Err(failure())),
        };
        span.attr("ok", serde_json::json!(result.is_ok())).end();
        if !self.checkpoint().await {
            return Err(StepOutcome::Cancelled);
        }
        if held != self.ctx.gate.held_for() {
            return Err(StepOutcome::Waiting(
                "You took over that document. Ask me again when it's ready.".into(),
            ));
        }
        result
    }
}

impl Output<'_> {
    /// Bind every window before reading the first body. Reusing an agent for
    /// another wave must not replace the proof for its earlier windows.
    async fn bind(
        &self,
        question: &str,
        readers: &[&Turn],
        docs: &[Source],
        targets: &[&WindowInfo],
    ) -> Result<Bindings, StepOutcome> {
        let inputs = readers.iter().cycle().zip(docs).zip(targets);
        self.writer.acquire_document(self.win).await?;
        for ((reader, _), win) in inputs.clone() {
            reader.acquire_document(win).await?;
        }
        let changed = || StepOutcome::Waiting(drive::edit::CHANGED.into());
        let pin = async {
            let destination = Binding::pin(&self.writer.ctx, self.name, self.win, self.mode);
            let sources = inputs
                .map(|((reader, source), win)| Binding::pin(&reader.ctx, source, win, self.mode));
            let (destination, inputs) =
                tokio::join!(destination, futures::future::join_all(sources));
            let bindings = Bindings {
                replacement_request: (self.mode == WriteMode::Replace).then(|| question.to_owned()),
                destination: destination.ok_or_else(changed)?,
                inputs: inputs
                    .into_iter()
                    .collect::<Option<_>>()
                    .ok_or_else(changed)?,
            };
            bindings
                .intact(&self.writer.ctx)
                .then_some(bindings)
                .ok_or_else(changed)
        };
        tokio::time::timeout(Duration::from_secs(3), pin)
            .await
            .map_err(|_| changed())?
    }

    /// Cancellation while a driver call is in flight must still let it finish.
    /// Cancel the writer's token, then let the step stop at its commit boundary.
    async fn write(
        &self,
        team: &[&Turn],
        transfer: drive::append::Handoff,
        before: String,
        answer: &str,
    ) -> StepOutcome {
        let writer = self.writer;
        writer.shared.card(writer.name(), self.win, &writer.cfg);
        let host = PanelHost {
            turn: writer,
            lines: Mutex::new(Vec::new()),
            added: Mutex::new(Vec::new()),
            files: false,
        };
        let goal = drive::Goal {
            utterance: writer.utterance,
            text: match transfer.mode {
                WriteMode::Append => "Append the verified result and save",
                WriteMode::Replace => "Replace the document contents and save",
            }
            .into(),
        };
        let work = transfer.write(&writer.ctx, &goal, &host, self.win, before, answer);
        tokio::pin!(work);
        let result = tokio::select! {
            biased;
            _ = select_all(team.iter().map(|r| Box::pin(r.cancel().cancelled()))) => None,
            _ = select_all(team.iter().map(|r| Box::pin(r.ctx.gate.wait_paused()))) => None,
            action = &mut work => Some(action),
        };
        let action = match result {
            Some(action) => action,
            None => {
                writer.cancel().cancel();
                work.await
            }
        };
        let ok = matches!(
            action,
            StepOutcome::Done { .. } | StepOutcome::WouldDo { .. }
        );
        writer.shared.agent_state(
            writer.name(),
            if ok {
                AgentState::Done
            } else {
                AgentState::Failed
            },
        );
        action
    }
}

#[cfg(test)]
mod follow_on_tests {
    use super::*;

    #[test]
    fn a_saved_filename_is_only_the_basename_the_user_explicitly_gave() {
        let label = |request| requested_filename(request, "north star", "North Star.txt", &[]);
        assert_eq!(label("Save “North Star.txt”."), Some("North Star.txt"));
        assert_eq!(
            label("Save ~/Private/north star.txt."),
            Some("north star.txt")
        );
        for request in [
            "Save the north star doc",
            "Save southern-north star.txt",
            "Save north star.txt.archive",
            "Save north star.txt/Another.txt",
        ] {
            assert_eq!(label(request), None, "{request}");
        }
        assert_eq!(
            requested_filename("Save cool.txt", "cool", "Cool.txt", &["COOL".into()]),
            None
        );
        assert_eq!(
            requested_filename("Save Secrets.txt", "secrets", "Secrets.txt", &[]),
            None
        );
    }

    #[test]
    fn a_format_after_a_single_launch_belongs_to_the_verified_answer() {
        let text = "Which sheet in sample.txt, mock.txt and print.txt has the least waste? Add 12 mm around each piece. Open Calendar so I can double-check. Reply with the label and value, without units. Leave the three TextEdit files unchanged.";
        let docs = sources::references(text);
        assert_eq!(docs.len(), 3);
        let request = sources::without_preservation(text);
        let (question, app, background) = follow_on(request, &docs).unwrap();
        assert_eq!(app.to_lowercase(), "calendar");
        assert!(!background && !question.contains("Calendar"));
        assert!(question.contains("12 mm") && question.contains("without units"));
        assert_eq!(Query::parse(&question, &docs), Ok(Query::Synthesize));
        for (a, b) in [
            ("Open Calendar", "Open Calendar and open Notes"),
            ("the label", "the label from private.txt"),
            ("Open Calendar", "Only if there is a winner, open Calendar"),
            ("without units", "then open Maps"),
            ("12 mm around each piece", "these figures to a note"),
            ("without units", "and send it to management"),
        ] {
            let other = request.replace(a, b);
            assert!(follow_on(&other, &docs).is_none(), "{other}");
        }
    }
}
