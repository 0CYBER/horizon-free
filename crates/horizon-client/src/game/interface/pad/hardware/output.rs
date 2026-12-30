impl Game<'_> {
    /// Controllers are turned off: dropping the pads' outputs frees their triggers (and the
    /// Xbox pad's handle).
    pub(super) fn pad_output_off(&mut self) {
        self.pad.devices.sdl_motor.stop();
        self.pad.devices.output = None;
        self.pad.devices.drop_xbox_output();
        self.pad.devices.shown = None;
        self.pad.devices.vibration_off = true;
        self.pad.devices.rumbles.stop(|_| true);
    }

    /// After each poll: a pad's own output opens once this window has the pad in hand, then
    /// shows what the game is doing; vibrations that are over stop.
    pub(super) fn pad_output_frame(&mut self) {
        if self.pad.devices.dualsense
            && self.pad.in_use
            && self.pad_has_window()
            && self.pad.devices.output.is_none()
        {
            self.pad.devices.output = Some(horizon_dualsense::Link::start());
        }
        if self.pad.devices.xbox
            && self.pad.in_use
            && self.pad_has_window()
            && self.pad.devices.xbox_output.is_none()
        {
            self.pad.devices.xbox_output = Some(xbox::Link::start(self.pad.devices.xbox_target));
        }
        self.pad_haptics();
        self.pad_show();
        self.pad.devices.rumbles.retain_playing(Instant::now());
        self.pad.devices.vibration_off = !self.settings.controller.vibration;
        if self.pad.devices.vibration_off || !self.pad_has_window() {
            self.pad.devices.sdl_motor.stop();
        } else {
            let source = self.pad.source();
            let solo = self.pad.feed.is_none() && self.pad.devices.sdl_only;
            self.pad.devices.sdl_motor.follow(source, solo);
            #[cfg(windows)]
            if let Some(gilrs) = self.pad.devices.gilrs.as_mut() {
                self.pad
                    .devices
                    .sdl_motor
                    .resume(&mut self.pad.devices.rumbles, gilrs, source);
            }
        }
        if self.pad.devices.vibration_off {
            self.pad.devices.rumbles.stop(|_| true);
        }
    }

    /// The Xbox pad's HID output, while it is the active pad, open, and this window has focus
    /// (another game on the same pad keeps it otherwise).
    fn pad_xbox_output(&self) -> Option<&xbox::Link> {
        let output = self.pad.devices.xbox_output.as_ref()?;
        (self.pad.devices.xbox && self.pad_has_window() && output.open().is_some())
            .then_some(output)
    }

    /// The DualSense's HID output, while it is the active pad, open, and this window has focus
    /// (another game on the same pad keeps it otherwise).
    fn pad_output(&self) -> Option<&horizon_dualsense::Link> {
        let output = self.pad.devices.output.as_ref()?;
        (self.pad.devices.dualsense && self.pad_has_window() && output.open().is_some())
            .then_some(output)
    }

    /// What the pads show: while playing, the DualSense's triggers feel what their actions do; in
    /// menus, paused, unfocused or with another pad active, they are free. A DualShock 4 shows the
    /// same lightbar colour in its own report. A routed player (a splitscreen guest, or P1 while
    /// the router holds every pad) has no output of its own here: its game still works the colour
    /// out, and `PadRouter::play_light` sends it through the router's link.
    fn pad_show(&mut self) {
        let routed = self.pad.feed.is_some() && self.pad.devices.gilrs.is_none();
        if self.pad.devices.output.is_none() && self.pad.devices.xbox_output.is_none() && !routed {
            return;
        }
        // The lightbar follows the player; menus keep the last colour.
        let in_world = self.title.is_none();
        let lightbar = match self.player.as_mut().filter(|_| in_world) {
            Some(p) => {
                let max = p.attribute("minecraft:max_health").unwrap_or(20.0) as f32;
                let health = p.health.health() / max.max(1.0);
                self.settings
                    .controller
                    .lightbar
                    .colour(health, self.dim.id())
            }
            None => self
                .pad
                .devices
                .shown
                .and_then(|s| s.lightbar)
                .or(self.pad.devices.shown_light),
        };
        let lights = self.settings.controller.lightbar != gamepad::Lightbar::Off;
        let lightbar = lightbar.filter(|_| lights);
        if routed {
            // Keep the menu/off fallback for the next routed frame, just as solo play does.
            self.pad.devices.shown_light = lightbar;
            self.pad.devices.routed_light = Some(lightbar);
            return;
        }
        let playing = self.pad.devices.dualsense
            && self.pad_has_window()
            && self.title.is_none()
            && self.screen == Screen::Playing
            && !self.screen_over_playing()
            && !self.pause;
        let (using, attacking) = if playing {
            self.trigger_feels()
        } else {
            (TriggerFeel::Free, TriggerFeel::Free)
        };
        if self.pad.devices.output.is_some() {
            let state = horizon_dualsense::device::State {
                triggers: trigger_effects::effects(&self.settings.controller, using, attacking),
                lightbar,
                player_leds: lights.then_some(horizon_dualsense::PLAYER_1),
            };
            if self.pad.devices.shown != Some(state)
                && let Some(output) = &self.pad.devices.output
            {
                output.set(state);
                self.pad.devices.shown = Some(state);
            }
        }
        // The DualShock 4's lightbar, while its own output is open: the same colour, in a report
        // of its own. An Xbox One pad ignores it, so this runs only for the DualShock 4. Turning
        // the setting off sends `None`: the writer drops the colour it kept, so later rumble
        // reports leave the lightbar alone instead of showing the old colour again.
        if self.pad.devices.dualshock
            && self.pad.devices.xbox_output.is_some()
            && self.pad.devices.shown_light != lightbar
        {
            if let Some(output) = &self.pad.devices.xbox_output {
                output.light(lightbar);
            }
            self.pad.devices.shown_light = lightbar;
        }
    }

    /// What `key.use` and `key.attack` are doing, for the triggers bound to them.
    fn trigger_feels(&self) -> (TriggerFeel, TriggerFeel) {
        let using = match self.using {
            Some((slot, ticks)) => match self.stack_in(slot) {
                Some(s)
                    if self
                        .items()
                        .get(&s.item)
                        .is_some_and(|i| i.is("minecraft:bow")) =>
                {
                    TriggerFeel::Draw(gamepad::bow_power(ticks))
                }
                // TridentItem.THROW_THRESHOLD_TIME.
                Some(s) if &*s.item == "minecraft:trident" => {
                    TriggerFeel::Draw(ticks as f32 / 10.0)
                }
                Some(s) if &*s.item == "minecraft:crossbow" => {
                    let duration = self
                        .player
                        .as_ref()
                        .map_or(DEFAULT_CROSSBOW_CHARGE_TICKS, |p| {
                            self.crossbow_charge_preview(s, &p.random)
                        });
                    TriggerFeel::Draw(ticks as f32 / duration as f32)
                }
                Some(s) if self.blocks_attacks(s).is_some() => TriggerFeel::Brace,
                _ => TriggerFeel::Free,
            },
            None => self.idle_use_feel(),
        };
        // Creative breaks at once; blocks that can't be broken have a negative hardness.
        let attacking = match &self.mining {
            Some(m) if !self.creative => {
                let state = self.world.block(m.pos[0], m.pos[1], m.pos[2]);
                TriggerFeel::Texture(self.res.facts().get(state).hardness)
            }
            _ => TriggerFeel::Free,
        };
        (using, attacking)
    }

    /// The use trigger while nothing is in use: a loaded crossbow clicks, an item that boosts (a
    /// rocket while gliding, the stick of the mount being ridden) catches, a shield weighs, and
    /// locks while an axe has disabled it.
    fn idle_use_feel(&self) -> TriggerFeel {
        let gliding = self.player.as_ref().is_some_and(|p| p.fall_flying);
        let mount = self
            .riding
            .and_then(|id| self.mobs.iter().find(|m| m.id == id));
        let mount = mount.map_or("", |m| m.kind.id.as_str());
        let feel = |stack: Option<&horizon_client::items::ItemStack>| match stack
            .map(|s| (s, &*s.item))
        {
            Some((s, "minecraft:crossbow")) if s.data().is_some_and(|d| !d.charged.is_empty()) => {
                TriggerFeel::Click
            }
            Some((_, "minecraft:firework_rocket")) if gliding => TriggerFeel::Boost,
            Some((_, "minecraft:carrot_on_a_stick")) if mount == "minecraft:pig" => {
                TriggerFeel::Boost
            }
            Some((_, "minecraft:warped_fungus_on_a_stick")) if mount == "minecraft:strider" => {
                TriggerFeel::Boost
            }
            Some((s, _)) if self.blocks_attacks(s).is_some() => match self.shield_cooldown {
                0 => TriggerFeel::Brace,
                _ => TriggerFeel::Locked,
            },
            _ => TriggerFeel::Free,
        };
        // Use tries the main hand first.
        match feel(self.stack_in(self.selected)) {
            TriggerFeel::Free => feel(self.offhand.as_ref()),
            main => main,
        }
    }

    /// Open the pad's haptics once its output is open over USB (its audio device is there
    /// only then); close them when it goes. Opt-in with `HORIZON_DUALSENSE_HAPTICS=1` until
    /// they are proven on a pad (docs/controllers.md); never for games without sound (tests).
    fn pad_haptics(&mut self) {
        let usb = self.pad.devices.output.as_ref().and_then(|o| o.open())
            == Some(horizon_dualsense::Transport::Usb);
        if !usb {
            self.pad.devices.haptics = None;
            self.pad.devices.haptics_tried = false;
        } else if !self.pad.devices.haptics_tried {
            self.pad.devices.haptics_tried = true;
            if std::env::var_os("HORIZON_DUALSENSE_HAPTICS").is_some_and(|v| v == "1")
                && std::env::var_os("HORIZON_NO_AUDIO").is_none()
            {
                self.pad.devices.haptics = Some(horizon_dualsense::haptics::Haptics::start());
            }
        }
    }

    /// Release the pads' outputs (the game is quitting).
    pub(in crate::game) fn pad_close_output(&mut self) {
        self.pad.devices.sdl_motor.stop();
        self.pad.devices.haptics = None;
        self.pad.devices.output = None;
        self.pad.devices.drop_xbox_output();
        self.pad.devices.rumbles.clear();
        // Splitscreen's router waits once, for all its players.
        if self.pad.feed.is_none() {
            horizon_dualsense::finish(LAST_STOP);
            #[cfg(target_os = "macos")]
            steam_sdl::close();
        }
    }

    /// Play a vibration on the active pad: a DualSense through its own report, an Xbox One pad
    /// or a DualShock 4 through its own, else gilrs' force feedback, which platforms without it
    /// (gilrs on macOS) skip. The player's two strengths scale the handles and the impulse
    /// triggers apart, in one place, so every path plays the same pulse (docs/controllers.md
    /// "Rumble").
    pub(super) fn pad_vibrate(&mut self, rumble: Rumble, pulse: gamepad::Pulse) {
        let (vibration, impulse) = {
            let c = &self.settings.controller;
            (c.vibration_strength, c.impulse_strength)
        };
        let pulse = pulse.scaled(vibration, impulse);
        let describe = |path: &str| {
            if std::env::var_os("HORIZON_CONTROLLER_LOG").is_some() {
                log::info!(
                    "Horizon: controller: {} -> {path} (handles {:.2}/{:.2}, triggers {:.2}/{:.2}, strengths {vibration:.2}/{impulse:.2})",
                    rumble.name(),
                    pulse.strong,
                    pulse.weak,
                    pulse.triggers[0],
                    pulse.triggers[1],
                );
            }
        };
        // A routed guest queues its pulse for PadRouter, which owns its pad.
        if self.pad.feed.is_none() && self.pad.devices.sdl_only {
            if self.pad_has_window() && self.pad.devices.sdl_motor.play(None, pulse) {
                describe("SDL gamepad");
            } else {
                describe("SDL output unavailable");
            }
            return;
        }
        if let (Some(gilrs), Some(id)) = (&self.pad.devices.gilrs, self.pad.devices.active)
            && gilrs
                .connected_gamepad(id)
                .is_some_and(|p| rumble::supported(p.vendor_id(), p.product_id()))
        {
            if !self.pad_has_window() {
                return;
            }
            if let Some(gilrs) = self.pad.devices.gilrs.as_mut() {
                let sdl = self.pad.devices.sdl_motor.play_mapped(
                    &mut self.pad.devices.rumbles,
                    gilrs,
                    id,
                    pulse,
                );
                describe(if sdl {
                    "SDL gamepad"
                } else {
                    "same-pad force feedback"
                });
            }
            return;
        }
        let level = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        if let Some(haptics) = self
            .pad
            .devices
            .haptics
            .as_ref()
            .filter(|h| h.is_open() && self.pad_output().is_some())
        {
            describe("DualSense haptics");
            let steps = rumble.shape().into_iter().map(|step| {
                let step = step.scaled(vibration, impulse);
                (
                    step.strong,
                    step.weak,
                    Duration::from_millis(u64::from(step.millis)),
                )
            });
            haptics.play(&steps.collect::<Vec<_>>());
            return;
        }
        if let Some(output) = self.pad_output() {
            describe("DualSense report");
            let steps = rumble.shape().into_iter().map(|step| {
                let step = step.scaled(vibration, impulse);
                let length = Duration::from_millis(u64::from(step.millis));
                ([level(step.strong), level(step.weak)], length)
            });
            output.rumble(steps.collect());
            return;
        }
        let direct = self.settings.controller.impulse_triggers
            || self.pad.devices.dualshock
            || cfg!(not(windows));
        #[cfg(windows)]
        if direct && self.pad_xbox_output().is_some() {
            self.pad.devices.rumbles.stop(|_| true);
        }
        if let Some(output) = self.pad_xbox_output().filter(|_| direct) {
            // All four motors go through the pad's own output. The trigger motors have no other
            // path, and the handles ride along so the same pulse can't be cut: gilrs' force
            // feedback may overwrite its state, so one four-channel path owns a pulse while
            // impulse triggers are enabled. On Windows, with them disabled, the code falls
            // through to WGI's native grip-only path. A DualShock 4 drops trigger
            // levels: it has no trigger motors.
            describe("pad report");
            output.rumble(xbox_steps(
                rumble,
                self.settings.controller.impulse_triggers,
                vibration,
                impulse,
            ));
            return;
        }
        // Splitscreen's router holds the only reader, and plays this after the player's turn.
        if self.pad.feed.is_some() && self.pad.devices.gilrs.is_none() {
            describe("the splitscreen router");
            self.pad.devices.routed_rumbles.push((rumble, pulse));
            return;
        }
        let (Some(gilrs), Some(id)) = (self.pad.devices.gilrs.as_mut(), self.pad.devices.active)
        else {
            describe("nothing: no pad is reading");
            return;
        };
        describe("force feedback");
        let id = ff_pad(gilrs, id);
        self.pad.devices.rumbles.play(gilrs, id, pulse);
    }

    pub(super) fn pad_devices_status(&self) -> Value {
        self.pad.devices.status()
    }
}
