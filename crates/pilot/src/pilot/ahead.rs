//! Reads the window in front while the user still speaks, so the first turn does not wait for it.
//!
//! It only reads: nothing is clicked, typed, opened or brought forward, and no model is asked.
//! It never sees the words, so it cannot guess at them. A request that means another window drops
//! what was read. In Always mode nothing is read, because the words may not be for Wingsuit.
use super::*;
use std::sync::atomic::AtomicU64;

/// How long after one read started the next may start, while the user goes on speaking.
const AGAIN: Duration = Duration::from_secs(1);
/// A read older than this is dropped. A window can change by itself, with nothing to tell of it.
const MAX_AGE: Duration = Duration::from_secs(2);

/// The latest read, for the first turn to take once.
#[derive(Default)]
pub(crate) struct Ahead {
    /// Held while a read runs, so there is one at a time and a turn takes the one under way.
    slot: tokio::sync::Mutex<Slot>,
    /// Raised whenever the user clicks, types or scrolls: what was read before is out of date.
    revision: AtomicU64,
}

#[derive(Default)]
struct Slot {
    started: Option<Instant>,
    seen: Option<Seen>,
}

struct Seen {
    /// The window as the list told it, before the read.
    win: WindowInfo,
    /// Read as a web page, with its address.
    page: bool,
    revision: u64,
    at: Instant,
    snap: WindowSnapshot,
}

impl Seen {
    fn old(&self) -> bool {
        self.at.elapsed() >= MAX_AGE
    }
}

impl Ahead {
    /// The user did something on the screen, or another request reads in the same session.
    pub(super) fn changed(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
    }

    /// Drops what was read.
    pub(super) async fn clear(&self) {
        self.slot.lock().await.seen = None;
    }

    /// What was read of `win`, if the window list and the user left it as it was. Whatever was
    /// read is gone afterwards.
    pub(crate) async fn take(&self, win: &WindowInfo, page: bool) -> Option<WindowSnapshot> {
        let seen = self.slot.lock().await.seen.take()?;
        let current = seen.win == *win
            && seen.page == page
            && seen.revision == self.revision.load(Ordering::SeqCst)
            && !seen.old();
        current.then_some(seen.snap)
    }

    /// Reads the window a request would start in, unless one was read a moment ago.
    async fn look(&self, driver: Arc<dyn Driver>, cfg: &PilotConfig, tracer: &Tracer) {
        {
            let Ok(mut slot) = self.slot.try_lock() else {
                return;
            };
            if slot.started.is_some_and(|t| t.elapsed() < AGAIN) {
                return;
            }
            slot.started = Some(Instant::now());
            slot.seen = None;
            let revision = self.revision.load(Ordering::SeqCst);
            let span = tracer.start(names::SPEECH_LOOK);
            let Ok(windows) = driver.list_windows().await else {
                return;
            };
            // With a private window in front, the ones behind it wait for the request too.
            if blackout_focus(&windows, cfg).is_some() {
                return;
            }
            let Some(win) = usable_start(&windows, cfg) else {
                return;
            };
            // Words said into a password field are refused, so its window is not needed.
            if driver.secure_focus(win.win).await == Some(true) {
                return;
            }
            let page = driver.opens_web(&win.bundle_id);
            let at = Instant::now();
            let session = session_of(AGENT);
            let Ok(snap) = read_window(driver.as_ref(), &session, win.win, page).await else {
                return;
            };
            span.attr("elements", json!(snap.elements.len())).end();
            let app = win.win;
            slot.seen = Some(Seen {
                win,
                page,
                revision,
                at,
                snap,
            });
            drop(slot);
            // The driver keeps a menu read for a few seconds, so the first turn finds it there.
            if !page {
                let _ = driver.menu_commands(app).await;
            }
        }
        drop(driver);
        // Words that never became a request leave nothing of the window behind.
        sleep(MAX_AGE).await;
        self.slot.lock().await.seen.take_if(|seen| seen.old());
    }
}

async fn read_window(
    driver: &dyn Driver,
    session: &str,
    win: WindowRef,
    page: bool,
) -> Result<WindowSnapshot, DriverError> {
    if page {
        driver.page_snapshot(session, win).await
    } else {
        driver.snapshot(session, win).await
    }
}

impl Controller {
    /// The user speaks to Wingsuit and nothing runs: reads ahead in the background.
    pub(super) fn look_ahead(&self) {
        if self.cfg.listen_mode == ListenMode::Always || self.agents_busy() {
            return;
        }
        let ahead = self.shared.ahead.clone();
        let driver = self.shared.driver.clone();
        let tracer = self.shared.tracer.clone();
        let cfg = self.cfg.clone();
        tokio::spawn(async move { ahead.look(driver, &cfg, &tracer).await });
    }
}
