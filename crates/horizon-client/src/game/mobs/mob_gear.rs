//! Enchanting what mobs spawn with (`Mob.populateDefaultEquipmentEnchantments`
//! through the `mob_spawn_equipment` provider) and the raid buffs
//! (`Raider.applyRaidBuffs`).
use super::Game;

#[cfg(test)]
#[path = "tests/drowned_spawn_tests.rs"]
mod drowned_spawn_tests;
use horizon_client::{
    mobs::{
        Species,
        drops::SLOTS,
        finalize::equip_stack,
        gear::{self, MAIN},
        spawner::equipment_table,
    },
    raid,
};
use horizon_core::random::RandomSource;
use {horizon_core::nbt::Tag, horizon_world::loot::EntityLootParams};

/// The mobs that call `populateDefaultEquipmentEnchantments` when they spawn.
impl Game<'_> {
    /// `Mob.equip(EquipmentTable)` for a spawner's `equipment`: the loot table
    /// (the mob as `this`, its random sequence) is rolled and each stack goes
    /// in the slot `EquipmentUser.resolveSlot` picks, with the table's drop
    /// chance for that slot.
    pub(super) fn equip_from_table(&mut self, id: u32, table: &Tag) {
        let Some((name, chances)) = equipment_table(table) else {
            return;
        };
        let Some(loot) = self.server_loot.get() else {
            return;
        };
        let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
            return;
        };
        if !loot.has_table(&name) {
            return;
        }
        let params = EntityLootParams {
            origin: Some([m.position.x, m.position.y, m.position.z]),
            this: self.mob_loot_entity(m),
            ..EntityLootParams::default()
        };
        let seed = self.level.seed;
        let place = self.loot_place_at([m.position.x, m.position.y, m.position.z], None);
        let stacks = horizon_world::loot::with_native_loot_place(place, || {
            match loot.random_sequence(&name) {
                Some(sequence) => {
                    let random = self.rand_sequences.get(sequence, seed);
                    loot.roll_entity(&name, random, &params)
                }
                None => loot.roll_entity(&name, &mut self.world.random, &params),
            }
        });
        let mut inserted: Vec<usize> = Vec::new();
        for stack in stacks.iter().filter(|s| !s.is_empty()) {
            // `resolveSlot`: an `equippable` item goes in its own slot, any
            // other in the main hand, each slot once.
            let slot = match self
                .res
                .items()
                .get(&stack.item)
                .and_then(|i| i.equip_slot.as_deref())
            {
                Some(name) => SLOTS.iter().position(|s| *s == name),
                None => Some(0),
            };
            let Some(slot) = slot.filter(|s| !inserted.contains(s)) else {
                continue;
            };
            if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                equip_stack(m, slot, stack, chances[slot]);
            }
            inserted.push(slot);
        }
    }
    /// `EnchantmentHelper.enchantItemFromProvider` with the
    /// `mob_spawn_equipment` provider on the stack the mob holds in a
    /// `finalize` slot: nothing is drawn when the slot is empty.
    pub(super) fn enchant_item(&mut self, id: u32, slot: usize, special: f32) {
        let Some(stack) = self
            .mobs
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| horizon_client::mobs::finalize::item_stack(m, slot))
        else {
            return;
        };
        let e = &world_stations!(self).enchantments;
        let picked = e.enchant_from_provider(
            world_items!(self),
            "minecraft:mob_spawn_equipment",
            &mut self.world.random,
            &stack,
            special,
        );
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            let slot = horizon_client::mobs::finalize::gear_slot(slot);
            for (enchantment, level) in picked {
                gear::upgrade(m, slot, &enchantment, level);
            }
        }
    }
    /// `Pillager` / `Vindicator.applyRaidBuffs` through their raid providers:
    /// Quick Charge on a fresh crossbow after waves 3 and 5, Sharpness on a
    /// fresh axe.
    pub(super) fn apply_raid_buffs(&mut self, id: u32, wave: i32, odds: f32) {
        let at = self
            .mobs
            .iter()
            .find(|m| m.id == id)
            .map(|m| [m.position.x, m.position.y, m.position.z]);
        let special = at.map_or(0.0, |at| self.local_difficulty(at).special());
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        let species = m.species();
        let enchant = m.random.next_float() <= odds;
        // `EnchantmentHelper.enchantItemFromProvider` on the fresh weapon,
        // drawn from the raider's own random as vanilla draws it.
        let mut provider_picks = |provider: &str, item: &str| {
            let stack = horizon_client::items::ItemStack::new(item, 1);
            world_stations!(self).enchantments.enchant_from_provider(
                world_items!(self),
                provider,
                &mut m.random,
                &stack,
                special,
            )
        };
        match species {
            Species::Pillager if enchant => {
                let provider = if wave > raid::num_groups(2) {
                    Some("minecraft:raid/pillager_post_wave_5")
                } else if wave > raid::num_groups(1) {
                    Some("minecraft:raid/pillager_post_wave_3")
                } else {
                    None
                };
                if let Some(provider) = provider {
                    let picked = provider_picks(provider, "minecraft:crossbow");
                    horizon_client::mobs::finalize::set_item(
                        m,
                        horizon_client::mobs::finalize::MAINHAND,
                        "minecraft:crossbow",
                    );
                    for (enchantment, level) in picked {
                        gear::upgrade(m, MAIN, &enchantment, level);
                    }
                }
            }
            Species::Vindicator => {
                let picked = if enchant {
                    if wave > raid::num_groups(2) {
                        provider_picks(
                            "minecraft:raid/vindicator_post_wave_5",
                            "minecraft:iron_axe",
                        )
                    } else {
                        provider_picks("minecraft:raid/vindicator", "minecraft:iron_axe")
                    }
                } else {
                    Vec::new()
                };
                horizon_client::mobs::finalize::set_item(
                    m,
                    horizon_client::mobs::finalize::MAINHAND,
                    "minecraft:iron_axe",
                );
                for (enchantment, level) in picked {
                    gear::upgrade(m, MAIN, &enchantment, level);
                }
            }
            _ => {}
        }
    }
}
