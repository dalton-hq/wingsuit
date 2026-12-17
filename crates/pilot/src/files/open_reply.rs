//! The only continuation for a closed document is a simple open of an
//! explicit filename. Never keep a tail to replay, or infer a viewer.

use super::{
    FilePlan, FileRequest, Files, LookupError, bundle_id, known_app, new_text, plan_selected,
};
use wingsuit_eyes::blackout::Blackout;
use wingsuit_hands::Driver;

const RESTATE: &str = "I couldn't verify that folder. Repeat the request with the exact filename and a folder directly under Home.";

/// Only the parsed filename and optional known viewer survive the question.
pub(crate) struct PendingOpen(FileRequest);

impl PendingOpen {
    pub(super) fn capture(text: &str, request: FileRequest) -> Option<Self> {
        if request.folder.is_some()
            || request.kind.is_some()
            || request
                .app
                .as_deref()
                .is_some_and(|app| known_app(app).is_none())
            || text.contains(char::is_control)
            || text.contains([',', ';', ':', '&', '/', '\\'])
            || crate::drive::joined_clauses(text).is_some()
            || crate::sources::confidential(text)
        {
            return None;
        }
        let (stem, ext) = request.said.rsplit_once('.')?;
        if request.ext.as_deref() != Some(ext)
            || stem.contains(char::is_whitespace)
            || !new_text::component(stem)
        {
            return None;
        }
        Some(Self(request))
    }

    pub(crate) fn contains(&self, secret: &str) -> bool {
        let secret = secret.to_lowercase();
        self.0.said.contains(&secret)
            || self.0.app.as_ref().is_some_and(|app| app.contains(&secret))
    }

    /// A bare name is one word. A longer name must be marked as a folder.
    /// The surrounding task code also requires one non-command span.
    pub(crate) fn folder_name(reply: &str) -> Option<String> {
        let raw = reply.trim().trim_end_matches('.');
        let words = raw.split_whitespace().collect::<Vec<_>>();
        let named = words
            .last()
            .is_some_and(|w| w.eq_ignore_ascii_case("folder"));
        let mut name = words.as_slice();
        if named {
            name = &name[..name.len() - 1];
            if name
                .first()
                .is_some_and(|w| w.eq_ignore_ascii_case("my") || w.eq_ignore_ascii_case("the"))
            {
                name = &name[1..];
            }
        } else if name.len() != 1 {
            return None;
        }
        if !(1..=super::PHRASE_WORDS).contains(&name.len())
            || name.iter().any(|w| {
                let s = w.to_lowercase();
                matches!(
                    s.as_str(),
                    "or" | "and"
                        | "if"
                        | "then"
                        | "not"
                        | "no"
                        | "yes"
                        | "cancel"
                        | "never"
                        | "instead"
                        | "please"
                        | "folder"
                ) || crate::spans::COMMAND_VERBS.contains(&s.as_str())
            })
        {
            return None;
        }
        let name = name.join(" ");
        (name.chars().any(char::is_alphabetic) && new_text::folder_allowed(&name)).then_some(name)
    }

    pub(crate) async fn resolve(
        &self,
        folder: &str,
        files: &dyn Files,
        driver: &dyn Driver,
        blackout: &Blackout,
    ) -> FilePlan {
        if let Some(viewer) = self.0.app.as_deref().and_then(known_app)
            && bundle_id(viewer).is_some_and(|id| !blackout.allows(id))
        {
            return FilePlan::Blocked("I can't open that file in a private app.");
        }
        let Some(root) = files.reply_folder(folder).await else {
            return FilePlan::Waiting(RESTATE);
        };
        let selection = match root.select(files, &self.0, true).await {
            Ok(Some(found))
                if found
                    .path
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case(&self.0.said)) =>
            {
                found
            }
            Err(LookupError::Ambiguous) => {
                return FilePlan::Waiting(
                    "I found more than one match. Repeat the request with a unique filename and folder.",
                );
            }
            _ => {
                return FilePlan::Waiting(
                    "I couldn't verify that exact file in the folder. Check the filename and repeat the request.",
                );
            }
        };
        plan_selected(&self.0, selection, driver, blackout)
            .await
            .unwrap_or(FilePlan::Waiting(RESTATE))
    }
}
