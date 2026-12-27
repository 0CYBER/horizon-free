//! The movement record's upkeep on the server's hub (docs/anticheat.md): while the anticheat's
//! prediction runs, each guest's client ticks (its moves, and its pongs to the ping that ends each server
//! tick) go into its record (`lan::prediction::record`), which the engine's movement replay plays again.
use super::hub::Hub;
use super::prediction::record::Worn;
use super::prediction::window::{
    CombatEventKind, CombatantState, CrystalState, EquipSwapCause, Participant,
};
use super::recorder::Recorder;
use horizon_anticheat::Check;

impl Hub {
    /// Whether the prediction records the players' client ticks.
    pub fn recording(&self) -> bool {
        self.anticheat
            .as_deref()
            .is_some_and(|ac| ac.config.runs(Check::Prediction) || ac.config.runs(Check::Blatant))
    }

    /// A move packet from guest `i`, as it came: the prediction's record of the client tick.
    pub(super) fn anticheat_moved(
        &mut self,
        i: usize,
        pos: Option<[f64; 3]>,
        rot: Option<(f32, f32)>,
        flags: u8,
    ) {
        let tick = self.ticks;
        let record_ticks = self.recording();
        self.guests.update(i, |g| {
            let p = pos.unwrap_or(g.position);
            let (yaw, pitch) = rot.unwrap_or((g.yaw, g.pitch));
            let sample = horizon_anticheat::HistorySample {
                tick,
                pos: p,
                vel: [
                    (p[0] - g.position[0]) as f32,
                    (p[1] - g.position[1]) as f32,
                    (p[2] - g.position[2]) as f32,
                ],
                yaw,
                pitch,
                dyaw: yaw - g.yaw,
                dpitch: pitch - g.pitch,
                on_ground: flags & 1 != 0,
            };
            g.anticheat.history.push(sample);
            let carried = g.vehicle.is_some() || g.fall_flying || g.creative() || g.spectator();
            if carried || g.awaiting_teleport.is_some() {
                g.anticheat.hop.forget();
            } else {
                let tick = g.anticheat.digs.client_ticks();
                (g.anticheat.hop).moved(pos.map(|p| p[1]), flags & 1 != 0, tick);
            }
            if g.awaiting_teleport.is_none() {
                let dims = g.dimensions();
                g.anticheat
                    .target_history
                    .push(horizon_anticheat::combat::TargetPosSample {
                        tick,
                        pos: p,
                        half_width: f64::from(dims.width) * 0.5,
                        height: f64::from(dims.height),
                    });
            }
            if record_ticks {
                g.record.get_or_insert_default().moved(pos, rot, flags);
            }
        });
    }

    /// ServerboundPongPacket: the client has handled every packet of the server tick `id` (the ping
    /// [`Hub::anticheat_ping`] sent at its end).
    /// True when the pong answers one of the record's pings (not a mod's).
    pub(super) fn anticheat_pong(&mut self, i: usize, id: i32) -> bool {
        let ticks = self.ticks;
        let mut heard = false;
        if self.recording() {
            self.guests.update(i, |g| {
                // Ids are server ticks, cut to 32 bits.
                // A region transfer carries the record and any outstanding pings.
                // Its source may have run ahead of this region's deadline clock.
                let record = g.record.get_or_insert_default();
                let sent = record.last_pinged().unwrap_or(ticks);
                heard = record.pong(u64::from(id as u32), sent);
            });
        }
        heard
    }

    /// The end of a server tick, after everything it sent: a ping whose id is the tick to each
    /// player in the world, so the prediction knows from which client tick on that tick's packets
    /// were in effect.
    pub fn anticheat_ping(&mut self) {
        if !self.recording() {
            return;
        }
        // What the tick sent the players that changes their movement went out before this ping.
        // A shared hub visits each dimension in a server tick. Only the player's
        // own dimension sends the ping. The server and region tick loops own the clock.
        let ticks = self.ticks;
        let dimension = &self.config.dimension;
        let ping = horizon_protocol::packets::play::Clientbound::Ping(
            horizon_protocol::packets::configuration::Ping {
                id: ticks as u32 as i32,
            },
        );
        self.guests.update_all(|g| {
            if g.dimension != dimension.as_str() {
                return;
            }
            let changes = g
                .changes
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // The ping below goes to the players in the world.
            let placed = g.placed;
            let dead = g.dead;
            if let Some(record) = g.record.as_deref_mut() {
                for (change, worn) in changes.drain(..) {
                    record.changed(ticks, change);
                    if let Some(worn) = worn {
                        record.wore(worn);
                    }
                }
                if dead {
                    record.made_anew();
                } else if !record.started()
                    && let Some(body) = g.motion.as_deref()
                {
                    record.start(Worn::Attributes(Box::new(body.attributes.clone())));
                    record.start(Worn::Effects(body.status.clone()));
                }
                if placed {
                    // A player can change dimension between the two passes.
                    if record.last_pinged().is_some_and(|last| last >= ticks) {
                        return;
                    }
                    record.pinged(ticks);
                    if g.awaiting_teleport.is_some() && g.teleport_barrier_ping.is_none() {
                        g.teleport_barrier_ping = Some(ticks);
                    }
                }
            }
            if placed {
                g.send(&ping);
            }
        });
    }

