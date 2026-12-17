//! The tree can report a cover nobody sees: a frame the size of the page that
//! a site keeps hidden, such as a copy of itself parked behind the page, or an
//! ad slot left empty. Only the pixels can tell it from a cover that shows.
use super::*;
use crate::{drive::link, skills::Selector};
use wingsuit_proto::messages::TextBox;

const GAME: &str = "https://games.example.com/tango/";
const VIEW: Rect = Rect {
    x: 100.,
    y: 40.,
    w: 1500.,
    h: 960.,
};

fn text(role: &str, label: &str, frame: Rect) -> Element {
    let path = match role {
        "AXButton" => "AXWindow/AXWebArea/AXGroup/AXButton".to_string(),
        _ => format!("AXWindow/AXWebArea/{role}"),
    };
    let mut e = row(&path, frame);
    e.label = label.into();
    e
}

/// A puzzle page under an invisible frame of the same size that holds a
/// copy of the site's navigation.
fn puzzle() -> WindowSnapshot {
    let mut snap = page(rect(0., 0., 1600., 1000.), VIEW);
    snap.info.bundle_id = "com.apple.Safari".into();
    snap.elements[0].value = Some(GAME.into());
    let mut bar = row("AXWindow/AXToolbar/AXTextField", rect(400., 8., 800., 24.));
    bar.label = "Smart Search Field".into();
    bar.value = Some(GAME.into());
    snap.elements.extend([
        bar,
        text("AXStaticText", "Network", rect(900., 50., 48., 16.)),
        text("AXStaticText", "Tango", rect(500., 110., 52., 22.)),
        text("AXStaticText", "4:36", rect(800., 110., 37., 18.)),
        text("AXButton", "Empty", rect(650., 200., 70., 70.)),
        text("AXButton", "Sun", rect(720., 200., 70., 70.)),
        text("AXButton", "Moon", rect(790., 200., 70., 70.)),
        text("AXButton", "Undo", rect(650., 640., 205., 48.)),
        text("AXButton", "Hint", rect(865., 640., 205., 48.)),
        text("AXStaticText", "How to play", rect(670., 700., 80., 18.)),
    ]);
    let mut copy = row("AXWindow/AXWebArea/AXWebArea", VIEW);
    copy.label = "(13) Example".into();
    copy.value = Some("https://games.example.com/preload/".into());
    let mut nav = row(
        "AXWindow/AXWebArea/AXWebArea/AXStaticText",
        rect(900., 50., 48., 16.),
    );
    nav.label = "Network".into();
    snap.elements.extend([copy, nav]);
    for (i, e) in snap.elements.iter_mut().enumerate() {
        e.token = format!("el{i}");
        e.idx = i as u32;
    }
    snap
}

fn read(text: &str, frame: Rect) -> TextBox {
    TextBox {
        text: text.into(),
        frame,
        confidence: 0.9,
    }
}

/// The page's own words, read where the tree puts them.
fn page_shows() -> Vec<TextBox> {
    vec![
        read("Network", rect(901., 51., 46., 14.)),
        read("Tango", rect(502., 112., 48., 18.)),
        read("Undo", rect(735., 652., 36., 22.)),
        read("Hint", rect(952., 652., 32., 22.)),
        read("How to play", rect(671., 701., 78., 16.)),
    ]
}

fn find<'a>(snap: &'a WindowSnapshot, label: &str) -> &'a Element {
    snap.elements
        .iter()
        .find(|e| e.label == label && link::in_document(e))
        .unwrap()
}

fn press(snap: &WindowSnapshot, label: &str, seen: &Cover) -> link::Request {
    link::Request::OnPage {
        page: WebRequest {
            url: GAME.into(),
            browser: None,
        },
        selector: Selector::of(find(snap, label)),
        unseen: seen.unseen(),
    }
}

#[test]
fn a_frame_nobody_sees_leaves_the_page_uncovered() {
    let snap = puzzle();
    assert!(obstructed(&snap), "the tree claims a cover");
    assert!(
        matches!(cover(&snap, Some(&page_shows())), Cover::Unseen(_)),
        "{:?}",
        cover(&snap, Some(&page_shows()))
    );
}

#[test]
fn a_frame_that_shows_covers_the_page() {
    let snap = puzzle();
    let ad = [
        read("Advertisement", rect(760., 300., 120., 16.)),
        read("Continue to site", rect(740., 520., 160., 20.)),
    ];
    assert_eq!(cover(&snap, Some(&ad)), Cover::Shown);
}

#[test]
fn without_pixels_the_tree_decides() {
    let snap = puzzle();
    assert_eq!(cover(&snap, None), Cover::Shown);
    assert_eq!(cover(&snap, Some(&[])), Cover::Shown);
}

#[test]
fn one_word_read_through_is_not_enough() {
    let snap = puzzle();
    let one = [read("How to play", rect(671., 701., 78., 16.))];
    assert_eq!(cover(&snap, Some(&one)), Cover::Shown);
}

#[test]
fn words_read_away_from_where_the_tree_puts_them_prove_nothing() {
    let snap = puzzle();
    let moved: Vec<TextBox> = page_shows()
        .into_iter()
        .map(|mut b| {
            b.frame.x += 300.;
            b.frame.y += 140.;
            b
        })
        .collect();
    assert_eq!(cover(&snap, Some(&moved)), Cover::Shown);
}

/// A sheet can dim the whole page and hold its ad in the middle: the words
/// at the edges still read through, the ones in the middle do not.
#[test]
fn page_text_hidden_in_the_middle_is_a_cover_there() {
    let snap = puzzle();
    let edges = [
        read("Network", rect(901., 51., 46., 14.)),
        read("Tango", rect(502., 112., 48., 18.)),
    ];
    assert_eq!(cover(&snap, Some(&edges)), Cover::Shown);
}

#[test]
fn a_page_without_a_cover_needs_no_pixels() {
    let mut snap = puzzle();
    snap.elements.retain(link::in_document);
    assert!(!obstructed(&snap));
    assert_eq!(cover(&snap, None), Cover::None);
    assert_eq!(cover(&snap, Some(&page_shows())), Cover::None);
}

#[test]
fn a_click_passes_only_a_cover_the_pixels_disproved() {
    let snap = puzzle();
    let seen = cover(&snap, Some(&page_shows()));
    let undo = find(&snap, "Undo");
    assert_eq!(
        press(&snap, "Undo", &seen)
            .target(&snap, &snap.info)
            .map(|e| &e.token),
        Some(&undo.token)
    );
    assert!(
        press(&snap, "Undo", &Cover::Shown)
            .target(&snap, &snap.info)
            .is_none()
    );
}

#[test]
fn a_new_frame_after_the_reading_refuses_the_click() {
    let snap = puzzle();
    let seen = cover(&snap, Some(&page_shows()));
    let mut later = puzzle();
    let mut ad = row("AXWindow/AXWebArea/AXWebArea", rect(650., 300., 420., 300.));
    ad.token = "ad".into();
    later.elements.push(ad);
    assert!(
        press(&snap, "Undo", &seen)
            .target(&later, &later.info)
            .is_none()
    );
}
