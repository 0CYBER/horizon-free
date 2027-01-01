//! Restore the guest's first body without borrowing another player's RNG.
use super::*;
use horizon_client::{
    lan::guest::Guest,
    motion::{MotionResources, PlayerMotion},
};
use horizon_core::{geometry::Vec3, random::RandomSource};

pub(super) fn initialize(resources: &MotionResources, guest: &mut Guest) -> bool {
    let p = Vec3::new(guest.position[0], guest.position[1], guest.position[2]);
    let Ok(motion) = PlayerMotion::new(resources, p) else {
        return false;
    };
    guest.motion = Some(Box::new(motion));
    let entity_id = guest.entity_id as u32;
    let accepted_hit = guest.carried_hit.take();
    if let Some(motion) = guest.motion.as_mut() {
        motion.health.accepted_hit = accepted_hit;
        motion.random = horizon_client::mobs::entity_random(entity_id, p);
    }
    // The first body after joining burns, breathes and falls on as saved.
    let g = &mut *guest;
    if let Some(saved) = g.loaded_body.take()
        && let Some(m) = g.motion.as_mut()
    {
        saved.apply(m);
        let _ = m.set_walking_speed_base(g.abilities.walking_speed);
        // LivingEntity.readAdditionalSaveData: the saved attributes.
        let _ = m.apply_saved_attributes(g.saved.as_ref().and_then(|t| t.get("attributes")));
        // Player.readAdditionalSaveData: a loaded player with a zero XpSeed
        // draws one from its own Entity.random.
        if g.xp_seed == 0 {
            g.xp_seed = m.random.next_int();
        }
    }
    // ServerPlayer.restoreFrom: a body that follows another takes its
    // attributes (a scale of 0.1 stays 0.1 after a respawn or a trip
    // to another level).
    let g = &mut *guest;
    if let Some(carried) = g.carried_attributes.take()
        && let Some(m) = g.motion.as_mut()
    {
        let _ = m.apply_saved_attributes(Some(&carried));
    }
    if let (Some(m), Some(ticks)) = (guest.motion.as_mut(), guest.carried_ticks.take()) {
        m.health.tick_count = ticks;
    }
    if let (Some(m), Some((exhaustion, timer))) =
        (guest.motion.as_mut(), guest.carried_hunger.take())
    {
        m.health.food.exhaustion = exhaustion;
        m.health.food.timer = timer;
    }
    let hurt_time = std::mem::take(&mut guest.carried_hurt_time);
    if hurt_time > 0
        && let Some(m) = guest.motion.as_mut()
    {
        m.health.hurt.hurt_time = hurt_time;
    }
    if std::mem::take(&mut guest.carried_no_gravity)
        && let Some(m) = guest.motion.as_mut()
    {
        m.no_gravity = true;
    }
    // The saved golden hearts go on the first body of a player who
    // has been here before.
    let saved = guest.saved_absorption.take();
    if let (Some(m), Some(amount)) = (guest.motion.as_mut(), saved) {
        let _ = m.internal_set_absorption(amount);
    }
    let kept = guest.logs_kept.take();
    if let (Some(m), Some((hurts, attacks))) = (guest.motion.as_mut(), kept) {
        m.hurt_log = hurts;
        m.attack_log = attacks;
    }
    true
}

/// The rest of a guest's tick, handed to `guest_server_tick` by its caller so that the mod point
/// stays the one entry of the guest's body: `recorded` is the scoreboard record the tail updates,
/// `ran` says whether the body's turn ran the tail (the caller runs it in a turn of its own if not).
#[derive(Default)]
pub(super) struct MergedTail {
    pub(super) recorded: crate::game::scoreboard::Recorded,
    pub(super) ran: bool,
}

thread_local! {
    pub(super) static MERGED_TAIL: std::cell::RefCell<Option<MergedTail>> =
        const { std::cell::RefCell::new(None) };
}

