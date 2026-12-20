//! The agent's file tool ([`Verb::File`]): list, read, write, copy and convert in folders
//! directly under Home. The model names the folders and files; every check here is on the
//! files themselves, never on the person's words. It never replaces or deletes anything, and
//! what it creates counts down first.

use std::sync::Arc;

use wingsuit_llm::router::LlmRouter;
use wingsuit_proto::screen::ActionKind;

use super::{Act, Did, DriveEnd, DriveHost, Flow, Goal, ReadView, Scratch, clip};
use crate::agent::AgentCtx;
use crate::confirm;
use crate::files::home::{self, HomePath};
use crate::files::{Files, TextFailure};
use crate::step::StepOutcome;

/// Who found what a file view shows.
const BY: &str = "What the file tool found";

/// Said when a file's words may hold a secret and a cloud model plans: they stay on this Mac.
pub(super) const ONLY_ON_DEVICE: &str =
    "only the on-device model reads that file: it may hold a password, key or token";
/// Said when the text for a new file may hold a secret.
const NO_SECRETS: &str = "a new file never holds a password, key or token";

/// What one `file` action did. A failure reached no app, so it leaves nothing to resolve.
pub(super) async fn run(
    ctx: &AgentCtx,
    llm: &LlmRouter,
    goal: &Goal,
    act: &Act,
    host: &dyn DriveHost,
    scratch: &mut Scratch,
) -> Did {
    let did = match host.files() {
        None => Did::failed("no file tool here; do it in the apps"),
        Some(files) => {
            let name = act.name.as_deref().unwrap_or("").trim();
            match act.op.as_deref().map(str::trim).unwrap_or("") {
                "list" => list(files.as_ref(), name, scratch).await,
                "read" => read(ctx, llm, files.as_ref(), name, scratch).await,
                "write" => write(ctx, goal, files.as_ref(), name, act, scratch).await,
                "copy" => copy(ctx, goal, files.as_ref(), name, act, scratch).await,
                "convert" => convert(ctx, goal, files, name, act, scratch).await,
                _ => Did::failed("op is one of list, read, write, copy or convert"),
            }
        }
    };
    if !did.ok {
        scratch.refused = true;
    }
    did
}

/// The rest of the batch waits: the next turn shows what was found.
fn found(said: String) -> Did {
    Did {
        ok: true,
        said,
        flow: Flow::Look,
        guided: false,
    }
}

async fn list(files: &dyn Files, name: &str, scratch: &mut Scratch) -> Did {
    let path = match HomePath::parse(name, false) {
        Ok(path) => path,
        Err(why) => return Did::failed(why),
    };
    let listing = match files.list_home(&path).await {
        Ok(listing) => listing,
        Err(why) => return Did::failed(why),
    };
    let mut lines: Vec<String> = listing
        .entries
        .iter()
        .map(|e| {
            if e.folder {
                format!("{}/", e.name)
            } else {
                format!("{} ({})", e.name, size(e.bytes))
            }
        })
        .collect();
    if listing.more > 0 {
        lines.push(format!("(and {} more not shown)", listing.more));
    }
    if lines.is_empty() {
        lines.push("(empty)".into());
    }
    let count = listing.entries.len() + listing.more;
    scratch.shown_next = Some(ReadView {
        tag: "file",
        by: BY,
        path: path.to_string(),
        heading: format!("{path}/ holds {count}"),
        body: lines.join("\n"),
    });
    found(format!("done: {path} listed, shown next turn"))
}

async fn read(
    ctx: &AgentCtx,
    llm: &LlmRouter,
    files: &dyn Files,
    name: &str,
    scratch: &mut Scratch,
) -> Did {
    let path = match HomePath::parse(name, true) {
        Ok(path) => path,
        Err(why) => return Did::failed(why),
    };
    let text = match files.read_text(&path).await {
        Ok(text) => text,
        Err(why) => return Did::failed(why),
    };
    // A cloud model sees every turn: words that may be a secret stay on this Mac.
    let secret = crate::sources::confidential(&text)
        || ctx
            .typed_secrets()
            .iter()
            .any(|s| !s.is_empty() && text.contains(s.as_str()));
    if secret && llm.uses_cloud() {
        return Did::failed(ONLY_ON_DEVICE);
    }
    scratch.shown_next = Some(ReadView {
        tag: "file",
        by: BY,
        path: path.to_string(),
        heading: format!("{path} says"),
        body: text.trim_end().to_owned(),
    });
    found(format!(
        "done: {path} read ({}), its words shown next turn",
        size(text.len() as u64)
    ))
}

