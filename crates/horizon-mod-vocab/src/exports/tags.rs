pub use horizon_core::convention_tags::names as convention_tags;
pub use world::tags::{BlockTagLookup, FluidTagLookup, ItemTagLookup, TagKey, Tags};
mod __private {
    pub use crate::world::tags::{tag_key, with_tag_name};
}
