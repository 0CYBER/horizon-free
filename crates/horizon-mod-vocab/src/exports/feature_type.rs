pub use world::feature_type::{FeatureContext, FeatureError, FeatureType};
pub mod feature;
mod __private {
    /// The feature types the mods registered, for the executable to hand to the engine before
    /// any world opens, and the game's decoding of a feature's config against its schema.
    pub use crate::world::feature_type::{
        FeatureTypeDeclaration, decode_feature_config, feature_type_declarations,
    };
}
