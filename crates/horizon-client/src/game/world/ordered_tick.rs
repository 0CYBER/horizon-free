//! PURPOSE: ticks items, experience orbs, primed TNT and falling blocks in the order
//! they joined the level, between the other kinds' batches.
//! WHY: `ServerLevel.tick` ticks every entity in join order, one kind among
//! the rest. A fixed item batch between the carts and the mobs split a
//! cart from its rider (#31029), just as a fixed TNT batch let a boat move
//! before an earlier TNT blew up (#6509).
//! REFS: vanilla `ServerLevel.tick` (`entityTickList.forEach`),
//! `EntityTickList`; `join_seq.rs`; `tools/test_tick_order_parity.py`.
//! LOGS: none. READS-BY: `Game::tick_world`, `tick_mobs`.
//! ENDS-WHEN: every kind ticks from the join-order walk.

use super::{Game, Result};
use horizon_client::entities::ObstacleGrid;
use horizon_client::join_seq::JoinSeq;
use horizon_core::geometry::{Aabb, Vec3};
use horizon_gameplay::ordered_tick::{self as gp, OrderedTickHost, Pending};

pub(super) use horizon_gameplay::ordered_tick::{Batch, TickRestarts};

/// Progress through this level's ordered entity turns.
pub(super) type OrderedTicks =
    gp::OrderedTicks<super::item_entities::ItemTurns, super::native_ticks::TickRound>;

/// Whether an `OtherEntity` is kept without simulation (displays, markers,
/// interactions) rather than ticked by its own pass or quarantined.
fn is_unsimulated_other(o: &super::commands::OtherEntity) -> bool {
    o.knot_check.is_none() && o.eye.is_none() && !super::general::quarantined_kind(&o.kind)
}

