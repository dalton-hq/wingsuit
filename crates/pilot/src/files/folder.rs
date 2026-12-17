//! Present one explicitly named, existing home folder. Never inspect its contents.

use super::{FilePlan, Files, FolderMatches, LIST_TIMEOUT, new_text, said_words};
use crate::web::OpenMode;
use std::path::PathBuf;
use std::time::Duration;
use tokio::time::{sleep, timeout};
use wingsuit_eyes::blackout::Blackout;
use wingsuit_hands::{Driver, driver::finder_window};
use wingsuit_proto::screen::WindowInfo;

const FINDER: &str = "Finder";
const BUNDLE: &str = "com.apple.finder";
const MISSING: &str = "I couldn't verify one matching folder directly in your home folder.";

pub(crate) struct Request {
    name: String,
    background: bool,
}

/// Match the entire sentence. A file's “from the X folder” clause belongs
/// to the file rule. A second action cannot be silently dropped.
pub(crate) fn request(text: &str) -> Option<Request> {
    if !text.to_ascii_lowercase().contains("folder") {
        return None;
    }
    let words = said_words(text);
    let mut words: Vec<_> = words.iter().map(String::as_str).collect();
    let mut background = false;
    for n in [&["in", "the", "background"][..], &["in", "background"]] {
        if words.starts_with(n) {
            words.drain(..n.len());
            background = true;
        } else if words.ends_with(n) {
            words.truncate(words.len() - n.len());
            background = true;
        }
    }
    let names = match words.as_slice() {
        ["can", "i", "see", rest @ ..] | ["show", "me", rest @ ..] => match rest {
            ["what's", "sitting", "in", name @ ..]
            | ["what", "is", "sitting", "in", name @ ..]
            | ["what's", "in" | "inside", name @ ..]
            | ["what", "is", "in" | "inside", name @ ..] => name,
            _ => rest,
        },
        ["open" | "pull" | "bring", "up", rest @ ..] | ["open" | "show", rest @ ..] => rest,
        _ => return None,
    };
    let at = names.iter().position(|&w| w == "folder")?;
    let mut name = &names[..at];
    if name
        .iter()
        .any(|w| matches!(*w, "in" | "from" | "on" | "inside" | "using" | "with"))
    {
        return None;
    }
    if matches!(name, ["the" | "my" | "our" | "that", ..]) {
        name = &name[1..];
    }
    let valid = matches!(&names[at + 1..], [] | ["in", "finder"])
        && !name
            .iter()
            .any(|w| matches!(*w, "and" | "then" | "or" | "if" | "unless" | "new"))
        && !text.contains(['/', '\\', '~', ':'])
        && !text.split_whitespace().any(|w| w.starts_with('.'));
    Some(Request {
        name: if valid { name.join(" ") } else { String::new() },
        background,
    })
}

/// A provider's direct child of HOME. Local filesystem providers retain
/// descriptors for both directories until the Finder handoff completes.
pub struct HomeFolder {
    path: PathBuf,
    bound: Option<new_text::Bound>,
}

impl HomeFolder {
    pub(super) async fn listed(files: &(impl Files + ?Sized), name: &str) -> Option<Self> {
        let home = files.home();
        if !home.is_absolute() || home.file_name().is_none() || !new_text::folder_allowed(name) {
            return None;
        }
        let mut candidates = FolderMatches::new(name);
        for entry in files.list(&home).await {
            candidates.consider(entry.name(), || entry.clone());
        }
        let entry = candidates.unique().ok()?;
        (entry.dir
            && entry.path.parent() == Some(home.as_path())
            && new_text::folder_allowed(entry.name()))
        .then_some(Self {
            path: entry.path,
            bound: None,
        })
    }

    pub(super) async fn local(home: PathBuf, name: &str) -> Option<Self> {
        if !home.is_absolute() || home.file_name().is_none() || !new_text::folder_allowed(name) {
            return None;
        }
        let requested = name.to_owned();
        let job = tokio::task::spawn_blocking(move || {
            let bound = new_text::bind(&home, &requested).ok()?;
            Some(Self {
                path: home.join(&bound.folder),
                bound: Some(bound),
            })
        });
        timeout(LIST_TIMEOUT, job).await.ok()?.ok()?
    }
}

