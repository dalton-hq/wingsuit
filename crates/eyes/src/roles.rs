//! Accessibility roles, as cua-driver reports them (`docs/reference/cua-driver-mcp.md`).

/// Roles worth offering to the picker. `AXButton`, `AXTextArea` and
/// `AXMenuButton` are seen in captured fixtures; the rest are the standard
/// macOS role strings the same driver passes through unchanged.
pub const ACTIONABLE_ROLES: &[&str] = &[
    "AXButton",
    "AXMenuItem",
    "AXLink",
    "AXTextField",
    "AXTextArea",
    "AXSearchField",
    "AXCheckBox",
    "AXRadioButton",
    "AXPopUpButton",
    "AXComboBox",
    "AXTab",
    "AXCell",
    "AXRow",
    "AXSlider",
    "AXDisclosureTriangle",
    "AXMenuButton",
];

/// A short, lowercase name for a role: `AXButton` → `button`, `AXTextField` → `field`.
pub fn short_role(role: &str) -> &str {
    match role {
        "AXButton" => "button",
        "AXMenuItem" => "menu item",
        "AXLink" => "link",
        "AXTextField" => "field",
        "AXTextArea" => "area",
        "AXSearchField" => "search",
        "AXCheckBox" => "checkbox",
        "AXRadioButton" => "radio",
        "AXPopUpButton" => "popup",
        "AXComboBox" => "combo",
        "AXTab" => "tab",
        "AXCell" => "cell",
        "AXRow" => "row",
        "AXSlider" => "slider",
        "AXDisclosureTriangle" => "disclosure",
        "AXMenuButton" => "menu",
        "AXScrollArea" => "scroll",
        "AXStaticText" => "text",
        other => other.strip_prefix("AX").unwrap_or(other),
    }
}
