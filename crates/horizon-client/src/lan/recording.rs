//! The movement record's upkeep on the server's hub (docs/anticheat.md): while the anticheat's
//! prediction runs, each guest's client ticks (its moves, and its pongs to the ping that ends each server
//! tick) go into its record (`lan::prediction::record`), which the engine's movement replay plays again.
use super::hub::Hub;
use super::prediction::record::Worn;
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
        if self.recording() {
            self.guests.update(i, |g| {
                g.record.get_or_insert_default().moved(pos, rot, flags);
            });
        }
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
                }
            }
            if placed {
                g.send(&ping);
            }
        });
    }
}
