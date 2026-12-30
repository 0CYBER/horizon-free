//! The player's hands and what it wears: the stack in the acting hand (`getItemInHand`), the hand of
//! the item in use and running code with the other hand acting, `Inventory.add`, and the worn glider
//! and freeze-immune gear.
use super::*;

impl Game<'_> {
    /// The stack in the hand that acts (`getItemInHand(hand)`).
    pub(super) fn held(&self) -> Option<&ItemStack> {
        self.stack_in(self.held_slot())
    }

    pub(super) fn held_mut(&mut self) -> &mut Option<ItemStack> {
        self.stack_in_mut(self.held_slot())
    }

    /// The slot of the hand that acts: the selected one, or `OFFHAND_SLOT`.
    /// `LivingEntity.canGlide`: some worn piece, or a stack in a hand, glides
    /// there (`canGlideUsing` walks every `EquipmentSlot`: `gliding_slots`).
    /// A listening `item_can_glide` hears every slot, since a part may let a
    /// stack glide that vanilla refuses.
    pub(super) fn glider_worn(&mut self) -> bool {
        if !mod_api::__private::has_part_hook(mod_api::HookId::ItemCanGlide) {
            return super::glide_wear::gliding_slots(
                self.res.items(),
                &self.armor,
                self.inventory[self.selected].as_ref(),
                self.offhand.as_ref(),
            )
            .next()
            .is_some();
        }
        (0..6).any(|slot| self.gliding_in_slot(slot))
    }

    /// The stack in slot `i` of `gliding_slots`' order and that slot's
    /// `EquipmentSlot` name: head, chest, legs, feet, main hand, off hand.
    fn slot_stack(&self, i: usize) -> Option<(&ItemStack, &'static str)> {
        match i {
            4 => self.inventory[self.selected]
                .as_ref()
                .map(|stack| (stack, "mainhand")),
            5 => self.offhand.as_ref().map(|stack| (stack, "offhand")),
            i => self.armor[i]
                .as_ref()
                .map(|stack| (stack, ["head", "chest", "legs", "feet"][i])),
        }
    }

    /// Whether slot `i` of `gliding_slots`' order glides, `item_can_glide` heard.
    fn gliding_in_slot(&mut self, i: usize) -> bool {
        let Some((stack, slot)) = self
            .slot_stack(i)
            .map(|(stack, slot)| (stack.clone(), slot))
        else {
            return false;
        };
        self.glide_allowed(&stack, slot)
    }

    /// `LivingEntity.updateFallFlying`: the glide's wear. `Util.getRandom`
    /// picks one of the gliders that will not break (from the entity's own
    /// random), and
    /// `ItemStack.hurtAndBreak` takes `points` of its durability (Unbreaking
    /// may save it). Callers skip creative. `ticks` is the glide's tick count
    /// (`getFallFlyingTicks` + 1), told to `item_glide_tick`.
    pub(super) fn wear_glider(&mut self, points: u32, ticks: i32) {
        // Every 20th glide tick only, so collecting the candidates here is fine.
        let mut pieces: Vec<usize> =
            if mod_api::__private::has_part_hook(mod_api::HookId::ItemCanGlide) {
                (0..6).filter(|&slot| self.gliding_in_slot(slot)).collect()
            } else {
                super::glide_wear::gliding_slots(
                    self.res.items(),
                    &self.armor,
                    self.inventory[self.selected].as_ref(),
                    self.offhand.as_ref(),
                )
                .collect()
            };
        if pieces.is_empty() {
            return;
        }
        // `Util.getRandom(slotsWithGliders, this.random)` over `EquipmentSlot.VALUES` order:
        // mainhand, offhand, feet, legs, chest, head; the entity's own random, which never
        // touches the level's stream.
        pieces.sort_unstable_by_key(|&slot| [5, 4, 3, 2, 0, 1][slot]);
        let pick = random_source::entity().next_int_bound(pieces.len() as i32);
        let slot = pieces[pick.unwrap_or(0) as usize];
        let Some(stack) = self.slot_stack(slot).map(|(stack, _)| stack.clone()) else {
            return;
        };
        // `ItemStack.hurtAndBreak` skips a stack that isn't `isDamageableItem` (no `damage`
        // component, say), though it may still glide.
        if !horizon_client::stations::is_damageable(self.res.items(), &stack) {
            return;
        }
        // `IItemExtension.elytraFlightTick`: a part may take or redirect the point.
        let entity = self.effect_living_ref(None);
        if self.glide_tick_canceled(&stack, entity, ticks) {
            return;
        }
        // The hook runs with a mutable host and may have replaced the worn
        // stack: like `damage_player_equipment`, never land the wear on a
        // stack other than the one that was picked.
        let Some(current) = self.slot_stack(slot).map(|(stack, _)| stack.clone()) else {
            return;
        };
        if current != stack {
            return;
        }
        // Unbreaking is spent here (`wear`); the break handling below only
        // applies the loss, it does not ask again.
        let loss = self.wear(&current, points);
        if loss == 0 {
            return;
        }
        let mut updated = current;
        updated.damage = updated.damage.saturating_add(loss);
        let max_damage = self.res.items().stack_max_damage(&updated);
        let broken = max_damage != 0 && updated.damage >= max_damage;
        // `wear`'s durability trigger is a callback too: recheck the slot
        // against the picked stack before writing anything back.
        let broke = {
            let target = match slot {
                4 => &mut self.inventory[self.selected],
                5 => &mut self.offhand,
                i => &mut self.armor[i],
            };
            if target.as_ref() != Some(&stack) {
                return;
            }
            if broken {
                target.take()
            } else {
                if let Some(piece) = target.as_mut() {
                    piece.damage = updated.damage;
                }
                None
            }
        };
        if let Some(broken_stack) = broke {
            use horizon_core::equipment_slot::EquipmentSlot as WorldSlot;
            let world_slot = match slot {
                0 => WorldSlot::Head,
                1 => WorldSlot::Chest,
                2 => WorldSlot::Legs,
                3 => WorldSlot::Feet,
                4 => WorldSlot::MainHand,
                _ => WorldSlot::OffHand,
            };
            self.award_stat("broken", &broken_stack.item, 1);
            self.player_equipment_broke(world_slot, &broken_stack);
            if slot < 4 {
                self.apply_equipment();
            }
        }
    }

    /// `LivingEntity.canFreeze`'s armor half: any worn piece in
    /// `freeze_immune_wearables`.
    pub(crate) fn wears_freeze_immune(&self) -> bool {
        let immune = self
            .res
            .items()
            .item_tags
            .get("minecraft:freeze_immune_wearables");
        self.armor
            .iter()
            .flatten()
            .any(|s| immune.is_some_and(|t| t.contains(&*s.item)))
    }

    pub(super) fn held_slot(&self) -> usize {
        match self.hand {
            Hand::Main => self.selected,
            Hand::Off => shield::OFFHAND_SLOT,
        }
    }

    /// `LivingEntity.getUsedItemHand`: the hand of the item in use.
    pub(super) fn used_hand(&self) -> Option<Hand> {
        item_use::hand_of(self.using)
    }

    /// Run `f` with `hand` acting (`held`, `consume_held`, `swing_arm`).
    pub(super) fn with_hand<T>(&mut self, hand: Hand, f: impl FnOnce(&mut Self) -> T) -> T {
        let prior = std::mem::replace(&mut self.hand, hand);
        let out = f(self);
        self.hand = prior;
        out
    }

    /// Inventory.add: returns the stack that did not fit.
    pub(super) fn add_stack_to_inventory(&mut self, stack: ItemStack) -> Option<ItemStack> {
        self.add_stack_to_inventory_with_instabuild(stack, self.instabuild())
    }

    /// Whether all of `stack` fits in the inventory, by the rules `add_stack_to_inventory`
    /// applies, without changing anything.
    pub(super) fn inventory_fits_stack(&self, stack: &ItemStack) -> bool {
        let max = self.stack_max_size(stack);
        let damaged = stack.damage > 0 && crate::stations::is_damageable(self.res.items(), stack);
        let mut inventory = self.inventory.clone();
        let mut offhand = self.offhand.clone();
        let mut hotbar_pop = self.hotbar_pop;
        let mut trial = stack.clone();
        !inventory_add(
            &mut inventory,
            &mut offhand,
            self.selected,
            max,
            self.instabuild(),
            damaged,
            &mut hotbar_pop,
            &mut trial,
        )
    }

    /// `Inventory.add` with an explicit `instabuild` flag; creative-give callers pass `false` so
    /// a damaged stack that finds no free slot is returned as the remainder instead of voided.
    pub(super) fn add_stack_to_inventory_with_instabuild(
        &mut self,
        mut stack: ItemStack,
        instabuild: bool,
    ) -> Option<ItemStack> {
        let tutorial_item = matches!(
            self.tutorial.step,
            tutorial::Step::FindTree | tutorial::Step::PunchTree | tutorial::Step::CraftPlanks
        )
        .then(|| stack.clone());
        // `Inventory.add` stacks by `ItemStack.getMaxStackSize`.
        let max = self.stack_max_size(&stack);
        // `ItemStack.isDamaged`: damageable from the stack's own
        // components, with wear on it.
        let damaged = stack.damage > 0 && crate::stations::is_damageable(self.res.items(), &stack);
        let before = stack.count;
        let left = inventory_add(
            &mut self.inventory,
            &mut self.offhand,
            self.selected,
            max,
            instabuild,
            damaged,
            &mut self.hotbar_pop,
            &mut stack,
        );
        if stack.count < before {
            self.tutorial_get_item(tutorial_item.as_ref());
        }
        left.then_some(stack)
    }
}

/// The item of the stack in `selected` (`Player.tick`'s main-hand item), borrowed: a guest's
/// tick compares it with the last one and clones it only when it changed.
pub(super) fn held_attack_item(
    inventory: &[Option<ItemStack>],
    selected: usize,
) -> Option<&Arc<str>> {
    inventory.get(selected)?.as_ref().map(|s| &s.item)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(item: &str) -> ItemStack {
        ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: item.into(),
            count: 1,
            damage: 0,
            extra: None,
        }
    }

    #[test]
    fn held_attack_item_matches_the_cloned_stack() {
        let mut inventory: Vec<Option<ItemStack>> = vec![None; 36];
        inventory[0] = Some(stack("minecraft:stone"));
        inventory[3] = Some(stack("minecraft:diamond_sword"));
        for selected in [0, 1, 3, 35, 36, 1000] {
            // The clone the tick used to make, as the reference.
            let cloned = inventory.get(selected).cloned().flatten().map(|s| s.item);
            assert_eq!(held_attack_item(&inventory, selected).cloned(), cloned);
        }
        assert_eq!(held_attack_item(&[], 0), None);
    }
}
