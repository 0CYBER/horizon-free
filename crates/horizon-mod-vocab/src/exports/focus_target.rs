pub use client::focus_target::FocusKind;
mod __private {
    pub mod game {
        pub use crate::client::focus_target::{checked_focus_target, checked_scroll_area};
    }
}
