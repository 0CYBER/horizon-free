//! Resumable borrowed mob-tick region; the caller owns final restoration.
use super::super::{
    combat::PlayerCredit, lan_mobs::GuestViews, native_ticks::TickRound,
    natural_spawning::NearestPlayers,
};
use super::template_tick::TemplateTicks;
use super::*;
use crate::mobs::living::section_writes::{self, Observer, PositionWrite};
use horizon_client::{
    fast_hash::{FxHashMap, FxHashSet},
    health::{DamageLevel, LentLevel},
    join_seq::JoinList,
    mobs::{
        CallbackViews, MobType, PendingPushes, RowState,
        ai::{BreathingPause, TickProgress},
        player_selection::{PlayerSelection, TickPlayer},
        seen_grid::SeenGrid,
        species_slots::SpeciesSlots,
        village_index::VillageIndex,
    },
};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
thread_local! {
    /// Rows made again after host callbacks on this thread.
    pub(super) static CALLBACK_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Route each player event to the player selected when it was emitted.
/// Untagged events go to the tick's guest binding, or to the player a goal
/// switched to (`MobEvent::SeePlayer`) from that marker on.
pub(super) fn route_player_events(
    events: &mut Vec<MobEvent>,
    from: usize,
    mut seen_guest: Option<u32>,
    guest_ids: &[(u32, u32)],
    guest_events: &mut Vec<(u32, u32, MobEvent)>,
    mob: u32,
) {
    let mut k = from;
    while k < events.len() {
        if let MobEvent::SeePlayer { conn } = events[k] {
            seen_guest = conn;
            events.remove(k);
            continue;
        }
        let (conn, tagged) = match &events[k] {
            MobEvent::ForPlayer { conn, .. } => (*conn, true),
            _ => (seen_guest, false),
        };
        if tagged {
            let MobEvent::ForPlayer { event, .. } = events.remove(k) else {
                unreachable!();
            };
            events.insert(k, *event);
        }
        // A hoglin broadcast or an alert carries the source's player as it is now,
        // not the receiver's independently selected player, nor the source's
        // binding when the batch is delivered (an earlier alert may rebind it).
        if let MobEvent::HoglinAttackTarget {
            target: Who::Player,
            player,
            ..
        }
        | MobEvent::PiglinAngerTarget {
            target: Who::Player,
            player,
            ..
        }
        | MobEvent::SetTarget {
            target: Who::Player,
            player,
            ..
        }
        | MobEvent::PiglinUniversalAnger { player, .. } = &mut events[k]
        {
            *player = conn;
        }
        // ShulkerBullet stores a target for later projectile ticks. Preserve
        // the selected guest's entity ID instead of the host-player sentinel.
        if let Some(conn) = conn
            && let MobEvent::Projectile(p) = &mut events[k]
            && let ProjectileKind::ShulkerBullet { target, .. } = &mut p.kind
            && *target == Some(Who::Player)
        {
            *target = guest_ids
                .iter()
                .find(|g| g.0 == conn)
                .map(|g| Who::Mob(g.1));
        }
        if let Some(conn) = conn
            && super::super::lan_mobs::acts_on_player(&events[k])
        {
            guest_events.push((conn, mob, events.remove(k)));
        } else {
            k += 1;
        }
    }
}

pub(super) struct BorrowedMobTick<'a> {
    pub(super) mobs: &'a mut horizon_client::join_seq::JoinList<Mob>,
    /// The clouds' mob doses due in this pass, given before the turn of the
    /// first mob that joined after each (`potions/cloud_tick.rs`).
    pub(super) doses: &'a mut super::super::potions::CloudDoses,
    pub(super) snapshot: &'a mut Vec<Seen>,
    pub(super) passenger_objects: &'a [Seen],
    pub(super) blocked: &'a std::collections::HashSet<u32>,
    pub(super) lazy_passengers: &'a std::collections::HashSet<u32>,
    pub(super) filter: super::MobTickFilter<'a>,
    pub(super) events: &'a mut Vec<MobEvent>,
    pub(super) pushes: &'a mut horizon_client::mobs::PendingPushes,
    pub(super) dead: &'a mut Vec<Mob>,
    pub(super) corpses: &'a mut Vec<Mob>,
    pub(super) died: &'a mut horizon_client::fast_hash::FxHashSet<u32>,
    pub(super) ticked: &'a mut horizon_client::fast_hash::FxHashSet<u32>,
    pub(super) guests: &'a mut super::super::lan_mobs::GuestViews,
    pub(super) spare: &'a mut Option<PlayerView>,
    pub(super) bindings: &'a mut horizon_client::fast_hash::FxHashMap<u32, u32>,
    pub(super) guest_ids: &'a mut Vec<(u32, u32)>,
    pub(super) guest_events: &'a mut Vec<(u32, u32, MobEvent)>,
    pub(super) player_credit:
        &'a mut std::collections::HashMap<u32, super::super::combat::PlayerCredit>,
    pub(super) path_writes: &'a mut Vec<((i32, i32, i32), u32, u32, i64)>,
    pub(super) gone: &'a mut Vec<(u32, Vec3, f64, f64, Option<Mob>)>,
    pub(super) lent: horizon_client::health::LentLevel,
    pub(super) laps: &'a mut horizon_client::spans::Laps,
    pub(super) uuid: Option<[i32; 4]>,
    pub(super) level_id: &'static str,
    pub(super) round: &'a mut super::super::native_ticks::TickRound,
}

/// State retained across host callbacks. The caller keeps its buffers
/// throughout the pass. Only the mob list and the lent level change owners.
struct TickPass<'a> {
    slots: TickSnapshot<'a>,
    views: TickPlayers<'a>,
    effects: TickEffects<'a>,
    sections: TickSections,
    resume: Resume,
    template_ticks: TemplateTicks,
    round: &'a mut TickRound,
    lazy_passengers: &'a HashSet<u32>,
    filter: super::MobTickFilter<'a>,
    doses: &'a mut super::super::potions::CloudDoses,
    path_writes: &'a mut Vec<((i32, i32, i32), u32, u32, i64)>,
    uuid: Option<[i32; 4]>,
    level_id: &'static str,
    // An invalid removed vehicle is retried once at the rider's own
    // eligible entity tick. A Pre also restarts at the same slot.
    retried_rider: Option<u32>,
    pre_done_for: Option<u32>,
}

enum Turn {
    Skip,
    Pre(MobHook),
    Ready(BoundMob),
}

struct BoundMob {
    slot: usize,
    row: usize,
    block: (i32, i32),
    retried: bool,
    post_each: Option<MobHook>,
    seen_guest: Option<u32>,
    pinned: bool,
}

