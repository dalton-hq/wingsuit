//! Read-only spatial context for a verified top-level document.

mod grid;

use crate::vision::{decode_rgba, png_size};
use wingsuit_proto::screen::{Element, Rect, WindowSnapshot};

/// Coordinates are centers in window points. Rows and cells are observations,
/// never control numbers. Keep repeated labels and stop at a complete cell.
#[cfg(test)]
pub(super) fn summary(snap: &WindowSnapshot, png: Option<&[u8]>, secrets: &[String]) -> String {
    let image = png.and_then(|bytes| Image::read(bytes, snap.info.frame));
    with_fills(snap, image.as_ref(), secrets, &mut Default::default())
}

/// Capture the controls' appearance in the same decode as the visible rows.
/// Associate samples with AX indices, never with page-supplied text.
pub(super) fn with_fills(
    snap: &WindowSnapshot,
    image: Option<&Image>,
    secrets: &[String],
    fills: &mut std::collections::HashMap<u32, String>,
) -> String {
    let win = snap.info.frame;
    if !snap.info.on_screen || win.w <= 0. || win.h <= 0. {
        return String::new();
    }
    let mut roots = snap
        .elements
        .iter()
        .filter(|e| e.role == "AXWebArea" && super::link::in_document(e));
    let viewport = roots.next().map_or(win, |e| e.frame);
    // Paths without a root index cannot disambiguate sibling documents.
    if roots.next().is_some() {
        return String::new();
    }
    // During a repaint some browsers expose both layers of the same
    // character. Preserve every distinct position, ancestry and value.
    // Never merge actionable elements or their driver tokens.
    let mut printed = std::collections::HashSet::new();
    let mut cells: Vec<_> = snap
        .elements
        .iter()
        .filter_map(|e| {
            let (x, y) = e.frame.center();
            if !(win.contains(x, y) && viewport.contains(x, y) && e.frame.w > 0. && e.frame.h > 0.)
            {
                return None;
            }
            let text = label(e, secrets)?;
            if e.role == "AXStaticText"
                && text.len() == 1
                && text.as_bytes()[0].is_ascii_alphanumeric()
                && !printed.insert((
                    e.path.as_str(),
                    e.label.as_str(),
                    e.value.as_deref(),
                    [e.frame.x, e.frame.y, e.frame.w, e.frame.h].map(f64::to_bits),
                ))
            {
                return None;
            }
            Some((e.frame, text, e.idx))
        })
        .collect();
    if cells.is_empty() {
        return String::new();
    }
    cells.sort_by(|a, b| a.0.center().1.total_cmp(&b.0.center().1));
    let mut rest = cells.as_mut_slice();
    let mut out = String::new();
    while let Some(&(first, _, _)) = rest.first() {
        let y = first.center().1;
        // Anchor the row to the first center so small offsets cannot chain into the next row.
        let count = rest
            .iter()
            .take_while(|(r, _, _)| r.center().1 - y <= (first.h.min(r.h) * 0.4).clamp(2., 12.))
            .count();
        let (row, tail) = rest.split_at_mut(count);
        rest = tail;
        row.sort_by(|a, b| a.0.center().0.total_cmp(&b.0.center().0));
        for (n, (rect, text, idx)) in row.iter().enumerate() {
            let prefix = if n > 0 {
                " | ".into()
            } else {
                format!(
                    "{}y={:.0} ",
                    if out.is_empty() { "" } else { "\n" },
                    y - win.y
                )
            };
            let color = image
                .and_then(|im| im.background(*rect))
                .unwrap_or_default();
            if !color.is_empty() {
                fills.insert(*idx, color.trim().to_owned());
            }
            let cell = format!("{prefix}x={:.0} {text:?}{color}", rect.center().0 - win.x);
            if out.len() + cell.len() > 3200 {
                return out;
            }
            out.push_str(&cell);
        }
    }
    out
}

fn label(e: &Element, secrets: &[String]) -> Option<String> {
    if !matches!(
        e.role.as_str(),
        "AXStaticText" | "AXHeading" | "AXButton" | "AXLink"
    ) || e.secure
        || !super::link::in_document(e)
        || e.path.split('/').any(|p| {
            matches!(
                p,
                "AXToolbar"
                    | "AXTextField"
                    | "AXSecureTextField"
                    | "AXTextArea"
                    | "AXSearchField"
                    | "AXComboBox"
            )
        })
    {
        return None;
    }
    let raw = if e.label.trim().is_empty() && e.role == "AXStaticText" {
        e.value.as_deref()?
    } else {
        &e.label
    };
    if raw.trim().is_empty() || wingsuit_proto::secret::names_secret(raw) {
        return None;
    }
    // Wrapping can split a phrase across lines. Check before shortening it.
    if !secrets.is_empty() {
        let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if secrets
            .iter()
            .any(|s| !s.is_empty() && (raw.contains(s) || line.contains(s)))
        {
            return None;
        }
    }
    Some(super::clip(raw, 48))
}

