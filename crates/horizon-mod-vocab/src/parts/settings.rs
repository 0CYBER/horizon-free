use super::*;
/// Owner-bound settings retained for the client's mod pages and typed reads.
pub fn settings() -> Lookup<[(&'static str, crate::SettingSpec)]> {
    installed_field(&[], |installed| &installed.keys.settings)
}

/// The setting `key` mod `mod_id` registered, if any.
pub fn setting(mod_id: &str, key: &str) -> Option<std::borrow::Cow<'static, crate::SettingSpec>> {
    settings()
        .iter()
        .find(|(owner, spec)| *owner == mod_id && spec.key == key)
        .map(|(_, spec)| {
            #[cfg(any(test, feature = "testing"))]
            return std::borrow::Cow::Owned(spec.clone());
            #[cfg(not(any(test, feature = "testing")))]
            std::borrow::Cow::Borrowed(spec)
        })
}

/// The category mod `mod_id` gave its setting `key`, if any.
pub fn setting_category(mod_id: &str, key: &str) -> Option<String> {
    installed().and_then(|installed| {
        installed
            .keys
            .setting_categories
            .iter()
            .find(|(owner, k, _)| *owner == mod_id && k.as_str() == key)
            .map(|(_, _, category)| category.clone())
    })
}

/// The visibility rule mod `mod_id` gave its setting `key`, if any: the earlier setting's key and
/// the value it must hold for `key` to appear on the mod's page.
pub fn setting_visibility(mod_id: &str, key: &str) -> Option<(String, crate::SettingValue)> {
    installed().and_then(|installed| {
        installed
            .keys
            .setting_visibility
            .iter()
            .find(|(owner, k, _, _)| *owner == mod_id && k.as_str() == key)
            .map(|(_, _, when_key, when_value)| (when_key.clone(), *when_value))
    })
}

/// Registrar operations for settings.
pub trait SettingsRegistrar {
    /// Register a setting shown on the calling mod's page in Options > Mods (NeoForge's
    /// `ModConfigSpec` entries). Called from `Hooks::register`; client settings only. A setting
    /// [`SettingSpec::check`](crate::SettingSpec::check) refuses, or a key the mod registered
    /// already, is not registered and comes back as the error. A key that is a leaf and also a
    /// dotted prefix of another of the mod's keys (or the reverse) is refused as `InvalidKey`,
    /// so `render` and `render.fog` cannot both register.
    fn register_setting(&mut self, setting: crate::SettingSpec) -> Result<(), crate::SettingError>;
    /// Give a setting the mod registered already a section on its page in Options > Mods:
    /// settings sharing a category are drawn under one heading, in registration order.
    /// Called from `Hooks::register`, after `register_setting` for the same key; a key
    /// the calling mod never registered, or an empty category, is refused.
    fn categorize_setting(
        &mut self,
        key: &str,
        category: &str,
    ) -> Result<(), crate::CategorizeSettingError>;
    /// Show a setting the mod registered already on its page in Options > Mods only when an
    /// earlier registered setting `when_key` equals `when_value`.
    ///
    /// Called from `Hooks::register`, after registering both settings: `when_key` must have been
    /// registered earlier than `key` by the calling mod (which also prevents cycles), and
    /// `when_value` must fit `when_key`'s kind and bounds. A hidden setting's saved value stays
    /// untouched on disk and remains readable by the mod. A later call for the same `key`
    /// replaces its earlier rule.
    fn show_setting_when_choice(
        &mut self,
        key: &str,
        when_key: &str,
        when_value: crate::SettingValue,
    ) -> Result<(), crate::ShowSettingError>;
}
