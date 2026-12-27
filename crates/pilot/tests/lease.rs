use wingsuit_pilot::lease::LeaseTable;
use wingsuit_proto::screen::WindowRef;

fn win(pid: i32, window_id: u32) -> WindowRef {
    WindowRef { pid, window_id }
}

#[test]
fn second_agent_gets_holder_name() {
    let mut t = LeaseTable::default();
    assert_eq!(t.acquire("A", win(1, 10)), Ok(()));
    assert_eq!(t.acquire("B", win(1, 10)), Err("A".to_string()));
    assert_eq!(t.holder(win(1, 10)), Some("A".to_string()));
}

#[test]
fn release_all_frees() {
    let mut t = LeaseTable::default();
    t.acquire("A", win(1, 10)).unwrap();
    t.acquire("A", win(2, 20)).unwrap();
    t.acquire("B", win(3, 30)).unwrap();
    t.release_all("A");
    assert_eq!(t.holder(win(1, 10)), None);
    assert_eq!(t.holder(win(2, 20)), None);
    assert!(t.windows_of("A").is_empty());
    assert_eq!(t.holder(win(3, 30)), Some("B".to_string()));
    assert_eq!(t.acquire("B", win(1, 10)), Ok(()));
}

/// An agent that moves on frees the windows it left, and never another agent's.
#[test]
fn keep_only_frees_the_windows_left_behind() {
    let mut t = LeaseTable::default();
    t.acquire("A", win(1, 10)).unwrap();
    t.acquire("A", win(2, 20)).unwrap();
    t.acquire("B", win(3, 30)).unwrap();
    t.keep_only("A", win(2, 20));
    assert_eq!(t.windows_of("A"), vec![win(2, 20)]);
    assert_eq!(t.windows_of("B"), vec![win(3, 30)]);
}

#[test]
fn same_agent_reacquire_ok() {
    let mut t = LeaseTable::default();
    t.acquire("A", win(1, 10)).unwrap();
    assert_eq!(t.acquire("A", win(1, 10)), Ok(()));
    assert_eq!(t.windows_of("A"), vec![win(1, 10)]);
}

#[test]
fn release_frees_one_window_for_its_holder_only() {
    let mut t = LeaseTable::default();
    t.acquire("A", win(1, 10)).unwrap();
    t.acquire("A", win(2, 20)).unwrap();
    t.release("B", win(1, 10)); // not the holder: no effect
    assert_eq!(t.holder(win(1, 10)), Some("A".to_string()));
    t.release("A", win(1, 10));
    assert_eq!(t.holder(win(1, 10)), None);
    assert_eq!(t.windows_of("A"), vec![win(2, 20)]);
    assert_eq!(t.acquire("B", win(1, 10)), Ok(()));
}

#[test]
fn windows_of_and_leased_are_sorted() {
    let mut t = LeaseTable::default();
    t.acquire("A", win(2, 20)).unwrap();
    t.acquire("B", win(1, 10)).unwrap();
    t.acquire("A", win(1, 5)).unwrap();
    assert_eq!(t.windows_of("A"), vec![win(1, 5), win(2, 20)]);
    assert_eq!(t.leased(), vec![win(1, 5), win(1, 10), win(2, 20)]);
    assert_eq!(t.holder(win(9, 9)), None);
    assert!(t.windows_of("nobody").is_empty());
}
