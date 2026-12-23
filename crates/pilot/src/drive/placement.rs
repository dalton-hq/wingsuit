//! The outcome the planner inferred from the current request.
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub(super) enum Placement {
    #[default]
    None,
    Destination,
    Ordered,
}

impl Placement {
    pub(super) fn proof(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Destination => {
                "\nRequire visible evidence of every requested item in its destination. Report the item and destination in the evidence fields. A proposed action or shortcut is insufficient. When the list goes on past what the window shows, so the item may sit out of view, the app's own message on screen that it was added is evidence too, if the agent's last action was made on that very item. Where the place it would be in is in view, it has to show there."
            }
            Self::Ordered => {
                "\nVerify every item and its exact requested position in the destination. In requested_position and position use the same normalized rank or relative location for the goal and the observed result respectively. Include visible evidence of the rank or neighboring items in reason. Leave position blank when unconfirmed. A generic confirmation cannot prove order. If order is unclear, request inspection without repeating the action."
            }
        }
    }

    pub(super) fn fields(self) -> &'static [&'static str] {
        match self {
            Self::None => &[],
            Self::Destination => &["item", "destination"],
            Self::Ordered => &["item", "destination", "requested_position", "position"],
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::{Picture, Rect};

    #[test]
    fn label_centers_use_the_current_picture_on_offset_displays() {
        let image = Picture {
            area: Rect {
                x: -400.,
                y: 60.,
                w: 300.,
                h: 200.,
            },
            size: (600, 400),
        };
        let label = Rect {
            x: -300.,
            y: 80.,
            w: 60.,
            h: 20.,
        };
        assert_eq!(image.label_center(label), Some([260, 60]));
        assert_eq!(image.point([260., 60.]), Some(label.center()));
        assert_eq!(image.label_center(Rect::default()), None);
    }

    #[test]
    fn ordered_results_need_position_evidence() {
        use super::Placement;
        use crate::drive::{Verdict, parse_verdict};
        let added = r#"{"verdict":"achieved","reason":"Added","item":"A","destination":"Jobs"}"#;
        assert_eq!(parse_verdict(added, false, Placement::Ordered), None);
        assert_eq!(
            parse_verdict(added, false, Placement::Destination),
            Some(Verdict::Achieved)
        );
        let ordered = r#"{"verdict":"achieved","reason":"A is first","item":"A","destination":"Jobs","requested_position":"1","position":"1"}"#;
        assert_eq!(
            parse_verdict(ordered, false, Placement::Ordered),
            Some(Verdict::Achieved)
        );
        let wrong = ordered.replace(r#""position":"1""#, r#""position":"2""#);
        assert_eq!(parse_verdict(&wrong, false, Placement::Ordered), None);
    }
}
