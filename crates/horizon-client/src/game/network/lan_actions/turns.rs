use super::*;

thread_local! {
    /// Name buffers of finished turns, for the next turn's `lan_acting_name` (`acting_name`, `keep_name`): a turn
    /// copied the guest's name into a new `String` and dropped it at its end.
    static NAME_BUFFERS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The most buffers kept (the turns nest only a few deep).
const NAME_BUFFERS_KEPT: usize = 16;

/// A copy of `name` for the acting name of a turn, in the buffer of an earlier turn's when there is one.
fn acting_name(name: &str) -> String {
    match NAME_BUFFERS.with_borrow_mut(Vec::pop) {
        Some(mut buffer) => {
            buffer.clear();
            buffer.push_str(name);
            buffer
        }
        None => name.to_owned(),
    }
}

/// A turn's acting name is done with: its buffer waits for the next turn.
fn keep_name(name: String) {
    NAME_BUFFERS.with_borrow_mut(|buffers| {
        if buffers.len() < NAME_BUFFERS_KEPT {
            buffers.push(name);
        }
    });
}

/// A stale dimension must not send a player write to `Dim::from_name`'s Overworld fallback.
fn guest_dimension(name: horizon_core::LevelName) -> Option<Dim> {
    let dim = Dim::from_name(name);
    if dim.id() != name.as_str() {
        log::error!("cannot act for a guest in unknown level {name}");
        return None;
    }
    Some(dim)
}

#[test]
fn an_unknown_guest_dimension_cannot_redirect_a_write_to_the_overworld() {
    assert_eq!(guest_dimension("test:removed_guest_level".into()), None);
}

impl GuestFeedback {
    fn take(game: &mut Game<'_>) -> Self {
        Self {
            packets: std::mem::take(&mut game.guest_packets),
            entity_events: std::mem::take(&mut game.guest_entity_events),
            cooldown_events: std::mem::take(&mut game.guest_cooldowns),
            player_sounds: std::mem::take(&mut game.guest_player_sounds),
            level_sounds: std::mem::take(&mut game.guest_level_sounds),
            equipment_breaks: std::mem::take(&mut game.guest_equipment_breaks),
        }
    }

    /// Restore the outer queues one at a time. A player sound can itself queue a level
    /// sound, and both kinds of sound can enqueue packets for the guest still acting.
    fn restore_and_send(self, game: &mut Game<'_>, i: usize, conn: u32) {
        // Player.playSound: everyone near but the guest, in the players' source,
        // through `ServerLevel.playSeededSound` like any level sound.
        for (name, at, volume, pitch) in
            std::mem::replace(&mut game.guest_player_sounds, self.player_sounds)
        {
            let sound = LevelSound::new(&name, at, volume, pitch).in_source(SoundSource::Players);
            game.send_level_sound(sound, Some(conn));
        }
        // `Level.playSound(player, …)` excludes the acting player too, in the
        // source its caller named.
        for (name, at, volume, pitch, source) in
            std::mem::replace(&mut game.guest_level_sounds, self.level_sounds)
        {
            let sound = LevelSound::new(&name, at, volume, pitch).in_source(source);
            game.send_level_sound(sound, Some(conn));
        }
        let outgoing = std::mem::replace(&mut game.guest_packets, self.packets);
        let Some(host) = game.lan.as_mut() else {
            unreachable!("LanHost dropped inside a guest turn; closes are deferred");
        };
        if host.hub.guests[i].receives_packets() {
            for packet in outgoing {
                host.hub.send_to(conn, &packet);
            }
        }
        // ServerPlayer.connection.send: the guest's own entity events.
        let entity_id = host.hub.guests[i].entity_id;
        let outgoing_events = std::mem::replace(&mut game.guest_entity_events, self.entity_events);
        if host.hub.guests[i].receives_packets() {
            // A finished use ends the one its client may have started since (a shield raised while
            // the end of the meal was on its way), which only the flags start again.
            if outgoing_events.contains(&crate::game::consume::USE_ITEM_COMPLETE_EVENT) {
                host.hub.guests.update(i, |g| g.sent_living = None);
            }
            for event in outgoing_events {
                host.hub.send_to(
                    conn,
                    &C::EntityEvent(play::EntityEvent {
                        id: entity_id,
                        event,
                    }),
                );
            }
        }
        // LivingEntity.onEquippedItemBroken: `broadcastEntityEvent`, the guest too.
        for event in std::mem::replace(&mut game.guest_equipment_breaks, self.equipment_breaks) {
            host.hub.entity_event(entity_id, event);
        }
        // ServerItemCooldowns.onCooldownStarted: the guest's own cooldown.
        let outgoing_cooldowns = std::mem::replace(&mut game.guest_cooldowns, self.cooldown_events);
        if host.hub.guests[i].receives_packets() {
            for (group, duration) in outgoing_cooldowns {
                host.hub.send_to(
                    conn,
                    &C::Cooldown(play::Cooldown {
                        group: group.to_string(),
                        duration,
                    }),
                );
            }
        }
    }
}

impl GuestPlay {
    /// Exchange the actions that follow a player through a turn in either direction.
    /// The window's queued clicks and crosshair stay with the local client.
    fn exchange_actions(&mut self, game: &mut Game<'_>) {
        use std::mem::swap;

        swap(&mut self.mining, &mut game.mining);
        swap(&mut self.destroy_delay, &mut game.destroy_delay);
        swap(&mut self.using, &mut game.using);
        swap(&mut self.use_duration, &mut game.use_duration);
        swap(&mut self.use_start, &mut game.use_start);
        swap(&mut self.use_delay, &mut game.use_delay);
        swap(&mut self.shield_cooldown, &mut game.shield_cooldown);
        swap(&mut self.cooldowns, &mut game.cooldowns);
        swap(&mut self.xp_delay, &mut game.xp_delay);
        swap(&mut self.attack_ticks, &mut game.attack_ticks);
        swap(&mut self.hand_strength, &mut game.hand_strength);
        swap(&mut self.attack_item, &mut game.attack_item);
        swap(&mut self.attack_item_broken, &mut game.attack_item_broken);
        swap(&mut self.swing, &mut game.swing);
        swap(&mut self.mount, &mut game.mount);
        // `Entity.portalCooldown` and `portalProcess` are the player's own.
        swap(&mut self.portal, &mut game.portals.player);
    }
}

impl Game<'_> {
    /// Put the guest's level in place *before* borrowing their body. The outer player still
    /// belongs to `back`, including their open ender chest, even in a nested guest turn.
    /// Only cross-level calls park a level and, if open, copy back the chest's 27 slots.
    pub(in crate::game) fn in_guest_level<R>(
        &mut self,
        dimension: horizon_core::LevelName,
        f: impl FnOnce(&mut Self, Dim) -> Option<R>,
    ) -> Option<R> {
        let back = self.dim;
        let target = guest_dimension(dimension)?;
        let chest = self.ender_open.filter(|_| target != back);
        if chest.is_some() {
            self.close_ender_chest();
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if target != back {
                if let Err(e) = self.enter_level(target) {
                    log::error!("could not open {}: {e}", target.id());
                    return None;
                }
                if self.dim != target {
                    return None;
                }
            }
            f(self, back)
        }));
        // Both a refused turn and an unwinding one take this same way back. Never install
        // the outer player's chest in a different level if restoration itself fails.
        if self.dim != back
            && let Err(e) = self.enter_level(back)
        {
            log::error!("could not reopen {}: {e}", back.id());
        }
        if self.dim == back
            && let Some((key, expected)) = chest
            && self.world.block_entities.generation(&key) == expected
        {
            self.open_ender_chest(key);
        }
        result.unwrap_or_else(|payload| std::panic::resume_unwind(payload))
    }

    /// Run a write for the player whose body is already borrowed, in that
    /// body's own level rather than the command's possibly older source level.
    /// A dedicated function may have renewed its loan in another level.
    pub(in crate::game) fn in_acting_player_level<R>(
        &mut self,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        let Some(conn) = self.lan_acting else {
            return Some(f(self));
        };
        if !self.is_dedicated_server() || self.regions.link.is_some() || self.regions.worker {
            return Some(f(self));
        }
        let dimension = self.lan.as_ref()?.hub.guest(conn)?.dimension;
        let target = guest_dimension(dimension)?;
        let back = self.dim;
        if target == back {
            return Some(f(self));
        }
        // Unlike in_guest_level, no other player's turn starts here. The
        // current body's open chest belongs to target, not back, so leave it
        // alone while temporarily putting that level in place. If opening
        // it fails, enter_command_level logs the error; refuse the write
        // instead of applying it in the command's unrelated level.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.enter_command_level(target)?;
            Some(f(self))
        }));
        if self.dim != back {
            self.enter_command_level(back);
        }
        result.unwrap_or_else(|payload| std::panic::resume_unwind(payload))
    }

    /// A player write can originate in any level, also when a transaction commits.
    pub(in crate::game) fn as_guest_in_own_level<R>(
        &mut self,
        conn: u32,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        let dimension = self.lan.as_ref()?.hub.guest(conn)?.dimension;
        self.in_guest_level(dimension, |game, back| {
            let gi = game.guest_index(conn)?;
            game.as_guest_at_from(gi, conn, back, f).ok()
        })
    }

    /// Run `f` as the guest `conn`: the host's player state is swapped for theirs.
    /// Returns `None` if the guest is missing or already active in a nested turn.
    pub(in crate::game) fn as_guest<R>(
        &mut self,
        conn: u32,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        let gi = self.guest_index(conn)?;
        self.as_guest_at(gi, conn, f).ok()
    }

    /// Run `f` as the guest `conn`, running in place when `conn`'s turn is already
    /// active (`self.lan_acting == Some(conn)`), and otherwise swapping them in
    /// through `as_guest`.
    pub(in crate::game) fn as_guest_here<R>(
        &mut self,
        conn: u32,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        if self.lan_acting == Some(conn) {
            Some(f(self))
        } else {
            self.as_guest(conn, f)
        }
    }

    /// `as_guest` for the guest at `gi` in the hub's list, which a caller that already found it
    /// passes with its `conn`: the turn starts without another scan, and is refused when the
    /// guest there isn't `conn`.
    pub(in crate::game) fn as_guest_at<R>(
        &mut self,
        gi: usize,
        conn: u32,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Result<R, TurnRefused> {
        self.as_guest_at_from(gi, conn, self.dim, f)
    }

    /// `as_guest_at` after the caller put the guest's level in place: the outer body is still
    /// in `outer_dimension`, as for `enter_guest_in_dimension`.
    fn as_guest_at_from<R>(
        &mut self,
        gi: usize,
        conn: u32,
        outer_dimension: Dim,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Result<R, TurnRefused> {
        // What the guest's action changes is theirs (`block_changed_by`).
        let player = horizon_world::level::change_cause::active()
            .then(|| self.lan.as_ref()?.hub.guest(conn).map(|g| g.uuid))
            .flatten();
        let swap = self.enter_guest_at(gi, conn, outer_dimension)?;
        // The mod calls this turn makes are this player's, for an event trace that follows them.
        let _turn = crate::game::native_profile_session::turn(self.lan_acting_uuid);
        Ok(self.in_entered_turn(swap, |game| {
            crate::game::dedicated::crash_fixture("guest", || {
                game.lan
                    .as_ref()
                    .is_some_and(|host| host.hub.guest(conn).is_some_and(|g| g.placed))
            });
            let dimension = game.is_logical_server().then_some(game.dim.id());
            let result = horizon_client::block_contact::in_level(dimension, || match player {
                Some(uuid) => horizon_world::level::change_cause::scope(
                    || horizon_world::level::change_cause::ChangeCause::Player(uuid),
                    || f(game),
                ),
                None => f(game),
            });
            game.drain_entity_inside();
            result
        }))
    }

    /// The rest of a turn `enter_guest` began: `f` runs as the guest, then the guest's progress
    /// is committed and the outer player restored (`leave_guest`), also when `f` panics, which
    /// then goes on. On a panic the record holds what the turn did before it, as the world
    /// does: crash teardown saves both.
    pub(in crate::game) fn in_entered_turn<R>(
        &mut self,
        swap: GuestSwap,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.leave_guest(swap);
        // On a panic the record now holds what the turn did before it, as the world does: crash
        // teardown saves both.
        match result {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Where guest `conn` is in the hub's list.
    pub(in crate::game) fn guest_index(&self, conn: u32) -> Option<usize> {
        self.lan.as_ref()?.hub.guests.connection_index(conn)
    }

    /// `as_guest`, with the system messages the guest's action earns (the
    /// `player::sendSystemMessage` of a packet handler) sent to that guest.
    pub(in crate::game) fn as_guest_messaged<R>(
        &mut self,
        conn: u32,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        self.as_guest_messaged_from(conn, self.dim, f)
    }

    /// `as_guest_messaged` after the caller put the guest's level in place: the outer body is
    /// still in `outer_dimension` (`for_player`'s order).
    pub(in crate::game) fn as_guest_messaged_from<R>(
        &mut self,
        conn: u32,
        outer_dimension: Dim,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        // The outer capture comes back even when `f` panics (a native callback can), so later
        // feedback isn't trapped in this guest's capture. What the guest was already told still
        // reaches them before the panic goes on, after `as_guest` has restored the swap.
        let gi = self.guest_index(conn)?;
        let (result, lines) = self
            .as_guest_at_from(gi, conn, outer_dimension, |game| {
                let outer = game.chat_capture.replace(Vec::new());
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(game)));
                let lines = std::mem::replace(&mut game.chat_capture, outer).unwrap_or_default();
                (result, lines)
            })
            .ok()?;
        if let Some(host) = self.lan.as_ref() {
            for line in lines {
                host.hub.send_to(
                    conn,
                    &C::SystemChat(play::SystemChat {
                        content: horizon_client::lan::data::component_nbt(&line.component()),
                        overlay: false,
                    }),
                );
            }
        }
        match result {
            Ok(result) => self.lan.is_some().then_some(result),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// During a turn the motion is live here, but `LivingEntity.tickDeath` advances
    /// the guest record. The same body must block both here and in a nested turn.
    pub(in crate::game) fn acting_building_bounds(&self) -> Option<Aabb> {
        let player = self.player.as_ref()?;
        (!self.lan_acting_fake
            && !self.spectator()
            && !self.player_body_removed(crate::game::commands::Target::Player))
        .then(|| player.bounds())
    }

    /// The first half of `as_guest`: the guest's state in place of the
    /// game's, which the returned swap keeps until `leave_guest`. The host
    /// stays in `self.lan`, so the guest can reach other players. Guest turns
    /// can nest: the acting guest and their queued packets are restored.
    pub(in crate::game) fn enter_guest(&mut self, conn: u32) -> Option<GuestSwap> {
        self.enter_guest_in_dimension(conn, self.dim)
    }

    /// Enter a guest after changing levels: the outer body is still in
    /// `outer_dimension`, not necessarily the level now in place.
    pub(in crate::game) fn enter_guest_in_dimension(
        &mut self,
        conn: u32,
        outer_dimension: Dim,
    ) -> Option<GuestSwap> {
        let i = self.guest_index(conn)?;
        self.enter_guest_at(i, conn, outer_dimension).ok()
    }

    /// `enter_guest` for the guest at `i`, which must be `conn`.
    pub(super) fn enter_guest_at(
        &mut self,
        i: usize,
        conn: u32,
        outer_dimension: Dim,
    ) -> Result<GuestSwap, TurnRefused> {
        let spawn_protection = self.lan.as_ref().and_then(|host| {
            host.hub
                .guests
                .get(i)
                .and_then(|g| self.spawn_protection_for(host, g.uuid))
        });
        // Its square for the guest's motion body, taken now: the turn's
        // body is set below while the hub borrow is live.
        let spawn_protection_area = self.spawn_protection_area(spawn_protection);
        let outer = BuildingPlayer {
            conn: self.lan_acting,
            dimension: outer_dimension,
            bounds: self.acting_building_bounds(),
            borrowed: true,
        };
        let Some(host) = self.lan.as_mut() else {
            return Err(TurnRefused::Gone);
        };
        if host.hub.guests.get(i).is_none_or(|g| g.conn != conn) {
            return Err(TurnRefused::Gone);
        }
        // An active guest's record holds an outer player's state, not theirs; an interrupted
        // one's (`leave_guest`) another player's.
        if self.lan_guest_swaps.contains(&conn) || self.lan_interrupted_turns.contains(&conn) {
            return Err(TurnRefused::Nested);
        }
        let other_boxes =
            self.lan_building_boxes
                .for_turn(conn, Some(outer), building_players(host));
        let fresh = host.hub.guests[i].motion.is_none();
        if fresh {
            let initialized = host
                .hub
                .guests
                .update_nameless(i, |guest| super::guest_body::initialize(self.motion, guest));
            if !initialized {
                return Err(TurnRefused::Gone);
            }
        }
        // Refusal must leave canonical records and loan state untouched.
        let Some(mut motion) = host.hub.guests.update_nameless(i, |g| g.motion.take()) else {
            return Err(TurnRefused::Gone);
        };
        host.hub.guests[i].residency.extract();
        self.lan_guest_swaps.push(conn);
        // `ServerPlayer.permissions()`: the guest's own command level for its
        // turn, so game-master checks see it (not the host's).
        let permission = std::mem::replace(
            &mut self.ui.registries.permission,
            host.hub.guests[i].permission,
        );
        let mut play = host.play.remove(&conn).unwrap_or_default();
        play.hook.begin_loan();
        if fresh {
            // A new body (joined, respawned, changed level): nothing on it yet,
            // its effects' modifiers and armor protection included.
            play.equipped = None;
            play.potions = Default::default();
            play.sculk = Default::default();
            // A new ServerPlayer has everything to record again.
            play.score_recorded = Default::default();
        }
        let attachments = std::mem::replace(
            &mut self.player_state.attachments,
            std::mem::take(host.hub.guests.attachments_mut(conn).unwrap()),
        );
        self.sculk.swap_player(&mut play.sculk);
        // The guest's own CombatTracker: damage to them is not the host's.
        // A new body starts with no record of the last one.
        let guest_combat = if fresh {
            Default::default()
        } else {
            self.guest_combat.remove(&conn).unwrap_or_default()
        };
        let host_combat = std::mem::replace(&mut self.combat, guest_combat);
        host.hub.guests.update_nameless(i, |g| {
            self.potions.swap_player(&mut g.effects, &mut play.potions)
        });
        let g = &host.hub.guests[i];
        motion.position = Vec3::new(g.position[0], g.position[1], g.position[2]);
        motion.entity_id = g.entity_id;
        motion.ground.on_ground = g.on_ground;
        motion.ground.horizontal_collision = g.horizontal_collision;
        motion.collision.horizontal = g.horizontal_collision;
        motion.collision.vertical = g.vertical_collision;
        motion.collision.below = g.vertical_collision_below;
        motion.yaw = g.yaw;
        motion.pitch = g.pitch;
        motion.sprinting = g.sprinting;
        motion.spectator = g.spectator();
        let abilities = g.abilities;
        motion.may_fly = abilities.may_fly;
        motion.flying = abilities.flying;
        motion.flying_speed = abilities.flying_speed;
        // FireworkRocketItem.use boosts only a gliding player.
        motion.fall_flying = g.fall_flying;
        // A player frozen for a hand-over must keep its saved record unchanged.
        motion.invulnerable = abilities.invulnerable || g.handover.is_some();
        // `ServerPlayer.isInvulnerableTo`'s connection term, as of now.
        motion.client_loaded = g.client_loaded() && !g.restart_protected();
        // The mods' collision exclusions are the guest's (arismoko/horizon#3717).
        motion
            .collision_exclusions
            .clone_from(&g.collision_exclusions);
        // Only a health the record changed: the same one again would be cut to a maximum that
        // is lowered for now, which `refreshDirtyAttributes` does at the end of the tick.
        if motion.health.health().to_bits() != g.health.to_bits() {
            let _ = motion.set_health(g.health, false);
        }
        motion.health.food.food = g.food;
        motion.health.food.saturation = g.saturation;
        let mut player = Some(*motion);
        match self.lan_acting {
            Some(outer) => {
                if let Some(guest) = host.hub.guest(outer) {
                    guest.residency.extract();
                }
            }
            None => self.resident_entities.local_player.extract(),
        }
        std::mem::swap(&mut self.player, &mut player);
        let eye = (g.eye_height() as f32, self.eye);
        self.eye = eye.0;
        let (yaw, pitch) = (self.yaw, self.pitch);
        self.yaw = g.yaw;
        self.pitch = g.pitch;
        host.hub.guests.update_nameless(i, |g| {
            std::mem::swap(&mut self.inventory, &mut g.inventory);
            std::mem::swap(&mut self.armor, &mut g.armor);
            std::mem::swap(&mut self.location_equipment, &mut g.location_equipment);
            std::mem::swap(
                &mut self.force_location_effects,
                &mut g.force_location_effects,
            );
            std::mem::swap(&mut self.offhand, &mut g.offhand);
            std::mem::swap(&mut self.equipment, &mut g.equipment);
            std::mem::swap(&mut self.carried, &mut g.carried);
        });
        let g = &host.hub.guests[i];
        let selected = std::mem::replace(&mut self.selected, g.selected);
        let (mode, creative) = (self.mode, self.creative);
        let outer_abilities = self.acting_abilities.replace(g.abilities);
        let (game_mode, guest_previous) = (g.game_mode, g.previous_game_mode);
        self.set_mode_raw(game_mode);
        let previous_mode = std::mem::replace(
            &mut self.previous_mode,
            guest_previous.map(crate::game::game_mode::mode_from_id),
        );
        let Some(host) = self.lan.as_mut() else {
            unreachable!("LanHost dropped inside a guest turn; closes are deferred");
        };
        let g = &host.hub.guests[i];
        let xp = std::mem::replace(
            &mut self.experience,
            Experience {
                level: g.xp_level,
                progress: g.xp_progress,
                total: g.xp_total,
                score: g.score,
            },
        );
        let level_up_sound = std::mem::replace(&mut self.level_up_sound, play.level_up_sound);
        // The host's held keys stay theirs: the guest holds only sneak, and a
        // screen the guest opens (`keys.clear()`) leaves the host walking.
        let host_keys = std::mem::take(&mut self.keys);
        if g.sneaking {
            self.keys.insert(KeyCode::ShiftLeft);
        }
        // The window's screens are the host's: a sign, book, command block or
        // mount menu the guest's action opens is not drawn over the host's
        // world (arismoko/horizon#687). The guest's client opens its own.
        let screen = std::mem::replace(&mut self.screen, Screen::Playing);
        let host_sign = self.sign_edit.take();
        let host_book = self.book.take();
        let host_command_block = self.command_block_screen.take();
        let host_mount_menu = std::mem::take(&mut self.mount_menu);
        // The host's crafting grid stays theirs; a crafting table the guest
        // opens shows as the 3x3 size.
        let craft_size = std::mem::replace(&mut self.craft_size, 2);
        let craft_table = self.craft_table.take();
        play.craft_grid.clear();
        play.craft_grid.resize(9, None);
        let craft_grid =
            std::mem::replace(&mut self.craft_grid, std::mem::take(&mut play.craft_grid));
        let container = self.container.take();
        let vehicle = g.vehicle;
        play.exchange_actions(self);
        // Keep the suspended turn in the guard's action fields. The guest's
        // scalar snapshots stay in `play` until the turn is written back.
        let mining = play.mining.take();
        let destroy_delay = std::mem::replace(&mut play.destroy_delay, self.destroy_delay);
        let using = play.using.take();
        let use_duration = std::mem::replace(&mut play.use_duration, self.use_duration);
        let use_start = std::mem::take(&mut play.use_start);
        let use_delay = std::mem::replace(&mut play.use_delay, self.use_delay);
        let shield_cooldown = std::mem::replace(&mut play.shield_cooldown, self.shield_cooldown);
        let cooldowns = std::mem::take(&mut play.cooldowns);
        let xp_delay = std::mem::replace(&mut play.xp_delay, self.xp_delay);
        let attack_ticks = std::mem::replace(&mut play.attack_ticks, self.attack_ticks);
        let hand_strength = std::mem::take(&mut play.hand_strength);
        let attack_item = play.attack_item.take();
        let attack_item_broken =
            std::mem::replace(&mut play.attack_item_broken, self.attack_item_broken);
        let swing = std::mem::replace(&mut play.swing, self.swing);
        let (left, right) = (self.left, self.right);
        self.left = play.digging.is_some();
        self.right = self.using.is_some();
        // The guest's vehicle (Entity.vehicle) for its turn.
        let riding = std::mem::replace(&mut self.riding, vehicle);
        self.lan_outer_ridings.push(riding);
        // `Entity.isPassenger()` for that turn, from the same vehicle: the
        // guest's body keeps no swim (`Entity.updateSwimming` needs it false).
        // Taken from `g.vehicle` each turn, so boarding and getting out land.
        if let Some(p) = self.player.as_mut() {
            p.is_passenger = vehicle.is_some();
        }
        // Entity.collide: the guest's body collides with the level's world
        // border too, as it is this turn (it moves with /worldborder).
        self.player_border();
        let Some(host) = self.lan.as_mut() else {
            unreachable!("LanHost dropped inside a guest turn; closes are deferred");
        };
        let g = &host.hub.guests[i];
        let host_station = self.station.take();
        // The guest's bed, sleep counter and respawn point; the host's
        // respawn point, anchor and action bar stay theirs.
        let sleeping = std::mem::replace(&mut self.sleeping, g.bed);
        let sleep_timer = std::mem::replace(&mut self.sleep_timer, g.sleep_timer);
        let spawn = std::mem::replace(
            &mut self.spawn,
            g.spawn.map(|s| Vec3::new(s[0], s[1], s[2])),
        );
        let respawn = (self.respawn_config.take(), self.level.spawn);
        self.respawn_config = g.respawn_elsewhere.as_ref().map(RespawnConfig::from_saved);
        let message = self.message.take();
        // The guest's own ender inventory; one the host has open goes back
        // into the host's while the guest acts.
        let host_ender = self.ender_open;
        self.close_ender_chest();
        let Some(host) = self.lan.as_mut() else {
            unreachable!("LanHost dropped inside a guest turn; closes are deferred");
        };
        let simulated = host.hub.guests.update_nameless(i, |g| {
            std::mem::swap(&mut self.ender_items, &mut g.ender_items);
            g.participates_in_player_simulation()
        });
        // The guest's advancements, recipe book and statistics.
        if simulated {
            self.advancement_tree();
        }
        let Some(host) = self.lan.as_mut() else {
            unreachable!("LanHost dropped inside a guest turn; closes are deferred");
        };
        host.hub.guests.update_nameless(i, |g| {
            std::mem::swap(&mut self.adv.progress, &mut g.advancements);
            std::mem::swap(&mut self.adv.changed, &mut g.advancements_changed);
            std::mem::swap(&mut self.adv.unlocked, &mut g.recipes_unlocked);
            std::mem::swap(&mut self.level.recipe_book, &mut g.recipe_book);
            std::mem::swap(&mut self.level.player_extra, &mut g.saved);
            // `ServerPlayer.wardenSpawnTracker`: the guest's own for the turn.
            std::mem::swap(&mut self.sculk.tracker, &mut g.warden);
            std::mem::swap(&mut self.level.last_death, &mut g.last_death);
        });
        // Loaded already: `load_warden_tracker` would read `saved` over it.
        let warden_loaded = std::mem::replace(&mut self.sculk.tracker_loaded, true);
        let player_save_projection = (
            self.level.player_impulse.take(),
            self.level.player_fall_particles.take(),
            self.level.abilities,
            self.level.fly_speed,
        );
        let g = &host.hub.guests[i];
        std::mem::swap(&mut self.stats, &mut play.stats);
        self.hook.begin_loan();
        std::mem::swap(&mut self.hook, &mut play.hook);
        let adv_loaded = std::mem::replace(&mut self.adv.loaded, true);
        let last_inventory =
            std::mem::replace(&mut self.adv.last_inventory, play.last_inventory.take());
        let levitation = std::mem::replace(&mut self.adv.levitation, play.levitation);
        let marks = std::mem::replace(&mut self.adv.marks, std::mem::take(&mut play.marks));
        // `ServerPlayer.readAdditionalSaveData`: the Nether entry and the last blast's
        // impact come back from the guest's file on their first turn.
        self.adv.marks.restore(self.level.player_extra.as_ref());
        let death_cause = std::mem::replace(&mut self.ui.death_cause, play.death_cause.take());
        let [x, y, z] = g.known_movement;
        let known_movement = std::mem::replace(&mut self.known_movement, Vec3::new(x, y, z));
        let acting = (
            self.lan_acting.replace(conn),
            self.lan_acting_name.replace(acting_name(&g.name)),
            self.lan_acting_uuid.replace(g.uuid),
            self.lan_acting_permission.replace(g.permission),
            self.lan_acting_entity.replace(g.entity_id as u32),
            std::mem::replace(&mut self.lan_acting_spawn_protection, spawn_protection),
        );
        // The guest body's spawn square for this turn, as its border above:
        // a landing it makes this turn is held back inside it.
        if let Some(p) = self.player.as_mut() {
            p.spawn_protection = spawn_protection_area;
        }
        let acting_fake = std::mem::replace(&mut self.lan_acting_fake, g.is_fake());
        let acting_virtual_operator = std::mem::replace(
            &mut self.lan_acting_virtual_operator,
            g.is_virtual_operator(),
        );
        g.residency.put_back();
        self.hook.finish_loan();
        self.bind_current_hook_residency();
        let feedback = GuestFeedback::take(self);
        let swings = self.swings_started;
        let projectiles = self.creatures.projectiles.len();
        let modifiers = std::mem::replace(
            &mut self.applied_modifiers,
            std::mem::take(&mut play.modifiers),
        );
        let equipment_applied = std::mem::replace(
            &mut self.equipment_modifiers_applied,
            play.equipment_applied,
        );
        // Its equipment on its attributes, when it changed (once its tick saw a new hand item).
        let selected_item = self.inventory.get(self.selected).and_then(Option::as_ref);
        // Wear alone (an armour hit) leaves the modifiers
        // as they are: taking them off and putting the same ones back is a no-op, so a changed
        // durability does not re-apply. Crossing the broken boundary either way is not wear
        // alone: `collectEquipmentChanges` applies a stack's modifiers only while it is not
        // broken, so unbreaking boots (Mending) must re-apply them and wearing to broken must
        // take them off. A mod that
        // rewrites item modifiers or enchantment levels may read the wear, so with one listening every change counts.
        let strict = mod_api::__private::listened(mod_api::HookId::ItemAttributeModifier)
            || mod_api::__private::listened(mod_api::HookId::GetEnchantmentLevel);
        let same = |a: Option<&ItemStack>, b: Option<&ItemStack>| match (a, b) {
            (Some(a), Some(b)) if !strict => {
                a.matches_ignoring_damage(b) && self.stack_broken(a) == self.stack_broken(b)
            }
            _ => a == b,
        };
        let unchanged = play.equipped.as_deref().is_some_and(|eq| {
            eq.len() == self.armor.len() + 1
                && eq[..self.armor.len()]
                    .iter()
                    .zip(self.armor.iter())
                    .all(|(a, b)| same(a.as_ref(), b.as_ref()))
                && same(eq[self.armor.len()].as_ref(), selected_item)
        });
        let absorption = self.new_body_absorption();
        if !unchanged && (play.equipped.is_none() || self.held_item_ticked()) {
            let mut equipped: Vec<Option<ItemStack>> = self.armor.to_vec();
            equipped.push(selected_item.cloned());
            self.apply_equipment();
            play.equipped = Some(equipped);
        }
        // The player's effects are on the new body before anything it does
        // (the movement that brought it, a landing): vanilla keeps the same
        // entity through a level change, with its attributes and effects.
        if fresh {
            self.apply_effect_status();
            self.settle_new_body_absorption(absorption);
        }
        self.update_totem_ready();
        let building_boxes = std::mem::replace(&mut self.lan_building_boxes, other_boxes);
        #[cfg(test)]
        LOCAL_SWAPS.with(|n| n.set(n.get() + 1));
        let outer = self.lan_outer_players.len();
        self.lan_outer_players.push(OuterPlayer {
            conn,
            uuid: acting.2,
            player,
            selected,
            attachments,
        });
        Ok(GuestSwap {
            outer,
            conn,
            i,
            play,
            player_save_projection,
            warden_loaded,
            eye,
            yaw,
            pitch,
            mode,
            creative,
            previous_mode,
            abilities: outer_abilities,
            permission,
            xp,
            level_up_sound,
            host_keys,
            screen,
            host_sign,
            host_book,
            host_command_block,
            host_mount_menu,
            craft_size,
            craft_table,
            craft_grid,
            container,
            mining,
            destroy_delay,
            using,
            use_duration,
            use_start,
            use_delay,
            shield_cooldown,
            cooldowns,
            xp_delay,
            attack_ticks,
            hand_strength,
            attack_item,
            attack_item_broken,
            swing,
            left,
            right,
            riding,
            host_station,
            sleeping,
            sleep_timer,
            spawn,
            respawn,
            message,
            host_ender,
            adv_loaded,
            last_inventory,
            levitation,
            marks,
            death_cause,
            acting,
            acting_fake,
            acting_virtual_operator,
            known_movement,
            feedback,
            swings,
            projectiles,
            modifiers,
            equipment_applied,
            combat: host_combat,
            building_boxes,
        })
    }

    /// The second half of `as_guest`: the guest's state back into their
    /// record, the game's back in place, and what the turn changed sent.
    pub(in crate::game) fn leave_guest(&mut self, swap: GuestSwap) {
        let Some(host) = self.lan.as_ref() else {
            unreachable!("LanHost dropped inside a guest turn; closes are deferred");
        };
        debug_assert_eq!(host.hub.guests.get(swap.i).map(|g| g.conn), Some(swap.conn));
        let turn_events = self
            .player
            .as_mut()
            .map(|p| std::mem::replace(&mut p.events, TURN_EVENT_POOL.take()))
            .unwrap_or_default();
        // A turn opened inside this one is still open (see below): the state in place is that
        // turn's player's, so the callbacks would tell it as this player's.
        let displaced = self
            .lan_guest_swaps
            .iter()
            .rposition(|&c| c == swap.conn)
            .is_some_and(|at| at + 1 < self.lan_guest_swaps.len());
        // The callbacks a turn ends with (combat, armor, the totem, the food hook) can reach a
        // mod and panic. The swap is still restored below and the guest's progress written
        // back; the panic resumes at the end (arismoko/horizon#2240). `as_guest_at` calls this after catching a
        // panic of the turn itself, so a panic here then goes on in place of that one.
        let callbacks = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if displaced {
                return None;
            }
            // A hit its hook cancelled leaves writes and no event.
            self.apply_player_hit_writes();
            if !turn_events.is_empty() {
                self.record_combat(&turn_events);
                self.wear_armor(&turn_events);
            }
            // A totem that saved the guest this turn (its hurt set it off).
            let totem = self.apply_totem();
            // The mods hear the food level the turn changed (eating, hunger,
            // starving...), once for the change it made as a whole, with the
            // guest's state still swapped in; they may change or undo it before it
            // reaches the guest.
            let now = self.player.as_ref().map(|p| p.health.food.food);
            let food = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guests.get(swap.i))
                .filter(|g| now.is_some_and(|now| g.food != now))
                .map(|g| (g.uuid, g.name.clone(), g.food, g.saturation));
            if let Some(now) = now
                && let Some((uuid, name, from, saturation)) = food
            {
                let (mut to, mut cancel) = (now, false);
                self.native_food_level_changed(uuid, &name, from, &mut to, &mut cancel);
                if let Some(p) = self.player.as_mut() {
                    if cancel {
                        p.health.food.food = from;
                        p.health.food.saturation = saturation;
                    } else if to != now {
                        p.health.food.food = to.clamp(0, 20);
                        p.health.food.saturation =
                            p.health.food.saturation.min(p.health.food.food as f32);
                    }
                }
            }
            totem
        }));
        let (totem, panic) = match callbacks {
            Ok(totem) => (totem, None),
            Err(payload) => (None, Some(payload)),
        };
        crate::game::dedicated::crash_fixture("leave", || true);
        // A turn opened inside this one that a panic inside its swap left open: its player's
        // record is displaced. It moves to `lan_interrupted_turns`, so the pop below takes this
        // turn's own entry, not theirs. What is in place is that turn's player, not this one's,
        // so this player's record, written below from it, is displaced too. Both leave play
        // here (`unplace_displaced`), before anything below can reach them, not at the server's
        // stop; `enter_guest_at` refuses their turns. A panic in the restore below leaves this
        // turn in `lan_guest_swaps`.
        let mut thrower = Some(swap.conn);
        if let Some(at) = self.lan_guest_swaps.iter().rposition(|&c| c == swap.conn) {
            let mut left_play = self.lan_guest_swaps.split_off(at + 1);
            if let Some((&first, rest)) = left_play.split_first() {
                thrower = rest.is_empty().then_some(first);
                left_play.push(swap.conn);
                self.unplace_displaced(&left_play);
                self.lan_interrupted_turns.extend(left_play);
            }
        }
        let GuestSwap {
            outer,
            conn,
            i,
            mut play,
            player_save_projection,
            warden_loaded,
            eye,
            yaw,
            pitch,
            mode,
            creative,
            previous_mode: outer_previous,
            abilities: outer_abilities,
            permission,
            xp,
            level_up_sound,
            host_keys,
            screen,
            host_sign,
            host_book,
            host_command_block,
            host_mount_menu,
            craft_size,
            craft_table,
            craft_grid,
            container,
            mining,
            destroy_delay,
            using,
            use_duration,
            use_start,
            use_delay,
            shield_cooldown,
            cooldowns,
            xp_delay,
            attack_ticks,
            hand_strength,
            attack_item,
            attack_item_broken,
            swing,
            left,
            right,
            riding,
            host_station,
            sleeping,
            sleep_timer,
            spawn,
            respawn,
            message,
            host_ender,
            adv_loaded,
            last_inventory,
            levitation,
            marks,
            death_cause,
            combat,
            building_boxes,
            acting,
            acting_fake,
            acting_virtual_operator,
            known_movement,
            feedback,
            swings,
            projectiles,
            modifiers,
            equipment_applied,
        } = swap;
        // A turn left open inside this one (above) left its entry behind this one's.
        self.lan_outer_players.truncate(outer + 1);
        // `ServerPlayer.permissions()` back to the host's after the turn.
        self.ui.registries.permission = permission;
        self.sculk.swap_player(&mut play.sculk);
        // The guest's damage record back into their slot, the host's in place.
        let guest_combat = std::mem::replace(&mut self.combat, combat);
        self.guest_combat.insert(conn, guest_combat);
        play.modifiers = std::mem::replace(&mut self.applied_modifiers, modifiers);
        play.equipment_applied =
            std::mem::replace(&mut self.equipment_modifiers_applied, equipment_applied);
        // Projectile.setOwner: only a single interrupted guest can claim the displaced
        // shots. Several leave them ownerless, never the host's. Those guests have left
        // play, so their launches are not reported.
        for i in projectiles..self.creatures.projectiles.len() {
            self.creatures.projectiles.update(i, |p| {
                if p.owner == Some(horizon_client::mobs::Who::Player) && p.guest.is_none() {
                    p.guest = thrower;
                    if thrower.is_none() {
                        p.owner = None;
                    }
                }
            });
        }
        let listening =
            !displaced && mod_api::__private::listened(mod_api::HookId::PlayerLaunchProjectile);
        for projectile in projectiles..self.creatures.projectiles.len() {
            if !listening {
                break;
            }
            let item = match &self.creatures.projectiles[projectile].kind {
                horizon_client::projectiles::ProjectileKind::Snowball => {
                    Some("minecraft:snowball".to_owned())
                }
                horizon_client::projectiles::ProjectileKind::Egg => {
                    Some("minecraft:egg".to_owned())
                }
                horizon_client::projectiles::ProjectileKind::EnderPearl => {
                    Some("minecraft:ender_pearl".to_owned())
                }
                horizon_client::projectiles::ProjectileKind::Trident { .. } => {
                    Some("minecraft:trident".to_owned())
                }
                horizon_client::projectiles::ProjectileKind::Potion(stack, _) => {
                    Some(stack.item.to_string())
                }
                _ => None,
            };
            if let Some(item) = item {
                let Some(host) = self.lan.as_ref() else {
                    unreachable!("LanHost dropped inside a guest turn; closes are deferred");
                };
                let guest = &host.hub.guests[i];
                let (uuid, name) = (guest.uuid, guest.name.clone());
                self.native_player_launch_projectile(uuid, &name, &item);
            }
        }
        // After the listeners above: a hit one makes can still lend the displaced player.
        let Some(OuterPlayer {
            mut player,
            selected,
            attachments,
            ..
        }) = self.lan_outer_players.pop()
        else {
            unreachable!("a guest turn ends once, after the turns inside it");
        };
        // The guest's swings are theirs: the host's own count stays the host's.
        play.swings += self.swings_started.wrapping_sub(swings);
        self.swings_started = swings;
        feedback.restore_and_send(self, i, conn);
        let Some(host) = self.lan.as_mut() else {
            unreachable!("LanHost dropped inside a guest turn; closes are deferred");
        };
        host.hub.guests[i].residency.extract();
        self.hook.begin_loan();
        // The guest's name buffer waits for the next turn (the outer name comes back).
        if let Some(name) = self.lan_acting_name.take() {
            keep_name(name);
        }
        (
            self.lan_acting,
            self.lan_acting_name,
            self.lan_acting_uuid,
            self.lan_acting_permission,
            self.lan_acting_entity,
            self.lan_acting_spawn_protection,
        ) = acting;
        self.lan_acting_fake = acting_fake;
        self.lan_acting_virtual_operator = acting_virtual_operator;
        self.known_movement = known_movement;
        self.lan_building_boxes = building_boxes;
        play.death_cause = std::mem::replace(&mut self.ui.death_cause, death_cause);
        // An ender chest the guest opened: the menu shows their inventory
        // itself (lan_open_container), not a stand-in block entity.
        self.close_ender_chest();

        // What the action opened: handed to the guest instead of the host.
        let opened = self.container.take();
        let guest_table = std::mem::replace(&mut self.craft_table, craft_table);
        let opened_table = (std::mem::replace(&mut self.craft_size, craft_size) == 3)
            .then_some(guest_table)
            .flatten();
        play.craft_grid = std::mem::replace(&mut self.craft_grid, craft_grid);
        let opened_station = std::mem::replace(&mut self.station, host_station);
        let bed = std::mem::replace(&mut self.sleeping, sleeping);
        let guest_sleep_timer = std::mem::replace(&mut self.sleep_timer, sleep_timer);
        let guest_spawn = std::mem::replace(&mut self.spawn, spawn).map(|s| [s.x, s.y, s.z]);
        let guest_respawn = std::mem::replace(&mut self.respawn_config, respawn.0);
        self.level.spawn = respawn.1;
        // ServerPlayer.displayClientMessage(_, true): the guest's action bar.
        let guest_message = std::mem::replace(&mut self.message, message);
        self.lan_outer_ridings.pop();
        let guest_vehicle = std::mem::replace(&mut self.riding, riding);
        self.left = left;
        self.right = right;
        play = GuestPlay {
            mining,
            destroy_delay,
            using,
            use_duration,
            use_start,
            use_delay,
            shield_cooldown,
            cooldowns,
            xp_delay,
            attack_ticks,
            hand_strength,
            attack_item,
            attack_item_broken,
            swing,
            ..play
        };
        play.exchange_actions(self);
        self.container = container;
        self.screen = screen;
        // A sign the guest's placement opened (SignBlock.openTextEdit).
        let guest_sign = std::mem::replace(&mut self.sign_edit, host_sign);
        // A lectern the guest's use opened (LecternBlock.openScreen).
        let guest_lectern = match std::mem::replace(&mut self.book, host_book) {
            Some(crate::game::books::BookScreen::View {
                lectern: Some(key), ..
            }) => Some(key),
            _ => None,
        };
        // A command block the guest's use opened (Player.openCommandBlock).
        let guest_command_block =
            std::mem::replace(&mut self.command_block_screen, host_command_block).map(|s| s.pos());
        // A mount inventory the guest's action opened (shift + use, or the
        // inventory key while riding).
        let mut guest_mount_menu = std::mem::replace(&mut self.mount_menu, host_mount_menu);
        self.keys = host_keys;
        let new_mode = self.mode_id();
        let turn_previous = std::mem::replace(&mut self.previous_mode, outer_previous);
        let turn_abilities = std::mem::replace(&mut self.acting_abilities, outer_abilities);
        // `ServerPlayer.addAdditionalSaveData`: the guest's saved compound, which every save
        // of the guest writes from, carries the marks as the turn left them.
        self.adv.marks.store(&mut self.level.player_extra);
        let Some(host) = self.lan.as_mut() else {
            unreachable!("LanHost dropped inside a guest turn; closes are deferred");
        };
        enum TurnTeleport {
            Command([f64; 3], [bool; 3]),
            Position([f64; 3]),
            Rider([f64; 3]),
        }
        let released_vehicle = host.hub.guests[i]
            .vehicle
            .filter(|id| Some(*id) != guest_vehicle);
        let (stat_events, name, teleport) = host.hub.guests.update_nameless(i, |g| {
            let mut teleport = None;
            g.attachments = std::mem::replace(&mut self.player_state.attachments, attachments);
            let left_vehicle = g.vehicle.filter(|_| guest_vehicle.is_none());
            if guest_vehicle.is_none() {
                (g.vehicle_good, g.vehicle_first_good) = (None, None);
            }
            g.vehicle = guest_vehicle;
            let fell_asleep = bed.is_some() && g.bed.is_none();
            (g.bed, g.sleep_timer, g.spawn) = (bed, guest_sleep_timer, guest_spawn);
            g.respawn_elsewhere = guest_respawn.map(|c| c.saved());
            g.sleeping = g.bed.is_some();
            if fell_asleep {
                g.woke_from = None;
            }
            if let Some((text, _)) = guest_message {
                g.send(&C::SystemChat(play::SystemChat {
                    content: literal(&text),
                    overlay: true,
                }));
            }
            std::mem::swap(&mut self.ender_items, &mut g.ender_items);
            std::mem::swap(&mut self.adv.progress, &mut g.advancements);
            std::mem::swap(&mut self.adv.changed, &mut g.advancements_changed);
            std::mem::swap(&mut self.adv.unlocked, &mut g.recipes_unlocked);
            std::mem::swap(&mut self.level.recipe_book, &mut g.recipe_book);
            std::mem::swap(&mut self.level.player_extra, &mut g.saved);
            std::mem::swap(&mut self.sculk.tracker, &mut g.warden);
            self.sculk.tracker_loaded = warden_loaded;
            std::mem::swap(&mut self.level.last_death, &mut g.last_death);
            self.level.player_impulse = player_save_projection.0;
            self.level.player_fall_particles = player_save_projection.1;
            self.level.abilities = player_save_projection.2;
            self.level.fly_speed = player_save_projection.3;
            std::mem::swap(&mut self.stats, &mut play.stats);
            std::mem::swap(&mut self.hook, &mut play.hook);
            self.adv.loaded = adv_loaded;
            play.last_inventory = std::mem::replace(&mut self.adv.last_inventory, last_inventory);
            play.levitation = std::mem::replace(&mut self.adv.levitation, levitation);
            play.marks = std::mem::replace(&mut self.adv.marks, marks);
            let stat_events = std::mem::take(&mut play.stats.events);
            let name = g.name.clone();
            self.potions.swap_player(&mut g.effects, &mut play.potions);
            if let Some((key, expected)) = host_ender {
                if self.world.block_entities.generation(&key) == expected {
                    self.world
                        .block_entities
                        .insert(key, BlockEntity::Chest(self.ender_items.clone()));
                }
                self.ender_open = Some((key, expected));
            }
            play.level_up_sound = std::mem::replace(&mut self.level_up_sound, level_up_sound);
            let new_xp = std::mem::replace(&mut self.experience, xp);
            g.xp_level = new_xp.level;
            g.xp_progress = new_xp.progress;
            g.xp_total = new_xp.total;
            g.score = new_xp.score;
            self.mode = mode;
            self.creative = creative;
            g.selected = std::mem::replace(&mut self.selected, selected);
            std::mem::swap(&mut self.inventory, &mut g.inventory);
            std::mem::swap(&mut self.armor, &mut g.armor);
            std::mem::swap(&mut self.location_equipment, &mut g.location_equipment);
            std::mem::swap(
                &mut self.force_location_effects,
                &mut g.force_location_effects,
            );
            std::mem::swap(&mut self.offhand, &mut g.offhand);
            std::mem::swap(&mut self.equipment, &mut g.equipment);
            std::mem::swap(&mut self.carried, &mut g.carried);
            // A teleport with a rotation (commands) turns the guest. `/rotate`
            // (ServerPlayer.forceSetRotation) sends the rotation alone, rider or not.
            let forced = std::mem::take(&mut self.rotation_forced);
            let turned = !forced && [self.yaw, self.pitch] != [g.yaw, g.pitch];
            [g.yaw, g.pitch] = [self.yaw, self.pitch];
            if forced {
                g.send(&C::PlayerRotation(play::PlayerRotation {
                    yaw: g.yaw,
                    relative_yaw: false,
                    pitch: g.pitch,
                    relative_pitch: false,
                }));
            }
            self.yaw = yaw;
            self.pitch = pitch;
            self.eye = eye.1;
            std::mem::swap(&mut self.player, &mut player);
            if let Some(mut m) = player {
                // Travel can end a glide on a climbable before the next action.
                g.fall_flying = m.fall_flying;
                g.horizontal_collision = m.collision.horizontal;
                g.vertical_collision = m.collision.vertical;
                g.vertical_collision_below = m.collision.below;
                g.health = m.health.health();
                g.food = m.health.food.food;
                g.saturation = m.health.food.saturation;
                // A teleport (commands, a pearl) moves the guest; a pearl's is
                // sent even to where they stand (ServerPlayer.teleport).
                let at = [m.position.x, m.position.y, m.position.z];
                // A hit with extra knockback stopped the guest's sprint
                // (Player.causeExtraKnockback's setSprinting(false)).
                if !m.sprinting {
                    g.sprinting = false;
                }
                m.sprinting = false;
                // The acting body's glide flag is authoritative for this turn.
                // In a nested turn this is the inner guest, never the suspended
                // outer actor whose body the swap restores above.
                g.fall_flying = m.fall_flying;
                // ServerPlayer.indicateDamage: the hit's direction to the player.
                if let Some(yaw) = m.health.indicated_dir.take() {
                    g.send(&C::HurtAnimation(play::HurtAnimation {
                        id: g.entity_id,
                        yaw,
                    }));
                }
                let teleported = std::mem::take(&mut m.teleported);
                let teleported_delta = m.teleported_delta;
                m.teleported_delta = [false; 3];
                let moved: f64 = (0..3).map(|k| (at[k] - g.position[k]).powi(2)).sum();
                g.motion = Some(Box::new(m));
                // The pearl and the bed took the rider out of its vehicle at their
                // source (`stop_riding`), so `left_vehicle` already says so.
                // ServerPlayer.dismountTo: the client hears it is out of the
                // vehicle before the teleport beside it. A rider sits where its
                // vehicle puts it (lan_vehicles.rs), with no teleport.
                if let Some(vehicle) = left_vehicle {
                    g.send(&C::SetPassengers(play::SetPassengers {
                        vehicle: vehicle as i32,
                        passengers: Vec::new(),
                    }));
                }
                if g.vehicle.is_none() && (moved > 0.0001 || turned || teleported) {
                    // A command's teleport carries its relative axes as the
                    // packet's DELTA flags; any other move is absolute.
                    if teleported {
                        teleport = Some(TurnTeleport::Command(at, teleported_delta));
                    } else {
                        teleport = Some(TurnTeleport::Position(at));
                    }
                } else if teleported {
                    // ServerPlayer.startRiding and an asPassenger transition also
                    // teleport the rider. Retain its mount and publish its body.
                    teleport = Some(TurnTeleport::Rider(at));
                }
            }
            (stat_events, name, teleport)
        });
        match teleport {
            Some(TurnTeleport::Command(at, delta)) => host.hub.teleport_command(i, at, delta),
            Some(TurnTeleport::Position(at)) => host.hub.teleport(i, Some(at)),
            Some(TurnTeleport::Rider(at)) => host.hub.teleport_rider(i, at),
            None => {}
        }
        let g = &host.hub.guests[i];
        if new_mode != g.game_mode {
            let conn = g.conn;
            host.hub
                .set_game_mode(conn, new_mode, &self.world, Some(self.collision));
        }
        // The turn's previous mode, as `Game::set_mode` kept it: the mode left
        // by the turn's last change, when it changed more than once.
        host.hub.guests.update_nameless(i, |g| {
            g.previous_game_mode = turn_previous.map(GameMode::id);
            // The turn's abilities: a mode change made in it set the flags first
            // (`Game::set_mode`), then a mod's writes won, as in vanilla.
            if let Some(now) = turn_abilities
                && now != g.abilities
            {
                g.abilities = now;
                g.send(&g.abilities_packet());
            }
        });
        // LivingEntity.checkTotemDeathProtection's entity event, to every
        // client tracking the guest and its own; this window draws it too.
        if let Some(body) = totem {
            let g = &host.hub.guests[i];
            let id = g.entity_id;
            let pos = g.position;
            let client_tick = g.record.as_ref().map_or(0, |r| r.ended());
            let hand = body.hand;
            host.hub.entity_event(id, crate::game::totem::TOTEM_EVENT);
            host.hub.record_combat_event(
                conn,
                horizon_client::lan::prediction::window::CombatEventKind::TotemPop {
                    pos,
                    hand,
                    client_tick,
                },
                Some([
                    pos[0].floor() as i32,
                    pos[1].floor() as i32,
                    pos[2].floor() as i32,
                ]),
                None,
            );
            host.hub.record_guest_equip(
                conn,
                horizon_client::lan::prediction::window::EquipSwapCause::TotemConsume,
            );
            if self.player.is_some() {
                self.totem_event(horizon_client::particles::TrackingTarget::Entity(id), body);
            }
        }
        if let Some(host) = self.lan.as_mut() {
            host.hub.record_guest_vitals(conn);
        }
        let Some(host) = self.lan.as_mut() else {
            unreachable!("LanHost dropped inside a guest turn; closes are deferred");
        };
        host.play.insert(conn, play);
        let finished = self.lan_guest_swaps.pop();
        debug_assert_eq!(finished, Some(conn));
        host.hub.guests[i].residency.put_back();
        host.play[&conn].hook.finish_loan();
        match self.lan_acting {
            Some(outer) => {
                if let Some(guest) = host.hub.guest(outer) {
                    guest.residency.put_back();
                }
            }
            None => self.resident_entities.local_player.put_back(),
        }
        self.hook.finish_loan();
        if let Some(vehicle) = released_vehicle {
            self.release_removed_vehicle(vehicle);
        }
        self.bind_current_hook_residency();
        if self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.provenance_on())
        {
            if self.lan_guest_swaps.is_empty() {
                self.observe_finished_guest(i);
                while let Some(conn) = self.provenance_finished_guests.pop() {
                    if let Some(index) = self.guest_index(conn) {
                        self.observe_finished_guest(index);
                    }
                }
            } else if !self.provenance_finished_guests.contains(&conn)
                && self.provenance_guest_pending(i)
            {
                self.provenance_finished_guests.push(conn);
            }
        }
        let mut turn_events = turn_events;
        for event in turn_events.drain(..) {
            match event {
                MotionEvent::Health(horizon_client::health::HealthEvent::DamageBroadcast {
                    source,
                }) => self.guest_damage_broadcast(conn, source),
                MotionEvent::HurtSound(sound) => self.guest_hurt_sound(conn, sound),
                MotionEvent::LavaBurn { pitch } => self.guest_lava_burn(conn, pitch),
                _ => {}
            }
        }
        if turn_events.capacity() <= 64 {
            TURN_EVENT_POOL.set(turn_events);
        }
        self.stat_criteria_changed(&name, stat_events);
        self.finish_ender_request(conn);
        if let Some(pos) = opened {
            self.lan_open_container(conn, pos);
        }
        if let Some(station) = opened_station {
            self.lan_station_opened(conn, station);
        }
        if let Some(edit) = guest_sign {
            self.lan_open_sign_editor(conn, edit);
        }
        if let Some(key) = guest_lectern {
            self.lan_open_lectern(conn, key);
        }
        if let Some(pos) = guest_command_block {
            self.lan_open_command_block(conn, pos);
        }
        if let Some(pos) = opened_table {
            self.lan_open_crafting(conn, pos);
        }
        for (mob, replaced) in guest_mount_menu.take_written() {
            self.mount_menu_written(mob, replaced);
        }
        if let Some(mob) = guest_mount_menu.opened_mob() {
            self.lan_open_mount(conn, mob);
        }
        // The turn's teleports are in the hub now: the mods hear them.
        self.flush_teleport_notes();
        if let Some(host) = self.lan.as_ref() {
            refresh_building_player(host, conn);
        }
        // An inner turn can move, kill, or change the mode of a hub-owned body.
        if let (Some(actor), Some(host)) = (self.lan_acting, self.lan.as_ref()) {
            self.lan_building_boxes =
                self.lan_building_boxes
                    .for_turn(actor, None, building_players(host));
        }
        if let Some(payload) = panic {
            std::panic::resume_unwind(payload);
        }
    }

    /// `ServerLevel.broadcastDamageEvent` for a guest that took an unblocked hit.
    pub(super) fn guest_damage_broadcast(
        &mut self,
        conn: u32,
        source: horizon_world::damage_source::DamageTypeId,
    ) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let Some(g) = host.hub.guest(conn) else {
            return;
        };
        let (id, at) = (g.entity_id, g.position);
        let kind = self
            .health_resources
            .damage
            .definition(source)
            .map_or("minecraft:generic", |d| d.name.as_str());
        host.hub.damage_event(id, kind, None, None, at);
    }

    /// `Player.playSound` excludes the guest; its client plays its own sound.
    /// The copy the others hear is `LivingEntity.makeSound`'s, at
    /// `getSoundVolume` and `getVoicePitch`.
    pub(super) fn guest_hurt_sound(&mut self, conn: u32, sound: &str) {
        let pitch = crate::game::remote::player_voice_pitch();
        self.own_sound(conn, sound, 1.0, pitch);
    }

    /// `Entity.lavaHurt`'s GENERIC_BURN for a guest whose lava hit landed:
    /// `playSound(null, ...)` in the player's source reaches every player
    /// around, the burning one included.
    pub(super) fn guest_lava_burn(&mut self, conn: u32, pitch: f32) {
        let Some(at) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| g.position)
        else {
            return;
        };
        let sound = "minecraft:entity.generic.burn";
        // The host's local copy takes the packet's Players source, so muting
        // the player category silences it on this side too.
        self.audio.play_unshared_on(
            mod_api::SoundSource::Players as usize,
            sound,
            Some(at),
            0.4,
            pitch,
        );
        self.send_level_sound(
            LevelSound::new(sound, at, 0.4, pitch).in_source(mod_api::SoundSource::Players),
            None,
        );
    }

    /// `ServerLevel.players()` in turn: the host's own player, then each
    /// guest in the level in place with their state swapped in (`as_guest`).
    /// What reaches the players around a point (a beacon's powers, a splash
    /// potion, a warden's darkness, an elder guardian's curse) lands on each
    /// of them, not only on the host. A server has no player of its own.
    pub(in crate::game) fn for_each_player(&mut self, mut f: impl FnMut(&mut Self)) {
        if self.player.is_some() && !self.lan_acting_fake {
            f(self);
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let conns: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g) && g.loaded && !g.dead)
            .map(|g| g.conn)
            .collect();
        for conn in conns {
            self.as_guest(conn, &mut f);
        }
    }

    /// [`for_each_player`](Self::for_each_player) for an effect that reaches only the players whose box meets `area`:
    /// the same calls in the same order for every player `f` can change, with the guests whose box cannot meet `area`
    /// (`Guest::bounds`, read from the hub's box index, `GuestList::each_meeting`) left out before their turn is
    /// entered. `f` must do nothing to a player whose box does not meet `area`. The guest whose turn is running keeps
    /// its place whatever its row says (its body is the one in play). A splash potion landing in a crowd
    /// entered every player of it.
    pub(in crate::game) fn for_each_player_meeting(
        &mut self,
        area: horizon_core::geometry::Aabb,
        mut f: impl FnMut(&mut Self),
    ) {
        if self.player.is_some() && !self.lan_acting_fake {
            f(self);
        }
        let acting = self.lan_acting;
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let guests = &host.hub.guests;
        let mut rows: Vec<usize> = Vec::new();
        guests.each_meeting(area, |i, _| rows.push(i));
        if let Some(conn) = acting
            && let Some(i) = guests.iter().position(|g| g.conn == conn)
        {
            rows.push(i);
        }
        rows.sort_unstable();
        rows.dedup();
        let conns: Vec<u32> = rows
            .into_iter()
            .map(|i| &guests[i])
            .filter(|g| host.hub.here(g) && g.loaded && !g.dead)
            .map(|g| g.conn)
            .collect();
        for conn in conns {
            self.as_guest(conn, &mut f);
        }
    }

    /// The game mode fields without `set_mode`'s side effects on the host.
    pub(super) fn set_mode_raw(&mut self, id: i32) {
        self.mode = crate::game::game_mode::mode_from_id(id);
        self.creative = self.mode == GameMode::Creative;
    }
}

