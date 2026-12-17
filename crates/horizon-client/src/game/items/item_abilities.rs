//! Item abilities (`ItemAbility`): what a stack can do, asked where vanilla checks the item
//! kind for an action. Vanilla's answer comes first, then the parts of the stack's item
//! (`ItemPart::can_perform_action`, NeoForge's `IItemExtension.canPerformAction`).
use super::Game;
use horizon_client::items::{ItemInfo, ItemStack};

/// The abilities the game asks, plain case-sensitive names, like a mod's own.
pub(in crate::game) mod ability {
    /// Brushing an armadillo (`Armadillo.mobInteract`).
    pub const BRUSH_BRUSH: &str = "brush_brush";
    /// Priming TNT or lighting a campfire, candle, or candle cake.
    pub const FIRESTARTER_LIGHT: &str = "firestarter_light";
    /// Keeping a cast fishing hook alive and picking the cast rod hand.
    pub const FISHING_ROD_CAST: &str = "fishing_rod_cast";
    /// Carving a pumpkin.
    pub const SHEARS_CARVE: &str = "shears_carve";
    /// Shears durability wear when mining blocks (`ShearsItem.mineBlock`).
    pub const SHEARS_DIG: &str = "shears_dig";
    /// Disarming tripwire when breaking it (`TripWireBlock.playerWillDestroy`).
    pub const SHEARS_DISARM: &str = "shears_disarm";
    /// Shearing a mob, a bee nest's honeycombs, a dispenser's shears, or cutting leads.
    pub const SHEARS_HARVEST: &str = "shears_harvest";
    /// Removing a saddle, llama carpet, happy ghast harness, sulfur cube body, or wolf armor.
    pub const SHEARS_REMOVE_ARMOR: &str = "shears_remove_armor";
    /// Cropping growing plant heads (kelp, weeping, twisting, and cave vines).
    pub const SHEARS_TRIM: &str = "shears_trim";
    /// A raised item blocks attacks (`blocks_attacks`).
    pub const SHIELD_BLOCK: &str = "shield_block";
    /// Dousing a lit campfire (`CampfireBlock.useItemOn`).
    pub const SHOVEL_DOUSE: &str = "shovel_douse";
    /// Scoping with a spyglass (`Player.isScoping`).
    pub const SPYGLASS_SCOPE: &str = "spyglass_scope";
    /// Melee sweep attack (`Player.isSweepAttack`).
    pub const SWORD_SWEEP: &str = "sword_sweep";
    /// Throwing a trident (`TridentItem.use`).
    pub const TRIDENT_THROW: &str = "trident_throw";

    /// All 14 vanilla item abilities the game asks, sorted.
    pub(in crate::game) fn names() -> Vec<String> {
        [
            BRUSH_BRUSH,
            FIRESTARTER_LIGHT,
            FISHING_ROD_CAST,
            SHEARS_CARVE,
            SHEARS_DIG,
            SHEARS_DISARM,
            SHEARS_HARVEST,
            SHEARS_REMOVE_ARMOR,
            SHEARS_TRIM,
            SHIELD_BLOCK,
            SHOVEL_DOUSE,
            SPYGLASS_SCOPE,
            SWORD_SWEEP,
            TRIDENT_THROW,
        ]
        .into_iter()
        .map(String::from)
        .collect()
    }
}

impl Game<'_> {
    /// `ItemsHost::item_abilities`: the sorted list of vanilla item ability names asked by the game.
    pub(in crate::game) fn item_abilities(&self) -> Vec<String> {
        ability::names()
    }

    /// `ItemStack.canPerformAction(ability)`, once vanilla answered `vanilla`. A stack whose
    /// item has no part for it keeps `vanilla` at the cost of one table lookup, and the stack
    /// is not looked at.
    pub(in crate::game) fn stack_can_perform(
        &self,
        stack: &ItemStack,
        ability: &str,
        vanilla: bool,
    ) -> bool {
        let mut can_perform = vanilla;
        if mod_api::__private::item_listens(mod_api::HookId::CanPerformAction, &stack.item) {
            self.native_can_perform_action(stack, ability, &mut can_perform);
        }
        can_perform
    }

    /// Whether `stack` shears as shears do (`ability`), vanilla's answer being that the item
    /// is the shears.
    pub(in crate::game) fn stack_shears(&self, stack: &ItemStack, ability: &str) -> bool {
        self.stack_can_perform(stack, ability, &*stack.item == "minecraft:shears")
    }

    /// Whether the held stack shears with `ability`: shears, or a stack whose item parts let it.
    pub(in crate::game) fn held_shears(&self, ability: &str) -> bool {
        self.held()
            .is_some_and(|stack| self.stack_shears(stack, ability))
    }

    /// Whether `stack` can light fires (`firestarter_light`): flint and steel, a fire charge,
    /// or a stack whose item parts grant it.
    pub(in crate::game) fn stack_fire_starter(&self, stack: &ItemStack) -> bool {
        self.stack_can_perform(
            stack,
            ability::FIRESTARTER_LIGHT,
            matches!(
                &*stack.item,
                "minecraft:flint_and_steel" | "minecraft:fire_charge"
            ),
        )
    }

    /// Whether `stack` carries the `blocks_attacks` component (its own, or its item's unless
    /// removed) as `getUseDuration` and the use animation read it, once the stack's item parts
    /// answered `shield_block`.
    pub(in crate::game) fn stack_carries_blocks_attacks(
        &self,
        stack: &ItemStack,
        info: Option<&ItemInfo>,
    ) -> bool {
        self.stack_can_perform(
            stack,
            ability::SHIELD_BLOCK,
            stack.carries_component(info, "minecraft:blocks_attacks"),
        )
    }
}
