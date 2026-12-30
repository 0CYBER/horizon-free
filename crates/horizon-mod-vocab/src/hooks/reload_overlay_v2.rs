//! The `reload_overlay_v2` hook declaration read by the mod API generator (see `hooks/mod.rs`).

pub trait Hooks {
    /// A loading overlay is active for a resource-pack reload, shader compile, or preview.
    /// Draw with `event.draw` in GUI pixels and return `Some(ReloadOverlayReplacement)` to
    /// replace the stock overlay (the first replacement wins, running before `reload_overlay`
    /// v1 on resource reloads). Return `None` without drawing to fall through to
    /// `reload_overlay` v1 on `ResourceReload`, or directly to the stock painter on
    /// `ShaderCompile` and `Preview`. `event.state` carries the cause, raw and smoothed
    /// progress, elapsed/delta time, `finishing_ms` once the underlying work finishes, and the
    /// resolved `LoadingOverlayStyle`. `opaque` controls whether world rendering is skipped
    /// underneath; `block_input` controls input gating independently; `keep_alive` keeps the
    /// overlay open for a custom exit fade after `finishing_ms.is_some()`, capped at
    /// `MAX_RELOAD_OVERLAY_KEEP_ALIVE_MS`. Client-side on both native and Wasm.
    #[hook(
        side = "client",
        contract = "replace",
        out = "replacement",
        version = 2,
        neoforge = "none"
    )]
    fn reload_overlay_v2();
}