impl Game<'_> {
    pub(super) fn tick_borrowed_creatures(
        &mut self,
        state: BorrowedMobTick<'_>,
    ) -> (
        horizon_client::health::LentLevel,
        Option<Box<dyn std::any::Any + Send>>,
    ) {
        let passenger_objects = state.passenger_objects;
        let mut blocked = std::borrow::Cow::Borrowed(state.blocked);
        let mut mobs = state.mobs.take_owned_pass();
        let mut lent = state.lent;
        let laps = state.laps;

        let mut pass = TickPass {
            sections: TickSections::begin(self, state.round),
            slots: TickSnapshot::prepare(self, state.snapshot),
            resume: Resume::default(),
            // Vanilla types never hear the template hook (#20596).
            template_ticks: TemplateTicks::resolve(),
            round: state.round,
            lazy_passengers: state.lazy_passengers,
            filter: state.filter,
            doses: state.doses,
            path_writes: state.path_writes,
            uuid: state.uuid,
            level_id: state.level_id,
            retried_rider: None,
            pre_done_for: None,
            views: TickPlayers {
                guests: state.guests,
                spare: state.spare,
                bindings: state.bindings,
                guest_ids: state.guest_ids,
                guest_events: state.guest_events,
            },
            effects: TickEffects {
                events: state.events,
                pushes: state.pushes,
                dead: state.dead,
                corpses: state.corpses,
                died: state.died,
                ticked: state.ticked,
                player_credit: state.player_credit,
                gone: state.gone,
            },
        };
        let mut cursor = 0;
        let mut retained_through = 0;
        let dispatch_panic = 'pass: loop {
            self.refresh_borrowed_entities(&pass.slots);
            // Every mob of the pass has ticked (or none was ever there): the loan
            // below would be built for no mob, so an empty level skips it.
            if cursor == pass.slots.keep.len() {
                break None;
            }
            let boundary = {
                let ticking = self.entity_ticking_area();
                let listed = self.entity_tick_list_area();
                let players = self.level_players();
                let nearest = super::super::natural_spawning::NearestPlayers::new(&players);
                let bots: Vec<_> = self.fake_level_players(|p| p.despawn_protection).collect();
                let despawn_bots = (!bots.is_empty())
                    .then(|| super::super::natural_spawning::NearestPlayers::new(&bots));
                // All but the snapshot is the same for every mob of the tick, so
                // build it once: the player view and the teams scan every UUID.
                let mut base = self.mob_world_base(&[]);
                // Install the shared observer only on the per-mob view below; keeping the
                // reusable base empty lets its reference fields remain copyable between rows.
                base.section_writer = None;
                base.passenger_objects = passenger_objects;
                let level = DamageLevel::lent(
                    &self.world,
                    &self.pack.assets.registry,
                    &mut lent,
                    Some(world_items!(self)),
                    Some(&self.pack.block_registries),
                    &self.damage_hooks,
                )
                .with_attributes(&self.motion.attributes)
                .with_epoch(self.native_lifecycle.epoch())
                .with_entity_attachments(&self.entity_attachments);
                let path_changes = horizon_client::mobs::collision_changes(&base, pass.path_writes);
                let selection = pass
                    .views
                    .selection(self, &base, pass.effects.player_credit);
                laps.lap("creature_prepare");
                let mut loan = MobLoan {
                    base,
                    level,
                    selection,
                    path_changes,
                    difficulty: None,
                    moons: Vec::new(),
                    overworld_clock: self.named_clock_time("minecraft:overworld"),
                };
                loop {
                    if cursor == pass.slots.keep.len() {
                        break 'pass None;
                    }
                    let slot = cursor;
                    let turn = match self.prepare_borrowed_turn(
                        &mut pass, &mut mobs, slot, &blocked, &mut loan, &nearest, &ticking,
                    ) {
                        Ok(Turn::Skip) => {
                            cursor += 1;
                            continue;
                        }
                        Ok(Turn::Pre(hook)) => break TickBoundary::Pre(hook),
                        Ok(Turn::Ready(turn)) => turn,
                        Err(payload) => break 'pass Some(payload),
                    };
                    let resuming = pass.resume.active;
                    let retried = turn.retried;
                    let m = &mut mobs[turn.row];
                    let (bx, bz) = turn.block;
                    let base = &mut loan.base;
                    let nearest_player = nearest
                        .nearest(m.position.x, m.position.y, m.position.z)
                        .map(|p| p.position);
                    // Both the despawn-only path and the full tick read this distance.
                    base.fake_despawn_distance_sqr = despawn_bots.as_ref().and_then(|bots| {
                        bots.nearest(m.position.x, m.position.y, m.position.z)
                            .map(|p| m.distance_sqr(p.position))
                    });
                    // ServerLevel's EntityTickList contains only the mobs of chunks whose
                    // loading status is entity ticking
                    // (PersistentEntitySectionManager.startTicking/stopTicking).
                    // Keep this guard before both checkDespawn and its native event (#16749).
                    if !resuming && !listed(bx, bz) {
                        pass.slots.keep[slot] = true;
                        cursor += 1;
                        continue;
                    }
                    // `ServerLevel.tickPassenger`: a mounted mob whose vehicle
                    // chain does not tick this tick is not ticked on its own,
                    // even in a ticking chunk of its own.
                    if !resuming && pass.lazy_passengers.contains(&m.id) {
                        pass.slots.keep[slot] = true;
                        cursor += 1;
                        continue;
                    }
                    if !resuming
                        && !retried
                        && let Err(payload) = pass.slots.despawn_event(self, m, base)
                    {
                        break 'pass Some(payload);
                    }
                    let controlling_player_movement =
                        pass.views.controlling_player_movement(m, base);
                    // A mod canceled its tick: it stays as it is.
                    if !resuming && pass.round.canceled(m.id) {
                        m.despawn = mod_api::Despawn::default();
                        cursor += 1;
                        continue;
                    }
                    if !resuming
                        && !retried
                        && m.extra.mount.is_some_and(|vehicle| {
                            self.persist.removed_vehicles.contains_key(&vehicle)
                        })
                    {
                        break TickBoundary::RetryRider(m.id);
                    }
                    // In the tick list but past the simulation distance: `ServerLevel.tick`
                    // runs `checkDespawn`, then `inEntityTickingRange` skips the tick (#20587).
                    // It reads no local difficulty, only whether the world is peaceful.
                    if !resuming && !ticking(bx, bz) {
                        // The next ticking mob samples its chunk again, as after
                        // any change of chunk.
                        loan.difficulty = None;
                        let peaceful = self.world.health_rules.difficulty
                            == horizon_world::food::Difficulty::Peaceful;
                        if horizon_client::mobs::ai::despawn_check(
                            m,
                            base,
                            nearest_player,
                            peaceful,
                        ) {
                            pass.slots.keep[slot] = true;
                        } else {
                            pass.slots.keep[slot] = false;
                            pass.effects.died.remove(&m.id);
                            pass.effects.player_credit.remove(&m.id);
                            pass.slots.mark_removed(slot);
                        }
                        m.despawn = mod_api::Despawn::default();
                        cursor += 1;
                        continue;
                    }
                    let next = self.run_borrowed_turn(
                        &mut pass,
                        &mut mobs,
                        turn,
                        &mut loan,
                        nearest_player,
                        controlling_player_movement,
                    );
                    match next {
                        Ok(None) => cursor += 1,
                        Ok(Some(boundary)) => {
                            if matches!(boundary, TickBoundary::Completed { .. }) {
                                cursor += 1;
                            }
                            break boundary;
                        }
                        Err(payload) => break 'pass Some(payload),
                    }
                }
            };

            // No MobWorld, DamageLevel or navigation loan crosses this boundary.
            // The callback sees the real owning rows and level RNG/attachments,
            // and its writes are the state the continuation will resume from.
            lent.give_back(&mut self.world);
            if boundary.pauses() || matches!(boundary, TickBoundary::RetryRider(_)) {
                pass.slots.flush_pushes(&mut mobs, pass.effects.pushes);
            }
            // Only completed slots can have left since the previous yield.
            let compact = pass.slots.keep[retained_through..cursor].contains(&false);
            retained_through = cursor;
            if compact {
                mobs.retain(|m| pass.slots.retain_or_note_leave(self, m));
            }
            let stable_slots = !compact && self.mobs.is_empty();
            self.mobs
                .restore(mobs, horizon_client::join_seq::RestoreOrder::SpawnsFirst);
            let before_callback = self.mobs.stamp();
            pass.effects.swap_live(self, pass.views.bindings);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                boundary.dispatch(self, &mut pass, stable_slots);
            }));
            if let TickBoundary::RetryRider(id) = boundary {
                blocked = std::borrow::Cow::Owned(self.mobs_below_off_level());
                pass.retried_rider = Some(id);
            }
            let unchanged = stable_slots && self.mobs.stamp() == before_callback;
            mobs = self.mobs.lift();
            pass.effects.swap_live(self, pass.views.bindings);
            if let Err(payload) = result {
                lent = LentLevel::take(&mut self.world);
                break Some(payload);
            }
            pass.views.refresh(self);
            pass.resume.processed_writes = pass.path_writes.len();
            if let Some(writes) = self.world.path_writes.as_mut() {
                pass.path_writes.append(writes);
            }
            lent = LentLevel::take(&mut self.world);
            pass.resume.active = boundary.pauses();
            // A passive breathing listener changes no rows. The paused mob
            // itself has advanced through the first half of baseTick; refresh
            // just its view. Any untracked mutable loan invalidates the stamp.
            if unchanged && let TickBoundary::Breathing(_, i) = boundary {
                pass.slots
                    .refresh_breathing(cursor, seen(&mobs[i], pass.uuid, world_items!(self)));
            } else {
                pass.slots
                    .refresh_after_callback(&mut mobs, |m| seen(m, pass.uuid, world_items!(self)));
            }
        };
        laps.lap("creature_loop");
        if dispatch_panic.is_none() {
            pass.slots.finish_pass(self, &mut mobs, pass.effects.pushes);
        }
        // A host callback can replace or append snapshot rows by identity.
        // Start the next vehicle from the live list after such a rebuild.
        if pass.slots.positions.is_some() {
            pass.slots.snapshot.clear();
        }
        pass.sections.finish(self);
        self.creatures.tick_keep = pass.slots.keep;
        self.creatures.tick_grid = pass.slots.grid;
        self.creatures.tick_index = pass.slots.index;
        self.creatures.tick_villager_slots = pass.slots.villager_slots;
        self.creatures.tick_solid_slots = pass.slots.solid_slots;
        self.creatures.tick_species_slots = pass.slots.species_slots;
        *state.mobs = mobs;
        (lent, dispatch_panic)
    }
}

