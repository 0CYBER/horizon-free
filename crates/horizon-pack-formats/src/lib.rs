//! The resource pack formats vanilla doesn't read (OptiFine's, Polytone's), on the engine's
//! extension points (`horizon_client_render::pack_hooks`). Platform code (docs/layers.md): the
//! startup installs it ([`pack_formats::install`]) before the engine starts.

#![forbid(unsafe_code)]

pub mod pack_formats;

pub use pack_formats::install;