pub(super) struct Image {
    rgba: Vec<u8>,
    win: Rect,
    w: usize,
    h: usize,
}

impl Image {
    pub(super) fn read(png: &[u8], win: Rect) -> Option<Self> {
        let (w, h) = png_size(png)?;
        if u64::from(w) * u64::from(h) > 24_000_000
            || ((w as f64 / win.w) / (h as f64 / win.h) - 1.).abs() > 0.02
        {
            return None;
        }
        Some(Self {
            rgba: decode_rgba(png)?,
            win,
            w: w as usize,
            h: h as usize,
        })
    }

    /// Prefer repeated fill around the glyphs. Do not invent a color on
    /// a transparent, textured or changing background.
    fn background(&self, rect: Rect) -> Option<String> {
        let mut samples = Vec::with_capacity(25);
        for i in 0..5 {
            for j in 0..5 {
                let x = rect.x + (i as f64 + 0.5) * rect.w / 5.;
                let y = rect.y + (j as f64 + 0.5) * rect.h / 5.;
                if !self.win.contains(x, y) {
                    continue;
                }
                let col = ((x - self.win.x) / self.win.w * self.w as f64) as usize;
                let row = ((y - self.win.y) / self.win.h * self.h as f64) as usize;
                let offset = (row * self.w + col) * 4;
                if let [r, g, b, 255] = *self.rgba.get(offset..offset + 4)? {
                    samples.push([r, g, b]);
                }
            }
        }
        samples.sort_unstable();
        let fill = samples
            .chunk_by(|a, b| a == b)
            .max_by_key(|run| run.len())?;
        if fill.len() < 8 {
            return None;
        }
        let [r, g, b] = fill[0];
        Some(format!(" {}#{r:02x}{g:02x}{b:02x}", hue(fill[0])))
    }
}

