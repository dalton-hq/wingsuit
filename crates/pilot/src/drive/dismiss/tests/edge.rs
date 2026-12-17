use super::super::edge::{bind, scan};
use super::*;

const PANEL: usize = 2;
const COVERED: usize = 3;

fn dock(wide: bool) -> (WindowSnapshot, WebRequest) {
    let (base, _, _, request) = named_page();
    let frame = if wide {
        rect(1120., -162., 840., 600.)
    } else {
        FRAME
    };
    let mut s = page(frame, rect(frame.x, frame.y + 48., frame.w, frame.h - 48.));
    s.info = WindowInfo { frame, ..base.info };
    s.elements[0].value = Some(request.url.clone());
    let mut bar = base.elements.last().unwrap().clone();
    bar.frame = rect(frame.x + 50., frame.y + 6., 300., 25.);
    let (width, height, dx, gap) = if wide {
        (450., 110., -7., 5.)
    } else {
        (320., 70., 0., 0.)
    };
    let x = frame.center().0 - width / 2. + dx;
    let y = frame.y + frame.h - height - gap;
    let mut panel = row("AXWindow/AXWebArea/AXWebArea", rect(x, y, width, height));
    panel.label = if wide { "Overlay" } else { "Banner" }.into();
    panel.value = Some("https://example.net/content".into());
    let mut behind = row(
        "AXWindow/AXWebArea/AXButton",
        rect(x + 14., y + 12., 68., 26.),
    );
    behind.label = "Next".into();
    s.elements.extend([bar, panel, behind]);
    for (i, e) in s.elements.iter_mut().enumerate() {
        e.idx = i as u32;
        e.token = format!("original-{i}");
    }
    (s, request)
}

// Draw a sheet, its protruding tab and the two strokes in logical points.
// The expected center follows the drawing, independent of the detector.
fn draw(s: &WindowSnapshot, scale: usize, dark: bool, case: &str) -> (Vec<[u8; 4]>, Rect) {
    let window = s.info.frame;
    let f = s.elements[PANEL].frame;
    let (w, h) = (window.w as usize * scale, window.h as usize * scale);
    let (bg, paper, ink) = if dark { (198, 29, 227) } else { (84, 239, 45) };
    let gray = |v| [v, v, v, 255];
    let mut pixels = vec![gray(if case == "faint rim" { paper - 25 } else { bg }); w * h];
    let mut paint = |x: i32, y: i32, width: i32, height: i32, color| {
        let start = x as usize * scale;
        let end = start + width as usize * scale;
        for row in y as usize * scale..(y + height) as usize * scale {
            pixels[row * w + start..row * w + end].fill(color);
        }
    };
    let (rim, half, height, span): (i32, i32, i32, i32) = if dark {
        (10, 32, 28, 10)
    } else {
        (7, 26, 24, 8)
    };
    let edge = (f.y - window.y) as i32;
    let x = (f.center().0 - window.x) as i32
        + if case == "shift" {
            10
        } else if dark {
            3
        } else {
            0
        };
    let y = edge - rim - height / 2;
    paint(
        0,
        edge - rim + 1,
        window.w as i32,
        window.h as i32 - edge + rim - 1,
        gray(paper),
    );
    if case != "no tab" {
        paint(
            x - half + 1,
            edge - rim - height + 1,
            2 * half - 1,
            height,
            gray(paper),
        );
    }
    for dx in -span..=span {
        if case == "blank" || (case == "broken" && dx == 3) {
            continue;
        }
        let dy = span / 2 - dx.abs();
        let tint = match case {
            "faint arrow" => gray(if dark { paper + 38 } else { paper - 38 }),
            "color" if dx == -3 => [220, 10, 30, 255],
            "transparent" if dx == 1 => [ink, ink, ink, 80],
            _ => gray(ink),
        };
        paint(
            x + dx,
            if case == "inverted" { y - dy } else { y + dy },
            1,
            1,
            tint,
        );
    }
    if case == "dot" {
        paint(x + 8, y + 3, 2, 2, gray(ink));
    }
    let expected = rect(
        window.x + f64::from(x) - 7.,
        window.y + f64::from(y) - 5.,
        14.,
        10.,
    );
    (pixels, expected)
}

fn view<'a>(snap: &WindowSnapshot, pixels: &'a [[u8; 4]], scale: usize) -> Image<'a> {
    Image {
        frame: snap.info.frame,
        page: snap.elements[0].frame,
        sx: scale as f64,
        sy: scale as f64,
        width: snap.info.frame.w as usize * scale,
        pixels,
    }
}

#[test]
fn only_the_exposed_handle_is_bound_at_each_density_and_screen_origin() {
    for (wide, dark, scale) in [(false, false, 1), (true, true, 2)] {
        let (snap, page) = dock(wide);
        let (pixels, icon) = draw(&snap, scale, dark, "down");
        let image = view(&snap, &pixels, scale);
        assert_eq!(scan(&snap, &snap.elements[0], &image), Some(icon));
        assert!(!icon.intersects(&snap.elements[PANEL].frame));
        let mut png = Vec::new();
        let mut enc = png::Encoder::new(
            &mut png,
            image.width as u32,
            (pixels.len() / image.width) as u32,
        );
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(pixels.as_flattened())
            .unwrap();
        assert_eq!(close_icon(&snap, &png), Some(icon));
        let target = Target::new(page, &snap, icon);
        assert!(target.collapse());
        assert!(!target.requires_ax());
        assert_eq!(target.target(&snap, &snap.info), Some(icon));
        assert!(target.button(&snap, &snap.info).is_none());
    }
}

