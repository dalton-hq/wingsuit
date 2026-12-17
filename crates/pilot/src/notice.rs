//! A sentence that has to stay readable. The screen-consent notice is one bar among many: a
//! step's line or the rest bar would replace it within milliseconds. This sits between the
//! pilot and the shell and holds those back for a moment. Anything the user must see (a
//! question, a countdown, their own words) takes the bar at once.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::{Instant, sleep_until};
use wingsuit_proto::messages::{BarKind, BarState, CoreMsg};

use crate::copy;
use crate::ui::UiOut;

/// How long the sentence stays up against step lines and the rest bar.
pub const NOTICE_HOLD: Duration = Duration::from_secs(4);

pub struct NoticeUi {
    out: Arc<dyn UiOut>,
    until: Mutex<Option<Instant>>,
    /// Bars taken so far: a rest bar held back is dropped when a later one came.
    bars: Arc<AtomicU64>,
}

impl NoticeUi {
    pub fn new(out: Arc<dyn UiOut>) -> Self {
        Self {
            out,
            until: Mutex::default(),
            bars: Arc::default(),
        }
    }

    /// The bar to show now, if any.
    fn pass(&self, bar: &BarState) -> bool {
        let n = self.bars.fetch_add(1, Ordering::SeqCst) + 1;
        let mut until = self.until.lock().unwrap_or_else(|e| e.into_inner());
        if bar.text == copy::SCREEN_CONSENT {
            *until = Some(Instant::now() + NOTICE_HOLD);
            return true;
        }
        let Some(end) = until.filter(|end| Instant::now() < *end) else {
            return true;
        };
        match bar.kind {
            BarKind::Acting | BarKind::Thinking | BarKind::Agents => false,
            BarKind::Idle => {
                let (out, bars, rest) = (self.out.clone(), self.bars.clone(), bar.clone());
                tokio::spawn(async move {
                    sleep_until(end).await;
                    if bars.load(Ordering::SeqCst) == n {
                        out.send(CoreMsg::Bar(rest));
                    }
                });
                false
            }
            BarKind::Listening | BarKind::Waiting | BarKind::Confirm | BarKind::Paused => {
                *until = None;
                true
            }
        }
    }
}

impl UiOut for NoticeUi {
    fn review_epoch(&self) -> Option<u64> {
        self.out.review_epoch()
    }

    fn send(&self, msg: CoreMsg) {
        if let CoreMsg::Bar(bar) = &msg
            && !self.pass(bar)
        {
            return;
        }
        self.out.send(msg);
    }
}
