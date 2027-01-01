// game-module-cfg: feature = "horizon-extras"
//! Horizon's destination for the pause menu's Report Bugs button.

use horizon_hooks::mod_links::{self, Links};

/// Returns the registered built-in `horizon` product's report link, if present.
pub(in crate::game) fn product_bugs_link() -> Option<String> {
    product_bugs_link_from(mod_links::engine::all())
}

fn product_bugs_link_from(links: &[&Links]) -> Option<String> {
    links
        .iter()
        .find(|entry| entry.id == "horizon")
        .and_then(|entry| entry.issues)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::product_bugs_link_from;
    use horizon_hooks::mod_links::Links;

    #[test]
    fn bug_report_link_preserves_url_and_fallback() {
        let minecraft = Links {
            id: "minecraft",
            license: None,
            homepage: None,
            issues: Some("https://example.org/minecraft"),
        };
        let horizon = Links {
            id: "horizon",
            issues: Some("https://example.org/help?source=game#report"),
            ..minecraft
        };
        assert_eq!(product_bugs_link_from(&[&minecraft]), None);
        assert_eq!(
            product_bugs_link_from(&[&minecraft, &horizon]).as_deref(),
            Some("https://example.org/help?source=game#report")
        );
        let no_report = Links {
            issues: None,
            ..horizon
        };
        assert_eq!(product_bugs_link_from(&[&no_report]), None);
    }
}
