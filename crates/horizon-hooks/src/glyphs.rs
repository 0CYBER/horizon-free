//! Where a platform crate registers the provider of the game's controller glyphs
//! (docs/layers.md, "Controllers, splitscreen, replays and UI pages"). The provider's trait
//! lives with the engine's glyph drawing (`horizon_client_render::pad_glyph`), whose types
//! this crate can't name, so the slot is generic over the provider it holds; that crate keeps
//! the one static of it, as [`crate::input`] does for the input source's factory.
pub use crate::input::Slot;
