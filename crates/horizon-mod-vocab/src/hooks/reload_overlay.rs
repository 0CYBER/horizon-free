//! The `reload_overlay` hook declaration read by the mod API generator (see `hooks/mod.rs`).

pub trait Hooks {
    /// A resource-pack reload is in flight and the branded loading overlay is about to cover
    /// the frame. `progress` is in `0..=1`, `stage` names the reload step and `line` is the
    /// stock status text for it. Answer `Flow::Cancel` to hide the overlay and keep playing:
    /// the frame then draws the world or screen as usual and input stays live until the reload
    /// applies (`client_resources_reloaded`). `event.draw` is composited over that frame, so a
    /// mod can paint its own progress or tint there; what is drawn while the overlay still
    /// shows is discarded. Without a listener the stock overlay shows and takes no input, as
    /// in vanilla. Client-side, with the same cancellation behavior for native and Wasm
    /// listeners. Startup and world-entry loading screens are separate and never fire this.
    #[hook(side = "client", contract = "cancel", out = "canceled")]
    fn reload_overlay();
}