#[test]
fn an_arrow_must_be_complete_isolated_neutral_and_on_a_contrasting_tab() {
    let (snap, _) = dock(false);
    for case in [
        "inverted",
        "blank",
        "broken",
        "dot",
        "color",
        "transparent",
        "faint arrow",
        "faint rim",
        "shift",
        "no tab",
    ] {
        let (pixels, _) = draw(&snap, 1, false, case);
        assert_eq!(
            scan(&snap, &snap.elements[0], &view(&snap, &pixels, 1)),
            None,
            "{case}"
        );
    }
}

#[test]
fn the_tab_needs_a_unique_docked_frame_and_a_covered_outer_action() {
    let (base, _) = dock(false);
    let (pixels, icon) = draw(&base, 1, false, "down");
    for case in [
        "missing",
        "duplicate",
        "ordinary frame",
        "nested",
        "secure frame",
        "uncovered",
        "no action",
        "disabled",
        "secure button",
        "child action",
        "undocked",
        "hidden",
        "clipped",
    ] {
        let mut s = base.clone();
        match case {
            "missing" => {
                s.elements.remove(PANEL);
            }
            "duplicate" => s.elements.push(s.elements[PANEL].clone()),
            "ordinary frame" => s.elements[PANEL].label = "Details".into(),
            "nested" => s.elements[PANEL].path.push_str("/AXWebArea"),
            "secure frame" => s.elements[PANEL].secure = true,
            "uncovered" => s.elements[COVERED].frame.y -= 100.,
            "no action" => {
                s.elements.remove(COVERED);
            }
            "disabled" => s.elements[COVERED].enabled = false,
            "secure button" => s.elements[COVERED].secure = true,
            "child action" => {
                s.elements[COVERED].path = "AXWindow/AXWebArea/AXWebArea/AXButton".into()
            }
            "undocked" => s.elements[PANEL].frame.h -= 20.,
            "hidden" => s.info.on_screen = false,
            "clipped" => s.elements[0].frame.h -= 2.,
            _ => unreachable!(),
        }
        assert!(bind(&s, &s.elements[0], icon).is_none(), "{case}");
        assert_eq!(
            scan(&s, &s.elements[0], &view(&s, &pixels, 1)),
            None,
            "{case}"
        );
    }
}

#[test]
fn any_interceptor_even_in_the_margin_vetoes_the_point_on_a_fresh_read() {
    let (base, page) = dock(false);
    let (pixels, icon) = draw(&base, 1, false, "down");
    let target = Target::new(page, &base, icon);
    assert_eq!(target.target(&base, &base.info), Some(icon));
    let margin = rect(icon.x - 5., icon.y, 3., 5.);
    assert!(!margin.intersects(&icon));
    for path in [
        "AXLink",
        "AXLink/AXGroup",
        "AXWebArea",
        "AXButton",
        "AXGroup",
        "AXSheet/AXGroup",
    ] {
        for hit in [icon, margin] {
            let mut s = base.clone();
            s.elements
                .push(row(&format!("AXWindow/AXWebArea/{path}"), hit));
            assert_eq!(
                scan(&s, &s.elements[0], &view(&s, &pixels, 1)),
                None,
                "{path}"
            );
            assert_eq!(target.target(&s, &s.info), None, "{path}");
        }
    }
}

#[test]
fn fresh_tokens_are_harmless_but_a_changed_view_panel_or_address_revokes_the_point() {
    let (base, page) = dock(true);
    let (_, icon) = draw(&base, 1, true, "down");
    let target = Target::new(page, &base, icon);
    let mut current = base.clone();
    current.elements[PANEL].token = "fresh".into();
    assert_eq!(target.target(&current, &current.info), Some(icon));
    for case in [
        "document",
        "toolbar",
        "editing",
        "panel URL",
        "label",
        "moved",
        "viewport",
        "window",
        "other ID",
        "replaced",
        "hidden",
        "disabled",
    ] {
        let mut s = current.clone();
        match case {
            "document" => s.elements[0].value = Some("https://example.org/help#other".into()),
            "toolbar" => s.elements[1].value = Some("https://example.net/".into()),
            "editing" => s.elements[1].focused = true,
            "panel URL" => s.elements[PANEL].value = Some("https://example.net/other".into()),
            "label" => s.elements[PANEL].label = "Banner".into(),
            "moved" => s.elements[PANEL].frame.x += 1.,
            "viewport" => s.elements[0].frame.h += 1.,
            "window" => s.info.frame.y += 1.,
            "other ID" => s.info.win.window_id += 1,
            "replaced" => s.elements[COVERED].label = "Other".into(),
            "hidden" => s.info.on_screen = false,
            "disabled" => s.elements[COVERED].enabled = false,
            _ => unreachable!(),
        }
        assert_eq!(target.target(&s, &s.info), None, "{case}");
    }
}
