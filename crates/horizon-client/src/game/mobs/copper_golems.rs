//! Copper golems on the game side: what their brain (`mobs::transport_items`)
//! does to chests (opener counts, the lid block events, slots), the openers
//! recheck, turning into statues, and the hand-over, waxing, scraping and
//! shearing interactions.
use super::Game;
use super::level_sounds::LevelSound;
use horizon_client::{
    containers::BlockEntity,
    items::ItemStack,
    mobs::{
        Mob, Species,
        transport_items::{held, set_held},
    },
};
use horizon_core::random::RandomSource;
use horizon_world::chunk::BlockState;
use mod_api::SoundSource;

use horizon_core::nbt::{Compound, Tag};

/// `ContainerOpenersCounter.CHECK_TICK_DELAY`.
const RECHECK_TICKS: i64 = 5;

impl Game<'_> {
    /// `OfferFlowerGoal.stop` (`MobEvent::Gift`): the item on the target's
    /// empty antenna, as a guaranteed drop.
    pub(super) fn receive_gift(&mut self, target: u32, item: &'static str) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == target)
            && m.saddle_item().is_none()
        {
            m.set_saddle(Some(ItemStack::new(item, 1)));
            // OfferFlowerGoal.stop: Mob.setGuaranteedDrop(antenna).
            horizon_client::mobs::finalize::set_drop_chance(
                m,
                horizon_items::equipment::SADDLE,
                2.0,
            );
        }
    }
    /// A copper golem opened or closed a chest half: the counter changes, the
    /// first opener posts CONTAINER_OPEN and the last closer CONTAINER_CLOSE
    /// (`ContainerOpenersCounter.incrementOpeners` / `decrementOpeners`), and
    /// the clients see the block event (`openerCountChanged`).
    pub(super) fn golem_chest_open(&mut self, chest: [i32; 3], open: bool, mob: u32) {
        // Kept at the chest's stored position: every alias of a chest is the one chest.
        let key = self
            .world
            .block_entities
            .stored((chest[0], chest[1], chest[2]));
        let entry = self.world.chest_openers.entry(key).or_insert((0, 0.0));
        let before = entry.0;
        if open {
            entry.0 += 1;
            entry.1 = entry.1.max(3.0);
        } else {
            entry.0 -= 1;
            if entry.0 == 0 {
                entry.1 = 0.0;
            }
        }
        let count = entry.0;
        if count <= 0 {
            self.world.chest_openers.remove(&key);
        }
        let who = Some(horizon_client::mobs::Who::Mob(mob));
        if self.mod_menu_at(key).is_some()
            || (!open
                && self
                    .mod_container_viewers
                    .contains_key(&(self.dim.id(), key)))
        {
            self.mod_container_opener_changed(key, open, who);
        } else if open && before == 0 {
            self.post_block_game_event("minecraft:container_open", chest, who, None);
        } else if !open && count == 0 {
            self.post_block_game_event("minecraft:container_close", chest, who, None);
        }
        self.block_entity_event(chest, 1, count.max(0));
        // The guests get the same `ClientboundBlockEventPacket` (the lid).
        self.lan_block_event(chest, 1, count.max(0));
    }
    /// A copper golem took from or filled a chest slot.
    pub(super) fn golem_chest_slot(
        &mut self,
        chest: [i32; 3],
        slot: usize,
        stack: Option<ItemStack>,
    ) {
        let name = self
            .res
            .facts()
            .get(self.world.block(chest[0], chest[1], chest[2]))
            .name
            .clone();
        if !horizon_client::containers::is_chest_block(&name) {
            return;
        }
        let key = (chest[0], chest[1], chest[2]);
        if let Some(e @ BlockEntity::Chest(_)) = self.world.block_entities.get_mut(&key)
            && let Some(s) = e.slots_mut().get_mut(slot)
        {
            *s = stack;
            // TransportItemsBetweenContainers calls Container.setChanged.
            self.container_changed(key);
        }
    }
    /// `ContainerOpenersCounter.recheckOpeners` every five ticks: the golems
    /// whose opened chest is this one, within its range plus 4; when none
    /// is left the chest closes (a double chest the golem left open).
    pub(super) fn recheck_golem_openers(&mut self) {
        if self.world.game_time % RECHECK_TICKS != 0 {
            return;
        }
        let open: Vec<(i32, i32, i32)> = self.world.chest_openers.keys().copied().collect();
        for key in open {
            let p = [key.0, key.1, key.2];
            let other = self.chest_other_half(key).map(|o| [o.0, o.1, o.2]);
            let range = self.world.chest_openers.get(&key).map_or(0.0, |o| o.1) + 4.0;
            let area = horizon_core::geometry::Aabb::new(
                horizon_core::geometry::Vec3::new(
                    f64::from(p[0]) - range,
                    f64::from(p[1]) - range,
                    f64::from(p[2]) - range,
                ),
                horizon_core::geometry::Vec3::new(
                    f64::from(p[0]) + 1.0 + range,
                    f64::from(p[1]) + 1.0 + range,
                    f64::from(p[2]) + 1.0 + range,
                ),
            );
            let count = self
                .mobs
                .iter()
                .filter(|m| {
                    m.species() == Species::CopperGolem
                        && !m.removed
                        && m.extra.opened_chest.is_some_and(|o| {
                            // A golem at an alias of the chest counts near its own copy.
                            let stored = self.world.block_entities.stored((o[0], o[1], o[2]));
                            let shift = [o[0] - stored.0, o[1] - stored.1, o[2] - stored.2];
                            let (o, near) = (
                                [stored.0, stored.1, stored.2],
                                area.move_by(horizon_core::geometry::Vec3::new(
                                    f64::from(shift[0]),
                                    f64::from(shift[1]),
                                    f64::from(shift[2]),
                                )),
                            );
                            (o == p || Some(o) == other) && m.bounds().intersects(near)
                        })
                })
                .count() as i32;
            let before = self.world.chest_openers.get(&key).map_or(0, |o| o.0);
            if count == before {
                continue;
            }
            // `recheckOpeners`: the game event has no source.
            if count == 0 {
                self.world.chest_openers.remove(&key);
                self.golem_chest_sound(p, false);
                if self.mod_menu_at(key).is_none()
                    && !self
                        .mod_container_viewers
                        .contains_key(&(self.dim.id(), key))
                {
                    self.post_block_game_event("minecraft:container_close", p, None, None);
                }
            } else if let Some(o) = self.world.chest_openers.get_mut(&key) {
                o.0 = count;
            }
            self.block_entity_event(p, 1, count);
            self.lan_block_event(p, 1, count);
        }
    }
    /// `ChestBlockEntity.playSound` for a chest the recheck closed: a
    /// double chest's left half is silent, its right half sounds from
    /// half a block toward the left half (`facing.getCounterClockwise()`).
    /// The recheck runs per half key, so both halves reach here.
    fn golem_chest_sound(&mut self, p: [i32; 3], open: bool) {
        let block = self.world.block(p[0], p[1], p[2]);
        let (half, facing) = self
            .pack
            .assets
            .registry
            .state(block)
            .map(|s| {
                (
                    s.properties.get("type").cloned(),
                    s.properties.get("facing").cloned(),
                )
            })
            .unwrap_or_default();
        if half.as_deref() == Some("left") {
            return;
        }
        let name = self.res.facts().get(block).name.clone();
        let base = name
            .trim_start_matches("minecraft:")
            .trim_start_matches("waxed_");
        let kind = if !base.ends_with("copper_chest") {
            "chest"
        } else if base.starts_with("weathered") {
            "copper_chest_weathered"
        } else if base.starts_with("oxidized") {
            "copper_chest_oxidized"
        } else {
            "copper_chest"
        };
        let side = if open { "open" } else { "close" };
        let mut at = [
            f64::from(p[0]) + 0.5,
            f64::from(p[1]) + 0.5,
            f64::from(p[2]) + 0.5,
        ];
        if half.as_deref() == Some("right") {
            // `facing.getCounterClockwise()`: north to west, west to
            // south, south to east, east to north.
            let (dx, dz) = match facing.as_deref() {
                Some("north") => (-1, 0),
                Some("south") => (1, 0),
                Some("west") => (0, 1),
                _ => (0, -1),
            };
            at[0] += f64::from(dx) * 0.5;
            at[2] += f64::from(dz) * 0.5;
        }
        let pitch = self.world.random.next_float() * 0.1 + 0.9;
        self.audio.play(
            &format!("minecraft:block.{kind}.{side}"),
            Some(at),
            0.5,
            pitch,
        );
    }
    /// `CopperGolem.turnToStatue`, which its weathering asked for.
    pub(super) fn golem_become_statue(&mut self, id: u32) {
        let Some(i) = self.mobs.iter().position(|m| m.id == id) else {
            return;
        };
        self.with_entity_held_out(id, |game| {
            let mut m = game.mobs[i].clone();
            game.golem_turn_to_statue(&mut m);
            if !game
                .persist
                .removals
                .contains(&super::commands::Target::Mob(id))
                && let Some(i) = game.mobs.iter().position(|x| x.id == id)
            {
                game.mobs.update(i, |owner| {
                    horizon_client::join_seq::store_back(owner, m);
                });
            }
        });
    }
    fn golem_turn_to_statue(&mut self, m: &mut Mob) {
        let pos = [
            m.position.x.floor() as i32,
            m.position.y.floor() as i32,
            m.position.z.floor() as i32,
        ];
        // The pose comes from the golem's own random (`this.random.nextInt(0, 4)`).
        let pose = ["standing", "sitting", "running", "star"]
            [m.random.next_int_bound(4).unwrap_or(0) as usize];
        // Direction.fromYRot.
        let facing = ["south", "west", "north", "east"]
            [((f64::from(m.yaw) / 90.0 + 0.5).floor() as i32 & 3) as usize];
        let state = BlockState {
            name: "minecraft:oxidized_copper_golem_statue".into(),
            properties: [
                ("facing".to_string(), facing.to_string()),
                ("copper_golem_pose".to_string(), pose.to_string()),
                ("waterlogged".to_string(), "false".to_string()),
            ]
            .into(),
        };
        let registry = self.pack.assets.registry;
        let Some(id) = registry.id(&state) else {
            return;
        };
        if self.level_set(pos, id).is_err() {
            return;
        }
        // `createStatue`: the golem's custom name goes into the statue's components.
        let mut components = Compound::new();
        if let Some(name) = self.golem_name_tag(m) {
            components.insert("minecraft:custom_name".into(), name);
        }
        self.world.block_entities.insert(
            (pos[0], pos[1], pos[2]),
            BlockEntity::CopperGolemStatue(components),
        );
        self.golem_drop_equipment(m);
        m.extra.opened_chest = None;
        if m.extra.leash.is_some() {
            // `turnToStatue`: `dropLeash` only under `entity_drops`,
            // else `removeLeash`.
            let drop = self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::ENTITY_DROPS);
            self.break_leash(m.id, drop, false);
            m.extra.leash = None;
        }
        m.removed = true;
        self.audio.play(
            "minecraft:entity.copper_golem_become_statue",
            Some([m.position.x, m.position.y, m.position.z]),
            1.0,
            1.0,
        );
    }
    /// The golem's `CustomName` as a component: the styled name it was loaded
    /// or summoned with while it still matches the plain name, else the plain one.
    fn golem_name_tag(&self, m: &Mob) -> Option<Tag> {
        let plain = m.custom_name.as_ref()?;
        let saved = self
            .persist
            .raw
            .get(&m.id)
            .and_then(|raw| raw.get("CustomName"))
            .filter(|name| match name {
                Tag::String(s) => s.to_string_lossy() == *plain,
                Tag::Compound(_) => matches!(
                    name.get("text"),
                    Some(Tag::String(s)) if s.to_string_lossy() == *plain
                ),
                _ => false,
            });
        Some(
            saved
                .cloned()
                .unwrap_or_else(|| Tag::String(plain.as_str().into())),
        )
    }
    /// `Entity.setCustomName` of golem `id` with the component `name`: its plain
    /// and styled forms, and the saved compound a later save writes it from.
    fn name_golem(&mut self, id: u32, name: Tag) {
        let plain = match &name {
            Tag::String(s) => Some(s.to_string_lossy()),
            Tag::Compound(_) => match name.get("text") {
                Some(Tag::String(s)) => Some(s.to_string_lossy()),
                _ => None,
            },
            _ => None,
        };
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            m.custom_name = plain;
            m.custom_name_text = Some(horizon_client::entity_nbt::name_text(&name));
        }
        if let Tag::Compound(raw) = self
            .persist
            .raw
            .entry(id)
            .or_insert_with(|| Tag::Compound(Default::default()))
        {
            raw.insert("CustomName".into(), name);
        }
    }
    /// `Mob.dropPreservedEquipment`: every equipment slot whose drop chance
    /// is preserved (> 1.0), in `EquipmentSlot` order, taken off the golem.
    /// Clear the transport copy of the carried stack when the main hand went
    /// with the preserved drops. The carried stack itself drops, not the
    /// plain stack the generic port synthesizes for a count-1 held stack
    /// with no components, so its provenance id survives; any enchantments
    /// or trim the synthesized stack carried from the gear store stay on it.
    /// That swap is only for the main hand the generic port took in this
    /// call: on the death path `finish_death` may already have dropped and
    /// cleared it while the transport copy remains, leaving a later
    /// preserved slot first in the drops.
    pub(super) fn golem_preserved_equipment(m: &mut Mob) -> Vec<ItemStack> {
        let carried = held(m).cloned();
        let preserved_mainhand = carried.is_some()
            && horizon_client::mobs::drops::is_preserved(m, "mainhand")
            && horizon_client::mobs::finalize::equipment_stack(
                m,
                horizon_core::equipment_slot::EquipmentSlot::MainHand,
            )
            .is_some_and(|s| s.count > 0 && &*s.item != "minecraft:air");
        let mut dropped = horizon_client::mobs::drops::drop_preserved_equipment(m);
        if preserved_mainhand
            && let Some(stack) = dropped.first_mut()
            && let Some(held_stack) = carried.as_ref()
            && *stack.item == *held_stack.item
        {
            let mut held_stack = held_stack.clone();
            if !stack.enchantments().is_empty() {
                held_stack.set_crafting_enchantments(stack.enchantments().to_vec());
            }
            if let Some(trim) = stack.data().and_then(|d| d.trim.clone()) {
                held_stack.data_mut().trim = Some(trim);
            }
            *stack = held_stack;
        }
        if m.extra.main_hand_stack().is_none() {
            set_held(m, None);
        }
        dropped
    }
    /// `golem_preserved_equipment`, each `spawnAtLocation` at the golem's feet
    /// (a golem turning into a statue).
    pub(super) fn golem_drop_equipment(&mut self, m: &mut Mob) {
        let at = m.position;
        for stack in Self::golem_preserved_equipment(m) {
            self.spawn_at_location(at, 0.0, stack);
        }
    }
    // ---- interactions -----------------------------------------------------
    /// `WeatheringCopperGolemStatueBlock.useItemOn`: an axe on an unoxidized
    /// statue turns it back into a golem (`CopperGolemStatueBlockEntity.removeStatue`),
    /// wearing the axe. Weathered statues are scraped by the axe's own
    /// transform instead.
    pub(super) fn use_golem_statue(&mut self, pos: [i32; 3], held: Option<&ItemStack>) -> bool {
        if !held.is_some_and(|s| self.is_axe(&s.item)) {
            return false;
        }
        let registry = self.pack.assets.registry;
        let Some(state) = registry.state(self.world.block(pos[0], pos[1], pos[2])) else {
            return false;
        };
        if state.name != "minecraft:copper_golem_statue" {
            return false;
        }
        // `Direction.toYRot` of the statue's facing.
        let yaw = match state.properties.get("facing").map(String::as_str) {
            Some("west") => 90.0,
            Some("north") => 180.0,
            Some("east") => 270.0,
            _ => 0.0,
        };
        let waterlogged = state
            .properties
            .get("waterlogged")
            .is_some_and(|w| w == "true");
        // initCopperGolem: at the block's feet, facing as the statue does.
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]),
            f64::from(pos[2]) + 0.5,
        ];
        // `removeStatue`: the golem takes the custom name the statue keeps.
        let name = match self.world.block_entities.get(&(pos[0], pos[1], pos[2])) {
            Some(BlockEntity::CopperGolemStatue(components)) => {
                components.get(&"minecraft:custom_name".into()).cloned()
            }
            _ => None,
        };
        let Some(id) = self.spawn_mob_raw("minecraft:copper_golem", at, true) else {
            return false;
        };
        if let Some(name) = name {
            self.name_golem(id, name);
        }
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            m.yaw = yaw;
            m.previous_yaw = yaw;
            m.body_yaw = yaw;
            m.previous_body_yaw = yaw;
            m.head_yaw = yaw;
            m.previous_head_yaw = yaw;
        }
        self.damage_held(1);
        self.audio
            .play("minecraft:entity.copper_golem.spawn", Some(at), 1.0, 1.0);
        // Level.removeBlock(pos, false): air, or the water the statue stood in.
        let replacement = registry.default_state(if waterlogged {
            "minecraft:water"
        } else {
            "minecraft:air"
        });
        if let Some(replacement) = replacement {
            let _ = self.level_set(pos, replacement);
        }
        self.world.block_entities.remove(&(pos[0], pos[1], pos[2]));
        true
    }
    /// `CopperGolem.mobInteract`; true when handled.
    pub(super) fn interact_copper_golem(&mut self, index: usize, item: &str) -> bool {
        if self.mobs[index].species() != Species::CopperGolem || !self.mobs[index].alive() {
            return false;
        }
        let at = {
            let m = &self.mobs[index];
            [m.position.x, m.position.y, m.position.z]
        };
        if item.is_empty() {
            // Empty hand: the golem throws what it carries back.
            let Some(h) = held(&self.mobs[index]).cloned() else {
                return false;
            };
            set_held(&mut self.mobs[index], None);
            // BehaviorUtils.throwItem: from 0.3 below the golem's eyes towards
            // the player's feet at 0.3 blocks a tick, default pickup delay.
            let p = self.player.as_ref().map(|p| p.position);
            let eye = self.mobs[index].eye_height();
            let from = [at[0], at[1] + eye - f64::from(0.3f32), at[2]];
            let v = p.map_or([0.0; 3], |p| {
                let d = [p.x - at[0], p.y - at[1], p.z - at[2]];
                let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if len < 1.0e-5 {
                    return [0.0; 3];
                }
                let k = f64::from(0.3f32);
                [d[0] / len * k, d[1] / len * k, d[2] / len * k]
            });
            self.spawn_item(h, from, v, 10);
            return true;
        }
        let name = item;
        let is_axe = self.is_axe(name);
        let waxed = self.mobs[index].extra.vector[0] as i64 == -2;
        if self.held_shears(super::item_abilities::ability::SHEARS_HARVEST)
            && self.golem_shearable(index)
        {
            // CopperGolem.shear: the sound, the antenna slot emptied (an
            // unequip) and the flower dropped 1.5 up.
            // level.playSound(null, this, COPPER_GOLEM_SHEAR, PLAYERS, 1, 1).
            let shear = LevelSound::new("minecraft:entity.copper_golem.shear", at, 1.0, 1.0)
                .in_source(SoundSource::Players);
            self.play_bound_sound(shear, self.mobs[index].id, None);
            let antenna = self.mobs[index].saddle_item();
            self.mobs[index].set_saddle(None);
            let id = self.mobs[index].id;
            self.mob_equip_event(id, at, false);
            if let Some(a) = antenna {
                let p = self.mobs[index].position;
                self.spawn_at_location(p, 1.5, a);
            }
            // mobInteract: gameEvent(SHEAR, player) after the shear, before the
            // tool's damage.
            let ctx = self.who_context(Some(horizon_client::mobs::Who::Player), None);
            self.post_game_event("minecraft:shear", at, ctx);
            self.damage_held_tool();
            return true;
        }
        let block = {
            let p = self.mobs[index].position;
            [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
        };
        if name == "minecraft:honeycomb" && !waxed {
            self.mobs[index].extra.vector[0] = -2.0;
            self.level_event_at(3003, block, 0);
            self.audio
                .play("minecraft:item.honeycomb.wax_on", Some(at), 1.0, 1.0);
            self.consume_held();
            return true;
        }
        if is_axe && waxed {
            self.mobs[index].extra.vector[0] = -1.0;
            // level.playSound(null, this, AXE_SCRAPE, getSoundSource(), 1, 1).
            let scrape = LevelSound::new("minecraft:item.axe.scrape", at, 1.0, 1.0)
                .in_source(SoundSource::Neutral);
            self.play_bound_sound(scrape, self.mobs[index].id, None);
            self.level_event_at(3004, block, 0);
            self.damage_held_tool();
            return true;
        }
        if is_axe && self.mobs[index].extra.variant > 0 {
            let m = &mut self.mobs[index];
            m.extra.vector[0] = -1.0;
            m.extra.variant = horizon_client::mobs::copper_golem::weather_previous(m.extra.variant);
            let id = m.id;
            self.persist.force_meta(id, 16);
            let scrape = LevelSound::new("minecraft:item.axe.scrape", at, 1.0, 1.0)
                .in_source(SoundSource::Neutral);
            self.play_bound_sound(scrape, id, None);
            self.level_event_at(3005, block, 0);
            self.damage_held_tool();
            return true;
        }
        false
    }
    /// `ItemStack.is(ItemTags.AXES)` against the active item view (the
    /// world's data packs and synced server tags included, via
    /// [`Game::items`]), as the statue and golem axe interactions ask.
    pub(super) fn is_axe(&self, item: &str) -> bool {
        self.items().item_in_tag("minecraft:axes", item)
    }
    /// `readyForShearing`: the antenna holds a flower shears take.
    pub(super) fn golem_shearable(&self, index: usize) -> bool {
        self.mobs[index].saddle_item().is_some_and(|a| {
            self.res
                .items()
                .item_tags
                .get("minecraft:shearable_from_copper_golem")
                .is_some_and(|t| t.contains(&*a.item))
        })
    }
}

#[cfg(test)]
#[path = "copper_golems/lifetime_tests.rs"]
mod lifetime_tests;

#[cfg(test)]
#[path = "copper_golems/preserved_equipment_tests.rs"]
mod preserved_equipment_tests;

#[cfg(test)]
#[path = "copper_golems/chest_sound_tests.rs"]
mod chest_sound_tests;

#[cfg(test)]
#[path = "copper_golems/statue_leash_tests.rs"]
mod statue_leash_tests;

#[cfg(test)]
#[path = "tests/golem_gift_tests.rs"]
mod golem_gift_tests;
