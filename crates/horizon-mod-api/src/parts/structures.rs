//! Concrete authoring extracted verbatim from the vocabulary layer.
use super::*;

/// Fixtures that tests of other crates use to install Parts.
#[cfg(any(test, feature = "testing"))]
pub mod tests {
    #[cfg(test)]
    use super::*;
    #[cfg(test)]
    use crate::*;

    #[test]
    fn pool_element_types_reject_duplicate_and_unowned_ids() {
        struct Feature;
        impl mod_api::PoolElementType for Feature {
            fn decode(
                &self,
                _: &mod_api::Compound,
            ) -> Result<mod_api::PoolElement, mod_api::StructureError> {
                Ok(mod_api::PoolElement::feature("test:tree", false))
            }
        }
        #[mod_api::__subscriptions]
        impl Hooks for Feature {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                r.register_pool_element_type("tree", Feature);
                r.register_pool_element_type("test:tree", Feature);
                r.register_pool_element_type("other:tree", Feature);
                r.register_pool_element_type("", Feature);
            }
        }
        let errors = install_parts(
            &[ModEntry::new("test", Box::new(Feature))],
            &crate::parts::tests::rule_schema(),
            |_| false,
        )
        .unwrap_err();
        assert_eq!(errors.len(), 3);
        assert!(errors[0].contains("test registered pool element type test:tree twice"));
        assert!(errors[1].contains("namespace"));
        assert!(errors[2].contains("invalid identifier \"test:\""));
    }

    /// A structure type twice, one in an unowned namespace and one without
    /// a name: every registration is refused at startup, naming the mod.
    #[test]
    pub(crate) fn duplicate_and_foreign_structure_types_refuse_registration() {
        struct Tower;
        impl mod_api::StructureType for Tower {
            fn find_generation_point(
                &self,
                _: &mut dyn mod_api::GenerationContext,
            ) -> Option<mod_api::FoundStructure> {
                None
            }
            fn load_piece(
                &self,
                _: &dyn mod_api::BlockMetadata,
                _: &mod_api::Compound,
            ) -> Result<std::sync::Arc<dyn mod_api::StructurePiece>, mod_api::StructureError>
            {
                Err(mod_api::StructureError("fixture has no pieces".into()))
            }
        }
        struct Valid;
        #[mod_api::__subscriptions]
        impl Hooks for Valid {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                r.register_structure_type("tower", Tower);
            }
        }
        crate::parts::tests::install_parts_fixture(&[ModEntry::new("test", Box::new(Valid))])
            .unwrap();
        let types = crate::__private::structure_type_declarations();
        assert!(types.iter().any(|(id, _)| id == "test:tower"));
        assert_eq!(types.len(), 1);

        struct Invalid;
        #[mod_api::__subscriptions]
        impl Hooks for Invalid {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                r.register_structure_type("tower", Tower);
                r.register_structure_type("tower", Tower);
                r.register_structure_type("other:tower", Tower);
                r.register_structure_type("", Tower);
            }
        }
        let errors = install_parts(
            &[ModEntry::new("test", Box::new(Invalid))],
            &crate::parts::tests::rule_schema(),
            |_| false,
        )
        .unwrap_err();
        assert_eq!(errors.len(), 3);
        assert!(errors[0].contains("test registered structure type test:tower twice"));
        assert!(errors[1].contains("namespace"));
        assert!(errors[2].contains("invalid identifier \"test:\""));
    }
}

impl StructuresRegistrar for PartRegistrar {
    fn add_structure_type(&mut self, name: &str, ty: Arc<dyn crate::StructureType>) {
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        let refusal = {
            self.structure_types
                .iter()
                .any(|t| *t.id == *id)
                .then(|| format!("{} registered structure type {id} twice", self.mod_id))
        };
        if let Some(refusal) = refusal {
            self.refused.push(refusal);
            return;
        }
        self.structure_types
            .push(StructureTypeInfo { id: id.into(), ty });
    }

    fn add_pool_element_type(&mut self, name: &str, ty: Arc<dyn crate::PoolElementType>) {
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        if self.pool_element_types.iter().any(|(key, _)| key == &id) {
            self.refused.push(format!(
                "{} registered pool element type {id} twice",
                self.mod_id
            ));
            return;
        }
        self.pool_element_types.push((id, ty));
    }

    fn add_structure_candidate_selector(
        &mut self,
        name: &str,
        selector: Arc<dyn crate::StructureCandidateSelector>,
    ) {
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        if self
            .structure_candidates
            .iter()
            .any(|entry| *entry.id == *id)
        {
            self.refused.push(format!(
                "{} registered structure candidate selector {id} twice",
                self.mod_id
            ));
            return;
        }
        self.structure_candidates.push(StructureCandidateInfo {
            id: id.into(),
            selector,
        });
    }

    fn add_structure_placement_type(
        &mut self,
        name: &str,
        mut config: Vec<crate::DatapackField>,
        ty: Arc<dyn crate::StructurePlacementType>,
    ) {
        /// The placement keys the game reads for every type, so none can be a config field.
        const SHARED: [&str; 6] = [
            "type",
            "salt",
            "frequency",
            "frequency_reduction_method",
            "exclusion_zone",
            "locate_offset",
        ];
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        let schema = mod_vocab::canonicalize_datapack_defaults(&mut config).and_then(|()| {
            mod_vocab::__private::parts_installation::validate_datapack_schema(&config)
        });
        let taken = |t: &StructurePlacementTypeDeclaration| *t.id == *id;
        let shared = config
            .iter()
            .find(|field| SHARED.contains(&&*field.name) || field.name.starts_with("horizon:"));
        let refusal = if self.structure_placement_types.iter().any(taken) {
            Some(format!(
                "{} registered structure placement type {id} twice",
                self.mod_id
            ))
        } else if let Err(error) = schema {
            Some(format!(
                "{} registered structure placement type {id} with an invalid config schema: \
                 {error:?}",
                self.mod_id
            ))
        } else {
            shared.map(|field| {
                format!(
                    "{} registered structure placement type {id} with a config field named {:?}, \
                     which the game reads for every placement",
                    self.mod_id, field.name
                )
            })
        };
        if let Some(refusal) = refusal {
            self.refused.push(refusal);
            return;
        }
        self.structure_placement_types
            .push(StructurePlacementTypeDeclaration::new(
                id.into(),
                self.mod_id,
                config.into(),
                ty,
            ));
    }
}
