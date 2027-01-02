//! The location-based enchantment effects of what a mob wears (#20827): `LivingEntity`
//! runs them for every living entity, not only players and armor stands. Frost Walker
//! freezes the water around a mob's feet (`minecraft:replace_disk`), and Soul Speed gives
//! it its speed on soul sand and soil, wears its boots there and throws up soul particles.
//! A sulfur cube runs those of its body item's archetype (`location_based_effects`) too:
//! blue ice freezes the water around it.
use super::Game;
use super::enchant_effects::{
    location_disks, location_requirements, soul_speed_modifiers, soul_speed_tick,
};
use horizon_client::items::ItemStack;
use horizon_client::mobs::{MobEvent, Species, Who, finalize, gear::LocationEffects, sulfur_cube};
use horizon_core::position::BlockPos;
use horizon_core::random::RandomSource;
use horizon_items::equipment::{BODY, FEET, HEAD, SLOT_NAMES};

const SOUL_SPEED: &str = "minecraft:soul_speed";

/// What one mob wears and where it stands, read before its effects run.
struct Wearer {
    id: u32,
    stacks: [Option<ItemStack>; 8],
    on_soul: bool,
}

impl Game<'_> {
    /// `LivingEntity.baseTick`'s `EnchantmentHelper.tickEffects` and `onChangedBlock`, the
    /// `onChangedBlock` of the landing in `checkFallDamage`, and `collectEquipmentChanges`'
    /// `runLocationChangedEffects` and `stopLocationBasedEffects`, for the mobs about to tick
    /// that wear an enchantment with such effects. Run on the server before the mobs tick:
    /// that is where `baseTick` runs them, from where the last tick's move left the mob, and
    /// its landing in that move comes first. A mob whose tick an `EntityTickEvent.Pre`
    /// canceled in `round` has none.
    pub(in crate::game) fn mob_location_effects(
        &mut self,
        round: &crate::game::native_ticks::TickRound,
        lazy_passengers: &std::collections::HashSet<u32>,
        filter: crate::game::creatures::MobTickFilter<'_>,
    ) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        let ticking = self.entity_ticking_area();
        let wearers: Vec<Wearer> = {
            let enchantments = &self.stations().enchantments;
            let mut wearers = Vec::new();
            let mut world = None;
            for m in self.mobs.iter().filter(|m| {
                !m.removed
                    && filter.includes(m.id)
                    && !round.canceled(m.id)
                    && !lazy_passengers.contains(&m.id)
            }) {
                let (x, z) = (m.position.x.floor() as i32, m.position.z.floor() as i32);
                if !(m.extra.location_effects.is_some() || has_location_effects(enchantments, m))
                    || !self.world.loaded(x, z)
                    || !ticking(x, z)
                {
                    continue;
                }
                let w = world.get_or_insert_with(|| self.mob_world_base(&[]));
                let [bx, by, bz] = m.movement_affecting_pos(w);
                let name = &w.facts.get(w.world.block(bx, by, bz)).name;
                wearers.push(Wearer {
                    id: m.id,
                    stacks: worn_stacks(m),
                    on_soul: w.has_tag("minecraft:soul_speed_blocks", name),
                });
            }
            wearers
        };
        for mut wearer in wearers {
            self.mob_wearer_effects(&mut wearer);
        }
    }

    fn mob_wearer_effects(&mut self, wearer: &mut Wearer) {
        let Some(index) = self.mob_index.find(&self.mobs, wearer.id) else {
            return;
        };
        let m = &mut self.mobs[index];
        let fresh = m.extra.location_effects.is_none();
        let mut state = m.extra.location_effects.take().unwrap_or_default();
        let block = BlockPos::containing(m.position);
        let block = [block.x, block.y, block.z];
        // `lastPos` starts out null, and is kept for every mob: one that has just put
        // on its first such piece compares with where its last tick began.
        let moved = if fresh {
            let was = BlockPos::containing(m.previous);
            m.first_tick || [was.x, was.y, was.z] != block
        } else {
            state.block != Some(block)
        };
        state.block = Some(block);
        let landed = std::mem::take(&mut state.landed);
        let alive = m.alive();
        let all = [true; 8];
        if landed {
            self.mob_location_changed(wearer, &mut state, all);
            self.cube_location_changed(wearer, None);
        }
        self.mob_tick_effects(wearer, index);
        if moved && alive {
            self.mob_location_changed(wearer, &mut state, all);
            self.cube_location_changed(wearer, None);
        }
        // collectEquipmentChanges, after baseTick: a slot whose stack changed (boots
        // Soul Speed has just worn too) stops the effects of what it held, then runs
        // those of what it holds, unless that is broken.
        let Some(index) = self.mob_index.find(&self.mobs, wearer.id) else {
            return;
        };
        wearer.stacks = worn_stacks(&self.mobs[index]);
        let changed: [bool; 8] = std::array::from_fn(|i| wearer.stacks[i] != state.seen[i]);
        if changed.iter().any(|c| *c) {
            if changed[BODY] {
                self.cube_location_changed(wearer, state.seen[BODY].as_ref());
            }
            if changed[FEET] && state.seen[FEET].is_some() {
                self.stop_mob_soul_speed(&mut state);
            }
            let run = std::array::from_fn(|i| {
                changed[i]
                    && wearer.stacks[i]
                        .as_ref()
                        .is_some_and(|stack| !self.stack_broken(stack))
            });
            self.mob_location_changed(wearer, &mut state, run);
            state.seen.clone_from(&wearer.stacks);
        }
        let Some(index) = self.mob_index.find(&self.mobs, wearer.id) else {
            return;
        };
        // Nothing left to remember once it wears no such piece and Soul Speed is off.
        let keep = state.soul_speed > 0
            || has_location_effects(&self.stations().enchantments, &self.mobs[index]);
        self.mobs[index].extra.location_effects = keep.then_some(state);
    }

    /// `EnchantmentHelper.runLocationChangedEffects` over the slots in `run`: Frost
    /// Walker's disk and Soul Speed's attributes and boot wear.
    fn mob_location_changed(
        &mut self,
        wearer: &Wearer,
        state: &mut LocationEffects,
        run: [bool; 8],
    ) {
        let Some(index) = self.mob_index.find(&self.mobs, wearer.id) else {
            return;
        };
        let m = &self.mobs[index];
        let at = [m.position.x, m.position.y, m.position.z];
        let (on_ground, riding, flying) =
            (m.on_ground, m.extra.mount.is_some(), m.extra.fall_flying);
        let enchantments = &self.stations().enchantments;
        let worn = wearer
            .stacks
            .iter()
            .zip(SLOT_NAMES)
            .enumerate()
            .filter(|(i, _)| run[*i])
            .map(|(_, (stack, slot))| (stack.as_ref(), slot));
        let disks = location_disks(enchantments, worn, on_ground, riding);
        let level = soul_speed_level(enchantments, &wearer.stacks, run);
        for (effect, level) in disks {
            self.mob_replace_disk(&effect, level, at, wearer.id);
        }
        if level == 0 {
            return;
        }
        // Soul Speed's attribute effect: on a soul speed block, or still in the air
        // once active, and never riding or gliding.
        let active = state.soul_speed > 0;
        let wanted = !riding && !flying && (wearer.on_soul || (active && !on_ground));
        if wanted && !active {
            let modifiers = soul_speed_modifiers(&self.stations().enchantments, level);
            state.soul_speed = level;
            state.speed = added(&modifiers, "minecraft:movement_speed");
            state.efficiency = added(&modifiers, "minecraft:movement_efficiency");
        } else if !wanted && active {
            self.stop_mob_soul_speed(state);
        }
        // The wear's `random_chance` comes first in its `all_of`: the level random is
        // drawn before the ground and the block are looked at.
        let roll = self.world.random.next_float() < 0.04;
        if roll && on_ground && wearer.on_soul {
            self.wear_mob_piece(wearer.id, FEET, 1);
            // LivingEntity.onEquippedItemBroken stops the effects of boots that broke.
            let broke = self
                .mob_index
                .find(&self.mobs, wearer.id)
                .is_none_or(|i| self.mobs[i].extra.slot_stack(FEET).is_none());
            if broke {
                self.stop_mob_soul_speed(state);
            }
        }
    }

    /// `SulfurCube.onChangedBlock`, and its `collectEquipmentChanges` for a body item that was
    /// `previous`: the archetype's `replace_disk` effects, at enchantment level 1. Vanilla also
    /// tracks which are active, but `ReplaceDisk` runs either way and does nothing when deactivated.
    fn cube_location_changed(&mut self, wearer: &Wearer, previous: Option<&ItemStack>) {
        let Some(body) = &wearer.stacks[BODY] else {
            return;
        };
        let Some(index) = self.mob_index.find(&self.mobs, wearer.id) else {
            return;
        };
        let m = &self.mobs[index];
        if m.species() != Species::SulfurCube {
            return;
        }
        let at = [m.position.x, m.position.y, m.position.z];
        let (on_ground, riding) = (m.on_ground, m.extra.mount.is_some());
        for effect in sulfur_cube::location_effects(&body.item, previous.map(|s| &*s.item)) {
            if effect["effect"]["type"] == "minecraft:replace_disk"
                && location_requirements(&effect["requirements"], on_ground, riding)
            {
                self.mob_replace_disk(&effect["effect"], 1, at, wearer.id);
            }
        }
    }

    /// `ReplaceDisk.apply` for a mob, which needs the `mob_griefing` rule.
    fn mob_replace_disk(&mut self, effect: &serde_json::Value, level: u32, at: [f64; 3], id: u32) {
        if (self.ui.rules).bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING) {
            self.replace_disk(effect, level, at, Who::Mob(id));
        }
    }

    /// Soul Speed's part of a stand's `runLocationChangedEffects`, for the slots in `run`: while
    /// it is active, it adds to the stand's `movement_efficiency`, so soul sand does not slow it.
    /// Each slot is active for itself (`LivingEntity.activeLocationDependentEnchantments`) and adds
    /// a modifier of its own. A `changed` slot first stops the effects of what it held. Nothing else
    /// of the enchantment reaches a stand yet.
    pub(super) fn stand_soul_speed(&mut self, index: usize, changed: [bool; 8], run: [bool; 8]) {
        let a = &self.armor_stands[index];
        let enchantments = &self.stations().enchantments;
        let mut active: [Option<f64>; 8] =
            std::array::from_fn(|slot| a.soul_speed[slot].filter(|_| !changed[slot]));
        let levels: [u32; 8] = std::array::from_fn(|slot| {
            let only = std::array::from_fn(|i| i == slot && run[i]);
            soul_speed_level(enchantments, a.equipment.iter(), only)
        });
        if levels.iter().any(|level| *level > 0) {
            let on = horizon_client::motion::block_support_at(
                &self.world,
                self.world_movement(),
                a.position,
                a.support.supporting_block,
                horizon_world::movement_support::MOVEMENT_SUPPORT_OFFSET,
            );
            let facts = self.res.facts();
            let name = &facts.get(self.world.block(on.x, on.y, on.z)).name;
            let on_soul = world_items!(self)
                .block_tags
                .get("minecraft:soul_speed_blocks")
                .is_some_and(|blocks| blocks.contains(&**name));
            for (active, level) in active.iter_mut().zip(levels).filter(|(_, l)| *l > 0) {
                let wanted = a.vehicle.is_none()
                    && !a.fall_flying
                    && (on_soul || (active.is_some() && !a.on_ground));
                *active = wanted.then(|| {
                    active.unwrap_or_else(|| {
                        added(
                            &soul_speed_modifiers(enchantments, level),
                            "minecraft:movement_efficiency",
                        )
                    })
                });
            }
        }
        if active != a.soul_speed {
            self.armor_stands[index].soul_speed = active;
        }
    }

    /// `EnchantmentAttributeEffect.onDeactivated`: Soul Speed's modifiers come off.
    fn stop_mob_soul_speed(&mut self, state: &mut LocationEffects) {
        state.soul_speed = 0;
        state.speed = 0.0;
        state.efficiency = 0.0;
    }

    /// `EnchantmentHelper.tickEffects`: Soul Speed's `minecraft:tick` effects, a soul
    /// particle every fifth tick the mob walks on a soul speed block, and sometimes a
    /// sound. The sound's 35% chance draws from the level random every tick.
    fn mob_tick_effects(&mut self, wearer: &Wearer, index: usize) {
        let level = soul_speed_level(&self.stations().enchantments, &wearer.stacks, [true; 8]);
        if level == 0 {
            return;
        }
        let m = &mut self.mobs[index];
        let position = [m.position.x, m.position.y, m.position.z];
        // A mob's `getKnownMovement` is its delta movement; `periodic_tick` reads
        // `tickCount`, which the level counts up before the tick.
        let moved = [m.velocity.x, m.velocity.y, m.velocity.z];
        let walking = moved[0] * moved[0] + moved[2] * moved[2] >= 1.0e-10;
        let due = m.age.wrapping_add(1).is_multiple_of(5);
        let tick_effects = !m.extra.fall_flying && m.on_ground && walking && wearer.on_soul && due;
        let (particle, pitch) = soul_speed_tick(
            position,
            moved,
            m.width(),
            tick_effects,
            m.silent,
            &mut self.world.random,
            &mut m.random,
        );
        if let Some((at, velocity)) = particle {
            self.soul_particle(at, velocity);
        }
        if let Some(pitch) = pitch {
            let _ = self.handle_mob_events(vec![MobEvent::Sound(
                "particle.soul_escape",
                position,
                0.6,
                pitch,
            )]);
        }
    }

    /// Soul Speed's `sendParticles`: one soul particle moving at `velocity`, to the
    /// players around (the window's own player is one of them).
    fn soul_particle(&mut self, at: [f64; 3], velocity: [f64; 3]) {
        if let Some(host) = self.lan.as_ref() {
            crate::game::lan_particles::send_soul_particle(host, at, velocity);
            return;
        }
        let kind = "soul";
        let _ = self.handle_mob_events(vec![MobEvent::ParticleAt { kind, at, velocity }]);
    }
}

