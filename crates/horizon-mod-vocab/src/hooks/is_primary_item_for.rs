//! The `is_primary_item_for` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// NeoForge's `IItemExtension.isPrimaryItemFor`: is `stack`'s item primary for
    /// `enchantment` (an id such as `minecraft:sharpness`), so that enchantment selection may
    /// offer it? Selection (`EnchantmentHelper.getAvailableEnchantmentResults`) chooses the
    /// enchanting table's offers and clues, loot `enchant_with_levels`, trades and spawn gear.
    ///
    /// Version 2: `primary` arrives with enchantment support (`supports_enchantment` /
    /// `supported_items`) checked before `primary_items`, and a plain `minecraft:book`
    /// defaults to `true` and is asked so a listener may refuse it. Set `primary` to `true`
    /// to offer the enchantment to the item or `false` to withhold it.
    ///
    /// The answer is per item and enchantment: selection runs inside rolls that can't ask a
    /// part, so each item's parts are asked once per registered enchantment when parts
    /// install (world open and `/reload`), with `stack` the item's default stack, after
    /// `supports_enchantment` resolves. Selection reads the answers stored on that server's
    /// enchantment and loot snapshots until its next install or its world closes. Answer
    /// from the item and `enchantment` alone. Only the `ItemPart`s attached to `stack`'s
    /// item are asked, on the logical server, with a read-only `Host`. The contract beyond
    /// the method's name and parameters is Horizon's reading, not checked against NeoForge's.
    #[hook(
        side = "server",
        version = 2,
        contract = "listen",
        scope = "item",
        key = "stack",
        host = "read",
        neoforge = "IItemExtension.isPrimaryItemFor"
    )]
    fn is_primary_item_for();
}
