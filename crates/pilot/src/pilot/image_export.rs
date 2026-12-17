//! Save a converted copy from a verified Preview document. The local
//! codec reads the saved image. No Preview menu or page can supply a path.
use super::*;
use crate::files::image_export::{CHANGED, Format};
use std::path::PathBuf;

const CLARIFY: &str = "Which saved PNG or JPEG should I convert? I can make a new local copy beside it, without using Preview’s Export menu.";
const PREVIEW: &str = "com.apple.Preview";
pub(super) struct Request {
    source: String,
    name: String,
    folder: Option<String>,
}

fn take<'a>(text: &'a str, options: &[&str]) -> Option<&'a str> {
    options.iter().find_map(|prefix| {
        text.get(..prefix.len())?
            .eq_ignore_ascii_case(prefix)
            .then(|| text[prefix.len()..].trim_start())
    })
}

fn argument(text: &str) -> Option<(&str, &str)> {
    if let Some(end) = match text.chars().next()? {
        '"' => Some('"'),
        '“' => Some('”'),
        _ => None,
    } {
        let (name, tail) = text[text.chars().next()?.len_utf8()..].split_once(end)?;
        return (tail.is_empty() || tail.starts_with(char::is_whitespace))
            .then_some((name, tail.trim_start()));
    }
    Some(
        text.split_once(char::is_whitespace)
            .map_or((text, ""), |(arg, tail)| (arg, tail.trim_start())),
    )
}

fn image_type(word: &str) -> Option<Format> {
    match word.to_ascii_lowercase().trim_end_matches('s') {
        "png" => Some(Format::Png),
        "jpg" | "jpeg" => Some(Format::Jpeg),
        _ => None,
    }
}

// A short declarative format requirement can precede the actual command.
// Never search arbitrary instructions or quoted dictation for a sub-command.
fn requirement(text: &str) -> Option<Format> {
    let text = text.to_ascii_lowercase();
    let mut parts = text.split_whitespace().rev();
    let format = image_type(parts.next()?)?;
    let mut verb = parts.next()?;
    if verb == "only" {
        verb = parts.next()?;
    }
    let mut parts = parts.peekable();
    parts.next_if_eq(&"only");
    let mut subject = parts.rev();
    (matches!(verb, "accepts" | "requires" | "needs" | "supports")
        && matches!(subject.next()?, "the" | "my" | "our")
        && (1..=4).contains(&subject.clone().count())
        && subject.all(|s| {
            s.chars().all(char::is_alphabetic)
                && !matches!(
                    s,
                    "not"
                        | "never"
                        | "no"
                        | "don't"
                        | "without"
                        | "unless"
                        | "only"
                        | "if"
                        | "then"
                        | "and"
                )
        }))
    .then_some(format)
}

pub(super) fn parse(text: &str) -> Option<Result<Request, &'static str>> {
    let text = text.trim().trim_end_matches(['.', '!']);
    let (fmt, text) = text
        .split_once(". ")
        .and_then(|(s, t)| Some((Some(requirement(s)?), t.trim_start())))
        .unwrap_or((None, text));
    let text = take(text, &["please ", "can you ", "could you ", "would you "]).unwrap_or(text);
    let text = take(text, &["in preview, ", "in preview "]).unwrap_or(text);
    let args = take(text, &["export ", "convert "])?;
    let lower = args.to_ascii_lowercase();
    if ![".jpeg", ".jpg", ".png"].iter().any(|s| lower.contains(s)) {
        return None;
    }
    Some(request(args, fmt).ok_or(CLARIFY))
}

