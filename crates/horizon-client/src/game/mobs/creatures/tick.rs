// Included in creatures/mod.rs to preserve its existing module scope.
// Per-tick creature scheduling, pre-ticking before vehicles, and mob tick passes.

impl Game<'_> {
    /// Advance every mob one tick, then apply their events.
    pub(in crate::game) fn tick_creatures(&mut self) -> Result<()> {
        // Hurts dealt since the last creature tick (explosions, commands, the
        // systems after it) teleport an enderman before it ticks, not in its AI step.
        self.settle_hurt_teleports()?;
        self.attack_ticks = self.attack_ticks.wrapping_add(1);
        self.refresh_gear_knockback_resistance();
        self.tick_leads();
        // Vanilla's spawning and raids run before ChunkMap.tick.
        use crate::game::region_profile::{Phase, lap};
        lap(Phase::Mobs);
        horizon_client::spans::time("tick_spawners", || self.tick_spawners());
        lap(Phase::Spawning);
        let ticked =
            horizon_client::spans::time("tick_creature_entities", || self.tick_creature_entities());
        self.dismount_underwater_mob_riders();
        ticked
    }
    /// `DistanceManager.inEntityTickingRange` in an entity-ticking chunk
    /// (block coordinates), from every player's tickets (`update_chunk_tickets`).
    pub(in crate::game) fn entity_ticking_area(&self) -> impl Fn(i32, i32) -> bool + use<> {
        let levels = self.tickets.levels();
        move |x, z| levels.entity_ticking_at(x, z)
    }
    /// `EntityTickList` membership (block coordinates): the chunk's loading
    /// status is entity ticking, whatever the simulation distance
    /// (`PersistentEntitySectionManager.startTicking`). `ServerLevel.tick` runs
    /// `checkDespawn` for every such entity before `inEntityTickingRange`
    /// decides whether it ticks, so past the simulation distance but inside
    /// the view distance a mob is only checked for despawning (#20587).
    pub(in crate::game) fn entity_tick_list_area(&self) -> impl Fn(i32, i32) -> bool + use<> {
        let levels = self.tickets.levels();
        move |x, z| levels.loaded_entity_ticking(x >> 4, z >> 4)
    }
    /// Clears per-tick pre-vehicle mob bookkeeping at the start of a level tick.
    pub(in crate::game) fn clear_pre_ticked_mobs(&mut self) {
        self.creatures.seen_buf.clear();
        self.creatures.pre_ticked_mobs.clear();
        self.creatures.pre_ticked_ran.clear();
        self.creatures.boarded_after_pre_tick.clear();
        self.creatures.boarding_cooldown_done.clear();
        self.creatures.spawned_during_pre_tick.clear();
    }
    /// `ServerLevel.tickNonPassenger`: when a vehicle picks up a mob that
    /// already took its own turn earlier in this tick, that mob (and any mob
    /// passengers riding it) still gets a passenger turn under the vehicle in
    /// the same tick.
    pub(in crate::game) fn note_vehicle_picked_up_mob(&mut self, mob_id: u32, vehicle_id: u32) {
        if !self.creatures.pre_ticked_mobs.contains(&mob_id) {
            return;
        }
        let mut stack = vec![mob_id];
        while let Some(current) = stack.pop() {
            if self.creatures.pre_ticked_mobs.contains(&current)
                && self
                    .creatures
                    .boarded_after_pre_tick
                    .insert(current, vehicle_id)
                    .is_none()
            {
                for m in &self.mobs {
                    if !m.removed && m.extra.mount == Some(current) {
                        stack.push(m.id);
                    }
                }
            }
        }
    }
    /// Whether mob `mob_id` is still mounted (directly or via other mobs) on
    /// the live boat or minecart `vehicle_id`.
    pub(super) fn mob_rides_live_vehicle(&self, mob_id: u32, vehicle_id: u32) -> bool {
        let live_vehicle = self.carts.iter().any(|c| c.id == vehicle_id)
            || self.boats.iter().any(|b| b.id == vehicle_id);
        if !live_vehicle {
            return false;
        }
        let mut current = mob_id;
        let mut seen = horizon_client::fast_hash::FxHashSet::default();
        while seen.insert(current) {
            let Some(mob) = self.mobs.iter().find(|m| m.id == current && !m.removed) else {
                return false;
            };
            let Some(mount) = mob.extra.mount else {
                return false;
            };
            if mount == vehicle_id {
                return true;
            }
            current = mount;
        }
        false
    }
    /// `ServerLevel.tick`: a mob that joined before a rideable boat or
    /// minecart takes its own non-passenger turn before that vehicle moves and
    /// can pick it up. If the vehicle then boards it, the mob remains eligible
    /// for its passenger turn in `tick_creature_entities`
    /// (`ServerLevel.tickNonPassenger`).
    pub(in crate::game) fn pre_tick_mobs_before_vehicle(
        &mut self,
        vehicle_id: u32,
        vehicle_join: horizon_client::join_seq::JoinSeq,
        search_box: Aabb,
        kind: PickupVehicle,
    ) -> Result<bool> {
        if self.remote.is_some() || self.mobs.is_empty() {
            return Ok(false);
        }
        let vehicle_turn = self.ordered.tick_key(vehicle_join);
        if self.mobs.min_join().is_none_or(|min| min >= vehicle_turn) {
            return Ok(false);
        }
        if self.vehicle_rides(vehicle_id) {
            return Ok(false);
        }
        let mut candidates = horizon_client::fast_hash::FxHashSet::default();
        self.mobs_meeting(search_box, |_, m, _| {
            if m.removed
                || !m.alive()
                || m.extra.mount.is_some()
                || self.creatures.pre_ticked_mobs.contains(&m.id)
                || self.creatures.spawned_during_pre_tick.contains(&m.id)
                || self.ordered.tick_key(m.join) >= vehicle_turn
            {
                return;
            }
            let eligible = match kind {
                PickupVehicle::Cart => {
                    horizon_gameplay::minecarts::offered_pickup(
                        m.pushable(),
                        m.species(),
                        m.alive(),
                    ) && horizon_gameplay::minecarts::pickup_instead_of_push(
                        m.species(),
                        false,
                        false,
                    ) && horizon_gameplay::minecarts::can_ride_cart(m.species(), 0)
                        && &*m.kind.id != "minecraft:player"
                }
                PickupVehicle::Boat { width } => {
                    horizon_gameplay::minecarts::offered_pickup(
                        m.pushable(),
                        m.species(),
                        m.alive(),
                    ) && super::boat_passengers::species_can_ride(m.species())
                        && m.width() < width
                        && !self.entity_type_is("minecraft:cannot_be_pushed_onto_boats", &m.kind.id)
                }
            };
            if eligible {
                candidates.insert(m.id);
            }
        });
        if candidates.is_empty() {
            return Ok(false);
        }
        // `ServerLevel.tickNonPassenger`: each root mob's own passengers tick
        // inside its turn. Collect every live mob descendant with a cycle guard.
        let mut stack: Vec<u32> = candidates.iter().copied().collect();
        while let Some(parent) = stack.pop() {
            for m in &self.mobs {
                if !m.removed && m.extra.mount == Some(parent) && candidates.insert(m.id) {
                    stack.push(m.id);
                }
            }
        }
        let before_ids: horizon_client::fast_hash::FxHashSet<u32> =
            self.mobs.iter().map(|m| m.id).collect();
        self.vehicles_ticking(false);
        let result = (|| -> Result<horizon_client::fast_hash::FxHashSet<u32>> {
            self.settle_hurt_teleports()?;
            self.refresh_gear_knockback_resistance();
            let empty = horizon_client::fast_hash::FxHashSet::default();
            Ok(self
                .run_mob_tick_pass(MobTickFilter::Only(&candidates), false, &empty, &empty)?
                .unwrap_or_default())
        })();
        self.vehicles_ticking(true);
        for m in &self.mobs {
            if !before_ids.contains(&m.id) {
                self.creatures.spawned_during_pre_tick.insert(m.id);
            }
        }
        let ran = result?;
        self.creatures
            .pre_ticked_mobs
            .extend(candidates.iter().copied());
        self.creatures.pre_ticked_ran.extend(ran);
        Ok(true)
    }
    /// The entity phase of `tick_creatures`: every mob's tick, deaths, and the
    /// projectiles and effects that follow from them.
    pub(in crate::game) fn tick_creature_entities(&mut self) -> Result<()> {
        let pre_ticked_mobs = std::mem::take(&mut self.creatures.pre_ticked_mobs);
        let pre_ticked_ran = std::mem::take(&mut self.creatures.pre_ticked_ran);
        let boarded_after_pre_tick = std::mem::take(&mut self.creatures.boarded_after_pre_tick);
        let spawned_during_pre_tick = std::mem::take(&mut self.creatures.spawned_during_pre_tick);
        self.creatures.boarding_cooldown_done.clear();
        let mut skip_mobs = horizon_client::fast_hash::FxHashSet::default();
        for id in pre_ticked_mobs {
            let still_boarded = boarded_after_pre_tick
                .get(&id)
                .is_some_and(|&vehicle_id| self.mob_rides_live_vehicle(id, vehicle_id));
            if !still_boarded {
                skip_mobs.insert(id);
            }
        }
        for id in spawned_during_pre_tick {
            if !boarded_after_pre_tick.contains_key(&id) {
                skip_mobs.insert(id);
            }
        }
        let filter = if skip_mobs.is_empty() {
            MobTickFilter::All
        } else {
            MobTickFilter::Skip(&skip_mobs)
        };
        let _ = self.run_mob_tick_pass(filter, true, &pre_ticked_ran, &skip_mobs)?;
        Ok(())
    }
    pub(super) fn run_mob_tick_pass(
        &mut self,
        filter: MobTickFilter<'_>,
        main_pass: bool,
        pre_ticked_ran: &horizon_client::fast_hash::FxHashSet<u32>,
        skip_mobs: &horizon_client::fast_hash::FxHashSet<u32>,
    ) -> Result<Option<horizon_client::fast_hash::FxHashSet<u32>>> {
        // Its steps as spans for `horizon-report` (nothing is read while spans are off).
        let mut laps = horizon_client::spans::laps();
        let blocked = self.mobs_below_off_level();
        // `ServerLevel.tickPassenger`: a mounted mob ticks only inside its
        // vehicle's tick. A passenger a piston pushed into a ticking chunk
        // while its vehicle stayed lazy does not tick on its own (it would
        // fall under gravity away from the vehicle it still rides).
        let lazy_passengers = {
            let none_ticked: horizon_client::fast_hash::FxHashSet<u32> = Default::default();
            self.lazy_vehicle_passengers(&none_ticked)
        };
        let level_id = self.dim.id();
        if let Some(pending) = self.creatures.pending.get_mut(level_id)
            && (pending.refusal_logged || pending.retained_passes >= MAX_PENDING_MOB_PASSES)
        {
            if !main_pass {
                return Ok(Some(Default::default()));
            }
            if !pending.refusal_logged {
                log::warn!(
                    "Refusing mob production in {level_id}: {} retained producer passes (limit {MAX_PENDING_MOB_PASSES}); draining before retry",
                    pending.retained_passes
                );
                pending.refusal_logged = true;
            }
            // No new producer work until the backlog drains. Unrelated projectile
            // phases still advance; mob-specific follow-up must not reuse old ticks.
            self.creatures.ticked.clear();
            let primable = self.sulfur_cubes_adopted_explosive();
            self.deliver_pending_mob_actions(level_id)?;
            self.finish_creature_entities(&mut laps, &primable)?;
            return Ok(None);
        }
        // `EntityEvent.Size` for the sizes that changed outside the mob ticks (spawns,
        // commands, a player's interaction), before the ticks move by them.
        self.native_mob_sizes();
        // Resolve saved attacker UUIDs and restore saved player credit
        // before anything reads them — a loaded mob already dead at the
        // start of this pass takes its killer from the credit map in
        // `mob_died` below.
        self.resolve_last_hurt_by_refs();
        // LivingEntity.die runs when the killing blow lands: mobs killed
        // since the last tick (by the player, explosions...) die first.
        let killed: Vec<Mob> = self
            .mobs
            .iter()
            .filter(|m| {
                (main_pass || filter.includes(m.id))
                    && !m.alive()
                    && !m.removed
                    && !self.died.contains(&m.id)
            })
            .cloned()
            .collect();
        for m in killed {
            self.died.insert(m.id);
            self.mob_died(&m);
        }
        // Their victims have been looted and mourned: no charged creeper is
        // waiting any more.
        // Resolve saved anger UUIDs before the mobs run baseTick.
        self.resolve_angry_at_refs();
        if main_pass {
            self.combat.charged_exploders.clear();
            self.combat.exploded.clear();
            self.combat.exploded_kinds.clear();
        }
        // EntityTickEvent.Pre for the mobs about to tick, before the loop holds them.
        let mut round = self.native_tick_round();
        if round.listening() || mod_api::__private::listened(mod_api::HookId::CanContinueSleeping) {
            let ticking = self.entity_ticking_area();
            let mut i = 0;
            while let Some(m) = self.mobs.get(i) {
                let (x, z) = (m.position.x.floor() as i32, m.position.z.floor() as i32);
                if filter.includes(m.id)
                    && !blocked.contains(&m.id)
                    && !lazy_passengers.contains(&m.id)
                    && self.world.loaded(x, z)
                    && ticking(x, z)
                {
                    if round.each(&m.kind.id) {
                        i += 1;
                        continue;
                    }
                    let (id, kind) = (m.id, super::native_ticks::TickKind::Mob(m.kind.clone()));
                    if self.native_tick_pre_batch(&mut round, id, kind) {
                        self.sync_sleeping_mob(i);
                    }
                }
                i += 1;
            }
        }
        // LivingEntity.baseTick's enchantment effects (Frost Walker, Soul Speed) of
        // what the mobs wear, from where their last move left them: not for a mob whose
        // tick a mod canceled.
        self.mob_location_effects(&round, &lazy_passengers, filter);
        self.init_sulfur_attribute_maps();
        let uuid = self.level.player_uuid;
        // A cloud's mob doses go just before the first mob that joined after it
        // (`potions/cloud_tick.rs`), so the walk is in join order.
        self.order_mobs_for_cloud_doses();
        // LivingEntity.isPushable reads onClimbable live; a mob's cached one
        // is only refreshed by its own push step, so one that has not ticked
        // yet (the first tick after a load, a fresh spawn) or has moved since
        // would be pushed out of a ladder or scaffolding. Refreshed here, from
        // where each mob stands now, before the snapshot others push it by.
        // Only a mob that ticks, or stands within a chunk of one that does, can
        // be pushed or read this tick; the rest keep theirs until they come in
        // reach, so their idle chunks are not read every tick.
        // Also refresh the entity-ticking gate for every mob before snapshotting.
        let mut climbing = std::mem::take(&mut self.creatures.climb_buf);
        climbing.clear();
        if !self.mobs.is_empty() {
            let w = self.mob_world_base(&[]);
            let levels = self.tickets.levels();
            let near = |x: i32, z: i32| {
                (-1..=1).any(|dx| (-1..=1).any(|dz| levels.entity_ticking(x + dx, z + dz)))
            };
            climbing.extend(self.mobs.iter().map(|m| {
                let (x, z) = (
                    m.position.x.floor() as i32 >> 4,
                    m.position.z.floor() as i32 >> 4,
                );
                near(x, z).then(|| m.on_climbable(&w))
            }));
        }
        let ticking = self.entity_ticking_area();
        // Mutable access invalidates a mob's cached view, so only borrow rows
        // whose pushability inputs changed. The block and chunk checks stay live.
        for (i, &climbing) in climbing.iter().enumerate() {
            let m = &self.mobs[i];
            let active = ticking(m.position.x.floor() as i32, m.position.z.floor() as i32);
            let climbs = climbing.unwrap_or(m.on_climbable);
            if active != m.entity_ticking || climbs != m.on_climbable {
                let m = &mut self.mobs[i];
                m.on_climbable = climbs;
                m.entity_ticking = active;
            }
        }
        self.creatures.climb_buf = climbing;
        let mut snapshot = std::mem::take(&mut self.creatures.seen_buf);
        if main_pass {
            snapshot.clear();
            snapshot.extend(self.mobs.iter().map(|m| seen(m, uuid, self.items())));
        } else {
            let items = world_items!(self);
            self.creatures
                .vehicle_views
                .refresh(&mut self.mobs, &mut snapshot, |m| seen(m, uuid, items));
        }
        let mut events = std::mem::take(&mut self.creatures.event_buf);
        events.clear();
        let passenger_objects = self.retained_passenger_snapshot(uuid);
        let mut pending = self.creatures.pending.remove(level_id).unwrap_or_default();
        let primable = self.sulfur_cubes_adopted_explosive();
        let mut mobs = self.mobs.lift();
        #[cfg(test)]
        super::entity::taken_pass_tests::after_take(self);
        // The clouds whose doses wait for their place in the mob loop, out of the level
        // while the mobs tick (`potions/cloud_tick.rs`).
        let mut doses = self.take_cloud_doses();
        let mut dead = Vec::new();
        let mut corpses = Vec::new();
        let mut died = std::mem::take(&mut self.died);
        let saved_ticked = (!main_pass).then(|| std::mem::take(&mut self.creatures.ticked));
        let mut ticked = if main_pass {
            let mut t = std::mem::take(&mut self.creatures.ticked);
            t.clear();
            t
        } else {
            horizon_client::fast_hash::FxHashSet::default()
        };
        // With guests on, each mob sees its nearest player (game/network/lan_mobs.rs).
        let mut guests = self.lan_guest_views();
        // What stands in a guest's slot while a mob holds that guest's view for
        // its tick (see `lent` below).
        let mut spare = guests.first().map(|g| g.1.clone());
        let mut bindings = match self.lan.as_mut() {
            Some(host) => std::mem::take(&mut host.mob_players),
            _ => Default::default(),
        };
        // The guests' entity ids by connection, for the shulker bullets fired
        // at the guest a mob sees.
        let mut guest_ids: Vec<(u32, u32)> = match self.lan.as_ref() {
            Some(host) if !guests.is_empty() => host
                .hub
                .guests
                .iter()
                .map(|g| (g.conn, g.entity_id as u32))
                .collect(),
            _ => Vec::new(),
        };
        let mut guest_events = Vec::new();
        let mut player_credit = std::mem::take(&mut self.last_hurt_by_player);
        // The block writes since the last tick: mobs re-path around them.
        // Filtered pre-passes restore `path_writes` (including any writes
        // appended across callback yields) back into `self.world.path_writes`
        // once the pass completes so untouched mobs see them in the main pass.
        let mut path_writes = std::mem::take(self.world.path_writes.get_or_insert_default());
        // The mobs whose bodies go this tick: (id, feet, width, height, split).
        // 🤖 Agent: the last field is the grown slime, magma cube or sulfur
        // cube the body leaves behind (`AbstractCubeMob.remove`), captured as
        // the body goes because it has left the list by the time it splits.
        let mut gone = Vec::new();
        // The level's random and attachments, lent to the mobs (brain behaviours draw from
        // the random, and a hit's damage hooks get both) and taken back after their ticks.
        let lent = horizon_client::health::LentLevel::take(&mut self.world);
        let (lent, dispatch_panic) = self.tick_borrowed_creatures(borrowed_tick::BorrowedMobTick {
            mobs: &mut mobs,
            doses: &mut doses,
            snapshot: &mut snapshot,
            passenger_objects: &passenger_objects,
            blocked: &blocked,
            lazy_passengers: &lazy_passengers,
            filter,
            events: &mut events,
            pushes: &mut pending.pushes,
            dead: &mut dead,
            corpses: &mut corpses,
            died: &mut died,
            ticked: &mut ticked,
            guests: &mut guests,
            spare: &mut spare,
            bindings: &mut bindings,
            guest_ids: &mut guest_ids,
            guest_events: &mut guest_events,
            player_credit: &mut player_credit,
            path_writes: &mut path_writes,
            gone: &mut gone,
            lent,
            laps: &mut laps,
            uuid,
            level_id,
            round: &mut round,
        });
        if dispatch_panic.is_some() {
            // The aborted pass never applies retention, including previously
            // finished despawn answers. Do not carry those into the retry.
            for m in &mut mobs {
                m.despawn = mod_api::Despawn::default();
            }
        }
        lent.give_back(&mut self.world);
        self.last_hurt_by_player = player_credit;
        if let Some(host) = self.lan.as_mut()
            && (!guests.is_empty() || !bindings.is_empty())
        {
            // A set: a scan of every mob for each binding is quadratic, and a
            // server's loaded mobs run into the thousands.
            let live: horizon_client::fast_hash::FxHashSet<u32> =
                mobs.iter().map(|m| m.id).collect();
            bindings.retain(|id, _| live.contains(id));
            host.mob_players = bindings;
        }
        // The mobs added during the tick (into the emptied `self.mobs`) go after the ticked ones,
        // as `EntityTickList.add` puts a new entity at the end of its linked map: they tick after
        // them next tick too (`RestoreOrder::SurvivorsFirst`).
        self.mobs
            .restore(mobs, horizon_client::join_seq::RestoreOrder::SurvivorsFirst);
        if dispatch_panic.is_some() {
            // These death callbacks have not run, and the borrowed block writes
            // must still invalidate paths on the next attempted pass.
            for mob in &dead {
                died.remove(&mob.id);
            }
        }
        if dispatch_panic.is_some() || !main_pass {
            let later = std::mem::take(self.world.path_writes.get_or_insert_default());
            path_writes.extend(later);
            *self.world.path_writes.get_or_insert_default() = path_writes;
        }
        self.died = died;
        if main_pass || dispatch_panic.is_some() {
            snapshot.clear();
        }
        self.creatures.seen_buf = snapshot;
        let pre_ran = (!main_pass).then(|| ticked.clone());
        if main_pass && !pre_ticked_ran.is_empty() {
            for m in &self.mobs {
                if !m.removed && pre_ticked_ran.contains(&m.id) {
                    ticked.insert(m.id);
                }
            }
        }
        self.creatures.ticked = ticked;
        // Completed brain actions are never fed back into the producer pass.
        if !events.is_empty() || !guest_events.is_empty() {
            pending.batches.push_back(MobOutputBatch {
                normal: NormalMobActions::new(std::mem::take(&mut events)),
                guests: std::mem::take(&mut guest_events),
            });
        }
        // A successful producer can still be retained behind a failing consumer.
        // Count before any downstream callbacks; fully empty delivery resets it.
        pending.retained_passes += 1;
        if dispatch_panic.is_none() {
            // The successful final sweep consumed all pushes for surviving mobs.
            pending.pushes.clear();
        }
        // Committed before the dose tail: a callback in it can unwind, and the
        // retained output must not go with the local batch.
        self.creatures.pending.insert(level_id, pending);
        self.creatures.event_buf = events;
        // The tail doses only of a pass that completed; the clouds go back
        // into the level either way (`finish_cloud_doses` / `return_cloud_doses`).
        if main_pass {
            self.finish_cloud_doses(doses, &mut dead, dispatch_panic.is_none());
        } else {
            self.return_cloud_doses(doses);
        }
        if let Some(payload) = dispatch_panic {
            if let Some(saved) = saved_ticked {
                self.creatures.ticked = saved;
            }
            // Restoration may itself panic and replace this payload; a second
            // destructor panic may abort. panic=abort cannot recover at all.
            std::panic::resume_unwind(payload);
        }
        self.native_tick_post_batch(round);
        // ... and entity event 60 goes out as it is: the poof.
        // 🤖 Agent: the split follows the poof, as `LivingEntity.tickDeath`
        // broadcasts event 60 before it calls `remove`.
        for (id, at, width, height, split) in gone {
            self.last_hurt_by_player.remove(&id);
            let at = [at.x, at.y, at.z];
            self.lan_entity_event(id as i32, 60, at);
            self.death_poof(at, width, height);
            if let Some(m) = split {
                self.split_dead_cube(m);
            }
        }
        laps.lap("creature_retain");
        if main_pass {
            if !skip_mobs.is_empty() && !pre_ticked_ran.is_empty() {
                self.creatures.boarding_cooldown_done.extend(
                    skip_mobs
                        .iter()
                        .copied()
                        .filter(|id| pre_ticked_ran.contains(id)),
                );
            }
            self.sync_riders();
            self.creatures.boarding_cooldown_done.clear();
            self.tick_skeleton_traps();
            self.guardian_bubbles();
            self.villager_reputation_tick();
            self.villager_item_sense();
            self.villager_pickups();
            laps.lap("creature_villagers");
        } else if let Some(ran) = pre_ran.as_ref() {
            for i in 0..self.mobs.len() {
                let m = &self.mobs[i];
                if m.extra.boarding_cooldown > 0 && ran.contains(&m.id) {
                    self.mobs[i].extra.boarding_cooldown -= 1;
                }
            }
            // Seat any mob-on-mob descendants that pre-ticked with their root
            // mob, without touching boat/cart seats.
            if self
                .mobs
                .iter()
                .any(|m| filter.includes(m.id) && m.extra.mount.is_some())
            {
                let index: std::collections::HashMap<u32, usize> = self
                    .mobs
                    .iter()
                    .enumerate()
                    .map(|(i, m)| (m.id, i))
                    .collect();
                for _ in 0..3 {
                    for i in 0..self.mobs.len() {
                        let m = &self.mobs[i];
                        if filter.includes(m.id)
                            && m.extra.mount.is_some()
                            && !blocked.contains(&m.id)
                            && !lazy_passengers.contains(&m.id)
                        {
                            self.position_mob_rider(i, &index);
                        }
                    }
                }
            }
        }
        // A set, as for the bindings above: a scan of every mob for each dead
        // one is quadratic on mass death. `mob_died` can add or remove mobs,
        // so rebuild when its callback changes the list.
        // No death means no callback or membership lookup needs the live set.
        if !dead.is_empty() {
            let mut live: horizon_client::fast_hash::FxHashSet<u32> =
                self.mobs.iter().map(|m| m.id).collect();
            for m in dead {
                let before = self.mobs.len();
                self.mob_died(&m);
                if self.mobs.len() != before {
                    live = self.mobs.iter().map(|m| m.id).collect();
                }
                if !live.contains(&m.id) {
                    self.last_hurt_by_player.remove(&m.id);
                }
            }
        }
        let mut fuse_corpses = Vec::new();
        for mut m in corpses {
            // `SulfurCube.tickFuse` drops the lead before the discard; a
            // normal corpse's lead goes through `tick_leash` instead.
            if m.extra.fuse_discarded
                && let Some(holder) = m.extra.leash
            {
                let at = [m.position.x, m.position.y, m.position.z];
                let kind = super::native_hooks::mob_kind(&m);
                self.drop_fuse_discarded_leash(m.id, holder, at, &kind);
            }
            if m.extra.fuse_discarded {
                // Vanilla explodes before `triggerOnDeathMobEffects`: the
                // blast is queued in the pending batch below, so a fuse
                // cube's death effects run after its delivery, not here.
                fuse_corpses.push(m);
                continue;
            }
            let names: Vec<&'static str> = m
                .extra
                .effects
                .iter()
                .map(|e| e.id.trim_start_matches("minecraft:"))
                .collect();
            let bounds = m.bounds();
            self.effects_on_death(&names, bounds, m.silent, Some(m.id), Some(&mut m.random));
        }
        // The death effects run even when delivery fails after the blast
        // itself landed (the batch is retained and retried next tick, its
        // damage then turned away by invulnerability): the corpses are
        // consumed either way, and losing them would lose the effects.
        let delivery = self.deliver_pending_mob_actions(level_id);
        for mut m in fuse_corpses {
            let names: Vec<&'static str> = m
                .extra
                .effects
                .iter()
                .map(|e| e.id.trim_start_matches("minecraft:"))
                .collect();
            let bounds = m.bounds();
            self.effects_on_death(&names, bounds, m.silent, Some(m.id), Some(&mut m.random));
        }
        if let Some(saved) = saved_ticked {
            self.creatures.ticked = saved;
        }
        delivery?;
        if main_pass {
            self.finish_creature_entities(&mut laps, &primable)?;
            Ok(None)
        } else {
            self.drain_entity_inside();
            let mut queued = Vec::new();
            for i in 0..self.mobs.len() {
                let m = &self.mobs[i];
                if !m.outbox.is_empty() && filter.includes(m.id) {
                    queued.append(&mut self.mobs[i].outbox);
                }
            }
            self.handle_mob_events(queued)?;
            self.settle_hurt_teleports()?;
            self.native_mob_sizes();
            Ok(pre_ran)
        }
    }
    pub(super) fn deliver_pending_mob_actions(&mut self, level_id: &'static str) -> Result<()> {
        let mut pending = self.creatures.pending.remove(level_id).unwrap_or_default();
        let delivery = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
            while let Some(batch) = pending.batches.front_mut() {
                self.creatures.deferred_hits = true;
                let result = self.handle_mob_events_pending(&mut batch.normal);
                self.creatures.deferred_hits = false;
                result?;
                self.lan_guest_mob_events(&mut batch.guests);
                self.creatures.event_buf = pending
                    .batches
                    .pop_front()
                    .unwrap()
                    .normal
                    .root
                    .events
                    .into();
            }
            if !pending.pushes.is_empty() {
                for mob in &mut self.mobs {
                    horizon_client::mobs::apply_mob_pushes(mob, &mut pending.pushes);
                }
                // As in the producer's successful final sweep, removed targets
                // have no remaining owner to receive a push.
                pending.pushes.clear();
            }
            Ok(())
        }));
        if pending.batches.is_empty() && pending.pushes.is_empty() {
            pending.retained_passes = 0;
            pending.refusal_logged = false;
        }
        self.creatures.pending.insert(level_id, pending);
        match delivery {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
    pub(super) fn finish_creature_entities(
        &mut self,
        laps: &mut horizon_client::spans::Laps,
        primable: &[(u32, i32)],
    ) -> Result<()> {
        self.drain_entity_inside();
        laps.lap("creature_events");
        // Carts held behind an earlier mob tick after it and before the
        // ordered entities that joined after them.
        self.tick_deferred_carts()?;
        self.ordered_before(super::ordered_tick::Batch::Projectiles)?;
        let late_cut = self.ordered.late_stand_cut();
        self.tick_projectiles_until(horizon_client::join_seq::JoinSeq::UNJOINED, late_cut, true)?;
        self.drain_entity_inside();
        self.tick_fangs();
        laps.lap("creature_projectiles");
        self.tick_allays();
        self.tick_pandas();
        self.tick_foxes();
        self.tick_dolphins();
        self.tick_mob_looting();
        self.tick_breeze_effects();
        self.tick_sniffer_effects();
        self.piglin_pickups();
        self.sulfur_cube_pickups();
        self.sulfur_cube_power_priming(primable);
        laps.lap("creature_systems");
        // Hurt and death sounds of damage dealt outside the mob ticks.
        let mut queued = Vec::new();
        for m in &mut self.mobs {
            queued.append(&mut m.outbox);
        }
        self.handle_mob_events(queued)?;
        // The enderman teleports those hurts asked for (`Enderman.hurtServer`).
        self.settle_hurt_teleports()?;
        laps.lap("creature_outbox");
        // And for the sizes the ticks changed (a pose, a baby grown, a scale).
        self.native_mob_sizes();
        // `ServerEntity.sendChanges` runs after every entity tick of the
        // tick (`ChunkMap.tick`), projectiles included: the dirty-effects
        // flag update (`LivingEntity.updateInvisibilityStatus`) lands here,
        // so a goal this tick still read the flag as of the last sync, and
        // an effect a splash potion applied in the projectile phase above
        // reaches the next tick's goals and this tick's sync packets.
        let items = world_items!(self);
        for m in &mut self.mobs {
            horizon_client::mobs::ai::update_data_before_sync(m);
            horizon_client::mobs::piglin::extract_admiration(m, items);
        }
        Ok(())
    }
}
