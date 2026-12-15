//! What changed between two snapshots of the same window.

use std::collections::HashMap;

use wingsuit_proto::screen::{Element, WindowSnapshot};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SnapshotDiff {
    pub title_changed: bool,
    /// The set of focused elements differs.
    pub focus_changed: bool,
    /// `idx` (in `after`) of each matched element whose value changed.
    pub values_changed: Vec<u32>,
    pub added: usize,
    pub removed: usize,
}

impl SnapshotDiff {
    pub fn is_meaningful(&self) -> bool {
        self.title_changed
            || self.focus_changed
            || !self.values_changed.is_empty()
            || self.added > 0
            || self.removed > 0
    }
}

type Key<'a> = (&'a str, &'a str, &'a str);

fn key(e: &Element) -> Key<'_> {
    (e.role.as_str(), e.label.as_str(), e.path.as_str())
}

fn focused_keys(s: &WindowSnapshot) -> Vec<Key<'_>> {
    let mut k: Vec<Key<'_>> = s.elements.iter().filter(|e| e.focused).map(key).collect();
    k.sort_unstable();
    k
}

/// Elements are matched by `(role, label, path)`; duplicates pair up in order.
/// Frames and timestamps are ignored.
pub fn diff(before: &WindowSnapshot, after: &WindowSnapshot) -> SnapshotDiff {
    let mut pool: HashMap<Key<'_>, Vec<&Element>> = HashMap::new();
    for e in before.elements.iter().rev() {
        pool.entry(key(e)).or_default().push(e);
    }
    let mut values_changed = Vec::new();
    let mut added = 0;
    for e in &after.elements {
        match pool.get_mut(&key(e)).and_then(Vec::pop) {
            Some(old) => {
                if old.value != e.value {
                    values_changed.push(e.idx);
                }
            }
            None => added += 1,
        }
    }
    let removed = pool.values().map(Vec::len).sum();
    SnapshotDiff {
        title_changed: before.info.title != after.info.title,
        focus_changed: focused_keys(before) != focused_keys(after),
        values_changed,
        added,
        removed,
    }
}
