use super::*;

pub(super) fn sample(case: &str) -> (WindowSnapshot, Vec<u8>, WebRequest) {
    let (base, _, _, page) = named_page();
    let mut s = self::super::page(FRAME, rect(-400., 122., 640., 960.));
    s.info = base.info;
    s.elements[0].value = Some(page.url.clone());
    s.elements.push(base.elements.last().unwrap().clone());
    let mut layer = row(
        "AXWindow/AXWebArea/AXWebArea",
        rect(-400., 122., 640., 450.),
    );
    layer.value = Some("https://example.org/overlay".into());
    let mut close = row(
        "AXWindow/AXWebArea/AXWebArea/AXButton",
        rect(84., 249., 42., 20.),
    );
    close.label = "Close ad".into();
    s.elements.extend([
        layer,
        close,
        row(
            "AXWindow/AXWebArea/AXWebArea/AXWebArea",
            rect(-282., 285., 404., 124.),
        ),
    ]);
    for (i, e) in s.elements.iter_mut().enumerate() {
        e.token = format!("el{i}");
        e.idx = i as u32;
    }
    let mut pixels = vec![if case == "light" { 249 } else { 137 }; 640 * 500];
    let mut paint = |x: usize, y: usize, w: usize, h: usize, color| {
        for j in y..y + h {
            pixels[j * 640 + x..j * 640 + x + w].fill(color);
        }
    };
    if case != "no rim" {
        let x = if case == "moved" { 110 } else { 114 };
        paint(x, 209, 412, 132, 248);
        paint(x + 4, 213, 404, 124, 61);
    }
    match case {
        "blank" => (),
        "solid" => paint(484, 177, 42, 20, 252),
        "offset" => paint(461, 184, 23, 7, 252),
        "one pixel" => paint(502, 185, 1, 1, 250),
        _ => {
            for i in 0..5 {
                paint(486 + 8 * i, 183, 2, 9, 252);
                paint(486 + 8 * i, 183, 6, 2, 252);
                paint(486 + 8 * i, 190, 6, 2, 252);
            }
        }
    }
    let mut png = vec![];
    let mut enc = png::Encoder::new(&mut png, 640, 500);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    (s, png, page)
}

#[test]
fn unverified_full_page_material_blocks_every_route_behind_it() {
    let (mut snap, png, _) = sample("normal");
    assert_eq!(inspect(&snap, &[]), Err(Blocked));
    snap.elements[2].value = None;
    assert_eq!(inspect(&snap, &png), Err(Blocked));
    snap.elements.remove(3);
    assert_eq!(inspect(&snap, &png), Err(Blocked));
    assert_eq!(close_icon(&snap, &png), None);
}

#[test]
fn visible_named_control_and_card_are_both_required() {
    let (snap, png, page) = sample("normal");
    let icon = inspect(&snap, &png).unwrap().unwrap();
    assert_eq!(icon, snap.elements[3].frame);
    assert_eq!(close_icon(&snap, &png), None);
    let target = Target::new(page, &snap, icon);
    assert!(target.requires_ax());
    assert_eq!(target.button(&snap, &snap.info), Some(&snap.elements[3]));
    for case in [
        "no rim",
        "blank",
        "offset",
        "one pixel",
        "solid",
        "moved",
        "light",
    ] {
        let (_, image, _) = sample(case);
        assert_eq!(inspect(&snap, &image), Err(Blocked), "{case}");
    }
}

pub(super) fn playback(case: &str) -> Vec<u8> {
    let (_, png, _) = sample(if case == "blank" { "blank" } else { "normal" });
    let mut rgba = decode_rgba(&png).unwrap();
    let mut paint = |x: usize, y: usize, color: [u8; 4]| {
        let p = (640 * y + x) * 4;
        rgba[p..p + 4].copy_from_slice(&color);
    };
    let accent = [58, 183, 240, 255];
    let pale = [235, 240, 243, 255];
    let start = if case == "thick" { 201 } else { 206 };
    for y in start..209 {
        let split = match case {
            "later" => 402,
            "skewed" if y == 207 => 340,
            "solid" => 526,
            _ => 240,
        };
        for x in 114..526 {
            paint(x, y, if x < split { accent } else { pale });
        }
    }
    match case {
        "transparent" => paint(175, 207, [58, 183, 240, 0]),
        "speck" => paint(175, 207, [252, 143, 183, 255]),
        "two fills" => paint(310, 207, accent),
        "gap" => paint(410, 207, [61, 61, 61, 255]),
        "unshaded" => (114..526).for_each(|x| paint(x, 205, pale)),
        "no margin" => (209..213).for_each(|y| {
            (114..526).for_each(|x| paint(x, y, if x < 240 { accent } else { pale }))
        }),
        _ => (),
    }
    crate::vision::encode_rgba(&rgba, 640, 500).unwrap()
}

