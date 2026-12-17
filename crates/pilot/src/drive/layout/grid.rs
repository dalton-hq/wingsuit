//! Local geometry only. An empty drawn slot often has no Accessibility node.
//! Never expose pixels, new click targets or an outcome from these measurements.

use super::*;

// Find regular horizontal runs of flat interiors separated by strokes,
// then require vertically aligned rows with approximately the same pitch.
// Work only inside the bounded part of the verified window. Reject noise,
// decorative stripes, narrow text strokes and ambiguous patterns.
#[derive(Debug, Clone, Copy)]
struct Row {
    left: usize,
    pitch: usize,
    width: usize,
    count: usize,
    top: usize,
    bottom: usize,
}

impl Row {
    fn matches(&self, other: &Self, tolerance: usize) -> bool {
        self.left.abs_diff(other.left) <= tolerance
            && self.pitch.abs_diff(other.pitch) <= tolerance
            && self.width.abs_diff(other.width) <= tolerance
            && self.count == other.count
    }
}

impl Image {
    pub(in crate::drive) fn blank_pattern(&self, area: Rect) -> Option<(usize, usize)> {
        let sx = self.w as f64 / self.win.w;
        let sy = self.h as f64 / self.win.h;
        if !(0.9..=3.0).contains(&sx)
            || (sx / sy - 1.).abs() > 0.02
            || self.rgba.len() != 4 * self.w * self.h
        {
            return None;
        }
        let x0 = ((area.x - self.win.x) * sx).ceil() as usize;
        let x1 = (((area.x + area.w - self.win.x) * sx).floor() as usize).min(self.w);
        let y0 = ((area.y - self.win.y) * sy).ceil() as usize;
        let y1 = (((area.y + area.h - self.win.y) * sy).floor() as usize).min(self.h);
        let min = (13. * sx) as usize;
        let max = (124. * sx) as usize;
        if x1.saturating_sub(x0) < 3 * min || y1.saturating_sub(y0) < 2 * min {
            return None;
        }
        let stride = (2. * sy).round() as usize;
        let tol = (2. * sx).ceil() as usize;
        let data = self.rgba.as_chunks::<4>().0;
        let visible_edge = |a: &[u8; 4], b: &[u8; 4]| {
            a[3] == 255 && b[3] == 255 && (0..3).any(|i| a[i].abs_diff(b[i]) >= 16)
        };
        let mut rows = Vec::<Row>::new();
        let mut spans = Vec::<(usize, usize)>::new();
        for y in (y0..y1).step_by(stride) {
            let line = &data[y * self.w..(y + 1) * self.w];
            spans.clear();
            let mut start = x0;
            for end in x0 + 1..x1 {
                if line[end] == line[start] {
                    continue;
                }
                if start > x0
                    && (min..=max).contains(&(end - start))
                    && visible_edge(&line[start - 1], &line[start])
                    && visible_edge(&line[start], &line[end])
                {
                    spans.push((start, end - start));
                }
                start = end;
            }
            let mut i = 0;
            while i + 2 < spans.len() {
                let (left, width) = spans[i];
                let pitch = spans[i + 1].0 - left;
                if pitch > width * 3 / 2 || pitch <= width {
                    i += 1;
                    continue;
                }
                let mut count = 1;
                while let Some(&(x, w)) = spans.get(i + count) {
                    if w.abs_diff(width) > tol || x.abs_diff(spans[i + count - 1].0 + pitch) > tol {
                        break;
                    }
                    count += 1;
                }
                if count >= 3 {
                    let r = Row {
                        left,
                        pitch,
                        width,
                        count,
                        top: y,
                        bottom: y,
                    };
                    if let Some(last) = rows
                        .iter_mut()
                        .rev()
                        .take(8)
                        .find(|a| y - a.bottom == stride && a.matches(&r, tol))
                    {
                        last.bottom = y;
                    } else {
                        rows.push(r);
                        if rows.len() > 128 {
                            return None;
                        }
                    }
                }
                i += count;
            }
        }
        rows.retain(|r| (r.width / 2..=r.width * 2).contains(&(r.bottom - r.top + stride)));
        let mut best = None;
        let mut ambiguous = false;
        for (i, row) in rows.iter().enumerate() {
            let mut prev = row;
            let mut height = 1;
            for next in &rows[i + 1..] {
                if !row.matches(next, tol) || next.top <= prev.bottom {
                    continue;
                }
                if next.top - prev.bottom > row.width / 2 + 2 * stride {
                    break;
                }
                if (prev.bottom - prev.top).abs_diff(next.bottom - next.top) > tol + 2 * stride {
                    break;
                }
                height += 1;
                prev = next;
            }
            if height < 2 {
                continue;
            }
            match best {
                Some((_, h)) if h > height => (),
                Some((_, h)) if h == height => ambiguous = true,
                _ => {
                    best = Some((row.count, height));
                    ambiguous = false;
                }
            }
        }
        best.filter(|_| !ambiguous)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(scale: usize, cols: usize, rows: usize, ink: u8, fill: u8) -> Image {
        let w = 480 * scale;
        let h = 420 * scale;
        let mut rgba = [fill, fill, fill, 255].repeat(w * h);
        for y in 0..rows {
            for x in 0..cols {
                let (u, v) = ((48 + 50 * x) * scale, (56 + 54 * y) * scale);
                let l = 46 * scale;
                for b in 0..l {
                    for a in 0..l {
                        if a == 0 || b == 0 || a == l - 1 || b == l - 1 {
                            let i = 4 * ((v + b) * w + u + a);
                            rgba[i..i + 3].fill(ink);
                        }
                    }
                }
            }
        }
        Image {
            rgba,
            w,
            h,
            win: Rect {
                x: 1700.,
                y: -160.,
                w: 480.,
                h: 420.,
            },
        }
    }

    #[test]
    fn blank_cells_work_in_light_dark_and_shifted_windows_at_both_scales() {
        for (scale, cols, rows, line, bg) in [
            (1, 3, 3, 76, 16),
            (2, 7, 4, 20, 255),
            (1, 4, 2, 16, 45),
            (2, 6, 5, 144, 179),
        ] {
            let im = image(scale, cols, rows, line, bg);
            assert_eq!(im.blank_pattern(im.win), Some((cols, rows)));
        }
    }
    #[test]
    fn unrelated_decorations_arent_an_input_grid() {
        for (cols, rows, ink) in [(0, 0, 22), (1, 1, 22), (6, 1, 22), (1, 4, 22), (4, 3, 252)] {
            let im = image(1, cols, rows, ink, 255);
            assert!(im.blank_pattern(im.win).is_none());
        }
        let im = image(2, 4, 3, 18, 255);
        let mut r = im.win;
        r.h = 95.;
        assert!(im.blank_pattern(r).is_none());
        r.h = 420.;
        r.x -= 900.;
        assert!(im.blank_pattern(r).is_none());
    }
}

#[cfg(test)]
#[test]
#[ignore = "local geometry check on a developer-supplied screenshot"]
fn measure_local_empty_cells() {
    let file = std::env::var("WINGSUIT_GEOMETRY_FIXTURE").unwrap();
    let bounds: Vec<f64> = std::env::var("WINGSUIT_GEOMETRY_BOUNDS")
        .unwrap()
        .split(',')
        .map(|s| s.parse().unwrap())
        .collect();
    let [w, h, x, y, width, height] = bounds[..] else {
        panic!("expected window size and scan bounds")
    };
    let im = Image::read(&std::fs::read(file).unwrap(), Rect { x: 0., y: 0., w, h }).unwrap();
    let observed = im.blank_pattern(Rect {
        x,
        y,
        w: width,
        h: height,
    });
    println!("Detected {observed:?}");
    assert!(observed.is_some());
}
