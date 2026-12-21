//! Controllers' pad code (docs/layers.md, "Controllers, splitscreen, replays and UI pages").
//!
//! The pad backend (gilrs), the bindings, deadzones and look curve, the button glyphs and the
//! pad's menus are still in the engine crates: `horizon-client-input` (`gamepad`, `radial`,
//! `gameplay_guide`), `horizon-client-render` (`pad_glyph`, `controller_ui`) and
//! `horizon-client` (`game/interface/pad`, `pad_menu`, `pad_craft`). They reach `Game` and
//! `Screen` internals, and the engine crates consume them, so they move with the engine's
//! input-source hook (M6, spec #14205); this crate is the platform crate they move into.
//!
//! What is here needs none of that: the pad's menu cursor, which the inventory's pointer mode
//! draws. It is re-exported as `horizon_client_render::pad_cursor` (and so
//! `horizon_client::pad_cursor`), its old path.
#![forbid(unsafe_code)]

pub mod pad_cursor;
