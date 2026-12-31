//! `/effect` (EffectCommands) and `/enchant` (EnchantCommand).
use super::{Context, Game, R, command_host::effects::EffectsTargets};
use horizon_client::items::ItemStack;
use horizon_gameplay::commands::effects::HandEnchant;

impl Game<'_> {
    /// `EnchantCommand.enchant`'s check-and-apply step on one held stack:
    /// `canEnchant` and `isEnchantmentCompatible` against what it already
    /// carries, then `item.enchant(enchantment, level)`.
    pub(super) fn enchant_stack(&self, stack: &mut ItemStack, id: &str, level: i32) -> HandEnchant {
        if stack.is_empty() {
            return HandEnchant::Itemless;
        }
        let e = &self.stations().enchantments;
        let compatible = e.can_enchant(self.items(), id, &stack.item)
            && stack
                .crafting_enchantments()
                .iter()
                .all(|(other, _)| e.compatible(other, id));
        if !compatible {
            // getHoverName().getString(): the custom or item name, no brackets.
            return HandEnchant::Incompatible(
                stack
                    .custom_name()
                    .unwrap_or_else(|| self.pack.names.item(&stack.item).to_string()),
            );
        }
        stack.enchant(id, level.max(0) as u32);
        HandEnchant::Applied
    }

    /// `EnchantCommand.enchant`'s body for the player in place: `getMainHandItem()`,
    /// `canEnchant` and `isEnchantmentCompatible` against what it already carries, then
    /// `item.enchant(enchantment, level)`.
    pub(super) fn enchant_main_hand(&mut self, id: &str, level: i32) -> HandEnchant {
        let Some(mut stack) = self.inventory.get(self.selected).cloned().flatten() else {
            return HandEnchant::Itemless;
        };
        let outcome = self.enchant_stack(&mut stack, id, level);
        if matches!(outcome, HandEnchant::Applied) {
            self.inventory[self.selected] = Some(stack);
        }
        outcome
    }

    /// `EffectCommands.giveEffect` (26.4).
    pub(super) fn cmd_effect_give(&mut self, ctx: &Context) -> R<i32> {
        let mut host = EffectsTargets::new(self);
        horizon_gameplay::commands::effects::effect_give(&mut host, ctx)
    }

    /// `EffectCommands.clearEffects` / `clearEffect` (26.4).
    pub(super) fn cmd_effect_clear(&mut self, ctx: &Context) -> R<i32> {
        let mut host = EffectsTargets::new(self);
        horizon_gameplay::commands::effects::effect_clear(&mut host, ctx)
    }

    /// `EnchantCommand.enchant`.
    pub(super) fn cmd_enchant(&mut self, ctx: &Context) -> R<i32> {
        let mut host = EffectsTargets::new(self);
        horizon_gameplay::commands::effects::enchant(&mut host, ctx)
    }
}

#[cfg(test)]
#[path = "enchant_mob_tests.rs"]
mod enchant_mob_tests;