pub(crate) struct Target {
    requested: Request,
    folder: HomeFolder,
}

impl Request {
    pub(super) async fn plan(self, files: &dyn Files, blackout: &Blackout) -> FilePlan {
        if !blackout.allows(BUNDLE) {
            return FilePlan::Blocked("Finder is on your private app list.");
        }
        if self.name.is_empty() {
            return FilePlan::Waiting("Ask me to show one named home folder in Finder.");
        }
        let Some(folder) = files.home_folder(&self.name).await else {
            return FilePlan::Waiting(MISSING);
        };
        let Some(name) = folder
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
        else {
            return FilePlan::Waiting(MISSING);
        };
        FilePlan::Open {
            selection: super::Selection::listed(folder.path.clone()),
            name,
            app: Some(FINDER.into()),
            folder: Some(Target {
                requested: self,
                folder,
            }),
        }
    }
}

impl Target {
    pub(crate) fn mode(&self, specified: OpenMode) -> OpenMode {
        if self.requested.background {
            OpenMode::Background
        } else {
            specified
        }
    }

    async fn unchanged(&self, files: &dyn Files) -> bool {
        let Some(now) = files.home_folder(&self.requested.name).await else {
            return false;
        };
        self.folder.path == now.path
            && match (&self.folder.bound, &now.bound) {
                (Some(before), Some(after)) => before.unchanged(after),
                (None, None) => true,
                _ => false,
            }
    }

    /// A title is only a candidate. Reusing an existing window also
    /// requires a matching AXDocument after its lease has been acquired.
    async fn candidate(&self, driver: &dyn Driver) -> Result<Option<WindowInfo>, ()> {
        let name = self
            .folder
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(())?;
        let mut found = None;
        for w in driver.list_windows().await.map_err(|_| ())? {
            if !w.app_name.eq_ignore_ascii_case(FINDER) && !w.bundle_id.eq_ignore_ascii_case(BUNDLE)
            {
                continue;
            }
            if w.title.eq_ignore_ascii_case(name) {
                if found.is_some() || !finder_window(&w) || w.title != name {
                    return Err(());
                }
                found = Some(w);
            }
        }
        Ok(found)
    }

    pub(crate) async fn ready(
        &self,
        files: &dyn Files,
        driver: &dyn Driver,
    ) -> Result<Option<WindowInfo>, ()> {
        let read = async {
            let found = self.candidate(driver).await?;
            self.unchanged(files).await.then_some(found).ok_or(())
        };
        timeout(LIST_TIMEOUT, read).await.unwrap_or(Err(()))
    }

    pub(crate) async fn confirmed(
        &self,
        files: &dyn Files,
        driver: &dyn Driver,
        mode: OpenMode,
        existing: Option<&WindowInfo>,
    ) -> bool {
        let read = async {
            loop {
                let Ok(found) = self.candidate(driver).await else {
                    return false;
                };
                if let Some(win) = found {
                    if existing.is_some_and(|w| w.win != win.win) {
                        return false;
                    }
                    if mode == OpenMode::Background || win.focused {
                        // An already-open window must prove the exact path.
                        // For a fresh open only, a driver without AXDocument
                        // can confirm the new title and the pinned handoff.
                        let verified = match driver.finder_document(&win).await {
                            Ok(Some(raw)) => {
                                super::invoice::local_path(&raw).as_ref() == Some(&self.folder.path)
                            }
                            Ok(None) => existing.is_none(),
                            Err(_) => false,
                        };
                        return verified && self.unchanged(files).await;
                    }
                } else if existing.is_some() {
                    return false;
                }
                sleep(Duration::from_millis(75)).await;
            }
        };
        timeout(LIST_TIMEOUT, read).await.unwrap_or(false)
    }
}