fn request(args: &str, wanted: Option<Format>) -> Option<Request> {
    let (args, constraint) = args.split_once(". ").unwrap_or((args, ""));
    let (source, tail) = argument(args)?;
    let original = Format::of(source)?;
    let tail = take(tail, &["as ", "to ", "into "])?;
    let (name, tail) = argument(take(tail, &["a ", "an "]).unwrap_or(tail))?;
    let name = if image_type(name).is_some() {
        format!(
            "{}.{}",
            source.rsplit_once('.')?.0,
            name.to_ascii_lowercase()
        )
    } else {
        name.to_string()
    };
    let result = Format::of(&name)?;
    if result == original || wanted.is_some_and(|f| f != result) {
        return None;
    }
    let tail = take(
        tail,
        &[
            "beside the original",
            "next to the original",
            "next to it",
            "in the same folder",
        ],
    )
    .unwrap_or(tail);
    let folder = if tail.is_empty() || tail.eq_ignore_ascii_case("in Preview") {
        None
    } else {
        let arg = take(tail, &["in my ", "in the ", "in "])?;
        let (folder, rest) = argument(arg)?;
        if !rest.eq_ignore_ascii_case("folder") {
            return None;
        }
        Some(folder.to_owned())
    };
    if !constraint.is_empty() {
        let remaining = take(
            constraint,
            &["keep the dimensions", "keep the original size"],
        )
        .map(|s| take(s, &["and "]).unwrap_or(s))
        .unwrap_or(constraint);
        if !remaining.is_empty() {
            let (what, how) = argument(take(remaining, &["leave the ", "keep the "])?)?;
            if !(what.eq_ignore_ascii_case("original") || image_type(what) == Some(original))
                || !matches!(
                    how.to_ascii_lowercase().as_str(),
                    "alone" | "unchanged" | "untouched"
                )
            {
                return None;
            }
        }
    }
    Some(Request {
        source: source.to_string(),
        name,
        folder,
    })
}

fn failed(why: &str) -> StepOutcome {
    StepOutcome::Failed(why.into())
}

impl Turn {
    pub(super) async fn export_image(&self, request: Result<Request, &'static str>) {
        lock(&self.shared.fired).remove(&self.utterance);
        self.ctx.undo.lock().await.begin_task();
        lock(&self.shared.last_agents).clear();
        self.ctx.tracer.mark(
            names::DECIDE_RULE,
            Some(self.utterance),
            Some(self.name()),
            json!({"rule":"image_export"}),
        );
        let line = self.shared.push_line(
            self.name(),
            "Checking the saved image in Preview",
            StepStatus::Active,
        );
        self.ui.send(CoreMsg::Bar(bar_driving(
            self.name(),
            "Checking the saved image in Preview",
        )));
        let out = match request {
            Ok(req) => self
                .export_copy(&req, &line)
                .await
                .unwrap_or_else(|out| out),
            Err(why) => StepOutcome::Question(why.into()),
        };
        let (state, message) = match &out {
            StepOutcome::Answered { text } => (StepStatus::Done, Some(text.clone())),
            StepOutcome::WouldDo { label, .. } => (
                StepStatus::Done,
                Some(format!("Would export {label} locally")),
            ),
            StepOutcome::Question(text) | StepOutcome::Blocked(text) => {
                self.show_unresolved(&out);
                (StepStatus::Question, Some(text.clone()))
            }
            StepOutcome::Failed(text) => (StepStatus::Failed, Some(text.clone())),
            _ => (StepStatus::Failed, None),
        };
        self.shared.set_line(&line, state, message, None);
        self.shared
            .push_outcome(self.task.as_deref(), &self.text, &out);
        self.finish(Some(&out));
    }

    async fn preview_source(&self, name: &str) -> Option<WindowInfo> {
        self.preview_window(name, None).await.ok()
    }