impl Game<'_> {
    /// `Player.playSound`: the guest's own client plays the sound its body makes,
    /// and the server sends it to every player around but the guest
    /// (`ServerLevel.playSound` broadcasts with the player as `except`), on
    /// `Player.getSoundSource`'s `SoundSource.PLAYERS` whatever the event's family
    /// (a footstep on stone is a player's sound, not a block's).
    pub(super) fn own_sound(&mut self, conn: u32, sound: &str, volume: f32, pitch: f32) {
        // A vanished guest is not heard: no step, stroke, splash or chime.
        if self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .is_some_and(|g| self.staff_vanished(g.uuid))
        {
            return;
        }
        let Some((at, address)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.position, g.address))
        else {
            return;
        };
        // A local client (the single-player window, a splitscreen seat) plays what
        // its own body makes itself, as the player the server leaves out does:
        // this window playing it too would double it.
        // The host's own copy is on the Players source too, as the packet is.
        if address != horizon_client::lan::conn::MEMORY_ADDRESS {
            self.audio.play_unshared_on(
                SoundSource::Players as usize,
                sound,
                Some(at),
                volume,
                pitch,
            );
        }
        self.send_level_sound(
            LevelSound::new(sound, at, volume, pitch).in_source(SoundSource::Players),
            Some(conn),
        );
    }

    /// `LivingEntity.aiStep` checks freezing after travel, when `tickEffects`
    /// has already removed an expiring effect. Spectators skip travel here,
    /// but `LivingEntity.canFreeze` makes them thaw even with the effect.
    fn guest_travel_and_freezing(&mut self, mod_boxes: &[horizon_core::geometry::Aabb]) {
        let Some(player) = self.player.as_mut() else {
            return;
        };
        let mut w = MotionWorld {
            entities: mod_boxes,
            player,
            scene: &mut self.world,
            assets: &self.pack.assets,
            collision_binding: self.collision,
            resources: self.motion,
            health: &self.health_resources,
            tag_items: Some(world_items!(self)),
            loop_context: &self.loop_context,
            damage_hooks: &self.damage_hooks,
            block_registries: Some(&self.pack.block_registries),
        };
        if !w.player.spectator {
            let _ = w.server_travel();
        }
        let _ = w.server_freezing();
        // LivingEntity.tick, after aiStep: spectators already advanced
        // their post-impulse grace in `server_impulse::spectator_tick`.
        if !w.player.spectator {
            w.player.impulse.tick_grace_time();
        }
    }

    /// `ServerGamePacketListenerImpl.handlePlayerPositionChange` checks each accepted
    /// move for fall damage and movement statistics. The guest's body tick drains those
    /// moves and runs the hazards, regeneration and food tick of `ServerPlayer.doTick`.
    pub(in crate::game) fn guest_server_tick(&mut self, conn: u32) {
        self.guest_replay(conn);
        self.guest_vehicle_tick(conn);
        // The last move's fall stands in for the server's delta movement.
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let fell = host
            .hub
            .guest(conn)
            .and_then(|g| g.moves.last().map(|m| m.delta()[1]))
            .unwrap_or(0.0);
        self.guest_glide_tick(conn, fell);
        let Some((moves, before_teleport, from_ground, bursts)) =
            self.lan.as_mut().and_then(|host| {
                host.hub.update_guest(conn, |g| {
                    let moves = std::mem::take(&mut g.moves);
                    let before_teleport =
                        std::mem::take(&mut g.moves_before_teleport).min(moves.len());
                    let from_ground = if moves.is_empty() {
                        g.on_ground
                    } else {
                        g.moves_from_ground
                    };
                    let bursts = std::mem::take(&mut g.bursts_after_moves);
                    (moves, before_teleport, from_ground, bursts)
                })
            })
        else {
            return;
        };
        let g = self.lan.as_ref().unwrap().hub.guest(conn).unwrap();
        // Each move the player sent put it somewhere (`handleMovePlayer`'s `setPos`).
        let (id, end) = (g.entity_id as u32, g.position);
        let vanished = self.staff_vanished(g.uuid);
        self.entity_section_walked(id, end, moves.iter().map(|m| m.delta()));
        let hub = &self.lan.as_ref().unwrap().hub;
        let g = hub.guest(conn).unwrap();
        // After the section hooks: a mod may take hold of the player in one.
        let held_up = hub.held_up(g);
        if g.spectator() {
            // ServerPlayer.doTick runs the player's whole tick for a spectator
            // too, unless its box touches an unloaded chunk
            // (`touchingUnloadedChunk`): its effects (LivingEntity.baseTick),
            // Player.aiStep's tickRegeneration and foodData.tick go on while
            // it watches (#11312). The hazards, the travel and the movement
            // statistics below are what a spectator's body skips.
            let (at, body) = (g.position, g.dimensions());
            let loaded =
                !touching_unloaded_chunk(at, body, |x, z| self.world.chunks.contains_key(&(x, z)));
            if !g.effects.list.is_empty() {
                self.as_guest(conn, |game| game.tick_mob_effects());
            }
            self.as_guest(conn, |game| {
                horizon_client::server_impulse::spectator_tick(
                    game.player.as_mut(),
                    !moves.is_empty(),
                );
                game.handle_shoulder_entities();
                if !loaded {
                    return;
                }
                game.guest_travel_and_freezing(&[]);
                let rules = game.world.health_rules;
                let Some(player) = game.player.as_mut() else {
                    return;
                };
                // Entity.baseTick's clocks (hurtTime, invulnerableTime) run too.
                player.health.advance_clock();
                let _ = player.peaceful_regeneration(&game.loop_context, rules);
                // LivingEntity.tick: refreshDirtyAttributes, after aiStep.
                let _ = player.refresh_attributes();
                let _ = player.food_tick(
                    &game.loop_context,
                    crate::game::entity::damage_level_of!(game),
                    &game.health_resources,
                    rules,
                );
                let events = std::mem::take(&mut player.events);
                // The food tick above runs after this tick's shoulder poll:
                // its starvation hurt recorded the removal for this drain.
                game.remove_pending_shoulder_entities();
                game.wake_hurt_sleeper();
                game.record_combat(&events);
            });
            if loaded && let Some(host) = self.lan.as_mut() {
                host.hub.update_guest(conn, |g| g.tick_head_turn(false));
            }
            return;
        }
        let at = g.position;
        let dimensions = g.dimensions();
        let (sneaking, sleeping) = (g.sneaking, g.sleeping);
        let riding = g.vehicle.is_some();
        if g.motion
            .as_ref()
            .is_some_and(|m| m.auto_spin_attack_ticks > 0)
        {
            self.as_guest(conn, |game| game.server_spin_attack());
        }
        let in_wall = !sleeping && self.in_wall(conn, at, dimensions);
        // `Entity.updateFallDistanceAndCheckFallDamageForClientControlledEntity` at each move's end
        // (`handleMovePlayer`'s `setPos`): skipped whole — no fall distance
        // gained, landed or reset — while the box touches an unloaded chunk.
        // A teleport may have moved the player on since, so not from `end`.
        let move_touching: Vec<bool> = moves
            .iter()
            .map(|m| {
                touching_unloaded_chunk(m.to, dimensions, |x, z| {
                    self.world.chunks.contains_key(&(x, z))
                })
            })
            .collect();
        let mut soul = None;
        // What the guest's record says before its turn: a turn that leaves it so, in the blocks'
        // quiet, needs no turn of its own for what follows it.
        let quiet = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(QuietTurn::of);
        let mut merged = false;
        let mut blocking = false;
        let events = self.as_guest(conn, |game| {
            blocking = game.player_is_blocking();
            let (rules, motion) = (game.world.health_rules, game.motion);
            let health = &motion.health;
            let leather_boots = super::super::worn_boots::leather_boots(&game.armor);
            let freeze_immune = game.wears_freeze_immune();
            let burn_immune = game.wears_burn_from_stepping_immunity();
            let breathes_under_water = game.player_breathes_under_water();
            let boat = game.riding_boat_fluid_box();
            // The server copy recomputes pose and travel after accepting the guest's
            // packets. Use the same solids as the client prediction for both.
            let mut mod_boxes = Vec::new();
            game.add_player_mod_boxes(&mut mod_boxes, id, game.riding);
            let portal_is_instant = (game.ui.rules)
                .int_at(horizon_client::gamerules::vanilla::PLAYERS_NETHER_PORTAL_DEFAULT_DELAY)
                == 0;
            // LivingEntity.getAirSupply reduction: the helmet's Respiration
            // level, which the window's sync_player_body sets but a served
            // guest's own body tick must set too.
            let respiration = game.armor[0]
                .as_ref()
                .map_or(0, |s| s.enchantment_level("minecraft:respiration") as i32);
            let Some(player) = game.player.as_mut() else {
                return (Vec::new(), None);
            };
            // A hurt another entity landed before this tick marked the
            // velocity (Entity.markHurt) with the knockback it gave: in
            // 26.4 every entity ticks (`EntityTickList.forEach`) before
            // `ChunkMap.sendEntityChanges`, and the guest precedes the mob
            // that hit it, so the packet carries that velocity as it stood,
            // not decayed by this tick's travel below. Snapshot it here;
            // a hurt this tick itself deals still goes out after travel.
            let marked_before = player.health.sync_velocity.then_some(player.velocity);
            player.health.velocity_written = false;
            player.fluids.boat = boat;
            player.respiration = respiration;
            let mut w = MotionWorld {
                entities: &mod_boxes,
                player,
                scene: &mut game.world,
                assets: &game.pack.assets,
                collision_binding: game.collision,
                resources: game.motion,
                health: &game.health_resources,
                tag_items: Some(world_items!(game)),
                loop_context: &game.loop_context,
                damage_hooks: &game.damage_hooks,
                block_registries: Some(&game.pack.block_registries),
            };
            w.player.health.advance_clock();
            // Destination water must not erase a fall checked before the teleport.
            if before_teleport == 0 {
                let _ = w.fluid_base_tick();
            }
            let end_ground = std::mem::replace(&mut w.player.ground.on_ground, from_ground);
            // Player.getMovementEmission reads isShiftKeyDown for the moves
            // below: the packet that changed it was handled before this tick.
            w.player.shift_key_down = sneaking;
            // Player.aiStep: a flying player that isn't riding starts every tick
            // with no fall distance, so flying down in creative and switching to
            // survival lands without the flight's distance.
            if w.player.flying && !riding {
                w.player.fall_distance = 0.0;
            }
            // LivingEntity.aiStep: Slow Falling and Levitation reset the fall
            // distance every tick, outside the unloaded-chunk guard below.
            if w.player.status.slow_falling || w.player.status.levitation.is_some() {
                w.player.fall_distance = 0.0;
            }
            let travelled: Vec<[f64; 3]> = moves.iter().map(|m| m.delta()).collect();
            // The tick's whole movement, for the delta movement a glide's wall
            // hit reads (`handleMovePlayer` gives the server copy the client's
            // own movement).
            let tick_movement = travelled.iter().fold(Vec3::ZERO, |sum, d| {
                sum.add_vector(Vec3::new(d[0], d[1], d[2]))
            });
            // Entity.teleportSetPosition clears movementThisTick. Don't replay an
            // earlier fall through the blocks above the teleport destination.
            let end = w.player.position;
            let since_teleport = &travelled[before_teleport..];
            let start = since_teleport
                .iter()
                .fold(end, |p, d| p.subtract(Vec3::new(d[0], d[1], d[2])));
            w.player.history.clear();
            let mut from = start;
            for d in since_teleport {
                let delta = Vec3::new(d[0], d[1], d[2]);
                let to = from.add_vector(delta);
                w.player
                    .history
                    .add(horizon_world::entity_move::MovementRecord {
                        from,
                        to,
                        original: Some(delta),
                    });
                from = to;
            }
            if before_teleport == 0 {
                let _ = w.server_stuck_in_blocks(start);
            }
            let mut move_start = horizon_client::server_impulse::MoveStart::of(&w);
            // Where the first move that ended the tracked fall before landing (it went up, or
            // passed a resetting block) ended, if one did, and whether the player was alive
            // then: the hazards below may kill it later in this tick.
            let mut fall_ended = None;
            let had_moves = !moves.is_empty();
            // Trampled farmland lifts the player (`Block.pushEntitiesUp`).
            let mut lifted = Vec3::ZERO;
            for (i, ((queued, moved), touching)) in moves
                .into_iter()
                .zip(travelled.iter().copied())
                .zip(move_touching.iter().copied())
                .enumerate()
            {
                let on_ground = queued.on_ground;
                let movement = Vec3::new(moved[0], moved[1], moved[2]);
                // Not counted back from the player: a teleport may have moved it on since.
                let [from, at] = [queued.from, queued.to].map(|p| Vec3::new(p[0], p[1], p[2]));
                w.player.position = at;
                let landed = (|| -> horizon_client::Result<()> {
                    w.set_on_ground_with_movement(
                        on_ground,
                        queued.horizontal_collision,
                        movement,
                    )?;
                    w.player.collision.horizontal = queued.horizontal_collision;
                    w.player.collision.vertical = queued.vertical_collision;
                    w.player.collision.below = queued.vertical_collision_below;
                    let pos = w.legacy_on_position()?;
                    let state = w.block_state(pos)?;
                    // ServerPlayer.updateFallDistanceAndCheckFallDamageForClientControlledEntity.
                    if moved[1] < 0.0
                        && !riding
                        && w.server_fall_resets(from, at, portal_is_instant)?
                    {
                        fall_ended.get_or_insert((at, !w.player.health.dead_or_dying()));
                    }
                    if held_up {
                        // A mod carries it: neither its way down nor its landing is a fall.
                        w.player.fall_distance = 0.0;
                        fall_ended.get_or_insert((at, !w.player.health.dead_or_dying()));
                    } else if !touching {
                        w.check_fall_damage(moved[1], on_ground, state, pos)?;
                    }
                    // `Entity.move`'s emission for the move the client reported
                    // (`handlePlayerPositionChange` runs `player.move`): the
                    // footstep, the swim sound and the chime, which the players
                    // around hear. A passenger is not moved this way.
                    if !riding {
                        horizon_world::entity_move::move_emission(&mut w, movement, pos, state)?;
                    }
                    // handlePlayerPositionChange: a move that goes up ends the fall
                    // (`resetFallDistance`), after that move's own fall check.
                    if moved[1] > 0.0 {
                        w.player.fall_distance = 0.0;
                        fall_ended.get_or_insert((at, !w.player.health.dead_or_dying()));
                    }
                    w.check_movement_statistics(movement)
                })();
                if i >= before_teleport {
                    lifted = lifted.add_vector(w.player.position.subtract(at));
                } else if i + 1 == before_teleport {
                    // The teleport supersedes the landing's lift and support.
                    // A subsequent move finds its own support, otherwise the
                    // destination is where the body's Block.stepOn runs.
                    w.player.position = end;
                    let _ = w.fluid_base_tick();
                    if since_teleport.is_empty() {
                        let horizontal = w.player.ground.horizontal_collision;
                        let _ = w.set_on_ground_with_movement(end_ground, horizontal, Vec3::ZERO);
                    }
                    let _ = w.server_stuck_in_blocks(start);
                }
                move_start.grounded |= on_ground;
                if landed.is_err() {
                    break;
                }
            }
            w.player.position = end.add_vector(lifted);
            // A ServerPlayer travels on the server too
            // (MoveSimulationType.AUTHORITATIVE_SIDE_AND_SERVER), so every tick
            // on a ladder or vine LivingEntity.handleOnClimbable resets its fall
            // distance: climbing down doesn't hurt where it lands (arismoko/horizon#1255).
            if w.climbable().unwrap_or(false) {
                w.player.fall_distance = 0.0;
            }
            horizon_client::server_impulse::end_after_moves(&mut w, &move_start, had_moves);
            for (wind_charge, at) in bursts {
                (w.player.impulse).set_ignore_fall_damage(wind_charge, Some(at));
            }
            // Entity.applyEffectsFromBlocks along those moves: magma, cactus,
            // lit campfires and grown sweet berry bushes hurt (arismoko/horizon#1305).
            let _ = w.player.set_sleeping(sleeping);
            w.player.leather_boots = leather_boots;
            w.player.freeze_immune = freeze_immune;
            w.player.burn_from_stepping_immune = burn_immune;
            w.player.breathes_under_water = breathes_under_water;
            let _ = w.server_block_contacts(start);
            let _ = w.update_soul_speed_block();
            let mut w = if !w.player.client_side
                && !w.player.health.dead_or_dying()
                && mod_api::__private::listened(mod_api::HookId::LivingBreathe)
            {
                let step = w.decide_air();
                let mut early_events = std::mem::take(&mut w.player.events);
                let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    step.map(|step| (step, game.fire_player_breathing(step)))
                }));
                // Guest-turn cleanup drains these events on unwind too.
                if !early_events.is_empty()
                    && let Some(player) = game.player.as_mut()
                {
                    early_events.append(&mut player.events);
                    player.events = std::mem::take(&mut early_events);
                }
                let answer = match answer {
                    Ok(answer) => answer,
                    Err(payload) => std::panic::resume_unwind(payload),
                };
                let Some(player) = game.player.as_mut() else {
                    return (early_events, None);
                };
                let mut w = MotionWorld {
                    entities: &mod_boxes,
                    player,
                    scene: &mut game.world,
                    assets: &game.pack.assets,
                    collision_binding: game.collision,
                    resources: game.motion,
                    health: &game.health_resources,
                    tag_items: Some(world_items!(game)),
                    loop_context: &game.loop_context,
                    damage_hooks: &game.damage_hooks,
                    block_registries: Some(&game.pack.block_registries),
                };
                let _ = answer.and_then(|(step, answer)| {
                    if let Some(breath) = answer {
                        w.apply_air(step, breath)?;
                    }
                    w.tick_lava_damage()
                });
                w
            } else {
                let _ = w.tick_environment_damage();
                w
            };
            let _ = w.apply_fire_contact();
            let _ = w.server_hazards_tick(in_wall);
            // LivingEntity.aiStep: a Riptide spin counts down on the server's
            // copy too, or it would stay in the spin pose (eye 0.4) for good.
            // LivingEntity.tick: a changed scale rebuilds the box. Player.tick
            // ends with updatePlayerPose — or, for a passenger, the rideTick
            // path that clears a swim (arismoko/horizon#4509 / arismoko/horizon#3308).
            let _ = if riding {
                // Entity.rideTick runs the passenger's whole tick, its
                // refreshDirtyAttributes too.
                let _ = w.player.refresh_attributes();
                w.passenger_pose_tick()
            } else {
                w.server_player_pose_tick()
            };
            let mut events = std::mem::take(&mut w.player.events);
            if let Some((at, alive)) = fall_ended {
                game.end_tracked_fall(at, alive);
            }
            // Hidden bodies must not melt snow, drain cauldrons or broadcast a hiss.
            if vanished {
                if let Some(player) = game.player.as_mut() {
                    player.fire_ticks = player.fire_ticks.min(0);
                }
            } else {
                game.block_extinguish_player(&events);
                game.rain_extinguish_player();
            }
            // WitherRoseBlock.entityInside along those moves, and an
            // `entity_inside` part's typed effect writes. The rose keeps its
            // own rule; a part's `AddEffect` is plain `LivingEntity.addEffect`
            // (`add_player_effect_by`) on every difficulty, creative players
            // included; a spectator never gets here (`isAffectedByBlocks`).
            for event in &events {
                match event {
                    MotionEvent::InsideWitherRose => game.wither_rose_contact(),
                    MotionEvent::InsideEffect {
                        id,
                        duration,
                        amplifier,
                    } if game.remote.is_none() => {
                        game.give_inside_effect(id, *duration, i32::from(*amplifier));
                    }
                    _ => {}
                }
            }
            // ServerGamePacketListenerImpl.handleMovePlayer:
            // Player.checkMovementStatistics for each move.
            for d in travelled {
                game.movement_stats(Vec3::new(d[0], d[1], d[2]));
            }
            // LivingEntity.baseTick: a new block position runs the worn
            // enchantments' location_changed effects (frost walker). A
            // spectator exit since the last tick forces the run in both
            // location paths below, taken once here.
            // A vanished guest keeps the forced run pending until it is visible again.
            let force_location_effects =
                !vanished && std::mem::take(&mut game.force_location_effects);
            if !vanished {
                game.location_changed_effects(
                    [start.x, start.y, start.z],
                    from_ground,
                    force_location_effects,
                );
            }
            // LivingEntity.baseTick: outside the world border (the `else` of
            // the in-wall hurt above), then tickEffects.
            game.border_damage(in_wall);
            game.tick_mob_effects();
            // Soul Speed's effects (LivingEntity.baseTick's location_changed
            // and tick effects); its particle goes to the players around.
            soul = game.tick_soul_speed(force_location_effects);
            game.handle_shoulder_entities();
            let Some(player) = game.player.as_mut() else {
                return (Vec::new(), None);
            };
            let _ = player.peaceful_regeneration(&game.loop_context, rules);
            // The movement was the server copy's before this tick (`handleMovePlayer`): what a
            // damage hook has written since comes after it.
            if !player.health.velocity_written {
                player.carry_client_movement(tick_movement);
            }
            game.guest_travel_and_freezing(&mod_boxes);
            // ServerPlayer.doTick runs FoodData.tick after LivingEntity.aiStep.
            // A due food heal cannot rescue a guest killed by freezing this tick.
            let Some(player) = game.player.as_mut() else {
                return (events, None);
            };
            let _ = player.food_tick(
                &game.loop_context,
                crate::game::entity::damage_level_of!(game),
                health,
                rules,
            );
            events.append(&mut player.events);
            // The food tick and the travel above run after this tick's
            // shoulder poll: a starvation or wall hurt recorded the removal
            // on the body for this drain, the same tick it landed in.
            game.remove_pending_shoulder_entities();
            game.wake_hurt_sleeper();
            // LivingEntity.aiStep's pushEntities, after travel: the cramming damage (#20869).
            game.player_cramming();
            // Player.aiStep's entity contacts run with the player's body,
            // even when the level and its mobs are frozen. Flush their damage
            // events and marked velocity through the existing guest path.
            game.touch_pufferfish();
            let Some(player) = game.player.as_mut() else {
                return (events, None);
            };
            // Landing damage from this travel reaches the tracker too.
            events.append(&mut player.events);
            // ServerEntity.sendChanges sends a marked velocity: the snapshot
            // from before this travel when the hurt predates the tick
            // (`marked_before`), else the velocity as this travel left it. A velocity a hook
            // wrote in this tick is newer than the snapshot.
            let marked = std::mem::take(&mut player.health.sync_velocity);
            let written = std::mem::take(&mut player.health.velocity_written);
            let velocity = match marked_before {
                Some(before) if marked && !written => Some(before),
                _ => marked.then_some(player.velocity),
            };
            // Player.causeFallDamage: a fall of 2 blocks or more counts.
            for event in &events {
                if let MotionEvent::Fall(horizon_client::landing::FallEvent::Statistic(cm)) = event
                {
                    game.award_custom_stat("fall_one_cm", *cm);
                }
            }
            game.record_combat(&events);
            game.wear_armor(&events);
            // The sculk step and the rest of the guest's tick (`tail`) are turns of their own after
            // this one; when nothing in this one is told to anyone (no event that is, no damage, no
            // teleport, no effect, nothing changed in the record), they run in it, in the same order.
            #[cfg(test)]
            let allowed = !NO_MERGE.get();
            #[cfg(not(test))]
            let allowed = true;
            if allowed
                && MERGED_TAIL.with_borrow(Option::is_some)
                && gate(40, events.iter().all(inert))
                && gate(41, velocity.is_none())
                && gate(42, soul.is_none())
                && quiet.is_some_and(|q| q.holds(game))
            {
                #[cfg(test)]
                let (no_sculk, no_tail) = (SKIP.get() >> 61 & 1 == 1, SKIP.get() >> 62 & 1 == 1);
                #[cfg(not(test))]
                let (no_sculk, no_tail) = (false, false);
                if !no_sculk {
                    game.sculk_step_on_player();
                    game.tick_player_sculk_events();
                }
                // What the leave of this turn does with the statistics it awarded, before the
                // next turn awards its own (the scoreboard alone hears them).
                let stats = std::mem::take(&mut game.stats.events);
                if !stats.is_empty()
                    && !game.score.board.objectives.is_empty()
                    && let Some(name) = game.lan_acting_name.clone()
                {
                    game.stat_criteria_changed(&name, stats);
                }
                if !no_tail {
                    let sleeping = game.sleeping.is_some();
                    // Out of the cell while it runs, as it may reach hooks of the mods.
                    if let Some(mut tail) = MERGED_TAIL.take() {
                        game.guest_tick_tail(conn, sleeping, &mut tail.recorded);
                        MERGED_TAIL.set(Some(tail));
                    }
                }
                merged = true;
                MERGED_TAIL.with_borrow_mut(|tail| {
                    if let Some(tail) = tail {
                        tail.ran = true;
                    }
                });
            }
            (events, velocity)
        });
        let Some((events, marked)) = events else {
            return;
        };
        if let Some(host) = self.lan.as_mut() {
            host.hub.update_guest(conn, |g| g.tick_head_turn(blocking));
        }
        #[cfg(test)]
        TRACE.with_borrow_mut(|trace| trace.push((conn, merged)));
        if let Some((at, velocity)) = soul
            && let Some(host) = self.lan.as_ref()
        {
            crate::game::lan_particles::send_soul_particle(host, at, velocity);
        }
        if !merged {
            self.as_guest(conn, |game| {
                game.sculk_step_on_player();
                game.tick_player_sculk_events();
                // Entity.restituteMovementAfterCollisions: GameEvent.BOUNCE.
                for event in &events {
                    if matches!(event, MotionEvent::Bounce { .. }) {
                        game.post_entity_event(
                            "minecraft:bounce",
                            horizon_client::mobs::Who::Player,
                        );
                    }
                }
            });
        }
        // ServerPlayer.onInsideBlock and HoneyBlock's slide criterion, for
        // the player who moved: the shared drain. The integrated owner's
        // serving turn already drained them in `record_combat` (exactly
        // once, in-turn); a LAN guest's drain is here.
        if !self.conn_is_integrated_owner(conn) {
            self.as_guest(conn, |game| game.drain_motion_triggers(&events));
        }
        // The landing rules wrote these blocks raw: a vanished player tramples no farmland
        // and breaks no turtle egg.
        if vanished {
            use horizon_client::landing::FallEvent;
            for event in events.iter().rev() {
                let (position, from) = match *event {
                    MotionEvent::Fall(FallEvent::Write { position, from, .. }) => (position, from),
                    MotionEvent::Fall(FallEvent::Destroy {
                        position, state, ..
                    }) => (position, state),
                    _ => continue,
                };
                let _ = self.world.set(position.x, position.y, position.z, from);
            }
        }
        for event in events {
            match event {
                // A vanished player cracks no ice.
                MotionEvent::Fall(horizon_client::landing::FallEvent::BrittleIceStep {
                    ..
                }) if vanished => {}
                MotionEvent::Health(horizon_client::health::HealthEvent::DamageBroadcast {
                    source,
                }) => self.guest_damage_broadcast(conn, source),
                // Player.causeFallDamage, mayfly: the mods hear the landing.
                MotionEvent::Fall(horizon_client::landing::FallEvent::FlyableFall {
                    distance,
                    multiplier,
                }) => {
                    if let Some((uuid, id, name)) = self
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .map(|g| (g.uuid, g.entity_id, g.name.clone()))
                    {
                        self.as_guest(conn, |game| {
                            game.native_player_flyable_fall(uuid, id, &name, distance, multiplier);
                        });
                    }
                }
                // These broadcasts and block updates can reveal an otherwise hidden player.
                MotionEvent::Fall(_)
                | MotionEvent::Snowflake { .. }
                | MotionEvent::Drown(_)
                | MotionEvent::HurtSound(_)
                | MotionEvent::HoneySlide { .. }
                | MotionEvent::LavaBurn { .. }
                    if vanished =>
                {
                    continue;
                }
                // LivingEntity.playHurtSound: the server's `Entity.playSound`
                // reaches every player around but the hurt one, whose own
                // client plays it from handleDamageEvent (arismoko/horizon#4149).
                MotionEvent::HurtSound(sound) => self.guest_hurt_sound(conn, sound),
                // `Player.playStepSound` (the muffled step under a swim sound
                // too), `Entity.playAmethystStepSound`, `Entity.playSwimSound`
                // and `Entity.doWaterSplashEffect`: the players around hear them
                // at the guest's feet, and the guest's own client plays them
                // itself (`Player.playSound` leaves it out).
                MotionEvent::Emission {
                    position,
                    state,
                    muffled,
                } => {
                    // The block's parts answer at the position stepped on, as the
                    // sender's own client asks (`own_sound_type`, `BlockSoundCause::Step`).
                    let entity = self
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .map(|g| (g.entity_id as u32, "minecraft:player"));
                    let sounds = self.block_sound_type(
                        [position.x, position.y, position.z],
                        state,
                        entity,
                        mod_api::BlockSoundCause::Step,
                    );
                    // Player.playStepSound: muffled under the swim sound in water.
                    let (volume, pitch) = if muffled {
                        (sounds.volume * 0.05, sounds.pitch * 0.8)
                    } else {
                        (sounds.volume * 0.15, sounds.pitch)
                    };
                    self.own_sound(conn, &sounds.step, volume, pitch);
                }
                MotionEvent::Chime { volume, pitch } => {
                    self.own_sound(conn, "minecraft:block.amethyst_block.chime", volume, pitch)
                }
                MotionEvent::Swim { volume, pitch } => {
                    self.own_sound(conn, "minecraft:entity.player.swim", volume, pitch);
                }
                MotionEvent::Splash {
                    high_speed,
                    volume,
                    pitch,
                } => self.own_sound(
                    conn,
                    if high_speed {
                        "minecraft:entity.player.splash.high_speed"
                    } else {
                        "minecraft:entity.player.splash"
                    },
                    volume,
                    pitch,
                ),
                MotionEvent::LavaBurn { pitch } => self.guest_lava_burn(conn, pitch),
                // LivingEntity.checkFallDamage: the crumbs reach every player.
                MotionEvent::Fall(horizon_client::landing::FallEvent::Particles {
                    state,
                    position,
                    count,
                    speed,
                }) => self.landing_dust(state, position, count, speed),
                // A block's own sound names no player: the guest hears it too.
                MotionEvent::Fall(horizon_client::landing::FallEvent::Sound {
                    sound,
                    position: Some(pos),
                    volume,
                    pitch,
                }) if sound.block_sound().is_some() => {
                    if let Some(name) = sound.block_sound() {
                        let at = [
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y) + 0.5,
                            f64::from(pos.z) + 0.5,
                        ];
                        self.audio.play_unshared(name, Some(at), volume, pitch);
                        self.send_level_sound(LevelSound::new(name, at, volume, pitch), None);
                    }
                }
                // LivingEntity.causeFallDamage, and HoneyBlock.fallOn's
                // `entity.playSound`: Player.playSound skips the guest, whose
                // own client plays it; everyone else hears it.
                MotionEvent::Fall(horizon_client::landing::FallEvent::Sound {
                    sound,
                    volume,
                    pitch,
                    ..
                }) => {
                    if let Some(name) = sound.player_fall_sound() {
                        self.audio.play_unshared(name, Some(at), volume, pitch);
                        self.send_level_sound(LevelSound::new(name, at, volume, pitch), Some(conn));
                    }
                }
                // HoneyBlock.fallOn: entity event 54, including the player who
                // landed (`broadcastEntityEvent` has no excluded player).
                MotionEvent::Fall(horizon_client::landing::FallEvent::Broadcast(event))
                    if horizon_client::landing::honey_particle_count(event as i8).is_some() =>
                {
                    if let Some(host) = self.lan.as_ref()
                        && let Some(id) = host.hub.guest(conn).map(|g| g.entity_id)
                    {
                        host.hub.entity_event(id, event as i8);
                    }
                }
                MotionEvent::Fall(horizon_client::landing::FallEvent::BlockFallSound {
                    position,
                    state,
                }) => {
                    let entity = self
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .map(|g| (g.entity_id as u32, "minecraft:player"));
                    let sound = self.block_sound_type(
                        [position.x, position.y, position.z],
                        state,
                        entity,
                        mod_api::BlockSoundCause::Fall,
                    );
                    self.audio.play_unshared(
                        &sound.fall,
                        Some(at),
                        sound.volume * 0.5,
                        sound.pitch * 0.75,
                    );
                    self.send_level_sound(
                        // `Player.playSound` plays in the players' source.
                        LevelSound::new(&sound.fall, at, sound.volume * 0.5, sound.pitch * 0.75)
                            .in_source(mod_api::SoundSource::Players),
                        Some(conn),
                    );
                }
                MotionEvent::Fall(event) => {
                    let player = self
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .map(|g| g.uuid);
                    // The rule's own game event goes out as the player whose
                    // landing it was (`FarmlandBlock.turnToBaseBlock`'s change,
                    // `TurtleEggBlock.decreaseEggs`' destroy): a sculk sensor, a
                    // calibrated sensor and a warden hear it.
                    if let Some(vibration) = self.landing_block_updates(player, &event) {
                        self.as_guest(conn, |game| game.post_landing_vibration(vibration));
                    }
                }
                // PowderSnowBlock.entityInside: every player around sees the
                // snowflake (`ServerLevel.sendParticles`).
                MotionEvent::Snowflake { position, velocity } => {
                    if let Some(host) = self.lan.as_ref() {
                        crate::game::lan_particles::send_snowflake_particle(
                            host,
                            [position.x, position.y, position.z],
                            [velocity.x, velocity.y, velocity.z],
                        );
                    }
                }
                // LivingEntity.baseTick's entity event 67, to every client
                // tracking the guest and its own; this window draws it too.
                // A mod's other bubble count goes out as particles instead.
                MotionEvent::Drown(bubbles) => {
                    if !self.drown_bubbles(at, [0.0; 3], bubbles) {
                        continue;
                    }
                    if let Some(host) = self.lan.as_ref()
                        && let Some(g) = host.hub.guest(conn)
                    {
                        host.hub
                            .entity_event(g.entity_id, crate::game::combat::DROWN_EVENT);
                    }
                    self.drown_particles(at, [0.0; 3], 8);
                }
                // HoneyBlock.maybeDoSlideEffects: the slide criterion fired
                // with the shared drain above; the sound reaches the others
                // (Player.playSound excludes the player, whose client plays
                // it), the entity event 53 everyone around.
                MotionEvent::HoneySlide {
                    sound, particles, ..
                } => {
                    let Some((id, at)) = self
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .map(|g| (g.entity_id, g.position))
                    else {
                        continue;
                    };
                    if sound {
                        let name = "minecraft:block.honey_block.slide";
                        self.audio.play_unshared(name, Some(at), 1.0, 1.0);
                        self.send_level_sound(LevelSound::new(name, at, 1.0, 1.0), Some(conn));
                    }
                    if particles {
                        self.honey_slide_particles(at);
                        if let Some(host) = self.lan.as_ref() {
                            host.hub.entity_event(id, 53);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(v) = marked {
            if mod_api::__private::listened(mod_api::HookId::PlayerVelocity)
                && let Some((uuid, name)) = self
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(conn))
                    .map(|g| (g.uuid, g.name.clone()))
            {
                self.native_player_velocity(uuid, &name, [v.x, v.y, v.z]);
            }
            if let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) {
                g.send(&C::SetEntityMotion(play::SetEntityMotion {
                    id: g.entity_id,
                    velocity: [v.x, v.y, v.z],
                }));
            }
        }
    }
}

