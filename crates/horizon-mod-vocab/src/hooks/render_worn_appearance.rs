//! The `render_worn_appearance` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// What a living entity's worn armour is drawn with this frame: asked once a frame for each
    /// mob, armour stand and player in view, this window's own included, after its drawing was
    /// not canceled. `entity` is its render state, as `render_living_pre` has it. `appearance`
    /// starts with nothing replaced: set a slot's dye colour (replacing the stack's, not
    /// multiplying it), its trim, or the item it is drawn as. It changes drawing alone: the worn
    /// stack, what the server sees and the screens' previews stay as they are, and an empty slot
    /// stays empty. `render_worn_equipment`'s hides and tints apply to what is drawn.
    /// Client-side.
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "IClientItemExtensions.getArmorLayerTintColor"
    )]
    fn render_worn_appearance();
}
