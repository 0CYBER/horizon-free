//! What the bundled lang files hold, for tests: proofreaders change a translation at any time
//! (docs/translations.md), so a test expects the file's present text and not a copy of it.

/// `key`'s text in `code`'s lang file, read without `crate::lang`. A key the file lacks fails the test.
pub fn bundled(code: &str, key: &str) -> String {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../horizon-client/assets/horizon/lang")
        .join(format!("{code}.json"));
    let texts: std::collections::HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    texts
        .get(key)
        .unwrap_or_else(|| panic!("{code}.json lacks {key:?}"))
        .clone()
}
