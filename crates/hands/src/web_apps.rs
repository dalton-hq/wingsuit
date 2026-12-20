//! Which apps open web links, as macOS lists them (LaunchServices' `https` handlers): the
//! browsers on this Mac, whatever they are called. Read once, and again only when an app the list
//! doesn't hold is asked about a while later (a browser installed since).
//! The default one ([`default_app`]) is where the person is signed in to their sites.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a list answers "no" before an unknown app reads it again.
const REREAD: Duration = Duration::from_secs(60);

/// The name of the app macOS opens web links in, as its file is called ("Safari"). Read from
/// LaunchServices' database: no app is launched or asked. `None` when it won't say.
pub fn default_app() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        app_name(&crate::ax::default_web_app()?)
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// An app's name, from where it is installed.
fn app_name(path: &str) -> Option<String> {
    let path = std::path::Path::new(path);
    if path
        .extension()
        .is_none_or(|e| !e.eq_ignore_ascii_case("app"))
    {
        return None;
    }
    let name = path.file_stem()?.to_str()?.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Reads the bundle ids of the apps that open web links.
pub type ReadHandlers = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

pub(crate) struct WebApps {
    read: ReadHandlers,
    reread: Duration,
    /// When the list was read, and its bundle ids in lower case.
    known: Mutex<Option<(Instant, HashSet<String>)>>,
}

impl WebApps {
    pub(crate) fn new(read: ReadHandlers) -> Self {
        Self::with_reread(read, REREAD)
    }

    fn with_reread(read: ReadHandlers, reread: Duration) -> Self {
        Self {
            read,
            reread,
            known: Mutex::new(None),
        }
    }

    /// Whether `bundle` (in any case) opens web links.
    pub(crate) fn opens(&self, bundle: &str) -> bool {
        let bundle = bundle.trim().to_ascii_lowercase();
        if bundle.is_empty() {
            return false;
        }
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        let stale = known
            .as_ref()
            .is_none_or(|(at, list)| !list.contains(&bundle) && at.elapsed() >= self.reread);
        if stale {
            let list = (self.read)()
                .into_iter()
                .map(|id| id.trim().to_ascii_lowercase())
                .filter(|id| !id.is_empty())
                .collect();
            *known = Some((Instant::now(), list));
        }
        known
            .as_ref()
            .is_some_and(|(_, list)| list.contains(&bundle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn counted(list: Arc<Mutex<Vec<String>>>, reads: Arc<AtomicUsize>) -> ReadHandlers {
        Arc::new(move || {
            reads.fetch_add(1, Ordering::SeqCst);
            list.lock().unwrap().clone()
        })
    }

    #[test]
    fn an_app_is_named_by_where_it_is_installed() {
        assert_eq!(app_name("/Applications/Kite.app"), Some("Kite".into()));
        assert_eq!(
            app_name("/Applications/Some Browser.app/"),
            Some("Some Browser".into())
        );
        assert_eq!(app_name("/usr/bin/open"), None);
        assert_eq!(app_name(""), None);
    }

    #[test]
    fn the_list_is_read_once_and_matched_in_any_case() {
        let reads = Arc::new(AtomicUsize::new(0));
        let list = Arc::new(Mutex::new(vec!["com.example.Kite".to_owned()]));
        let apps = WebApps::new(counted(list, reads.clone()));
        assert!(apps.opens("com.example.kite"));
        assert!(apps.opens("COM.EXAMPLE.KITE"));
        assert!(!apps.opens("com.example.Chat"));
        assert!(!apps.opens(""));
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_app_installed_later_is_known_once_the_list_is_read_again() {
        let reads = Arc::new(AtomicUsize::new(0));
        let list = Arc::new(Mutex::new(Vec::new()));
        let apps = WebApps::with_reread(counted(list.clone(), reads.clone()), Duration::ZERO);
        assert!(!apps.opens("com.example.Kite"));
        list.lock().unwrap().push("com.example.Kite".into());
        assert!(apps.opens("com.example.Kite"));
        // Known now: no more reads.
        assert!(apps.opens("com.example.Kite"));
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }
}
