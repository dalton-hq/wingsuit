//! Shared screen types: geometry, windows, accessibility elements and snapshots.

use serde::{Deserialize, Serialize};

/// A rectangle in global screen points, top-left origin.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    /// True when the two rects overlap with positive area (touching edges do not count).
    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }

    pub fn area(&self) -> f64 {
        self.w * self.h
    }

    /// Whether enough of it to read lies in `window`. Chromium puts what is above or below the
    /// part of a page that shows on that part's edge, a point high.
    pub fn shows_in(&self, window: &Rect) -> bool {
        const EDGE: f64 = 2.0;
        let w = (self.x + self.w).min(window.x + window.w) - self.x.max(window.x);
        let h = (self.y + self.h).min(window.y + window.h) - self.y.max(window.y);
        w > EDGE && h > EDGE
    }

    /// Half-open containment: left/top edges are inside, right/bottom are not.
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// A window, identified by owning process and window id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WindowRef {
    pub pid: i32,
    pub window_id: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub win: WindowRef,
    pub app_name: String,
    pub bundle_id: String,
    pub title: String,
    pub frame: Rect,
    pub on_screen: bool,
    /// On a desktop (a macOS Space) that isn't showing now: nobody sees the window, but it can
    /// be read and worked in all the same. Never true of a window on screen, a minimised one or
    /// a hidden app's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub other_desktop: bool,
    pub focused: bool,
}

impl WindowInfo {
    /// Whether an agent can work in the window: it is on screen, or on a desktop that isn't
    /// showing.
    pub fn workable(&self) -> bool {
        self.on_screen || self.other_desktop
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Element {
    pub idx: u32,
    pub token: String,
    pub role: String,
    pub label: String,
    pub value: Option<String>,
    pub frame: Rect,
    pub enabled: bool,
    pub focused: bool,
    pub path: String,
    /// A password field (the driver's `is_password`, or subrole `AXSecureTextField`), or a text
    /// field any of whose names names a secret (`secret::names_secret`: a plain CVC or PIN box).
    /// Its role is kept as sent (usually `AXTextField`); what is typed into it must never leave
    /// it.
    /// Left out of the JSON when false, so older peers parse it unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secure: bool,
    /// The selected row, item, cell or tab (the driver's `selected`). Left out of the JSON when
    /// false, so older peers parse it unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub selected: bool,
}

/// One command in an app's menu bar, read without opening a menu or activating the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuCommand {
    /// From the top-level menu to the item, e.g. ["Playback", "Play"].
    pub path: Vec<String>,
    pub enabled: bool,
    /// The item's key equivalent as a chord ("cmd+n"), when it has one.
    pub shortcut: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowSnapshot {
    pub info: WindowInfo,
    pub elements: Vec<Element>,
    pub t_ns: u64,
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
/// Field and record separators keep `("ab","c")` distinct from `("a","bc")`.
const FIELD_SEP: u8 = 0x1f;
const ELEMENT_SEP: u8 = 0x1e;

struct Fnv(u64);

impl Fnv {
    fn bytes(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= u64::from(*b);
            self.0 = self.0.wrapping_mul(FNV_PRIME);
        }
    }

    fn byte(&mut self, b: u8) {
        self.bytes(&[b]);
    }
}

impl WindowSnapshot {
    /// Which of its elements the window shows, as one number: it changes as the window
    /// scrolls, though its words stay the same.
    pub fn view(&self) -> u64 {
        let mut h = Fnv(FNV_OFFSET);
        for e in &self.elements {
            h.byte(u8::from(e.frame.shows_in(&self.info.frame)));
        }
        h.0
    }

    /// Stable FNV-1a digest of the window's *content*: the title and, per
    /// element in order, `role|label|value|enabled|focused`. Frames and `t_ns`
    /// are excluded so layout jitter and time don't read as a change.
    pub fn digest(&self) -> u64 {
        let mut h = Fnv(FNV_OFFSET);
        h.bytes(self.info.title.as_bytes());
        for e in &self.elements {
            h.byte(ELEMENT_SEP);
            h.bytes(e.role.as_bytes());
            h.byte(FIELD_SEP);
            h.bytes(e.label.as_bytes());
            h.byte(FIELD_SEP);
            match &e.value {
                // Distinguish "no value" from "empty value".
                None => h.byte(0),
                Some(v) => {
                    h.byte(1);
                    h.bytes(v.as_bytes());
                }
            }
            h.byte(FIELD_SEP);
            h.byte(u8::from(e.enabled));
            h.byte(FIELD_SEP);
            h.byte(u8::from(e.focused));
            // Hashed only when set, so a digest of a window with nothing selected never changes.
            if e.selected {
                h.byte(FIELD_SEP);
                h.byte(2);
            }
        }
        h.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Click,
    Type,
    Scroll,
    Open,
    Select,
    Drag,
    Shortcut,
    Focus,
}
