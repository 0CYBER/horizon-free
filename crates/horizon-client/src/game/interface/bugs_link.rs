// game-module-cfg: feature = "horizon-extras"
//! Horizon's issue tracker destination for the pause menu's Report Bugs button.

use horizon_hooks::mod_links::{self, Links};

/// Returns `<issues>/new` for the registered built-in `horizon` product entry, if present.
pub(in crate::game) fn product_bugs_link() -> Option<String> {
    product_bugs_link_from(mod_links::engine::all())
}

fn product_bugs_link_from(links: &[&Links]) -> Option<String> {
    let tracker = links
        .iter()
        .find(|entry| entry.id == "horizon")
        .and_then(|entry| entry.issues)?;
    Some(format!("{}/new", tracker.trim_end_matches('/')))
}

#[cfg(test)]
mod tests {
    use super::product_bugs_link_from;
    use horizon_hooks::mod_links::Links;

    #[test]
    fn report_bugs_uses_the_product_tracker_only_when_available() {
        let minecraft = Links {
            id: "minecraft",
            license: None,
            homepage: None,
            issues: Some("https://example.org/minecraft"),
        };
        let horizon = Links {
            id: "horizon",
            issues: Some("https://example.org/project/issues/"),
            ..minecraft
        };
        assert_eq!(product_bugs_link_from(&[&minecraft]), None);
        assert_eq!(
            product_bugs_link_from(&[&minecraft, &horizon]).as_deref(),
            Some("https://example.org/project/issues/new")
        );
    }
}