impl OrderedTickHost for Game<'_> {
    type Error = Box<dyn std::error::Error>;
    type Round = super::native_ticks::TickRound;
    type Followed = Vec<super::xp_orb_targeting::OrbCandidate>;

    fn prepare_ordered_sizes(&mut self) {
        self.native_ordered_entity_sizes();
    }

    fn take_unsimulated_round(&mut self, late: bool) -> Option<Self::Round> {
        if !late && !self.others.is_empty() && self.ordered.unsimulated.is_none() {
            self.ordered.unsimulated = Some(self.native_tick_round());
        }
        self.ordered.unsimulated.take()
    }

    fn put_unsimulated_round(&mut self, round: Option<Self::Round>) {
        self.ordered.unsimulated = round;
    }

    fn collect_pending(
        &mut self,
        cut: JoinSeq,
        late: bool,
        unsimulated_round: Option<&Self::Round>,
    ) -> Vec<(JoinSeq, Pending, JoinSeq)> {
        let mut pending = std::mem::take(&mut self.ordered.pending_buf);
        pending.clear();
        let ordered = &self.ordered;
        for e in self.orbs.iter() {
            ordered.offer_pending(&mut pending, e.join, Pending::Orb, cut, late);
        }
        for e in self.tnts.iter() {
            ordered.offer_pending(&mut pending, e.join, Pending::Tnt, cut, late);
        }
        for e in self.falling.iter() {
            ordered.offer_pending(&mut pending, e.join, Pending::Falling, cut, late);
        }
        if let Some(round) = unsimulated_round.filter(|r| r.has_each()) {
            for o in self.others.iter() {
                if is_unsimulated_other(o) && round.each(&o.kind) {
                    ordered.offer_pending(&mut pending, o.join, Pending::Unsimulated, cut, late);
                }
            }
        }
        pending
    }

    fn return_pending_buf(&mut self, pending: Vec<(JoinSeq, Pending, JoinSeq)>) {
        self.ordered.pending_buf = pending;
    }

    fn start_tnt_falling_round(&mut self, needed: bool) -> Option<Self::Round> {
        needed.then(|| self.native_tick_round())
    }

    fn finish_tnt_falling_round(&mut self, round: Self::Round) {
        self.native_tick_post_batch(round);
    }

    fn tick_items_before(&mut self, cut: JoinSeq, obstacles: &mut Option<ObstacleGrid>) {
        Game::tick_items_before(self, cut, obstacles);
    }

    fn flush_ordered_item_removals(&mut self) {
        Game::flush_ordered_item_removals(self);
    }

    fn mark_ordered_done(&mut self, key: JoinSeq) {
        self.ordered.mark_done(key);
    }

    fn tick_pending_tnt(
        &mut self,
        join: JoinSeq,
        mut round: Option<&mut Self::Round>,
        obstacles: &mut Option<ObstacleGrid>,
        nearby: &mut Vec<Aabb>,
    ) -> Result<()> {
        let Some(i) = self.tnts.locate(join) else {
            return Ok(());
        };
        // Before the mods hear of the tick: a move they make in it counts.
        let at = self.tnts[i].position;
        self.tnts[i].previous = at;
        if !self.entity_ticking_area()(at.x.floor() as i32, at.z.floor() as i32) {
            self.went_idle(join);
            return Ok(());
        }
        let id = self.tnts[i].id;
        let ticks = match round {
            Some(ref mut r) => {
                let listening = r.listening();
                let ok = self.native_tick_pre_one(r, id, "minecraft:tnt");
                if listening {
                    *obstacles = None;
                }
                ok
            }
            None => true,
        };
        if !ticks || self.target_removed(&super::commands::Target::Tnt(id)) {
            return Ok(());
        }
        let Some(i) = self.tnts.locate(join) else {
            return Ok(());
        };
        #[cfg(feature = "state-digest")]
        self.trace_dispatch(&self.tnts[i], false);
        let t = &self.tnts[i];
        let area = t.bounds().expand_towards(t.velocity);
        obstacles
            .get_or_insert_with(|| ObstacleGrid::new(self.item_entity_collisions()))
            .near(area.inflate(Vec3::new(1.0, 1.0, 1.0)), nearby);
        let count = self.tnts.len();
        let res = self.tick_one_tnt(i, nearby);
        if self.tnts.len() < count {
            *obstacles = None;
        }
        if let Some(r) = round {
            self.native_tick_post_one(r, id, "minecraft:tnt");
            if r.listening() {
                *obstacles = None;
            }
        }
        res
    }

    fn tick_pending_falling(
        &mut self,
        join: JoinSeq,
        next_falling: &mut usize,
        mut round: Option<&mut Self::Round>,
        obstacles: &mut Option<ObstacleGrid>,
        nearby: &mut Vec<Aabb>,
    ) -> (bool, Result<()>) {
        let Some(i) = self.falling.locate_hinted(join, *next_falling) else {
            return (false, Ok(()));
        };
        *next_falling = i + 1;
        let at = self.falling[i].position;
        self.falling.update(i, |f| f.previous = at);
        if !self.entity_ticking_area()(at.x.floor() as i32, at.z.floor() as i32) {
            self.went_idle(join);
            return (false, Ok(()));
        }
        let id = self.falling[i].id;
        let ticks = match round {
            Some(ref mut r) => {
                let listening = r.listening();
                let ok = self.native_tick_pre_one(r, id, "minecraft:falling_block");
                if listening {
                    *obstacles = None;
                }
                ok
            }
            None => true,
        };
        if !ticks || self.target_removed(&super::commands::Target::Falling(id)) {
            return (false, Ok(()));
        }
        let Some(i) = self.falling.locate_hinted(join, i) else {
            return (false, Ok(()));
        };
        #[cfg(feature = "state-digest")]
        self.trace_dispatch(&self.falling[i], false);
        let f = &self.falling[i];
        let area = f.bounds().expand_towards(f.velocity);
        obstacles
            .get_or_insert_with(|| ObstacleGrid::new(self.item_entity_collisions()))
            .near(area.inflate(Vec3::new(1.0, 1.0, 1.0)), nearby);
        let res = self.tick_one_falling(i, nearby);
        if let Some(r) = round {
            self.native_tick_post_one(r, id, "minecraft:falling_block");
            if r.listening() {
                *obstacles = None;
            }
        }
        (true, res)
    }

    fn tick_pending_orb(
        &mut self,
        join: JoinSeq,
        followed: &mut Option<Self::Followed>,
        obstacles: &mut Option<ObstacleGrid>,
        nearby: &mut Vec<Aabb>,
    ) {
        let Some(i) = self.orbs.locate(join) else {
            return;
        };
        let at = self.orbs[i].position;
        if !self.entity_ticking_area()(at.x.floor() as i32, at.z.floor() as i32) {
            self.orbs[i].previous = at;
            self.went_idle(join);
            return;
        }
        #[cfg(feature = "state-digest")]
        self.trace_dispatch(&self.orbs[i], false);
        if self.remote.is_none() {
            self.merge_orb(i);
        }
        let Some(i) = self.orbs.locate_hinted(join, i) else {
            return;
        };
        let followed = followed.get_or_insert_with(|| self.orb_followed());
        let target = self.orb_target(i, followed);
        let Some(i) = self.orbs.locate_hinted(join, i) else {
            return;
        };
        let o = &self.orbs[i];
        let area = o.bounds().expand_towards(o.velocity);
        obstacles
            .get_or_insert_with(|| ObstacleGrid::new(self.item_entity_collisions()))
            .near(area.inflate(Vec3::new(1.0, 1.0, 1.0)), nearby);
        let orb_id = self.orbs[i].id;
        let refuses = [
            self.saved_refuses_damage(orb_id, "minecraft:lava", false),
            self.saved_refuses_damage(orb_id, "minecraft:on_fire", false),
            self.saved_refuses_damage(orb_id, "minecraft:in_fire", false),
        ];
        let silent = self
            .persist
            .raw
            .get(&orb_id)
            .is_some_and(|tag| horizon_client::entity_nbt::flag(tag, "Silent"));
        let registry = &self.pack.assets.registry;
        let tags = world_items!(self);
        let block_registries = &self.pack.block_registries;
        let hooks = &self.damage_hooks;
        let o = &mut self.orbs[i];
        let ordered = &mut self.ordered;
        let mut next_float = || ordered.next_orb_lava_float();
        let (stays, step) = {
            let audio = &mut self.audio;
            let mut on_sound = |pos: [f64; 3], pitch: f32| {
                audio.play("minecraft:entity.generic.burn", Some(pos), 0.4, pitch);
            };
            o.tick_among_with_hook(
                &mut self.world,
                self.res.facts(),
                self.collision,
                target,
                self.remote.is_none(),
                &mut next_float,
                Some(self.border.geometry()),
                &self.res.motion().fluids,
                &self.loop_context,
                if silent { None } else { Some(&mut on_sound) },
                nearby,
                Some(world_movement!(self)),
                &mut |world, damage| {
                    let (damage_type, vanilla) = match damage {
                        "minecraft:on_fire" => ("minecraft:on_fire", refuses[1]),
                        "minecraft:in_fire" => ("minecraft:in_fire", refuses[2]),
                        _ => ("minecraft:lava", refuses[0]),
                    };
                    let source = horizon_client::health::HurtSource {
                        damage_type,
                        causing: 0,
                        direct: 0,
                        position: None,
                    };
                    horizon_client::health::DamageLevel::of(
                        world,
                        registry,
                        Some(tags),
                        Some(block_registries),
                        hooks,
                    )
                    .invulnerability_check(
                        horizon_client::health::Hurting::Entity(
                            orb_id as i32,
                            "minecraft:experience_orb",
                            source,
                        ),
                        vanilla,
                    )
                },
            )
        };
        let snow = (o.previous, o.position, o.bounds(), o.velocity);
        let (on_ground, support) = (o.on_ground, o.support.supporting_block);
        if on_ground {
            self.body_steps_on_ore(snow.1, support);
        }
        // A mod's hook on the ore's change may have blown the orb up.
        let Some(i) = self.orbs.locate_hinted(join, i) else {
            return;
        };
        if step.clear_freeze
            && let Some(horizon_core::nbt::Tag::Compound(raw)) = self.persist.raw.get_mut(&orb_id)
        {
            raw.remove(&"TicksFrozen".into());
        }
        let dead = !stays || self.orb_cactus_hits(i, step.cactuses);
        if !dead && self.remote.is_none() {
            self.put_out_orb(i, step.original, step.was_on_fire, silent);
        }
        // A melted block's hooks may have removed orbs.
        let Some(i) = self.orbs.locate_hinted(join, i) else {
            return;
        };
        self.entity_powder_snow_particles(snow.0, snow.1, snow.2, snow.3, false);
        let (from, to) = (snow.0, snow.1);
        self.entity_section_step(orb_id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
        self.orb_moved(i, step);
        // `ExperienceOrb.tick` ages out after `applyEffectsFromBlocks`.
        let expired = !stays && self.remote.is_none() && self.orbs[i].age >= 6000;
        if dead {
            let gone = self.orbs.remove(i);
            if expired {
                self.leaving_body_contacts(super::block_ticks::BodyContact::of(&gone));
            }
        }
    }

    fn tick_pending_unsimulated(
        &mut self,
        join: JoinSeq,
        unsimulated_round: Option<&mut Self::Round>,
        obstacles: &mut Option<ObstacleGrid>,
    ) {
        let Some(i) = self.others.locate(join) else {
            return;
        };
        let at = self.others[i].position;
        if !self.entity_ticking_area()(at.x.floor() as i32, at.z.floor() as i32) {
            self.went_idle(join);
            return;
        }
        let (id, kind) = (self.others[i].id, self.others[i].kind.clone());
        if let Some(round) = unsimulated_round
            && self.native_tick_pre_one(round, id, &kind)
        {
            self.native_tick_post_one(round, id, &kind);
        }
        *obstacles = None;
    }

    fn deliver_falling_ticks(&mut self) {
        Game::deliver_falling_ticks(self);
    }

    fn process_level_events(&mut self) -> Result<()> {
        Game::process_level_events(self)
    }
}

