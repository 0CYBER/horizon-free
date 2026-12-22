//! The integration tests of this crate, linked into one binary: a binary per file linked the crate and its
//! dependencies again for every file. A new test file goes in this folder with a `mod` line here.

mod backend_targets;
mod check;
mod compute;
mod entity_sky_reads;
mod kept;
mod material_reads;
mod motion;
mod names;
mod override_step;
mod package_limits;
mod ray_step;
mod reference;
mod schema;
mod sdk;
mod sprite_textures;
mod when;
