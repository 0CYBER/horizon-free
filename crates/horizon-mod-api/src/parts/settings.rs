//! Concrete authoring extracted verbatim from the vocabulary layer.
use super::*;

/// Fixtures that tests of other crates use to install Parts.
#[cfg(any(test, feature = "testing"))]
pub mod tests {
    #[cfg(test)]
    use crate::*;

    #[test]
    pub(crate) fn settings_are_owned_and_bad_or_duplicate_ones_are_refused() {
        let mut registrar = super::PartRegistrar::new("first");
        assert_eq!(
            registrar.register_setting(SettingSpec::toggle("on", "first.on", true)),
            Ok(())
        );
        assert_eq!(
            registrar.register_setting(SettingSpec::toggle("on", "first.on", false)),
            Err(SettingError::Duplicate("on".into()))
        );
        assert_eq!(
            registrar.register_setting(SettingSpec::range(
                "speed",
                "first.speed",
                1.0,
                0.0,
                0.1,
                0.5
            )),
            Err(SettingError::EmptyRange)
        );
        registrar.mod_id = "second";
        assert_eq!(
            registrar.register_setting(SettingSpec::toggle("on", "second.on", false)),
            Ok(())
        );
        let owners: Vec<_> = registrar
            .parts
            .settings
            .iter()
            .map(|(owner, s)| (*owner, s.key.as_str()))
            .collect();
        assert_eq!(owners, [("first", "on"), ("second", "on")]);
        assert!(
            registrar.refused.is_empty(),
            "a refused setting is the mod's error, not startup's"
        );
    }

