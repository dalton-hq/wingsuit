//! What the turn after a batch is shown of it: the window as the batch left it, with a ring where its last click landed.

use wingsuit_proto::screen::{Rect, WindowInfo, WindowRef};

use super::{Act, Observed, Picture, StepOutcome, Verb, element};

/// What the planner reads beside a picture with a ring.
const RING_NOTE: &str = "The pink ring in the image marks where your last click landed. It is not part of the window.\n";

/// What one batch left behind for the next turn.
#[derive(Default)]
pub(super) struct Aftermath {
    /// A step changed what is on screen in a way its own text may not tell in full.
    pub(super) changed: bool,
    /// Where the last click landed, while nothing after it moved the view.
    landed: Option<Landed>,
}

/// A click's point, bound to the window as it stood.
struct Landed {
    /// The window that was clicked.
    win: WindowRef,
    /// Its frame then, in screen points.
    frame: Rect,
    /// The click, in screen points.
    at: (f64, f64),
}

impl Aftermath {
    /// Notes a step that succeeded: `delivered` is its receipt, `was` the window it began in, `win` the one the run is in now, and `picture` the one it was planned on.
    pub(super) fn note(
        &mut self,
        act: &Act,
        obs: &Observed,
        picture: Option<Picture>,
        delivered: Option<&StepOutcome>,
        was: WindowRef,
        win: &WindowInfo,
    ) {
        // These touch nothing, so the last step's result still stands.
        if matches!(
            act.verb,
            Verb::Wait | Verb::Look | Verb::Find | Verb::Think | Verb::File
        ) {
            return;
        }
        let moved = win.win != was;
        // Text that was read back needs no picture.
        let shows = !matches!(act.verb, Verb::Type | Verb::Set)
            && matches!(delivered, Some(StepOutcome::Done { changed: true, .. }));
        self.changed |= moved || shows;
        let point = match (act.verb, act.n.and_then(|n| element(obs, n)), act.at) {
            (Verb::Click, Some(el), _) => Some(el.frame.center()),
            (Verb::Click, None, Some(at)) => picture.and_then(|p| p.point(at)),
            _ => None,
        };
        self.landed = point.filter(|_| !moved).map(|at| Landed {
            win: win.win,
            frame: win.frame,
            at,
        });
    }

    /// The turn's picture with a ring where the last click landed, and a line in `text` that says so.
    /// The picture comes back as it was when there is no such click, or the window moved since.
    pub(super) fn ringed(
        &self,
        win: &WindowInfo,
        image: Option<(Vec<u8>, Picture)>,
        text: &mut String,
    ) -> Option<(Vec<u8>, Picture)> {
        let (png, picture) = image?;
        let ringed = self
            .landed
            .as_ref()
            .filter(|landed| landed.win == win.win && landed.frame == win.frame)
            .and_then(|landed| {
                let (x, y) = landed.at;
                picture.label_center(Rect {
                    x,
                    y,
                    ..Rect::default()
                })
            })
            .and_then(|at| crate::vision::ring(&png, at));
        if ringed.is_some() {
            text.push_str(RING_NOTE);
        }
        Some((ringed.unwrap_or(png), picture))
    }
}
