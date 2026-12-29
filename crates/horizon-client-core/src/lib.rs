//! The client's lowest layer, below commands and gameplay: chat text and
//! translations, SNBT and NBT paths, text components, the scoreboard, boss
//! bars, game rules, block entity NBT tables, and the registry, particle and
//! sound source tables commands name, and the `pack.mcmeta` filter regex.
//! horizon-client re-exports each module under its old path
//! (`horizon_client::text`, ...).
#![forbid(unsafe_code)]
pub mod block_entity_nbt;
pub mod block_entity_types;
pub mod bossbar;
pub mod component;
pub mod component_codec;
pub mod entity_data;
pub mod fastutil_order;
pub mod gamerules;
pub mod identifier;
pub mod key_display;
pub mod lang;
pub mod nbt_path;
pub mod nbt_value;
pub mod particle_type;
/// `BuiltInRegistries.DATA_COMPONENT_TYPE` names (26.3), re-exported for the
/// component-patch codec checks below the gameplay layer.
pub use horizon_assets::item_model::DATA_COMPONENT_TYPES;
pub use horizon_world::pattern;
pub use horizon_world::potions;
pub mod registries;
pub mod scoreboard;
pub mod snbt;
pub mod sound_source;
pub mod suggestion;
pub mod text;
pub mod uuid;
pub mod who;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
