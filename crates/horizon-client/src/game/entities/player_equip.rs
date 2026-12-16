//! `LivingEntity.onEquipItem` for players: the equip sound and the equip
//! game event when an armour or off-hand slot takes a different item, from
//! every path that calls it (use, the inventory menu, the creative screen,
//! the swap-hands key, dispensers), for the host and for LAN guests.
use super::Game;
use horizon_client::items::ItemStack;

/// The equipment slots `onEquipItem` can act on, as `EquipmentSlot` names:
/// the armour (`Player.doesEmitEquipEvent`: these emit the game event) and
/// the off hand.
const ARMOR: [&str; 4] = ["head", "chest", "legs", "feet"];
const OFFHAND: &str = "offhand";

/// `ItemStack.isSameItemSameComponents` over optional stacks.
fn same(a: Option<&ItemStack>, b: Option<&ItemStack>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.same_item_same_components(b),
        _ => false,
    }
}

impl Game<'_> {
    /// The armour (head first) and the off hand, in `EquipmentSlot` order of
    /// the inventory menu's slots.
    pub(super) fn player_equipment(&self) -> [Option<ItemStack>; 5] {
        let [head, chest, legs, feet] = self.armor.clone();
        [head, chest, legs, feet, self.offhand.clone()]
    }

    /// `onEquipItem` for every slot that changed since `before`: what the
    /// server does for the creative screen, which sends each changed slot
    /// (`handleSetCreativeModeSlot` sets it by player).
    pub(super) fn player_equipment_changed(&mut self, before: &[Option<ItemStack>; 5]) {
        let after = self.player_equipment();
        for (i, slot) in ARMOR.into_iter().chain([OFFHAND]).enumerate() {
            self.player_on_equip(slot, before[i].as_ref(), after[i].as_ref());
        }
    }

    /// `LivingEntity.onEquipItem(slot, old, new)` for the player in place
    /// (the host, or a guest inside `as_guest`).
    pub(super) fn player_on_equip(
        &mut self,
        slot: &str,
        old: Option<&ItemStack>,
        new: Option<&ItemStack>,
    ) {
        if !same(old, new) {
            if self.transactions.is_empty() {
                self.player_equipped(slot, new);
                return;
            }
            let uuid = self.native_acting_id();
            self.after_commit(super::transactions::After::PlayerEquip(
                uuid,
                slot.to_owned(),
                new.cloned(),
            ));
        }
    }

    /// The body of `onEquipItem` once the item changed: the item's
    /// `Equippable.equipSound` when it is equipped in its own slot, and the
    /// `equip` / `unequip` game event for armour. Nothing on a client (the
    /// server plays it) or for a spectator. The player's `firstTick` never
    /// sees an equip here: loading a save sets the slots directly.
    pub(super) fn player_equipped(&mut self, slot: &str, new: Option<&ItemStack>) {
        if self.remote.is_some() || self.spectator() {
            return;
        }
        self.native_on_equip(slot, new);
        let Some(at) = self.player.as_ref().map(|p| p.position) else {
            return;
        };
        let at = [at.x, at.y, at.z];
        let equippable = new.and_then(|stack| {
            let equippable = horizon_client::item_sync::equippable(stack, self.items())?;
            Some((
                equippable.slot == slot,
                horizon_client::item_sync::equip_sound(stack, self.items()),
            ))
        });
        if let (Some(stack), Some((true, own))) = (new, &equippable) {
            let sound = self.mod_equip_sound(stack, slot, own.clone());
            let sound = sound
                .as_deref()
                .unwrap_or("minecraft:item.armor.equip_generic");
            // Player.getSoundSource: PLAYERS.
            let players = horizon_client::settings::SOUND_SOURCES
                .iter()
                .position(|s| *s == "player")
                .unwrap_or(0);
            self.audio.play_on(players, sound, Some(at), 1.0, 1.0);
        }
        if ARMOR.contains(&slot) {
            let event = if equippable.is_some() {
                "minecraft:equip"
            } else {
                "minecraft:unequip"
            };
            let ctx = self.player_context(None);
            self.post_game_event(event, at, ctx);
        }
    }
}

