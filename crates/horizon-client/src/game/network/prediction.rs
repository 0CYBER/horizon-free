//! The movement prediction's replay on the server (`lan::prediction`): each guest's client ticks
//! played again with the client's own movement code, in the guest's level.
use super::Game;
use horizon_client::items::ItemStack;
use horizon_client::lan::guest::Guest;
use horizon_client::lan::lids::Near;
use horizon_client::lan::prediction::excuse::{self, Firework, Judged, Live};
use horizon_client::lan::prediction::launch::{Charge, Told};
use horizon_client::lan::prediction::record::{Record, UNANSWERED};
use horizon_client::lan::prediction::turn::Turn;
use horizon_client::lan::recorder::{Level, Recorder, STOP_WAIT, play_turn};
use horizon_client::motion::{MotionWorld, PlayerMotion};
use horizon_core::geometry::Vec3;
use horizon_protocol::adapter::ServerVersion;
use std::sync::{Arc, PoisonError};

impl Game<'_> {
    /// The end of the server's tick in this level, for the anticheat's recorder: the blocks every
    /// level wrote since its last turn, and a window due made and handed to its writer.
    pub(super) fn lan_recorder_tick(&mut self) {
        self.lan_recorder_windows(false);
    }

    /// The server stops: the windows still open in every level are made as if their players had
    /// left; that and the recorder's writer writing them take [`STOP_WAIT`] at most.
    pub(crate) fn lan_recorder_stop(&mut self) {
        self.lan_recorder_windows(true);
    }

    fn lan_recorder_windows(&mut self, stopping: bool) {
        // The stop's time runs from here: hearing the levels' blocks is part of it.
        let began = std::time::Instant::now();
        if !stopping && self.lan.as_ref().is_some_and(|h| h.hub.recorder_active()) {
            let crystals: Vec<horizon_client::lan::prediction::window::CrystalState> = self
                .crystals
                .iter()
                .filter(|c| c.id != 0)
                .map(|c| horizon_client::lan::prediction::window::CrystalState {
                    entity_id: c.id,
                    pos: [c.position.x, c.position.y, c.position.z],
                })
                .collect();
            if let Some(host) = self.lan.as_mut() {
                let conns: Vec<u32> = host
                    .hub
                    .guests
                    .iter()
                    .filter(|g| g.placed && g.dimension == host.hub.config.dimension)
                    .map(|g| g.conn)
                    .collect();
                for conn in conns {
                    host.hub.record_guest_equip(
                        conn,
                        horizon_client::lan::prediction::window::EquipSwapCause::Other,
                    );
                    host.hub.record_guest_vitals(conn);
                }
                host.hub.record_nearby_combatants(&crystals);
            }
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(recorder) = host
            .hub
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.as_deref_mut())
        else {
            return;
        };
        // A window is made in the level it was recorded in, which needn't be the one in place:
        // its player left it, or the server stops.
        let dim = self.dim.id();
        let deadline = stopping.then(|| began + STOP_WAIT);
        recorder.heard_blocks_until(dim, &mut self.world, deadline);
        for (other, level) in &mut self.levels.parked {
            recorder.heard_blocks_until(other.id(), &mut level.world, deadline);
        }
        let levels: Vec<Level> = std::iter::once(Level {
            dim,
            world: &self.world,
        })
        .chain(self.levels.parked.iter().map(|(other, level)| Level {
            dim: other.id(),
            world: &level.world,
        }))
        .collect();
        let guests = &host.hub.guests;
        let registry = &self.pack.assets.registry;
        let name = |state| {
            let s = registry.state(horizon_world::registry::BlockStateId(state))?;
            let mut properties: Vec<(String, String)> = s
                .properties
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            properties.sort();
            Some((s.name.clone(), properties))
        };
        if stopping {
            recorder.stop(host.hub.ticks, &levels, name, began, STOP_WAIT);
        } else {
            let live = |conn| guests.iter().any(|g| g.conn == conn);
            recorder.tick_end(host.hub.ticks, &levels, live, name);
        }
    }

    /// Guest `conn`'s client ticks since the server's last tick, played again, before the server
    /// moves the guest's own body.
    pub(super) fn guest_replay(&mut self, conn: u32) {
        let unused = self.guest_using(conn).is_none();
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if !host.hub.recording() {
            return;
        }
        // Every turn, clean ones and ones over budget too: a rocket the client hasn't heard of
        // yet moves nothing off, and may be gone when the ticks it boosted are judged.
        let attached = self
            .rockets
            .iter()
            .any(|r| r.attached && r.guest == Some(conn));
        if attached {
            host.play.entry(conn).or_default().boosted = Some(host.hub.ticks);
        }
        if !host.hub.anticheat_has_budget() {
            host.hub.anticheat_note_budget_skip();
            return;
        }
        let jitter_ms = host.hub.guest(conn).map_or(0, |g| g.jitter_ms);
        let (tolerance, blatant_speed, skip_jitter) =
            host.hub
                .anticheat
                .as_deref()
                .map_or((f64::INFINITY, f64::INFINITY, false), |ac| {
                    let skip = ac.config.jitter.should_skip(jitter_ms);
                    let tol = if ac.config.runs(horizon_anticheat::Check::Prediction) {
                        let base = ac.config.prediction.tolerance
                            + (f64::from(jitter_ms) / 100.0)
                                * ac.config.prediction.jitter_tolerance_blocks;
                        base * ac.config.jitter.tolerance_scale(jitter_ms)
                    } else {
                        f64::INFINITY
                    };
                    let speed = if ac.config.runs(horizon_anticheat::Check::Blatant) {
                        ac.config.blatant.speed * ac.config.jitter.tolerance_scale(jitter_ms)
                    } else {
                        f64::INFINITY
                    };
                    (tol, speed, skip)
                });
        let (tolerance, blatant_speed) = if skip_jitter {
            if let Some(ac) = host.hub.anticheat.as_deref_mut() {
                ac.skips.unstable_jitter = ac.skips.unstable_jitter.saturating_add(1);
            }
            (f64::INFINITY, f64::INFINITY)
        } else {
            (tolerance, blatant_speed)
        };
        // A charge whose hand no longer holds a trident is over on the client: the stack taken,
        // or another put in its place.
        let _ = host.hub.update_guest(conn, |g| {
            if g.riptide_charge
                .is_some_and(|c| Self::charged_trident(g, &c).is_none())
            {
                g.riptide_charge = None;
            }
        });
        let item_use = self.guest_use_slowdown(conn);
        // So is one the server told it the end of (of the use before, as it turned out) and has not
        // in use itself: nothing starts it again there, and with the key up the client says nothing
        // more of it. It slows the ticks heard now all the same, which may be from before that.
        if unused && let Some(host) = self.lan.as_mut() {
            let _ = host.hub.update_guest(conn, |g| {
                if g.record.as_deref().is_some_and(Record::use_ended) {
                    g.riptide_charge = None;
                }
            });
        }
        let mut mod_boxes = Vec::new();
        if let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn))
            && !g.spectator()
            && g.vehicle.is_none()
        {
            self.add_player_mod_boxes(&mut mod_boxes, g.entity_id as u32, None);
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let tick = host.hub.ticks;
        let dim = self.dim.id();
        // The anticheat's recorder keeps the turn; it is back before anything can flag.
        let mut recorder = host
            .hub
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.take());
        if let Some(recorder) = recorder.as_deref_mut() {
            recorder.heard_blocks(dim, &mut self.world);
        }
        // `mob_suffocation`, from the fields themselves: the host is borrowed.
        let suffocation = self
            .world_tables
            .as_ref()
            .map_or_else(|| self.res.suffocation(), |t| &t.suffocation);
        let lids = host
            .hub
            .guest(conn)
            .map(|g| host.hub.lids.near(&g.dimension, g.position))
            .unwrap_or_default();
        let geysers = host
            .hub
            .guest(conn)
            .map(|g| host.hub.geysers.near(&g.dimension, g.position, tick))
            .unwrap_or_default();
        let over = host
            .hub
            .update_guest(conn, |g| {
                // What moves the player isn't its own movement (a vehicle, a bed), or the server holds it:
                // the replay starts again at the teleport that ends it (dismountTo, stopSleeping, respawn).
                let held = g.vehicle.is_some()
                    || g.sleeping
                    || g.dead
                    || g.spectator()
                    || !g.client_loaded();
                // A teleport not yet accepted (a setback): the client still moves on its own until it
                // hears it, and the replay follows, but nothing counts.
                let waiting = g.awaiting_teleport.is_some();
                let glider = super::glide_wear::gliding_slots(
                    self.res.items(),
                    &g.armor,
                    g.inventory.get(g.selected).and_then(Option::as_ref),
                    g.offhand.as_ref(),
                )
                .next()
                .is_some();
                if let Some(motion) = g.motion.as_deref_mut() {
                    // The abilities as the hub (a client's toggle) and the mods left them: the
                    // guest's own turn resyncs its body from them only after this replay
                    // (`guest_server_tick`), so the copy the replay clones, applies ability
                    // changes from and takes flight at a teleport would lag them by a turn.
                    motion.may_fly = g.abilities.may_fly;
                    motion.flying = g.abilities.flying;
                    motion.flying_speed = g.abilities.flying_speed;
                    motion.glider = glider;
                    motion.leather_boots = super::worn_boots::leather_boots(&g.armor);
                    motion.item_use_speed = item_use.map(|(speed, _)| speed);
                    motion.item_use_slows_sprint = item_use.is_some_and(|(_, slows)| slows);
                }
                let run = g.replay_motion(|body: &mut PlayerMotion, keys, sprinting| {
                    let met = body.lids.take();
                    let shown = met.map(|(at, _)| lids.show(&mut self.world, at));
                    let mut motion = MotionWorld {
                        entities: &mod_boxes,
                        player: body,
                        scene: &mut self.world,
                        assets: &self.pack.assets,
                        collision_binding: self.collision,
                        resources: self.motion,
                        health: &self.health_resources,
                        loop_context: &self.loop_context,
                        damage_hooks: &self.damage_hooks,
                        tag_items: Some(world_items!(self)),
                        block_registries: Some(&self.pack.block_registries),
                    };
                    let played = {
                        let mut pushed = Ok(());
                        for push in met
                            .into_iter()
                            .filter(|m| m.1)
                            .flat_map(|m| lids.pushes(m.0))
                        {
                            if pushed.is_ok() && motion.player.bounds().intersects(push.area) {
                                pushed = motion.replayed_lid_push(push.step);
                            }
                        }
                        motion.player.nudge = super::closest_space_nudge(
                            motion.player,
                            motion.scene,
                            suffocation,
                            &mod_boxes,
                        );
                        pushed.and_then(|()| motion.replayed_tick(keys, sprinting))
                    };
                    if let Some(shown) = shown {
                        Near::restore(&mut self.world, shown);
                    }
                    played
                });
                if let Some(record) = g.record.as_deref_mut() {
                    record.lids = lids.span();
                    record.geysers = geysers;
                }
                let turn = Turn {
                    held,
                    waiting,
                    position: g.position,
                    tolerance,
                    blatant_speed,
                };
                play_turn(g, recorder.as_deref_mut(), dim, turn, tick, &mod_boxes, run)
            })
            .flatten();
        if let Some(ac) = host.hub.anticheat.as_deref_mut() {
            ac.recorder = recorder;
        }
        let recording = host
            .hub
            .anticheat
            .as_deref()
            .and_then(|ac| ac.recorder.as_deref())
            .is_some_and(Recorder::recording);
        let play = host.play.entry(conn).or_default();
        // What the client had answered at the turn before: the ticks judged now, late ones too,
        // had seen at least that.
        let answered = std::mem::replace(
            &mut play.answered,
            host.hub
                .guest(conn)
                .and_then(|g| g.record.as_deref())
                .and_then(Record::seen),
        );
        let firework = Firework {
            attached,
            lately: play
                .boosted
                .is_some_and(|last| boost_unheard(last, tick, answered)),
        };
        if over.is_none() && !recording {
            let _ = host.hub.update_guest(conn, drop_spent_launch);
            return;
        }
        // Through the guest list alone: the excuse borrows from it while the recorder takes it.
        let guests = &host.hub.guests;
        let Some(g) = guests.connection_index(conn).and_then(|i| guests.get(i)) else {
            return;
        };
        let disguised = Arc::clone(&host.hub.was_disguised);
        let disguised = disguised.read().unwrap_or_else(PoisonError::into_inner);
        let live = Live {
            g,
            world: &self.world,
            entities: host.states.as_slice(),
            guests: &host.hub.guests,
            disguised: &disguised,
        };
        let (judged, seen) = excuse::judge(over.as_ref(), &live, firework, recording);
        if let Some(seen) = seen
            && let Some(recorder) = host
                .hub
                .anticheat
                .as_deref_mut()
                .and_then(|ac| ac.recorder.as_deref_mut())
        {
            recorder.excuse(conn, tick, &seen);
        }
        // After the excuse, which goes by it: the spin's last ticks are judged above.
        let _ = host.hub.update_guest(conn, drop_spent_launch);
        let Some(over) = over else {
            return;
        };
        host.hub.anticheat_record_replay_ticks(over.ticks.max(1));
        // A glide's turn too: what follows it is judged as if it had been excused.
        if judged != Judged::Counted {
            let _ = host.hub.update_guest(conn, |g| {
                if let Some(replay) = g.replay.as_deref_mut() {
                    replay.excuse();
                }
            });
        }
        if judged == Judged::Excused {
            return;
        }
        let g = host.hub.guest(conn).expect("found above");
        // What the log says of it: the item and the server's ticks of the use. Only a replay that went
        // over gets here, so the ticks of a clean one build no text.
        let using = match host.play.get(&conn).and_then(|play| play.using()) {
            Some((slot, ticks)) => {
                let stack = if slot == super::shield::OFFHAND_SLOT {
                    g.offhand.as_ref()
                } else {
                    g.inventory.get(slot).and_then(Option::as_ref)
                };
                stack.map(|stack| format!("{} {ticks}", stack.item))
            }
            None => g
                .riptide_charge
                .filter(|_| item_use.is_some())
                .map(|charge| {
                    format!(
                        "minecraft:trident (the client's, riptide {})",
                        charge.strength
                    )
                }),
        }
        .unwrap_or_else(|| "none".to_owned());
        if judged == Judged::Glide {
            host.hub.anticheat_glide(conn, &over, dim, &using);
            return;
        }
        let replay = g.replay.as_deref().expect("played above");
        let (agreed, boundary) = (replay.agreed(), replay.blatant_boundary());
        let border = self.border.geometry();
        let safe = |at| g.safe_setback(&self.world, self.collision, border, at);
        let agreed = safe(agreed);
        let mut over = over;
        over.gross_from = over.gross_from.map(safe);
        let events = host.hub.anticheat_prediction_with_thresholds(
            conn,
            &over,
            agreed,
            boundary,
            dim,
            &using,
            tolerance,
            blatant_speed,
        );
        for event in events {
            self.lan_log_event(event);
        }
    }

    /// Records a dynamic block-entity collision shape change (such as a shulker lid opening or
    /// closing) for nearby guests' prediction records so the RTT gap before the client receives
    /// the block event is excused cleanly without broadening static excuses.
    pub(in crate::game) fn note_dynamic_collision_change(&mut self, pos: [i32; 3]) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if !host.hub.recording() {
            return;
        }
        let tick = host.hub.ticks;
        let dim = self.dim.id();
        let positions = [(pos[0], pos[1], pos[2])];
        let bounds = (pos, pos);
        for i in 0..host.hub.guests.len() {
            if host.hub.guests[i].dimension == dim {
                host.hub.guests.update(i, |g| {
                    horizon_client::lan::prediction::note_changes(g, tick, bounds, &positions);
                });
            }
        }
    }

    /// Whether guest `conn`'s client may be wet (`Entity.isInWaterOrRain`) by the server's own
    /// blocks and weather: the server's copy as it last ticked, rain where the client says it is,
    /// or water where it says it is or was a tick before. The client's own contact is the one of
    /// its last tick; the server's copy has the one of the server's.
    fn guest_may_be_wet(&mut self, conn: u32) -> bool {
        let Some(previous) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| g.previous_position)
        else {
            return false;
        };
        self.as_guest(conn, |game| {
            if game.in_water_or_rain() {
                return true;
            }
            let Some(player) = game.player.as_ref() else {
                return false;
            };
            // A copy, so the look changes nothing of the player's own body.
            let mut probe = player.clone();
            let here = probe.position;
            [here, Vec3::new(previous[0], previous[1], previous[2])]
                .into_iter()
                .any(|at| {
                    probe.position = at;
                    let _ = MotionWorld {
                        entities: &[],
                        player: &mut probe,
                        scene: &mut game.world,
                        assets: &game.pack.assets,
                        collision_binding: game.collision,
                        resources: game.motion,
                        health: &game.health_resources,
                        loop_context: &game.loop_context,
                        damage_hooks: &game.damage_hooks,
                        tag_items: Some(world_items!(game)),
                        block_registries: Some(&game.pack.block_registries),
                    }
                    .update_fluids();
                    probe.events.clear();
                    probe.fluids.was_touching_water
                })
        })
        .unwrap_or(false)
    }

    /// The trident in the hand a Riptide charge was raised with, while the client still charges
    /// it: a use goes on only while that hand holds the same item (`LivingEntity.updatingUsingItem`),
    /// so another slot, the hands swapped or the stack taken ends it, and another trident there
    /// goes on with it.
    pub(super) fn charged_trident<'g>(g: &'g Guest, charge: &Charge) -> Option<&'g ItemStack> {
        let stack = if charge.off_hand {
            g.offhand.as_ref()
        } else {
            g.inventory.get(g.selected)?.as_ref()
        }?;
        (&*stack.item == "minecraft:trident").then_some(stack)
    }

    /// The stack guest `conn` uses, as its client moves with it: its `use_effects` speed
    /// (ItemUseModifier, 0.2 for most), and whether it may not sprint. The server's copy of a guest
    /// doesn't follow it (Game.sync_player_body is the window's player's), so the replay walked a
    /// guest eating at full speed: 0.173 blocks a tick off, the live log's most common flag. A
    /// Riptide trident the client raised that the server's copy didn't (its water contact is a tick
    /// old) is in use all the same, while that hand holds it.
    fn guest_use_slowdown(&self, conn: u32) -> Option<(f32, bool)> {
        let host = self.lan.as_ref()?;
        let g = host.hub.guest(conn)?;
        let server = host
            .play
            .get(&conn)
            .and_then(|play| play.using())
            .and_then(|(slot, _)| {
                if slot == super::shield::OFFHAND_SLOT {
                    g.offhand.as_ref()
                } else {
                    g.inventory.get(slot)?.as_ref()
                }
            });
        let stack = server.or_else(|| {
            let charge = g.riptide_charge.as_ref().filter(|c| c.wet)?;
            Self::charged_trident(g, charge)
        })?;
        Some(stack.use_slowdown(self.res.items().get(&stack.item)))
    }

    /// What the server made of guest `conn`'s use packet `sequence`, once it handled it: the
    /// record's tick of that use slows as the item now in use does ([`Self::guest_use_slowdown`]),
    /// or not at all: a pearl thrown while the other hand's shield is raised starts nothing.
    pub(super) fn guest_use_judged(
        &mut self,
        conn: u32,
        sequence: i32,
        hand: horizon_client::first_person::Hand,
    ) {
        let off_hand = hand == horizon_client::first_person::Hand::Off;
        let others = self
            .guest_using(conn)
            .is_some_and(|slot| (slot == super::shield::OFFHAND_SLOT) != off_hand);
        let slowed = (!others).then(|| self.guest_use_slowdown(conn)).flatten();
        if let Some(host) = self.lan.as_mut() {
            let _ = host.hub.update_guest(conn, |g| {
                if let Some(record) = g.record.as_deref_mut() {
                    record.judged(sequence, slowed);
                }
            });
        }
    }

    /// The inventory slot of the item guest `conn` uses on the server, if it uses one.
    pub(super) fn guest_using(&self, conn: u32) -> Option<usize> {
        let play = self.lan.as_ref()?.play.get(&conn)?;
        play.using().map(|(slot, _)| slot)
    }

    /// What the server made of guest `conn`'s use-on-block packet `sequence` for `hand`, `before`
    /// being what it used when the packet came: the record's tick of the packet is a use's where
    /// the packet started one with that hand, and its release is then listened for.
    pub(super) fn guest_block_use_judged(
        &mut self,
        conn: u32,
        sequence: i32,
        hand: horizon_client::first_person::Hand,
        before: Option<usize>,
    ) {
        let off_hand = hand == horizon_client::first_person::Hand::Off;
        let started = before.is_none()
            && self
                .guest_using(conn)
                .is_some_and(|slot| (slot == super::shield::OFFHAND_SLOT) == off_hand);
        let slowed = started.then(|| self.guest_use_slowdown(conn)).flatten();
        if let Some(host) = self.lan.as_mut() {
            let now = host.hub.ticks;
            let _ = host.hub.update_guest(conn, |g| {
                if started {
                    (g.heard_use, g.use_heard) = (Some(off_hand), Some(now));
                }
                if let Some(record) = g.record.as_deref_mut() {
                    record.judged(sequence, slowed);
                }
            });
        }
    }

    /// ServerboundUseItemPacket from guest `conn` for `off_hand` or the main hand, before the
    /// server's own use: a Riptide trident there, not one use from breaking (`TridentItem.use`),
    /// is a charge the client may have started. Any other use ends one (a client that charges
    /// sends no second use: one that was refused sends the next four ticks later, and the charge
    /// starts again from it).
    pub(super) fn guest_riptide_used(&mut self, conn: u32, off_hand: bool) {
        // Bounds of the guest's spin strength, not a sample of any player's random: the guest
        // client draws its own stream, so a random-valued effect cannot be previewed from one
        // draw here. The upper bound decides whether the item is a Riptide trident.
        let strength = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .and_then(|g| {
                let stack = if off_hand {
                    g.offhand.as_ref()?
                } else {
                    g.inventory.get(g.selected)?.as_ref()?
                };
                if &*stack.item != "minecraft:trident" || self.trident_next_damage_will_break(stack)
                {
                    return None;
                }
                Some(self.trident_spin_strength_bounds(stack).1)
            })
            .unwrap_or(0.0);
        let riptide = strength.is_finite() && strength > 0.0;
        let wet = riptide && self.guest_may_be_wet(conn);
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let _ = host.hub.update_guest(conn, |g| {
            // Counted from the tick the hub heard the use in.
            let since = g.record.as_deref().and_then(|record| record.used_at());
            g.riptide_charge = since.filter(|_| riptide).map(|since| Charge {
                since,
                strength: f64::from(strength),
                off_hand,
                wet,
            });
        });
    }

    /// ServerboundPlayerActionPacket RELEASE_USE_ITEM from guest `conn`, before the server's own
    /// release: the charge ends, in a launch the client may have made when it lasted
    /// (`Charge::full`) and was raised wet, a Riptide trident is still in that hand
    /// ([`Self::charged_trident`]) and not one use from breaking, the player rides nothing and may
    /// be wet. The launch is that trident's level. Whether the server's copy spins is its own
    /// matter.
    pub(super) fn guest_riptide_released(&mut self, conn: u32) {
        let Some(charge) = self
            .lan
            .as_mut()
            .and_then(|host| host.hub.update_guest(conn, |g| g.riptide_charge.take()))
            .flatten()
        else {
            return;
        };
        let bounds = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .filter(|g| charge.wet && g.vehicle.is_none())
            .and_then(|g| {
                let stack = Self::charged_trident(g, &charge)?;
                if self.trident_next_damage_will_break(stack) {
                    return None;
                }
                Some(self.trident_spin_strength_bounds(stack))
            });
        let Some((low, high)) = bounds else {
            return;
        };
        if !low.is_finite() || !high.is_finite() || high <= 0.0 || !self.guest_may_be_wet(conn) {
            return;
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let _ = host.hub.update_guest(conn, |g| {
            // The tick the hub heard the release in.
            let Some(at) = g.record.as_deref().and_then(|record| record.released_at()) else {
                return;
            };
            // `ServerboundClientTickEndPacket` came with 1.21.2.
            let ends_ticks = (g.sender.client_release())
                .is_none_or(|version| !version.at_most(ServerVersion::V1_21_1));
            if charge.full(at, ends_ticks) {
                let (strength, lift) = (f64::from(high), g.on_ground);
                // The hub's speed bound uses the upper bound, which any honest draw obeys.
                g.riptide_launch = Some(Told {
                    at,
                    strength,
                    lift,
                    from: g.position,
                    look: None,
                });
                // A launch is only recorded for the replay when the component's value is
                // certain; a random-valued component is not authorized from one preview draw.
                if low == high
                    && let Some(record) = g.record.as_deref_mut()
                {
                    record.launched(strength, lift);
                }
            }
        });
    }
}