impl Game<'_> {
    fn restart_woken_entities(&mut self) {
        if self.ordered.restarts.idle.is_empty() && self.ordered.restarts.restarted.is_empty() {
            return;
        }
        let entity_ticking = self.entity_ticking_area();
        let mut restarts = std::mem::take(&mut self.ordered.restarts);
        restarts.restart_woken(
            |join| {
                self.tnts
                    .locate(join)
                    .map(|i| self.tnts[i].position)
                    .or_else(|| self.falling.locate(join).map(|i| self.falling[i].position))
                    .or_else(|| self.orbs.locate(join).map(|i| self.orbs[i].position))
                    .or_else(|| self.dropped.locate(join).map(|i| self.dropped[i].position))
                    .or_else(|| self.others.locate(join).map(|i| self.others[i].position))
            },
            entity_ticking,
        );
        self.ordered.restarts = restarts;
    }

    pub(super) fn went_idle(&mut self, join: JoinSeq) {
        self.ordered.restarts.went_idle(join);
    }

    fn first_mob_turn(&self) -> Option<JoinSeq> {
        if self.dropped.is_empty() {
            return self.mobs.min_join();
        }
        let mut rides = None;
        self.mobs
            .iter()
            .map(|mob| {
                let Some(parent) = mob.extra.mount else {
                    return mob.join;
                };
                let turns = rides.get_or_insert_with(|| {
                    self.carts
                        .iter()
                        .map(|c| (c.id, (c.join, None)))
                        .chain(self.boats.iter().map(|b| (b.id, (b.join, None))))
                        .chain(self.mobs.iter().map(|m| (m.id, (m.join, m.extra.mount))))
                        .collect::<horizon_client::fast_hash::FxHashMap<_, _>>()
                });
                let root = super::pick_entity::root_with_parents(parent, &|id| turns.get(&id)?.1);
                turns.get(&root).map_or(mob.join, |&(join, _)| join)
            })
            .min()
    }

    pub(super) fn begin_ordered_ticks(&mut self) {
        let _span = horizon_client::spans::guard("ordered_ticks");
        self.clear_pre_ticked_mobs();
        self.restart_woken_entities();
        let firsts = [
            self.armor_stands.min_join(),
            self.boats.min_join(),
            self.carts.min_join(),
            self.tridents.min_join(),
            self.rockets.min_join(),
            self.first_mob_turn(),
            self.creatures.projectiles.min_join(),
            self.resident_entities.general.rows.min_join(),
        ];
        let born = JoinSeq::upcoming();
        let suffix_min = gp::compute_suffix_min(firsts);
        let mut items = std::mem::take(&mut self.ordered.items);
        items.start(self, born, suffix_min[Batch::Mobs as usize]);
        self.ordered.reset_for_tick(born, firsts);
        self.ordered.items = items;
    }

    pub(super) fn blocked_by_later(&self, next: Batch, join: JoinSeq) -> bool {
        self.ordered.blocked_by_later(next, join)
    }

    pub(super) fn ordered_pending_before(&self, join: JoinSeq) -> bool {
        let ordered = &self.ordered;
        if ordered.items.due_before(join) {
            return true;
        }
        let due = |entity_join: JoinSeq| ordered.is_due_before(entity_join, join);
        (self.orbs.min_join().is_some_and(|j| j < join) && self.orbs.iter().any(|o| due(o.join)))
            || (self.tnts.min_join().is_some_and(|j| j < join)
                && self.tnts.iter().any(|t| due(t.join)))
            || (self.falling.min_join().is_some_and(|j| j < join)
                && self.falling.iter().any(|f| due(f.join)))
            || (self.others.min_join().is_some_and(|j| j < join)
                && self
                    .others
                    .iter()
                    .any(|o| is_unsimulated_other(o) && due(o.join)))
    }

    pub(super) fn defer_cart(&mut self, join: JoinSeq, id: u32) {
        self.ordered.defer_cart(join, id);
    }

    pub(super) fn run_ordered_ticks(&mut self, cut: JoinSeq, late: bool) -> Result<()> {
        let _span = horizon_client::spans::guard("ordered_ticks");
        let holding = horizon_client::lan::Holding::start();
        let result = self.tick_in_join_order(cut, late);
        drop(holding);
        if let Some(host) = &self.lan {
            horizon_client::lan::flush_all(host.hub.guests.iter().map(|g| &g.sender));
        }
        result
    }

    fn tick_in_join_order(&mut self, cut: JoinSeq, late: bool) -> Result<()> {
        gp::tick_in_join_order(self, cut, late)
    }

    pub(super) fn ordered_before(&mut self, batch: Batch) -> Result<()> {
        let cut = self.ordered.suffix_min(batch);
        if cut == JoinSeq::MAX {
            return Ok(());
        }
        self.run_ordered_ticks(cut, false)
    }

    pub(super) fn advance_items_before_vehicle(
        &mut self,
        next: Batch,
        id: u32,
        join: JoinSeq,
    ) -> Result<bool> {
        let cut = join.min(self.ordered.suffix_min(next));
        if !self.ordered.items.due_before(cut) || self.vehicle_rides(id) {
            return Ok(false);
        }
        self.run_ordered_ticks(cut, false)?;
        self.vehicles_ticking(true);
        Ok(true)
    }

    pub(in crate::game) fn ordered_before_cut(&mut self, cut: JoinSeq) -> Result<()> {
        if cut == JoinSeq::MAX {
            return Ok(());
        }
        self.run_ordered_ticks(cut, false)
    }

    pub(super) fn items_before_mobs(&mut self) -> Result<()> {
        let cut = self.ordered.suffix_min(Batch::Mobs);
        if cut != JoinSeq::MAX || self.ordered.items.due_before(cut) {
            self.run_ordered_ticks(cut, false)?;
        }
        self.finish_item_turns(false);
        Ok(())
    }

    pub(super) fn finish_ordered_ticks(&mut self) -> Result<()> {
        self.run_ordered_ticks(JoinSeq::MAX, false)?;
        self.finish_item_turns(true);
        self.tick_unsimulated_others();
        Ok(())
    }

    pub(super) fn tick_unsimulated_others(&mut self) {
        let Some(mut round) = self.ordered.unsimulated.take() else {
            return;
        };
        if !round.is_listening() {
            return;
        }
        let born = self.ordered.born;
        let entity_ticking = self.entity_ticking_area();
        let due: Vec<(JoinSeq, u32, String)> = self
            .others
            .iter()
            .filter(|o| {
                o.join < born
                    && is_unsimulated_other(o)
                    && !round.each(&o.kind)
                    && entity_ticking(o.position.x.floor() as i32, o.position.z.floor() as i32)
            })
            .map(|o| (o.join, o.id, o.kind.clone()))
            .collect();
        for (join, id, kind) in due {
            if self.others.locate(join).is_none() {
                continue;
            }
            self.native_tick_pre_batch(
                &mut round,
                id,
                super::native_ticks::TickKind::Owned(kind.into_boxed_str()),
            );
        }
        self.native_tick_post_batch(round);
    }

    /// What puts a burning orb out as `Entity.applyEffectsFromBlocks` ends: powder snow, which
    /// melts, a cauldron, which loses a level, water and rain. An orb that came into the block
    /// effects burning, and is not silent, hisses.
    fn put_out_orb(&mut self, i: usize, wanted: Option<Vec3>, was_on_fire: bool, silent: bool) {
        let o = &self.orbs[i];
        if o.fire_ticks <= 0 {
            return;
        }
        let (at, bounds) = (o.position, o.bounds());
        let registry = &self.pack.assets.registry;
        let (world, facts) = (&self.world, self.res.facts());
        let fluids = &self.res.motion().fluids;
        let out = horizon_client::block_contact::put_out_along(
            o.previous,
            at,
            wanted.unwrap_or(at.subtract(o.previous)),
            bounds,
            o.fall_distance,
            was_on_fire,
            |p, start, delta| {
                horizon_client::block_contact::ignites(world, facts, fluids, p, start, delta)
            },
            |p| registry.state(world.block(p.x, p.y, p.z)),
        );
        let wet = self.bounds_in_water(bounds) || self.in_rain(at, bounds.max_position().y);
        let Some(fire) = wet.then_some(0).or(out.fire) else {
            return;
        };
        self.orbs[i].fire_ticks = fire;
        for pos in out.blocks {
            self.put_out_by_block(pos);
        }
        if fire == 0 && was_on_fire && !silent {
            self.extinguish_sound([at.x, at.y, at.z]);
        }
    }

    pub(super) fn orb_moved(&mut self, i: usize, step: horizon_client::entities::OrbMove) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        if step.skipped {
            gp::apply_orb_skipped_move(&mut self.orbs[i], &step);
            return;
        }
        let o = &self.orbs[i];
        let dims = horizon_client::pose::Dimensions::from_array(o.dims());
        let mut fall = self.fall_after_move(
            if step.reset_fall {
                0.0
            } else {
                o.fall_distance
            },
            horizon_world::entity_move::MovementRecord {
                from: step.from,
                to: o.position,
                original: step.original,
            },
            |at| dims.bounds(at),
            step.in_water,
            step.in_lava,
        );
        if o.on_ground {
            if fall > 0.0 {
                let (id, position, bounds) = (o.id, o.position, o.bounds());
                let support = o.support.supporting_block;
                self.non_living_fall_on(id, position, bounds, support, fall);
                self.post_landing_event(position, support, false);
            }
            fall = 0.0;
        }
        self.orbs[i].fall_distance = fall;
    }
}