impl Game<'_> {
    fn refresh_borrowed_entities(&mut self, slots: &TickSnapshot<'_>) {
        // Kept fresh every tick: other phases read them through `mob_world_base`.
        self.leash_boats.clear();
        self.leash_boats
            .extend(self.boats.iter().map(super::super::boat_leads::boat_state));
        self.stand_targets = self.armor_stand_targets();
        self.solid_general_entities = self.collidable_general_entities();
        let mut vehicles = std::mem::take(&mut self.vehicle_boxes);
        // The mobs are lent out here, so one that is ridden is looked up in `index`.
        let rides = |id: u32| {
            self.slot_passenger_vehicle(id)
                .is_some_and(|v| slots.index.contains_key(&v) || self.passenger_object_present(v))
        };
        vehicles.refresh(
            [self.boats.stamp(), self.carts.stamp()],
            (self.boats.iter().map(|b| (b.id, b.bounds())))
                .chain(self.carts.iter().map(|c| (c.id, c.bounds()))),
            rides,
        );
        self.vehicle_boxes = vehicles;
    }

    /// A callback can remove a later row or add a new mob. Only original
    /// snapshot slots get turns, resolved against the current owning list.
    fn prepare_borrowed_turn(
        &self,
        pass: &mut TickPass<'_>,
        mobs: &mut JoinList<Mob>,
        slot: usize,
        blocked: &HashSet<u32>,
        loan: &mut MobLoan<'_>,
        nearest: &NearestPlayers<'_>,
        ticking: &impl Fn(i32, i32) -> bool,
    ) -> std::thread::Result<Turn> {
        let MobLoan { level, base, .. } = loan;
        let TickPass {
            slots,
            views,
            effects,
            resume,
            template_ticks,
            round,
            ..
        } = pass;
        horizon_client::mobs::load_ahead(mobs, slots.snapshot, slot);
        let Some(i) = slots.row(slot) else {
            slots.keep[slot] = false;
            // The body left the world at a boundary, so its kill credit
            // leaves with it instead of leaking.
            effects.player_credit.remove(&slots.snapshot[slot].id);
            slots.mark_removed(slot);
            resume.active = false;
            resume.breathing = None;
            resume.sampled = None;
            return Ok(Turn::Skip);
        };
        if matches!(pass.filter, super::MobTickFilter::Only(_)) && !pass.filter.includes(mobs[i].id)
        {
            return Ok(Turn::Skip);
        }
        let resuming = resume.active;
        // A cloud that joined before this mob doses it now, at its place in the join
        // order (`potions/cloud_tick.rs`): `i` is that place, and `index` the mobs'
        // snapshot slots. A resumed turn was dosed before its pause; the mobs after
        // it find theirs through the rebuilt list.
        if !resuming {
            // A panic in a dose's callback (an instant damage's hooks, a mod's
            // notice) unwinds the pass like one in a mob's turn.
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.run_cloud_doses(
                    pass.doses,
                    pass.filter,
                    level,
                    i,
                    mobs,
                    &slots.index,
                    &slots.keep,
                    (slots.snapshot, &mut slots.grid),
                    effects.player_credit,
                    effects.dead,
                    effects.died,
                );
            }))?;
        }
        let m = &mut mobs[i];
        let retried = pass.retried_rider.take() == Some(m.id);
        if blocked.contains(&m.id) {
            resume.active = false;
            resume.breathing = None;
            return Ok(Turn::Skip);
        }
        if m.removed && !resuming {
            slots.keep[slot] = false;
            // Removed before its tick (frog `RemoveKilled`, bucket
            // capture, conversion): any kill already consumed its
            // credit in `mob_died`, and no later path would clear it.
            effects.player_credit.remove(&m.id);
            slots.mark_removed(slot);
            return Ok(Turn::Skip);
        }
        if !pass.filter.includes(m.id) {
            resume.active = false;
            resume.breathing = None;
            return Ok(Turn::Skip);
        }
        let (bx, bz) = (m.position.x.floor() as i32, m.position.z.floor() as i32);
        let each_mob = round.each(&m.kind.id);
        if each_mob
            && !resuming
            && !retried
            && pass.pre_done_for != Some(m.id)
            && !round.canceled(m.id)
            && !pass.lazy_passengers.contains(&m.id)
            && base.world.loaded(bx, bz)
            && ticking(bx, bz)
        {
            return Ok(Turn::Pre((m.id, m.kind.clone())));
        }
        let post_each = each_mob.then(|| (m.id, m.kind.clone()));
        if !resuming
            && !retried
            && !pass.lazy_passengers.contains(&m.id)
            && m.species() == Species::Mannequin
            && m.extra.static_env_stamp
                == Some((
                    base.world.revision,
                    [
                        m.position.x.to_bits(),
                        m.position.y.to_bits(),
                        m.position.z.to_bits(),
                    ],
                    [m.width().to_bits(), m.height().to_bits()],
                ))
            && !mod_api::__private::listened(mod_api::HookId::LivingChangeTarget)
            && !mod_api::__private::listened(mod_api::HookId::LivingBreathe)
        {
            if !base.world.loaded(bx, bz) || !ticking(bx, bz) {
                slots.keep[slot] = true;
                return Ok(Turn::Skip);
            }
            if round.canceled(m.id) {
                m.despawn = mod_api::Despawn::default();
                return Ok(Turn::Skip);
            }
            if slots.clear_for_mannequin(m, nearest, base, effects.pushes)
                && m.is_static_mannequin()
                // A type that hears `general_entity_tick` takes the full tick, which
                // tells it once per tick as `Entity.tick` would.
                && !template_ticks.hears(&m.kind)
                && m.position.y >= f64::from(base.world.bottom_y() - 64)
                // The full tick rebuilds the box of a changed scale.
                && {
                    self.collect_worn(m);
                    !m.scale_changed(base.attributes)
                }
            {
                m.despawn = mod_api::Despawn::default();
                super::super::inventory_tick::equipment_inventory_tick(
                    &self.world,
                    self.res.facts(),
                    pass.level_id,
                    &mut m.extra.equipment,
                );
                if horizon_client::mobs::ai::tick_static_mannequin(
                    m,
                    base.world.revision,
                    base.world.bottom_y(),
                ) {
                    #[cfg(feature = "state-digest")]
                    self.trace_dispatch(m, m.extra.mount.is_some());
                    effects.ticked.insert(m.id);
                    return Ok(Turn::Skip);
                }
            }
        }
        // Only a resumed tick keeps the paused mob's binding and pin.
        let (seen_guest, pinned) = if resuming {
            (resume.guest, resume.pinned)
        } else {
            views.bind(m, base.player.as_ref())
        };
        if !resuming && !base.world.loaded(bx, bz) {
            slots.keep[slot] = !m.hostile() || m.persistent;
            return Ok(Turn::Skip);
        }
        Ok(Turn::Ready(BoundMob {
            slot,
            row: i,
            block: (bx, bz),
            retried,
            post_each,
            seen_guest,
            pinned,
        }))
    }

    /// A world and a player view are lent only for the turn. A pause leaves
    /// the slot open and stores what the continuation needs.
    fn run_borrowed_turn(
        &self,
        pass: &mut TickPass<'_>,
        mobs: &mut JoinList<Mob>,
        turn: BoundMob,
        loan: &mut MobLoan<'_>,
        nearest_player: Option<Vec3>,
        controlling_player_movement: Option<Vec3>,
    ) -> std::thread::Result<Option<TickBoundary>> {
        let difficulty = loan.difficulty_at(self, &mobs[turn.row], turn.block);
        let MobLoan {
            level,
            base,
            selection,
            path_changes,
            ..
        } = loan;
        let TickPass {
            slots,
            views,
            effects,
            resume,
            sections,
            template_ticks,
            round,
            ..
        } = pass;
        let BoundMob {
            slot,
            row: i,
            post_each,
            seen_guest,
            pinned,
            ..
        } = turn;
        let level_id = pass.level_id;
        let resuming = resume.active;
        let m = &mut mobs[i];
        horizon_client::mobs::apply_mob_pushes(m, effects.pushes);
        if !resuming {
            slots.forget_dead_target(self, mobs, i);
        }
        let m = &mut mobs[i];
        if !resuming {
            // LivingEntity.aiStep -> EntityEquipment.tick, before movement.
            super::super::inventory_tick::equipment_inventory_tick(
                &self.world,
                self.res.facts(),
                level_id,
                &mut m.extra.equipment,
            );
        }
        let from = if resuming {
            resume.from
        } else {
            effects.events.len()
        };
        let (lent, active_player) = views.lend(m, base, seen_guest);
        let active_identity = match seen_guest {
            None => base.player_identity,
            Some(conn) => self.guest_identity(conn),
        };
        let tick_selection = resume.selection(
            selection.as_ref(),
            active_identity.map(|(_, id)| id),
            pinned,
        );
        let mut w = MobWorld {
            others: slots.snapshot,
            others_grid: Some(&slots.grid),
            others_index: Some(&slots.index),
            others_villagers: Some(&slots.villager_slots),
            village: Some(&slots.village),
            species_slots: Some(&slots.species_slots),
            others_solid: Some(&slots.solid_slots),
            difficulty,
            nearest_player,
            player: active_player,
            player_identity: active_identity,
            player_selection: tick_selection,
            teams: std::sync::Arc::clone(&base.teams),
            section_writer: None,
            dragons: base.dragons.clone(),
            ..*base
        };
        w.section_writer = sections.observer.clone();
        w.controlling_player_movement = controlling_player_movement;
        if resuming {
            // Only writes made during the pause are new to this mob.
            let writes = &pass.path_writes[resume.processed_writes..];
            let changes = horizon_client::mobs::collision_changes(&w, writes);
            horizon_client::mobs::blocks_changed(m, &w, &changes);
        } else {
            horizon_client::mobs::blocks_changed(m, &w, path_changes);
        }
        let credit_expiring = if resuming {
            resume.credit_expiring
        } else {
            m.ai.last_hurt_by_player == 1
        };
        #[cfg(feature = "state-digest")]
        if !resuming {
            self.trace_dispatch(m, m.extra.mount.is_some());
        }
        effects.ticked.insert(m.id);
        let sampled = resume.sample(m);
        let progress = match resume.run_tick(mobs, i, &w, level, effects.events) {
            Ok(progress) => progress,
            Err(payload) => {
                mobs[i].despawn = mod_api::Despawn::default();
                views.restore(base, seen_guest, lent, w.player);
                horizon_client::mobs::take_mob_pushes(effects.events, from, effects.pushes);
                views.route(effects.events, from, seen_guest, mobs[i].id);
                horizon_threads::work::clear_work();
                return Err(payload);
            }
        };
        let mut suspend = |player, sampled| {
            // Return every player loan before ending the world borrow.
            if seen_guest.is_none() {
                base.player = player;
            } else if let Some(k) = lent
                && let Some(player) = player
            {
                views.guests[k].1 = player;
            }
            resume.from = from;
            resume.credit_expiring = credit_expiring;
            resume.sampled = sampled;
            resume.guest = seen_guest;
            resume.pinned = pinned;
            resume.selected = tick_selection
                .filter(|s| s.has_switched())
                .and_then(|s| s.selected())
                .map(|p| p.entity_id);
            horizon_threads::work::clear_work();
        };
        let kept = match progress {
            TickProgress::Complete(kept) => kept,
            TickProgress::Breathing(breathing) => {
                suspend(w.player, sampled);
                return Ok(Some(TickBoundary::Breathing(breathing, i)));
            }
            TickProgress::Consumption {
                decision,
                was_on_fire,
            } => {
                resume.was_on_fire = was_on_fire;
                suspend(w.player, sampled);
                return Ok(Some(TickBoundary::Consumption(decision)));
            }
        };
        super::super::tick_profile::end_mob(level_id, sampled);
        let m = &mut mobs[i];
        // `refreshDirtyAttributes` of a mob with gear, before the next entity ticks.
        if kept && m.has_gear() {
            self.collect_worn(m);
            m.refresh_scale(&w);
        }
        // A captured position write must be told while its row is readable.
        let section_yield = round.sections() && sections.capture(m, kept);
        if let Some(selection) = tick_selection
            && selection.has_switched()
            && let Some(player) = selection.selected()
        {
            views.set_binding(m.id, player.connection);
        }
        m.despawn = mod_api::Despawn::default();
        if credit_expiring && m.ai.last_hurt_by_player == 0 {
            effects.player_credit.remove(&m.id);
        }
        views.restore(base, seen_guest, lent, w.player);
        effects.complete(views, m, kept, from, seen_guest);
        slots.keep[slot] = kept;
        // `Entity.tick` overridden: the template's tick ran, the mod's
        // follows it, with the list back in the game, before the Post.
        // A mob its own tick removed hears none.
        let template =
            (kept && !m.removed && template_ticks.hears(&m.kind)).then(|| (m.id, m.kind.clone()));
        slots.publish(slot, seen(m, pass.uuid, world_items!(self)));
        horizon_client::mobs::apply_brain_events(mobs, level, effects.events, from);
        Ok(
            (section_yield || template.is_some() || post_each.is_some()).then_some(
                TickBoundary::Completed {
                    section_yield,
                    template,
                    post: post_each,
                },
            ),
        )
    }
}