/// A launch whose spin is over tells the hub nothing more.
fn drop_spent_launch(g: &mut Guest) {
    if let (Some(launch), Some(record)) = (g.riptide_launch, g.record.as_deref())
        && launch.over(record.ended())
    {
        g.riptide_launch = None;
    }
}

/// Ticks after its last attached firework in which a client may not have heard it ended, once it
/// has answered a ping sent after.
const BOOST_LAG: u64 = 5;

/// Whether a client that answered the pings up to server tick `answered` may, at tick `now`, still
/// fly with the firework last attached on tick `last`: it hasn't answered one from after its end,
/// and is owed no longer than a slow client is ([`UNANSWERED`]).
fn boost_unheard(last: u64, now: u64, answered: Option<u64>) -> bool {
    now.saturating_sub(last) <= UNANSWERED && answered.is_none_or(|seen| seen <= last + BOOST_LAG)
}

#[cfg(test)]
mod tests {
    use horizon_client::lan::entity::EntityState;
    use horizon_client::lan::guest::Guest;
    use horizon_client::lan::prediction::excuse::{entity_near, player_near};

    /// The scan `excused` ran over the entities before `entity_near`, verbatim.
    fn old_entity(entities: &[EntityState], own: i32, at: [f64; 3], slack: f64) -> bool {
        let close = |p: [f64; 3]| {
            let r = 3.0 + slack;
            (p[0] - at[0]).abs() <= r
                && (p[2] - at[2]).abs() <= r
                && (-3.0 - slack..=4.0 + slack).contains(&(p[1] - at[1]))
        };
        entities.iter().any(|e| {
            e.id != own
                && !matches!(
                    e.kind.as_str(),
                    "minecraft:item" | "minecraft:experience_orb"
                )
                && close(e.position)
        })
    }