    #[test]
    fn a_setting_key_conflict_names_both_keys_on_the_owners_page() {
        struct Settings;
        impl Hooks for Settings {
            fn subscribed(&self) -> &'static [Option<HookId>] {
                &[]
            }
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                let toggle = |key| SettingSpec::toggle(key, "test.label", true);
                r.register_setting(toggle("fog")).unwrap();
                let _ = r.register_setting(toggle("fog.enabled"));
            }
        }
        let mods = [ModEntry::new("weather", Box::new(Settings))];
        crate::__private::install_parts(&mods, &crate::parts::tests::rule_schema(), |_| false)
            .unwrap();
        assert_eq!(
            crate::__private::registration_warnings("weather"),
            [LoadingMessage::new(
                "horizon.mods.warning.setting.conflict",
                &["fog.enabled", "fog"]
            )]
        );
    }

    #[test]
    pub(crate) fn nested_setting_keys_refuse_a_leaf_prefix_collision() {
        let mut registrar = super::PartRegistrar::new("first");
        let toggle = |key: &str| SettingSpec::toggle(key, "first.label", true);
        assert_eq!(
            registrar.register_setting(toggle("render.fog.enabled")),
            Ok(())
        );
        assert_eq!(
            registrar.register_setting(toggle("render.fog.color")),
            Ok(())
        );
        assert_eq!(
            registrar.register_setting(toggle("render")),
            Err(SettingError::InvalidKey("render".into()))
        );
        assert_eq!(
            registrar.register_setting(toggle("render.fog")),
            Err(SettingError::InvalidKey("render.fog".into()))
        );
        assert_eq!(
            registrar.register_setting(toggle("render.fog.enabled.deep")),
            Err(SettingError::InvalidKey("render.fog.enabled.deep".into()))
        );
        assert_eq!(registrar.register_setting(toggle("render2.x")), Ok(()));
        assert_eq!(
            registrar.register_setting(toggle("render.foggy.enabled")),
            Ok(())
        );
        let keys: Vec<_> = registrar
            .parts
            .settings
            .iter()
            .map(|(_, s)| s.key.as_str())
            .collect();
        assert_eq!(
            keys,
            [
                "render.fog.enabled",
                "render.fog.color",
                "render2.x",
                "render.foggy.enabled"
            ]
        );

        let mut other = super::PartRegistrar::new("second");
        assert_eq!(
            other.register_setting(SettingSpec::toggle("render", "second.label", true)),
            Ok(())
        );
        assert_eq!(
            other.register_setting(SettingSpec::toggle("render.fog", "second.label", true)),
            Err(SettingError::InvalidKey("render.fog".into()))
        );
        let keys: Vec<_> = other
            .parts
            .settings
            .iter()
            .map(|(_, s)| s.key.as_str())
            .collect();
        assert_eq!(keys, ["render"]);

        registrar.mod_id = "second";
        assert_eq!(
            registrar.register_setting(SettingSpec::toggle("render.fog", "second.label", true)),
            Ok(())
        );
    }

    #[test]
    pub(crate) fn categories_are_owned_and_unknown_or_empty_ones_are_refused() {
        let mut registrar = super::PartRegistrar::new("first");
        registrar
            .register_setting(SettingSpec::toggle("on", "first.on", true))
            .unwrap();
        registrar
            .register_setting(SettingSpec::toggle("off", "first.off", false))
            .unwrap();
        assert_eq!(registrar.categorize_setting("on", "first.group"), Ok(()));
        assert_eq!(
            registrar.categorize_setting("on", ""),
            Err(CategorizeSettingError::EmptyCategory)
        );
        assert_eq!(
            registrar.categorize_setting("missing", "first.group"),
            Err(CategorizeSettingError::UnknownSetting("missing".into()))
        );
        // A later call replaces the category instead of adding a second entry.
        assert_eq!(registrar.categorize_setting("on", "first.other"), Ok(()));
        assert_eq!(
            registrar.parts.setting_categories,
            [("first", "on".to_owned(), "first.other".to_owned())]
        );
        // Another mod cannot categorize the first mod's setting.
        registrar.mod_id = "second";
        assert_eq!(
            registrar.categorize_setting("on", "second.group"),
            Err(CategorizeSettingError::UnknownSetting("on".into()))
        );
        assert_eq!(registrar.parts.setting_categories.len(), 1);
    }

    #[test]
    pub(crate) fn builder_output_registers_categorizes_and_collides_like_hand_written_specs() {
        let mut registrar = super::PartRegistrar::new("first");
        let mut builder = SettingSpecBuilder::new("first");
        builder.group("render", |builder| {
            builder.group("fog", |builder| {
                builder.toggle("enabled", true);
            });
            builder.range("distance", 2.0, 32.0, 1.0, 12.0);
        });
        builder.toggle("zoom", true);
        for built in builder.build() {
            let key = built.spec.key.clone();
            assert_eq!(registrar.register_setting(built.spec), Ok(()));
            if let Some(category) = built.category {
                assert_eq!(registrar.categorize_setting(&key, &category), Ok(()));
            }
        }
        assert_eq!(
            registrar.parts.setting_categories,
            [
                (
                    "first",
                    "render.fog.enabled".to_owned(),
                    "first.setting.render".to_owned()
                ),
                (
                    "first",
                    "render.distance".to_owned(),
                    "first.setting.render".to_owned()
                ),
            ]
        );
        assert_eq!(
            registrar.register_setting(SettingSpec::toggle("render.fog.enabled", "first.x", false)),
            Err(SettingError::Duplicate("render.fog.enabled".into()))
        );
        assert_eq!(
            registrar.register_setting(SettingSpec::toggle("render", "first.x", true)),
            Err(SettingError::InvalidKey("render".into()))
        );

        let mut duplicates = super::PartRegistrar::new("first");
        let mut builder = SettingSpecBuilder::new("first");
        builder.toggle("same", true);
        builder.toggle("same", false);
        let mut built = builder.build().into_iter();
        assert_eq!(
            duplicates.register_setting(built.next().unwrap().spec),
            Ok(())
        );
        assert_eq!(
            duplicates.register_setting(built.next().unwrap().spec),
            Err(SettingError::Duplicate("same".into()))
        );

        let mut clash = super::PartRegistrar::new("first");
        let mut builder = SettingSpecBuilder::new("first");
        builder.toggle("render", true);
        builder.group("render", |builder| {
            builder.toggle("fog", true);
        });
        let mut built = builder.build().into_iter();
        assert_eq!(clash.register_setting(built.next().unwrap().spec), Ok(()));
        assert_eq!(
            clash.register_setting(built.next().unwrap().spec),
            Err(SettingError::InvalidKey("render.fog".into()))
        );
    }

    #[test]
    pub(crate) fn setting_rows_can_depend_on_an_earlier_choice() {
        let mut registrar = super::PartRegistrar::new("first");
        registrar
            .register_setting(SettingSpec::choice("mode", "first.mode", ["a", "b"], 0))
            .unwrap();
        registrar
            .register_setting(SettingSpec::toggle("advanced", "first.advanced", false))
            .unwrap();
        registrar
            .register_setting(SettingSpec::range(
                "strength",
                "first.strength",
                -1.0,
                2.0,
                0.5,
                0.0,
            ))
            .unwrap();
        registrar
            .register_setting(SettingSpec::color("tint", "first.tint", 0xFF0000))
            .unwrap();

        // Unknown setting or unknown controlling setting is refused.
        assert_eq!(
            registrar.show_setting_when_choice("missing", "mode", SettingValue::Choice(1)),
            Err(ShowSettingError::UnknownSetting("missing".into()))
        );
        assert_eq!(
            registrar.show_setting_when_choice("advanced", "missing", SettingValue::Toggle(true)),
            Err(ShowSettingError::UnknownSetting("missing".into()))
        );

        // Self-reference and forward references (which could form cycles) are refused.
        assert_eq!(
            registrar.show_setting_when_choice("mode", "mode", SettingValue::Choice(0)),
            Err(ShowSettingError::NotEarlier {
                setting: "mode".into(),
                when_key: "mode".into(),
            })
        );
        assert_eq!(
            registrar.show_setting_when_choice("mode", "advanced", SettingValue::Toggle(true)),
            Err(ShowSettingError::NotEarlier {
                setting: "mode".into(),
                when_key: "advanced".into(),
            })
        );

        // Values that do not fit the controlling setting's kind or bounds are refused.
        assert_eq!(
            registrar.show_setting_when_choice("advanced", "mode", SettingValue::Choice(2)),
            Err(ShowSettingError::InvalidValue)
        );
        assert_eq!(
            registrar.show_setting_when_choice("advanced", "mode", SettingValue::Toggle(true)),
            Err(ShowSettingError::InvalidValue)
        );
        assert_eq!(
            registrar.show_setting_when_choice("tint", "strength", SettingValue::Range(3.0)),
            Err(ShowSettingError::InvalidValue)
        );
        assert_eq!(
            registrar.show_setting_when_choice("tint", "strength", SettingValue::Range(f64::NAN)),
            Err(ShowSettingError::InvalidValue)
        );

        // Valid rules succeed across kinds, and a later call replaces the earlier rule.
        assert_eq!(
            registrar.show_setting_when_choice("advanced", "mode", SettingValue::Choice(0)),
            Ok(())
        );
        assert_eq!(
            registrar.show_setting_when_choice("advanced", "mode", SettingValue::Choice(1)),
            Ok(())
        );
        assert_eq!(
            registrar.show_setting_when_choice("strength", "advanced", SettingValue::Toggle(true)),
            Ok(())
        );
        assert_eq!(
            registrar.show_setting_when_choice("tint", "strength", SettingValue::Range(0.0)),
            Ok(())
        );
        assert_eq!(
            registrar.parts.setting_visibility,
            [
                (
                    "first",
                    "advanced".to_owned(),
                    "mode".to_owned(),
                    SettingValue::Choice(1),
                ),
                (
                    "first",
                    "strength".to_owned(),
                    "advanced".to_owned(),
                    SettingValue::Toggle(true),
                ),
                (
                    "first",
                    "tint".to_owned(),
                    "strength".to_owned(),
                    SettingValue::Range(0.0),
                ),
            ]
        );

        // Another mod cannot reference or configure the first mod's settings.
        registrar.mod_id = "second";
        registrar
            .register_setting(SettingSpec::toggle("other", "second.other", false))
            .unwrap();
        assert_eq!(
            registrar.show_setting_when_choice("other", "mode", SettingValue::Choice(1)),
            Err(ShowSettingError::UnknownSetting("mode".into()))
        );
        assert_eq!(
            registrar.show_setting_when_choice("advanced", "other", SettingValue::Toggle(true)),
            Err(ShowSettingError::UnknownSetting("advanced".into()))
        );
        assert_eq!(registrar.parts.setting_visibility.len(), 3);
    }
}