/// `getItemBySlot` for each `EquipmentSlot`: the hands and armour with the enchantments
/// and trims of the gear table, the body and the saddle as kept.
fn worn_stacks(m: &horizon_client::mobs::Mob) -> [Option<ItemStack>; 8] {
    std::array::from_fn(|slot| {
        if slot <= HEAD {
            finalize::item_stack(m, slot)
        } else {
            m.extra.slot_stack(slot).cloned()
        }
    })
}

/// What Soul Speed's `add_value` modifiers add to `attribute`.
fn added(modifiers: &[(String, String, f64, String)], attribute: &str) -> f64 {
    (modifiers.iter())
        .filter(|(a, _, _, op)| a == attribute && op == "add_value")
        .map(|(_, _, amount, _)| amount)
        .sum()
}

/// Soul Speed's level on the pieces in `run` that it works in (`Enchantment.matchingSlot`).
fn soul_speed_level<'a>(
    enchantments: &horizon_client::enchant::Enchantments,
    stacks: impl IntoIterator<Item = &'a Option<ItemStack>>,
    run: [bool; 8],
) -> u32 {
    let Some(def) = enchantments.get(SOUL_SPEED) else {
        return 0;
    };
    (stacks.into_iter().zip(SLOT_NAMES).zip(run))
        .filter(|((_, slot), run)| *run && slot_matches(&def.slots, slot))
        .filter_map(|((stack, _), _)| stack.as_ref())
        .map(|stack| stack.enchantment_level(SOUL_SPEED))
        .max()
        .unwrap_or(0)
}