/// Broad hue names for readability. Keep the actual RGB alongside the name.
fn hue(rgb: [u8; 3]) -> &'static str {
    let [r, g, b] = rgb.map(f64::from);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if max < 32. {
        return "dark";
    }
    // A cool gray has a measurable hue even when it reads as neutral.
    // Keep pale accent washes on a near-white surface distinguishable.
    let pale = min >= 224. && delta >= 12.;
    if delta < max * 0.20 && !pale {
        return if min >= 232. {
            "white"
        } else if min >= 208. {
            "light-gray"
        } else {
            "gray"
        };
    }
    let h = if max == r {
        (g - b) / delta
    } else if max == g {
        (b - r) / delta + 2.
    } else {
        (r - g) / delta + 4.
    };
    // Everyday color families occupy unequal parts of the hue wheel.
    // Keep each name a single token so readers can parse its RGB suffix.
    let (normal, light) = match (h * 60.).rem_euclid(360.) as u16 {
        16..=41 => ("orange", "pale-orange"),
        42..=79 => ("yellow", "pale-yellow"),
        80..=159 => ("green", "pale-green"),
        160..=174 => ("teal", "pale-teal"),
        175..=196 => ("cyan", "pale-cyan"),
        197..=254 => ("blue", "pale-blue"),
        255..=290 => ("violet", "pale-violet"),
        291..=319 => ("magenta", "pale-magenta"),
        320..=344 => ("pink", "pale-pink"),
        _ => ("red", "pale-red"),
    };
    if pale { light } else { normal }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef};

    fn snapshot() -> WindowSnapshot {
        let frame = Rect {
            x: 1300.,
            y: -60.,
            w: 96.,
            h: 48.,
        };
        let mut snap = WindowSnapshot {
            info: WindowInfo {
                win: WindowRef {
                    pid: 2,
                    window_id: 3,
                },
                app_name: String::new(),
                bundle_id: String::new(),
                title: String::new(),
                frame,
                on_screen: true,
                focused: false,
            },
            t_ns: 1,
            elements: Vec::new(),
        };
        for (x, y, label) in [(20., 34., "a\"b\nc"), (60., 9., "Ok"), (20., 11., "Ok")] {
            snap.elements.push(Element {
                idx: snap.elements.len() as u32,
                token: String::new(),
                role: "AXStaticText".into(),
                label: label.into(),
                value: None,
                frame: Rect {
                    x: frame.x + x - 6.,
                    y: frame.y + y - 7.,
                    w: 12.,
                    h: 14.,
                },
                enabled: true,
                focused: false,
                secure: false,
                path: "AXWindow/AXWebArea/AXStaticText".into(),
            });
        }
        snap
    }

    #[test]
    fn repeats_are_spatial_and_escaped_even_without_pixels() {
        let snap = snapshot();
        let text = "y=9 x=20 \"Ok\" | x=60 \"Ok\"\ny=34 x=20 \"a\\\"b c\"";
        assert_eq!(summary(&snap, None, &[]), text);
        assert_eq!(summary(&snap, Some(b"corrupt"), &[]), text);
    }

    #[test]
    fn two_paint_layers_are_one_visible_glyph_but_repeated_positions_stay_distinct() {
        let mut s = snapshot();
        s.elements.truncate(2);
        for e in &mut s.elements {
            e.label = "K".into();
        }
        let once = summary(&s, None, &[]);
        assert_eq!(once.matches("\"K\"").count(), 2);
        let mut clone = s.elements[1].clone();
        clone.idx = 800;
        clone.token = "painted-copy".into();
        s.elements.push(clone);
        assert_eq!(summary(&s, None, &[]), once);
        s.elements[2].label = "L".into();
        assert!(summary(&s, None, &[]).contains("\"L\""));
        s.elements[2].label = "K".into();
        s.elements[2].role = "AXButton".into();
        assert_eq!(summary(&s, None, &[]).matches("\"K\"").count(), 3);
    }

    #[test]
    fn fields_other_origins_and_secret_values_are_excluded() {
        let mut snap = snapshot();
        let mut source = snap.elements[0].clone();
        source.label = "private".into();
        for ancestor in ["AXToolbar", "AXWebArea", "AXTextField", "AXTextArea"] {
            let mut e = source.clone();
            e.path = format!("AXWindow/AXWebArea/{ancestor}/AXStaticText");
            snap.elements.push(e);
        }
        let mut field = source.clone();
        field.role = "AXTextField".into();
        snap.elements.push(field);
        source.secure = true;
        snap.elements.push(source);
        snap.elements[0].frame.x -= 200.;
        snap.elements[1].label = "Password".into();
        snap.elements[2].label = "prefix abc123".into();
        assert!(summary(&snap, None, &["abc123".into()]).is_empty());
        snap.info.on_screen = false;
        assert!(summary(&snap, None, &[]).is_empty());
    }

    #[test]
    fn never_mix_separate_documents_or_include_text_outside_the_viewport() {
        let mut snap = snapshot();
        let mut document = snap.elements[0].clone();
        document.role = "AXWebArea".into();
        document.path = "AXWindow/AXWebArea".into();
        document.frame = Rect {
            h: 24.,
            ..snap.info.frame
        };
        snap.elements.push(document.clone());
        assert_eq!(summary(&snap, None, &[]), "y=9 x=20 \"Ok\" | x=60 \"Ok\"");
        snap.elements.push(document);
        assert!(summary(&snap, None, &[]).is_empty());
    }

    #[test]
    fn static_values_never_reconstruct_a_secret_after_whitespace_folding() {
        let mut snap = snapshot();
        snap.elements.truncate(1);
        let value = &mut snap.elements[0];
        value.label.clear();
        value.value = Some("one\n  two".into());
        assert_eq!(summary(&snap, None, &[]), "y=34 x=20 \"one two\"");
        assert!(summary(&snap, None, &["one two".into()]).is_empty());
    }

    #[test]
    fn a_crowded_row_ends_on_a_whole_label() {
        let mut snap = snapshot();
        snap.elements = vec![snap.elements[1].clone(); 400];
        let text = summary(&snap, None, &[]);
        assert!(text.len() <= 3200 && text.ends_with("\"Ok\""));
    }

    #[test]
    fn broad_color_families_keep_muted_fills_distinct_from_saturated_accents() {
        for (rgb, expected) in [
            ([0x79, 0xb8, 0x50], "green"),
            ([0xa4, 0xae, 0xc4], "gray"),
            ([0xf3, 0xc2, 0x37], "yellow"),
            ([0xdc, 0xe1, 0xed], "light-gray"),
            ([0x3a, 0x3a, 0x3b], "gray"),
            ([0xb5, 0x9f, 0x3c], "yellow"),
            ([0x12, 0x12, 0x14], "dark"),
            ([0xff, 0xff, 0xff], "white"),
            ([0xeb, 0xed, 0xf3], "white"),
            ([0xe5, 0xf3, 0xe6], "pale-green"),
            ([237, 110, 25], "orange"),
            ([190, 45, 50], "red"),
            ([50, 60, 210], "blue"),
            ([21, 135, 109], "teal"),
            ([25, 211, 218], "cyan"),
            ([140, 50, 190], "violet"),
        ] {
            assert_eq!(hue(rgb), expected, "{rgb:?}");
        }
    }

    #[test]
    fn colors_follow_the_window_scale_and_ignore_text_ink() {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 192, 96);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let rgb: Vec<_> = (0..192 * 96)
            .flat_map(|i| match i % 192 {
                38..=42 | 118..=122 => [255, 255, 255],
                0..=95 => [190, 45, 50],
                _ => [50, 60, 210],
            })
            .collect();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&rgb)
            .unwrap();
        let text = summary(&snapshot(), Some(&png), &[]);
        assert_eq!(
            text.lines().next(),
            Some("y=9 x=20 \"Ok\" red#be2d32 | x=60 \"Ok\" blue#323cd2")
        );
        let mut resized = snapshot();
        resized.info.frame.w *= 2.;
        assert_eq!(
            summary(&resized, Some(&png), &[]),
            summary(&resized, None, &[])
        );
    }
}