/// A mod may discard the registration error. Keep the key and reason for its
/// Mods page without publishing the player's value or the mod's default text.
fn invalid_setting(
    spec: &crate::SettingSpec,
    error: &crate::SettingError,
) -> crate::LoadingMessage {
    use crate::{LoadingMessage, SettingError, SettingKind};
    let message = match error {
        SettingError::InvalidKey(_) => {
            let key: String = spec
                .key
                .chars()
                .take(crate::SETTING_KEY_MAX + 1)
                .flat_map(char::escape_debug)
                .collect();
            return LoadingMessage::new(
                "horizon.mods.warning.setting.key",
                &[&key, &crate::SETTING_KEY_MAX.to_string()],
            );
        }
        SettingError::EmptyLabel => "horizon.mods.warning.setting.label",
        SettingError::InvalidChoice => "horizon.mods.warning.setting.choice",
        SettingError::EmptyRange => "horizon.mods.warning.setting.range",
        SettingError::InvalidStep => "horizon.mods.warning.setting.step",
        SettingError::DefaultOutOfRange
            if matches!(
                &spec.kind,
                SettingKind::TextLine { .. } | SettingKind::TextList { .. }
            ) =>
        {
            return LoadingMessage::new(
                "horizon.mods.warning.setting.text",
                &[
                    &spec.key,
                    &crate::SETTING_TEXT_MAX.to_string(),
                    &crate::SETTING_LIST_MAX.to_string(),
                ],
            );
        }
        SettingError::DefaultOutOfRange => "horizon.mods.warning.setting.default",
        SettingError::ColorAlpha => "horizon.mods.warning.setting.color",
        _ => "horizon.mods.warning.setting.invalid",
    };
    LoadingMessage::new(message, &[&spec.key])
}

