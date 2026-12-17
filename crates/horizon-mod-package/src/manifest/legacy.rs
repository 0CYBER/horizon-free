//! Legacy settings carry-over metadata for built-in mod manifests.

use super::{MANIFEST, Manifest};
use serde::Deserialize;

/// One legacy settings entry (`{ file = "horizon-extras.txt", key = "mouseTweaks" }`)
/// that enables a built-in mod once when `horizon-mods.txt` has no preference yet.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LegacyEnabledFrom {
    /// Plain file name directly inside the game directory (no path separators or `..`).
    pub file: String,
    /// Key before `:` in that file whose `true` value enables this built-in mod.
    pub key: String,
}

pub(super) fn default_true() -> bool {
    true
}

pub(super) fn validate_builtin_fields(m: &Manifest) -> Result<(), String> {
    if !m.builtin && !m.default_enabled {
        return Err(format!(
            "{MANIFEST}: default_enabled requires builtin = true"
        ));
    }
    if !m.builtin && !m.legacy_enabled_from.is_empty() {
        return Err(format!(
            "{MANIFEST}: legacy_enabled_from requires builtin = true"
        ));
    }
    for entry in &m.legacy_enabled_from {
        let mut comps = std::path::Path::new(&entry.file).components();
        let plain_file = matches!(
            (comps.next(), comps.next()),
            (Some(std::path::Component::Normal(_)), None)
        ) && !entry.file.contains('/')
            && !entry.file.contains('\\');
        if entry.file.is_empty() || !plain_file {
            return Err(format!(
                "{MANIFEST}: legacy_enabled_from.file {:?} must be a plain filename inside the game directory",
                entry.file
            ));
        }
        if entry.key.is_empty()
            || entry
                .key
                .chars()
                .any(|c| c == ':' || c.is_whitespace() || c.is_control())
        {
            return Err(format!(
                "{MANIFEST}: legacy_enabled_from.key {:?} must be a non-empty key without ':' or whitespace",
                entry.key
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Manifest;

    #[test]
    fn legacy_enabled_from_requires_builtin_and_valid_file_and_key() {
        let base = "id = 'horizon_inventory'\nname = 'Inventory'\nversion = '0.1.0'\napi = '0.2'\nside = 'client'\ncapabilities = ['registries']\n";
        let ok = format!(
            "{base}builtin = true\ndefault_enabled = false\nlegacy_enabled_from = [{{ file = 'horizon-extras.txt', key = 'mouseTweaks' }}]\n"
        );
        let parsed = Manifest::parse(&ok).unwrap();
        assert!(parsed.builtin);
        assert!(!parsed.default_enabled);
        assert_eq!(parsed.legacy_enabled_from.len(), 1);
        assert_eq!(parsed.legacy_enabled_from[0].file, "horizon-extras.txt");
        assert_eq!(parsed.legacy_enabled_from[0].key, "mouseTweaks");

        assert!(
            Manifest::parse(&format!("{base}default_enabled = false\n"))
                .err()
                .unwrap()
                .contains("default_enabled requires builtin = true")
        );
        assert!(
            Manifest::parse(&format!(
                "{base}legacy_enabled_from = [{{ file = 'horizon-extras.txt', key = 'sort' }}]\n"
            ))
            .err()
            .unwrap()
            .contains("legacy_enabled_from requires builtin = true")
        );

        for bad in [
            "builtin = true\nlegacy_enabled_from = [{ file = '../secrets.txt', key = 'sort' }]\n",
            "builtin = true\nlegacy_enabled_from = [{ file = 'sub/extras.txt', key = 'sort' }]\n",
            "builtin = true\nlegacy_enabled_from = [{ file = '', key = 'sort' }]\n",
            "builtin = true\nlegacy_enabled_from = [{ file = 'horizon-extras.txt', key = '' }]\n",
            "builtin = true\nlegacy_enabled_from = [{ file = 'horizon-extras.txt', key = 'a:b' }]\n",
        ] {
            assert!(
                Manifest::parse(&format!("{base}{bad}")).is_err(),
                "expected refusal for {bad:?}"
            );
        }
    }
}
