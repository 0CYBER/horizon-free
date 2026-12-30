//! Native structure placement type adapter: the mods' `StructurePlacementType`s as the engine's.
//! The game decodes each set's config against the type's schema, running no mod code.
use horizon_client::crash::{ModCall, ModGuard, enter_native_mod};
use horizon_core::position::ChunkPos;
use horizon_world::worldgen::structure::mod_placements::{
    self, BiomeAt, ModPlacement, ModPlacementType, ModPlacementTypes, PlacedSet,
};
use mod_api::__private::StructurePlacementTypeDeclaration;
use mod_api::{DatapackEntry, StructurePlacementBiomes, StructurePlacementSet};
use std::sync::Arc;

struct TypeAdapter(StructurePlacementTypeDeclaration, &'static str);
impl ModPlacementType for TypeAdapter {
    fn decode(&self, json: &str) -> Result<Arc<dyn ModPlacement>, String> {
        let config = mod_api::__private::decode_feature_config(&self.0.config, json)
            .map_err(|error| format!("config: {error:?}"))?;
        Ok(Arc::new(PlacementAdapter {
            declaration: self.0.clone(),
            id: self.1,
            config,
        }))
    }
}

struct PlacementAdapter {
    declaration: StructurePlacementTypeDeclaration,
    id: &'static str,
    config: DatapackEntry,
}
impl PlacementAdapter {
    /// A panic in the type's code takes the game's crash path, whose report names the mod, the
    /// method and the type.
    fn enter(&self, hook: &'static str) -> ModGuard {
        enter_native_mod(ModCall {
            id: self.declaration.mod_id,
            hook,
            part: Some(self.id),
        })
    }
    fn set<'a>(&'a self, set: PlacedSet<'a>) -> StructurePlacementSet<'a> {
        StructurePlacementSet::new(set.name, set.seed, set.salt, &self.config)
    }
}
impl ModPlacement for PlacementAdapter {
    fn chunks(&self, set: PlacedSet<'_>, biomes: &mut BiomeAt<'_>) -> Option<Vec<ChunkPos>> {
        let _call = self.enter("chunks");
        self.declaration
            .placement_type
            .chunks(&self.set(set), &mut Biomes(biomes))
    }
    fn is_placement_chunk(&self, set: PlacedSet<'_>, chunk: ChunkPos) -> bool {
        let _call = self.enter("is_placement_chunk");
        self.declaration
            .placement_type
            .is_placement_chunk(&self.set(set), chunk)
    }
}

struct Biomes<'a, 'b>(&'a mut BiomeAt<'b>);
impl StructurePlacementBiomes for Biomes<'_, '_> {
    fn noise_biome(&mut self, quart: [i32; 3]) -> Option<Arc<str>> {
        (self.0)(quart)
    }
}

fn installed_types() -> ModPlacementTypes {
    mod_api::__private::structure_placement_type_declarations()
        .map(|(id, declaration)| {
            (
                id.to_owned(),
                Arc::new(TypeAdapter(declaration, id)) as Arc<dyn ModPlacementType>,
            )
        })
        .collect()
}

/// Hand the structure placement types the mods registered to the engine, before any world opens.
pub(in crate::game) fn install() {
    if mod_placements::install(installed_types()).is_err() {
        log::warn!("Mod structure placement types already installed; keeping the first table");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::api_values::install_parts;
    use mod_api::{
        DatapackField, DatapackFieldKind, DatapackValue, Hooks, ModEntry, Registrar,
        RegistrationContext, StructurePlacementType,
    };

    /// `{"type": "test:once", "within": n}`: the first chunk along x, less than n from the
    /// origin, whose middle is plains; the whole diagonal when `within` is 0.
    struct Once;
    fn config() -> Vec<DatapackField> {
        vec![DatapackField::required(
            "within",
            DatapackFieldKind::Int { min: 0, max: 64 },
        )]
    }
    impl StructurePlacementType for Once {
        fn chunks(
            &self,
            set: &StructurePlacementSet<'_>,
            biomes: &mut dyn StructurePlacementBiomes,
        ) -> Option<Vec<ChunkPos>> {
            let Some(DatapackValue::Int(within @ 1..)) = set.config.get("within") else {
                return None;
            };
            let plains = |x: &i32| {
                biomes.noise_biome([x * 4 + 2, 16, 2]).as_deref() == Some("minecraft:plains")
            };
            let first = (0..*within as i32).find(plains);
            Some(
                first
                    .map(|x| ChunkPos::new(x, set.salt))
                    .into_iter()
                    .collect(),
            )
        }
        fn is_placement_chunk(&self, _: &StructurePlacementSet<'_>, chunk: ChunkPos) -> bool {
            chunk.x == chunk.z
        }
    }

    /// The engine finds the mod's type under its namespaced id, reads the config against its
    /// schema, and the mod's rule answers from the dimension's biomes.
    #[test]
    fn a_registered_placement_type_decodes_and_names_chunks() {
        struct Registers;
        #[mod_api::__subscriptions]
        impl Hooks for Registers {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                r.register_structure_placement_type("once", config(), Once);
            }
        }
        install_parts(&[ModEntry::new("test", Box::new(Registers))]).unwrap();
        let types = installed_types();
        let decode = |json: &str| types["test:once"].decode(json);
        let set = PlacedSet {
            name: "test:set",
            seed: 1,
            salt: 9,
        };
        let mut biomes = |quart: [i32; 3]| {
            Some(Arc::from(if quart[0] < 20 {
                "minecraft:ocean"
            } else {
                "minecraft:plains"
            }))
        };
        let listed = decode(r#"{"within":64}"#).unwrap();
        assert_eq!(
            listed.chunks(set, &mut biomes),
            Some(vec![ChunkPos::new(5, 9)])
        );
        let near = decode(r#"{"within":3}"#).unwrap();
        assert_eq!(near.chunks(set, &mut biomes), Some(Vec::new()));
        let asked = decode(r#"{"within":0}"#).unwrap();
        assert_eq!(asked.chunks(set, &mut biomes), None);
        assert!(asked.is_placement_chunk(set, ChunkPos::new(4, 4)));
        assert!(!asked.is_placement_chunk(set, ChunkPos::new(4, 5)));

        let refused = decode(r#"{"within":65}"#).err().unwrap_or_default();
        assert!(
            refused.contains("OutOfRange") && refused.contains("within"),
            "{refused}"
        );
    }

    /// Each type a mod may not register is refused at startup, naming the mod.
    #[test]
    fn invalid_placement_types_refuse_registration() {
        struct Invalid;
        #[mod_api::__subscriptions]
        impl Hooks for Invalid {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                r.register_structure_placement_type("once", config(), Once);
                r.register_structure_placement_type("once", config(), Once);
                r.register_structure_placement_type("other:once", config(), Once);
                let salted = vec![DatapackField::required(
                    "salt",
                    DatapackFieldKind::Int { min: 0, max: 1 },
                )];
                r.register_structure_placement_type("salted", salted, Once);
            }
        }
        let errors = install_parts(&[ModEntry::new("test", Box::new(Invalid))]).unwrap_err();
        let expected = [
            "test registered structure placement type test:once twice",
            "test declares \"other:once\" in unowned namespace \"other\"",
            "test registered structure placement type test:salted with a config field named \"salt\"",
        ];
        assert_eq!(errors.len(), expected.len(), "{errors:?}");
        for (error, expected) in errors.iter().zip(expected) {
            assert!(error.contains(expected), "{error}");
        }
    }
}