/// These views and caches live for one borrow of the level. A host callback
/// can change the players, blocks, weather or clock, so each fresh borrow
/// starts with a new view and an empty difficulty cache.
struct MobLoan<'a> {
    base: MobWorld<'a>,
    level: DamageLevel<'a>,
    selection: Option<PlayerSelection>,
    path_changes: Vec<([i32; 3], i64)>,
    difficulty: Option<((i32, i32), spawning::LocalDifficulty)>,
    moons: Vec<(u16, Option<f32>)>,
    overworld_clock: i64,
}

impl MobLoan<'_> {
    fn difficulty_at(
        &mut self,
        game: &Game<'_>,
        m: &Mob,
        (bx, bz): (i32, i32),
    ) -> spawning::LocalDifficulty {
        // getCurrentDifficultyAt(blockPosition()): the mob's own chunk,
        // not the local player's (a server thread has no player).
        let chunk_key = (bx >> 4, bz >> 4);
        match self.difficulty {
            Some((key, difficulty)) if key == chunk_key => difficulty,
            _ => {
                let at = [m.position.x, m.position.y, m.position.z];
                let by = m.position.y.floor() as i32;
                let biome = game
                    .world
                    .chunks
                    .get(&chunk_key)
                    .map(|chunk| chunk.biome(bx, by, bz));
                let moon = match biome {
                    Some(biome) => match self.moons.iter().find(|(id, _)| *id == biome) {
                        Some((_, moon)) => *moon,
                        None => {
                            let moon = game.moon_brightness_at(&game.world, game.dim, at);
                            self.moons.push((biome, moon));
                            moon
                        }
                    },
                    None => None,
                };
                let difficulty = super::local_difficulty_in(
                    &game.world,
                    game.dimension_type(),
                    at,
                    self.overworld_clock,
                    moon,
                );
                self.difficulty = Some((chunk_key, difficulty));
                difficulty
            }
        }
    }
}

/// The interrupted mob's event range, profiling sample and decisions. A
/// breathing pause can itself be followed by a consumption pause.
#[derive(Default)]
struct Resume {
    active: bool,
    processed_writes: usize,
    from: usize,
    credit_expiring: bool,
    was_on_fire: bool,
    breathing: Option<(BreathingPause, Option<horizon_client::breathing::Breath>)>,
    sampled: Option<(std::time::Instant, Arc<MobType>)>,
    guest: Option<u32>,
    pinned: bool,
    selected: Option<u32>,
}

impl Resume {
    /// The pass's views of every player, starting with this mob's own; a
    /// resumed tick keeps the player a goal switched it to. A mob leashed to
    /// another mob may need its holder's rider, not the player lent here.
    fn selection<'a>(
        &mut self,
        selection: Option<&'a PlayerSelection>,
        entity_id: Option<u32>,
        pinned: bool,
    ) -> Option<&'a PlayerSelection> {
        let selection = selection?;
        if !selection.reset(entity_id?, pinned) {
            return None;
        }
        if self.active
            && let Some(id) = self.selected.take()
        {
            selection.select(id);
        }
        Some(selection)
    }

    /// `horizon-report`'s cost by mob type (tick_profile.rs).
    fn sample(&mut self, m: &Mob) -> Option<(std::time::Instant, Arc<MobType>)> {
        let pos = m.position;
        if self.active {
            horizon_threads::work::set_chunk(
                horizon_core::jmath::floor_i32(pos.x) >> 4,
                horizon_core::jmath::floor_i32(pos.z) >> 4,
            );
            horizon_threads::work::set_entity(horizon_threads::work::entity_id(&m.kind.id));
            self.sampled.take()
        } else {
            super::super::tick_profile::start_mob(&m.kind, pos)
        }
    }

    fn run_tick(
        &mut self,
        mobs: &mut JoinList<Mob>,
        i: usize,
        w: &MobWorld<'_>,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
    ) -> std::thread::Result<TickProgress> {
        use horizon_client::mobs::riders;
        let run_tick = || {
            if self.active {
                self.active = false;
                if let Some((breathing, answer)) = self.breathing.take() {
                    riders::resume_after_breathing(mobs, i, w, level, breathing, answer, events)
                } else {
                    TickProgress::Complete(riders::resume_after_consumption(
                        mobs,
                        i,
                        w,
                        level,
                        self.was_on_fire,
                        events,
                    ))
                }
            } else {
                riders::tick_until_consumption(mobs, i, w, level, events)
            }
        };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(run_tick))
    }
}

type MobHook = (u32, Arc<MobType>);

/// What needs the owning host before the next loan. A section write, the
/// template's own tick and the Post can all be due at the same boundary.
enum TickBoundary {
    Breathing(BreathingPause, usize),
    Consumption(horizon_client::mobs::fox::Consumption),
    RetryRider(u32),
    Pre(MobHook),
    Completed {
        section_yield: bool,
        template: Option<MobHook>,
        post: Option<MobHook>,
    },
}