async fn write(
    ctx: &AgentCtx,
    goal: &Goal,
    files: &dyn Files,
    name: &str,
    act: &Act,
    scratch: &mut Scratch,
) -> Did {
    let path = match HomePath::parse(name, true) {
        Ok(path) => path,
        Err(why) => return Did::failed(why),
    };
    let (Some(folder), Some(file)) = (path.top(), path.file.as_deref()) else {
        return Did::failed("a new file goes in a folder directly under Home, like Work/plan.txt");
    };
    let text = act.text.as_deref().unwrap_or("");
    if text.trim().is_empty() {
        return Did::failed("text is the new file's words");
    }
    if holds_secret(ctx, text) {
        return Did::failed(NO_SECRETS);
    }
    let prepared = match files.prepare_text(folder, file).await {
        Ok(prepared) => prepared,
        Err(why) => return Did::failed(why.to_string()),
    };
    let label = path.to_string();
    if let Some(did) = dry_run(ctx, &label, scratch) {
        return did;
    }
    let epoch = match confirm::local_write(ctx, goal.utterance, "save", &label).await {
        Ok(epoch) => epoch,
        Err(out) => return refused(out),
    };
    match prepared
        .create_guarded(text, confirm::still_allowed(ctx, epoch))
        .await
    {
        Ok(_) => {
            // What the file holds now, read back, is what the agent and the check at the end
            // judge it by.
            let said = match files.read_text(&path).await {
                Ok(now) => {
                    let body = now.trim_end();
                    scratch.shown_next = Some(ReadView {
                        tag: "file",
                        by: BY,
                        path: label.clone(),
                        heading: format!("{label} now says"),
                        body: body.to_owned(),
                    });
                    let words = body.split_whitespace().collect::<Vec<_>>().join(" ");
                    format!(
                        "done: created {label} and read it back ({}): \"{}\"",
                        size(now.len() as u64),
                        clip(&words, MAX_READ_BACK)
                    )
                }
                Err(_) => format!("done: created {label}"),
            };
            created(&label, scratch, said).await
        }
        Err(TextFailure::Interrupted) => stopped(ctx),
        Err(why) => Did::failed(why.to_string()),
    }
}

/// How much of a new file its result line repeats.
const MAX_READ_BACK: usize = 300;

async fn copy(
    ctx: &AgentCtx,
    goal: &Goal,
    files: &dyn Files,
    name: &str,
    act: &Act,
    scratch: &mut Scratch,
) -> Did {
    let path = match HomePath::parse(name, false) {
        Ok(path) => path,
        Err(why) => return Did::failed(why),
    };
    let [parent, source] = path.folders.as_slice() else {
        return Did::failed(
            "copy takes from a folder inside a folder under Home, like Work/Invoices, into a new folder beside it",
        );
    };
    let into = act.into.as_deref().unwrap_or("").trim();
    let mut picks: Vec<String> = act
        .text
        .as_deref()
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    picks.sort();
    picks.dedup();
    if picks.is_empty() {
        return Did::failed("text names the files to copy, one per line");
    }
    let prepared = match files.prepare_subset(parent, source, into).await {
        Ok(prepared) => prepared,
        Err(TextFailure::Missing) => {
            return Did::failed(format!(
                "{path} is not there, or holds no .txt file to copy"
            ));
        }
        Err(why) => return Did::failed(why.to_string()),
    };
    if let Some(missing) = picks.iter().find(|p| !prepared.inventory().contains(p)) {
        return Did::failed(format!(
            "{path} has no file named \"{}\": list it for the exact names",
            missing.chars().take(60).collect::<String>()
        ));
    }
    let label = format!(
        "{} {} into {parent}/{into}",
        picks.len(),
        if picks.len() == 1 { "file" } else { "files" }
    );
    if let Some(did) = dry_run(ctx, &label, scratch) {
        return did;
    }
    let epoch = match confirm::local_write(ctx, goal.utterance, "copy", &label).await {
        Ok(epoch) => epoch,
        Err(out) => return refused(out),
    };
    match prepared
        .create_guarded(&picks, confirm::still_allowed(ctx, epoch))
        .await
    {
        Ok(_) => created(&label, scratch, format!("done: copied {label}")).await,
        Err(TextFailure::Interrupted) => stopped(ctx),
        Err(why) => Did::failed(why.to_string()),
    }
}