#[test]
fn a_playback_strip_can_only_bound_a_verified_layer_close() {
    let (mut snap, _, page) = sample("normal");
    let png = playback("normal");
    let icon = inspect(&snap, &png).unwrap().unwrap();
    assert_eq!(icon, snap.elements[3].frame);
    assert_eq!(inspect(&snap, &playback("later")), Ok(Some(icon)));
    assert_eq!(close_icon(&snap, &png), None);
    let target = Target::new(page, &snap, icon);
    assert!(target.requires_ax());
    assert!(target.layer().is_some());
    assert_eq!(target.button(&snap, &snap.info), Some(&snap.elements[3]));
    for case in [
        "blank",
        "transparent",
        "speck",
        "two fills",
        "gap",
        "unshaded",
        "thick",
        "solid",
        "skewed",
        "no margin",
    ] {
        assert_eq!(inspect(&snap, &playback(case)), Err(Blocked), "{case}");
    }
    for label in ["Open", "Close", "Close and visit", "Skip"] {
        snap.elements[3].label = label.into();
        assert_eq!(inspect(&snap, &png), Err(Blocked));
        assert!(target.button(&snap, &snap.info).is_none());
    }
    snap.elements.remove(3);
    assert_eq!(inspect(&snap, &png), Err(Blocked));
}

#[test]
#[ignore = "requires an explicitly supplied local test-window capture and sanitized AX snapshot"]
fn a_local_viewport_cover_must_match_its_own_close_button() {
    let Some(path) = std::env::var_os("WINGSUIT_TEST_LAYER_PNG") else {
        eprintln!("Skipped. Supply the local LAYER PNG and AX test pair.");
        return;
    };
    let mut snap: WindowSnapshot =
        serde_json::from_str(&std::env::var("WINGSUIT_TEST_LAYER_AX").unwrap()).unwrap();
    let png = std::fs::read(path).unwrap();
    if let Some(before) = std::env::var_os("WINGSUIT_TEST_LAYER_PENDING_PNG") {
        let pending = std::fs::read(before).unwrap();
        assert_eq!(inspect(&snap, &pending), Err(Blocked));
        assert!(close_icon(&snap, &pending).is_none());
    }
    let page = WebRequest {
        url: document(&snap).unwrap().value.clone().unwrap(),
        browser: None,
    };
    let icon = inspect(&snap, &png).unwrap().unwrap();
    let target = Target::new(page, &snap, icon);
    let layer = target.layer().unwrap();
    assert_ne!(layer.address, target.address());
    assert_eq!(target.button(&snap, &snap.info).unwrap().frame, icon);
    assert!(close_icon(&snap, &png).is_none());
    let outer = snap
        .elements
        .iter_mut()
        .find(|e| e.role == "AXWebArea" && e.frame == layer.frame)
        .unwrap();
    outer.value = None;
    assert_eq!(inspect(&snap, &png), Err(Blocked));
    assert!(target.button(&snap, &snap.info).is_none());
}

#[test]
fn foreign_or_ambiguous_viewport_controls_can_only_block() {
    let (base, png, page) = sample("normal");
    let icon = base.elements[3].frame;
    let target = Target::new(page.clone(), &base, icon);
    let layer = target.layer().unwrap();
    assert_eq!(layer.frame, base.elements[2].frame);
    assert_eq!(layer.address, base.elements[2].value.as_deref().unwrap());
    for i in 0..27 {
        let mut s = base.clone();
        match i {
            0 => s.elements[2].value = None,
            1 => s.elements[2].value = Some("https://other.example.org/help".into()),
            2 => s.elements[2].value = Some("https://example.org:81/help".into()),
            3 => s.elements[2].value = Some("http://example.org/help".into()),
            4 => s.elements[2].value = Some("https://example.org@evil.org/help".into()),
            5 => s.elements[2].value = Some("https://example.org/help?private=1".into()),
            6 => s.elements[2].value = Some("https://example.org/help#test".into()),
            7 => s.elements[2].value = Some(page.url.clone()),
            8 => s.elements[3].label = "Close".into(),
            9 => s.elements[3].label = "Close ad and pay".into(),
            10 => s.elements[3].enabled = false,
            11 => s.elements[3].role = "AXLink".into(),
            12 => s.elements[3].path = "AXWindow/AXWebArea/AXWebArea/AXWebArea/AXButton".into(),
            13 => s.elements[3].secure = true,
            14 => s.elements[3].token.clear(),
            15 => s.elements[3].frame.y += 30.,
            16 => s.elements[3].value = Some("Subscribe".into()),
            17 => s.elements[4].frame.x += 35.,
            18 => s.elements[4].frame.y -= 20.,
            19 => s.elements.push(base.elements[3].clone()),
            20 => s
                .elements
                .push(row("AXWindow/AXWebArea/AXWebArea/AXWebArea/AXLink", icon)),
            21 => s
                .elements
                .push(row("AXWindow/AXWebArea/AXToolbar/AXButton", icon)),
            22 => s.elements.push(base.elements[2].clone()),
            23 => s.elements[2].frame.y += 1.,
            24 => s.elements[2].secure = true,
            25 => {
                s.elements.remove(2);
            }
            _ => s.elements.insert(
                3,
                row("AXWindow/AXWebArea/AXWebArea", base.elements[4].frame),
            ),
        }
        assert!(obstructed(&s), "case {i}");
        assert_eq!(inspect(&s, &png), Err(Blocked), "case {i}");
        assert!(target.button(&s, &s.info).is_none(), "case {i}");
        let rebound = Target::new(page.clone(), &s, icon);
        assert!(rebound.target(&s, &s.info).is_none(), "case {i}");
    }
}