impl TickBoundary {
    fn pauses(&self) -> bool {
        matches!(self, Self::Breathing(..) | Self::Consumption(_))
    }

    fn dispatch(&self, game: &mut Game<'_>, pass: &mut TickPass<'_>, stable_slots: bool) {
        let TickPass {
            round,
            sections,
            resume,
            pre_done_for,
            ..
        } = pass;
        match self {
            Self::RetryRider(id) => {
                game.dismount_mob(*id);
            }
            Self::Breathing(breathing, i) => {
                let actor = if stable_slots {
                    Some(*i)
                } else {
                    game.mobs.iter().position(|m| m.id == breathing.mob)
                };
                let answer = actor.and_then(|i| {
                    game.fire_mob_breathing(i, breathing.mob, breathing.decision.step)
                });
                resume.breathing = Some((*breathing, answer));
            }
            Self::Consumption(decision) => {
                game.apply_fox_consumption(decision);
            }
            Self::Pre((id, kind)) => {
                let id = *id;
                let mut canceled = false;
                game.native_entity_tick_pre(game.dim.id(), id, &kind.id, &mut canceled);
                if canceled {
                    round.cancel(id);
                } else {
                    *pre_done_for = Some(id);
                    if mod_api::__private::listened(mod_api::HookId::CanContinueSleeping)
                        && let Some(idx) = game.mobs.iter().position(|m| m.id == id)
                    {
                        game.sync_sleeping_mob(idx);
                    }
                }
            }
            Self::Completed {
                section_yield,
                template,
                post,
            } => {
                if *section_yield && let Some(table) = sections.table.as_ref() {
                    game.entity_sections_ticked_live(
                        &mut table
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                        &mut sections.moves,
                    );
                }
                if let Some((id, kind)) = template {
                    game.tick_template_mob(*id, &kind.id);
                }
                if let Some((id, kind)) = post {
                    game.native_entity_tick_post(game.dim.id(), *id, &kind.id);
                }
            }
        }
    }
}

/// Reusable position-write storage and the observer shared by the borrowed worlds.
struct TickSections {
    moves: Vec<PositionWrite>,
    observer: Option<Observer>,
    table: Option<Arc<std::sync::Mutex<super::super::entity_sections::EntitySections>>>,
}

impl TickSections {
    fn begin(game: &mut Game<'_>, round: &TickRound) -> Self {
        // Each mob's position updates in its tick, in order, filed and told before the next mob
        // is examined. The small record remains separate from `Mob` because teleports update
        // the same position field as ordinary movement.
        let section_scope = round
            .sections()
            .then(|| game.entity_section_scope())
            .flatten();
        let (section_table, live_section_observer) = if round.sections() {
            game.native_lifecycle
                .section_observer
                .begin(&mut game.native_lifecycle.entity_sections, section_scope)
        } else {
            (None, None)
        };
        let section_moves = section_table
            .as_ref()
            .map(|sections| {
                std::mem::take(
                    &mut sections
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .ticked,
                )
            })
            .unwrap_or_default();
        section_writes::begin(section_table.is_some());
        Self {
            moves: section_moves,
            observer: live_section_observer,
            table: section_table,
        }
    }

    /// Whether a position change still needs to be told with the row back in the game.
    fn capture(&mut self, m: &Mob, kept: bool) -> bool {
        // Its `xo` (`previous`) is where its tick began, unless a teleport in the
        // tick (`snapTo`) moved it along: that teleport, then where the tick left
        // it, are two position updates (`EntityInLevelCallback.onMove` for each).
        let captured = section_writes::drain_for(m.id, &mut self.moves);
        if kept && !m.removed && captured == 0 && m.previous != m.position {
            // A position changed before the lifted tick (or a raw test fixture)
            // still has the old filed section as its first write.
            self.moves
                .push(PositionWrite::baseline(m.id, m.join, m.previous));
            self.moves.push(PositionWrite::captured(
                m.id, m.join, m.previous, m.position,
            ));
            true
        } else {
            false
        }
    }

    fn finish(self, game: &mut Game<'_>) {
        let Self {
            mut moves,
            observer,
            table,
        } = self;
        section_writes::finish();
        drop(observer);
        // Keep the reusable write storage for the next pass; the live-row callback has already
        // consumed every record that belonged to this family tick.
        moves.clear();
        if let Some(table) = table {
            let mut sections = table
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sections.ticked = moves;
            std::mem::swap(&mut game.native_lifecycle.entity_sections, &mut sections);
        } else {
            game.native_lifecycle.entity_sections.ticked = moves;
        }
    }
}

/// Stable tick-start slots and the indexes used by every mob's world view.
/// `keep` covers only original turns; a listener can add rows to `snapshot`.
struct TickSnapshot<'a> {
    snapshot: &'a mut Vec<Seen>,
    species_slots: SpeciesSlots,
    solid_slots: Vec<u32>,
    village: VillageIndex,
    villager_slots: Vec<u32>,
    index: FxHashMap<u32, u32>,
    positions: Option<FxHashMap<u32, usize>>,
    /// Which rows are still current, from the first rebuild after a callback on.
    views: CallbackViews,
    grid: SeenGrid,
    keep: Vec<bool>,
}

impl<'a> TickSnapshot<'a> {
    fn prepare(game: &mut Game<'_>, snapshot: &'a mut Vec<Seen>) -> Self {
        let original_len = snapshot.len();
        let mut keep = std::mem::take(&mut game.creatures.tick_keep);
        keep.clear();
        keep.resize(original_len, true);
        let mut grid = std::mem::take(&mut game.creatures.tick_grid);
        grid.rebuild(snapshot.iter().map(|s| s.bounds));
        // Snapshot slots stay stable even if a full-host listener removes an
        // earlier row or adds a new one. Only that rare boundary needs a map
        // from stable identities to the owning list's current positions.
        let positions = None;
        let mut index = std::mem::take(&mut game.creatures.tick_index);
        index.clear();
        index.reserve(original_len);
        let mut villager_slots = std::mem::take(&mut game.creatures.tick_villager_slots);
        villager_slots.clear();
        let village = VillageIndex::default();
        let mut solid_slots = std::mem::take(&mut game.creatures.tick_solid_slots);
        solid_slots.clear();
        let mut species_slots = std::mem::take(&mut game.creatures.tick_species_slots);
        species_slots.rebuild(snapshot);
        for (i, s) in snapshot.iter().enumerate() {
            index.entry(s.id).or_insert(i as u32);
            if s.may_block_mobs() {
                solid_slots.push(i as u32);
            }
            if s.species == Species::Villager {
                villager_slots.push(i as u32);
            }
        }
        Self {
            snapshot,
            species_slots,
            solid_slots,
            village,
            villager_slots,
            index,
            positions,
            views: CallbackViews::default(),
            grid,
            keep,
        }
    }

    fn mark_removed(&mut self, slot: usize) {
        let old = &mut self.snapshot[slot];
        self.village.mark(slot, old, old);
        old.alive = false;
        // `removed` is the view's authoritative gone: a dead body
        // that is still in the level keeps resolving (arismoko/horizon#795).
        old.removed = true;
    }

    fn refresh_breathing(&mut self, slot: usize, fresh: Seen) {
        self.village.mark(slot, &self.snapshot[slot], &fresh);
        self.grid.update(slot, fresh.bounds);
        self.snapshot[slot] = fresh;
    }

    // ServerLevel ticks entities one after another: the ones after this
    // mob see it as it is now.
    fn publish(&mut self, slot: usize, fresh: Seen) {
        self.village.mark(slot, &self.snapshot[slot], &fresh);
        let reclassified = self.snapshot[slot].species != fresh.species;
        self.snapshot[slot] = fresh;
        if reclassified {
            self.species_slots.rebuild(self.snapshot);
        }
        self.snapshot[slot].alive &= self.keep[slot];
        self.snapshot[slot].removed |= !self.keep[slot];
        self.grid.update(slot, self.snapshot[slot].bounds);
    }

    /// Brings the rows to the list a host callback gave back. Most callbacks leave the
    /// list's order alone and write a few mobs at most: only the rows of the mobs written
    /// since their row was made are made again.
    fn refresh_after_callback(&mut self, mobs: &mut JoinList<Mob>, view: impl Fn(&Mob) -> Seen) {
        if self.positions.is_none() || !self.views.same_len(mobs) {
            return self.rebuild_after_callback(mobs, view);
        }
        for i in 0..mobs.len() {
            let m = &mobs[i];
            match self.views.check(i, m) {
                RowState::Current => continue,
                RowState::Stale => {}
                RowState::Moved => return self.rebuild_after_callback(mobs, view),
            }
            let slot = self.index[&m.id] as usize;
            let fresh = self.row_of(slot, view(m));
            // The lists by species are made with all the rows. Its own turn can have
            // changed its species too, and `publish` keeps only `species_slots`.
            let listed = |slots: &[u32]| slots.binary_search(&(slot as u32)).is_ok();
            if self.snapshot[slot].species != fresh.species
                || listed(&self.villager_slots) != (fresh.species == Species::Villager)
                || listed(&self.solid_slots) != fresh.may_block_mobs()
            {
                return self.rebuild_after_callback(mobs, view);
            }
            self.grid.update(slot, fresh.bounds);
            self.snapshot[slot] = fresh;
            self.views.refreshed(mobs, i);
        }
        // The callback can have written the blocks under the villagers' sites.
        self.village = VillageIndex::default();
    }

