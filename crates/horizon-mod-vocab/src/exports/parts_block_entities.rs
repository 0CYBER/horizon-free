//! Exports of `crate::parts` items defined in `parts/block_entities.rs`.
pub use parts::{
    BlockCapabilityDiscovery, BlockCapabilityProvider, BlockProvider, BlockProviders, block_providers,
};
mod __private {
    pub use crate::parts::{
        block_entity_listens, block_entity_transform, block_entity_transforms, block_entity_types,
    };
}
