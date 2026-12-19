//! Wingsuit's own file tools: totalling a folder's invoices, copying the files a brief lists,
//! choosing the picture a brief describes, exporting an image, replacing a document with its
//! revised version and saving text as a new file. With a model, the task loop decides whether
//! a request is one of these (`{"do": "files"}`) and hands it over; with none, the rules run
//! them at once ([`Turn::go`]).
use super::*;

/// Where a request stands with the file tools, for the task loop this turn runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum FileTools {
    /// The loop is not offered them.
    #[default]
    Off,
    /// The loop may hand the request to them.
    Offered,
    /// The loop handed the request over; the tool runs next.
    Handed,
    /// A tool ran and finished the request itself: its line, outcome and bar are the request's.
    Ran,
}

/// Whether one of the file tools takes `text`, as said.
pub(super) fn takes(text: &str) -> bool {
    #[cfg(target_os = "macos")]
    let mac = subset::request(text).is_some()
        || image_selection::request(text).is_some()
        || image_export::parse(text).is_some();
    #[cfg(not(target_os = "macos"))]
    let mac = false;
    invoice_folder::request(text).is_some()
        || mac
        || crate::sources::replacement::possible(text)
        || crate::sources::new_document::parse(text).is_some()
}

impl Turn {
    /// The file tools are offered to the loop that works on this request as said: never to a
    /// share of a crew, an answer to the loop's question or a page this request opened.
    pub(super) fn offer_file_tools(&self, goal: &str) {
        let offer = goal == self.text && self.ui.group().is_none() && takes(&self.text);
        *lock(&self.files) = if offer {
            FileTools::Offered
        } else {
            FileTools::Off
        };
    }

    /// Whether a file tool the loop handed this request to finished it.
    pub(super) fn tool_ran(&self) -> bool {
        *lock(&self.files) == FileTools::Ran
    }

    /// Runs the file tool that takes this request, in the order the rules always tried them.
    /// The tool shows its own line, outcome and bar.
    pub(super) async fn run_file_tool(&self) {
        if let Some(request) = invoice_folder::request(&self.text) {
            self.invoice_question(request).await;
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(request) = subset::request(&self.text) {
            *lock(&self.shared.drive_ask) = None;
            self.copy_subset(request).await;
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(request) = image_selection::request(&self.text) {
            *lock(&self.shared.drive_ask) = None;
            self.select_image(request).await;
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(request) = image_export::parse(&self.text) {
            self.export_image(request).await;
            return;
        }
        if crate::sources::replacement::possible(&self.text) {
            *lock(&self.shared.drive_ask) = None;
            self.replace_document().await;
            return;
        }
        if let Some(parsed) = crate::sources::new_document::parse(&self.text) {
            use crate::sources::new_document::Intent;
            if self.task.is_none() {
                *lock(&self.shared.drive_ask) = None;
            }
            let shell = self.shared.shell.subscribe();
            let attached = || {
                let shown = shell.borrow();
                *shown && !shown.has_changed() && !self.cancel().is_cancelled()
            };
            let request = match parsed {
                Ok(Intent::Ask(pending)) => {
                    let question = pending.question();
                    if self.task.is_none() && !self.cfg.headless && !self.cfg.dry_run {
                        let mut slot = lock(&self.shared.file_ask);
                        if attached() {
                            *slot = Some(FileAsk {
                                pending,
                                until: Instant::now() + DRIVE_ASK_TTL,
                                shell,
                            });
                        }
                    }
                    Err(question)
                }
                Ok(Intent::Save(request)) => Ok(request),
                Err(note) => Err(note),
            };
            self.new_document(request).await;
        }
    }
}