#[cfg(target_os = "macos")]
async fn convert(
    ctx: &AgentCtx,
    goal: &Goal,
    files: Arc<dyn Files>,
    name: &str,
    act: &Act,
    scratch: &mut Scratch,
) -> Did {
    let path = match HomePath::parse(name, true) {
        Ok(path) => path,
        Err(why) => return Did::failed(why),
    };
    let (Some(folder), Some(file)) = (path.top(), path.file.as_deref()) else {
        return Did::failed(
            "convert takes an image in a folder directly under Home, like Work/board.png",
        );
    };
    let into = act.into.as_deref().unwrap_or("").trim();
    if !home::file_name(into) {
        return Did::failed(
            "into is the new image's file name, in the same folder, like board.jpg",
        );
    }
    let source = files.home().join(folder).join(file);
    let prepared = match files.prepare_image(&source, into, Some(folder)).await {
        Ok(prepared) => prepared,
        Err(why) => return Did::failed(why),
    };
    let label = format!("{folder}/{into}");
    if let Some(did) = dry_run(ctx, &label, scratch) {
        return did;
    }
    let epoch = match confirm::local_write(ctx, goal.utterance, "save", &label).await {
        Ok(epoch) => epoch,
        Err(out) => return refused(out),
    };
    let converted = match prepared.convert().await {
        Ok(converted) => converted,
        Err(why) => return Did::failed(why),
    };
    let allowed = confirm::still_allowed(ctx, epoch);
    let check = allowed.clone();
    match converted.publish(allowed).await {
        Ok(()) => created(&label, scratch, format!("done: created {label}")).await,
        Err(_) if ctx.cancel.is_cancelled() || !check() => stopped(ctx),
        Err(why) => Did::failed(why),
    }
}

#[cfg(not(target_os = "macos"))]
async fn convert(
    _ctx: &AgentCtx,
    _goal: &Goal,
    _files: Arc<dyn Files>,
    _name: &str,
    _act: &Act,
    _scratch: &mut Scratch,
) -> Did {
    Did::failed("converting images needs macOS")
}

/// Words for a new file that may be a secret: never written.
fn holds_secret(ctx: &AgentCtx, text: &str) -> bool {
    crate::sources::confidential(text)
        || ctx
            .typed_secrets()
            .iter()
            .any(|s| !s.is_empty() && text.contains(s.as_str()))
}

/// In a dry run nothing is created, and nothing counts down.
fn dry_run(ctx: &AgentCtx, label: &str, scratch: &mut Scratch) -> Option<Did> {
    ctx.cfg.dry_run.then(|| {
        scratch.delivered = Some(StepOutcome::WouldDo {
            action: ActionKind::Type,
            label: label.to_owned(),
            n: 0,
        });
        Did::ok("done (a dry run: nothing was created)")
    })
}

/// The countdown ended without a yes.
fn refused(out: StepOutcome) -> Did {
    match out {
        StepOutcome::Cancelled => Did::end(false, "stopped", DriveEnd::Cancelled),
        StepOutcome::Blocked(why) | StepOutcome::Failed(why) => Did::failed(why),
        other => Did::end(false, "stopped", DriveEnd::Ended(other)),
    }
}

/// Stopped between the countdown and the file: nothing was created.
fn stopped(ctx: &AgentCtx) -> Did {
    if ctx.cancel.is_cancelled() {
        Did::end(false, "stopped", DriveEnd::Cancelled)
    } else {
        Did::failed(confirm::STOPPED_BEFORE_SAVING)
    }
}

/// A new file landed: the loop's evidence that work landed.
async fn created(label: &str, scratch: &mut Scratch, said: String) -> Did {
    scratch.delivered = Some(StepOutcome::Done {
        action: ActionKind::Type,
        label: label.to_owned(),
        n: 0,
        changed: true,
    });
    Did::ok(said)
}

/// "12 KB", "300 bytes".
fn size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} bytes")
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}
