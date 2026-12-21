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
    pub(crate) fn nested_setting_keys_refuse_a_leaf_prefix_collision() {
        let mut registrar = super::PartRegistrar::new("first");
        let toggle = |key: &str| SettingSpec::toggle(key, "first.label", true);
        assert_eq!(registrar.register_setting(toggle("render.fog.enabled")), Ok(()));
        assert_eq!(registrar.register_setting(toggle("render.fog.color")), Ok(()));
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

impl SettingsRegistrar for PartRegistrar {
    fn register_setting(&mut self, setting: crate::SettingSpec) -> Result<(), crate::SettingError> {
        setting.check()?;
        if self
            .parts
            .settings
            .iter()
            .any(|(owner, prior)| *owner == self.mod_id && prior.key == setting.key)
        {
            return Err(crate::SettingError::Duplicate(setting.key));
        }
        let collision = self.parts.settings.iter().any(|(owner, prior)| {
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
        if collision {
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
