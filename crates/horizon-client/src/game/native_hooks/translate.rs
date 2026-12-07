use super::*;

/// The loaded language's template for `key` (`Component.translatable`'s lookup), `None` when no
/// language layer defines it. A dedicated server loads `en_us` and the packs on top of it.
fn lookup(key: &str) -> Option<String> {
    horizon_client::lang::has(key).then(|| horizon_client::lang::get(key))
}

/// Helpers for native mods, kept as stable as the hook points. Both `ClientHost::translate` and
/// `ServerHost::translate` forward here.
#[allow(dead_code)]
impl Game<'_> {
    /// The selected language's text for a translation key (`Component.translatable`'s lookup), `None`
    /// when no language layer defines it.
    pub(in crate::game) fn translate(&self, key: &str) -> Option<String> {
        lookup(key)
    }
}

#[cfg(test)]
mod tests {
    use horizon_client::lang::{Language, scoped};

    #[test]
    fn lookup_returns_the_template_with_placeholders_and_none_for_unknown_keys() {
        let fake = Language::of(
            "en_us",
            [("fake.death.generic".to_owned(), "%1$s died".to_owned())],
        );
        let (found, _) = scoped(fake, || {
            (
                super::lookup("fake.death.generic"),
                super::lookup("fake.absent"),
            )
        });
        assert_eq!(found.0.as_deref(), Some("%1$s died"));
        assert_eq!(found.1, None);
    }
}
