//! Finds the spots of a planned click again after the person scrolled, by the pixels around them.
//! Anything but one clear match means a new look.
use super::{Observed, Picture, TurnAnswer, Verb, observation};

/// How much around a spot is compared, in points: wide enough to tell one row or cell from another.
const WIDE: f64 = 160.0;
const TALL: f64 = 120.0;
/// The side of the squares compared one by one, in points, so one changed word is not averaged away.
const BLOCK: f64 = 8.0;
/// How far a square may differ on average, of 255 per colour: smoothing, never other text.
const ALIKE: usize = 6;
/// Matches this many pixels apart are the same place.
const SAME: i64 = 2;

/// Whether the plan is only plain clicks at spots in the picture, none marked as risky.
pub(super) fn spots(plan: &TurnAnswer) -> bool {
    observation::only_acts(plan)
        && plan.risky.is_empty()
        && plan.actions.iter().all(|act| {
            act.verb == Verb::Click && act.at.is_some() && act.n.is_none() && act.how.is_none()
        })
}

/// How far the plan's spots moved between two reads of the window, in the pixels of `picture`.
pub(super) fn shift(
    plan: &TurnAnswer,
    shown: &Observed,
    now: &Observed,
    picture: Option<Picture>,
) -> Option<(f64, f64)> {
    if !spots(plan) || !observation::same_view(shown, now) {
        return None;
    }
    let picture = picture?;
    let (before, after) = (shown.screen_read.as_ref()?, now.screen_read.as_ref()?);
    // A moved or resized window is looked at again.
    if before.area != picture.area || after.area != picture.area {
        return None;
    }
    let at: Vec<_> = plan.actions.iter().filter_map(|act| act.at).collect();
    moved(&before.png, &after.png, picture, &at)
}

/// Puts the plan's clicks where their targets are now.
pub(super) fn follow(plan: &mut TurnAnswer, (dx, dy): (f64, f64)) {
    for act in &mut plan.actions {
        act.at = act.at.map(|[x, y]| [x + dx, y + dy]);
    }
}

/// How far everything at the spots `at` moved between two captures of one area.
fn moved(before: &[u8], after: &[u8], picture: Picture, at: &[[f64; 2]]) -> Option<(f64, f64)> {
    // The wheel turned and nothing on screen changed.
    if before == after {
        return Some((0.0, 0.0));
    }
    let (old, new) = (Pixels::read(before)?, Pixels::read(after)?);
    if (old.w, old.h) != (new.w, new.h) {
        return None;
    }
    // Capture pixels for one picture pixel.
    let sx = old.w as f64 / f64::from(picture.size.0);
    let sy = old.h as f64 / f64::from(picture.size.1);
    // Capture pixels for one screen point.
    let scale = old.w as f64 / picture.area.w;
    let mut found: Option<(i64, i64)> = None;
    for &[x, y] in at {
        // A spot outside the picture shows nothing to find.
        picture.point([x, y])?;
        let patch = old.around(x * sx, y * sy, scale)?;
        // A second place that looks the same makes any match a guess.
        old.find(&old, &patch)?;
        let by = old.find(&new, &patch)?;
        // A scroll moves every spot alike.
        if found.is_some_and(|first| !near(first, by)) {
            return None;
        }
        found.get_or_insert(by);
    }
    // A control that stays while other content changes may act on something else now.
    let (dx, dy) = found.filter(|by| !near(*by, (0, 0)))?;
    Some((dx as f64 / sx, dy as f64 / sy))
}

fn near(a: (i64, i64), b: (i64, i64)) -> bool {
    (a.0 - b.0).abs() <= SAME && (a.1 - b.1).abs() <= SAME
}

/// The pixels compared for one spot, in capture pixels.
struct Patch {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    /// The side of one compared square.
    block: usize,
}

/// A decoded capture.
struct Pixels {
    /// Four bytes a pixel, row by row.
    rgba: Vec<u8>,
    w: usize,
    h: usize,
}

impl Pixels {
    fn read(png: &[u8]) -> Option<Self> {
        let (w, h) = crate::vision::png_size(png)?;
        Some(Self {
            rgba: crate::vision::decode_rgba(png)?,
            w: w as usize,
            h: h as usize,
        })
    }

    /// The patch around a spot, kept inside the capture. `None` when the capture is smaller.
    fn around(&self, x: f64, y: f64, scale: f64) -> Option<Patch> {
        let (w, h) = ((WIDE * scale) as usize, (TALL * scale) as usize);
        let start = |at: f64, size: usize, room: usize| {
            let first = (at as usize).saturating_sub(size / 2);
            Some(first.min(room.checked_sub(size)?))
        };
        Some(Patch {
            x: start(x, w, self.w)?,
            y: start(y, h, self.h)?,
            w,
            h,
            block: ((BLOCK * scale) as usize).max(1),
        })
    }