    /// xorshift64*: a fixed stream, so a failure reruns the same inputs.
    struct Rng(u64);

    impl Rng {
        fn next_u64(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next_u64() % n
        }

        /// A multiple of 1/8 in `[-n/8, n/8]`: every edge of the box (multiples of 1/4) is exact.
        fn step(&mut self, n: i64) -> f64 {
            (self.below(2 * n as u64 + 1) as i64 - n) as f64 * 0.125
        }

        /// An offset from the guest: half the time on or next to an edge of the box.
        fn offset(&mut self, edges: [f64; 4]) -> f64 {
            if self.below(2) == 0 {
                edges[self.below(4) as usize] + self.step(2)
            } else {
                self.step(160)
            }
        }
    }

    fn entity(rng: &mut Rng, at: [f64; 3], slack: f64) -> EntityState {
        const KINDS: [&str; 4] = [
            "minecraft:item",
            "minecraft:experience_orb",
            "minecraft:zombie",
            "minecraft:pig",
        ];
        let r = 3.0 + slack;
        let xz = [r, -r, r, -r];
        let y = [-3.0 - slack, 4.0 + slack, -3.0 - slack, 4.0 + slack];
        let off = [rng.offset(xz), rng.offset(y), rng.offset(xz)];
        EntityState {
            id: rng.below(6) as i32,
            kind: KINDS[rng.below(4) as usize].to_string(),
            position: [at[0] + off[0], at[1] + off[1], at[2] + off[2]],
            ..Default::default()
        }
    }

