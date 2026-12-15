//! The `framerate_limit` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0219

pub trait Hooks {
    /// The frame rate this window is about to be held to: Max Framerate after the
    /// inactivity throttle and Battery Mode (260 is unlimited). `focused` is whether the
    /// window has focus, `minimized` whether it is minimised and `in_world` whether a world
    /// is open. A mod may replace `limit` to lower it or raise it above Horizon's throttles
    /// (up to 260, unlimited; values above 260 are capped at 260), or set `0` to skip
    /// rendering and presenting this frame (the loop still paces at 10 fps so ticks and
    /// input continue). Values below `0` keep Horizon's limit. Named injections request
    /// `hook_version = 2`.
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "none (vanilla FramerateLimitTracker.getFramerateLimit fires no event)",
        cancellable = false,
        version = 2
    )]
    fn framerate_limit();
}
