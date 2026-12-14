//! The `item_name` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// Vanilla's `Item.getName(ItemStack)`: the display name of `stack`, so one
    /// item can name each stack from its components. `name` arrives as `None`,
    /// which keeps the default (`minecraft:item_name`, else the item's name);
    /// setting `Some(text)` names the stack and replaces that default.
    /// `minecraft:custom_name` still wins over both (`ItemStack.getHoverName`).
    /// Returns `Text` so each viewer renders it in their own language. Read-only
    /// host, no world access. Only the `ItemPart`s attached to `stack`'s item
    /// are asked, so an item with none costs one lookup. Both sides.
    #[hook(
        side = "both",
        contract = "collect",
        out = "name",
        scope = "item",
        key = "stack",
        host = "read",
        neoforge = "none (vanilla Item.getName(ItemStack))"
    )]
    fn item_name();
}
