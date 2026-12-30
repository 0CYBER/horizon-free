use super::*;
use crate::{DatapackField, FeatureType, PlacementModifierType};

/// The feature types registered at startup, for the executable to hand to the engine.
pub(crate) fn installed_feature_type_list() -> Lookup<[crate::world::feature_type::FeatureTypeInfo]>
{
    installed_field(&[], |installed| installed.feature_types.as_slice())
}

/// The placement modifier types registered at startup, for the executable to hand to the engine.
pub(crate) fn installed_placement_modifier_type_list()
-> Lookup<[crate::world::placement_modifier_type::PlacementModifierTypeDeclaration]> {
    installed_field(&[], |installed| {
        installed.placement_modifier_types.as_slice()
    })
}

impl dyn Registrar + '_ {
    /// Register feature type `name` (`boulder` or `mymod:boulder`) once at startup. A data pack
    /// feature (`data/<ns>/worldgen/feature/`) with `"type": "mymod:boulder"` then has its other
    /// keys decoded by the game against `config`, and every placed feature, biome step, selector
    /// and `/place feature` naming it places through `ty` on the worldgen worker threads.
    ///
    /// A config key the schema doesn't declare, a missing required field or a value out of its
    /// field's bounds leaves that feature undecoded, as vanilla leaves a feature whose JSON it
    /// can't read. An unowned namespace, an empty name, a name an id can't hold, an id
    /// registered twice and a schema that isn't valid refuse the mods at startup, naming the mod.
    pub fn register_feature_type<T: FeatureType>(
        &mut self,
        name: &str,
        config: Vec<DatapackField>,
        ty: T,
    ) {
        self.add_feature_type(name, config, Arc::new(ty));
    }

    /// Register placement modifier type `name` (`height_band` or `mymod:height_band`) once at
    /// startup (`Registries.PLACEMENT_MODIFIER_TYPE`). An entry of a placed feature's `placement`
    /// list with `"type": "mymod:height_band"` then has its other keys decoded by the game
    /// against `config`, and gives the positions `ty` answers to the entry after it.
    ///
    /// The config is read, and a bad name or schema refused, as for `register_feature_type`.
    pub fn register_placement_modifier_type<T: PlacementModifierType>(
        &mut self,
        name: &str,
        config: Vec<DatapackField>,
        ty: T,
    ) {
        self.add_placement_modifier_type(name, config, Arc::new(ty));
    }
}

/// Registrar operations for worldgen feature types.
pub trait FeaturesRegistrar {
    /// Register feature type `name`, its config schema and its placer; mods reach it through
    /// `register_feature_type`.
    ///
    /// Not on wasm: FeatureType is not bound by the generated worker interface. A wasm mod's data
    /// pack can name a type a native mod registered.
    fn add_feature_type(
        &mut self,
        name: &str,
        config: Vec<DatapackField>,
        ty: Arc<dyn FeatureType>,
    ) {
        let _ = (config, ty);
        panic!(
            "feature type {name:?}: a wasm mod cannot register a feature type, only name one a \
             native mod registered in its data pack's features"
        );
    }

    /// Register placement modifier type `name`, its config schema and its rule; mods reach it
    /// through `register_placement_modifier_type`.
    ///
    /// Not on wasm: PlacementModifierType is not bound by the generated worker interface. A wasm
    /// mod's data pack can name a type a native mod registered.
    fn add_placement_modifier_type(
        &mut self,
        name: &str,
        config: Vec<DatapackField>,
        ty: Arc<dyn PlacementModifierType>,
    ) {
        let _ = (config, ty);
        panic!(
            "placement modifier type {name:?}: a wasm mod cannot register a placement modifier \
             type, only name one a native mod registered in its data pack's placed features"
        );
    }
}
