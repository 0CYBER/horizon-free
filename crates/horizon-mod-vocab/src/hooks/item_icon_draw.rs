//! The `item_icon_draw` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Before the game draws an item's icon in the GUI: set `cancelled` to skip the stock icon
    /// (and draw a transformed or replacement icon with `draw`), or leave it to draw the
    /// stock icon as usual. The count, bar, cooldown shade and `item_decorations` still follow
    /// at the stack's normal place, whatever the hook did.
    ///
    /// `at` is the icon's top-left in GUI units, as the batch takes them, and the stock
    /// icon is 16 units square. `slot` is the container screen slot the stack is drawn for (the
    /// number `Game::draw_slot_item` is given, the slot's position among the open screen's
    /// slots), or `-1` for an icon not drawn for a slot: the hotbar, other screens and the
    /// carried stack. `carried` is true for the stack on the cursor. A quick-craft drag preview
    /// asks with the previewed stack. A mod that replaces the icon draws it with
    /// `DrawContext::item_stack(stack, at, size)` (any `size`, at any `at`) or the other GUI
    /// helpers; drawing the icon again from inside this hook does not re-enter it. It is asked
    /// each frame a stack is drawn, so keep the work small. The hook is not asked for the item
    /// icons drawn by `DrawContext` helpers a mod calls itself. Client-side. Diverges from
    /// upstream: new hook (NeoForge has no counterpart; Java mods mix into `GuiGraphics.renderItem`).
    #[hook(
        side = "client",
        contract = "cancel",
        out = "canceled",
        cancellable = true,
        neoforge = "none (vanilla GuiGraphics.renderItem; RegisterItemDecorationsEvent only draws after the icon)"
    )]
    fn item_icon_draw();
}