    /// Whether the anticheat flag-window recorder is active on this hub.
    pub fn recorder_active(&self) -> bool {
        // The rings are fed by the movement replay: with it off there are none.
        self.recording()
            && self
                .anticheat
                .as_deref()
                .and_then(|ac| ac.recorder.as_deref())
                .is_some_and(|r| r.recording())
    }

    /// Records a server-timed PvP / crystal combat event on `conn`'s rolling ring.
    pub fn record_combat_event(
        &mut self,
        conn: u32,
        kind: CombatEventKind,
        focus_block: Option<[i32; 3]>,
        other: Option<Participant>,
    ) {
        let tick = self.ticks;
        if let Some(recorder) = self
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.as_deref_mut())
        {
            recorder.combat_event(conn, tick, kind, focus_block, other);
        }
    }

    /// An attack that was dropped. Nothing of the target goes in: the attacker may not be
    /// able to see it or reach it.
    pub fn record_rejected_attack(&mut self, i: usize, target: i32) {
        if !self.recorder_active() {
            return;
        }
        let g = &self.guests[i];
        let kind = CombatEventKind::Attack {
            target_id: target,
            target_uuid: None,
            target_kind: "rejected".to_owned(),
            target_pos: None,
            attacker_pos: g.position,
            yaw: g.yaw,
            pitch: g.pitch,
            jab: false,
        };
        let conn = g.conn;
        self.record_combat_event(conn, kind, None, None);
    }

    /// [`super::recorder::Recorder::watch`].
    #[doc(hidden)]
    pub fn watch_combat(&mut self, conn: u32) {
        if let Some(r) = self
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.as_deref_mut())
        {
            r.watch(conn);
        }
    }

    /// [`super::recorder::Recorder::combatants_of`].
    #[doc(hidden)]
    pub fn combatants_of(&self, conn: u32) -> Vec<u128> {
        self.anticheat
            .as_deref()
            .and_then(|ac| ac.recorder.as_deref())
            .map_or_else(Vec::new, |r| r.combatants_of(conn))
    }

    /// Guest `conn` hit `victim`.
    pub fn record_hit(&mut self, conn: u32, victim: Participant) {
        let tick = self.ticks;
        if let Some(recorder) = self
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.as_deref_mut())
        {
            recorder.note_hit(conn, tick, victim);
        }
    }

    /// Notes that `other` was recently involved in combat with `conn`.
    pub fn record_note_combatant(&mut self, conn: u32, other: Participant) {
        let tick = self.ticks;
        if let Some(recorder) = self
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.as_deref_mut())
        {
            recorder.note_combatant(conn, tick, other);
        }
    }

    /// Records deduplicated health + absorption changes for guest `conn`.
    pub fn record_guest_vitals(&mut self, conn: u32) {
        let Some(recorder) = self
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.as_deref_mut())
        else {
            return;
        };
        if !recorder.recording() {
            return;
        }
        let Some(g) = self.guests.iter().find(|g| g.conn == conn) else {
            return;
        };
        let health = g.health;
        let absorption = g.motion.as_deref().map_or(0.0, |m| m.health.absorption());
        recorder.vitals(conn, self.ticks, health, absorption);
    }

    /// Records deduplicated armor + offhand changes for guest `conn` (zero-alloc when unchanged).
    pub fn record_guest_equip(&mut self, conn: u32, cause: EquipSwapCause) {
        let Some(recorder) = self
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.as_deref_mut())
        else {
            return;
        };
        if !recorder.recording() {
            return;
        }
        let Some(g) = self.guests.iter().find(|g| g.conn == conn) else {
            return;
        };
        fn slot(s: Option<&crate::items::ItemStack>) -> Option<(&str, u16)> {
            s.map(|i| (i.item.as_ref(), u16::try_from(i.count).unwrap_or(u16::MAX)))
        }
        let slots = [
            slot(g.armor[0].as_ref()),
            slot(g.armor[1].as_ref()),
            slot(g.armor[2].as_ref()),
            slot(g.armor[3].as_ref()),
            slot(g.offhand.as_ref()),
        ];
        recorder.equip(conn, self.ticks, slots, cause);
    }

    /// Whether `conn` has recent PvP or crystal combat activity in its rolling ring.
    pub fn has_recent_pvp(&self, conn: u32) -> bool {
        self.anticheat
            .as_deref()
            .and_then(|ac| ac.recorder.as_deref())
            .is_some_and(|r| r.has_recent_pvp(conn, self.ticks))
    }

    /// Records a PvP/crystal death and triggers correlated participant windows.
    pub fn record_pvp_death(
        &mut self,
        victim_conn: u32,
        pos: [f64; 3],
        killer_uuid: Option<u128>,
        killer_entity: Option<i32>,
        damage_type: &str,
    ) {
        let tick = self.ticks;
        let dim = &self.config.dimension;
        let nearby: Vec<u32> = self
            .guests
            .iter()
            .filter(|g| {
                g.conn != victim_conn
                    && g.placed
                    && !g.spectator()
                    && g.dimension == *dim
                    && dist_sq(g.position, pos) <= 24.0 * 24.0
            })
            .map(|g| g.conn)
            .collect();
        if let Some(recorder) = self
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.as_deref_mut())
        {
            recorder.pvp_death(super::recorder::PvpDeath {
                victim_conn,
                tick,
                pos,
                killer_uuid,
                killer_entity,
                damage_type,
                nearby_conns: &nearby,
            });
        }
    }

    /// Emits adaptive-rate (20 Hz during combat, 5 Hz idle) nearby-combatant + end-crystal
    /// snapshots for placed players in this dimension when any other player or crystal is within
    /// 24 blocks. Zero allocations when solo or between 5 Hz ticks.
    pub fn record_nearby_combatants(&mut self, crystals: &[CrystalState]) {
        // Out of the hub for the pass, which also asks the hub who sees whom.
        let Some(mut ac) = self.anticheat.take() else {
            return;
        };
        if let Some(recorder) = ac.recorder.as_deref_mut()
            && recorder.recording()
        {
            self.combatant_snapshots(recorder, crystals);
        }
        self.anticheat = Some(ac);
    }

    fn combatant_snapshots(&self, recorder: &mut Recorder, crystals: &[CrystalState]) {
        let tick = self.ticks;
        let dim = &self.config.dimension;
        let radius_sq = 24.0 * 24.0;
        for g in self.guests.iter() {
            if !g.placed || g.spectator() || g.dimension != *dim {
                continue;
            }
            if !recorder.wants_combatants(g.conn, tick) {
                continue;
            }
            let pos = g.position;
            let has_other_player = self.guests.iter().any(|o| {
                o.conn != g.conn
                    && o.placed
                    && !o.spectator()
                    && o.dimension == *dim
                    && dist_sq(o.position, pos) <= radius_sq
                    && self.viewer_sees_guest(g, o)
            });
            let has_crystal = crystals.iter().any(|c| dist_sq(c.pos, pos) <= radius_sq);
            if !has_other_player && !has_crystal {
                recorder.scanned_combatants(g.conn, tick);
                continue;
            }
            let players: Vec<CombatantState> = self
                .guests
                .iter()
                .filter(|o| {
                    o.conn != g.conn
                        && o.placed
                        && !o.spectator()
                        && o.dimension == *dim
                        && dist_sq(o.position, pos) <= radius_sq
                        && self.viewer_sees_guest(g, o)
                })
                .map(|o| {
                    let vel = o.motion.as_deref().map_or([0.0f32; 3], |m| {
                        [
                            m.velocity.x as f32,
                            m.velocity.y as f32,
                            m.velocity.z as f32,
                        ]
                    });
                    let absorption = o.motion.as_deref().map_or(0.0, |m| m.health.absorption());
                    let state_bits = u8::from(o.sneaking)
                        | (u8::from(o.sprinting) << 1)
                        | (u8::from(o.fall_flying) << 2)
                        | (u8::from((o.living_flags & 1) != 0) << 3)
                        | (u8::from(o.on_ground) << 4)
                        | (u8::from(o.dead) << 5);
                    CombatantState {
                        entity_id: o.entity_id,
                        uuid: o.uuid,
                        pos: o.position,
                        vel,
                        yaw: o.yaw,
                        pitch: o.pitch,
                        health: o.health,
                        absorption,
                        state_bits,
                    }
                })
                .collect();
            let near_crystals: Vec<CrystalState> = crystals
                .iter()
                .copied()
                .filter(|c| dist_sq(c.pos, pos) <= radius_sq)
                .collect();
            recorder.combatants(g.conn, tick, players, near_crystals);
        }
    }
}

fn dist_sq(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}
