//! Client-only gameplay: what vanilla's client jar adds to the logical side.
#![forbid(unsafe_code)]
extern crate horizon_client_lib as horizon_client;
pub mod boat_models;
pub mod debug_helpers;
pub mod entity_occlusion;
pub mod frame_autotune;
pub mod graphics_tuning;
pub mod leads;
pub mod occlusion_culling;
pub mod particle_culling;
pub mod perspective;
pub mod profile_lines;
pub mod remote_mob_data;
pub mod section_scene;
pub mod split_owners;
pub mod transient_blocks;
