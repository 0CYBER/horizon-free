//! Sleep: `tell_sleeper` and `tick_sleep`.
//! Moved out of game.rs for #11857.

use super::{Game, Instant, Mapping, Screen, Vec3, tick_sleep_timer};

impl Game<'_> {
    /// A translated message for the player the game acts for: `overlay` is
    /// `sendOverlayMessage` (the action bar), else `sendSystemMessage` (chat).
    /// A guest gets a packet, so its own client translates it.
    pub(super) fn tell_sleeper(&mut self, key: &str, fallback: &str, overlay: bool) {
        if self.lan_acting.is_some() {
            self.guest_packets
                .push(horizon_protocol::packets::play::Clientbound::SystemChat(
                    horizon_protocol::packets::play::SystemChat {
                        content: horizon_protocol::text::translatable(key, &[]),
                        overlay,
                    },
                ));
        } else if overlay {
            self.message = Some((self.translate_with_fallback(key, fallback), Instant::now()));
        } else {
            self.system_message(horizon_client::text::Text::translate(key, &[]));
        }
    }

    pub(super) fn tick_sleep(&mut self) {
        self.sleep_timer = tick_sleep_timer(self.sleep_timer, self.sleeping.is_some());
        if let Some(head) = self.sleeping {
            // LivingEntity.tick's checkBedExists: a sleeper whose bed is
            // gone gets up.
            let bed = self.world.block(head[0], head[1], head[2]);
            let bed_gone = !self.res.facts().get(bed).name.ends_with("_bed");
            // Vanilla has no Shift wake-up: the chat screen's capitals must
            // not get the sleeper up.
            let wake_immediately = bed_gone
                || self
                    .player
                    .as_ref()
                    .is_none_or(|p| p.health.dead_or_dying());
            // `Player.tick` (server side): a bed still standing whose bed
            // rule no longer lets the sleeper sleep stops the sleep without
            // the immediate fade, ahead of the living-entity continuation
            // check. A missing bed stays the immediate wake above.
            let bed_rule_refuses = !bed_gone && !self.bed_can_sleep_now(head);
            if wake_immediately
                || bed_rule_refuses
                || (self.screen != Screen::Chat && self.keys.held(Mapping::Sneak))
            {
                self.wake_up(wake_immediately, true);
                return;
            }
            // setPosToBed: the bed's top (`getSleepHeight`) and 0.125 above
            // it. A sleeper whose bed no longer gives a shape to lie on stays
            // where it is: vanilla only ever places a sleeper when it starts.
            let at = self.sleeping_position(head);
            if let (Some(p), Some(at)) = (self.player.as_mut(), at) {
                p.position = at;
                p.velocity = Vec3::ZERO;
                p.pitch = 0.0;
            }
            // LivingEntity.tick: a sleeper's xRot is 0.
            self.pitch = 0.0;
            self.snap_player_model_rotation();
        }
        // ServerLevel.tick: once enough of the players have slept 100 ticks,
        // skip to morning if `advance_time` is on, wake everyone, and
        // resetWeatherCycle if `advance_weather` is on and it is raining.
        if self.enough_slept() {
            if self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::ADVANCE_TIME)
            {
                // SleepFinishedTimeEvent on the level's own clock (game/world/wake_time.rs): None
                // when a mod canceled, so `native_time_skip` is not asked, or no time fits.
                if let Some((clock, t, target)) = self.sleep_finished_move() {
                    let mut cancel = false;
                    self.native_time_skip(self.dim.id(), t, target, "sleep", &mut cancel);
                    if !cancel {
                        self.set_command_clock_time(&clock, target);
                    }
                }
            }
            // Level.isRaining: the rain level is above 0.2.
            if self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::ADVANCE_WEATHER)
                && self.weather_levels(1.0).0 > 0.2
            {
                self.world.weather.raining = false;
                self.world.weather.thundering = false;
                self.world.weather.rain_time = 0;
                self.world.weather.thunder_time = 0;
            }
            if self.sleeping.is_some() {
                self.wake_up(false, false);
            }
            self.wake_guests();
            // The resident regions wake their players on their next tick.
            if let Some(h) = self.lan.as_mut() {
                let dim = self.dim.id();
                h.hub.request_wake(dim);
                h.hub.set_away_sleep(dim, (0, 0, 0));
            }
            // SleepStatus.removeAllSleepers: waking everyone is not announced.
            self.sleep_seen.1 = 0;
        }
    }
}
