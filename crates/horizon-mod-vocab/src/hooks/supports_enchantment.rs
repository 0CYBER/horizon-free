//! The `supports_enchantment` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// NeoForge's `IItemExtension.supportsEnchantment`: can `stack`'s item carry
    /// `enchantment` (an id such as `minecraft:sharpness`)? Answer `Some(true)` to admit
    /// the pair without altering tags, `Some(false)` to refuse it, or `None` to fall
    /// through to the next part and then vanilla's `supported_items`. The first
    /// `Some(bool)` wins.
    ///
    /// Both anvil paths and `/enchant` read the resolved answer through enchantment
    /// support, compatibility-filtered `enchant_randomly` reads it in both loot engines,
    /// and `is_primary_item_for` checks support before `primary_items`. Creative anvil
    /// use still bypasses support and enchantment conflicts are unchanged.
    ///
    /// The answer is per item and enchantment: each item's parts are asked once per
    /// registered enchantment when parts install (world open, `/reload`, and client tag
    /// sync), with `stack` the item's default stack — not a live query of held-stack
    /// components. Answer from the item and `enchantment` alone. Only the `ItemPart`s
    /// attached to `stack`'s item are asked, on both sides, with a read-only `Host`.
    #[hook(
        side = "both",
        contract = "replace",
        out = "supported",
        scope = "item",
        key = "stack",
        host = "read",
        neoforge = "IItemExtension.supportsEnchantment"
    )]
    fn supports_enchantment();
}
