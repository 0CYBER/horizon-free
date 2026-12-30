//! Entities, mobs, players, effects and their handles.

pub(crate) mod armor_stand;
pub(crate) mod attachment_holder;
pub(crate) mod attachment_query;
pub(crate) mod chunk_areas;
pub(crate) mod client_entity;
pub(crate) mod client_entity_leave;
pub(crate) mod death_loot;
pub(crate) mod display_slot;
pub(crate) mod entity_disguise;
pub(crate) mod entity_reach;
pub(crate) mod entity_type_dimensions;
pub(crate) mod entity_visibility;
mod event_refs;
pub(crate) mod mob_ai_pause;
pub(crate) mod objectives;
pub(crate) mod player_collision;
pub(crate) mod player_connect;
pub(crate) mod player_data;
pub(crate) mod player_pack;
pub(crate) mod player_view;
pub(crate) mod player_world;
// hidden: a module of game-side types; mods use their re-exports
#[doc(hidden)]
pub mod behaviors;
pub(crate) mod effect_category;
pub(crate) mod entity_attachment;
pub(crate) mod entity_capability;
pub(crate) mod equip_read;
pub(crate) mod goals;
// hidden: a module of game-side types; mods use their re-exports
#[doc(hidden)]
pub mod health;
// hidden: a module of game-side types; mods use their re-exports
#[doc(hidden)]
pub mod mobs;
pub(crate) mod part_state;
pub(crate) mod pickup_error;
pub(crate) mod player_bots;
pub(crate) mod types;
pub(crate) mod unspawned_mob;
