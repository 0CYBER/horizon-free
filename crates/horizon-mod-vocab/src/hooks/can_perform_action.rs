//! The `can_perform_action` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

pub trait Hooks {
    /// NeoForge's `IItemExtension.canPerformAction`: can `stack` perform the item
    /// ability `ability`, a plain, case-sensitive name such as `shield_block`,
    /// `shears_harvest` or `firestarter_light` (a mod's own abilities also use
    /// plain names, such as `my_mod_chop`)? `can_perform` arrives with vanilla's
    /// answer for that ability: the item kind's (shears shear), tag membership
    /// (`#minecraft:swords` sweeps, `#minecraft:douses_campfires` douses), or the
    /// stack's component (`blocks_attacks`, a shield's, blocks); set it either
    /// way and the stack grants or loses the ability. `host.item_abilities()`
    /// lists all 14 ability names the game asks, sorted.
    ///
    /// Asked where vanilla checks the item for an action:
    /// - `brush_brush`: brushing an armadillo (`Armadillo.mobInteract`, server and client prediction).
    /// - `firestarter_light`: priming TNT (`TntBlock.useItemOn`, server and client prediction);
    ///   lighting a campfire, candle or candle cake by hand, client prediction, or from a dispenser
    ///   (via `ToolAbility::FirestarterLight` and `block_tool_modification`).
    /// - `fishing_rod_cast`: keeping a cast fishing hook alive (`FishingHook.shouldStopFishing`),
    ///   picking the cast rod hand, and another player's cast rod hand.
    /// - `shears_carve`: carving a pumpkin (server and client prediction).
    /// - `shears_dig`: shears durability wear on mined blocks (`ShearsItem.mineBlock`).
    /// - `shears_disarm`: disarming tripwire on break (`TripWireBlock.playerWillDestroy`).
    /// - `shears_harvest`: shearing a sheep, mooshroom, snow golem, bogged or copper golem
    ///   (server and client prediction), a dispenser's shears, harvesting bee nest honeycombs
    ///   (server and client prediction), and cutting leads on a mob, boat or knot.
    /// - `shears_remove_armor`: removing a saddle, llama carpet, happy ghast harness, sulfur cube
    ///   body, or wolf armor.
    /// - `shears_trim`: cropping growing plant heads (kelp, weeping, twisting and cave vines).
    /// - `shield_block`: a raised item blocking attacks (a granted stack blocks as a bare
    ///   `blocks_attacks` component does, a denied one never blocks nor is raised).
    /// - `shovel_douse`: dousing a lit campfire (server and client prediction).
    /// - `spyglass_scope`: scoping FOV (`Player.isScoping`), spectated player FOV, and an avatar
    ///   holding the spyglass to its eye.
    /// - `sword_sweep`: melee sweep attacks (shared by client prediction and server).
    /// - `trident_throw`: throwing a trident (`TridentItem.use`; a denial stops the throw, while
    ///   a grant does nothing for other items).
    ///
    /// It decides whether the stack may do the action, not what the action does to
    /// the world or the tool (`block_tool_modification` is the block's side of a
    /// tool action; item wear is its own). Only the `ItemPart`s attached to
    /// `stack`'s item are asked, on both sides, so the client's prediction agrees
    /// with the server: answer from the stack and `ability` alone, and fast. An
    /// item with no such part costs one table lookup.
    #[hook(
        side = "both",
        contract = "listen",
        scope = "item",
        key = "stack",
        host = "read",
        neoforge = "IItemExtension.canPerformAction"
    )]
    fn can_perform_action();
}
