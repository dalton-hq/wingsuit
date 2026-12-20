//! Ordering checks for an explicitly requested visible window.
use super::*;
use std::collections::HashSet;
use wingsuit_proto::screen::WindowRef;

#[repr(C)]
#[derive(Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGWindowBounds: CFTypeRef;
    static kCGWindowAlpha: CFTypeRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: CFTypeRef, rect: *mut CGRect) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CFTypeRef;
}

#[derive(Clone, Copy)]
struct Layer {
    win: WindowRef,
    frame: Rect,
    level: i64,
    alpha: f64,
}

/// WindowServer reports one global order across all displays. Only visible,
/// overlapping normal windows above this exact window obscure it.
fn exposed(rows: &[Layer], target: WindowRef) -> Option<bool> {
    let normal = |w: &Layer| w.level == 0 && w.alpha > 0. && w.frame.w > 0. && w.frame.h > 0.;
    let mut matching = rows.iter().enumerate().filter(|(_, w)| w.win == target);
    let (index, requested) = matching.next()?;
    if matching.next().is_some() || !normal(requested) {
        return None;
    }
    Some(
        !rows[..index]
            .iter()
            .any(|w| normal(w) && w.frame.intersects(&requested.frame)),
    )
}

/// The windows nobody can see though WindowServer orders them on screen: fully transparent,
/// or without area. Apps keep such helpers in front of their real window: Dia's 0x0 one, the
/// title-bar strip of an app in full screen.
fn unseen(rows: &[Layer]) -> HashSet<WindowRef> {
    rows.iter()
        .filter(|w| w.alpha <= 0. || w.frame.w <= 0. || w.frame.h <= 0.)
        .map(|w| w.win)
        .collect()
}

/// [`unseen`] among the windows on screen now. `None` when WindowServer's list is unreadable.
pub(super) fn invisible() -> Option<HashSet<WindowRef>> {
    stack().map(|rows| unseen(&rows))
}

fn selected(id: u32, main: Option<bool>, app_main: Option<u32>, focus: Option<u32>) -> bool {
    (main == Some(true) || app_main == Some(id))
        && main != Some(false)
        && app_main.is_none_or(|n| n == id)
        && focus.is_none_or(|n| n == id)
}

/// Where the app `pid` has menus open on screen, front to back.
pub(super) fn open_menus(pid: i32) -> Vec<Rect> {
    /// `kCGPopUpMenuWindowLevel`.
    const POP_UP_MENU: i64 = 101;
    rows_at(POP_UP_MENU)
        .unwrap_or_default()
        .into_iter()
        .filter(|row| row.win.pid == pid && row.frame.w > 0. && row.frame.h > 0.)
        .map(|row| row.frame)
        .collect()
}

/// The normal windows of app `pid`, on screen or not.
pub(super) fn ids_of(pid: i32) -> Option<HashSet<u32>> {
    const ALL: u32 = 0;
    let mut ids = HashSet::new();
    // SAFETY: as in `rows_at`.
    unsafe {
        let rows = Cf::owned(CGWindowListCopyWindowInfo(ALL, 0))?;
        for row in array_items(rows.0) {
            if CFGetTypeID(row.0) != CFDictionaryGetTypeID() {
                return None;
            }
            let number = |key| borrowed_i64(CFDictionaryGetValue(row.0, key));
            if number(kCGWindowOwnerPID) == Some(i64::from(pid))
                && number(kCGWindowLayer) == Some(0)
                && let Some(id) = number(kCGWindowNumber).and_then(|n| u32::try_from(n).ok())
            {
                ids.insert(id);
            }
        }
    }
    Some(ids)
}

/// The normal windows on screen, front to back.
fn stack() -> Option<Vec<Layer>> {
    rows_at(0)
}