#[cfg(test)]
mod tests {
    use horizon_client::chunk::Chunk;
    use horizon_client::join_seq::JoinSeq;
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    /// In vanilla the first item reaches age 6000 and is discarded, the
    /// hopper minecart runs, then the second item would reach age 6000.
    /// The cart has already taken it by then.
    #[test]
    #[ignore = "daily"]
    fn a_hopper_cart_gets_only_the_expiring_item_that_joined_after_it() {
        check_hopper_order(false, false, false, false, false);
    }

    #[test]
    #[ignore = "daily"]
    fn a_hopper_waits_for_an_item_that_joined_between_carts() {
        check_hopper_order(false, true, false, false, false);
    }

    #[test]
    #[ignore = "daily"]
    fn a_hopper_cart_can_take_an_item_before_its_gateway_turn() {
        check_hopper_order(true, false, false, false, false);
    }

    #[test]
    #[ignore = "daily"]
    fn an_earlier_mob_does_not_hold_an_expiring_item_behind_a_hopper() {
        check_hopper_order(false, false, true, false, false);
    }

    #[test]
    #[ignore = "daily"]
    fn an_earlier_mob_and_cart_keep_hopper_item_order() {
        check_hopper_order(false, true, true, false, false);
    }

    #[test]
    #[ignore = "daily"]
    fn an_earlier_mob_does_not_hold_the_later_expiring_item_behind_a_hopper() {
        check_hopper_order(false, false, true, true, false);
    }

