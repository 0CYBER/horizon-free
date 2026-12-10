use super::*;
use crate::{DatapackField, FeatureType};

/// The feature types registered at startup, for the executable to hand to the engine.
pub(crate) fn installed_feature_type_list() -> &'static [crate::world::feature_type::FeatureTypeInfo]
{
    installed().map_or(&[], |installed| installed.feature_types.as_slice())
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
}
