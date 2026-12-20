//! The driver works the same for every app: nothing in its code is keyed on one. What it knows
//! about an app it reads from the app or from macOS (LaunchServices, the accessibility tree).
//! Its tests may name apps.

use std::path::Path;

fn visit(dir: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).expect("read src") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            visit(&path, found);
            continue;
        }
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("read file");
        // A file's own tests sit at its end, after the module's test marker.
        let code = text.split("#[cfg(test)]\nmod ").next().unwrap_or(&text);
        for (n, line) in code.lines().enumerate() {
            let line = line.trim_start();
            if line.starts_with("//") {
                continue;
            }
            // A bundle id in a string: reverse-DNS, quoted.
            if ["\"com.", "\"org.", "\"company.", "\"net.", "\"io."]
                .iter()
                .any(|p| line.to_ascii_lowercase().contains(p))
            {
                found.push(format!("{}:{}: {line}", path.display(), n + 1));
            }
        }
    }
}

#[test]
fn hands_code_names_no_bundle_id() {
    let mut found = Vec::new();
    visit(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    assert!(found.is_empty(), "{found:#?}");
}