#[test]
fn a_new_page_fragment_does_not_authorize_a_foreign_cover() {
    let (mut snap, png, mut page) = sample("normal");
    page.url.push_str("#notice");
    snap.elements[0].value = Some(page.url.clone());
    let icon = inspect(&snap, &png).unwrap().unwrap();
    let prior = Target::new(page.clone(), &snap, icon);
    assert!(prior.button(&snap, &snap.info).is_some());

    // The same visible close control remains, but its owner changed. Check
    // both the untrusted URL and the redacted form returned by the driver.
    for value in [Some("https://other.example.org/frame#notice".into()), None] {
        snap.elements[2].value = value;
        assert!(has_layer(&snap));
        assert!(matches!(probe(&snap, &png, None), Err(Blocked)));
        assert!(close_icon(&snap, &png).is_none());
        assert!(prior.button(&snap, &snap.info).is_none());
        let rebound = Target::new(page.clone(), &snap, icon);
        assert!(rebound.target(&snap, &snap.info).is_none());
    }
}

#[test]
fn the_parent_fragment_layer_and_material_are_bound_even_after_preview() {
    let (mut snap, png, mut page) = sample("normal");
    page.url.push_str("#overlay");
    snap.elements[0].value = Some(page.url.clone());
    let icon = inspect(&snap, &png).unwrap().unwrap();
    let target = Target::new(page, &snap, icon);
    let mut refreshed = snap.clone();
    refreshed.elements[3].token = "new token".into();
    assert_eq!(
        target.button(&refreshed, &snap.info).unwrap().token,
        "new token"
    );
    for i in 0..6 {
        let mut s = snap.clone();
        match i {
            0 => s.elements[0].value = Some("https://example.org/help#other".into()),
            1 => s.elements[2].value = Some("https://example.org/another".into()),
            2 => s.elements[4].frame.h += 1.,
            3 => s.elements[3].frame.y += 1.,
            4 => s.elements[3].label = "Close advertisement".into(),
            _ => s.info.win.window_id += 1,
        }
        assert!(target.button(&s, &s.info).is_none(), "case {i}");
    }
}

#[test]
fn any_overlap_must_be_clipped_by_an_actual_earlier_sibling() {
    let (mut s, png, page) = sample("normal");
    s.elements.insert(
        2,
        row("AXWindow/AXWebArea/AXWebArea", rect(0., 200., 42., 100.)),
    );
    s.elements.insert(
        3,
        row(
            "AXWindow/AXWebArea/AXWebArea/AXWebArea",
            rect(0., 200., 150., 100.),
        ),
    );
    let icon = inspect(&s, &png).unwrap().unwrap();
    let target = Target::new(page, &s, icon);
    for i in 0..4 {
        let mut different = s.clone();
        match i {
            0 => different.elements[2].frame.w = 150.,
            1 => different.elements[3].role = "AXLink".into(),
            2 => {
                different.elements.remove(2);
            }
            _ => different.elements.insert(
                3,
                row("AXWindow/AXWebArea/AXGroup", rect(0., 200., 12., 20.)),
            ),
        }
        assert_eq!(inspect(&different, &png), Err(Blocked), "case {i}");
        assert!(
            target.button(&different, &different.info).is_none(),
            "case {i}"
        );
    }
}
