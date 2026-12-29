//! The F3 overlay, charts and keys, and the remote debug subscriptions.
#![forbid(unsafe_code)]

use horizon_client_core::{lang, text};
use horizon_client_input::{keybinds, window};
pub use horizon_client_perf::profiler_chart;
use horizon_client_render::{font, hud, hud_layout, level_loading};

pub mod debug_chart;
pub mod debug_entries;
pub mod debug_keys;
pub mod debug_layout;
pub mod debug_overlay;
pub mod debug_subscriber;
pub mod debug_widgets;
