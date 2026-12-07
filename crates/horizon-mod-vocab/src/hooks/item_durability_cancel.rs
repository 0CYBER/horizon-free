//! The `item_durability_cancel` hook: declarations the mod API generator reads (see `hooks/mod.rs`).
// catalog-order: 0710

pub trait Hooks {
    /// `stack` is about to take `amount` points of wear (`ItemStack.hurtAndBreak`), after
    /// Unbreaking has had its say: a tool that mines or hits, armour that takes a hit, a shield,
    /// a rod, an elytra, a tool a dispenser uses, a mob's armour. `player` is the acting player's
    /// UUID when a player wears or uses it, `None` for a mob, an armour stand or a dispenser's
    /// tool. Unlike `damage_item`, which only the `ItemPart`s of the stack's item hear, this is
    /// asked for every item, so a mod can keep vanilla tools from wearing (a protection mod's
    /// `item-durability: false`). Change `amount` (0 or less leaves the item whole) or set
    /// `canceled` for no wear at all; the item's own `damage_item` parts are then not asked. Not
    /// asked when Unbreaking already saved the item, nor for a creative player's tools. Once for
    /// each wear, on a server, and answer fast: every wear of every item asks it.
    #[hook(
        side = "server",
        contract = "cancel",
        out = "canceled",
        neoforge = "IItemExtension.damageItem",
        paper = "PlayerItemDamageEvent",
        cancellable = true
    )]
    fn item_durability_cancel();
}
