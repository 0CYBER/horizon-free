//! Resumable borrowed mob-tick region; the caller owns final restoration.
use super::*;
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
        let lazy_passengers = state.lazy_passengers;
        let mut mobs = state.mobs.take_owned_pass();
        let doses = state.doses;
        let mut snapshot = std::mem::take(state.snapshot);
        let mut events = std::mem::take(state.events);
        let mut dead = std::mem::take(state.dead);
        let mut corpses = std::mem::take(state.corpses);
        let mut died = std::mem::take(state.died);
        let mut ticked = std::mem::take(state.ticked);
        let mut guests = std::mem::take(state.guests);
        let mut spare = state.spare.take();
        let mut bindings = std::mem::take(state.bindings);
        let mut guest_ids = std::mem::take(state.guest_ids);
        let mut guest_events = std::mem::take(state.guest_events);
        let mut player_credit = std::mem::take(state.player_credit);
        let mut path_writes = std::mem::take(state.path_writes);
        let mut gone = std::mem::take(state.gone);
        let mut lent = state.lent;
        let laps = state.laps;
        let uuid = state.uuid;
        let level_id = state.level_id;
        let round = state.round;
        // Each mob's position updates in its tick, in order, filed and told before the next mob
        // is examined. The small record remains separate from `Mob` because teleports update
        // the same position field as ordinary movement.
        let section_scope = round
            .sections()
            .then(|| self.entity_section_scope())
            .flatten();
        let (section_table, live_section_observer) = if round.sections() {
            self.native_lifecycle
                .section_observer
                .begin(&mut self.native_lifecycle.entity_sections, section_scope)
        } else {
            (None, None)
        };
        let mut section_moves = section_table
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
        crate::mobs::living::section_writes::begin(section_table.is_some());
        let mut dispatch_panic = None;
        let mut pushes = std::mem::take(state.pushes);
        let original_len = snapshot.len();
        let mut keep = std::mem::take(&mut self.creatures.tick_keep);
        keep.clear();
        keep.resize(original_len, true);
        let mut grid = std::mem::take(&mut self.creatures.tick_grid);
        grid.rebuild(snapshot.iter().map(|s| s.bounds));
        // Snapshot slots stay stable even if a full-host listener removes an
        // earlier row or adds a new one. Only that rare boundary needs a map
        // from stable identities to the owning list's current positions.
        let mut positions: Option<horizon_client::fast_hash::FxHashMap<u32, usize>> = None;
        let mut index = std::mem::take(&mut self.creatures.tick_index);
        index.clear();
        index.reserve(original_len);
        let mut villager_slots = std::mem::take(&mut self.creatures.tick_villager_slots);
        villager_slots.clear();
        let mut village = horizon_client::mobs::village_index::VillageIndex::default();
        let mut solid_slots = std::mem::take(&mut self.creatures.tick_solid_slots);
        solid_slots.clear();
        let mut species_slots = std::mem::take(&mut self.creatures.tick_species_slots);
        species_slots.rebuild(&snapshot);
        for (i, s) in snapshot.iter().enumerate() {
            index.entry(s.id).or_insert(i as u32);
            if s.may_block_mobs() {
                solid_slots.push(i as u32);
            }
            if s.species == horizon_client::mobs::Species::Villager {
                villager_slots.push(i as u32);
            }
        }
        enum TickPause {
            Breathing(horizon_client::mobs::ai::BreathingPause, usize),
            Consumption(horizon_client::mobs::fox::Consumption),
        }
        let mut cursor = 0;
        let mut retained_through = 0;
        let mut resuming = false;
        let mut processed_writes = 0;
        // An invalid removed vehicle is retried once at this rider's own
        // eligible entity tick, never from the later global positioning pass.
        let mut retried_rider = None;
        let mut resume_from = 0;
        let mut resume_credit_expiring = false;
        let mut resume_was_on_fire = false;
        let mut resume_breathing: Option<(
            horizon_client::mobs::ai::BreathingPause,
            Option<horizon_client::breathing::Breath>,
        )> = None;
        let mut resume_sampled = None;
        let mut resume_guest = None;
        // The paused mob's selection: whether its player was pinned, and the
        // player a goal switched it to.
        let mut resume_pinned = false;
        let mut resume_selected = None;
        let mut pre_done_for: Option<u32> = None;
        // The template mobs that hear `general_entity_tick` (#20596): no part
        // subscribed resolves nothing, and a vanilla type never hears it.
        let mut template_ticks = super::template_tick::TemplateTicks::resolve();
        loop {
            let mut pause: Option<TickPause> = None;
            let mut retry_rider = None;
            let mut tick_pre_each: Option<(u32, Arc<horizon_client::mobs::MobType>)> = None;
            let mut tick_post_each: Option<(u32, Arc<horizon_client::mobs::MobType>)> = None;
            // A template mob that ticked, for its mod's own tick after it.
            let mut tick_template: Option<(u32, Arc<horizon_client::mobs::MobType>)> = None;
            // A mob's list is lifted while its world view is borrowed.  Once a
            // position write was captured, stop after this mob, restore the
            // list, and tell its writes while the live row is readable.
            let mut section_yield = false;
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
                    .is_some_and(|v| index.contains_key(&v) || self.passenger_object_present(v))
            };
            vehicles.refresh(
                [self.boats.stamp(), self.carts.stamp()],
                (self.boats.iter().map(|b| (b.id, b.bounds())))
                    .chain(self.carts.iter().map(|c| (c.id, c.bounds()))),
                rides,
            );
            self.vehicle_boxes = vehicles;
            // Every mob of the pass has ticked (or none was ever there): the loan
            // below would be built for no mob, so an empty level skips it.
            if cursor < original_len {
                let ticking = self.entity_ticking_area();
                let listed = self.entity_tick_list_area();
                let players = self.level_players();
                let nearest = super::super::natural_spawning::NearestPlayers::new(&players);
                // All but the snapshot is the same for every mob of the tick, so
                // build it once: the player view and the teams scan every UUID.
                let mut base = self.mob_world_base(&[]);
                // Install the shared observer only on the per-mob view below; keeping the
                // reusable base empty lets its reference fields remain copyable between rows.
                base.section_writer = None;
                base.passenger_objects = passenger_objects;
                let mut level = horizon_client::health::DamageLevel::lent(
                    &self.world,
                    self.pack.assets.registry,
                    &mut lent,
                    Some(world_items!(self)),
                    Some(&self.pack.block_registries),
                    &self.damage_hooks,
                )
                .with_attributes(&self.motion.attributes)
                .with_epoch(self.native_lifecycle.epoch())
                .with_entity_attachments(&self.entity_attachments);
                let path_changes = horizon_client::mobs::collision_changes(&base, &path_writes);
                // Vanilla's goals and sensors scan every player of the level
                // (`mobs/level_players.rs`): with two players or more, each
                // mob's tick sees all their views, built once for the pass. A
                // target-change listener may redirect a mob to any real player
                // in this level, so it gets them too. The views are immutable
                // for the pass, so changing selection never invalidates a view
                // a goal already borrowed.
                let selection = {
                    use horizon_client::mobs::player_selection::{PlayerSelection, TickPlayer};
                    let listened =
                        mod_api::__private::listened(mod_api::HookId::LivingChangeTarget);
                    let mut players = Vec::new();
                    if let (Some(view), Some((_, entity_id))) = (&base.player, base.player_identity)
                    {
                        players.push(TickPlayer {
                            entity_id,
                            connection: None,
                            view: view.clone(),
                        });
                    }
                    if listened || !guests.is_empty() {
                        for (conn, view) in guests.iter() {
                            if let Some((_, entity_id)) = self.guest_identity(*conn) {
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
                };
                laps.lap("creature_prepare");
                let mut cached_difficulty: Option<((i32, i32), spawning::LocalDifficulty)> = None;
                // The moon brightness of each biome sampled this tick: the
                // environment sample depends only on the biome, the clocks and
                // the weather, not on where in a chunk the mob is.
                let mut cached_moon: Vec<(u16, Option<f32>)> = Vec::new();
                // The clock every difficulty of this borrow of the level reads.
                let overworld_clock = self.named_clock_time("minecraft:overworld");
                while cursor < original_len {
                    let slot = cursor;
                    horizon_client::mobs::load_ahead(&mobs, &snapshot, slot);
                    let i = match &positions {
                        None => slot,
                        Some(positions) => {
                            let Some(&i) = positions.get(&snapshot[slot].id) else {
                                keep[slot] = false;
                                // The body left the world at a boundary, so its
                                // kill credit leaves with it instead of leaking.
                                player_credit.remove(&snapshot[slot].id);
                                village.mark(slot, &snapshot[slot], &snapshot[slot]);
                                snapshot[slot].alive = false;
                                // The row's mob left the list at a boundary: the
                                // tick view must answer a removed handle with nothing.
                                snapshot[slot].removed = true;
                                resuming = false;
                                resume_breathing = None;
                                resume_sampled = None;
                                cursor += 1;
                                continue;
                            };
                            i
                        }
                    };
                    // A cloud that joined before this mob doses it now, at its place in the join
                    // order (`potions/cloud_tick.rs`): `i` is that place, and `index` the mobs'
                    // snapshot slots. A resumed turn was dosed before its pause; the mobs after
                    // it find theirs through the rebuilt list.
                    if !resuming {
                        // A panic in a dose's callback (an instant damage's hooks, a mod's
                        // notice) unwinds the pass like one in a mob's turn.
                        let dosed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            self.run_cloud_doses(
                                doses,
                                &mut level,
                                i,
                                &mut mobs,
                                &index,
                                &keep,
                                (&mut snapshot, &mut grid),
                                &mut player_credit,
                                &mut dead,
                                &mut died,
                            );
                        }));
                        if let Err(payload) = dosed {
                            dispatch_panic = Some(payload);
                            break;
                        }
                    }
                    let m = &mut mobs[i];
                    let retried = retried_rider.take() == Some(m.id);
                    if blocked.contains(&m.id) {
                        cursor += 1;
                        resuming = false;
                        resume_breathing = None;
                        continue;
                    }
                    if m.removed && !resuming {
                        keep[slot] = false;
                        // Removed before its tick (frog `RemoveKilled`, bucket
                        // capture, conversion): any kill already consumed its
                        // credit in `mob_died`, and no later path would clear it.
                        player_credit.remove(&m.id);
                        village.mark(slot, &snapshot[slot], &snapshot[slot]);
                        snapshot[slot].alive = false;
                        // `removed` is the view's authoritative gone: a dead body
                        // that is still in the level keeps resolving (arismoko/horizon#795).
                        snapshot[slot].removed = true;
                        cursor += 1;
                        continue;
                    }
                    let (bx, bz) = (m.position.x.floor() as i32, m.position.z.floor() as i32);
                    let each_mob = round.each(&m.kind.id);
                    if each_mob
                        && !resuming
                        && !retried
                        && pre_done_for != Some(m.id)
                        && !round.canceled(m.id)
                        && !lazy_passengers.contains(&m.id)
                        && base.world.loaded(bx, bz)
                        && ticking(bx, bz)
                    {
                        tick_pre_each = Some((m.id, m.kind.clone()));
                        break;
                    }
                    let post_each = each_mob.then(|| (m.id, m.kind.clone()));
                    if !resuming
                        && !retried
                        && !lazy_passengers.contains(&m.id)
                        && m.species() == horizon_client::mobs::Species::Mannequin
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
                            keep[slot] = true;
                            cursor += 1;
                            continue;
                        }
                        if round.canceled(m.id) {
                            m.despawn = mod_api::Despawn::default();
                            cursor += 1;
                            continue;
                        }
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
                            || base.player.as_ref().is_some_and(|p| {
                                p.alive && !p.spectator && near_player(p.position)
                            });
                        let clear_of_mobs = !pushes.has_for(m.id)
                            && !grid.any_in(bounds, snapshot.len(), |idx| {
                                let o = &snapshot[idx as usize];
                                o.id != m.id && o.alive && o.pushable && o.bounds.intersects(bounds)
                            });
                        if !player_near
                            && clear_of_mobs
                            && m.is_static_mannequin()
                            // A type that hears `general_entity_tick` takes the full tick, which
                            // tells it once per tick as `Entity.tick` would.
                            && !template_ticks.hears(&m.kind)
                            && m.position.y >= f64::from(base.world.bottom_y() - 64)
                        {
                            m.despawn = mod_api::Despawn::default();
                            super::super::inventory_tick::equipment_inventory_tick(
                                &self.world,
                                self.res.facts(),
                                level_id,
                                &mut m.extra.equipment,
                            );
                            if horizon_client::mobs::ai::tick_static_mannequin(
                                m,
                                base.world.revision,
                                base.world.bottom_y(),
                            ) {
                                #[cfg(feature = "state-digest")]
                                self.trace_dispatch(m, m.extra.mount.is_some());
                                ticked.insert(m.id);
                                cursor += 1;
                                continue;
                            }
                        }
                    }
                    // A fresh mob takes its pin from `player_for` below (or
                    // none, with no guests); only a resumed tick keeps the
                    // paused one's.
                    let mut pinned = resuming && resume_pinned;
                    let seen_guest = if resuming {
                        resume_guest
                    } else if guests.is_empty() && bindings.is_empty() {
                        None
                    } else {
                        let bound = bindings.get(&m.id).copied();
                        let conn;
                        (conn, pinned) = super::super::lan_mobs::player_for(
                            m,
                            base.player.as_ref(),
                            &guests,
                            bound,
                        );
                        match conn {
                            Some(conn) => {
                                bindings.insert(m.id, conn);
                            }
                            None => {
                                bindings.remove(&m.id);
                            }
                        }
                        conn
                    };
                    if !resuming && !base.world.loaded(bx, bz) {
                        keep[slot] = !m.hostile() || m.persistent;
                        cursor += 1;
                        continue;
                    }
                    let nearest_player = nearest
                        .nearest(m.position.x, m.position.y, m.position.z)
                        .map(|p| p.position);
                    // ServerLevel's EntityTickList contains only the mobs of chunks whose
                    // loading status is entity ticking
                    // (PersistentEntitySectionManager.startTicking/stopTicking).
                    // Keep this guard before both checkDespawn and its native event (#16749).
                    if !resuming && !listed(bx, bz) {
                        keep[slot] = true;
                        cursor += 1;
                        continue;
                    }
                    // `ServerLevel.tickPassenger`: a mounted mob whose vehicle
                    // chain does not tick this tick is not ticked on its own,
                    // even in a ticking chunk of its own.
                    if !resuming && lazy_passengers.contains(&m.id) {
                        keep[slot] = true;
                        cursor += 1;
                        continue;
                    }
                    // `MobDespawnEvent`, before `checkDespawn`'s own draws; one branch
                    // with no listener. Cleared below: the tick may not reach the check.
                    // The wither overrides `checkDespawn` without `super`, so the
                    // event, patched into `Mob.checkDespawn`, never fires for it;
                    // a mannequin is no `Mob` and never checks despawning.
                    if !resuming
                        && !retried
                        && mod_api::__private::listened(mod_api::HookId::MobDespawn)
                        && !matches!(
                            m.species(),
                            horizon_client::mobs::Species::Wither
                                | horizon_client::mobs::Species::Mannequin
                        )
                        && let Some(epoch) = self.native_lifecycle.epoch()
                    {
                        let (id, kind, at) = (
                            m.id,
                            std::sync::Arc::clone(&m.kind),
                            [m.position.x, m.position.y, m.position.z],
                        );
                        let mut result = mod_api::Despawn::default();
                        let outcome =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                // The handle resolves through the tick's own view:
                                // the game has lent its mob list to this pass (arismoko/horizon#795).
                                let world = MobWorld {
                                    others: snapshot.as_slice(),
                                    others_grid: Some(&grid),
                                    others_index: Some(&index),
                                    others_villagers: Some(&villager_slots),
                                    village: Some(&village),
                                    species_slots: Some(&species_slots),
                                    others_solid: Some(&solid_slots),
                                    live_mobs: None,
                                    ..base.clone()
                                };
                                self.native_mob_despawn_in_tick(
                                    m,
                                    &world,
                                    self.dim.id(),
                                    mod_api::MobRef::new(mod_api::EntityRef::new(epoch, id)),
                                    &kind.id,
                                    at,
                                    &mut result,
                                );
                            }));
                        m.despawn = result;
                        if let Err(payload) = outcome {
                            m.despawn = mod_api::Despawn::default();
                            dispatch_panic = Some(payload);
                            break;
                        }
                    }
                    let controlling_player_movement = horizon_client::mobs::equine::controlled(m)
                        .then(|| {
                            base.player
                                .as_ref()
                                .filter(|p| p.riding_vehicle == Some(m.id))
                                .map(|p| p.velocity)
                                .or_else(|| {
                                    guests
                                        .iter()
                                        .find(|(_, p)| p.riding_vehicle == Some(m.id))
                                        .map(|(_, p)| p.velocity)
                                })
                        })
                        .flatten();
                    // A mod canceled its tick: it stays as it is.
                    if !resuming && round.canceled(m.id) {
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
                        retry_rider = Some(m.id);
                        break;
                    }
                    // In the tick list but past the simulation distance: `ServerLevel.tick`
                    // runs `checkDespawn`, then `inEntityTickingRange` skips the tick (#20587).
                    // It reads no local difficulty, only whether the world is peaceful.
                    if !resuming && !ticking(bx, bz) {
                        // The next ticking mob samples its chunk again, as after
                        // any change of chunk.
                        cached_difficulty = None;
                        let peaceful = self.world.health_rules.difficulty
                            == horizon_world::food::Difficulty::Peaceful;
                        if horizon_client::mobs::ai::despawn_check(
                            m,
                            &base,
                            nearest_player,
                            peaceful,
                        ) {
                            keep[slot] = true;
                        } else {
                            keep[slot] = false;
                            died.remove(&m.id);
                            player_credit.remove(&m.id);
                            village.mark(slot, &snapshot[slot], &snapshot[slot]);
                            snapshot[slot].alive = false;
                            snapshot[slot].removed = true;
                        }
                        m.despawn = mod_api::Despawn::default();
                        cursor += 1;
                        continue;
                    }
                    // getCurrentDifficultyAt(blockPosition()): the mob's own chunk,
                    // not the local player's (a server thread has no player).
                    let chunk_key = (bx >> 4, bz >> 4);
                    let difficulty = match cached_difficulty {
                        Some((key, difficulty)) if key == chunk_key => difficulty,
                        _ => {
                            let at = [m.position.x, m.position.y, m.position.z];
                            let by = m.position.y.floor() as i32;
                            let biome = self
                                .world
                                .chunks
                                .get(&chunk_key)
                                .map(|chunk| chunk.biome(bx, by, bz));
                            let moon = match biome {
                                Some(biome) => {
                                    match cached_moon.iter().find(|(id, _)| *id == biome) {
                                        Some((_, moon)) => *moon,
                                        None => {
                                            let moon =
                                                self.moon_brightness_at(&self.world, self.dim, at);
                                            cached_moon.push((biome, moon));
                                            moon
                                        }
                                    }
                                }
                                None => None,
                            };
                            let difficulty = super::local_difficulty_in(
                                &self.world,
                                self.dimension_type(),
                                at,
                                overworld_clock,
                                moon,
                            );
                            cached_difficulty = Some((chunk_key, difficulty));
                            difficulty
                        }
                    };
                    horizon_client::mobs::apply_mob_pushes(m, &mut pushes);
                    if !resuming && let Some((id, _)) = mobs[i].last_hurt_mob {
                        // LivingEntity.baseTick: lastHurtMob is a live object,
                        // not the selected opponent or the last damage source.
                        // Check the live mob list rather than the tick-start
                        // snapshot so a target killed earlier in this pass is
                        // forgotten before this attacker's goal tick.
                        let alive = if let Some(target_i) = match &positions {
                            Some(pos) => pos.get(&id).copied(),
                            None => index.get(&id).map(|&slot| slot as usize),
                        } {
                            let kept = index.get(&id).is_none_or(|&slot| keep[slot as usize]);
                            kept && mobs[target_i].alive() && !mobs[target_i].removed
                        } else if index.contains_key(&id) {
                            false
                        } else {
                            self.hurt_target_alive(id)
                        };
                        if !alive {
                            mobs[i].last_hurt_mob = None;
                        }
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
                    let from = if resuming { resume_from } else { events.len() };
                    // The guest's view is lent to the mob for its tick, not copied:
                    // the tick only reads it (`&MobWorld`), and it goes back to the
                    // guest's slot straight after. Its identity is captured with
                    // it, once: the player a goal resolves is the one the tick
                    // sees — a guest on a server, the game's own otherwise (arismoko/horizon#1077).
                    let lent = seen_guest.and_then(|conn| guests.iter().position(|g| g.0 == conn));
                    let active_player = match (seen_guest, lent) {
                        (None, _) => base.player.take(),
                        (Some(_), Some(k)) => spare
                            .take()
                            .map(|stand_in| std::mem::replace(&mut guests[k].1, stand_in)),
                        (Some(_), None) => None,
                    };
                    if let (Some(conn), Some(view)) = (seen_guest, &active_player) {
                        m.ai.guest_identity = Some((conn, view.uuid));
                    }
                    let active_identity = match seen_guest {
                        None => base.player_identity,
                        Some(conn) => self.guest_identity(conn),
                    };
                    // The pass's views of every player, starting with this mob's
                    // own; a resumed tick keeps the player a goal switched it to.
                    // The pass builds them whenever the level holds two players
                    // or more, which also carries a mob leashed to a mob holder:
                    // its holder's known movement is the holder's rider's, who
                    // need not be the player this tick lent.
                    let tick_selection = match (&selection, active_identity) {
                        (Some(selection), Some((_, entity_id)))
                            if selection.reset(entity_id, pinned) =>
                        {
                            if resuming && let Some(id) = resume_selected.take() {
                                selection.select(id);
                            }
                            Some(selection)
                        }
                        _ => None,
                    };

                    let mut w = MobWorld {
                        others: &snapshot,
                        others_grid: Some(&grid),
                        others_index: Some(&index),
                        others_villagers: Some(&villager_slots),
                        village: Some(&village),
                        species_slots: Some(&species_slots),
                        others_solid: Some(&solid_slots),
                        difficulty,
                        nearest_player,
                        player: active_player,
                        player_identity: active_identity,
                        player_selection: tick_selection,
                        teams: std::sync::Arc::clone(&base.teams),
                        section_writer: None,
                        dragons: base.dragons.clone(),
                        ..base
                    };
                    w.section_writer = live_section_observer.clone();
                    w.controlling_player_movement = controlling_player_movement;
                    if resuming {
                        // Only writes made during the pause are new to this mob.
                        let writes = &path_writes[processed_writes..];
                        let changes = horizon_client::mobs::collision_changes(&w, writes);
                        horizon_client::mobs::blocks_changed(m, &w, &changes);
                    } else {
                        horizon_client::mobs::blocks_changed(m, &w, &path_changes);
                    }
                    let credit_expiring = if resuming {
                        resume_credit_expiring
                    } else {
                        m.ai.last_hurt_by_player == 1
                    };
                    #[cfg(feature = "state-digest")]
                    if !resuming {
                        self.trace_dispatch(m, m.extra.mount.is_some());
                    }
                    ticked.insert(m.id);
                    // `horizon-report`'s cost by mob type (tick_profile.rs).
                    let pos = mobs[i].position;
                    let sampled = if resuming {
                        horizon_threads::work::set_chunk(
                            horizon_core::jmath::floor_i32(pos.x) >> 4,
                            horizon_core::jmath::floor_i32(pos.z) >> 4,
                        );
                        horizon_threads::work::set_entity(horizon_threads::work::entity_id(
                            &mobs[i].kind.id,
                        ));
                        resume_sampled.take()
                    } else {
                        super::super::tick_profile::start_mob(&mobs[i].kind, pos)
                    };
                    let run_tick = || {
                        if resuming {
                            resuming = false;
                            if let Some((breathing, answer)) = resume_breathing.take() {
                                horizon_client::mobs::riders::resume_after_breathing(
                                    &mut mobs,
                                    i,
                                    &w,
                                    &mut level,
                                    breathing,
                                    answer,
                                    &mut events,
                                )
                            } else {
                                horizon_client::mobs::ai::TickProgress::Complete(
                                    horizon_client::mobs::riders::resume_after_consumption(
                                        &mut mobs,
                                        i,
                                        &w,
                                        &mut level,
                                        resume_was_on_fire,
                                        &mut events,
                                    ),
                                )
                            }
                        } else {
                            horizon_client::mobs::riders::tick_until_consumption(
                                &mut mobs,
                                i,
                                &w,
                                &mut level,
                                &mut events,
                            )
                        }
                    };
                    let progress =
                        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run_tick)) {
                            Ok(progress) => progress,
                            Err(payload) => {
                                mobs[i].despawn = mod_api::Despawn::default();
                                if seen_guest.is_none() {
                                    base.player = w.player;
                                } else if let Some(k) = lent {
                                    spare =
                                        w.player.map(|v| std::mem::replace(&mut guests[k].1, v));
                                }
                                horizon_client::mobs::take_mob_pushes(
                                    &mut events,
                                    from,
                                    &mut pushes,
                                );
                                route_player_events(
                                    &mut events,
                                    from,
                                    seen_guest,
                                    &guest_ids,
                                    &mut guest_events,
                                    mobs[i].id,
                                );
                                dispatch_panic = Some(payload);
                                horizon_threads::work::clear_work();
                                break;
                            }
                        };
                    let kept = match progress {
                        horizon_client::mobs::ai::TickProgress::Complete(kept) => kept,
                        horizon_client::mobs::ai::TickProgress::Breathing(breathing) => {
                            // Return every player loan before ending the world borrow.
                            if seen_guest.is_none() {
                                base.player = w.player;
                            } else if let Some(k) = lent
                                && let Some(player) = w.player
                            {
                                guests[k].1 = player;
                            }
                            resume_from = from;
                            resume_credit_expiring = credit_expiring;
                            resume_sampled = sampled;
                            resume_guest = seen_guest;
                            resume_pinned = pinned;
                            resume_selected = tick_selection
                                .filter(|s| s.has_switched())
                                .and_then(|s| s.selected())
                                .map(|p| p.entity_id);
                            pause = Some(TickPause::Breathing(breathing, i));
                            horizon_threads::work::clear_work();
                            break;
                        }
                        horizon_client::mobs::ai::TickProgress::Consumption {
                            decision,
                            was_on_fire,
                        } => {
                            // Return every player loan before ending the world borrow.
                            if seen_guest.is_none() {
                                base.player = w.player;
                            } else if let Some(k) = lent
                                && let Some(player) = w.player
                            {
                                guests[k].1 = player;
                            }
                            resume_from = from;
                            resume_credit_expiring = credit_expiring;
                            resume_was_on_fire = was_on_fire;
                            resume_sampled = sampled;
                            resume_guest = seen_guest;
                            resume_pinned = pinned;
                            resume_selected = tick_selection
                                .filter(|s| s.has_switched())
                                .and_then(|s| s.selected())
                                .map(|p| p.entity_id);
                            pause = Some(TickPause::Consumption(decision));
                            horizon_threads::work::clear_work();
                            break;
                        }
                    };
                    super::super::tick_profile::end_mob(level_id, sampled);
                    let m = &mut mobs[i];
                    // Its `xo` (`previous`) is where its tick began, unless a teleport in the
                    // tick (`snapTo`) moved it along: that teleport, then where the tick left
                    // it, are two position updates (`EntityInLevelCallback.onMove` for each).
                    if round.sections() {
                        let captured = crate::mobs::living::section_writes::drain_for(
                            m.id,
                            &mut section_moves,
                        );
                        if kept && !m.removed {
                            let changed = captured != 0 || m.previous != m.position;
                            if changed && captured == 0 {
                                // A position changed before the lifted tick (or a raw test fixture)
                                // still has the old filed section as its first write.
                                section_moves.push(
                                    crate::mobs::living::section_writes::PositionWrite::baseline(
                                        m.id, m.join, m.previous,
                                    ),
                                );
                            }
                            if changed && captured == 0 {
                                section_moves.push(
                                    crate::mobs::living::section_writes::PositionWrite::captured(
                                        m.id, m.join, m.previous, m.position,
                                    ),
                                );
                                section_yield = true;
                            }
                        }
                    }
                    if let Some(selection) = tick_selection
                        && selection.has_switched()
                        && let Some(player) = selection.selected()
                    {
                        if let Some(conn) = player.connection {
                            bindings.insert(m.id, conn);
                        } else {
                            bindings.remove(&m.id);
                        }
                    }
                    m.despawn = mod_api::Despawn::default();
                    if credit_expiring && m.ai.last_hurt_by_player == 0 {
                        player_credit.remove(&m.id);
                    }
                    if seen_guest.is_none() {
                        base.player = w.player;
                    } else if let Some(k) = lent {
                        spare = w.player.map(|v| std::mem::replace(&mut guests[k].1, v));
                    }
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
                        corpses.push(m.clone());
                    }
                    horizon_client::mobs::take_mob_pushes(&mut events, from, &mut pushes);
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
                        gone.push((m.id, m.position, width, height, split));
                    }
                    route_player_events(
                        &mut events,
                        from,
                        seen_guest,
                        &guest_ids,
                        &mut guest_events,
                        m.id,
                    );
                    // Killed during its own tick (drowning, burning, falling...).
                    let died_now = !m.alive() && !m.removed && died.insert(m.id);
                    if died_now {
                        dead.push(m.clone());
                    }
                    if !kept {
                        died.remove(&m.id);
                        if !died_now {
                            player_credit.remove(&m.id);
                        }
                    }
                    keep[slot] = kept;
                    // `Entity.tick` overridden: the template's tick ran, the mod's
                    // follows it, with the list back in the game, before the Post.
                    // A mob its own tick removed hears none.
                    if kept && !m.removed && template_ticks.hears(&m.kind) {
                        tick_template = Some((m.id, m.kind.clone()));
                    }
                    // ServerLevel ticks entities one after another: the ones
                    // after this mob see it as it is now.
                    let fresh = seen(m, uuid, world_items!(self));
                    village.mark(slot, &snapshot[slot], &fresh);
                    let reclassified = snapshot[slot].species != fresh.species;
                    snapshot[slot] = fresh;
                    if reclassified {
                        species_slots.rebuild(&snapshot);
                    }
                    snapshot[slot].alive &= kept;
                    snapshot[slot].removed |= !kept;
                    grid.update(slot, snapshot[slot].bounds);
                    horizon_client::mobs::apply_brain_events(
                        &mut mobs,
                        &mut level,
                        &mut events,
                        from,
                    );
                    cursor += 1;
                    if let Some(post) = post_each {
                        tick_post_each = Some(post);
                        break;
                    }
                    if tick_template.is_some() {
                        break;
                    }
                    if section_yield {
                        break;
                    }
                }
            }
            if pause.is_none()
                && retry_rider.is_none()
                && !section_yield
                && tick_pre_each.is_none()
                && tick_post_each.is_none()
                && tick_template.is_none()
            {
                break;
            }
            // No MobWorld, DamageLevel or navigation loan crosses this boundary.
            // The callback sees the real owning rows and level RNG/attachments,
            // and its writes are the state the continuation will resume from.
            lent.give_back(&mut self.world);
            // Earlier mobs' pushes become visible before a real pause callback
            // can read or replace another actor's velocity. A section-only
            // yield must not change the normal end-of-pass push ordering.
            if (pause.is_some() || retry_rider.is_some()) && !pushes.is_empty() {
                pushes.apply_indexed(
                    &mut mobs,
                    |id| match &positions {
                        Some(current) => current.get(&id).copied(),
                        None => index.get(&id).map(|&slot| slot as usize),
                    },
                    |m| snapshot[index[&m.id] as usize].velocity = m.velocity,
                );
            }
            // Only completed slots can have left since the previous yield.
            let compact = keep[retained_through..cursor].contains(&false);
            retained_through = cursor;
            if compact {
                mobs.retain(|m| {
                    let kept = index
                        .get(&m.id)
                        .and_then(|&slot| keep.get(slot as usize))
                        .copied()
                        .unwrap_or(true);
                    if !kept {
                        let reason = if m.alive() {
                            mod_api::LeaveReason::Discarded
                        } else {
                            mod_api::LeaveReason::Killed
                        };
                        self.note_leave(m.id, reason, None);
                    }
                    kept
                });
            }
            let stable_slots = !compact && self.mobs.is_empty();
            self.mobs
                .restore(mobs, horizon_client::join_seq::RestoreOrder::SpawnsFirst);
            let before_callback = self.mobs.stamp();
            std::mem::swap(&mut self.last_hurt_by_player, &mut player_credit);
            std::mem::swap(&mut self.died, &mut died);
            std::mem::swap(&mut self.creatures.ticked, &mut ticked);
            if let Some(host) = self.lan.as_mut() {
                std::mem::swap(&mut host.mob_players, &mut bindings);
            }
            let callback_panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if section_yield && let Some(sections) = section_table.as_ref() {
                    self.entity_sections_ticked_live(
                        &mut sections
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                        &mut section_moves,
                    );
                }
                if let Some(id) = retry_rider {
                    self.dismount_mob(id);
                } else if let Some(tick_pause) = pause.as_ref() {
                    match tick_pause {
                        TickPause::Breathing(breathing, i) => {
                            let actor = if stable_slots {
                                Some(*i)
                            } else {
                                self.mobs.iter().position(|m| m.id == breathing.mob)
                            };
                            let answer = actor.and_then(|i| {
                                self.fire_mob_breathing(i, breathing.mob, breathing.decision.step)
                            });
                            resume_breathing = Some((*breathing, answer));
                        }
                        TickPause::Consumption(decision) => {
                            self.apply_fox_consumption(decision);
                        }
                    }
                } else if let Some((id, kind)) = tick_pre_each.take() {
                    let mut canceled = false;
                    self.native_entity_tick_pre(self.dim.id(), id, &kind.id, &mut canceled);
                    if canceled {
                        round.cancel(id);
                    } else {
                        pre_done_for = Some(id);
                        if mod_api::__private::listened(mod_api::HookId::CanContinueSleeping)
                            && let Some(idx) = self.mobs.iter().position(|m| m.id == id)
                        {
                            self.sync_sleeping_mob(idx);
                        }
                    }
                } else {
                    if let Some((id, kind)) = tick_template.take() {
                        self.tick_template_mob(id, &kind.id);
                    }
                    if let Some((id, kind)) = tick_post_each.take() {
                        self.native_entity_tick_post(self.dim.id(), id, &kind.id);
                    }
                }
            }))
            .err();
            if retry_rider.is_some() {
                blocked = std::borrow::Cow::Owned(self.mobs_below_off_level());
            }
            let unchanged = stable_slots && self.mobs.stamp() == before_callback;
            mobs = self.mobs.lift();
            std::mem::swap(&mut self.last_hurt_by_player, &mut player_credit);
            std::mem::swap(&mut self.died, &mut died);
            std::mem::swap(&mut self.creatures.ticked, &mut ticked);
            if let Some(host) = self.lan.as_mut() {
                std::mem::swap(&mut host.mob_players, &mut bindings);
            }
            if callback_panic.is_some() {
                lent = horizon_client::health::LentLevel::take(&mut self.world);
                dispatch_panic = callback_panic;
                break;
            }
            guests = self.lan_guest_views();
            guest_ids = self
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
            spare = guests.first().map(|g| g.1.clone());
            processed_writes = path_writes.len();
            if let Some(writes) = self.world.path_writes.as_mut() {
                path_writes.append(writes);
            }
            lent = horizon_client::health::LentLevel::take(&mut self.world);
            resuming = pause.is_some() && retry_rider.is_none() && !section_yield;
            retried_rider = retry_rider;
            // A passive breathing listener changes no rows. The paused mob
            // itself has advanced through the first half of baseTick; refresh
            // just its view. Any untracked mutable loan invalidates the stamp.
            if unchanged && let Some(TickPause::Breathing(_, i)) = pause {
                let fresh = seen(&mobs[i], uuid, world_items!(self));
                village.mark(cursor, &snapshot[cursor], &fresh);
                grid.update(cursor, fresh.bounds);
                snapshot[cursor] = fresh;
                continue;
            }
            let current: horizon_client::fast_hash::FxHashMap<u32, usize> =
                mobs.iter().enumerate().map(|(i, m)| (m.id, i)).collect();
            for (slot, s) in snapshot.iter_mut().enumerate() {
                if let Some(&i) = current.get(&s.id) {
                    *s = seen(&mobs[i], uuid, world_items!(self));
                    s.alive &= keep.get(slot).copied().unwrap_or(true);
                    s.removed |= !keep.get(slot).copied().unwrap_or(true);
                } else {
                    s.alive = false;
                    s.removed = true;
                }
            }
            for m in &mobs {
                if let std::collections::hash_map::Entry::Vacant(entry) = index.entry(m.id) {
                    let slot = snapshot.len();
                    entry.insert(slot as u32);
                    snapshot.push(seen(m, uuid, world_items!(self)));
                }
            }
            villager_slots.clear();
            village = horizon_client::mobs::village_index::VillageIndex::default();
            species_slots.rebuild(&snapshot);
            solid_slots.clear();
            for (slot, s) in snapshot.iter().enumerate() {
                if s.species == Species::Villager {
                    villager_slots.push(slot as u32);
                }
                if s.may_block_mobs() {
                    solid_slots.push(slot as u32);
                }
            }
            grid.rebuild(snapshot.iter().map(|s| s.bounds));
            positions = Some(current);
        }
        laps.lap("creature_loop");
        if dispatch_panic.is_none() {
            // A mob dropped from the list leaves the level: `KILLED` when it
            // died, else `DISCARDED` as `Entity.discard`.
            for mob in &mobs {
                let kept = index
                    .get(&mob.id)
                    .and_then(|&slot| keep.get(slot as usize))
                    .copied()
                    .unwrap_or(true);
                if !kept {
                    let reason = if mob.alive() {
                        mod_api::LeaveReason::Discarded
                    } else {
                        mod_api::LeaveReason::Killed
                    };
                    self.note_leave(mob.id, reason, None);
                }
            }
            if !self.persist.off_level.is_empty() {
                let mounted: std::collections::HashSet<_> = mobs
                    .iter()
                    .chain(self.mob_objects())
                    .filter_map(|passenger| passenger.extra.mount)
                    .collect();
                for mob in &mobs {
                    let kept = index
                        .get(&mob.id)
                        .and_then(|&slot| keep.get(slot as usize))
                        .copied()
                        .unwrap_or(true);
                    if !kept && mounted.contains(&mob.id) {
                        let mut removed = mob.clone();
                        removed.removed = true;
                        self.persist
                            .off_level
                            .insert(mob.id, crate::game::persist::OffLevel::Mob(removed));
                    }
                }
            }
            if positions.is_none() {
                let mut flags = keep.iter().copied();
                mobs.retain(|_| flags.next().unwrap_or(true));
            } else {
                mobs.retain(|m| {
                    index
                        .get(&m.id)
                        .and_then(|&slot| keep.get(slot as usize))
                        .copied()
                        .unwrap_or(true)
                });
            }
            for m in &mut mobs {
                horizon_client::mobs::apply_mob_pushes(m, &mut pushes);
            }
        }
        crate::mobs::living::section_writes::finish();
        drop(live_section_observer);
        // Keep the reusable write storage for the next pass; the live-row callback has already
        // consumed every record that belonged to this family tick.
        section_moves.clear();
        if let Some(table) = section_table {
            let mut sections = table
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sections.ticked = section_moves;
            std::mem::swap(&mut self.native_lifecycle.entity_sections, &mut sections);
        } else {
            self.native_lifecycle.entity_sections.ticked = section_moves;
        }
        self.creatures.tick_keep = keep;
        self.creatures.tick_grid = grid;
        self.creatures.tick_index = index;
        self.creatures.tick_villager_slots = villager_slots;
        self.creatures.tick_solid_slots = solid_slots;
        self.creatures.tick_species_slots = species_slots;
        *state.pushes = pushes;
        *state.mobs = mobs;
        *state.snapshot = snapshot;
        *state.events = events;
        *state.dead = dead;
        *state.corpses = corpses;
        *state.died = died;
        *state.ticked = ticked;
        *state.guests = guests;
        *state.spare = spare;
        *state.bindings = bindings;
        *state.guest_ids = guest_ids;
        *state.guest_events = guest_events;
        *state.player_credit = player_credit;
        *state.path_writes = path_writes;
        *state.gone = gone;
        (lent, dispatch_panic)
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