    pub(super) async fn preview_window(
        &self,
        name: &str,
        refreshes: Option<&mut u8>,
    ) -> Result<WindowInfo, &'static str> {
        let windows = list_windows(&self.shared, self.cancel())
            .await
            .map_err(|_| "window_list")?;
        let named = |w: &WindowInfo| {
            w.bundle_id == PREVIEW
                && w.title
                    .split(" — ")
                    .next()
                    .is_some_and(|t| t.eq_ignore_ascii_case(name))
        };
        let mut matches: Vec<_> = windows.into_iter().filter(named).collect();
        if let Some(count) = refreshes
            && !matches.iter().any(|w| w.on_screen)
        {
            *count += 1;
            if let Some(scoped) = self.ctx.driver.preview_windows().await {
                // Refresh only the same IDs. Keep every other hidden peer
                // until AX independently proves that it has closed.
                let scoped: Vec<_> = scoped.into_iter().filter(named).collect();
                matches.retain(|old| !scoped.iter().any(|new| new.win == old.win));
                matches.extend(scoped);
            }
        }
        let mut live = None;
        let mut hidden = Vec::new();
        for win in matches {
            if !win.on_screen {
                hidden.push(win.win);
            } else if live.is_some() {
                return Err("duplicate");
            } else if !win.title.eq_ignore_ascii_case(name) || !sysprompt::usable(&win) {
                return Err("unusable");
            } else {
                live = Some(win);
            }
        }
        let win = live.ok_or(if hidden.is_empty() {
            "missing"
        } else {
            "hidden"
        })?;
        if !hidden.is_empty() && !self.ctx.driver.preview_has_no_peers(&win, &hidden).await {
            return Err("hidden_peer");
        }
        Ok(win)
    }

    pub(super) async fn saved_path(&self, win: &WindowInfo) -> Option<PathBuf> {
        self.checked_path(win).await.ok()
    }

    pub(super) async fn checked_path(&self, win: &WindowInfo) -> Result<PathBuf, &'static str> {
        let raw = self
            .ctx
            .driver
            .document_url(win)
            .await
            .ok_or("document_url")?;
        let path = files::invoice::local_path(&raw).ok_or("invalid_path")?;
        if raw.ends_with('/') || path.file_name().and_then(|n| n.to_str()) != Some(&win.title) {
            return Err("filename");
        }
        Ok(path)
    }

    async fn export_copy(&self, req: &Request, line: &LineRef) -> Result<StepOutcome, StepOutcome> {
        if !self.cfg.blackout_list().allows(PREVIEW) {
            return Err(StepOutcome::Blocked(copy::blackout("Preview")));
        }
        if self.cfg.drive.max_actions == 0 {
            return Err(StepOutcome::Blocked(copy::DRIVE_BUDGET.into()));
        }
        if !self.cfg.dry_run && (self.cfg.headless || !self.shared.shell_attached()) {
            return Err(StepOutcome::Blocked(
                "Open Wingsuit so I can show the export before saving.".into(),
            ));
        }
        let files = self.shared.files.as_ref().ok_or_else(|| failed(CHANGED))?;
        let win = self.preview_source(&req.source).await.ok_or_else(|| {
            StepOutcome::Question(
                "Open one saved copy of the source image in Preview and try again.".into(),
            )
        })?;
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
        self.shared.card(self.name(), &win, &self.cfg);
        let shell = self.shared.shell.subscribe();
        let gate = self.ctx.gate.watch();
        let cancel = self.cancel().clone();
        let ui = self.ctx.ui.clone();
        let epoch = ui.review_epoch();
        let leases = self.ctx.leases.clone();
        let owner = self.name().to_owned();
        let id = win.win;
        let allowed = move || {
            let connected = shell.borrow();
            let paused = gate.borrow();
            *connected
                && !connected.has_changed()
                && !*paused
                && !paused.has_changed()
                && !cancel.is_cancelled()
                && epoch.is_some()
                && ui.review_epoch() == epoch
                && lock(&leases).holder(id).as_deref() == Some(owner.as_str())
        };
        let path = self.saved_path(&win).await.ok_or_else(|| failed(CHANGED))?;
        let image = files
            .prepare_image(&path, &req.name, req.folder.as_deref())
            .await
            .map_err(failed)?;
        let label = image.label();
        if self.cfg.dry_run {
            return Ok(StepOutcome::WouldDo {
                action: ActionKind::Type,
                label,
                n: 0,
            });
        }
        if !allowed() {
            return Err(StepOutcome::Cancelled);
        }
        let description = format!("Exporting a local copy from {} to {label}", win.title);
        self.shared
            .set_line(line, StepStatus::Active, Some(description.clone()), None);
        self.ui
            .send(CoreMsg::Bar(bar_driving(self.name(), &description)));
        self.ctx.tracer.mark(
            names::OVERLAY_SHOWN,
            Some(self.utterance),
            Some(self.name()),
            json!({"mark":"bar","action":"image_export"}),
        );
        let check = async {
            let (encoded, ()) = tokio::join!(image.convert(), sleep(Duration::from_millis(350)));
            let bytes = encoded.map_err(failed)?;
            let current = self
                .preview_source(&req.source)
                .await
                .ok_or_else(|| failed(CHANGED))?;
            if current.win != win.win
                || current.title != win.title
                || self.saved_path(&current).await.as_ref() != Some(&path)
            {
                return Err(failed(CHANGED));
            }
            Ok(bytes)
        };
        let converted = tokio::select! {
            biased;
            ()=self.cancel().cancelled()=>return Err(StepOutcome::Cancelled),
            ()=self.ctx.gate.wait_paused()=>return Err(StepOutcome::Cancelled),
            result=tokio::time::timeout(Duration::from_secs(12),check)=>result.map_err(|_|failed("The export took too long. I stopped before saving."))??,
        };
        if !allowed() {
            return Err(StepOutcome::Cancelled);
        }
        let span = self
            .ctx
            .tracer
            .start(names::DRIVER_ACTION)
            .utterance(self.utterance)
            .agent(self.name());
        let result = converted.publish(allowed).await;
        span.attr("action", json!("image_export"))
            .attr("ok", json!(result.is_ok()))
            .end();
        result.map_err(failed)?;
        self.ctx.undo.lock().await.record_new_file();
        self.ctx.tracer.mark(
            names::VERIFY,
            Some(self.utterance),
            Some(self.name()),
            json!({"changed":true,"passed":true}),
        );
        // No click or keystroke was sent to Preview. Return the verified
        // receipt as text so both the pill and the CLI show what happened.
        Ok(StepOutcome::Answered {
            text: format!("Exported {label} locally. The saved original is unchanged."),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_only_complete_explicit_file_conversions() {
        for (text, src, dst) in [
            ("Convert slide.jpeg to slide.png", "slide.jpeg", "slide.png"),
            (
                "In Preview, export \"Blue tile.png\" as \"Blue tile.jpg\" in my Projects folder",
                "Blue tile.png",
                "Blue tile.jpg",
            ),
            (
                "Please convert lamp.png to JPEG next to it.",
                "lamp.png",
                "lamp.jpeg",
            ),
            (
                "Our printer only accepts PNGs. In Preview, export icon.jpg as print.png beside the original in the Design folder. Keep the dimensions and leave the JPEG alone.",
                "icon.jpg",
                "print.png",
            ),
        ] {
            let req = parse(text).unwrap_or_else(|| panic!("{text}")).unwrap();
            assert_eq!((req.source.as_str(), req.name.as_str()), (src, dst));
        }
    }

    #[test]
    fn never_drops_other_commands_or_accepts_paths_as_filenames() {
        for text in [
            "type export icon.png as file.jpg",
            "Don't export icon.png as file.jpg",
            "export icon.png as file.jpg and send it",
            "export icon.png as file.jpg but overwrite the original",
            "export icon.png as ../file.jpg",
            "convert icon.png to file.jpg on the Desktop",
            "export icon.png as file.jpg in Preview only",
            "convert icon.png to file.jpg. Then turn it upside down",
            "export icon.png as file.jpg without using local tools",
            "export icon.png as file.png",
            "Convert icon.png to PNG",
            "Convert icon.png to file.jpg. Keep the dimensions and leave the JPEG alone.",
            "What's the difference between export icon.jpg as icon.png and another format?",
        ] {
            assert!(!matches!(parse(text), Some(Ok(_))), "{text}");
        }
    }
}
