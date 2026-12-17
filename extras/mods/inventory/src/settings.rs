//! Settings, keybind registration, and legacy `horizon-extras.txt` preference parsing
//! for the built-in `horizon_inventory` client mod.

use mod_api::{ClientHost, KeyConflictContext, KeyRegistration, Registrar, SettingSpec};

pub const MOD_ID: &str = "horizon_inventory";
pub const KEY_MOUSE_TWEAKS: &str = "mouse_tweaks";
pub const KEY_MOUSE_TWEAKS_WHEEL: &str = "mouse_tweaks_wheel";
pub const KEY_SORT: &str = "sort";
pub const KEYBIND_SORT: &str = "sort";

/// Effective runtime preferences for `horizon_inventory`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub mouse_tweaks: bool,
    pub mouse_tweaks_wheel: bool,
    pub sort: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            mouse_tweaks: true,
            mouse_tweaks_wheel: true,
            sort: true,
        }
    }
}

/// Values extracted from a legacy `horizon-extras.txt` file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LegacyExtras {
    pub mouse_tweaks: Option<bool>,
    pub mouse_tweaks_wheel: Option<bool>,
    pub sort: Option<bool>,
    pub sort_key: Option<String>,
}

/// Register the mod's settings and keybind during `register`.
pub fn register(reg: &mut dyn Registrar) {
    let mut mt = SettingSpec::toggle(KEY_MOUSE_TWEAKS, "horizon.extras.mouse_tweaks", true);
    mt.tooltip = Some("horizon.extras.mouse_tweaks.tooltip".into());
    let _ = reg.register_setting(mt);

    let mut wheel = SettingSpec::toggle(
        KEY_MOUSE_TWEAKS_WHEEL,
        "horizon.extras.mouse_tweaks_wheel",
        true,
    );
    wheel.tooltip = Some("horizon.extras.mouse_tweaks_wheel.tooltip".into());
    let _ = reg.register_setting(wheel);

    let mut sort = SettingSpec::toggle(KEY_SORT, "horizon.extras.sort", true);
    sort.tooltip = Some("horizon.extras.sort.tooltip".into());
    let _ = reg.register_setting(sort);

    let mut sort_key =
        KeyRegistration::new(KEYBIND_SORT, "key.keyboard.unknown").context(KeyConflictContext::Gui);
    sort_key.label = "horizon.extras.sort_key".into();
    sort_key.category = "horizon.extras.header.inventory".into();
    reg.register_key_mapping(sort_key);
}

/// Parse legacy `horizon-extras.txt` keys relevant to Mouse Tweaks and sorting.
pub fn parse_legacy_extras(text: &str) -> LegacyExtras {
    let mut out = LegacyExtras::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        let parse_bool = |s: &str| match s {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        };
        match key {
            "mouseTweaks" => {
                if let Some(b) = parse_bool(val) {
                    out.mouse_tweaks = Some(b);
                }
            }
            "mouseTweaksWheel" => {
                if let Some(b) = parse_bool(val) {
                    out.mouse_tweaks_wheel = Some(b);
                }
            }
            "sort" => {
                if let Some(b) = parse_bool(val) {
                    out.sort = Some(b);
                }
            }
            "sortKey" if val.starts_with("key.") && !val.contains(char::is_whitespace) => {
                out.sort_key = Some(val.to_owned());
            }
            _ => {}
        }
    }
    out
}

/// Read the active preferences from the host's mod settings (falling back to defaults when unset).
pub fn read_preferences(host: &dyn ClientHost) -> Preferences {
    let read_bool = |key: &str, default: bool| -> bool {
        match host.setting(MOD_ID, key).as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => default,
        }
    };
    Preferences {
        mouse_tweaks: read_bool(KEY_MOUSE_TWEAKS, true),
        mouse_tweaks_wheel: read_bool(KEY_MOUSE_TWEAKS_WHEEL, true),
        sort: read_bool(KEY_SORT, true),
    }
}

/// Resolve legacy `horizon-extras.txt` preferences into effective feature flags when a user
/// previously enabled only Mouse Tweaks or only Sorting.
pub fn resolve_legacy_preferences(legacy: &LegacyExtras) -> Preferences {
    let has_any = legacy.mouse_tweaks.is_some() || legacy.sort.is_some();
    if !has_any {
        return Preferences::default();
    }
    let mt = legacy.mouse_tweaks.unwrap_or(false);
    let sort = legacy.sort.unwrap_or(false);
    Preferences {
        mouse_tweaks: mt,
        mouse_tweaks_wheel: legacy.mouse_tweaks_wheel.unwrap_or(true),
        sort,
    }
}

/// Seed only missing preferences when upgrading an existing opt-in.
pub fn legacy_preferences(
    text: &str,
    setting: &mut dyn FnMut(&str, bool),
    binding: &mut dyn FnMut(&str, String),
) {
    let legacy = parse_legacy_extras(text);
    let prefs = resolve_legacy_preferences(&legacy);
    setting(KEY_MOUSE_TWEAKS, prefs.mouse_tweaks);
    setting(KEY_MOUSE_TWEAKS_WHEEL, prefs.mouse_tweaks_wheel);
    setting(KEY_SORT, prefs.sort);
    if let Some(key) = legacy.sort_key {
        binding(KEYBIND_SORT, key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_parse_distinguishes_mouse_tweaks_only_from_sort_only() {
        let mt_only = parse_legacy_extras("mouseTweaks:true\nmouseTweaksWheel:false\nsort:false\n");
        let prefs = resolve_legacy_preferences(&mt_only);
        assert!(prefs.mouse_tweaks);
        assert!(!prefs.mouse_tweaks_wheel);
        assert!(!prefs.sort);

        let sort_only =
            parse_legacy_extras("mouseTweaks:false\nsort:true\nsortKey:key.keyboard.r\n");
        let prefs = resolve_legacy_preferences(&sort_only);
        assert!(!prefs.mouse_tweaks);
        assert!(prefs.mouse_tweaks_wheel);
        assert!(prefs.sort);
        assert_eq!(sort_only.sort_key.as_deref(), Some("key.keyboard.r"));

        // Invalid sortKey values are rejected.
        let invalid = parse_legacy_extras("sortKey:not_a_key\nsortKey:key.bad space\n");
        assert_eq!(invalid.sort_key, None);
    }
}
