//! The `item_look` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// How `stack` is drawn, asked wherever an item is drawn: in slots, the hand, held by mobs
    /// and armour stands, dropped, thrown, framed, and by the other displays that show an item
    /// model. Set `model` to an item model definition (the value `minecraft:item_model` takes,
    /// `assets/<namespace>/items/<path>.json`) to draw the stack with it; a definition that
    /// isn't loaded keeps the stack's own. Set `dye` to an RGB colour to draw the stack as if
    /// its `minecraft:dyed_color` were that, which shows on a model with a dye tint. Drawing
    /// only: the stack, its tooltip, its use and what the server sees are unchanged. Worn
    /// armour layers aren't drawn from an item model and aren't covered. Asked each time a
    /// stack is drawn, so answer from what is already loaded. Client-side.
    #[hook(
        side = "client",
        contract = "listen",
        neoforge = "none (vanilla ItemModelResolver.updateForTopItem reads the stack's own components)",
        cancellable = false
    )]
    fn item_look(stack: &ItemStack, model: &mut Option<Identifier>, dye: &mut Option<u32>);
}
