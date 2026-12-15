//! Concrete authoring and validation for custom holder-set kinds.
use super::*;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use mod_vocab::__private::ErasedHolderSetKind as NativeHolderSetKind;

impl HolderSetTypesRegistrar for PartRegistrar {
    #[cfg(not(target_arch = "wasm32"))]
    fn add_holder_set_type(&mut self, name: &str, kind: Arc<dyn NativeHolderSetKind>) {
        if mod_vocab::__private::parts_installation::loaded_mods()
            .get(self.mod_id)
            .is_some_and(|package| package.side() != crate::Side::Both)
        {
            self.refused.push(format!(
                "{} registered holder set type {name:?}, but only both-side mods may register synced holder set types",
                self.mod_id
            ));
            return;
        }
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        if id.starts_with("minecraft:") || id.starts_with("neoforge:") {
            self.refused.push(format!(
                "{} registered holder set type {id} in reserved namespace",
                self.mod_id
            ));
            return;
        }
        if self.holder_set_types.iter().any(|(key, ..)| **key == *id) {
            self.refused.push(format!(
                "{} registered holder set type {id} twice",
                self.mod_id
            ));
            return;
        }
        self.holder_set_types.push((id.into(), self.mod_id, kind));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    struct PrefixKind;
    impl HolderSetKind for PrefixKind {
        type Config = String;
        fn decode(&self, data: &DatapackValue) -> Result<Self::Config, HolderSetError> {
            let DatapackValue::Object(fields) = data else {
                return Err(HolderSetError("expected object".into()));
            };
            fields
                .iter()
                .find_map(|(k, v)| match (k.as_str(), v) {
                    ("prefix", DatapackValue::Text(s)) => Some(s.clone()),
                    _ => None,
                })
                .ok_or_else(|| HolderSetError("missing prefix".into()))
        }
        fn resolve(
            &self,
            prefix: &Self::Config,
            lookup: &dyn HolderSetLookup,
        ) -> Result<Vec<String>, HolderSetError> {
            Ok(lookup
                .all()?
                .into_iter()
                .filter(|id| id.starts_with(prefix.as_str()))
                .collect())
        }
    }

    struct PanicDecodeKind;
    impl HolderSetKind for PanicDecodeKind {
        type Config = ();
        fn decode(&self, _: &DatapackValue) -> Result<(), HolderSetError> {
            panic!("boom in decode");
        }
        fn resolve(&self, _: &(), _: &dyn HolderSetLookup) -> Result<Vec<String>, HolderSetError> {
            Ok(Vec::new())
        }
    }

    struct PanicResolveKind;
    impl HolderSetKind for PanicResolveKind {
        type Config = ();
        fn decode(&self, _: &DatapackValue) -> Result<(), HolderSetError> {
            Ok(())
        }
        fn resolve(&self, _: &(), _: &dyn HolderSetLookup) -> Result<Vec<String>, HolderSetError> {
            panic!("boom in resolve");
        }
    }

    struct EmptyLookup;
    impl HolderSetLookup for EmptyLookup {
        fn registry(&self) -> &str {
            "minecraft:worldgen/biome"
        }
        fn all(&self) -> Result<Vec<String>, HolderSetError> {
            Ok(vec!["minecraft:plains".into(), "test:meadow".into()])
        }
        fn tag(&self, tag: &str) -> Result<Vec<String>, HolderSetError> {
            Err(HolderSetError(format!(
                "Missing tag: '{tag}' in 'minecraft:worldgen/biome'"
            )))
        }
        fn resolve_nested(&self, _: &DatapackValue) -> Result<Vec<String>, HolderSetError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn registration_rules_reserved_duplicates_and_side_refusal() {
        struct Valid;
        #[mod_api::__subscriptions]
        impl Hooks for Valid {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                r.register_holder_set_type("prefix", PrefixKind);
            }
        }
        crate::parts::tests::install_parts_fixture(&[ModEntry::new("test", Box::new(Valid))])
            .unwrap();
        let kinds = crate::__private::holder_set_type_declarations();
        assert_eq!(kinds.len(), 1);
        assert_eq!(&*kinds[0].0, "test:prefix");
        assert_eq!(kinds[0].1, "test");

        let resolved = kinds[0]
            .2
            .resolve_value(
                &DatapackValue::Object(vec![(
                    "prefix".into(),
                    DatapackValue::Text("test:".into()),
                )]),
                &EmptyLookup,
            )
            .unwrap();
        assert_eq!(resolved, vec!["test:meadow".to_owned()]);

        struct Invalid;
        #[mod_api::__subscriptions]
        impl Hooks for Invalid {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                r.register_holder_set_type("prefix", PrefixKind);
                r.register_holder_set_type("test:prefix", PrefixKind);
                r.register_holder_set_type("minecraft:custom", PrefixKind);
                r.register_holder_set_type("neoforge:custom", PrefixKind);
                r.register_holder_set_type("other:custom", PrefixKind);
                r.register_holder_set_type("", PrefixKind);
            }
        }
        let errors = crate::load_state::with_test_package_inventory(
            vec![PackageInfo::new(
                "test".into(),
                "1".into(),
                PackageKind::Code,
                Side::Both,
                vec!["test".into(), "minecraft".into(), "neoforge".into()],
                vec![],
            )],
            || {
                install_parts(
                    &[ModEntry::new("test", Box::new(Invalid))],
                    &crate::parts::tests::rule_schema(),
                    |_| false,
                )
                .unwrap_err()
            },
        );
        assert_eq!(errors.len(), 5, "{errors:?}");
        assert!(errors[0].contains("test registered holder set type test:prefix twice"));
        assert!(errors[1].contains("minecraft:custom in reserved namespace"));
        assert!(errors[2].contains("neoforge:custom in reserved namespace"));
        assert!(errors[3].contains("namespace"));
        assert!(errors[4].contains("invalid identifier"));

        // Server-only package is refused.
        crate::load_state::with_test_package_inventory(
            vec![PackageInfo::new(
                "srv".into(),
                "1".into(),
                PackageKind::Code,
                Side::Server,
                vec!["srv".into()],
                vec![],
            )],
            || {
                let errors = install_parts(
                    &[ModEntry::new("srv", Box::new(Valid))],
                    &crate::parts::tests::rule_schema(),
                    |_| false,
                )
                .unwrap_err();
                assert_eq!(errors.len(), 1, "{errors:?}");
                assert!(
                    errors[0].contains("srv") && errors[0].contains("both-side"),
                    "{}",
                    errors[0]
                );
            },
        );
    }

    #[test]
    fn panics_in_decode_and_resolve_are_isolated() {
        struct Panics;
        #[mod_api::__subscriptions]
        impl Hooks for Panics {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                r.register_holder_set_type("bad_decode", PanicDecodeKind);
                r.register_holder_set_type("bad_resolve", PanicResolveKind);
            }
        }
        crate::parts::tests::install_parts_fixture(&[ModEntry::new("test", Box::new(Panics))])
            .unwrap();
        let kinds = crate::__private::holder_set_type_declarations();
        let data = DatapackValue::Object(Vec::new());
        let err_decode = kinds[0].2.resolve_value(&data, &EmptyLookup).unwrap_err();
        assert!(err_decode.0.contains("boom in decode"), "{err_decode}");
        let err_resolve = kinds[1].2.resolve_value(&data, &EmptyLookup).unwrap_err();
        assert!(err_resolve.0.contains("boom in resolve"), "{err_resolve}");
    }
}
