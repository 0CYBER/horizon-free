//! Keys, clicks, attacks, drops and chat the player sends to the server.

use super::*;
use horizon_protocol::adapter::ServerVersion;

/// Whether `Minecraft.pauseGame` cancels the use on a server of `version`. CANCEL_USE_ITEM is
/// 26.4's: 26.3's `pauseGame` only opened the menu, the use ran on behind it and was released on
/// the first tick after closing. Ending it here alone would leave such a server using the item.
pub(super) fn pause_cancels_use(version: ServerVersion) -> bool {
    !version.at_most(ServerVersion::V26_3)
}

impl Game<'_> {
    pub(super) fn request_remote_mining_stop_body(&mut self) {
        if let Some(r) = self.remote.as_mut() {
            r.stop_mining = true;
        }
    }

    pub(super) fn remote_handle_input_body(&mut self) {
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        let mut input = r.input.take_queued();
        let stop = std::mem::take(&mut r.stop_mining);
        // Minecraft.tick runs handleKeybinds only while `gui.screen() == null`: a
        // book, a sign editor, a dialog or a prompt over the world (each a
        // `Screen` in vanilla) stops the attack and use mappings from acting,
        // and `KeyMapping.releaseAll` let go of the buttons when it opened
        // (`track_toggle_screens`), so a dig held into a book ends (#9729).
        let ready = r.loaded_sent
            && self.screen == Screen::Playing
            && self.sleeping.is_none()
            && !self.screen_over_playing();
        // Minecraft.tick: `gui.screen() != null` → `missTime = 10000`, before
        // handleKeybinds and its count-down, which runs only with no screen.
        // A remote client never reaches `tick_local_hand`'s else branch, so
        // the set runs here under the same conditions: a screen of its own
        // (`Screen::Playing` is vanilla's null), the title screen, sleeping,
        // or a screen over the world (a book, sign, dialog or prompt is a
        // vanilla `Screen`). The loading screen rides over `Playing` with
        // none of these, as on the local path; its close grabs through
        // `capture_vanilla_grab` instead.
        let screen_open = self.screen != Screen::Playing
            || self.title.is_some()
            || self.sleeping.is_some()
            || self.screen_over_playing();
        if screen_open {
            self.hand_input.clicks.miss_time = 10000;
        }
        // MultiPlayerGameMode.tick, first in Minecraft.tick, screen or not: the slot
        // chosen since the last tick (the wheel, the last tick's number keys, the
        // server's SetHeldSlot) goes out before anything else of this tick.
        self.remote_send_carried();
        // ClientPacketListener.tick runs right after ensureHasSentCarriedItem
        // inside MultiPlayerGameMode.tick, so a newly ready profile key pair
        // sends ChatSessionUpdate before handleKeybinds and player movement.
        self.tick_chat_session();
        if stop || !ready {
            self.stop_remote_mining();
        }
        if !ready {
            // A screen's opening released the keys (`KeyMapping.releaseAll`).
            self.hand_input.hotbar.clear();
            self.legacy_block_suppressed = None;
            return;
        }
        if !self.right {
            self.legacy_block_suppressed = None;
        }
        // The remote client's handleKeybinds path (integrated and dedicated
        // servers): offer the same replaceable click input as the local hand.
        // `attack` and `use_item` stay bound to `key.attack` / `key.use`
        // (`self.left` / `self.right`, which include agent and pad holds)
        // rather than raw `mouse_held()`, so rebound mouse buttons do not
        // trigger `attack_down` or `use_down`.
        let (attack, use_item) = (self.left, self.right);
        let [attack_clicks, use_clicks, _] = input.queued();
        let adjusted =
            self.apply_remote_click_input(false, [attack_clicks, use_clicks], attack, use_item);
        if adjusted.attack_clicks != attack_clicks {
            input.set_queued(
                horizon_client::interaction_input::Button::Attack,
                adjusted.attack_clicks,
            );
        }
        if adjusted.use_clicks != use_clicks {
            input.set_queued(
                horizon_client::interaction_input::Button::Use,
                adjusted.use_clicks,
            );
        }
        input.tick(
            &mut RemoteInputWorld(self),
            adjusted.attack_down,
            adjusted.use_down,
        );
        // Minecraft.tick counts `missTime` down after `handleKeybinds`, so a miss's 10
        // ticks start after this tick's attack. With a screen open there is
        // no count-down (the screen tick above keeps it at 10000).
        if !screen_open && self.hand_input.clicks.miss_time > 0 {
            self.hand_input.clicks.miss_time -= 1;
        }
        if let Some(r) = self.remote.as_mut() {
            input.merge_queued(std::mem::take(&mut r.input));
            r.input = input;
        }
    }

    /// Dispatches `client_click_input` for the remote client (`held_repeat`
    /// `false` before queued clicks, `true` before held repeats) and syncs
    /// `right_click_delay` into `use_delay` so mods control remote repeats.
    fn apply_remote_click_input(
        &mut self,
        held_repeat: bool,
        queued: [u32; 2],
        attack_down: bool,
        use_down: bool,
    ) -> mod_api::ClickInput {
        let right_click_delay = i32::try_from(self.use_delay).unwrap_or(i32::MAX);
        let vanilla = mod_api::ClickInput {
            miss_time: self.hand_input.clicks.miss_time,
            right_click_delay,
            use_delay: self.use_delay,
            attack_clicks: queued[0],
            use_clicks: queued[1],
            attack_down,
            use_down,
        };
        let mut replacement = None;
        self.native_client_click_input(mod_api::__private::ClientClickInputCall {
            held_repeat,
            vanilla,
            input: &mut replacement,
        });
        let Some(adjusted) = replacement else {
            return vanilla;
        };
        let (miss_time, use_delay, right_click_delay) =
            crate::game::resolve_click_delays(vanilla, adjusted);
        self.hand_input.clicks.miss_time = miss_time;
        self.use_delay = use_delay;
        self.hand_input.clicks.right_click_delay = right_click_delay;
        adjusted
    }

    /// Second `client_click_input` phase (`held_repeat = true`) on a connected
    /// client, after queued clicks and before held use/attack repeats.
    pub(super) fn remote_held_repeat_click_input(
        &mut self,
        attack_down: bool,
        use_down: bool,
    ) -> (bool, bool) {
        let adjusted = self.apply_remote_click_input(true, [0, 0], attack_down, use_down);
        (adjusted.attack_down, adjusted.use_down)
    }

    /// `MultiPlayerGameMode.ensureHasSentCarriedItem`: the server hears of a
    /// new selected slot before anything the slot acts with.
    pub(super) fn remote_send_carried_body(&self) {
        if let Some(r) = &self.remote
            && r.carried.get() != Some(self.selected)
        {
            r.carried.set(Some(self.selected));
            self.send_play(S::SetCarriedItem(play::SetCarriedItem {
                slot: self.selected as i16,
            }));
        }
    }

    /// `MultiPlayerGameMode.attack` runs `Player.attack` on this client too: its
    /// `isSweepAttack` for a damaging hit on `target` (`living`: a
    /// `LivingEntity`, which may be hit critically). Only the server sweeps.
    pub(super) fn remote_sweep_event_body(&mut self, target: &str, living: bool, sent: bool) {
        if !mod_api::__private::listened(mod_api::HookId::SweepAttack)
            && !mod_api::__private::listened(mod_api::HookId::CriticalHitV2)
            && !mod_api::__private::has_part_hook(mod_api::HookId::CanPerformAction)
        {
            return;
        }
        let (scale, damage) = self.remote_base_attack();
        // Player.getEnchantedDamage returns the base unchanged on the client:
        // no magic boost can admit a hit with zero scaled base damage here.
        let damaging = damage * (0.2 + scale * scale * 0.8) > 0.0;
        if !damaging {
            return;
        }
        let mut crit = living && self.critical_attack(scale);
        // The integrated server hears this hit over its memory connection.
        // Only a client of an external server makes a separate mod decision.
        if living && sent && self.input_is_external_multiplayer() {
            let mut ignored_multiplier = if crit { 1.5 } else { 1.0 };
            crit = self.decide_critical_hit(target, crit, &mut ignored_multiplier);
        }
        self.sweep_decision(scale, crit, target);
    }
    /// The entity type of the boat, minecart, armor stand, primed TNT or End crystal with
    /// server id `id` that an attack reaches `Player.attack`'s sweep check on,
    /// and whether it is living. A painting or item frame is not: on this
    /// client `skipAttackInteraction` hurts it and stops the attack there.
    pub(super) fn remote_attacked_object_body(&self, id: i32) -> Option<(String, bool)> {
        if let Some(row) = self
            .remote
            .as_ref()
            .and_then(|r| r.general_entities.shown(id))
        {
            return Some((row.kind.clone(), false));
        }
        let id = id as u32;
        if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            return Some((b.entity_type(), false));
        }
        if let Some(c) = self.carts.iter().find(|c| c.id == id) {
            return Some((c.kind.id().to_owned(), false));
        }
        if self.armor_stands.iter().any(|a| a.id == id) {
            return Some(("minecraft:armor_stand".to_owned(), true));
        }
        if self.tnts.iter().any(|tnt| tnt.id == id) {
            return Some(("minecraft:tnt".to_owned(), false));
        }
        self.crystals
            .iter()
            .any(|c| c.id == id)
            .then(|| ("minecraft:end_crystal".to_owned(), false))
    }
    /// `MultiPlayerGameMode.attack` runs `Player.attack` on this client too.
    /// For targets whose `Entity.hurtClient` returns true (`RemotePlayer`, boats, minecarts,
    /// End crystals and shulker bullets), a hit with extra knockback runs the attacker's side of
    /// `causeExtraKnockback`: the 0.6 horizontal speed cut and the sprint stop. Without it the
    /// next move outruns the server's player.
    pub(super) fn remote_attacker_extra_knockback(&mut self) {
        let (strength, damage, knockback, sprinting) = self.remote_attack_inputs();
        self.apply_remote_attacker_extra_knockback(strength, damage, knockback, sprinting);
    }

    fn apply_remote_attacker_extra_knockback(
        &mut self,
        strength: f32,
        damage: f32,
        knockback: f32,
        sprinting: bool,
    ) {
        if !horizon_client::attack_strength::attacker_slows_after_hit(
            damage, knockback, strength, sprinting,
        ) {
            return;
        }
        if let Some(p) = self.player.as_mut() {
            let slowdown = horizon_client::attack_strength::ATTACKER_SLOWDOWN;
            p.velocity = Vec3::new(
                p.velocity.x * slowdown,
                p.velocity.y,
                p.velocity.z * slowdown,
            );
        }
        self.stop_sprint_after_extra_knockback();
    }

    fn remote_base_attack(&mut self) -> (f32, f32) {
        // `getAttackStrengthScale(0.5)`: here the ticker is `hand_strength`'s
        // (`attack_ticks` only counts in the local world), and the attack
        // speed is the player's synced attribute, which a server may change.
        let speed = self
            .own_attribute("minecraft:attack_speed")
            .unwrap_or_else(|| self.main_hand_attack_speed());
        let strength = self.hand_strength.scale(0.5, speed);
        // Player.attack's damage: a riptide spin's, or this client's own
        // ATTACK_DAMAGE, which the held item and effects don't change here.
        let spin = self.player.as_ref().map_or(0.0, |p| p.auto_spin_attack_dmg);
        let damage = if spin > 0.0 {
            spin
        } else {
            self.own_attribute("minecraft:attack_damage")
                .map_or(1.0, |v| v as f32)
        };
        (strength, damage)
    }

    fn remote_attack_inputs(&mut self) -> (f32, f32, f32, bool) {
        let (strength, damage) = self.remote_base_attack();
        let knockback = self
            .own_attribute("minecraft:attack_knockback")
            .map_or(0.0, |v| v as f32);
        let sprinting = self.player.as_ref().is_some_and(|p| p.sprinting);
        (strength, damage, knockback, sprinting)
    }

    /// `MultiPlayerGameMode.attack` runs `Player.attack` on this client too.
    /// For a mob `hurtOrSimulate` fails here (`Entity.hurtClient`), so the
    /// hit has no attacker side; but `RemotePlayer.hurtClient` is true, so a
    /// hit on another player emits local crit particles and runs the attacker's
    /// side of `causeExtraKnockback`.
    pub(super) fn remote_player_attack_body(&mut self, mob: usize) {
        // Java dispatches this through the target's RemotePlayer type. The
        // level_players map is profile bookkeeping and can lag the entity;
        // mobs must stay out because their hurtClient returns false.
        if self.mobs[mob].kind.id != "minecraft:player" {
            return;
        }
        let (strength, damage, knockback, sprinting) = self.remote_attack_inputs();
        // attackVisualEffects: a RemotePlayer's hurtClient is true, so a
        // critical hit (full strength, canCriticalAttack) with damage left
        // after baseDamageScaleFactor runs LocalPlayer.crit, this client's
        // own CRIT emitter beside the one the server's Animate brings.
        // magicBoost is 0 on a client, so no ENCHANTED_HIT one.
        if damage * (0.2 + strength * strength * 0.8) > 0.0 && self.critical_attack(strength) {
            use horizon_client::particles::{ParticleOptions, ParticleType};
            let m = &self.mobs[mob];
            self.particles.tracking_emitter(
                ParticleOptions::simple(ParticleType::Crit),
                TrackingTarget::Entity(m.id as i32),
                mob_tracking_body(m),
            );
        }
        self.apply_remote_attacker_extra_knockback(strength, damage, knockback, sprinting);
    }
    /// The latency the server's player list gives this player
    /// (`PlayerInfo.getLatency`), none before the server lists it. A new entry reads 0 until the
    /// server's first latency update (every 600 ticks).
    pub(super) fn own_latency_body(&self) -> Option<i32> {
        let r = self.remote.as_ref()?;
        r.tab_players.get(&r.profile).map(|me| me.latency)
    }

    /// An attribute's value on this client's player, if its map has the attribute.
    pub(super) fn own_attribute_body(&mut self, id: &str) -> Option<f64> {
        let p = self.player.as_mut()?;
        let key = p.attributes.key(id)?;
        p.attributes.lookup(Some(&key))?;
        p.attributes
            .value(Some(key), horizon_world::attribute_map::ValueKind::Computed)
            .ok()
    }

    /// Keys with a multiplayer meaning; returns true when consumed.
    pub(super) fn remote_key_body(&mut self, key: KeyCode) -> Result<bool> {
        if self.screen != Screen::Playing {
            if (key == KeyCode::KeyE || key == KeyCode::Escape) && self.screen == Screen::Inventory
            {
                self.remote_close_container();
                self.set_screen(Screen::Playing);
                self.capture(true);
                return Ok(true);
            }
            return Ok(false);
        }
        match key {
            KeyCode::KeyT | KeyCode::Slash => {
                // ChatScreen, over the server's command tree. `Gui.handleKeybinds` opens it from
                // key.chat and key.command only: no vanilla mapping defaults to Enter, and a key
                // with no mapping reaches here unchanged, so Enter must not open the chat.
                self.open_chat_method(if key == KeyCode::Slash { "/" } else { "" });
                // `Minecraft.handleKeybinds` opens it in the call that then
                // releases an active use (Gui.handleKeybinds runs before the
                // isUsingItem branch).
                self.release_use_for_keybind_screen();
                Ok(true)
            }
            KeyCode::KeyQ => {
                if self.spectator() {
                    return Ok(true);
                }
                let agent_drop = self.agent.drop_press;
                if let Some(r) = self.remote.as_mut() {
                    r.pending_keys.push((key, agent_drop));
                }
                Ok(true)
            }
            // Open the ridden vehicle's own screen (`HasCustomInventoryScreen`)
            // instead of the player's inventory: riding a horse, llama or
            // chest boat, the inventory key sends
            // ServerboundPlayerCommandPacket OPEN_INVENTORY.
            KeyCode::KeyE if self.riding_mount_with_menu() || self.riding_chest_boat() => {
                if self.in_portal_transition() {
                    return Ok(true);
                }
                if let Some(r) = self.remote.as_mut() {
                    r.pending_keys.push((key, None));
                }
                Ok(true)
            }
            KeyCode::KeyE => {
                if self.in_portal_transition() {
                    return Ok(true);
                }
                // The inventory opens without telling the server.
                if self.tutorial.open_inventory() {
                    self.persist_tutorial_step();
                }
                self.recipe_ui.reset_screen();
                if self.creative {
                    self.set_screen(Screen::Creative);
                    self.refresh_creative_tabs();
                    self.creative_screen.reopen();
                    self.refresh_saved_hotbars();
                } else {
                    self.set_screen(Screen::Inventory);
                }
                self.craft_size = 2;
                self.capture(false);
                // `Minecraft.handleKeybinds` opens the inventory in the same
                // call that then releases an active use.
                self.release_use_for_keybind_screen();
                Ok(true)
            }
            _ => Ok(false),
        }
    }
    /// `Minecraft.handleKeybinds`: a key that opens a screen runs
    /// `Gui.setScreen`, whose `KeyMapping.releaseAll` clears the use key, and
    /// the same invocation then releases an active use
    /// (`player.isUsingItem() && !keyUse.isDown()` → `releaseUsingItem`).
    /// Only the screens opened from those keybinds do this (inventory, chat,
    /// advancements); server containers, mount inventories and dialogs release
    /// on the first tick after closing instead, as vanilla does. Pausing
    /// cancels the use (`cancel_use_for_pause`).
    pub(super) fn release_use_for_keybind_screen_body(&mut self) {
        // Only a server's client holds a use to release.
        if self.remote.is_none() {
            return;
        }
        // `KeyMapping.releaseAll` clears key.use; without this the button still
        // reads held and a use would start again on the first tick back.
        self.right = false;
        horizon_client::interaction_input::release_on_screen_open(&mut RemoteInputWorld(self));
    }
    /// `Minecraft.pauseGame`, after `Gui.setPauseScreen` and whether or not that opened the
    /// menu: `LocalPlayer.cancelUsingItem` ends the use with no release (a drawn bow does not
    /// shoot) and tells the server with CANCEL_USE_ITEM.
    pub(super) fn cancel_use_for_pause_body(&mut self) {
        // A replay's use is the recorded player's.
        if self.replay.playing() {
            return;
        }
        let Some(r) = self.remote.as_ref() else {
            self.stop_active_item_use();
            return;
        };
        let Some((slot, ticks)) = self.using else {
            return;
        };
        if !pause_cancels_use(r.session.server_version()) {
            return;
        }
        // A mod's claimed use is this client's alone.
        if self.mod_use_tick(slot, ticks, true) {
            return;
        }
        let hand = self.used_hand().unwrap_or(self.hand);
        let time_left = super::super::item_use::ticks_left(self.use_duration, ticks);
        // The stack the use began with, as `release_remote_use` notifies it.
        let started = self
            .remote
            .as_mut()
            .and_then(|r| r.use_item.take())
            .or_else(|| self.use_start.item.clone());
        self.using = None;
        self.use_start = Default::default();
        if let Some(stack) = self.stack_in(slot).cloned() {
            self.stopped_using(&started.unwrap_or(stack), None, hand, time_left);
        }
        self.send_action(7);
    }
    /// `MultiPlayerGameMode.releaseUsingItem`: sends `RELEASE_USE_ITEM` and
    /// runs the client half of `Item.releaseUsing` (a Riptide launch moves the
    /// player itself). Vanilla reaches it both when the use key is let go and,
    /// in the same tick, when a keybind opens a screen.
    pub(super) fn release_remote_use_body(&mut self) {
        self.send_action(6);
        // a mod's Stop may skip the item's release, and a mod's own release follows.
        let hand = self.used_hand();
        if let Some((slot, ticks)) = self.using.take() {
            // The stack the use began with: a slot update may already have
            // replaced it, and the replacement must not take the release or
            // the stop notification (as on the player's own server).
            let started = self.remote.as_mut().and_then(|r| r.use_item.take());
            if let Some(hand) = hand
                && let Some(stack) = self.stack_in(slot).cloned()
            {
                let replaced = started
                    .as_ref()
                    .is_some_and(|started| started.item != stack.item);
                let notify = started
                    .filter(|_| replaced)
                    .unwrap_or_else(|| stack.clone());
                self.with_hand(hand, |g| {
                    let time_left = super::super::item_use::ticks_left(g.use_duration, ticks);
                    if !replaced && g.use_item_stopped(&stack, ticks) {
                        if &*stack.item == "minecraft:trident" {
                            g.release_trident(g.ticks_held(&stack, ticks));
                        }
                        g.mod_release_using(&stack, ticks);
                    }
                    g.stopped_using(&notify, None, hand, time_left);
                });
            }
        }
    }
    /// ClientPacketListener.sendChat / sendCommand, signed with a chat
    /// session (game/network/remote_chat.rs). The Chat option's Hidden and System
    /// levels keep chat out and Hidden keeps the commands out (ChatAbilities).
    pub(super) fn send_signed_chat_input_body(&mut self, message: &str) {
        let message = message.trim();
        if message.is_empty() || !self.chat_abilities().allows(message) {
            return;
        }
        if let Some(command) = message.strip_prefix('/') {
            if self.studio_command(command) {
                return;
            }
            self.send_command(command);
        } else {
            self.send_signed_chat(message);
        }
    }
    /// ChatScreen.handleChatInput fires the client event for chat, not commands.
    pub(super) fn send_chat_from_screen_body(&mut self, message: &str) {
        if message.starts_with('/') || !mod_api::__private::listened(mod_api::HookId::ClientChat) {
            self.send_signed_chat_input(message);
        } else if let Some(uuid) = self.remote.as_ref().map(|r| r.profile) {
            let id = self.own_entity_id();
            let sent = chat_after_event(message, |outgoing, cancel| {
                self.native_client_chat(id, uuid, message, outgoing, cancel);
            });
            if let Some(outgoing) = sent {
                self.send_signed_chat(&outgoing);
            }
        }
    }
    /// MultiPlayerGameMode.dropItem (key.drop): predict the removal, then send
    /// the action; swing only if a nonempty stack was removed.
    pub(super) fn remote_drop_body(&mut self, all: bool) {
        // ensureHasSentCarriedItem: the server drops from the slot just chosen.
        self.remote_send_carried();
        let dropped =
            horizon_client::items::take_held_drop(&mut self.inventory[self.selected], all, false);
        if dropped.is_some()
            && self.creative
            && let Some(r) = self.remote.as_mut()
            && let Some(slot) = r.synced.get_mut(self.selected)
        {
            // The drop action already tells the server to update this slot; keep it
            // marked synced so the end-of-tick creative diff does not emit a surplus
            // SetCreativeModeSlot after movement.
            *slot = self.inventory[self.selected].clone();
        }
        self.send_action(if all { 4 } else { 5 });
        if dropped.is_some() {
            self.swing_hand(Hand::Main, SwingAnimation::DEFAULT);
        }
    }
    /// Minecraft.handleKeybinds, key.swapOffhand: the server swaps the hands
    /// (ServerboundPlayerActionPacket SWAP_ITEM_WITH_OFFHAND at BlockPos.ZERO, facing down) and
    /// sends both slots back; nothing is predicted.
    pub(super) fn remote_swap_hands_body(&mut self) {
        self.send_action(8);
        // Equal stacks swap with no slot update to wait for.
        let (main, off) = (self.stack_in(self.selected), self.offhand.as_ref());
        let moves = !super::super::hand::matches_for_swap(main, off);
        if let Some(r) = self.remote.as_mut() {
            r.swap_answer = [moves; 2];
        }
    }
    /// The server set inventory `slot` (`shield::OFFHAND_SLOT` for the off
    /// hand), `changed` from the stack this client held there. The stack
    /// that answers a swap (`setItemInHand`) is another object, which the
    /// hand shows after the swap animation (`hand_stack_replaced`), as is the
    /// one that follows the use of an item whose `Item.use` vanilla's client
    /// runs to no effect (a plugin's thrown fire charge). Other updates of a
    /// hand's slot count as the held stack changing in place, as this client
    /// doesn't predict every use the way vanilla's does (a thrown snowball's
    /// stack shrinks only when the server says so).
    pub(super) fn remote_hand_slot_set_body(&mut self, slot: usize, changed: bool) {
        let hand = if slot == super::super::shield::OFFHAND_SLOT {
            1
        } else if slot == self.selected {
            0
        } else {
            return;
        };
        let answer = self.remote.as_mut().is_some_and(|r| {
            let swap = std::mem::take(&mut r.swap_answer[hand]);
            std::mem::take(&mut r.unpredicted_use[hand]) || swap
        });
        if answer && changed {
            self.hand_stack_replaced(slot);
        }
    }
    /// A container click: the server answers with the authoritative slots.
    pub(super) fn remote_click_body(&mut self, right: bool) {
        let cursor = self.cursor.input();
        let batch = HudBatch::new(self.slot_viewport(), self.settings.gui_scale_inputs());
        let Some(internal) = self.slot_at(&batch, cursor.0, cursor.1) else {
            return;
        };
        let input = if self.has_shift_down() {
            Input::QuickMove
        } else {
            Input::Pickup
        };
        if self.screen == Screen::Creative {
            // CreativeModeInventoryScreen.slotClicked: the Survival Inventory tab clicks the
            // player's own InventoryMenu, and its CreativeInventoryListener sends each slot that
            // changed (SetCreativeModeSlot). No ContainerClick: a server holding the carried
            // stack would give it back after the Destroy Item slot cleared it (arismoko/horizon#3307).
            self.click_open_inventory(Some(internal), i32::from(right), input);
            return;
        }
        self.remote_menu_ops(&[(Some(internal), i32::from(right), input)]);
    }
    /// `AbstractContainerMenu.setItem`/`initializeContents`: the state id a
    /// click answers with is the open menu's, not another window's.
    pub(super) fn remote_menu_state_body(&mut self, container: i32, state: i32) {
        let open = self.remote_menu().0;
        if let Some(r) = self.remote.as_mut() {
            if container == 0 {
                r.inventory_state_id = state;
            } else if container == open {
                r.menu_state_id = state;
            }
        }
    }
}
