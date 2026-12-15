//! The `render_name_tag_style` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Name tag faded alpha and exact-light overrides for a tag `render_name_tag`
    /// already decided on: `faded_alpha` set to `Some(alpha)` replaces the faded
    /// text alpha (vanilla's `0x7F`; `None` keeps it), and `exact_light` set to
    /// `true` lights the opaque copy of a see-through tag by the entity's exact
    /// light without the minimum floor of 2 on sky and block light (`false`
    /// keeps vanilla's floor). Fired for players, mobs, armor stands and item
    /// frames, after `render_name_tag`. Client-side.
    #[hook(
        side = "client",
        contract = "listen",
        cancellable = false,
        neoforge = "none (NeoForge has no faded-alpha or exact-light name tag event)"
    )]
    fn render_name_tag_style();
}