thread_local! {
    /// The empty event list the next turn's body starts with: the last turn's, emptied, so its
    /// events (a move records one each) do not grow a list afresh every tick.
    static TURN_EVENT_POOL: std::cell::Cell<Vec<MotionEvent>> = const { std::cell::Cell::new(Vec::new()) };
}

#[cfg(test)]
#[path = "tests/crash_teardown_tests.rs"]
mod crash_teardown_tests;

#[cfg(test)]
#[path = "tests/players_meeting_tests.rs"]
mod players_meeting_tests;

#[cfg(test)]
mod name_buffer_tests {
    use super::{acting_name, keep_name};

    /// The copy is the name whatever buffer it is made in, and a kept buffer is the next copy's (its allocation: no
    /// new one for a name that fits).
    #[test]
    fn a_kept_buffer_is_the_next_names() {
        let first = acting_name("LongerName_1234");
        assert_eq!(first, "LongerName_1234");
        let at = first.as_ptr();
        keep_name(first);
        let second = acting_name("Name_2");
        assert_eq!(second, "Name_2");
        assert_eq!(second.as_ptr(), at, "the kept buffer is reused");
        keep_name(second);
        let third = acting_name("Name_3");
        assert_eq!(third, "Name_3");
        assert_eq!(third.as_ptr(), at);
    }
}