impl SettingsRegistrar for PartRegistrar {
    fn register_setting(&mut self, setting: crate::SettingSpec) -> Result<(), crate::SettingError> {
        if let Err(error) = setting.check() {
            self.registration_warning(invalid_setting(&setting, &error));
            return Err(error);
        }
        if self
            .parts
            .settings
            .iter()
            .any(|(owner, prior)| *owner == self.mod_id && prior.key == setting.key)
        {
            self.registration_warning(crate::LoadingMessage::new(
                "horizon.mods.warning.setting.duplicate",
                &[&setting.key],
            ));
            return Err(crate::SettingError::Duplicate(setting.key));
        }
        let collision = self.parts.settings.iter().find(|(owner, prior)| {
            if *owner != self.mod_id {
                return false;
            }
            let prior_key = prior.key.as_str();
            let new_key = setting.key.as_str();
            prior_key
                .strip_prefix(new_key)
                .is_some_and(|rest| rest.starts_with('.'))
                || new_key
                    .strip_prefix(prior_key)
                    .is_some_and(|rest| rest.starts_with('.'))
        });
        if let Some((_, prior)) = collision {
            self.registration_warning(crate::LoadingMessage::new(
                "horizon.mods.warning.setting.conflict",
                &[&setting.key, &prior.key],
            ));
            return Err(crate::SettingError::InvalidKey(setting.key));
        }
        self.parts.settings.push((self.mod_id, setting));
        Ok(())
    }
    fn categorize_setting(
        &mut self,
        key: &str,
        category: &str,
    ) -> Result<(), crate::CategorizeSettingError> {
        if category.is_empty() {
            return Err(crate::CategorizeSettingError::EmptyCategory);
        }
        if !self
            .parts
            .settings
            .iter()
            .any(|(owner, spec)| *owner == self.mod_id && spec.key.as_str() == key)
        {
            return Err(crate::CategorizeSettingError::UnknownSetting(
                key.to_owned(),
            ));
        }
        if let Some(entry) = self
            .parts
            .setting_categories
            .iter_mut()
            .find(|(owner, k, _)| *owner == self.mod_id && k.as_str() == key)
        {
            entry.2 = category.to_owned();
        } else {
            self.parts
                .setting_categories
                .push((self.mod_id, key.to_owned(), category.to_owned()));
        }
        Ok(())
    }
    fn show_setting_when_choice(
        &mut self,
        key: &str,
        when_key: &str,
        when_value: crate::SettingValue,
    ) -> Result<(), crate::ShowSettingError> {
        let Some(key_index) = self
            .parts
            .settings
            .iter()
            .position(|(owner, spec)| *owner == self.mod_id && spec.key.as_str() == key)
        else {
            return Err(crate::ShowSettingError::UnknownSetting(key.to_owned()));
        };
        let Some((when_index, (_, when_spec))) = self
            .parts
            .settings
            .iter()
            .enumerate()
            .find(|(_, (owner, spec))| *owner == self.mod_id && spec.key.as_str() == when_key)
        else {
            return Err(crate::ShowSettingError::UnknownSetting(when_key.to_owned()));
        };
        if when_index >= key_index {
            return Err(crate::ShowSettingError::NotEarlier {
                setting: key.to_owned(),
                when_key: when_key.to_owned(),
            });
        }
        if when_spec.store(when_value).is_none() {
            return Err(crate::ShowSettingError::InvalidValue);
        }
        if let Some(entry) = self
            .parts
            .setting_visibility
            .iter_mut()
            .find(|(owner, k, _, _)| *owner == self.mod_id && k.as_str() == key)
        {
            entry.2 = when_key.to_owned();
            entry.3 = when_value;
        } else {
            self.parts.setting_visibility.push((
                self.mod_id,
                key.to_owned(),
                when_key.to_owned(),
                when_value,
            ));
        }
        Ok(())
    }
}