    /// Slot `slot`'s row, from the view of its mob as it is now.
    fn row_of(&self, slot: usize, mut s: Seen) -> Seen {
        #[cfg(test)]
        CALLBACK_ROWS.set(CALLBACK_ROWS.get() + 1);
        let keep = self.keep.get(slot).copied().unwrap_or(true);
        s.alive &= keep;
        s.removed |= !keep;
        s
    }

    fn rebuild_after_callback(&mut self, mobs: &mut JoinList<Mob>, view: impl Fn(&Mob) -> Seen) {
        let current: FxHashMap<_, _> = mobs.iter().enumerate().map(|(i, m)| (m.id, i)).collect();
        for slot in 0..self.snapshot.len() {
            if let Some(&i) = current.get(&self.snapshot[slot].id) {
                self.snapshot[slot] = self.row_of(slot, view(&mobs[i]));
            } else {
                let s = &mut self.snapshot[slot];
                s.alive = false;
                s.removed = true;
            }
        }
        let snapshot = &mut *self.snapshot;
        for m in mobs.iter() {
            if let std::collections::hash_map::Entry::Vacant(entry) = self.index.entry(m.id) {
                let slot = snapshot.len();
                entry.insert(slot as u32);
                snapshot.push(view(m));
            }
        }
        self.villager_slots.clear();
        self.village = VillageIndex::default();
        self.species_slots.rebuild(snapshot);
        self.solid_slots.clear();
        for (slot, s) in snapshot.iter().enumerate() {
            if s.species == Species::Villager {
                self.villager_slots.push(slot as u32);
            }
            if s.may_block_mobs() {
                self.solid_slots.push(slot as u32);
            }
        }
        self.grid.rebuild(snapshot.iter().map(|s| s.bounds));
        self.positions = Some(current);
        self.views.rebuilt(mobs);
    }

    /// A callback can remove a row before we reach its original slot.
    fn row(&self, slot: usize) -> Option<usize> {
        match &self.positions {
            None => Some(slot),
            Some(positions) => positions.get(&self.snapshot[slot].id).copied(),
        }
    }

    fn clear_for_mannequin(
        &self,
        m: &Mob,
        nearest: &NearestPlayers<'_>,
        base: &MobWorld<'_>,
        pushes: &PendingPushes,
    ) -> bool {
        let bounds = m.bounds();
        let reach = (16.0 * f64::from(m.model_scale().max(1.0))).powi(2);
        let near_player = |pos: Vec3| {
            let dx = pos.x - m.position.x;
            let dy = pos.y - m.position.y;
            let dz = pos.z - m.position.z;
            dx * dx + dy * dy + dz * dz < reach
        };
        let player_near = nearest
            .nearest(m.position.x, m.position.y, m.position.z)
            .is_some_and(|p| near_player(p.position))
            || base
                .player
                .as_ref()
                .is_some_and(|p| p.alive && !p.spectator && near_player(p.position));
        let clear_of_mobs = !pushes.has_for(m.id)
            && !self.grid.any_in(bounds, self.snapshot.len(), |idx| {
                let o = &self.snapshot[idx as usize];
                o.id != m.id && o.alive && o.pushable && o.bounds.intersects(bounds)
            });
        !player_near && clear_of_mobs
    }

    fn despawn_event(
        &self,
        game: &Game<'_>,
        m: &mut Mob,
        base: &MobWorld<'_>,
    ) -> std::thread::Result<()> {
        // `MobDespawnEvent`, before `checkDespawn`'s own draws; one branch
        // with no listener. Cleared below: the tick may not reach the check.
        // The wither overrides `checkDespawn` without `super`, so the
        // event, patched into `Mob.checkDespawn`, never fires for it;
        // a mannequin is no `Mob` and never checks despawning.
        if mod_api::__private::listened(mod_api::HookId::MobDespawn)
            && !matches!(m.species(), Species::Wither | Species::Mannequin)
            && let Some(epoch) = game.native_lifecycle.epoch()
        {
            let (id, kind, at) = (
                m.id,
                std::sync::Arc::clone(&m.kind),
                [m.position.x, m.position.y, m.position.z],
            );
            let mut result = mod_api::Despawn::default();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // The handle resolves through the tick's own view:
                // the game has lent its mob list to this pass (arismoko/horizon#795).
                let world = MobWorld {
                    others: self.snapshot.as_slice(),
                    others_grid: Some(&self.grid),
                    others_index: Some(&self.index),
                    others_villagers: Some(&self.villager_slots),
                    village: Some(&self.village),
                    species_slots: Some(&self.species_slots),
                    others_solid: Some(&self.solid_slots),
                    live_mobs: None,
                    ..base.clone()
                };
                game.native_mob_despawn_in_tick(
                    m,
                    &world,
                    game.dim.id(),
                    mod_api::MobRef::new(mod_api::EntityRef::new(epoch, id)),
                    &kind.id,
                    at,
                    &mut result,
                );
            }));
            m.despawn = result;
            if let Err(payload) = outcome {
                m.despawn = mod_api::Despawn::default();
                return Err(payload);
            }
        }
        Ok(())
    }

    fn forget_dead_target(&self, game: &Game<'_>, mobs: &mut JoinList<Mob>, i: usize) {
        if let Some((id, _)) = mobs[i].last_hurt_mob {
            // LivingEntity.baseTick: lastHurtMob is a live object,
            // not the selected opponent or the last damage source.
            // Check the live mob list rather than the tick-start
            // snapshot so a target killed earlier in this pass is
            // forgotten before this attacker's goal tick.
            let alive = if let Some(target_i) = match &self.positions {
                Some(pos) => pos.get(&id).copied(),
                None => self.index.get(&id).map(|&slot| slot as usize),
            } {
                let kept = self
                    .index
                    .get(&id)
                    .is_none_or(|&slot| self.keep[slot as usize]);
                kept && mobs[target_i].alive() && !mobs[target_i].removed
            } else if self.index.contains_key(&id) {
                false
            } else {
                game.hurt_target_alive(id)
            };
            if !alive {
                mobs[i].last_hurt_mob = None;
            }
        }
    }

    fn flush_pushes(&mut self, mobs: &mut JoinList<Mob>, pushes: &mut PendingPushes) {
        // Earlier mobs' pushes become visible before a real pause callback
        // can read or replace another actor's velocity. A section-only
        // yield must not change the normal end-of-pass push ordering.
        if !pushes.is_empty() {
            pushes.apply_indexed(
                mobs,
                |id| match &self.positions {
                    Some(current) => current.get(&id).copied(),
                    None => self.index.get(&id).map(|&slot| slot as usize),
                },
                |m| self.snapshot[self.index[&m.id] as usize].velocity = m.velocity,
            );
        }
    }

    fn kept(&self, id: u32) -> bool {
        self.index
            .get(&id)
            .and_then(|&slot| self.keep.get(slot as usize))
            .copied()
            .unwrap_or(true)
    }

    fn retain_or_note_leave(&self, game: &mut Game<'_>, mob: &Mob) -> bool {
        // A mob dropped from the list leaves the level: `KILLED` when it
        // died, else `DISCARDED` as `Entity.discard`.
        let kept = self.kept(mob.id);
        if !kept {
            let reason = if mob.alive() {
                mod_api::LeaveReason::Discarded
            } else {
                mod_api::LeaveReason::Killed
            };
            game.note_leave(mob.id, reason, None);
        }
        kept
    }

    fn finish_pass(
        &self,
        game: &mut Game<'_>,
        mobs: &mut JoinList<Mob>,
        pushes: &mut PendingPushes,
    ) {
        for mob in mobs.iter() {
            self.retain_or_note_leave(game, mob);
        }
        if !game.persist.off_level.is_empty() {
            let mounted: HashSet<_> = mobs
                .iter()
                .chain(game.mob_objects())
                .filter_map(|passenger| passenger.extra.mount)
                .collect();
            for mob in mobs.iter() {
                if !self.kept(mob.id) && mounted.contains(&mob.id) {
                    let mut removed = mob.clone();
                    removed.removed = true;
                    game.persist
                        .off_level
                        .insert(mob.id, crate::game::persist::OffLevel::Mob(removed));
                }
            }
        }
        if self.positions.is_none() {
            let mut flags = self.keep.iter().copied();
            mobs.retain(|_| flags.next().unwrap_or(true));
        } else {
            mobs.retain(|m| self.kept(m.id));
        }
        for i in 0..mobs.len() {
            if pushes.is_empty() {
                break;
            }
            if pushes.has_for(mobs[i].id) {
                horizon_client::mobs::apply_mob_pushes(&mut mobs[i], pushes);
            }
        }
    }
}