/// The windows on screen at level `wanted`, front to back. No titles, contents or screenshots
/// from other applications.
fn rows_at(wanted: i64) -> Option<Vec<Layer>> {
    const ON_SCREEN_EXCLUDING_DESKTOP: u32 = 1 | (1 << 4);
    let mut stack = Vec::new();
    // SAFETY: hold each copied dictionary for the lifetime of all borrowed
    // values. Check the argument types before calling the numeric/rect APIs.
    unsafe {
        let rows = Cf::owned(CGWindowListCopyWindowInfo(ON_SCREEN_EXCLUDING_DESKTOP, 0))?;
        for row in array_items(rows.0) {
            if CFGetTypeID(row.0) != CFDictionaryGetTypeID() {
                return None;
            }
            let get = |key| CFDictionaryGetValue(row.0, key);
            let level = borrowed_i64(get(kCGWindowLayer))?;
            if level != wanted {
                continue;
            }
            let bounds = get(kCGWindowBounds);
            let opacity = get(kCGWindowAlpha);
            let mut rect = CGRect::default();
            let mut alpha: f64 = 0.;
            if bounds.is_null()
                || CFGetTypeID(bounds) != CFDictionaryGetTypeID()
                || !CGRectMakeWithDictionaryRepresentation(bounds, &mut rect)
                || opacity.is_null()
                || CFGetTypeID(opacity) != CFNumberGetTypeID()
                || !CFNumberGetValue(opacity, NUMBER_DOUBLE, (&raw mut alpha).cast())
            {
                return None;
            }
            stack.push(Layer {
                win: WindowRef {
                    pid: borrowed_i64(get(kCGWindowOwnerPID))?.try_into().ok()?,
                    window_id: borrowed_i64(get(kCGWindowNumber))?.try_into().ok()?,
                },
                frame: Rect {
                    x: rect.origin.x,
                    y: rect.origin.y,
                    w: rect.size.w,
                    h: rect.size.h,
                },
                level,
                alpha,
            });
        }
    }
    Some(stack)
}

fn missing() -> DriverError {
    DriverError::NotFound("requested visible window".into())
}

// AX's message timeout bounds a single RPC. WindowServer can finish
// presenting the window several frames after that RPC has returned.
const PRESENTATION: Duration = Duration::from_millis(750);
const FRAME: Duration = Duration::from_millis(16);

fn settle_left(wait: Duration, elapsed: Duration, unavailable: bool) -> Duration {
    let limit = if unavailable { PRESENTATION } else { wait };
    limit.saturating_sub(elapsed)
}

pub(super) fn visible(target: WindowRef, wait: Duration) -> Result<bool, DriverError> {
    let started = Instant::now();
    poll_order(
        target,
        || true,
        stack,
        |_| wait.saturating_sub(started.elapsed()),
        std::thread::sleep,
    )
}

/// Only an unavailable stack can be transient. If a readable stack loses
/// the exact window, the old request is stale, even during presentation.
fn poll_order(
    target: WindowRef,
    current: impl Fn() -> bool,
    mut read: impl FnMut() -> Option<Vec<Layer>>,
    mut remaining: impl FnMut(bool) -> Duration,
    mut sleep: impl FnMut(Duration),
) -> Result<bool, DriverError> {
    let mut unavailable = false;
    loop {
        if !current() {
            return Err(missing());
        }
        let rows = read();
        if !current() {
            return Err(missing());
        }
        if let Some(rows) = rows {
            if exposed(&rows, target).ok_or_else(missing)? {
                return Ok(true);
            }
        } else {
            // An interrupted observation may only confirm presentation.
            // It cannot authorize a subsequent change of window order.
            unavailable = true;
        }
        let left = remaining(unavailable);
        if left.is_zero() {
            return (!unavailable).then_some(false).ok_or_else(missing);
        }
        sleep(FRAME.min(left));
    }
}

fn enable(el: &Cf, name: &str) -> Result<(), DriverError> {
    let key = Cf::string(name);
    // SAFETY: the AX element and attribute are live, and the boolean is a CF constant.
    let code = unsafe { AXUIElementSetAttributeValue(el.0, key.0, kCFBooleanTrue) };
    if code == AX_SUCCESS {
        Ok(())
    } else {
        Err(ax_error(code, name))
    }
}