impl Game<'_> {
    /// `LivingEntity.detectEquipmentUpdates` runs in the player's tick: until a guest's tick has seen
    /// the item it switched to (`attack_item`), its attributes keep the last item's modifiers, so a
    /// swap and a spear's jab in one tick charge on the old item's attack speed (#15524).
    pub(super) fn held_item_ticked(&self) -> bool {
        super::held_items::held_attack_item(&self.inventory, self.selected)
            == self.attack_item.as_ref()
    }

    /// Equipment attribute modifiers (LivingEntity.collectEquipmentChanges).
    pub(super) fn apply_equipment(&mut self) {
        let slots = ["head", "chest", "legs", "feet"];
        let mut equipped: Vec<(Option<&ItemStack>, &str)> = self
            .armor
            .iter()
            .zip(slots)
            .map(|(s, n)| (s.as_ref(), n))
            .collect();
        equipped.push((self.inventory[self.selected].as_ref(), "mainhand"));
        equipped.push((self.offhand.as_ref(), "offhand"));
        // `collectEquipmentChanges`: a broken stack's modifiers never apply.
        let broken: Vec<bool> = equipped
            .iter()
            .map(|(stack, _)| stack.is_some_and(|stack| self.stack_broken(stack)))
            .collect();
        let Some(player) = self.player.as_mut() else {
            return;
        };
        self.equipment_modifiers_applied = true;
        for (attribute, id) in std::mem::take(&mut self.applied_modifiers) {
            let _ = player.set_modifier_unclamped(&attribute, &id, 0.0, "add_value", false);
        }
        if self.remote.is_some() {
            for (attr, id, _, op) in std::mem::take(&mut self.potions.enchant_modifiers) {
                let _ = player.set_modifier_unclamped(&attr, &id, 0.0, &op, false);
            }
            return;
        }
        for ((stack, slot), broken) in equipped.into_iter().zip(broken) {
            let Some(stack) = stack else {
                continue;
            };
            if broken {
                continue;
            }
            for horizon_items::item_data::ModifierRow {
                attribute,
                id,
                amount,
                operation: op,
                slot: group,
                coverage,
            } in horizon_client::item_attributes::attribute_modifiers(stack, world_items!(self))
                .iter()
            {
                // The attack code still reads the held item's attack damage and
                // speed directly; the map copy is what `/attribute` reports.
                if !horizon_client::living_attributes::modifier_applies_covered(
                    group,
                    coverage.as_ref(),
                    slot,
                ) {
                    continue;
                }
                if player
                    .set_modifier_unclamped(attribute, id, *amount, op, true)
                    .is_ok()
                {
                    self.applied_modifiers.push((attribute.clone(), id.clone()));
                }
            }
        }
        let _ = player.clamp_health_to_max();
        self.apply_enchantment_attributes();
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_pos_guest_tests::game;
    use super::*;
    use horizon_protocol::packets::play::{self, Serverbound as S};

    /// #15524: a guest that switches from its empty hand (a 5-tick charge, which the server's 5 ticks
    /// of tolerance always meet) to a spear and jabs in the same tick charges on the hand's attack
    /// speed, as on vanilla's server, where `detectEquipmentUpdates` gives it the spear's modifiers
    /// only in its next tick.
    #[test]
    #[ignore = "daily"]
    fn a_swap_and_a_jab_in_one_tick_charge_on_the_last_item() {
        let mut resources = None;
        let (mut game, _rx) = game(&mut resources);
        game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
            guest.inventory[1] = Some(ItemStack::new("minecraft:iron_spear", 1))
        });
        // It has played a tick with its empty hand.
        game.tick_guests();
        let swap = S::SetCarriedItem(play::SetCarriedItem { slot: 1 });
        game.lan_guest_packet(2, swap);
        let charge = |game: &mut Game<'_>| {
            game.as_guest(2, |g| {
                (
                    g.main_hand_attack_speed(),
                    !g.cannot_attack_with_item(g.attack_ticks, 5),
                )
            })
            .unwrap()
        };
        assert_eq!(charge(&mut game), (4.0, true), "the hand's charge");
        // Its tick sees the spear (and starts its charge again): the spear's own speed counts.
        game.tick_guests();
        let (speed, _) = charge(&mut game);
        assert!(speed < 4.0, "the spear's attack speed: {speed}");
    }

    /// `collectEquipmentChanges` applies a stack's modifiers only when it is
    /// not broken: directly-set broken boots give no armour, intact ones do.
    #[test]
    #[ignore = "daily"]
    fn broken_boots_give_no_armour_modifiers() {
        let mut resources = None;
        let (mut game, _rx) = game(&mut resources);
        let max_damage = game.items().get("minecraft:iron_boots").unwrap().max_damage;
        let boots = |damage: u32| {
            let mut stack = ItemStack::new("minecraft:iron_boots", 1);
            stack.damage = damage;
            Some(stack)
        };
        game.armor[3] = boots(0);
        game.apply_equipment();
        assert_eq!(
            game.player
                .as_ref()
                .unwrap()
                .attribute_value("minecraft:armor"),
            Some(2.0),
            "intact iron boots: their vanilla armour"
        );
        game.armor[3] = boots(max_damage);
        game.apply_equipment();
        assert_eq!(
            game.player
                .as_ref()
                .unwrap()
                .attribute_value("minecraft:armor"),
            Some(0.0),
            "broken iron boots: no modifiers"
        );
    }
    /// A broken axe's attack-speed modifier never applies, on its own or
    /// beside armour: once equipment has been processed the computed value
    /// stands, even when no modifier was applied for it.
    #[test]
    #[ignore = "daily"]
    fn a_broken_axe_gives_no_attack_speed_modifier() {
        let mut resources = None;
        let (mut game, _rx) = game(&mut resources);
        let max_damage = game.items().get("minecraft:iron_axe").unwrap().max_damage;
        let axe = |damage: u32| {
            let mut stack = ItemStack::new("minecraft:iron_axe", 1);
            stack.damage = damage;
            Some(stack)
        };
        game.selected = 0;
        game.attack_item = Some("minecraft:iron_axe".into());
        game.inventory[0] = axe(max_damage);
        game.apply_equipment();
        assert!(
            (game.main_hand_attack_speed() - 4.0).abs() < 1e-9,
            "broken axe alone: the base speed, {}",
            game.main_hand_attack_speed()
        );
        game.inventory[0] = axe(0);
        game.apply_equipment();
        let intact = 4.0 + f64::from(-3.1f32);
        assert!(
            (game.main_hand_attack_speed() - intact).abs() < 1e-9,
            "intact axe: its speed modifier, {}",
            game.main_hand_attack_speed()
        );
        game.inventory[0] = axe(max_damage);
        game.armor[1] = Some(ItemStack::new("minecraft:diamond_chestplate", 1));
        game.apply_equipment();
        assert!(
            (game.main_hand_attack_speed() - 4.0).abs() < 1e-9,
            "broken axe beside armour: still the base speed, {}",
            game.main_hand_attack_speed()
        );
    }

    /// The guest-turn equipment cache compares stacks ignoring wear, apart
    /// from the broken boundary: boots mended below broken (only their
    /// damage changed) apply their modifiers on the guest's next turn, and
    /// worn back to broken lose them.
    #[test]
    #[ignore = "daily"]
    fn a_guests_mended_boots_apply_their_modifiers_on_its_next_turn() {
        let mut resources = None;
        let (mut game, _rx) = game(&mut resources);
        let max_damage = game.items().get("minecraft:iron_boots").unwrap().max_damage;
        let boots = |damage: u32| {
            let mut stack = ItemStack::new("minecraft:iron_boots", 1);
            stack.damage = damage;
            Some(stack)
        };
        let armor = |game: &mut Game<'_>| {
            game.as_guest(2, |g| {
                g.player
                    .as_ref()
                    .unwrap()
                    .attribute_value("minecraft:armor")
            })
            .unwrap()
        };
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |guest| guest.armor[3] = boots(max_damage));
        game.tick_guests();
        assert_eq!(armor(&mut game), Some(0.0), "broken boots: no armour");
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |guest| guest.armor[3] = boots(max_damage - 1));
        game.tick_guests();
        assert_eq!(armor(&mut game), Some(2.0), "mended boots: their armour");
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |guest| guest.armor[3] = boots(max_damage));
        game.tick_guests();
        assert_eq!(armor(&mut game), Some(0.0), "broken again: no armour");
    }
    /// The other side of #15524: what a guest switches to or puts on applies by its next tick, as
    /// vanilla's `detectEquipmentUpdates` does: a mace's and an iron axe's attack speed (4 plus the
    /// `float` modifiers `-3.4F` and `-3.1F`), Efficiency V's mining efficiency (5² + 1) and a diamond
    /// chestplate's 8 armour, worn in the tick it switched hands or on its own (vanilla 26.3's data).
    #[test]
    #[ignore = "daily"]
    fn what_a_guest_switches_to_applies_by_its_next_tick() {
        let mut pickaxe = ItemStack::new("minecraft:diamond_pickaxe", 1);
        pickaxe.data_mut().enchantments = vec![("minecraft:efficiency".into(), 5)];
        let chestplate = || Some(ItemStack::new("minecraft:diamond_chestplate", 1));
        // (what slot 1 holds, armour put on with the swap, swaps, the attribute, before its tick, after)
        let cases = [
            (
                Some(ItemStack::new("minecraft:mace", 1)),
                None,
                true,
                "minecraft:attack_speed",
                Some(4.0),
                4.0 + f64::from(-3.4f32),
            ),
            (
                Some(ItemStack::new("minecraft:iron_axe", 1)),
                None,
                true,
                "minecraft:attack_speed",
                Some(4.0),
                4.0 + f64::from(-3.1f32),
            ),
            (
                Some(pickaxe),
                None,
                true,
                "minecraft:mining_efficiency",
                Some(0.0),
                26.0,
            ),
            (
                Some(ItemStack::new("minecraft:stick", 1)),
                chestplate(),
                true,
                "minecraft:armor",
                Some(0.0),
                8.0,
            ),
            (None, chestplate(), false, "minecraft:armor", None, 8.0),
        ];
        let read = |game: &mut Game<'_>, attribute: &str| {
            game.as_guest(2, |g| {
                g.player.as_mut().unwrap().attribute(attribute).unwrap()
            })
            .unwrap()
        };
        for (held, worn, swaps, attribute, before, after) in cases {
            let mut resources = None;
            let (mut game, _rx) = game(&mut resources);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |guest| guest.inventory[1] = held);
            // It has played a tick with its empty hand and nothing on.
            game.tick_guests();
            // the chest (head, chest, legs, feet)
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |guest| guest.armor[1] = worn);
            if swaps {
                let swap = S::SetCarriedItem(play::SetCarriedItem { slot: 1 });
                game.lan_guest_packet(2, swap);
            }
            if let Some(before) = before {
                let value = read(&mut game, attribute);
                assert!(
                    (value - before).abs() < 1e-9,
                    "{attribute} before its tick: {value}"
                );
            }
            game.tick_guests();
            let value = read(&mut game, attribute);
            assert!(
                (value - after).abs() < 1e-9,
                "{attribute} after its tick: {value}"
            );
        }
    }
}
