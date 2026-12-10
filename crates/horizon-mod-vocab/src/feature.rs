//! Worldgen feature placement under one path. The crate root's `RandomSource` is the engine's
//! generic random; the object-safe one a [`FeatureContext`] lends a feature type is this
//! module's.
pub use crate::world::feature_type::{FeatureContext, FeatureError, FeatureType};
pub use crate::world::random::RandomSource;
