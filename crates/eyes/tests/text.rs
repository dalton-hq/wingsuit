use wingsuit_eyes::roles::{ACTIONABLE_ROLES, short_role};
use wingsuit_eyes::text::words;

#[test]
fn words_lowercase_split_and_drop_stopwords() {
    assert_eq!(
        words("Hey Wingsuit, please click the Send button!"),
        vec!["click", "send", "button"]
    );
}

#[test]
fn words_keep_inner_apostrophes() {
    assert_eq!(
        words("I'm in, see you Thursday."),
        vec!["i'm", "see", "thursday"]
    );
    assert_eq!(words("'quoted' word"), vec!["quoted", "word"]);
}

#[test]
fn roles() {
    assert_eq!(short_role("AXButton"), "button");
    assert_eq!(short_role("AXTextField"), "field");
    assert_eq!(short_role("AXTextArea"), "area");
    assert_eq!(short_role("AXWeirdThing"), "WeirdThing");
    assert!(ACTIONABLE_ROLES.contains(&"AXButton"));
    assert!(!ACTIONABLE_ROLES.contains(&"AXStaticText"));
}

/// Steppers, date fields and time fields take a value (`set`), so the loop is offered them,
/// under short names a model reads at a glance.
#[test]
fn value_controls_are_offered() {
    for (role, short) in [
        ("AXSlider", "slider"),
        ("AXIncrementor", "stepper"),
        ("AXDateField", "date"),
        ("AXDateTimeArea", "date"),
        ("AXTimeField", "time"),
    ] {
        assert!(ACTIONABLE_ROLES.contains(&role), "{role}");
        assert_eq!(short_role(role), short);
    }
}