/// Mutable views lent to individual mobs; the pass-wide selection holds its own
/// stable views so a goal can switch players while a tick is suspended.
struct TickPlayers<'a> {
    guests: &'a mut GuestViews,
    spare: &'a mut Option<PlayerView>,
    bindings: &'a mut FxHashMap<u32, u32>,
    guest_ids: &'a mut Vec<(u32, u32)>,
    guest_events: &'a mut Vec<(u32, u32, MobEvent)>,
}

impl TickPlayers<'_> {
    /// Vanilla's goals and sensors scan every player of the level
    /// (`mobs/level_players.rs`): with two players or more, each
    /// mob's tick sees all their views, built once for the pass. A
    /// target-change listener may redirect a mob to any real player
    /// in this level, so it gets them too. The views are immutable
    /// for the pass, so changing selection never invalidates a view
    /// a goal already borrowed.
    fn selection(
        &self,
        game: &Game<'_>,
        base: &MobWorld<'_>,
        player_credit: &HashMap<u32, PlayerCredit>,
    ) -> Option<PlayerSelection> {
        let listened = mod_api::__private::listened(mod_api::HookId::LivingChangeTarget);
        let mut players = Vec::new();
        if let (Some(view), Some((_, entity_id))) = (&base.player, base.player_identity) {
            players.push(TickPlayer {
                entity_id,
                connection: None,
                view: view.clone(),
            });
        }
        if listened || !self.guests.is_empty() {
            for (conn, view) in self.guests.iter() {
                if let Some((_, entity_id)) = game.guest_identity(*conn) {
                    players.push(TickPlayer {
                        entity_id,
                        connection: Some(*conn),
                        view: view.clone(),
                    });
                }
            }
        }
        if players.len() >= 2 || listened && !players.is_empty() {
            // `lastHurtByPlayer` of the mobs, for the players here.
            let credits = player_credit
                .iter()
                .filter_map(|(&victim, credit)| {
                    let uuid = horizon_client::lan::playerdata::uuid_ints(credit.0);
                    players
                        .iter()
                        .find(|p| p.view.uuid == uuid)
                        .map(|p| (victim, p.entity_id))
                })
                .collect();
            PlayerSelection::new(players, None).map(|s| s.with_credits(credits))
        } else {
            None
        }
    }

    fn bind(&mut self, m: &Mob, host: Option<&PlayerView>) -> (Option<u32>, bool) {
        if self.guests.is_empty() && self.bindings.is_empty() {
            return (None, false);
        }
        let bound = self.bindings.get(&m.id).copied();
        let (conn, pinned) = super::super::lan_mobs::player_for(m, host, self.guests, bound);
        self.set_binding(m.id, conn);
        (conn, pinned)
    }

    fn set_binding(&mut self, id: u32, conn: Option<u32>) {
        if let Some(conn) = conn {
            self.bindings.insert(id, conn);
        } else {
            self.bindings.remove(&id);
        }
    }

    /// The guest's view is lent to the mob for its tick, not copied:
    /// the tick only reads it (`&MobWorld`), and it goes back to the
    /// guest's slot straight after. Its identity is captured with
    /// it, once: the player a goal resolves is the one the tick
    /// sees — a guest on a server, the game's own otherwise (arismoko/horizon#1077).
    fn lend(
        &mut self,
        m: &mut Mob,
        base: &mut MobWorld<'_>,
        seen_guest: Option<u32>,
    ) -> (Option<usize>, Option<PlayerView>) {
        let lent = seen_guest.and_then(|conn| self.guests.iter().position(|g| g.0 == conn));
        let active_player = match (seen_guest, lent) {
            (None, _) => base.player.take(),
            (Some(_), Some(k)) => self
                .spare
                .take()
                .map(|stand_in| std::mem::replace(&mut self.guests[k].1, stand_in)),
            (Some(_), None) => None,
        };
        if let (Some(conn), Some(view)) = (seen_guest, &active_player) {
            m.ai.guest_identity = Some((conn, view.uuid));
        }
        (lent, active_player)
    }

    fn controlling_player_movement(&self, m: &Mob, base: &MobWorld<'_>) -> Option<Vec3> {
        horizon_client::mobs::equine::controlled(m)
            .then(|| {
                base.player
                    .as_ref()
                    .filter(|p| p.riding_vehicle == Some(m.id))
                    .map(|p| p.velocity)
                    .or_else(|| {
                        self.guests
                            .iter()
                            .find(|(_, p)| p.riding_vehicle == Some(m.id))
                            .map(|(_, p)| p.velocity)
                    })
            })
            .flatten()
    }

    fn restore(
        &mut self,
        base: &mut MobWorld<'_>,
        seen_guest: Option<u32>,
        lent: Option<usize>,
        player: Option<PlayerView>,
    ) {
        if seen_guest.is_none() {
            base.player = player;
        } else if let Some(k) = lent {
            *self.spare = player.map(|v| std::mem::replace(&mut self.guests[k].1, v));
        }
    }

    fn route(
        &mut self,
        events: &mut Vec<MobEvent>,
        from: usize,
        seen_guest: Option<u32>,
        mob: u32,
    ) {
        route_player_events(
            events,
            from,
            seen_guest,
            self.guest_ids,
            self.guest_events,
            mob,
        );
    }

    fn refresh(&mut self, game: &mut Game<'_>) {
        *self.guests = game.lan_guest_views();
        *self.guest_ids = game
            .lan
            .as_ref()
            .map(|host| {
                host.hub
                    .guests
                    .iter()
                    .map(|g| (g.conn, g.entity_id as u32))
                    .collect()
            })
            .unwrap_or_default();
        *self.spare = self.guests.first().map(|g| g.1.clone());
    }
}

/// Outputs accumulated in tick order, including the live bookkeeping that
/// a full-host callback may read or change.
struct TickEffects<'a> {
    events: &'a mut Vec<MobEvent>,
    pushes: &'a mut PendingPushes,
    dead: &'a mut Vec<Mob>,
    corpses: &'a mut Vec<Mob>,
    died: &'a mut FxHashSet<u32>,
    ticked: &'a mut FxHashSet<u32>,
    player_credit: &'a mut HashMap<u32, PlayerCredit>,
    gone: &'a mut Vec<(u32, Vec3, f64, f64, Option<Mob>)>,
}

impl TickEffects<'_> {
    fn swap_live(&mut self, game: &mut Game<'_>, bindings: &mut FxHashMap<u32, u32>) {
        std::mem::swap(&mut game.last_hurt_by_player, self.player_credit);
        std::mem::swap(&mut game.died, self.died);
        std::mem::swap(&mut game.creatures.ticked, self.ticked);
        if let Some(host) = game.lan.as_mut() {
            std::mem::swap(&mut host.mob_players, bindings);
        }
    }

    fn complete(
        &mut self,
        players: &mut TickPlayers<'_>,
        m: &Mob,
        kept: bool,
        from: usize,
        seen_guest: Option<u32>,
    ) {
        // A killed mob's body is removed: its effects that act on
        // death run (`LivingEntity.remove` with KILLED). A sulfur
        // cube whose fuse ran out is discarded the same tick
        // (`removed`), which vanilla still runs through
        // `triggerOnDeathMobEffects(KILLED)` and `dropLeash`
        // before the discard, so it joins the corpses with its
        // effects or its lead.
        if !kept
            && ((!m.alive() && !m.removed && !m.extra.effects.is_empty())
                || (m.extra.fuse_discarded
                    && (!m.extra.effects.is_empty() || m.extra.leash.is_some())))
        {
            self.corpses.push(m.clone());
        }
        horizon_client::mobs::take_mob_pushes(self.events, from, self.pushes);
        // LivingEntity.tickDeath: after twenty ticks the body is removed.
        if !kept && !m.removed && !m.alive() && m.death_time >= 20 {
            let (width, height) = (f64::from(m.width()), f64::from(m.height()));
            // 🤖 Agent: `AbstractCubeMob.remove` splits a grown cube into
            // its smaller halves when it is removed, twenty ticks after
            // the death. The parent leaves the list before the split
            // runs, so its size, position, kind and persistence are
            // captured here, as they are at the removal.
            let split = if matches!(
                m.species(),
                Species::Slime | Species::MagmaCube | Species::SulfurCube
            ) && m.extra.size > 1
            {
                Some(m.clone())
            } else {
                None
            };
            self.gone.push((m.id, m.position, width, height, split));
        }
        players.route(self.events, from, seen_guest, m.id);
        // Killed during its own tick (drowning, burning, falling...).
        let died_now = !m.alive() && !m.removed && self.died.insert(m.id);
        if died_now {
            self.dead.push(m.clone());
        }
        if !kept {
            self.died.remove(&m.id);
            if !died_now {
                self.player_credit.remove(&m.id);
            }
        }
    }
}

