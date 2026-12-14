use super::*;

const MAX_TRANSLATION_ENTRIES: usize = 65_536;
const MAX_TRANSLATION_KEY_BYTES: usize = 256;
const MAX_TRANSLATION_TEXT_BYTES: usize = 32_767;

fn valid_lang_code(code: &str) -> bool {
    (1..=16).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn valid_entries(entries: &[(String, String)]) -> bool {
    entries.len() <= MAX_TRANSLATION_ENTRIES
        && entries.iter().all(|(key, value)| {
            (1..=MAX_TRANSLATION_KEY_BYTES).contains(&key.len())
                && value.len() <= MAX_TRANSLATION_TEXT_BYTES
        })
}

/// The loaded language's template for `key` (`Component.translatable`'s lookup), `None` when no
/// language layer defines it. A dedicated server loads `en_us` and the packs on top of it.
fn lookup(key: &str) -> Option<String> {
    horizon_client::lang::has(key).then(|| horizon_client::lang::get(key))
}

fn set_for_mod(mod_id: &str, code: &str, entries: &[(String, String)]) -> Option<()> {
    if !valid_lang_code(code) || !valid_entries(entries) {
        return None;
    }
    horizon_client::lang::set_mod_entries(mod_id, code, entries);
    Some(())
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

    /// Replaces the calling mod's runtime translation entries for language `code`.
    pub(in crate::game) fn set_translations(
        &self,
        code: &str,
        entries: &[(String, String)],
    ) -> Option<()> {
        let mod_id = mod_api::content::crash::current_native_mod()?;
        set_for_mod(mod_id, code, entries)
    }

    /// Clears all runtime translation entries registered by the calling mod.
    pub(in crate::game) fn clear_translations(&self) -> Option<()> {
        let mod_id = mod_api::content::crash::current_native_mod()?;
        horizon_client::lang::clear_mod_entries(mod_id);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use horizon_client::lang::{Language, clear_mod_entries, scoped, set};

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

    #[test]
    fn set_translations_enforces_limits_before_mutating_and_lookup_reads_entries() {
        struct Cleanup;
        impl Drop for Cleanup {
            fn drop(&mut self) {
                clear_mod_entries("translate_test_mod");
            }
        }
        let _cleanup = Cleanup;

        set(Language::of(
            "en_us",
            [("translate.test.key".into(), "Pack".into())],
        ));

        // Invalid language codes are rejected without changing state.
        assert_eq!(super::set_for_mod("translate_test_mod", "", &[]), None);
        assert_eq!(super::set_for_mod("translate_test_mod", "EN_US", &[]), None);
        assert_eq!(super::set_for_mod("translate_test_mod", "en-us", &[]), None);
        assert_eq!(
            super::set_for_mod("translate_test_mod", "a".repeat(17).as_str(), &[]),
            None
        );

        // Invalid keys and texts are rejected before anything changes.
        assert_eq!(
            super::set_for_mod(
                "translate_test_mod",
                "en_us",
                &[
                    ("translate.test.key".into(), "Should Not Apply".into()),
                    ("".into(), "empty key".into()),
                ],
            ),
            None
        );
        assert_eq!(super::lookup("translate.test.key").as_deref(), Some("Pack"));

        assert_eq!(
            super::set_for_mod(
                "translate_test_mod",
                "en_us",
                &[("k".repeat(257), "too long key".into())],
            ),
            None
        );
        assert_eq!(
            super::set_for_mod(
                "translate_test_mod",
                "en_us",
                &[("translate.test.key".into(), "v".repeat(32_768))],
            ),
            None
        );

        // Valid entries apply and are visible through `lookup`, then clear restores pack text.
        assert_eq!(
            super::set_for_mod(
                "translate_test_mod",
                "en_us",
                &[
                    ("translate.test.key".into(), "Mod %s".into()),
                    ("translate.test.added".into(), "Added".into()),
                ],
            ),
            Some(())
        );
        assert_eq!(
            super::lookup("translate.test.key").as_deref(),
            Some("Mod %s")
        );
        assert_eq!(
            super::lookup("translate.test.added").as_deref(),
            Some("Added")
        );

        clear_mod_entries("translate_test_mod");
        assert_eq!(super::lookup("translate.test.key").as_deref(), Some("Pack"));
        assert_eq!(super::lookup("translate.test.added"), None);
    }
}