impl Game<'_> {
    /// `ServerPlayer.resetFallDistance` for a move that went up: the tracked fall ends, and
    /// `fall_from_height` measures it from where it began to `at`, where that move ended. A
    /// later move of the same tick may have taken the player further. `alive` is the player's
    /// state at that move (`getHealth() > 0`): a death later in the tick does not undo it.
    fn end_tracked_fall(&mut self, at: Vec3, alive: bool) {
        let Some(start) = self.adv.marks.fall.take() else {
            return;
        };
        if !alive {
            return;
        }
        let Some(player) = self.player.as_mut() else {
            return;
        };
        let end = std::mem::replace(&mut player.position, at);
        self.trigger_distance("minecraft:fall_from_height", start);
        if let Some(player) = self.player.as_mut() {
            player.position = end;
        }
    }
}

/// A condition of the gate; in a test, one the test has switched off (`SKIP`, a bit a condition)
/// counts as met, to see which conditions the tests depend on.
#[inline(always)]
fn gate(i: u32, met: bool) -> bool {
    #[cfg(test)]
    if SKIP.get() >> i & 1 == 1 {
        return true;
    }
    #[cfg(not(test))]
    let _ = i;
    met
}

// Test only: the gate's conditions to treat as met (bit `i` for the condition of `holds` at place
// `i`; `OUTER` and after for the ones in `guest_server_tick_inner`).
#[cfg(test)]
thread_local! {
    pub(super) static SKIP: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
/// Test only: the conditions of `holds`, in order.
#[cfg(test)]
pub(super) const HOLDS: &[&str] = &[
    "at == self.position",
    "game.yaw.to_bits() == self.yaw",
    "game.pitch.to_bits() == self.pitch",
    "!game.rotation_forced",
    "p.ground.on_ground == self.on_ground",
    "p.sprinting == self.sprinting",
    "p.fall_flying == self.fall_flying",
    "game.acting_abilities == Some(self.abilities)",
    "p.flying == self.abilities.flying",
    "p.may_fly == self.abilities.may_fly",
    "p.flying_speed.to_bits() == self.abilities.flying_speed.to_bits()",
    "p.invulnerable == self.abilities.invulnerable",
    "!p.health.dead_or_dying()",
    "p.health.indicated_dir.is_none()",
    "!p.teleported",
    "p.events.iter().all(inert)",
    "p.health.food.food == self.food",
    "game.riding == self.vehicle",
    "game.sleeping == self.bed",
    "game.mode_id() == self.game_mode",
    "!self.handover",
    "game.potions.effects.list.is_empty()",
    "game.container.is_none()",
    "game.craft_table.is_none()",
    "game.guest_packets.is_empty()",
    "game.guest_entity_events.is_empty()",
    "game.guest_cooldowns.is_empty()",
    "game.guest_player_sounds.is_empty()",
    "game.guest_level_sounds.is_empty()",
    "game.guest_equipment_breaks.is_empty()",
    "!horizon_client::block_contact::has_pending()",
];
/// Test only: where the conditions of `guest_server_tick_inner` start in `SKIP`.
#[cfg(test)]
pub(super) const OUTER: u32 = 40;

// Test only: for each turn of a body, the connection and whether the sculk step and the tail ran
// in it.
#[cfg(test)]
thread_local! {
    pub(super) static TRACE: std::cell::RefCell<Vec<(u32, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Whether a turn's event is one nothing is done for after the turn (the events it is told to
/// anyone with are not): a landing, a recorded move, a step sound, a swim, a waypoint, or a
/// health update or statistic that `record_combat` leaves alone.
fn inert(event: &MotionEvent) -> bool {
    use horizon_client::health::HealthEvent;
    match event {
        MotionEvent::Landing { .. }
        | MotionEvent::Recorded { .. }
        | MotionEvent::Emission { .. }
        | MotionEvent::Chime { .. }
        | MotionEvent::Swim { .. }
        | MotionEvent::Waypoint { .. } => true,
        MotionEvent::Health(HealthEvent::Updated { .. }) => true,
        MotionEvent::Health(HealthEvent::Statistic { name, .. }) => {
            !matches!(*name, "resisted" | "absorbed" | "blocked" | "jump")
        }
        _ => false,
    }
}

/// A guest's record as its turn found it, to tell whether the turn left it so.
#[derive(Clone, Copy)]
struct QuietTurn {
    position: [u64; 3],
    yaw: u32,
    pitch: u32,
    on_ground: bool,
    sprinting: bool,
    vehicle: Option<u32>,
    bed: Option<[i32; 3]>,
    game_mode: i32,
    fall_flying: bool,
    food: i32,
    handover: bool,
    abilities: horizon_client::lan::abilities::PlayerAbilities,
}

impl QuietTurn {
    fn of(g: &horizon_client::lan::guest::Guest) -> Self {
        Self {
            position: g.position.map(f64::to_bits),
            yaw: g.yaw.to_bits(),
            pitch: g.pitch.to_bits(),
            on_ground: g.on_ground,
            sprinting: g.sprinting,
            vehicle: g.vehicle,
            bed: g.bed,
            game_mode: g.game_mode,
            fall_flying: g.fall_flying,
            food: g.food,
            handover: g.handover.is_some(),
            abilities: g.abilities,
        }
    }

    /// Whether the body in `game` (the guest's, swapped in) is what the record says and nothing
    /// is waiting to be told: what `leave_guest` would write back and the next turn read again
    /// are what they are now.
    fn holds(&self, game: &Game<'_>) -> bool {
        let Some(p) = game.player.as_ref() else {
            return false;
        };
        let at = [p.position.x, p.position.y, p.position.z].map(f64::to_bits);
        gate(0, at == self.position)
            && gate(1, game.yaw.to_bits() == self.yaw)
            && gate(2, game.pitch.to_bits() == self.pitch)
            && gate(3, !game.rotation_forced)
            && gate(4, p.ground.on_ground == self.on_ground)
            && gate(5, p.sprinting == self.sprinting)
            && gate(6, p.fall_flying == self.fall_flying)
            && gate(7, game.acting_abilities == Some(self.abilities))
            && gate(8, p.flying == self.abilities.flying)
            && gate(9, p.may_fly == self.abilities.may_fly)
            && gate(
                10,
                p.flying_speed.to_bits() == self.abilities.flying_speed.to_bits(),
            )
            && gate(11, p.invulnerable == self.abilities.invulnerable)
            && gate(12, !p.health.dead_or_dying())
            && gate(13, p.health.indicated_dir.is_none())
            && gate(14, !p.teleported)
            && gate(15, p.events.iter().all(inert))
            && gate(16, p.health.food.food == self.food)
            && gate(17, game.riding == self.vehicle)
            && gate(18, game.sleeping == self.bed)
            && gate(19, game.mode_id() == self.game_mode)
            && gate(20, !self.handover)
            && gate(21, game.potions.effects.list.is_empty())
            && gate(22, game.container.is_none())
            && gate(23, game.craft_table.is_none())
            && gate(24, game.guest_packets.is_empty())
            && gate(25, game.guest_entity_events.is_empty())
            && gate(26, game.guest_cooldowns.is_empty())
            && gate(27, game.guest_player_sounds.is_empty())
            && gate(28, game.guest_level_sounds.is_empty())
            && gate(29, game.guest_equipment_breaks.is_empty())
            && gate(30, !horizon_client::block_contact::has_pending())
    }
}

#[cfg(test)]
thread_local! {
    /// Test only: no turn runs the sculk step and the tail in the body's, as before.
    pub(super) static NO_MERGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
#[path = "guest_body/tests.rs"]
mod tests;

impl Game<'_> {
    /// `Entity.tickCount` of the player in place (the guest swapped in, or the host).
    pub(in crate::game) fn own_tick_count(&self) -> Option<i32> {
        self.player.as_ref().map(|p| p.health.tick_count)
    }
}