impl Game<'_> {
    /// The killing blow of a mob as the death hooks name it: its damage
    /// type and the causing entity's id (0 for none).
    pub(in crate::game) fn mob_damage_source(&self, m: &Mob) -> (&'static str, u32) {
        let (damage_type, attacker) = match m.last_damage {
            Some((d, _)) => (source_damage_type(d), d.attacker),
            None => ("minecraft:generic", None),
        };
        let attacker = match attacker {
            Some(Who::Mob(id)) => id,
            Some(Who::Player) => self
                .last_hurt_by_player
                .get(&m.id)
                .and_then(|credit| self.resolve_player_credit(*credit))
                .and_then(|conn| self.player_entity_id_by_connection(conn))
                .map_or(0, |id| id as u32),
            None => 0,
        };
        (damage_type, attacker)
    }
}

impl Game<'_> {
    pub(super) fn retained_passenger_snapshot(&self, uuid: Option<[i32; 4]>) -> Vec<Seen> {
        if self.persist.off_level.is_empty() {
            Vec::new()
        } else {
            self.persist
                .off_level
                .values()
                .filter_map(crate::game::persist::OffLevel::as_mob)
                .map(|m| seen(m, uuid, self.items()))
                .collect()
        }
    }
}

#[cfg(test)]
mod off_level_tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn borrowed_tick_resolves_the_retained_controller() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            use horizon_client::mobs::goals::{JUMP, LOOK, MOVE};
            game.options.dedicated = Some(Vec::new());
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let spider = game
                .res
                .mob_types()
                .get("minecraft:spider")
                .unwrap()
                .clone();
            let skeleton = game
                .res
                .mob_types()
                .get("minecraft:skeleton")
                .unwrap()
                .clone();
            let at = Vec3::new(1.0, 80.0, 0.5);
            let mut vehicle = Mob::new(71, spider, at, 0.0);
            vehicle.extra.rider = Some(72);
            let mut rider = Mob::new(72, skeleton, at, 0.0);
            rider.extra.mount = Some(71);
            rider.age = 19;
            game.mobs.push(vehicle);
            game.persist
                .off_level
                .insert(72, crate::game::persist::OffLevel::Mob(rider));
            game.tick_creature_entities().unwrap();
            assert_eq!(
                game.mob_object(71).unwrap().ai.goals.disabled & (MOVE | JUMP | LOOK),
                MOVE | JUMP | LOOK
            );
            assert_eq!(game.mob_object(72).unwrap().age, 19);
            assert_eq!(game.mobs.len(), 1);
        });
    }

    /// A level that empties and fills again: the pass skips its setup for no mobs, and
    /// the mob that arrives after it ticks as every other.
    #[test]
    #[ignore = "daily"]
    fn level_emptied_and_refilled_ticks_the_new_mob() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let spawn = |id| {
                let mut m = Mob::new(id, pig.clone(), Vec3::new(1.0, 80.0, 0.5), 0.0);
                m.no_ai = true;
                m.age = 19;
                m
            };
            game.mobs.push(spawn(81));
            game.tick_creature_entities().unwrap();
            assert_eq!(game.mob_object(81).unwrap().age, 20);
            game.mobs.retain(|m| m.id != 81);
            for _ in 0..3 {
                game.tick_creature_entities().unwrap();
            }
            assert!(game.mobs.is_empty());
            game.mobs.push(spawn(82));
            game.tick_creature_entities().unwrap();
            assert_eq!(game.mob_object(82).unwrap().age, 20);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn resident_descendant_does_not_tick_until_detached() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut parent = Mob::new(72, pig.clone(), Vec3::new(1.0, 80.0, 0.5), 0.0);
            parent.extra.mount = Some(71);
            let mut child = Mob::new(73, pig, parent.position, 0.0);
            child.extra.mount = Some(72);
            child.no_ai = true;
            child.age = 19;
            child.fire_ticks = 20;
            game.persist
                .off_level
                .insert(72, crate::game::persist::OffLevel::Mob(parent));
            game.mobs.push(child);
            #[cfg(feature = "state-digest")]
            {
                game.persist.uuids.insert(73, [0, 0, 0, 73]);
                game.state_dispatch = Some(Default::default());
            }
            game.tick_creature_entities().unwrap();
            let child = game.mob_object(73).unwrap();
            assert_eq!(child.age, 19);
            assert_eq!(child.fire_ticks, 20);
            #[cfg(feature = "state-digest")]
            assert!(game.state_dispatch.as_ref().unwrap().borrow().is_empty());
            game.mob_object_mut(73).unwrap().extra.mount = None;
            game.tick_creature_entities().unwrap();
            assert_eq!(game.mob_object(73).unwrap().age, 20);
            #[cfg(feature = "state-digest")]
            assert_eq!(
                game.state_dispatch.take().unwrap().into_inner(),
                [serde_json::json!({
                    "type": "minecraft:pig", "uuid": "00000000-0000-0000-0000-000000000049",
                    "passenger": false
                })]
            );
        });
    }
}

#[cfg(test)]
mod hoglin_routing_tests {
    use super::*;

    #[test]
    fn broadcast_keeps_source_player_connection() {
        for (seen_guest, tag, expected) in [
            (Some(12), None, Some(12)),
            (None, None, None),
            (Some(12), Some(Some(13)), Some(13)),
            (Some(12), Some(None), None),
        ] {
            let event = MobEvent::HoglinAttackTarget {
                mob: 9001,
                target: Who::Player,
                player: None,
            };
            let mut events = vec![match tag {
                Some(conn) => MobEvent::ForPlayer {
                    conn,
                    event: Box::new(event),
                },
                None => event,
            }];
            route_player_events(&mut events, 0, seen_guest, &[], &mut Vec::new(), 9000);
            assert!(matches!(events[0], MobEvent::HoglinAttackTarget {
                player, ..
            } if player == expected));
        }
    }

    #[test]
    fn piglin_anger_broadcast_keeps_source_player_connection() {
        for (seen_guest, tag, expected) in [
            (Some(12), None, Some(12)),
            (None, None, None),
            (Some(12), Some(Some(13)), Some(13)),
            (Some(12), Some(None), None),
        ] {
            let event = MobEvent::PiglinAngerTarget {
                mob: 9001,
                target: Who::Player,
                player: None,
            };
            let mut events = vec![match tag {
                Some(conn) => MobEvent::ForPlayer {
                    conn,
                    event: Box::new(event),
                },
                None => event,
            }];
            route_player_events(&mut events, 0, seen_guest, &[], &mut Vec::new(), 9000);
            assert!(matches!(events[0], MobEvent::PiglinAngerTarget {
                player, ..
            } if player == expected));
        }
    }
}

#[cfg(test)]
#[path = "alert_routing_tests.rs"]
mod alert_routing_tests;

#[cfg(test)]
mod weapon_guest_routing_tests {
    use super::*;

    /// A guest-targeted blow's `MaceHurtEnemyIfHit` and `PostPiercingAttack`
    /// run in that guest's turn, after the guest blow read the weapon (the
    /// post-piercing wear must not break a nearly spent Lunge spear first);
    /// mob-targeted ones stay in the normal batch.
    #[test]
    fn mace_and_post_piercing_follow_the_guests_blow() {
        let smash = |target: Who| MobEvent::MaceHurtEnemyIfHit {
            attacker: 9000,
            target,
            fall: 2.0,
            impact: [0.0, 64.0, 0.0],
            fall_velocity_y: -0.5,
            prev_impulse: None,
            prev_grace: 0,
        };
        let mut events = vec![
            smash(Who::Player),
            MobEvent::PostPiercingAttack {
                attacker: 9000,
                player_target: true,
            },
            smash(Who::Mob(7)),
            MobEvent::PostPiercingAttack {
                attacker: 9000,
                player_target: false,
            },
        ];
        let mut guests = Vec::new();
        route_player_events(&mut events, 0, Some(12), &[], &mut guests, 9000);
        assert_eq!(guests.len(), 2, "the guest-targeted pair routes out");
        assert!(matches!(
            guests[0].2,
            MobEvent::MaceHurtEnemyIfHit {
                target: Who::Player,
                ..
            }
        ));
        assert!(matches!(
            guests[1].2,
            MobEvent::PostPiercingAttack {
                player_target: true,
                ..
            }
        ));
        assert_eq!(events.len(), 2, "the mob-targeted pair stays put");
    }
}

#[cfg(test)]
#[path = "mob_tick_access_tests.rs"]
mod mob_tick_access_tests;

#[cfg(test)]
#[path = "callback_rows_tests.rs"]
mod callback_rows_tests;
