//! Horizon's initial simulation primitives, targeting the Minecraft Java Edition version in [`version`].
//!
//! This is not a playable game. Differential checks cover only the operations
//! listed in docs/rust-parity.md; the rest of vanilla remains unimplemented.
#![forbid(unsafe_code)]

pub mod arm_pose;
pub mod background_writes;
pub mod biome;
pub mod bounding_box;
pub mod carving;
pub mod character_names;
pub mod chunk_alias;
pub mod chunk_shape;
pub mod color;
pub mod connection_kind;
pub mod convention_tags;
pub mod density;
pub mod dimension;
pub mod equipment_slot;
pub mod fast_hash;
pub mod game_mode;
pub mod geometry;
pub mod identifier;
pub mod interned_table;
pub mod java_character;
pub mod java_hash_map;
pub mod java_number;
pub mod jmath;
pub mod json_nbt;
pub mod level_id;
pub mod level_key;
pub mod level_name;
pub mod nbt;
pub mod neighbour_update;
pub mod no_ai;
pub mod no_follow;
pub mod noise;
pub mod paletted;
pub mod position;
pub mod prepared_files;
pub mod provenance;
pub mod random;
pub mod release;
pub mod run;
pub mod storage;
pub mod text;
pub mod ticker_seq;
pub mod ticks;
pub mod trading;
pub mod use_animation;
pub mod version;

pub use level_key::LevelKey;
pub use level_name::LevelName;
pub use version::VANILLA_VERSION;

/// Queried loot table id before a root roll finishes, or for an unnamed root.
pub const UNKNOWN_LOOT_TABLE: &str = "neoforge:unknown_loot_table";
