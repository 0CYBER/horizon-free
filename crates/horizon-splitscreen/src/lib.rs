//! Splitscreen's parts that need no `Game` and no window (docs/layers.md): where each
//! player's view goes in its window (`split_layout`) and the Setup screen's map of the
//! windows (`split_map`). The rest of splitscreen (`game/split/`, `split_profiles`,
//! `split_ui`) still lives in the client crates until the app hook and the pages land
//! (spec #14206); this crate moves with them into the platform layer.
#![forbid(unsafe_code)]

pub mod split_layout;
pub mod split_map;