/// `EquipmentSlotGroup.test` for an enchantment's slot groups.
fn slot_matches(groups: &[String], slot: &str) -> bool {
    let armor = matches!(slot, "head" | "chest" | "legs" | "feet" | "body");
    let hand = matches!(slot, "mainhand" | "offhand");
    groups
        .iter()
        .any(|g| g == slot || g == "any" || (g == "armor" && armor) || (g == "hand" && hand))
}

/// Whether the mob has location effects to run: its enchantments' or its archetype's.
fn has_location_effects(
    enchantments: &horizon_client::enchant::Enchantments,
    m: &horizon_client::mobs::Mob,
) -> bool {
    wears_location_effects(enchantments, m) || sulfur_cube::has_location_effects(m)
}

/// Whether the mob wears or holds an enchantment with `location_changed` or `tick`
/// effects, read from its gear table and its body and saddle stacks without a copy.
fn wears_location_effects(
    enchantments: &horizon_client::enchant::Enchantments,
    m: &horizon_client::mobs::Mob,
) -> bool {
    let has = |levels: &[(std::sync::Arc<str>, u32)]| {
        levels.iter().any(|(id, _)| {
            enchantments.get(id).is_some_and(|def| {
                def.effects.get("minecraft:location_changed").is_some()
                    || def.effects.get("minecraft:tick").is_some()
            })
        })
    };
    horizon_client::mobs::gear::gear(m).is_some_and(|g| g.slots.iter().any(|l| has(l)))
        || (0..8).any(|slot| {
            m.extra
                .slot_stack(slot)
                .is_some_and(|s| has(s.enchantments()))
        })
}