    #[test]
    #[ignore = "daily"]
    fn an_earlier_mob_leaves_a_later_item_for_its_hopper_before_a_projectile() {
        check_hopper_order(false, false, true, false, true);
    }

    fn check_hopper_order(
        gateway: bool,
        earlier_cart: bool,
        earlier_mob: bool,
        reverse_items: bool,
        later_projectile: bool,
    ) {
        use super::super::minecarts::{CartKind, Minecart};
        use horizon_client::entities::ItemEntity;
        use horizon_client::items::ItemStack;
        use horizon_client::mobs::Mob;
        use horizon_core::geometry::Vec3;

        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world_root = game.save.root.clone();
            game.build_registries();
            super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                ChunkPos::new(0, 0),
            );
            game.streaming.forced.insert((0, 0));
            let rail = game
                .pack
                .assets
                .registry
                .default_state("minecraft:rail")
                .unwrap();
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(8, 63, 8, stone).unwrap();
            game.world.set(8, 64, 8, rail).unwrap();
            let item_at_cart = |id, name| {
                let mut item = ItemEntity::new(
                    id,
                    ItemStack::new(name, 1),
                    Vec3::new(8.5, 65.0, 8.5),
                    Vec3::ZERO,
                    0.0,
                );
                item.age = if gateway { 0 } else { 5999 };
                item.no_gravity = true;
                item
            };
            let mut pig_id = None;
            if earlier_mob {
                game.next_entity += 1;
                let kind = game.res.mob_types()["minecraft:pig"].clone();
                let mut pig = Mob::new(game.next_entity, kind, Vec3::new(12.5, 64.0, 8.5), 0.0);
                pig.no_gravity = true;
                pig.no_ai = true;
                pig_id = Some(pig.id);
                game.mobs.push(pig);
            }
            if earlier_cart {
                // A cart elsewhere in this chunk ticks before the apple, but
                // the hopper must still wait for the apple to expire.
                game.next_entity += 1;
                game.carts.push(Minecart::new(
                    game.next_entity,
                    CartKind::Rideable,
                    Vec3::new(2.5, 64.0625, 8.5),
                ));
            }
            let (first_item, second_item) = if reverse_items {
                ("minecraft:diamond", "minecraft:apple")
            } else {
                ("minecraft:apple", "minecraft:diamond")
            };
            game.next_entity += 3;
            game.dropped
                .push(item_at_cart(game.next_entity - 2, first_item));
            let mut cart = Minecart::new(
                game.next_entity - 1,
                CartKind::Hopper,
                Vec3::new(8.5, 64.0625, 8.5),
            );
            cart.enabled = true;
            game.carts.push(cart);
            game.dropped
                .push(item_at_cart(game.next_entity, second_item));
            if later_projectile {
                use horizon_client::projectiles::{Projectile, ProjectileKind};
                game.next_entity += 1;
                let mut arrow = Projectile::new(
                    ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    Vec3::new(4.0, 70.0, 4.0),
                    None,
                );
                arrow.id = game.next_entity;
                game.creatures.projectiles.push(arrow);
            }

            if gateway {
                use horizon_client::containers::{BlockEntity, EndGateway};
                use horizon_core::position::BlockPos;

                // Both travellers have a loaded exit. The apple leaves first,
                // then the cart takes the diamond before its turn.
                let state = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:end_gateway")
                    .unwrap();
                game.world.set(8, 65, 8, state).unwrap();
                game.world.block_entities.insert(
                    (8, 65, 8),
                    BlockEntity::EndGateway(EndGateway {
                        exit_portal: Some([12, 65, 8]),
                        exact_teleport: true,
                        ..Default::default()
                    }),
                );
                for id in [game.next_entity - 2, game.next_entity] {
                    game.end
                        .travel
                        .travellers
                        .entry(id)
                        .or_default()
                        .enter(BlockPos::new(8, 65, 8));
                }
            }

            game.tick_world(true).unwrap();

