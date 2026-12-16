//! The `compute_cloud_color` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// The RGBA colour this client draws its clouds with, `partial` ticks past the last tick:
    /// the dimension's `visual/cloud_color` as it comes in (alpha 0 in a dimension without
    /// clouds). Write `color` to tint the clouds for this player only, or set its alpha to 0
    /// to hide them, as an atmosphere or weather mod does. Only finite components in 0..=1 are
    /// accepted; any other write keeps the game's whole colour. The player's Clouds setting and
    /// cloud distance still apply. Later listeners see earlier listeners' writes. Asked once a
    /// frame while a world is drawn, after the sky is sampled and before the cloud mesh is
    /// prepared; title panoramas skip it. It changes the picture only: the dimension, gameplay
    /// and the server keep their clouds. Client-side.
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "ViewportEvent.ComputeCloudsColor"
    )]
    fn compute_cloud_color();
}