pub(super) fn show(
    app: &Cf,
    window: &Cf,
    target: WindowRef,
    timeout: Duration,
    unchanged: impl Fn() -> bool,
    current: impl Fn() -> bool,
) -> Result<(), DriverError> {
    let verify = || {
        (current() && unchanged() && current())
            .then_some(())
            .ok_or_else(missing)
    };
    // A stack query or an AX read can block. Consult the cheap cancellation
    // guard again just before dispatching each operation.
    let active = || current().then_some(()).ok_or_else(missing);
    verify()?;
    if visible(target, Duration::ZERO)? {
        return active();
    }
    let main = || {
        active()?;
        attr(window, "AXMain")?
            .map(|flag| borrowed_bool(flag.0).ok_or_else(missing))
            .transpose()
    };
    let id = |key| {
        active()?;
        attr(app, key)?
            .map(|el| {
                set_timeout(&el, timeout);
                window_id(&el).ok_or_else(missing)
            })
            .transpose()
    };
    let selected_target = || {
        selected(
            target.window_id,
            main()?,
            id("AXMainWindow")?,
            id("AXFocusedWindow")?,
        )
        .then_some(())
        .ok_or_else(missing)
    };
    let settle = |wait: Duration| {
        let started = Instant::now();
        poll_order(
            target,
            &current,
            stack,
            |unavailable| settle_left(wait, started.elapsed(), unavailable),
            std::thread::sleep,
        )
    };
    // A timed-out operation may already have landed. Only verify the
    // selected, unchanged window in that case. Never issue another action.
    let finish = || {
        if !settle(PRESENTATION)? {
            return Err(missing());
        }
        selected_target()?;
        verify()
    };
    active()?;
    let raise = Cf::string("AXRaise");
    // SAFETY: both references are owned through this synchronous call.
    let code = unsafe { AXUIElementPerformAction(window.0, raise.0) };
    if code == AX_ERROR_CANNOT_COMPLETE {
        return finish();
    }
    if code != AX_SUCCESS {
        return Err(ax_error(code, "AXRaise"));
    }
    if settle(timeout.min(Duration::from_millis(35)))? {
        return verify();
    }

    // AXRaise may reorder only the inactive app's own windows. Only the
    // selected main window can safely be presented by activating its owner.
    verify()?;
    if main()? == Some(false) {
        if settle(Duration::ZERO)? {
            return verify();
        }
        active()?;
        match enable(window, "AXMain") {
            Ok(()) => (),
            Err(DriverError::Timeout) => return finish(),
            Err(error) => return Err(error),
        }
        if settle(Duration::ZERO)? {
            return verify();
        }
    }
    selected_target()?;
    verify()?;
    if settle(Duration::ZERO)? {
        return verify();
    }
    active()?;
    match enable(app, "AXFrontmost") {
        Ok(()) | Err(DriverError::Timeout) => finish(),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const TARGET: Layer = Layer {
        win: WindowRef {
            pid: 80,
            window_id: 9,
        },
        frame: Rect {
            x: -900.,
            y: 100.,
            w: 900.,
            h: 600.,
        },
        level: 0,
        alpha: 1.,
    };

    const COVER: Layer = Layer {
        win: WindowRef {
            pid: 81,
            window_id: 10,
        },
        ..TARGET
    };

    #[test]
    fn a_transparent_or_empty_window_is_unseen() {
        let strip = Layer {
            win: WindowRef {
                pid: 80,
                window_id: 11,
            },
            alpha: 0.,
            ..TARGET
        };
        let helper = Layer {
            win: WindowRef {
                pid: 80,
                window_id: 12,
            },
            frame: Rect {
                w: 0.,
                h: 0.,
                ..TARGET.frame
            },
            ..TARGET
        };
        let faded = Layer {
            win: WindowRef {
                pid: 81,
                window_id: 13,
            },
            alpha: 0.4,
            ..COVER
        };
        assert_eq!(
            unseen(&[strip, TARGET, helper, COVER, faded]),
            HashSet::from([strip.win, helper.win])
        );
    }

    #[test]
    fn late_exposure_uses_the_presentation_budget_only_after_dispatch() {
        for interrupted in [false, true] {
            let elapsed = Cell::new(Duration::ZERO);
            let wait = if interrupted {
                Duration::from_millis(35)
            } else {
                PRESENTATION
            };
            let shown = poll_order(
                TARGET.win,
                || true,
                || match elapsed.get().as_millis() {
                    16..=176 if interrupted => None,
                    0..=319 => Some(vec![COVER, TARGET]),
                    _ => Some(vec![TARGET, COVER]),
                },
                |gap| settle_left(wait, elapsed.get(), gap),
                |delay| elapsed.set(elapsed.get() + delay),
            );
            assert_eq!(shown, Ok(true));
            assert_eq!(elapsed.get(), Duration::from_millis(320));
        }
        // The initial probe cannot start a raise on an unavailable stack.
        assert_eq!(
            poll_order(
                TARGET.win,
                || true,
                || None,
                |_| Duration::ZERO,
                |_| panic!()
            ),
            Err(missing())
        );
    }

    #[test]
    fn missing_stack_cannot_authorize_another_attempt_or_wait_forever() {
        for interrupted in [false, true] {
            let elapsed = Cell::new(Duration::ZERO);
            let result = poll_order(
                TARGET.win,
                || true,
                || (!interrupted || !elapsed.get().is_zero()).then(|| vec![COVER, TARGET]),
                |gap| settle_left(PRESENTATION, elapsed.get(), gap),
                |delay| elapsed.set(elapsed.get() + delay),
            );
            assert_eq!(elapsed.get(), PRESENTATION);
            assert_eq!(
                result,
                if interrupted {
                    Err(missing())
                } else {
                    Ok(false)
                }
            );
        }
    }

    #[test]
    fn disappearance_or_reuse_ends_presentation_before_any_later_match() {
        let reused = Layer {
            win: WindowRef {
                pid: 90,
                ..TARGET.win
            },
            ..TARGET
        };
        for stale in [vec![], vec![reused], vec![TARGET, TARGET]] {
            let mut samples = [vec![COVER, TARGET], stale, vec![TARGET]].into_iter();
            assert_eq!(
                poll_order(
                    TARGET.win,
                    || true,
                    || samples.next(),
                    |_| PRESENTATION,
                    |_| {}
                ),
                Err(missing())
            );
            assert_eq!(samples.len(), 1);
        }
    }

    #[test]
    fn cancellation_during_a_frame_or_a_blocking_read_vetoes_success() {
        for cancel_during_read in [false, true] {
            let active = Cell::new(true);
            let mut reads = 0;
            let result = poll_order(
                TARGET.win,
                || active.get(),
                || {
                    reads += 1;
                    if cancel_during_read {
                        active.set(false);
                        Some(vec![TARGET])
                    } else {
                        Some(vec![COVER, TARGET])
                    }
                },
                |_| PRESENTATION,
                |delay| {
                    assert_eq!(delay, FRAME);
                    active.set(false);
                },
            );
            assert_eq!(result, Err(missing()));
            assert_eq!(reads, 1);
        }
    }

    #[test]
    fn another_display_transparent_surfaces_and_panels_do_not_hide_the_target() {
        let other = Layer {
            win: WindowRef {
                pid: 88,
                window_id: 10,
            },
            ..TARGET
        };
        let second_display = Layer {
            frame: Rect {
                x: 0.,
                ..other.frame
            },
            ..other
        };
        let panel = Layer { level: 10, ..other };
        let invisible = Layer { alpha: 0., ..other };
        assert_eq!(
            exposed(&[second_display, panel, invisible, TARGET], TARGET.win),
            Some(true)
        );
        assert_eq!(exposed(&[TARGET, other], TARGET.win), Some(true));
    }

    #[test]
    fn another_app_or_sibling_covering_the_requested_window_requires_a_reveal() {
        for pid in [80, 88] {
            let cover = Layer {
                win: WindowRef { pid, window_id: 10 },
                frame: Rect {
                    x: -450.,
                    ..TARGET.frame
                },
                ..TARGET
            };
            assert_eq!(exposed(&[cover, TARGET], TARGET.win), Some(false));
        }
    }

    #[test]
    fn stale_hidden_ambiguous_and_reused_window_numbers_cannot_authorize_activation() {
        let old = TARGET.win;
        let replaced = Layer {
            win: WindowRef { pid: 90, ..old },
            ..TARGET
        };
        assert_eq!(exposed(&[], old), None);
        assert_eq!(exposed(&[replaced], old), None);
        assert_eq!(exposed(&[TARGET, TARGET], old), None);
        assert_eq!(
            exposed(
                &[Layer {
                    alpha: 0.,
                    ..TARGET
                }],
                old
            ),
            None
        );
        assert_eq!(
            exposed(
                &[Layer {
                    frame: Rect::default(),
                    ..TARGET
                }],
                old
            ),
            None
        );
    }

    #[test]
    fn an_app_can_only_activate_the_intended_main_window() {
        assert!(selected(9, Some(true), Some(9), Some(9)));
        assert!(selected(9, Some(true), None, None));
        assert!(selected(9, None, Some(9), None));
        assert!(!selected(9, Some(false), Some(9), None));
        assert!(!selected(9, Some(true), Some(10), Some(9)));
        assert!(!selected(9, Some(true), Some(9), Some(10)));
        assert!(!selected(9, None, None, Some(9)));
    }
}