            if let Some(id) = pig_id {
                let pig = game.mobs.iter().find(|m| m.id == id).unwrap();
                assert_eq!(pig.age, 1);
            }
            let cargo: Vec<_> = game
                .carts
                .iter()
                .find(|cart| cart.kind == CartKind::Hopper)
                .unwrap()
                .items
                .iter()
                .flatten()
                .map(|stack| (&*stack.item, stack.count))
                .collect();
            let expected = if reverse_items {
                "minecraft:apple"
            } else {
                "minecraft:diamond"
            };
            assert_eq!(cargo, [(expected, 1)]);
            if gateway {
                assert_eq!(game.dropped.len(), 1);
                assert_eq!(&*game.dropped[0].stack.item, "minecraft:apple");
                assert_eq!(game.dropped[0].position.x, 12.5);
            } else {
                assert!(game.dropped.is_empty());
            }
        });
    }

    /// A cart that waits for an earlier mob seats the mob its own tick picks up, at once.
    #[test]
    #[ignore = "daily"]
    fn a_waiting_cart_seats_the_mob_it_picks_up() {
        use super::super::minecarts::{CartKind, Minecart};
        use horizon_client::entities::ItemEntity;
        use horizon_client::items::ItemStack;
        use horizon_client::mobs::Mob;
        use horizon_core::geometry::Vec3;

        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world_root = game.save.root.clone();
            game.build_registries();
            super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                ChunkPos::new(0, 0),
            );
            game.streaming.forced.insert((0, 0));
            let [rail, stone] = ["minecraft:rail", "minecraft:stone"]
                .map(|name| game.pack.assets.registry.default_state(name).unwrap());
            for z in 6..=11 {
                game.world.set(8, 63, z, stone).unwrap();
                game.world.set(8, 64, z, rail).unwrap();
            }
            let kind = game.res.mob_types()["minecraft:pig"].clone();
            let pig = |id, at| {
                let mut pig = Mob::new(id, kind.clone(), at, 0.0);
                pig.no_gravity = true;
                pig.no_ai = true;
                pig
            };
            game.next_entity += 4;
            let first = game.next_entity - 3;
            // A mob, then an item still to tick: both joined before the cart, which waits.
            game.mobs.push(pig(first, Vec3::new(12.5, 64.0, 8.5)));
            let mut item = ItemEntity::new(
                first + 1,
                ItemStack::new("minecraft:apple", 1),
                Vec3::new(2.5, 65.0, 2.5),
                Vec3::ZERO,
                0.0,
            );
            item.no_gravity = true;
            game.dropped.push(item);
            let mut cart =
                Minecart::new(first + 2, CartKind::Rideable, Vec3::new(8.5, 64.0625, 8.5));
            cart.velocity = Vec3::new(0.0, 0.0, 0.3);
            game.carts.push(cart);
            game.mobs.push(pig(first + 3, Vec3::new(9.5, 64.0625, 8.8)));

            game.tick_world(true).unwrap();
            let cart = &game.carts[0];
            let rider = game.mobs.iter().find(|m| m.id == first + 3).unwrap();
            assert_eq!(rider.extra.mount, Some(cart.id), "picked up");
            assert!(rider.extra.passenger);
            assert_eq!(
                (rider.position.x, rider.position.z),
                (cart.position.x, cart.position.z),
                "seated on the cart"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn items_and_orbs_before_a_mob_vehicle_tick_before_its_earlier_rider() {
        use horizon_client::{
            entities::{ExperienceOrb, ItemEntity},
            items::ItemStack,
            mobs::Mob,
        };
        use horizon_core::geometry::Vec3;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                ChunkPos::new(0, 0),
            );
            game.tickets.update(None);
            let at = Vec3::new(8.5, 65., 8.5);
            let kind = game.res.mob_types()["minecraft:zombie"].clone();
            game.next_entity += 2;
            let root = game.next_entity;
            let mut rider = Mob::new(root - 1, kind.clone(), at, 0.);
            rider.extra.mount = Some(root);
            game.mobs.push(rider);
            for age in [5999, 7, 5999] {
                game.next_entity += 1;
                let mut item = ItemEntity::new(
                    game.next_entity,
                    ItemStack::new("minecraft:apple", 1),
                    at,
                    Vec3::ZERO,
                    0.,
                );
                item.age = age;
                item.no_gravity = true;
                game.dropped.push(item);
                game.next_entity += 1;
                game.orbs.push(ExperienceOrb::new(
                    game.next_entity,
                    Vec3::new(5., 65., 5.),
                    Vec3::ZERO,
                    1,
                ));
            }
            let mut vehicle = Mob::new(root, kind, at, 0.);
            vehicle.extra.rider = Some(root - 1);
            game.mobs.push(vehicle);
            game.ticked_entities_through = game.next_entity;
            game.begin_ordered_ticks();
            game.ordered_before(super::Batch::Mobs).unwrap();

            assert_eq!(game.dropped.len(), 1);
            assert_eq!(game.dropped[0].age, 8);
            assert_eq!(game.orbs.len(), 3);
            assert!(game.orbs.iter().all(|orb| orb.age == 1));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn expiring_items_between_falling_sand_and_tnt_are_gone_by_pass_end() {
        use horizon_client::{entities::ItemEntity, items::ItemStack};
        use horizon_core::geometry::Vec3;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            super::super::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
                game,
                ChunkPos::new(0, 0),
            );
            game.tickets.update(None);
            for (x, age) in [(4, 5999), (8, 7), (12, 5999)] {
                game.next_entity += 1;
                let mut item = ItemEntity::new(
                    game.next_entity,
                    ItemStack::new("minecraft:apple", 1),
                    Vec3::new(f64::from(x), 65., 8.),
                    Vec3::ZERO,
                    0.,
                );
                item.age = age;
                item.no_gravity = true;
                game.dropped.push(item);
                assert!(game.run_command(&format!(
                    "summon falling_block {x} 70 8 {{BlockState:{{Name:\"minecraft:sand\"}},Time:1}}"
                )));
                assert!(game.run_command(&format!("summon tnt {x} 70 4 {{fuse:80}}")));
            }
            game.ticked_entities_through = game.next_entity;
            game.ordered.announced = JoinSeq::MAX;
            game.begin_ordered_ticks();
            game.run_ordered_ticks(JoinSeq::MAX, false).unwrap();
            assert_eq!(game.dropped.len(), 1);
            assert_eq!(game.dropped[0].age, 8);
            assert_eq!(
                game.falling.iter().map(|f| f.age).collect::<Vec<_>>(),
                [2; 3]
            );
            assert_eq!(
                game.tnts.iter().map(|t| t.fuse).collect::<Vec<_>>(),
                [79; 3]
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn dispatch_ticks_both_owners_of_each_located_kind() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            for x in [4, 12] {
                assert!(game.run_command(&format!("summon tnt {x} 70 4 {{fuse:80}}")));
                assert!(game.run_command(&format!(
                    "summon falling_block {x} 70 8 {{BlockState:{{Name:\"minecraft:sand\"}},Time:1}}"
                )));
                assert!(game.run_command(&format!("summon experience_orb {x} 70 12 {{Value:1}}")));
            }
            // Existing residents whose spawn packets were already announced.
            game.ordered.announced = horizon_client::join_seq::JoinSeq::MAX;
            game.tickets.update(None);
            game.begin_ordered_ticks();
            game.run_ordered_ticks(horizon_client::join_seq::JoinSeq::MAX, false)
                .unwrap();
            assert_eq!(
                game.tnts.iter().map(|t| t.fuse).collect::<Vec<_>>(),
                [79, 79]
            );
            assert_eq!(
                game.falling.iter().map(|f| f.age).collect::<Vec<_>>(),
                [2, 2]
            );
            assert_eq!(game.orbs.iter().map(|o| o.age).collect::<Vec<_>>(), [1, 1]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn lava_cauldron_entity_fixture() {
        use crate::game::commands::Target;
        use std::fmt::Write as _;
        let path = std::env::var_os("HORIZON_CAULDRON_OUTPUT");
        let mut output = String::new();
        super::super::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            game.tickets.update(None);
            let block = |name| game.pack.assets.registry.default_state(name).unwrap();
            let lava = block("minecraft:lava_cauldron");
            let empty = block("minecraft:cauldron");
            let air = block("minecraft:air");
            game.install_live_features();
            let plains = u32::from(game.res.biomes().id("minecraft:plains"));
            let chunk = Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap());
            for section in &mut chunk.sections {
                let section = Arc::make_mut(section);
                for i in 0..64 {
                    section.biomes.set(i, plains);
                }
            }
            // The daily run checks the same cases without requiring the Java
            // harness. Only the differential run requests a copy of the results.
            let mut check = |kind: &str, mode: &str, x: f64, y: f64, expected, sounds| {
                let line = format!("{kind}\t{mode}\t{x}\t{y}");
                let x = 8.0 + x;
                let y = 64.0 + y;
                game.world.weather.raining = mode == "rain";
                game.world.weather.rain_level = if mode == "rain" {
                    (1.0, 1.0)
                } else {
                    (0.0, 0.0)
                };
                game.world
                    .set(8, 64, 8, if mode == "empty" { empty } else { lava })
                    .unwrap();
                game.world
                    .set(9, 64, 8, if mode == "pair" { lava } else { air })
                    .unwrap();
                let flags = match mode {
                    "rain" if matches!(kind, "oak_boat" | "minecart") => ",Invulnerable:1b",
                    "immune" => ",Invulnerable:1b",
                    "long" => ",Invulnerable:1b,Fire:420s",
                    "silent" => ",Silent:1b",
                    _ => "",
                };
                assert!(game.run_command(&format!(
                    "summon {kind} {x} {y} 8.5 {{NoGravity:1b,TicksFrozen:33,Value:1,Time:1,BlockState:{{Name:\"minecraft:sand\"}}{flags}}}"
                )), "{line}");
                game.audio.capture = Some(Vec::new());
                game.ordered.announced = JoinSeq::MAX;
                game.begin_ordered_ticks();
                game.run_ordered_ticks(JoinSeq::MAX, false).unwrap();
                if mode == "rain" && kind == "experience_orb" {
                    assert_eq!(game.orbs[0].fire_ticks, 0);
                    game.world.set(8, 64, 8, air).unwrap();
                }
                if mode == "afterburn" || (mode == "rain" && kind == "experience_orb") {
                    game.begin_ordered_ticks();
                    game.run_ordered_ticks(JoinSeq::MAX, false).unwrap();
                }
                game.tick_boats();
                game.tick_carts();
                let burns = game
                    .audio
                    .capture
                    .take()
                    .unwrap()
                    .iter()
                    .filter(|s| s.event == "minecraft:entity.generic.burn")
                    .count();
                let result = match kind {
                    "experience_orb" => game.orbs.first().map(|o| (Target::Orb(o.id), o.health)),
                    "falling_block" => game.falling.first().map(|f| (Target::Falling(f.id), 0)),
                    "oak_boat" => game
                        .boats
                        .first()
                        .map(|b| (Target::Boat(b.id), b.damage as i32)),
                    "minecart" => game
                        .carts
                        .first()
                        .map(|c| (Target::Cart(c.id), c.damage as i32)),
                    _ => panic!("{line}"),
                };
                let state = result.map(|(target, value)| {
                    let tag = game.command_target_nbt(target).unwrap();
                    let fire = horizon_client::save::number(tag.get("Fire")).unwrap_or(0);
                    let frozen = horizon_client::save::number(tag.get("TicksFrozen")).unwrap_or(0);
                    (value, fire, frozen)
                });
                assert_eq!((state, burns), (expected, sounds), "{line}");
                if path.is_some() {
                    if let Some((value, fire, frozen)) = state {
                        writeln!(output, "{line}\t{value},{fire},{frozen}\t{burns}").unwrap();
                    } else {
                        writeln!(output, "{line}\tremoved\t{burns}").unwrap();
                    }
                }
                if mode == "landing" {
                    game.falling.update(0, |f| f.no_gravity = false);
                    game.tick_one_falling(0, &[]).unwrap();
                    assert!(game.falling.is_empty());
                    assert!(game.dropped.is_empty());
                    assert_eq!(game.world.block(8, 64, 8), lava);
                    assert_eq!(
                        game.world.block(8, 65, 8),
                        game.pack
                            .assets
                            .registry
                            .default_state("minecraft:sand")
                            .unwrap()
                    );
                }
                game.orbs.clear();
                game.falling.clear();
                game.boats.clear();
                game.carts.clear();
                game.dropped.clear();
            };

            // (orb health or vehicle damage, fire ticks, frozen ticks), or removed.
            let burned = Some((1, 300, 0));
            let lit = Some((0, 300, 0));
            for (kind, hit, sounds, initial) in [
                ("experience_orb", burned, 1, 5),
                ("falling_block", lit, 0, 0),
                ("oak_boat", None, 2, 0),
                ("minecart", None, 2, 0),
            ] {
                let untouched = Some((initial, 0, 33));
                check(kind, "lava", 0.5, 0.5, hit, sounds);
                check(kind, "empty", 0.5, 0.5, untouched, 0);
                check(kind, "immune", 0.5, 0.5, Some((initial, 300, 0)), 0);
                check(kind, "silent", 0.5, 0.5, hit, 0);
                check(kind, "above", 0.5, 1.0, untouched, 0);
                check(kind, "outside", 2.0, 0.5, untouched, 0);
                // The top of the box is exposed, the feet are in the basin.
                if kind == "experience_orb" {
                    check(kind, "rain", 0.5, 0.75, Some((1, 0, 0)), 1);
                } else {
                    check(kind, "rain", 0.5, 0.75, Some((0, 0, 0)), 0);
                }
                if matches!(kind, "falling_block" | "minecart") {
                    check(kind, "long", 0.5, 0.5, Some((0, 420, 0)), 0);
                }
            }
            check(
                "experience_orb",
                "surface",
                0.5,
                0.9375,
                Some((5, 0, 33)),
                0,
            );
            check("experience_orb", "below_surface", 0.5, 0.93749, burned, 1);
            check("experience_orb", "pair", 0.9, 0.5, None, 2);
            check("falling_block", "rim", 0.5, 0.96, lit, 0);
            check("falling_block", "landing", 0.5, 1.0, Some((0, 0, 33)), 0);
            check("experience_orb", "afterburn", 0.5, 0.5, None, 1);
        });
        if let Some(path) = path {
            std::fs::write(path, output).unwrap();
        }
    }

    #[test]
    fn tnt_and_falling_block_fire_entity_tick_pre_and_post_and_honor_cancel() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        use mod_api::{
            EntityTickListenedEvent, EntityTickPostEvent, EntityTickPreEvent, Flow, Hooks,
            ModEntry, Mods, ServerHost,
        };
        use std::sync::Mutex;

        struct TickLog {
            cancel_ids: Vec<u32>,
            events: Arc<Mutex<Vec<(u32, String, &'static str)>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for TickLog {
            fn entity_tick_listened(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickListenedEvent,
            ) {
                event.listened = true;
            }
            fn entity_tick_pre(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPreEvent<'_>,
            ) -> Flow {
                self.events
                    .lock()
                    .unwrap()
                    .push((event.entity, event.kind.to_owned(), "pre"));
                if self.cancel_ids.contains(&event.entity) {
                    event.cancelled = true;
                }
                Flow::Continue
            }
            fn entity_tick_post(
                &self,
                _host: &mut dyn ServerHost,
                event: &mut EntityTickPostEvent<'_>,
            ) {
                self.events
                    .lock()
                    .unwrap()
                    .push((event.entity, event.kind.to_owned(), "post"));
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let mut resources = None;
        let mut game = crate::game::native_machines::tests::server_game(&mut resources);
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        let sand = game
            .pack
            .assets
            .registry
            .default_state("minecraft:sand")
            .unwrap();
        game.add_primed_tnt(
            horizon_core::position::BlockPos::new(4, 70, 4),
            0.0,
            80,
            None,
            None,
        );
        let tnt_ok = game.tnts[0].id;
        game.add_primed_tnt(
            horizon_core::position::BlockPos::new(8, 70, 4),
            0.0,
            80,
            None,
            None,
        );
        let tnt_cancel = game.tnts[1].id;
        assert!(game.spawn_falling_block(
            game.dim.id(),
            sand,
            [4.5, 70.0, 8.5],
            [0.0; 3],
            mod_api::Falling::default(),
        ));
        let fall_ok = game.falling[0].id;
        assert!(game.spawn_falling_block(
            game.dim.id(),
            sand,
            [8.5, 70.0, 8.5],
            [0.0; 3],
            mod_api::Falling::default(),
        ));
        let fall_cancel = game.falling[1].id;
        game.ordered.announced = JoinSeq::MAX;
        game.tickets.update(None);

        let mods: Mods = vec![ModEntry::new(
            "tnt_falling_tick_test",
            Box::new(TickLog {
                cancel_ids: vec![tnt_cancel, fall_cancel],
                events: events.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            game.begin_ordered_ticks();
            game.run_ordered_ticks(JoinSeq::MAX, false).unwrap();
        });

        assert_eq!(game.tnts[0].fuse, 79);
        assert_eq!(game.tnts[1].fuse, 80);
        assert_eq!(game.falling[0].age, 1);
        assert_eq!(game.falling[1].age, 0);
        assert_eq!(
            *events.lock().unwrap(),
            vec![
                (tnt_ok, "minecraft:tnt".to_owned(), "pre"),
                (tnt_ok, "minecraft:tnt".to_owned(), "post"),
                (tnt_cancel, "minecraft:tnt".to_owned(), "pre"),
                (fall_ok, "minecraft:falling_block".to_owned(), "pre"),
                (fall_ok, "minecraft:falling_block".to_owned(), "post"),
                (fall_cancel, "minecraft:falling_block".to_owned(), "pre"),
            ]
        );
    }
}
