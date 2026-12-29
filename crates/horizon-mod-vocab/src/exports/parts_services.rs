//! Exports of `crate::parts` items defined in `parts/services.rs`.
pub use parts::{ServerServiceFactory, ServerServiceRef, ServiceKey};
mod __private {
    pub use crate::parts::ServerServices;
}