    fn guest(conn: u32, position: [f64; 3]) -> Guest {
        use horizon_client::lan::{Joined, PlayerSender};
        use std::sync::{Arc, atomic::AtomicI32, mpsc};
        let (tx, _rx) = mpsc::channel();
        let mut g = Guest::new(
            Joined {
                conn,
                uuid: u128::from(conn),
                name: format!("p{conn}"),
                properties: Vec::new(),
                info: horizon_protocol::packets::configuration::ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            conn as i32,
            position,
            2,
        );
        g.placed = true;
        g
    }

    /// A glide alone excuses nothing: its turns are logged and no more, and so are the
    /// `GLIDE_LANDING` ticks after one ended on the ground the server saw (a vanilla client glides
    /// on until the server's flag reaches it). One that ended in the air counts at once, as does the
    /// landing once the window has passed. A firework excuses, attached or (in a glide) lately, and
    /// so does a riptide in a glide.
    #[test]
    fn a_glide_alone_is_logged_not_excused() {
        use horizon_client::lan::prediction::excuse::{Firework, Judged, Live, judge};
        use horizon_client::lan::prediction::launch::Told;
        use horizon_client::lan::prediction::{Over, Played};
        use horizon_client::world::World;
        let world = World::new(horizon_world::registry::BlockStateId(0), 0);
        let mut g = guest(1, [0.5, 64.0, 0.5]);
        g.sent_chunks
            .extend((-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))));
        // The replay glided, which alone makes no glide of a turn.
        let glided = Played {
            offset: 1.0,
            candidate: 0,
            ground: false,
            off: [0.0, 1.0, 0.0],
            moved: 1.0,
            client: [0.0, 1.0, 0.0],
            state: Played::GLIDING,
            input: 0,
            at: [0.5, 65.0, 0.5],
            velocity: [0.0; 3],
        };
        let over = Over {
            ticks: 1,
            worst: 1.0,
            at_worst: Some(glided),
            moved: true,
            gross: 1,
            ..Over::default()
        };
        let judged = |g: &Guest, attached, lately| {
            let live = Live {
                g,
                world: &world,
                entities: &[],
                guests: &[],
                disguised: &Default::default(),
            };
            let firework = Firework { attached, lately };
            judge(Some(&over), &live, firework, false).0
        };
        let plain = |g: &Guest| judged(g, false, false);
        assert_eq!(plain(&g), Judged::Counted, "no glide");
        // With no gross tick, a replay that glided is a glide's turn whatever the server says.
        let live = Live {
            g: &g,
            world: &world,
            entities: &[],
            guests: &[],
            disguised: &Default::default(),
        };
        let slight = Over { gross: 0, ..over };
        let judged_slight = judge(Some(&slight), &live, Default::default(), false).0;
        assert_eq!(judged_slight, Judged::Glide, "the replay alone glided");
        assert_eq!(judged(&g, true, false), Judged::Excused, "a firework");
        assert_eq!(
            judged(&g, false, true),
            Judged::Counted,
            "one lately, no glide"
        );
        g.fall_flying = true;
        assert_eq!(plain(&g), Judged::Glide);
        assert_eq!(judged(&g, false, true), Judged::Excused, "one lately");
        g.riptide_launch = Some(Told {
            at: 0,
            strength: 3.0,
            lift: false,
            from: [0.5, 64.0, 0.5],
            look: None,
        });
        assert_eq!(plain(&g), Judged::Excused, "a riptide in a glide");
        g.riptide_launch = None;
        g.end_glide();
        assert_eq!(plain(&g), Judged::Counted, "ended in the air");
        g.fall_flying = true;
        g.glide_support = true;
        g.end_glide();
        assert_eq!(plain(&g), Judged::Glide, "landed");
        g.glide_landing = 0;
        assert_eq!(plain(&g), Judged::Counted, "a while after");
    }

    /// Another player a block away excuses a guest's moves (it may push it), but not one in
    /// spectator mode: a spectator pushes no one, and the guest's client doesn't even have it.
    #[test]
    fn a_spectator_near_a_player_excuses_nothing() {
        use horizon_client::lan::guest::{SPECTATOR, SURVIVAL};
        let at = [0.5, 64.0, 0.5];
        let mut guests = vec![guest(1, at), guest(2, [1.5, 64.0, 0.5])];
        assert!(player_near(&guests[0], &guests, at, 0.0));
        guests[1].change_game_mode(SPECTATOR);
        assert!(!player_near(&guests[0], &guests, at, 0.0));
        guests[1].change_game_mode(SURVIVAL);
        assert!(player_near(&guests[0], &guests, at, 0.0));
        // Only another player counts, in the same level and placed.
        assert!(!player_near(&guests[0], &guests[..1], at, 0.0));
        guests[1].dimension = "minecraft:the_nether".into();
        assert!(!player_near(&guests[0], &guests, at, 0.0));
    }

    #[test]
    fn entity_near_matches_the_scan_it_replaced() {
        const SLACKS: [f64; 6] = [0.0, 0.25, 0.5, 1.5, 3.0, 16.0];
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let (mut yes, mut no) = (0, 0);
        for seed in 0..2_000 {
            let slack = SLACKS[rng.below(6) as usize];
            let at = [rng.step(160), rng.step(160), rng.step(160)];
            let n = rng.below(40) as usize;
            let entities: Vec<EntityState> = (0..n).map(|_| entity(&mut rng, at, slack)).collect();
            for own in 0..6 {
                let new = entity_near(&entities, own, at, slack);
                let old = old_entity(&entities, own, at, slack);
                assert_eq!(new, old, "seed {seed}, own {own}, at {at:?}, slack {slack}");
                if new {
                    yes += 1;
                } else {
                    no += 1;
                }
            }
        }
        assert!(yes > 0 && no > 0, "the inputs must give both answers");
    }

    #[test]
    fn box_edges_are_inclusive_and_own_and_drops_are_skipped() {
        let at = [0.0, 0.0, 0.0];
        let zombie = |id, position| EntityState {
            id,
            kind: "minecraft:zombie".to_string(),
            position,
            ..Default::default()
        };
        let s = 0.5;
        assert!(entity_near(&[zombie(1, [3.5, 0.0, 0.0])], 0, at, s));
        assert!(!entity_near(&[zombie(1, [3.625, 0.0, 0.0])], 0, at, s));
        assert!(entity_near(&[zombie(1, [0.0, 4.5, 0.0])], 0, at, s));
        assert!(!entity_near(&[zombie(1, [0.0, 4.625, 0.0])], 0, at, s));
        assert!(entity_near(&[zombie(1, [0.0, -3.5, 0.0])], 0, at, s));
        assert!(!entity_near(&[zombie(1, [0.0, -3.625, 0.0])], 0, at, s));
        // The guest's own entity, and items and orbs, never excuse.
        assert!(!entity_near(&[zombie(7, [0.0, 0.0, 0.0])], 7, at, s));
        let item = EntityState {
            kind: "minecraft:item".to_string(),
            ..zombie(2, [0.0, 0.0, 0.0])
        };
        assert!(!entity_near(&[item], 0, at, s));
    }

    /// An entity that can't move a vanilla client's player excuses nothing: beside one, the moves
    /// count. One that can, or whose kind isn't known, still does.
    #[test]
    fn only_entities_that_can_move_a_player_excuse_its_moves() {
        let at = [0.0, 64.0, 0.0];
        let near = |kind: &str| {
            let e = EntityState {
                id: 1,
                kind: kind.to_string(),
                position: [1.0, 64.0, 0.5],
                ..Default::default()
            };
            entity_near(&[e], 0, at, 0.0)
        };
        for inert in [
            "painting",
            "item_frame",
            "glow_item_frame",
            "marker",
            "block_display",
            "item_display",
            "text_display",
            "interaction",
            "leash_knot",
            "cushion",
            "armor_stand",
            "bat",
            "arrow",
            "spectral_arrow",
            "trident",
            "snowball",
            "egg",
            "ice_ball",
            "ender_pearl",
            "eye_of_ender",
            "experience_bottle",
            "splash_potion",
            "lingering_potion",
            "fireball",
            "small_fireball",
            "dragon_fireball",
            "wither_skull",
            "wind_charge",
            "breeze_wind_charge",
            "llama_spit",
            "area_effect_cloud",
            "lightning_bolt",
            "evoker_fangs",
            "falling_block",
            "tnt",
            "ominous_item_spawner",
        ] {
            let kind = format!("minecraft:{inert}");
            assert!(!near(&kind), "{kind} excused the moves beside it");
        }
        for moving in [
            "minecraft:cow",
            "minecraft:parrot",
            "minecraft:player",
            "minecraft:mannequin",
            "minecraft:oak_boat",
            "minecraft:bamboo_chest_raft",
            "minecraft:shulker",
            "minecraft:firework_rocket",
            "minecraft:fishing_bobber",
            "example:drone",
            "minecraft:command_block_minecart",
            "minecraft:spawner_minecart",
            "minecraft:hopper_minecart",
            "minecraft:tnt_minecart",
            "minecraft:furnace_minecart",
            "minecraft:chest_minecart",
            "minecraft:minecart",
            "minecraft:end_crystal",
            "minecraft:shulker_bullet",
        ] {
            assert!(
                near(moving),
                "{moving} no longer excuses the moves beside it"
            );
        }
    }

    /// A riptide spin bounces off any living entity on the client: while the launch the client told
    /// of may spin, an armor stand or a bat beside it excuses the moves.
    #[test]
    fn a_riptide_spin_excuses_beside_what_it_bounces_off() {
        use horizon_client::lan::prediction::Over;
        use horizon_client::lan::prediction::excuse::{Judged, Live, judge};
        use horizon_client::lan::prediction::launch::Told;
        use horizon_client::world::World;
        let world = World::new(horizon_world::registry::BlockStateId(0), 0);
        let mut g = guest(1, [0.5, 64.0, 0.5]);
        g.sent_chunks
            .extend((-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))));
        let over = Over {
            ticks: 1,
            worst: 1.0,
            moved: true,
            ..Over::default()
        };
        let excused = |g: &Guest, kind: &str| {
            let entities = [EntityState {
                id: 9,
                kind: kind.to_string(),
                position: [1.5, 64.0, 0.5],
                ..Default::default()
            }];
            let live = Live {
                g,
                world: &world,
                entities: &entities,
                guests: &[],
                disguised: &Default::default(),
            };
            judge(Some(&over), &live, Default::default(), false).0 == Judged::Excused
        };
        assert!(!excused(&g, "minecraft:armor_stand"), "no spin");
        g.riptide_launch = Some(Told {
            at: 0,
            strength: 3.0,
            lift: false,
            from: [0.5, 64.0, 0.5],
            look: None,
        });
        assert!(excused(&g, "minecraft:armor_stand"));
        assert!(excused(&g, "minecraft:bat"));
        assert!(!excused(&g, "minecraft:arrow"), "not living");
    }

    #[test]
    fn standing_on_top_of_a_happy_ghast_is_excused() {
        let at = [10.0, 68.0, -5.0];
        let ghast = EntityState {
            id: 7,
            kind: "minecraft:happy_ghast".to_string(),
            position: [10.0, 64.0, -5.0], // 4.0 blocks below player feet
            ..Default::default()
        };
        assert!(entity_near(&[ghast], 1, at, 0.0));
    }
}