    /// How far `patch` of this capture moved in `other`, straight up, down or sideways as a scroll goes.
    /// `None` when it is nowhere, or in more than one place.
    fn find(&self, other: &Self, patch: &Patch) -> Option<(i64, i64)> {
        let down = (0..=self.h - patch.h).map(|y| (patch.x, y));
        let across = (0..=self.w - patch.w).map(|x| (x, patch.y));
        let mut found = None;
        for to in down.chain(across) {
            if !self.alike(other, patch, to) {
                continue;
            }
            let by = (to.0 as i64 - patch.x as i64, to.1 as i64 - patch.y as i64);
            match found {
                None => found = Some(by),
                Some(first) if near(first, by) => {}
                Some(_) => return None,
            }
        }
        found
    }

    /// Whether every square of `patch` looks the same in `other` with its corner at `to`.
    fn alike(&self, other: &Self, patch: &Patch, to: (usize, usize)) -> bool {
        (0..patch.h).step_by(patch.block).all(|top| {
            (0..patch.w).step_by(patch.block).all(|left| {
                let wide = patch.block.min(patch.w - left);
                let tall = patch.block.min(patch.h - top);
                let mut apart = 0;
                for row in top..top + tall {
                    let mine = self.row(patch.x + left, patch.y + row, wide);
                    let theirs = other.row(to.0 + left, to.1 + row, wide);
                    apart += mine
                        .iter()
                        .zip(theirs)
                        .map(|(a, b)| usize::from(a.abs_diff(*b)))
                        .sum::<usize>();
                }
                // Three colours a pixel; the fourth byte is always the same.
                apart <= ALIKE * 3 * wide * tall
            })
        })
    }

    /// `wide` pixels of a row, from `x`.
    fn row(&self, x: usize, y: usize, wide: usize) -> &[u8] {
        let start = (y * self.w + x) * 4;
        &self.rgba[start..start + wide * 4]
    }
}

/// A capture in greys that no two places share, unless `shade` repeats itself.
#[cfg(test)]
pub(super) fn capture(w: u32, h: u32, shade: impl Fn(u32, u32) -> (u32, u32)) -> Vec<u8> {
    let mut rgba = Vec::new();
    for y in 0..h {
        for x in 0..w {
            // Which 4 × 4 square of the drawn content shows here.
            let (cx, cy) = shade(x, y);
            let mixed = (cx / 4).wrapping_mul(73_856_093) ^ (cy / 4).wrapping_mul(19_349_663);
            let grey = (mixed.wrapping_mul(2_654_435_761) >> 24) as u8;
            rgba.extend([grey, grey, grey, 255]);
        }
    }
    crate::vision::encode_rgba(&rgba, w, h).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_proto::screen::Rect;

    /// How far the spots moved between two captures of 240 × 240 points, in a picture half that size.
    fn by(before: &[u8], after: &[u8], at: &[[f64; 2]]) -> Option<(f64, f64)> {
        let area = Rect {
            x: 50.0,
            y: 20.0,
            w: 240.0,
            h: 240.0,
        };
        let size = (120, 120);
        moved(before, after, Picture { area, size }, at)
    }

    #[test]
    fn spots_are_found_again_where_a_scroll_took_them() {
        let was = capture(240, 240, |x, y| (x, y));
        let up = capture(240, 240, |x, y| (x, y + 40));
        let left = capture(240, 240, |x, y| (x + 20, y));
        let spots = [[60.0, 60.0], [66.0, 70.0]];
        assert_eq!(by(&was, &up, &spots), Some((0.0, -20.0)));
        assert_eq!(by(&was, &left, &spots), Some((-10.0, 0.0)));
        assert_eq!(by(&was, &was, &spots), Some((0.0, 0.0)));
    }

    #[test]
    fn a_spot_without_one_clear_match_is_looked_for_again() {
        let was = capture(240, 240, |x, y| (x, y));
        let middle = [[60.0, 60.0]];
        let gone = capture(240, 240, |x, y| (x, y + 100));
        assert_eq!(by(&was, &gone, &middle), None, "scrolled out");
        // The toolbar changed and the content did not move.
        let other = capture(240, 240, |x, y| (x, if y < 20 { y + 400 } else { y }));
        assert_eq!(by(&was, &other, &middle), None, "stayed");
        let rows = capture(240, 240, |x, y| (x, y % 40));
        let scrolled = capture(240, 240, |x, y| (x, (y + 12) % 40));
        assert_eq!(by(&rows, &scrolled, &middle), None, "rows all alike");
        let blank = capture(240, 240, |_, _| (0, 0));
        let below = capture(240, 240, |_, y| (0, if y < 200 { 0 } else { 40 }));
        assert_eq!(by(&blank, &below, &middle), None, "nothing to tell it by");
        assert_eq!(by(&was, &gone, &[[60.0, 130.0]]), None, "outside");
        assert_eq!(by(&was, b"not a picture", &middle), None);
    }

    #[test]
    fn spots_that_moved_apart_are_looked_for_again() {
        // Two panes side by side, and only the left one scrolls.
        let was = capture(480, 240, |x, y| (x, y));
        let one = capture(480, 240, |x, y| (x, if x < 240 { y + 40 } else { y }));
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: 480.0,
            h: 240.0,
        };
        let size = (480, 240);
        let both = [[120.0, 120.0], [360.0, 120.0]];
        let picture = Picture { area, size };
        assert_eq!(moved(&was, &one, picture, &both[..1]), Some((0.0, -40.0)));
        assert_eq!(moved(&was, &one, picture, &both), None);
    }
}
