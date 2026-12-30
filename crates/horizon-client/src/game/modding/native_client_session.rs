//! Read-only projections of the connected client's existing state, and the play packets a
//! client mod asks for through typed helpers (`ClientHost::send_use_item_on`,
//! `ClientHost::send_spectator_teleport`).

use super::{Game, Screen, remote::Remote};
use horizon_core::equipment_slot::EquipmentSlot;
use horizon_protocol::packets::play::{self, Serverbound as S};
#[cfg(test)]
use mod_api::prelude::*;
use mod_api::{BlockBreakingState, BlockPos, ClientFrameStats, ClientServer, PlayerRef};

impl Game<'_> {
    fn native_session(&self) -> Option<&Remote> {
        self.native_window().then_some(())?;
        self.native_lifecycle.epoch()?;
        self.remote.as_ref().filter(|remote| remote.logged_in)
    }

    /// The connected server, not a stale reconnect target. None outside a
    /// logged-in client world. External display names are not retained; memory
    /// connections have no address. Friend-invite secrets are redacted.
    pub(super) fn native_client_server(&self) -> Option<ClientServer> {
        let remote = self.native_session()?;
        Some(ClientServer {
            name: self
                .integrated
                .as_ref()
                .map(|server| server.world_name.clone()),
            address: (remote.session.address != "local")
                .then(|| horizon_client::net::shown_address(&remote.session.address)),
            integrated_local: self.integrated.is_some(),
            save_folder: self
                .integrated
                .as_ref()
                .map(|server| server.save_folder.clone()),
        })
    }

    /// The applied language code, not a pending options selection. None outside
    /// a logged-in client world. Read is_paused for the applied pause state.
    pub(super) fn native_client_language(&self) -> Option<String> {
        self.native_session()?;
        Some(horizon_client::lang::code())
    }

    /// `PlayerInfo.getLatency` of the local player in milliseconds, 0 before the server's first
    /// measurement; None outside a logged-in client world or before the server lists the player.
    pub(super) fn native_client_latency(&self) -> Option<u32> {
        self.native_session()?;
        let latency = self.own_latency()?;
        Some(u32::try_from(latency).unwrap_or(0))
    }

    /// `ClientPacketListener.serverBrand`: the brand the server sent on `minecraft:brand`;
    /// None outside a logged-in client world or before it arrives.
    pub(super) fn native_client_server_brand(&self) -> Option<String> {
        let remote = self.native_session()?;
        remote.brand_received.then(|| remote.brand.clone())
    }

    pub(super) fn native_should_hide_messages_from(&self, sender: u128) -> Option<bool> {
        self.native_session()?;
        Some(
            sender != 0
                && self.social_hides_with(sender, |id| {
                    horizon_client::social::cached_player_blocked(id).unwrap_or(false)
                }),
        )
    }

    /// The player list as the Tab overlay draws it ([`tab_list`]); None outside a logged-in
    /// client world.
    pub(super) fn native_client_tab_list(&self) -> Option<mod_api::ClientTabList> {
        let remote = self.native_session()?;
        Some(tab_list(
            &remote.listed_tab_players(),
            &self.score.board,
            self.tab_list.header.as_ref(),
            self.tab_list.footer.as_ref(),
        ))
    }

    /// The chat's retained messages as mods read them; None outside a logged-in client world.
    pub(in crate::game) fn native_client_chat_messages(
        &self,
    ) -> Option<Vec<mod_api::ClientChatMessage>> {
        self.native_session()?;
        Some(
            self.ui
                .chat
                .retained()
                .map(|(id, added, text)| mod_api::ClientChatMessage::new(id, added, api_text(text)))
                .collect(),
        )
    }

    /// The whole player-info table in the overlay's order, listed or not; None outside a
    /// logged-in client world.
    pub(super) fn native_client_player_infos(&self) -> Option<Vec<mod_api::ClientPlayerInfo>> {
        let remote = self.native_session()?;
        let all: Vec<_> = remote.tab_players.values().cloned().collect();
        let board = &self.score.board;
        Some(
            horizon_client::tab_list::ordered_players(&all, board)
                .into_iter()
                .map(|p| player_info(p, remote.is_listed(p.uuid), board))
                .collect(),
        )
    }

    /// One player's info entry; None for a UUID the table lacks.
    pub(super) fn native_client_player_info(
        &self,
        uuid: u128,
    ) -> Option<mod_api::ClientPlayerInfo> {
        let remote = self.native_session()?;
        let p = remote.tab_players.get(&uuid)?;
        Some(player_info(p, remote.is_listed(uuid), &self.score.board))
    }

    /// The scoreboard sidebar as the HUD draws it ([`sidebar`]); None when no objective is in
    /// the sidebar or outside a logged-in client world.
    pub(super) fn native_client_sidebar(&self) -> Option<mod_api::ClientSidebar> {
        self.native_session()?;
        Some(sidebar(&self.score.board, self.sidebar_objective()?))
    }

    pub(super) fn client_scoreboard(&self) -> Option<mod_api::ClientScoreboard> {
        self.native_session()?;
        Some(self.score.client_snapshot())
    }

    /// Ask `tab_list_players` who the overlay lists. The answer is written back as list orders,
    /// so the rows, faces and narration sort to it.
    pub(in crate::game) fn modded_tab_players(
        &self,
        players: &mut Vec<horizon_client::tab_list::TabPlayer>,
    ) {
        if !mod_api::__private::listened(mod_api::HookId::TabListPlayers) {
            return;
        }
        let board = &self.score.board;
        let mut entries: Vec<_> = horizon_client::tab_list::ordered_players(players, board)
            .into_iter()
            .map(|p| {
                let team = board.players_team(&p.name).map(|t| t.name.clone());
                mod_api::TabListPlayer::new(tab_list_entry(p, board), team)
            })
            .collect();
        self.native_tab_list_players(&mut entries);
        let mut listed: std::collections::HashMap<_, _> =
            players.drain(..).map(|p| (p.uuid, p)).collect();
        players.extend(entries.iter().filter_map(|e| listed.remove(&e.player.uuid)));
        let count = players.len() as i32;
        for (at, p) in players.iter_mut().enumerate() {
            p.list_order = count - at as i32;
        }
    }

    /// The locator bar's tracked waypoints ([`waypoints`]); None outside a logged-in
    /// client world.
    pub(super) fn native_client_waypoints(&self) -> Option<mod_api::ClientWaypoints> {
        self.native_session()?;
        Some(waypoints(&self.waypoints))
    }
    /// How far the chat is scrolled. None outside a logged-in client world.
    pub(super) fn native_client_chat_scroll(&self) -> Option<mod_api::ClientChatScroll> {
        self.native_session()?;
        let (lines, new_lines) = self.ui.chat.scroll_position();
        Some(mod_api::ClientChatScroll::new(
            u32::try_from(lines).unwrap_or(u32::MAX),
            new_lines,
        ))
    }

    /// What this client last told the server about the local player's movement. None
    /// outside a logged-in client world, and until the world's first position has left.
    pub(super) fn native_client_sent_movement(&self) -> Option<mod_api::ClientSentMovement> {
        let ([x, y, z], (yaw, pitch), on_ground, sneak) =
            self.native_session()?.sent_movement.get().read()?;
        Some(mod_api::ClientSentMovement::new(
            mod_api::Vec3::new(x, y, z),
            yaw,
            pitch,
            on_ground,
            sneak,
        ))
    }

    /// The local player's fishing hook: its position, whether a fish is biting, and whether
    /// it floats in open water. None when no hook is out or outside a logged-in client world.
    pub(super) fn native_client_fishing_hook(&self) -> Option<mod_api::ClientFishingHook> {
        self.native_session()?;
        let (position, biting, open_water) = self.local_fishing_hook()?;
        Some(mod_api::ClientFishingHook::new(
            mod_api::Vec3::new(position.x, position.y, position.z),
            biting,
            open_water,
        ))
    }

    /// The lectern block entity this client tracks at `pos`: its book and
    /// current page. None outside a logged-in client world or when no
    /// lectern is tracked there.
    pub(super) fn native_client_lectern(&self, pos: BlockPos) -> Option<mod_api::ClientLectern> {
        use super::api_values::TryIntoApi;
        self.native_session()?;
        let horizon_client::containers::BlockEntity::Lectern(lectern) =
            self.world.block_entities.get(&(pos.x, pos.y, pos.z))?
        else {
            return None;
        };
        Some(mod_api::ClientLectern::new(
            pos,
            lectern
                .book
                .as_ref()
                .and_then(|book| book.try_into_api().ok()),
            usize::try_from(lectern.page).unwrap_or(0),
        ))
    }

    /// The server dialog open now, read-only. No session gate: dialogs open
    /// during configuration, before a logged-in world exists.
    pub(super) fn native_client_dialog_view(&self) -> Option<mod_api::ClientDialogView> {
        self.dialogs.open_dialog().map(dialog_view)
    }

    /// The last multiplayer disconnect, kept for the disconnected screen.
    /// No session gate: that screen is where the read is for. The address goes
    /// through the same redaction as `client_server`.
    pub(super) fn native_client_last_disconnect(&self) -> Option<mod_api::ClientDisconnect> {
        let last = self.last_server.last_disconnect()?;
        Some(mod_api::ClientDisconnect::new(
            last.reason.clone(),
            last.address
                .as_deref()
                .map(horizon_client::net::shown_address),
            match last.kind {
                horizon_client::last_server::DisconnectKind::UserQuit => {
                    mod_api::ClientDisconnectKind::UserQuit
                }
                horizon_client::last_server::DisconnectKind::Kicked => {
                    mod_api::ClientDisconnectKind::Kicked
                }
                horizon_client::last_server::DisconnectKind::ServerClosed => {
                    mod_api::ClientDisconnectKind::ServerClosed
                }
                horizon_client::last_server::DisconnectKind::NetworkError => {
                    mod_api::ClientDisconnectKind::NetworkError
                }
                horizon_client::last_server::DisconnectKind::Other => {
                    mod_api::ClientDisconnectKind::Other
                }
            },
        ))
    }

    /// The title, subtitle and action bar on screen now: a title or action bar whose time has
    /// run out reads as None, and a subtitle shows only with its title. None outside a
    /// logged-in client world.
    pub(super) fn native_client_titles(&self) -> Option<mod_api::ClientTitles> {
        use super::api_values::TryIntoApi;
        self.native_session()?;
        let t = &self.titles;
        // A text too deep for the API reads as its plain words rather than dropping the read.
        let text = |text: &horizon_client::text::Text| {
            text.try_into_api()
                .unwrap_or_else(|_| mod_api::Text::literal(text.plain()))
        };
        let title = t.title.clone().filter(|_| t.time > 0);
        let subtitle = title.as_ref().and(t.subtitle.clone());
        let action_bar = t.overlay.clone().filter(|_| t.overlay_time > 0);
        Some(mod_api::ClientTitles::new(
            title.as_ref().map(text),
            subtitle.as_ref().map(text),
            action_bar.as_ref().map(text),
        ))
    }

    /// The boss bars the window shows, in the order the server added them. None outside a
    /// logged-in client world.
    pub(super) fn native_client_boss_bars(&self) -> Option<Vec<mod_api::ClientBossBarEntry>> {
        use super::api_values::TryIntoApi;
        self.native_session()?;
        // A text too deep for the API reads as its plain words rather than dropping the bar.
        let text = |text: &horizon_client::text::Text| {
            text.try_into_api()
                .unwrap_or_else(|_| mod_api::Text::literal(text.plain()))
        };
        Some(
            self.boss_overlay
                .bars(horizon_client::boss_overlay::now_millis())
                .into_iter()
                .map(|bar| mod_api::ClientBossBarEntry::new(text(&bar.name), bar.progress))
                .collect(),
        )
    }

    /// The listed players' skins as the Tab overlay draws them ([`player_skins`]); None outside
    /// a logged-in client world.
    pub(super) fn native_client_player_skins(&self) -> Option<mod_api::ClientPlayerSkins> {
        let remote = self.native_session()?;
        Some(player_skins(&remote.listed_player_skins()))
    }

    /// The local player's item use (`isUsingItem`, `getUsedItemHand`, `getTicksUsingItem`,
    /// `getUseItemRemainingTicks`); None when no item is in use or outside a logged-in client
    /// world.
    pub(in crate::game) fn local_item_use(&self) -> Option<mod_api::ItemUse> {
        self.native_session()?;
        let (_, ticks) = self.using?;
        let ticks_used = i32::try_from(ticks).unwrap_or(i32::MAX);
        let hand = match self.used_hand()? {
            horizon_client::first_person::Hand::Main => mod_api::Hand::Main,
            horizon_client::first_person::Hand::Off => mod_api::Hand::Off,
        };
        Some(mod_api::ItemUse::new(
            hand,
            ticks_used,
            self.use_duration.saturating_sub(ticks_used),
        ))
    }

    fn native_local_player_present(&self) -> Option<()> {
        self.native_session()?;
        self.player.as_ref()?;
        Some(())
    }

    pub(super) fn local_attack_strength_scale(&self, partial: f32) -> Option<f32> {
        self.native_local_player_present()?;
        partial.is_finite().then(|| {
            self.hand_strength
                .scale(partial, self.main_hand_attack_speed())
        })
    }

    /// `Player.getCurrentItemAttackStrengthDelay`, with the same speed and conversion as the HUD.
    pub(super) fn local_attack_strength_delay(&self) -> Option<f32> {
        self.native_local_player_present()?;
        Some(horizon_client::attack_strength::delay(
            self.main_hand_attack_speed(),
        ))
    }

    /// `LocalPlayer.getJumpRidingScale`: the same charge value the built-in jump bar draws,
    /// `0.0` when not controlling a jumpable mount or outside a client world.
    pub(super) fn jump_riding_scale(&self) -> f32 {
        if self.native_local_player_present().is_some() && self.jumpable_mount() {
            self.mount.jump_scale
        } else {
            0.0
        }
    }

    /// `Player.getSleepTimer`, including the wake fade.
    pub(super) fn local_sleep_timer(&self) -> Option<u32> {
        self.native_local_player_present()?;
        Some(self.sleep_timer)
    }

    fn local_held(&self, hand: mod_api::Hand) -> Option<&horizon_client::items::ItemStack> {
        match hand {
            mod_api::Hand::Main => self.stack_in(self.selected),
            mod_api::Hand::Off => self.offhand.as_ref(),
        }
        .filter(|stack| stack.count > 0 && &*stack.item != "minecraft:air")
    }

    pub(super) fn local_held_stack(
        &self,
        hand: mod_api::Hand,
    ) -> Option<&horizon_client::items::ItemStack> {
        self.native_local_player_present()?;
        self.local_held(hand)
    }

    /// `ItemCooldowns.getCooldownPercent(stack, 0)` on the client.
    pub(super) fn local_held_cooldown_percent(&self, hand: mod_api::Hand) -> Option<f32> {
        self.native_local_player_present()?;
        if self.cooldowns.is_empty() {
            return Some(0.0);
        }
        let Some(stack) = self.local_held(hand) else {
            return Some(0.0);
        };
        let default = self
            .items()
            .get(&stack.item)
            .and_then(|item| item.use_cooldown.as_ref());
        let group = horizon_client::cooldowns::group(stack, default);
        Some(self.cooldowns.percent(&group, 0.0))
    }

    /// `Item.getDescriptionId`: the item identity, independent of its stack's name.
    pub(super) fn local_held_item_translation_key(&self, hand: mod_api::Hand) -> Option<String> {
        let stack = self.local_held_stack(hand)?;
        if let Some(key) = self.res.core.item_data.description_id(&stack.item) {
            return Some(key.to_owned());
        }
        let item = self.items().get(&stack.item)?;
        let prefix = if item.block.is_some() {
            "block"
        } else {
            "item"
        };
        let (namespace, path) = item.id.split_once(':')?;
        let mut key = String::with_capacity(prefix.len() + namespace.len() + path.len() + 2);
        key.push_str(prefix);
        key.push('.');
        key.push_str(namespace);
        key.push('.');
        key.extend(path.chars().map(|ch| if ch == '/' { '.' } else { ch }));
        Some(key)
    }

    /// `LivingEntity.getUseItem`: the captured slot, not the hand currently acting.
    pub(super) fn local_item_in_use(&self) -> Option<&horizon_client::items::ItemStack> {
        self.native_local_player_present()?;
        let (slot, _) = self.using?;
        self.stack_in(slot)
            .filter(|stack| stack.count > 0 && &*stack.item != "minecraft:air")
    }

    /// Checked by the local rotation setters and reads: a logged-in client world with a local
    /// player, else `NoWorld`.
    fn local_rotation_ready(&self) -> Result<(), mod_api::LocalRotationError> {
        if self.native_session().is_none() || self.player.is_none() {
            return Err(mod_api::LocalRotationError::NoWorld);
        }
        Ok(())
    }

    /// `setYRot` / `setXRot` of the local player by a client mod: yaw as given, pitch `% 360`
    /// clamped to -90..90, the previous angles moved by as much (`Entity.turn`). Sends nothing:
    /// the tick's player sync (`remote_send_state`) carries the look.
    pub(in crate::game) fn set_local_rotation(
        &mut self,
        yaw: f32,
        pitch: f32,
    ) -> Result<(), mod_api::LocalRotationError> {
        self.local_rotation_ready()?;
        if !(yaw.is_finite() && pitch.is_finite()) {
            return Err(mod_api::LocalRotationError::NotFinite);
        }
        let pitch = (pitch % 360.0).clamp(-90.0, 90.0);
        let (turned_yaw, turned_pitch) = (yaw - self.yaw, pitch - self.pitch);
        self.rope_rot_old.0 += turned_yaw;
        self.rope_rot_old.1 += turned_pitch;
        self.yaw = yaw;
        self.pitch = pitch;
        if let Some(model) = self.player_model.as_mut() {
            model.previous_head_pitch += turned_pitch;
            model.head_pitch = pitch;
        }
        Ok(())
    }

    /// The local player's previous view angles (`Entity.yRotO`, `Entity.xRotO`) set directly,
    /// without wrapping or clamping and without changing the current view.
    pub(in crate::game) fn set_local_rotation_previous(
        &mut self,
        yaw: f32,
        pitch: f32,
    ) -> Result<(), mod_api::LocalRotationError> {
        self.local_rotation_ready()?;
        if !(yaw.is_finite() && pitch.is_finite()) {
            return Err(mod_api::LocalRotationError::NotFinite);
        }
        self.local_player_model()?.previous_head_pitch = pitch;
        self.rope_rot_old = (yaw, pitch);
        Ok(())
    }

    /// The local player's body yaw as `[current, previous]`
    /// (`LivingEntity.yBodyRot`, `yBodyRotO`). `[0.0, 0.0]` before the body model exists.
    pub(in crate::game) fn local_body_yaw(&self) -> Option<[f32; 2]> {
        if self.native_session().is_none() || self.player.is_none() {
            return None;
        }
        Some(
            self.player_model
                .as_ref()
                .map_or([0.0, 0.0], |m| [m.body_yaw, m.previous_body_yaw]),
        )
    }

    /// Builds the local player's body model from the player's position and type when it is not
    /// there yet, with the same initial body yaw as `tick_player_model`.
    fn ensure_local_player_model(&mut self) -> bool {
        // Reconfiguration removes the player before its unload hook runs: a model left over
        // from then is not the local player's.
        let Some(p) = self.player.as_ref() else {
            return false;
        };
        if self.player_model.is_some() {
            return true;
        }
        let Some(kind) = self.res.player_type().clone() else {
            return false;
        };
        let mut m = horizon_client::mobs::Mob::new(0, kind, p.position, self.yaw);
        m.body_yaw = 0.0;
        m.previous_body_yaw = 0.0;
        m.head_pitch = self.pitch;
        // The view turns from its own previous pitch, not from level, on the first frame.
        m.previous_head_pitch = self.rope_rot_old.1;
        if let Some(mount) = self
            .riding
            .and_then(|id| self.mobs.iter().find(|mob| mob.id == id))
        {
            m.extra.mount = Some(mount.id);
            m.extra.vehicle_body = Some((mount.id, mount.previous_body_yaw, mount.body_yaw));
        }
        self.player_model = Some(m);
        true
    }

    /// The local player's body model, built when it is not there yet; `NoWorld` when it cannot be.
    fn local_player_model(
        &mut self,
    ) -> Result<&mut horizon_client::mobs::Mob, mod_api::LocalRotationError> {
        self.ensure_local_player_model();
        self.player_model
            .as_mut()
            .ok_or(mod_api::LocalRotationError::NoWorld)
    }

    /// Sets the local player's head yaw (`Entity.setYHeadRot`) without wrapping or touching the
    /// previous head yaw.
    pub(in crate::game) fn set_local_head_yaw(
        &mut self,
        yaw: f32,
    ) -> Result<(), mod_api::LocalRotationError> {
        self.local_rotation_ready()?;
        if !yaw.is_finite() {
            return Err(mod_api::LocalRotationError::NotFinite);
        }
        self.local_player_model()?.head_yaw = yaw;
        Ok(())
    }

    /// Sets the local player's previous-frame head yaw (`Entity.yHeadRotO`) without wrapping or
    /// touching the current head yaw.
    pub(in crate::game) fn set_local_head_yaw_previous(
        &mut self,
        yaw: f32,
    ) -> Result<(), mod_api::LocalRotationError> {
        self.local_rotation_ready()?;
        if !yaw.is_finite() {
            return Err(mod_api::LocalRotationError::NotFinite);
        }
        self.local_player_model()?.previous_head_yaw = yaw;
        Ok(())
    }

    /// Sets the head pitch the local player's model is drawn with (`Entity.setXRot`, `% 360`
    /// clamped to -90..90), leaving the look and the previous shown pitch alone.
    pub(in crate::game) fn set_local_head_pitch(
        &mut self,
        pitch: f32,
    ) -> Result<(), mod_api::LocalRotationError> {
        self.local_rotation_ready()?;
        if !pitch.is_finite() {
            return Err(mod_api::LocalRotationError::NotFinite);
        }
        self.local_player_model()?.extra.shown_head_pitch[0] =
            Some((pitch % 360.0).clamp(-90.0, 90.0));
        Ok(())
    }

    /// Sets the previous-frame head pitch the model is drawn from (`Entity.xRotO`), as given,
    /// leaving the look and the current shown pitch alone.
    pub(in crate::game) fn set_local_head_pitch_previous(
        &mut self,
        pitch: f32,
    ) -> Result<(), mod_api::LocalRotationError> {
        self.local_rotation_ready()?;
        if !pitch.is_finite() {
            return Err(mod_api::LocalRotationError::NotFinite);
        }
        self.local_player_model()?.extra.shown_head_pitch[1] = Some(pitch);
        Ok(())
    }

    /// The local player model's head yaw and the previous one; `None` outside a client world.
    pub(in crate::game) fn local_head_yaw(&self) -> Option<[f32; 2]> {
        if self.native_session().is_none() || self.player.is_none() {
            return None;
        }
        // Without a model yet, what `ensure_local_player_model` would build it with.
        Some(
            self.player_model
                .as_ref()
                .map_or([self.yaw; 2], |m| [m.head_yaw, m.previous_head_yaw]),
        )
    }

    /// The head pitch the local player's model is drawn with and the previous one; `None`
    /// outside a client world.
    pub(in crate::game) fn local_head_pitch(&self) -> Option<[f32; 2]> {
        if self.native_session().is_none() || self.player.is_none() {
            return None;
        }
        Some(
            self.player_model
                .as_ref()
                .map_or([self.pitch, self.rope_rot_old.1], |m| m.posed_head_pitch()),
        )
    }

    /// Sets the local player's body yaw (`LivingEntity.setYBodyRot`) without wrapping or
    /// touching the previous body yaw.
    pub(in crate::game) fn set_local_body_yaw(
        &mut self,
        yaw: f32,
    ) -> Result<(), mod_api::LocalRotationError> {
        self.local_rotation_ready()?;
        if !yaw.is_finite() {
            return Err(mod_api::LocalRotationError::NotFinite);
        }
        self.local_player_model()?.body_yaw = yaw;
        Ok(())
    }

    /// Sets the local player's previous-frame body yaw (`LivingEntity.yBodyRotO`) without
    /// wrapping or touching the current body yaw.
    pub(in crate::game) fn set_local_body_yaw_previous(
        &mut self,
        yaw: f32,
    ) -> Result<(), mod_api::LocalRotationError> {
        self.local_rotation_ready()?;
        if !yaw.is_finite() {
            return Err(mod_api::LocalRotationError::NotFinite);
        }
        self.local_player_model()?.previous_body_yaw = yaw;
        Ok(())
    }

    /// The local player's view angles (`getYRot`, `getXRot`) as `[yaw, pitch]`, in the same form
    /// `set_local_rotation` stores: yaw unwrapped, pitch clamped to -90..90. None outside a
    /// logged-in client world. Sends nothing.
    pub(in crate::game) fn local_rotation(&self) -> Option<[f32; 2]> {
        if self.native_session().is_none() || self.player.is_none() {
            return None;
        }
        Some([self.yaw, self.pitch])
    }

    /// The local player's hotbar selection (`Inventory.getSelectedSlot`), 0 to 8; None outside a
    /// logged-in client world. It reads this window's own selection and sends nothing.
    pub(in crate::game) fn local_selected_slot(&self) -> Option<u8> {
        self.native_session()?;
        (self.selected <= 8).then_some(self.selected as u8)
    }

    /// The local player's 36 main inventory slots (`Inventory.getItems`), hotbar first, each
    /// `None` when the slot holds nothing; None outside a logged-in client world. This is the
    /// client's own copy, as the hotbar and the inventory screen draw it, and it sends nothing.
    pub(in crate::game) fn local_inventory(
        &self,
    ) -> Option<Vec<Option<horizon_client::items::ItemStack>>> {
        self.native_session()?;
        Some(self.inventory.clone())
    }

    /// True when the entry at `index` has a parent chain reaching a root.
    /// Results are memoized in `known` across one enumeration, so a deep
    /// valid chain costs one walk in total, not one per node; a chain that
    /// enters a cycle or an absent parent reaches no root. Used by both
    /// local advancement reads so they agree on which ids are held.
    fn advancement_chain_reaches_root(
        tree: &horizon_client::advancements::Tree,
        index: usize,
        known: &mut std::collections::HashMap<usize, bool>,
    ) -> bool {
        let mut path = Vec::new();
        let mut on_path = std::collections::HashSet::new();
        let mut current = index;
        let reaches = loop {
            if let Some(known) = known.get(&current) {
                break *known;
            }
            if !on_path.insert(current) {
                break false;
            }
            path.push(current);
            match tree.list[current].parent.as_deref() {
                None => break true,
                Some(parent) => match tree.find_id(parent) {
                    Some(next) => current = next,
                    None => break false,
                },
            }
        };
        for node in path {
            known.insert(node, reaches);
        }
        reaches
    }

    /// The local player's synced progress on advancement `id`, from the tree and
    /// progress the server sent this client, as the advancements screen reads
    /// them. None outside a logged-in client world and for an id the client
    /// does not hold. Sends nothing.
    pub(in crate::game) fn local_advancement_progress(
        &self,
        id: &mod_api::Identifier,
    ) -> Option<mod_api::AdvancementProgress> {
        self.native_session()?;
        let tree = &self.adv.tree;
        let index = tree.find_id(&id.to_string())?;
        let advancement = &tree.list[index];
        // A held child whose parent chain does not reach a root is not part of
        // the tree the screen shows: treat it as unknown.
        if !Self::advancement_chain_reaches_root(tree, index, &mut Default::default()) {
            return None;
        }
        Some(super::advancements::progress_snapshot(
            advancement,
            &self.adv.progress,
        ))
    }

    /// The ids of the advancements this client holds, in tree order. None
    /// outside a logged-in client world. A logged-in client that holds
    /// nothing yet returns an empty list. Sends nothing.
    pub(in crate::game) fn local_advancement_ids(&self) -> Option<Vec<mod_api::Identifier>> {
        self.native_session()?;
        let tree = &self.adv.tree;
        let mut ids = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut known = std::collections::HashMap::new();
        for advancement in &tree.list {
            let Ok(id) = mod_api::Identifier::parse(&advancement.id) else {
                continue;
            };
            if seen.contains(&id) {
                continue;
            }
            // List an id only when the single-id read resolves that same
            // canonical spelling to an entry reaching a root: a raw spelling
            // the lookup cannot find (`:foo`), or one it resolves to a
            // different entry, must not promise progress it cannot read.
            let Some(index) = tree.find_id(&id.to_string()) else {
                continue;
            };
            if Self::advancement_chain_reaches_root(tree, index, &mut known) {
                seen.insert(id.clone());
                ids.push(id);
            }
        }
        Some(ids)
    }

    /// Two of the local player's 36 main inventory slots swapped, hotbar first
    /// (`local_inventory`'s order), as a player's clicks swap them. True when the swap
    /// was made; false, with nothing changed, outside a logged-in client world, for a
    /// slot past the 36, for the same slot twice, for a spectator, for a stack carried
    /// by the hand, or while the creative screen is open. A hotbar key swaps with one
    /// SWAP click; two backpack slots use hotbar slot 0 as a 3-SWAP bridge (slot 0
    /// restored). The swaps are not atomic: if a click fails or another mod cancels it
    /// through `client_packet_send`, some slots may already have changed. Works with
    /// chests, furnaces and crafting tables when both slots map into the open menu.
    pub(in crate::game) fn swap_inventory_slots(&mut self, slot_a: u8, slot_b: u8) -> bool {
        if self.native_session().is_none() {
            return false;
        }
        let (a, b) = (usize::from(slot_a), usize::from(slot_b));
        if a >= self.inventory.len() || b >= self.inventory.len() || a == b {
            return false;
        }
        // `AbstractContainerScreen.getContainerClickButton`: the clicks of a hotbar
        // key need an empty hand, and a spectator's number keys open its menu.
        if self.carried.is_some() || self.spectator() {
            return false;
        }
        // The clicks run on the open inventory menu: both slots must map in it
        // the same way the click path maps them, so refuse outside it instead
        // of failing silently.
        if !self.can_click_menu_slot(a, false) {
            return false;
        }
        if !self.can_click_menu_slot(b, false) {
            return false;
        }
        match (a < 9, b < 9) {
            (_, true) => self.click_inventory_slot(a, b as i32, horizon_client::menu::Input::Swap),
            (true, false) => {
                self.click_inventory_slot(b, a as i32, horizon_client::menu::Input::Swap)
            }
            // Both in the backpack: hotbar slot 0 acts as a bridge (3 SWAP clicks restore slot 0).
            (false, false) => [a, b, a]
                .into_iter()
                .all(|s| self.click_inventory_slot(s, 0, horizon_client::menu::Input::Swap)),
        }
    }

    fn click_inventory_slot(
        &mut self,
        slot: usize,
        button: i32,
        input: horizon_client::menu::Input,
    ) -> bool {
        if self.remote.is_some() {
            return self.remote_menu_ops(&[(Some(slot), button, input)]);
        }
        if !self.click_open_inventory(Some(slot), button, input) {
            return false;
        }
        if let Some(key) = self.container {
            self.container_changed(key);
        }
        true
    }

    /// The local player's chest armor stack (armor slot 1, container slot 561), as worn by the
    /// local player; None outside a logged-in client world, and None when the chest armor slot
    /// is empty. It reads this window's own copy and sends nothing.
    pub(in crate::game) fn local_chest_armor(&self) -> Option<horizon_client::items::ItemStack> {
        self.native_session()?;
        self.armor[1].clone()
    }

    /// The local player's stack in `slot` (`getItemBySlot`); None outside a logged-in client
    /// world, for an empty slot and for the two slots a player has not.
    pub(in crate::game) fn local_equipment(
        &self,
        slot: EquipmentSlot,
    ) -> Option<horizon_client::items::ItemStack> {
        self.native_session()?;
        match slot {
            EquipmentSlot::MainHand => self.held().cloned(),
            EquipmentSlot::OffHand => self.offhand.clone(),
            EquipmentSlot::Head => self.armor[0].clone(),
            EquipmentSlot::Chest => self.armor[1].clone(),
            EquipmentSlot::Legs => self.armor[2].clone(),
            EquipmentSlot::Feet => self.armor[3].clone(),
            EquipmentSlot::Body | EquipmentSlot::Saddle => None,
        }
    }

    /// Returns true when the open screen's menu maps the given inventory slot `s`
    /// (and, when `require_chest` is set, the chest armor slot 561) the same way
    /// the click path maps them, so a mod can test before clicking. `screen ==
    /// Screen::Inventory` alone is not enough: chest-like containers also open on
    /// `Screen::Inventory` but use `container` (not `station`), and slot 561 is
    /// not one of their slots. For a remote session the menu name comes from
    /// `remote_menu().1` (`"inventory"` when no menu is open); with no remote
    /// session there is no named local menu and this returns false. The creative
    /// screen is always rejected. `require_chest` is true only for chest-armor
    /// swaps, which need the armor slot clickable.
    fn can_click_menu_slot(&self, s: usize, require_chest: bool) -> bool {
        if matches!(self.screen, Screen::Creative) {
            return false;
        }
        let name = self.remote_menu().1;
        Self::menu_slot_index(&name, s).is_some()
            && (!require_chest || Self::menu_slot_index(&name, 561).is_some())
    }

    /// Swap the local player's chest armor (container slot 561) with an inventory slot `slot`
    /// (0..36) using pickup clicks, as a player dragging the chest armor would. True when the
    /// swap was made (the chest armor stack changed); false, with nothing changed, outside a
    /// logged-in client world, for a slot past the 36, for a spectator, while the hand holds a
    /// stack, or when the creative screen or a non-inventory container (chest, furnace, crafting
    /// table, etc.) is open — chest armor slot 561 is clickable only while the player's own
    /// inventory menu is active. Both slots are checked against the same menu mapping the click
    /// path uses before the first click, so there is no cursor drift. Horizon's default mode
    /// (integrated singleplayer and multiplayer) runs over `remote`, so each click goes out as
    /// a `ContainerClick`; otherwise the click is applied locally and nothing is sent.
    /// Returns `true` only when `armor[1]` changed versus the value before the swap — swapping
    /// two identical stacks returns `false`.
    pub(in crate::game) fn swap_chest_armor(&mut self, slot: u8) -> bool {
        if self.native_session().is_none()
            || usize::from(slot) >= self.inventory.len()
            || self.carried.is_some()
            || self.spectator()
        {
            return false;
        }
        let s = usize::from(slot);
        if !self.can_click_menu_slot(s, true) {
            return false;
        }
        let before = self.armor[1].clone();
        let swapped = self.click_inventory_slot(s, 0, horizon_client::menu::Input::Pickup)
            && self.click_inventory_slot(561, 0, horizon_client::menu::Input::Pickup)
            && (self.carried.is_none()
                || self.click_inventory_slot(s, 0, horizon_client::menu::Input::Pickup));
        swapped && self.armor[1] != before
    }

    /// The local player's fall-flying flag (`Player.isFallFlying`), the glide the server syncs;
    /// false outside a logged-in client world or without a local player. It reads this window's
    /// player and sends nothing.
    pub(in crate::game) fn local_is_fall_flying(&self) -> bool {
        self.native_session().is_some()
            && self
                .player
                .as_ref()
                .is_some_and(|player| player.fall_flying)
    }

    /// The local player's swimming flag (`Player.isSwimming`), which the player's pose follows;
    /// false outside a logged-in client world or without a local player. It reads this window's
    /// player and sends nothing.
    pub(in crate::game) fn local_is_swimming(&self) -> bool {
        self.native_session().is_some()
            && self.player.as_ref().is_some_and(|player| player.swimming)
    }

    /// The local player's flying flag (`Abilities.flying`), creative flight; false outside a
    /// logged-in client world or without a local player. It reads this window's player and sends
    /// nothing.
    pub(in crate::game) fn local_is_flying(&self) -> bool {
        self.native_session().is_some() && self.player.as_ref().is_some_and(|player| player.flying)
    }

    /// The local player's on-ground flag (`Entity.onGround`), as the last move wrote it; false
    /// outside a logged-in client world or without a local player. It reads this window's player
    /// and sends nothing.
    pub(in crate::game) fn local_is_on_ground(&self) -> bool {
        self.native_session().is_some()
            && self
                .player
                .as_ref()
                .is_some_and(|player| player.ground.on_ground)
    }

    /// For a client mod: `Entity.fallDistance` of the local player. None outside a logged-in
    /// client world.
    pub(super) fn local_fall_distance(&self) -> Option<f64> {
        self.native_session()?;
        Some(self.player.as_ref()?.fall_distance)
    }

    /// For a client mod: `Entity.resetFallDistance` of the local player. Whether there is one.
    pub(super) fn reset_local_fall_distance(&mut self) -> bool {
        if self.native_session().is_none() {
            return false;
        }
        self.player
            .as_mut()
            .map(|p| p.fall_distance = 0.0)
            .is_some()
    }

    /// Existing local frame counters; None outside a logged-in client world.
    /// This read collects no history and sends nothing anywhere.
    pub(super) fn native_client_frame_stats(&self) -> Option<ClientFrameStats> {
        self.native_session()?;
        Some(ClientFrameStats {
            fps: self.fps,
            rendered_frames: self.frames,
            frame_time_ns: self
                .debug_charts
                .frame_times
                .latest()
                .and_then(|time| u64::try_from(time).ok()),
        })
    }

    pub(super) fn native_local_status(&self, player: PlayerRef) -> Option<()> {
        self.native_session()?;
        (self.local_player()? == player).then_some(())
    }

    /// The local player's predicted breaking state, including Idle. None for
    /// stale, nonlocal or fake handles and outside a logged-in client world.
    pub(super) fn player_block_breaking(&self, player: PlayerRef) -> Option<BlockBreakingState> {
        self.native_local_status(player)?;
        Some(
            self.mining
                .as_ref()
                .map_or(BlockBreakingState::Idle, |mining| {
                    BlockBreakingState::Breaking {
                        position: BlockPos::new(mining.pos[0], mining.pos[1], mining.pos[2]),
                        progress: mining.progress,
                        stage: mining.stage(),
                    }
                }),
        )
    }

    /// The local player's existing cave ambience mood, normally 0 through 1.
    /// None for stale, nonlocal or fake handles and outside a client world.
    pub(super) fn player_ambient_mood(&self, player: PlayerRef) -> Option<f32> {
        self.native_local_status(player)?;
        Some(self.ambience.moodiness)
    }

    /// Sets the local player's stored body yaw (`LivingEntity.setYBodyRot`)
    /// without wrapping or overwriting `previous_body_yaw`.
    pub(super) fn player_set_body_yaw(
        &mut self,
        player: PlayerRef,
        yaw: f32,
    ) -> Result<bool, mod_api::LevelWriteError> {
        if !yaw.is_finite() || self.native_local_status(player).is_none() {
            return Ok(false);
        }
        if !self.ensure_local_player_model() {
            return Ok(false);
        }
        if let Some(m) = self.player_model.as_mut() {
            m.body_yaw = yaw;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Uses the local player's held item on the block at `pos`
    /// (`MultiPlayerGameMode.performUseItemOn`), as a right click on that block does. The
    /// packet carries the hand (`offhand` for the off hand, the main hand otherwise), the
    /// face (`0..=5`; a face above `5` is refused, sending nothing), the cursor at the centre
    /// of the block, not inside the block, and sequence 0; nothing is predicted on this client.
    /// True when `send_play` queued it: false, sending nothing, with no logged-in client world,
    /// for a face above `5`, or when a mod's `client_packet_send` cancels it. The carried
    /// (selected hotbar slot) item is flushed first, as vanilla's `ensureHasSentCarriedItem`
    /// does, so a `select_hotbar_slot` immediately before this call is seen by the server.
    /// Horizon's default mode (integrated singleplayer and multiplayer) runs over `remote`,
    /// so the `UseItemOn` packet is queued; otherwise nothing is sent.
    pub(super) fn send_use_item_on(&mut self, pos: [i32; 3], face: u8, offhand: bool) -> bool {
        if self.native_session().is_none() {
            return false;
        }
        if face > 5 {
            return false;
        }
        self.remote_send_carried();
        let hand = i32::from(offhand);
        self.send_play(S::UseItemOn(play::UseItemOn {
            hand,
            pos,
            face: i32::from(face),
            cursor: [0.5, 0.5, 0.5],
            inside: false,
            world_border: false,
            sequence: 0,
        }))
    }

    /// Asks the server to move the camera to the player `uuid` names, as the spectator menu's
    /// Teleport to Player does (`ServerboundTeleportToEntityPacket`): the halves are the
    /// UUID's most and least significant 64 bits. Refused, sending nothing, with no logged-in
    /// client world, when the local player is not a spectator, or when a mod's
    /// `client_packet_send` cancels it.
    pub(super) fn send_spectator_teleport(&mut self, uuid: [u64; 2]) -> bool {
        if self.native_session().is_none() || !self.spectator() {
            return false;
        }
        let uuid = (u128::from(uuid[0]) << 64) | u128::from(uuid[1]);
        self.send_play(S::TeleportToEntity(play::TeleportToEntity { uuid }))
    }
}

/// The open dialog as `client_dialog_view` reads it: title, body, inputs
/// with typed kinds, and button labels, in sent order.
fn dialog_view(dialog: &horizon_client::dialog::Dialog) -> mod_api::ClientDialogView {
    use super::api_values::TryIntoApi;
    use horizon_client::dialog::{Body, Control, Kind};
    let text = |text: &horizon_client::text::Text| {
        text.try_into_api()
            .unwrap_or_else(|_| mod_api::Text::literal(text.plain()))
    };
    let body = dialog
        .body
        .iter()
        .filter_map(|body| match body {
            Body::Message { contents, .. } => Some(text(contents)),
            Body::Item { description, .. } => description.as_ref().map(|(d, _)| text(d)),
        })
        .collect();
    let inputs = dialog
        .inputs
        .iter()
        .map(|input| {
            let (label, kind) = match &input.control {
                Control::Text { label, .. } => (label, mod_api::ClientDialogInputKind::Text),
                Control::Boolean { label, .. } => (label, mod_api::ClientDialogInputKind::Boolean),
                Control::SingleOption { label, .. } => {
                    (label, mod_api::ClientDialogInputKind::SingleOption)
                }
                Control::NumberRange { label, .. } => {
                    (label, mod_api::ClientDialogInputKind::NumberRange)
                }
            };
            mod_api::ClientDialogInput::new(input.key.clone(), text(label), kind)
        })
        .collect();
    let buttons = match &dialog.kind {
        Kind::Notice(button) => vec![text(&button.label)],
        Kind::Confirmation { yes, no } => vec![text(&yes.label), text(&no.label)],
        Kind::MultiAction { actions, exit, .. } => actions
            .iter()
            .chain(exit.iter())
            .map(|button| text(&button.label))
            .collect(),
        Kind::ServerLinks { exit, .. } => exit.iter().map(|button| text(&button.label)).collect(),
        Kind::DialogList { entries, exit, .. } => entries
            .iter()
            .chain(exit.iter())
            .map(|button| text(&button.label))
            .collect(),
    };
    mod_api::ClientDialogView::new(text(&dialog.title), body, inputs, buttons)
}

/// A text too deep for the API reads as its plain words rather than dropping the entry.
pub(super) fn api_text(text: &horizon_client::text::Text) -> mod_api::Text {
    use super::api_values::TryIntoApi;
    text.try_into_api()
        .unwrap_or_else(|_| mod_api::Text::literal(text.plain()))
}

/// One player-info entry, listed or not.
fn player_info(
    p: &horizon_client::tab_list::TabPlayer,
    listed: bool,
    board: &horizon_client::scoreboard::Scoreboard,
) -> mod_api::ClientPlayerInfo {
    mod_api::ClientPlayerInfo::new(tab_list_entry(p, board), listed, p.list_order, p.show_hat)
}

/// One listed player as mods are told of them.
fn tab_list_entry(
    p: &horizon_client::tab_list::TabPlayer,
    board: &horizon_client::scoreboard::Scoreboard,
) -> mod_api::ClientTabListEntry {
    mod_api::ClientTabListEntry::new(
        p.name.clone(),
        p.uuid,
        // `GameType.byId`: an id it lacks is survival.
        mod_api::GameMode::from_id(p.game_mode).unwrap_or(mod_api::GameMode::Survival),
        p.latency,
        api_text(&horizon_client::tab_list::name_for_display(p, board)),
    )
}

/// `PlayerTabOverlay`'s list: the overlay's own order and cap (`tab_list::sorted_players`) and
/// names (`tab_list::name_for_display`), so the read cannot drift from what is drawn.
fn tab_list(
    players: &[horizon_client::tab_list::TabPlayer],
    board: &horizon_client::scoreboard::Scoreboard,
    header: Option<&horizon_client::text::Text>,
    footer: Option<&horizon_client::text::Text>,
) -> mod_api::ClientTabList {
    use horizon_client::tab_list::sorted_players;
    let text = api_text;
    let entries = sorted_players(players, board)
        .into_iter()
        .map(|p| tab_list_entry(p, board))
        .collect();
    mod_api::ClientTabList::new(entries, header.map(text), footer.map(text))
}

/// `Hud.displayScoreboardSidebar`'s title and lines (`hud_overlays::sidebar_contents`, which the
/// HUD draws from), so the read cannot drift from what is drawn.
fn sidebar(
    board: &horizon_client::scoreboard::Scoreboard,
    objective: &horizon_client::scoreboard::Objective,
) -> mod_api::ClientSidebar {
    let (title, lines) = horizon_client::hud_overlays::sidebar_contents(board, objective);
    let lines = lines
        .iter()
        .map(|line| {
            mod_api::ClientSidebarLine::new(api_text(&line.name), api_text(&line.score), line.value)
        })
        .collect();
    mod_api::ClientSidebar::new(api_text(&title), lines)
}

/// `ClientWaypointManager`'s table: the tracked waypoints in the order the server sent them,
/// so the read cannot drift from what the bar holds.
fn waypoints(waypoints: &horizon_client::locator_bar::ClientWaypoints) -> mod_api::ClientWaypoints {
    use horizon_protocol::packets::play::{WaypointId, WaypointTarget};
    let entries = waypoints
        .entries()
        .iter()
        .map(|w| {
            let id = match &w.id {
                WaypointId::Uuid(uuid) => mod_api::ClientWaypointId::Uuid(*uuid),
                WaypointId::Name(name) => mod_api::ClientWaypointId::Name(name.clone()),
            };
            let target = match w.target {
                WaypointTarget::Empty => mod_api::ClientWaypointTarget::Empty,
                WaypointTarget::Block([x, y, z]) => {
                    mod_api::ClientWaypointTarget::Block(mod_api::BlockPos::new(x, y, z))
                }
                WaypointTarget::Chunk([x, z]) => mod_api::ClientWaypointTarget::Chunk([x, z]),
                WaypointTarget::Azimuth(angle) => mod_api::ClientWaypointTarget::Azimuth(angle),
            };
            mod_api::ClientWaypointEntry::new(
                id,
                target,
                w.style.clone(),
                // The packet stores the colour as ARGB; the API takes RGB, as
                // `living_set_waypoint_color` does.
                w.color.map(|c| (c as u32) & 0x00FF_FFFF),
            )
        })
        .collect();
    mod_api::ClientWaypoints::new(entries)
}

/// `Remote::listed_player_skins` as `ClientPlayerSkin`s, so the read cannot drift from what the
/// tab list draws.
fn player_skins(skins: &[(u128, String, bool, bool)]) -> mod_api::ClientPlayerSkins {
    let entries = skins
        .iter()
        .map(|(uuid, skin, slim, show_hat)| {
            mod_api::ClientPlayerSkin::new(*uuid, skin.clone(), *slim, *show_hat)
        })
        .collect();
    mod_api::ClientPlayerSkins::new(entries)
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::native_entity_refs::tests::with_client_game;
    use super::*;
    use crate::game::Screen;
    use horizon_client::items::ItemStack;

    fn plain(text: &mod_api::Text) -> String {
        let own = match &text.content {
            mod_api::text::TextContent::Literal(words) => words.as_str(),
            _ => "",
        };
        text.children
            .iter()
            .map(plain)
            .fold(own.to_owned(), |all, c| all + &c)
    }

    /// A pre-join server dialog reads with its title, body, typed input
    /// kinds and button labels; no logged-in session is involved in the read.
    #[test]
    fn a_server_dialog_reads_with_typed_input_kinds() {
        use horizon_client::dialog::{Body, Button, Control, Dialog, Input, Kind};
        use horizon_client::text::Text as EngineText;
        let button = |label: &str| Button {
            label: EngineText::literal(label),
            tooltip: None,
            width: 150,
            action: None,
        };
        let dialog = Dialog {
            kind: Kind::Confirmation {
                yes: button("Log in"),
                no: button("Cancel"),
            },
            title: EngineText::literal("Login"),
            external_title: None,
            can_close_with_escape: true,
            pause: true,
            after_action: horizon_client::dialog::AfterAction::Close,
            body: vec![Body::Message {
                contents: EngineText::literal("Enter your password"),
                width: 200,
            }],
            inputs: vec![
                Input {
                    key: "password".into(),
                    control: Control::Text {
                        width: 200,
                        label: EngineText::literal("Password"),
                        label_visible: true,
                        initial: String::new(),
                        max_length: 64,
                        multiline: None,
                    },
                },
                Input {
                    key: "remember".into(),
                    control: Control::Boolean {
                        label: EngineText::literal("Remember me"),
                        initial: false,
                        on_true: "true".into(),
                        on_false: "false".into(),
                    },
                },
            ],
        };
        let view = dialog_view(&dialog);
        assert_eq!(plain(&view.title), "Login");
        assert_eq!(
            view.body.iter().map(plain).collect::<Vec<_>>(),
            ["Enter your password"]
        );
        assert_eq!(view.inputs.len(), 2);
        assert_eq!(view.inputs[0].key, "password");
        assert_eq!(plain(&view.inputs[0].label), "Password");
        assert_eq!(view.inputs[0].kind, mod_api::ClientDialogInputKind::Text);
        assert_eq!(view.inputs[1].key, "remember");
        assert_eq!(view.inputs[1].kind, mod_api::ClientDialogInputKind::Boolean);
        assert_eq!(
            view.buttons.iter().map(plain).collect::<Vec<_>>(),
            ["Log in", "Cancel"]
        );
    }
    /// The Tab overlay's names, order, cap, header and footer, as `client_tab_list` reads them.
    #[test]
    fn the_tab_list_reads_as_the_overlay_draws_it() {
        use horizon_client::{
            scoreboard::Scoreboard, tab_list::TabPlayer, text::Text as EngineText,
        };
        let mut board = Scoreboard::default();
        let team = board.add_team("red");
        team.prefix = serde_json::json!("[R] ");
        team.suffix = serde_json::json!(" *");
        board.add_to_team("Alex", "red");
        let mut named = TabPlayer::new(1, "Steve");
        named.display_name = Some(serde_json::json!({"text": "Captain"}).into());
        named.latency = 42;
        let teamed = TabPlayer::new(2, "Alex");
        let mut watcher = TabPlayer::new(3, "Bob");
        watcher.game_mode = 3;
        let mut first = TabPlayer::new(4, "Zed");
        first.list_order = 5;
        let header = EngineText::literal("Welcome");
        let list = tab_list(
            &[watcher, named, teamed, first],
            &board,
            Some(&header),
            None,
        );
        let names: Vec<_> = list.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            ["Zed", "Steve", "Alex", "Bob"],
            "list order, then spectators last"
        );
        assert_eq!(plain(&list.entries[1].display), "Captain");
        assert_eq!(list.entries[1].latency, 42);
        assert_eq!(list.entries[1].uuid, 1);
        assert_eq!(plain(&list.entries[2].display), "[R] Alex *");
        assert_eq!(list.entries[3].game_mode, mod_api::GameMode::Spectator);
        assert_eq!(list.entries[0].game_mode, mod_api::GameMode::Survival);
        assert_eq!(list.header.as_ref().map(plain).as_deref(), Some("Welcome"));
        assert_eq!(list.footer, None);
        let crowd: Vec<_> = (0..100)
            .map(|i| TabPlayer::new(i, format!("p{i:03}")))
            .collect();
        let list = tab_list(&crowd, &board, None, None);
        assert_eq!(list.entries.len(), 80, "the overlay draws 80");
        assert_eq!(list.entries[0].name, "p000");
        assert_eq!(list.entries[79].name, "p079");
        assert_eq!(list.header, None);
        let mut overlay = horizon_client::tab_list::TabList::default();
        overlay.header = Some(EngineText::literal("Header"));
        overlay.footer = Some(EngineText::literal("Footer"));
        let set = tab_list(
            &[],
            &board,
            overlay.header.as_ref(),
            overlay.footer.as_ref(),
        );
        assert_eq!(set.header.as_ref().map(plain).as_deref(), Some("Header"));
        assert_eq!(set.footer.as_ref().map(plain).as_deref(), Some("Footer"));
        overlay.reset();
        let cleared = tab_list(
            &[],
            &board,
            overlay.header.as_ref(),
            overlay.footer.as_ref(),
        );
        assert_eq!(cleared.header, None);
        assert_eq!(cleared.footer, None);
    }
    /// The waypoint table as `client_waypoints` reads it: every tracked entry, in sent order.
    #[test]
    fn the_waypoints_read_as_the_bar_holds_them() {
        use horizon_client::locator_bar::ClientWaypoints;
        use horizon_protocol::packets::play::{
            TrackedWaypoint, WaypointId, WaypointTarget, waypoint_operation,
        };
        let tracked = |id, style: &str, color, target| TrackedWaypoint {
            operation: waypoint_operation::TRACK,
            id,
            style: mod_api::Identifier::parse(style).unwrap(),
            color,
            target,
        };
        let mut table = ClientWaypoints::default();
        table.apply(&tracked(
            WaypointId::Uuid(7),
            "minecraft:default",
            Some(0xFF10_2030u32 as i32),
            WaypointTarget::Block([4, 5, 6]),
        ));
        table.apply(&tracked(
            WaypointId::Name("home".into()),
            "example:nested/flag",
            None,
            WaypointTarget::Azimuth(0.5),
        ));
        table.apply(&tracked(
            WaypointId::Uuid(9),
            "minecraft:default",
            Some(0xFF00_FF00u32 as i32),
            WaypointTarget::Chunk([3, -2]),
        ));
        let list = waypoints(&table);
        assert_eq!(
            list.entries.len(),
            3,
            "every tracked waypoint, in sent order"
        );
        let first = &list.entries[0];
        assert_eq!(first.id, mod_api::ClientWaypointId::Uuid(7));
        assert_eq!(
            first.target,
            mod_api::ClientWaypointTarget::Block(mod_api::BlockPos::new(4, 5, 6))
        );
        assert_eq!(first.style.to_string(), "minecraft:default");
        assert_eq!(
            first.color,
            Some(0x10_2030),
            "ARGB on the wire reads as RGB"
        );
        assert_eq!(
            list.entries[1].id,
            mod_api::ClientWaypointId::Name("home".into())
        );
        assert_eq!(
            list.entries[1].target,
            mod_api::ClientWaypointTarget::Azimuth(0.5)
        );
        assert_eq!(list.entries[1].style.to_string(), "example:nested/flag");
        assert_eq!(list.entries[1].color, None, "no colour sent stays none");
        assert_eq!(
            list.entries[2].target,
            mod_api::ClientWaypointTarget::Chunk([3, -2])
        );
        // Untracking drops the entry; the read follows the table.
        table.apply(&TrackedWaypoint {
            operation: waypoint_operation::UNTRACK,
            id: WaypointId::Uuid(9),
            style: mod_api::Identifier::parse("minecraft:default").unwrap(),
            color: None,
            target: WaypointTarget::Empty,
        });
        let list = waypoints(&table);
        assert_eq!(list.entries.len(), 2, "untracked waypoints leave the table");
        assert_eq!(
            list.entries[1].id,
            mod_api::ClientWaypointId::Name("home".into())
        );
    }

    /// The titles and boss bars a client reads are the ones the server sent it.
    #[test]
    #[ignore = "daily"]
    fn title_and_boss_bar_reads_follow_what_the_server_sent() {
        use horizon_core::nbt::Tag;
        use horizon_protocol::packets::play::Clientbound as C;

        fn s(text: &str) -> Tag {
            Tag::String(text.into())
        }

        with_client_game(|game| {
            assert_eq!(game.client_session().client_titles(), None);
            assert_eq!(game.client_session().client_boss_bars(), None);
            let _server = logged_client(game);
            // Nothing shown yet: an empty snapshot, not None.
            let titles = game.client_session().client_titles().unwrap();
            assert!(titles.title.is_none());
            assert!(titles.subtitle.is_none());
            assert!(titles.action_bar.is_none());
            assert_eq!(game.client_session().client_boss_bars(), Some(Vec::new()));

            // Titles and an action bar.
            game.handle_packet(C::SetSubtitleText(play::Text { text: s("sub") }))
                .unwrap();
            // A subtitle alone is not shown: the HUD draws it under a title.
            assert!(
                game.client_session()
                    .client_titles()
                    .unwrap()
                    .subtitle
                    .is_none()
            );
            game.handle_packet(C::SetTitleText(play::Text { text: s("big") }))
                .unwrap();
            game.handle_packet(C::SetActionBarText(play::Text { text: s("bar") }))
                .unwrap();
            let titles = game.client_session().client_titles().unwrap();
            assert_eq!(titles.title.as_ref().map(plain).as_deref(), Some("big"));
            assert_eq!(titles.subtitle.as_ref().map(plain).as_deref(), Some("sub"));
            assert_eq!(
                titles.action_bar.as_ref().map(plain).as_deref(),
                Some("bar")
            );
            game.titles.clear();
            game.titles.overlay_time = 0;
            let titles = game.client_session().client_titles().unwrap();
            assert!(titles.title.is_none() && titles.action_bar.is_none());

            // A boss bar.
            game.handle_packet(C::BossEvent(play::BossEvent {
                id: 1,
                action: play::BossAction::Add {
                    name: s("Dragon"),
                    progress: 0.5,
                    color: 5,
                    overlay: 0,
                    darken: false,
                    music: false,
                    fog: false,
                },
            }))
            .unwrap();
            let bars = game.client_session().client_boss_bars().unwrap();
            assert_eq!(bars.len(), 1);
            assert_eq!(plain(&bars[0].name), "Dragon");
        });
    }

    /// The sidebar's title, order, cap, names and scores, as `client_sidebar` reads them.
    #[test]
    fn the_sidebar_reads_as_the_hud_draws_it() {
        use horizon_client::scoreboard::{NumberFormat, RenderType, Scoreboard};
        let mut board = Scoreboard::default();
        board.add_objective(
            "kills",
            "dummy",
            serde_json::json!("Kills"),
            RenderType::Integer,
            false,
            None,
        );
        let kills = |board: &Scoreboard| board.objective("kills").unwrap().clone();
        board.add_team("red").prefix = serde_json::json!("[R] ");
        board.add_to_team("alex", "red");
        board.set("alex", "kills", 7);
        board.set("Bob", "kills", 7);
        board.set("Steve", "kills", 9);
        board.set("#hidden", "kills", 99);
        let zed = board.score_mut("Zed", "kills");
        zed.value = 1;
        zed.display = Some(serde_json::json!("Captain"));
        zed.number_format = Some(NumberFormat::Fixed(serde_json::json!("first")));
        let read = sidebar(&board, &kills(&board));
        assert_eq!(plain(&read.title), "Kills");
        let lines: Vec<_> = read
            .lines
            .iter()
            .map(|l| (plain(&l.name), plain(&l.score), l.value))
            .collect();
        assert_eq!(
            lines,
            [
                (String::from("Steve"), String::from("9"), 9),
                (String::from("[R] alex"), String::from("7"), 7),
                (String::from("Bob"), String::from("7"), 7),
                (String::from("Captain"), String::from("first"), 1),
            ],
            "highest first, ties by name ignoring case, hidden holders left out"
        );
        board.objective_mut("kills").unwrap().number_format = Some(NumberFormat::Blank);
        for i in 0..20 {
            board.set(&format!("p{i:02}"), "kills", 100 - i);
        }
        let read = sidebar(&board, &kills(&board));
        assert_eq!(read.lines.len(), 15, "the HUD draws 15");
        assert_eq!(plain(&read.lines[0].name), "p00");
        assert_eq!(
            plain(&read.lines[0].score),
            "",
            "a blank format draws no score"
        );
        assert_eq!(read.lines[0].value, 100);
    }

    /// The chat's scroll and a mod's peek at it, as a client mod reaches them.
    #[test]
    #[ignore = "daily"]
    fn chat_scroll_and_peek_reads_and_writes() {
        use mod_api::prelude::ServicesClientHost as _;
        use mod_api::{ChatViewError, prelude::NetworkClientHost};

        with_client_game(|game| {
            assert_eq!(game.client_session().client_chat_scroll(), None);
            assert_eq!(
                NetworkClientHost::set_chat_peek(game, true),
                Err(ChatViewError::NotInWorld)
            );
            let _server = logged_client(game);
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            game.screen = Screen::Playing;
            for n in 0..40 {
                game.chat_line(horizon_client::text::Text::literal(format!("line {n}")));
            }
            let scroll = |game: &Game<'_>| {
                let read = game.ui.chat.scroll_position();
                (read.0, read.1)
            };
            assert_eq!(NetworkClientHost::set_chat_scroll(game, 5), Ok(()));
            let read = game.client_session().client_chat_scroll().unwrap();
            assert_eq!((read.lines, read.new_lines), (5, false));
            // Past the oldest page it stops there.
            assert_eq!(NetworkClientHost::set_chat_scroll(game, u32::MAX), Ok(()));
            assert_eq!(scroll(game).0, 40 - game.ui.chat.lines_per_page(true));
            assert_eq!(NetworkClientHost::set_chat_scroll(game, 5), Ok(()));

            assert!(!game.chat_focused());
            assert_eq!(NetworkClientHost::set_chat_peek(game, true), Ok(()));
            assert!(game.chat_focused());
            // A line arriving while peeked keeps the reader's place.
            game.chat_line(horizon_client::text::Text::literal("new"));
            assert_eq!(scroll(game), (6, true));
            assert_eq!(NetworkClientHost::set_chat_peek(game, false), Ok(()));
            assert!(!game.chat_focused());
            assert_eq!(scroll(game), (0, false));

            // Clearing the chat forgets the unread line too.
            assert_eq!(NetworkClientHost::set_chat_peek(game, true), Ok(()));
            assert_eq!(NetworkClientHost::set_chat_scroll(game, 5), Ok(()));
            game.chat_line(horizon_client::text::Text::literal("newer"));
            assert!(scroll(game).1);
            game.ui.chat.clear();
            assert_eq!(scroll(game), (0, false));
            game.leave_server(None).unwrap();
            assert!(!game.chat_focused(), "leaving the world ends the peek");
        });
    }

    /// The fishing hook a client reads is the local player's own, and its bite follows
    /// what the server sent.
    #[test]
    #[ignore = "daily"]
    fn fishing_hook_read_follows_the_local_players_bobber() {
        use horizon_protocol::{
            entity_data::{Value, serializer},
            packets::play::Clientbound as C,
        };

        with_client_game(|game| {
            assert_eq!(game.client_session().client_fishing_hook(), None);
            let _server = logged_client(game);
            // No hook out yet.
            assert_eq!(game.client_session().client_fishing_hook(), None);

            let kind = game
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type")
                .and_then(|ids| ids.id("minecraft:fishing_bobber"))
                .expect("the builtin registries list the fishing bobber");
            // The server's add packet for the local player's bobber: the owner's id
            // is the data, and the local player's entity id is 7 here.
            game.handle_packet(C::AddEntity(play::AddEntity {
                id: 11,
                uuid: 1,
                kind,
                position: [4.0, 5.0, 6.0],
                velocity: [0.0, 0.0, 0.0],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 7,
            }))
            .unwrap();
            let hook = game.client_session().client_fishing_hook().unwrap();
            assert_eq!(hook.position, mod_api::Vec3::new(4.0, 5.0, 6.0));
            assert!(!hook.biting, "no bite yet");
            assert!(!hook.open_water, "no water around the bobber yet");

            // DATA_BITING from the server.
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 11,
                values: vec![(9, serializer::BOOLEAN, Value::Bool(true))],
            }))
            .unwrap();
            assert!(
                game.client_session().client_fishing_hook().unwrap().biting,
                "the server's bite shows"
            );
            game.handle_packet(C::SetEntityData(play::SetEntityData {
                id: 11,
                values: vec![(9, serializer::BOOLEAN, Value::Bool(false))],
            }))
            .unwrap();
            assert!(
                !game.client_session().client_fishing_hook().unwrap().biting,
                "the bite ends"
            );

            // Open water around the bobber's block (4, 5, 6): a water layer under it
            // and air above, across calculateOpenWater's whole 5x4x5 area. The read
            // answers live, with no bite and no bobbing tick in between.
            let (water, stone) = {
                let registry = &game.pack.assets.registry;
                (
                    registry.default_state("minecraft:water").unwrap(),
                    registry.default_state("minecraft:stone").unwrap(),
                )
            };
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            for x in 2..=6 {
                for z in 4..=8 {
                    game.world.set(x, 4, z, water).unwrap();
                }
            }
            assert!(
                game.client_session()
                    .client_fishing_hook()
                    .unwrap()
                    .open_water,
                "open water under the bobber reads open during the lure wait"
            );
            // One solid block in the area encloses it.
            game.world.set(4, 6, 6, stone).unwrap();
            assert!(
                !game
                    .client_session()
                    .client_fishing_hook()
                    .unwrap()
                    .open_water,
                "enclosed water reads not open"
            );

            // Another player's bobber does not move the read.
            game.handle_packet(C::AddEntity(play::AddEntity {
                id: 12,
                uuid: 2,
                kind,
                position: [40.0, 50.0, 60.0],
                velocity: [0.0, 0.0, 0.0],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 8,
            }))
            .unwrap();
            let hook = game.client_session().client_fishing_hook().unwrap();
            assert_eq!(hook.position, mod_api::Vec3::new(4.0, 5.0, 6.0));
        });
    }

    /// The listed players' skins as `client_player_skins` reads them: the resolved path, the
    /// slim flag, and hat visibility, joined on UUID.
    #[test]
    fn the_player_skins_read_as_the_tab_list_draws_them() {
        let skins = player_skins(&[
            (1, "skins/abc123".to_owned(), true, false),
            (2, "entity/player/wide/steve".to_owned(), false, true),
            (3, "entity/player/slim/alex".to_owned(), true, false),
        ]);
        assert_eq!(skins.entries.len(), 3, "every listed player's skin");
        assert_eq!(skins.entries[0].uuid, 1);
        assert_eq!(skins.entries[0].skin, "skins/abc123");
        assert!(skins.entries[0].slim, "a downloaded slim skin stays slim");
        assert!(!skins.entries[0].show_hat, "a hidden hat stays hidden");
        assert_eq!(skins.entries[1].uuid, 2);
        assert_eq!(skins.entries[1].skin, "entity/player/wide/steve");
        assert!(!skins.entries[1].slim, "a wide default is not slim");
        assert!(skins.entries[1].show_hat, "a shown hat stays shown");
        assert_eq!(skins.entries[2].uuid, 3);
        assert!(skins.entries[2].slim, "a slim default is slim");
        assert!(!skins.entries[2].show_hat, "a default can hide its hat");
    }

    /// A lectern read follows the block entity this client tracks.
    #[test]
    #[ignore = "daily"]
    fn lectern_read_follows_the_tracked_block_entity() {
        use horizon_client::containers::{BlockEntity, Lectern};

        with_client_game(|game| {
            let pos = BlockPos::new(3, 64, -2);
            assert_eq!(game.client_session().client_lectern(pos), None);
            let _server = logged_client(game);
            assert_eq!(game.client_session().client_lectern(pos), None);

            game.world.block_entities.insert(
                (pos.x, pos.y, pos.z),
                BlockEntity::Lectern(Lectern {
                    book: Some(ItemStack::new("minecraft:writable_book", 1)),
                    page: 2,
                }),
            );
            let lectern = game.client_session().client_lectern(pos).unwrap();
            assert_eq!(lectern.pos, pos);
            assert_eq!(lectern.page, 2);
            assert!(lectern.book.is_some(), "the tracked book shows");

            game.world.block_entities.insert(
                (pos.x, pos.y, pos.z),
                BlockEntity::Lectern(Lectern {
                    book: None,
                    page: 0,
                }),
            );
            let lectern = game.client_session().client_lectern(pos).unwrap();
            assert_eq!(lectern.book, None);
            assert_eq!(lectern.page, 0);
        });
    }

    pub(in crate::game) fn logged_client(
        game: &mut Game<'_>,
    ) -> horizon_protocol::connection::Pipe {
        let (client, server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "SessionReadTest").unwrap();
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.entity_id = 7;
        remote.profile = 42;
        server
    }

    #[test]
    #[ignore = "daily"]
    fn client_session_reads_follow_connection_language_and_frame_state() {
        with_client_game(|game| {
            assert_eq!(game.client_session().client_server(), None);
            assert_eq!(game.client_session().client_language(), None);
            assert_eq!(game.client_session().client_frame_stats(), None);
            let _server = logged_client(game);
            let memory = game.client_session().client_server().unwrap();
            assert_eq!(memory.name, None);
            assert_eq!(memory.address, None);
            assert!(
                !memory.integrated_local,
                "a memory guest does not own the server"
            );

            game.remote.as_mut().unwrap().session.address = "127.0.0.1:25565".into();
            let external = game.client_session().client_server().unwrap();
            assert_eq!(external.address.as_deref(), Some("127.0.0.1:25565"));
            assert_eq!(
                external.name, None,
                "Session.name is the player, not the server"
            );
            assert!(
                !external.integrated_local,
                "loopback does not mean integrated"
            );
            game.remote.as_mut().unwrap().session.address = "friend:private-invite".into();
            assert_eq!(
                game.client_session()
                    .client_server()
                    .unwrap()
                    .address
                    .as_deref(),
                Some("Friend's world")
            );

            game.settings.language = "fr_fr".into();
            horizon_client::lang::scoped(horizon_client::lang::Language::of("es_es", []), || {
                assert_eq!(
                    game.client_session().client_language().as_deref(),
                    Some("es_es")
                );
                horizon_client::lang::scoped(
                    horizon_client::lang::Language::of("de_de", []),
                    || {
                        assert_eq!(
                            game.client_session().client_language().as_deref(),
                            Some("de_de")
                        );
                    },
                );
                assert_eq!(
                    game.client_session().client_language().as_deref(),
                    Some("es_es")
                );
            });
            game.debug_charts.frame_times.reset();
            assert_eq!(
                game.client_session()
                    .client_frame_stats()
                    .unwrap()
                    .frame_time_ns,
                None
            );
            game.fps = 63.5;
            game.frames = 99;
            game.debug_charts.frame_times.log(15_432_123);
            assert_eq!(
                game.client_session().client_frame_stats(),
                Some(ClientFrameStats {
                    fps: 63.5,
                    rendered_frames: 99,
                    frame_time_ns: Some(15_432_123),
                })
            );
            game.fps = 59.0;
            game.frames = 100;
            game.debug_charts.frame_times.log(17_123_456);
            assert_eq!(
                game.client_session().client_frame_stats(),
                Some(ClientFrameStats {
                    fps: 59.0,
                    rendered_frames: 100,
                    frame_time_ns: Some(17_123_456),
                })
            );
            game.pause = true;
            assert!(
                game.is_paused(),
                "the existing applied pause read remains canonical"
            );
            game.remote.as_mut().unwrap().logged_in = false;
            assert_eq!(game.client_session().client_server(), None);
            assert_eq!(game.client_session().client_language(), None);
            assert_eq!(game.client_session().client_frame_stats(), None);
            game.remote = None;
            // A reconnect target must not be mistaken for the current session.
            game.last_server
                .connecting("stale.example:25565", "OldPlayer", false);
            assert_eq!(game.client_session().client_server(), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn message_filter_follows_social_interactions_and_connection() {
        with_client_game(|game| {
            let sender = 0x1111_2222_3333_4444_5555_6666_7777_8888;
            assert_eq!(
                game.client_session().should_hide_messages_from(sender),
                None
            );
            let _server = logged_client(game);
            game.social.hidden.extend([sender, 42, 0]);
            assert_eq!(
                game.client_session().should_hide_messages_from(sender),
                Some(true)
            );
            assert_eq!(
                game.client_session().should_hide_messages_from(42),
                Some(false)
            );
            assert_eq!(
                game.client_session().should_hide_messages_from(0),
                Some(false)
            );
            game.social.hidden.remove(&sender);
            assert_eq!(
                game.client_session().should_hide_messages_from(sender),
                Some(false)
            );
            game.remote.as_mut().unwrap().logged_in = false;
            assert_eq!(
                game.client_session().should_hide_messages_from(sender),
                None
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn the_server_brand_reads_what_the_server_sent() {
        with_client_game(|game| {
            assert_eq!(game.client_session().client_server_brand(), None);
            let _server = logged_client(game);
            assert_eq!(
                game.client_session().client_server_brand(),
                None,
                "not sent yet: the internal placeholder is not a received brand"
            );
            let remote = game.remote.as_mut().unwrap();
            remote.brand = "Paper".into();
            remote.brand_received = true;
            assert_eq!(
                game.client_session().client_server_brand().as_deref(),
                Some("Paper")
            );
            game.remote.as_mut().unwrap().brand = String::new();
            assert_eq!(
                game.client_session().client_server_brand().as_deref(),
                Some(""),
                "an empty brand was still sent"
            );
            game.remote.as_mut().unwrap().logged_in = false;
            assert_eq!(game.client_session().client_server_brand(), None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn latency_and_item_use_read_the_local_player_as_the_client_sees_it() {
        with_client_game(|game| {
            assert_eq!(game.client_session().client_latency(), None);
            assert_eq!(game.local_item_use(), None);
            let _server = logged_client(game);
            assert_eq!(
                game.client_session().client_latency(),
                None,
                "not listed yet"
            );
            game.remote.as_mut().unwrap().list_self(0);
            assert_eq!(game.client_session().client_latency(), Some(0));
            game.remote.as_mut().unwrap().list_self(87);
            assert_eq!(game.client_session().client_latency(), Some(87));

            // A bow (use duration 72000) drawn in the main hand for 7 ticks.
            game.using = Some((game.selected, 7));
            game.use_duration = 72_000;
            assert_eq!(
                game.local_item_use(),
                Some(mod_api::ItemUse::new(mod_api::Hand::Main, 7, 71_993))
            );
            game.using = Some((super::super::shield::OFFHAND_SLOT, 3));
            assert_eq!(
                game.local_item_use().map(|u| u.hand),
                Some(mod_api::Hand::Off)
            );
            game.using = None;
            assert_eq!(game.local_item_use(), None, "released");

            game.remote.as_mut().unwrap().logged_in = false;
            assert_eq!(game.client_session().client_latency(), None);
            game.using = Some((game.selected, 7));
            assert_eq!(game.local_item_use(), None, "no world");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn local_player_status_tracks_mining_mood_and_refuses_other_handles() {
        with_client_game(|game| {
            let _server = logged_client(game);
            let player = game.local_player().unwrap();
            assert_eq!(player.block_breaking(game), Some(BlockBreakingState::Idle));
            game.ambience.moodiness = 0.375;
            assert_eq!(player.ambient_mood(game), Some(0.375));
            for (progress, stage) in [(0.0, None), (0.45, Some(4)), (1.0, Some(9))] {
                game.mining = Some(super::super::Mining {
                    pos: [4, 65, -2],
                    progress,
                    per_tick: 0.0,
                    ticks: 3,
                });
                assert_eq!(
                    player.block_breaking(game),
                    Some(BlockBreakingState::Breaking {
                        position: BlockPos::new(4, 65, -2),
                        progress,
                        stage,
                    })
                );
            }
            game.mining = None;
            game.ambience.moodiness = 0.0;
            assert_eq!(player.block_breaking(game), Some(BlockBreakingState::Idle));
            assert_eq!(player.ambient_mood(game), Some(0.0));
            let fields = mod_api::__private::game::player_ref;
            let epoch = player.entity().epoch();
            for other in [
                fields(mod_api::EntityRef::new(epoch, 7), 43),
                fields(mod_api::EntityRef::new(epoch, 8), 42),
                fields(mod_api::EntityRef::new(epoch, 99), 999),
            ] {
                assert_eq!(other.block_breaking(game), None);
                assert_eq!(other.ambient_mood(game), None);
            }
            game.native_lifecycle
                .begin_open(mod_api::Authority::RemoteClient);
            assert_eq!(player.block_breaking(game), None, "the old epoch is stale");
            assert_eq!(player.ambient_mood(game), None);
            let current = game.local_player().unwrap();
            assert_eq!(current.ambient_mood(game), Some(0.0));
            game.options.execution_role =
                super::super::execution_role::ExecutionRole::IntegratedServer;
            assert_eq!(current.block_breaking(game), None);
            assert_eq!(current.ambient_mood(game), None);
            assert_eq!(game.client_session().client_server(), None);
            game.options.execution_role = super::super::execution_role::ExecutionRole::Client;
            game.remote.as_mut().unwrap().logged_in = false;
            assert_eq!(current.block_breaking(game), None);
            assert_eq!(current.ambient_mood(game), None);
            game.remote = None;
            assert_eq!(current.block_breaking(game), None);
        });
    }

    /// `swap_chest_armor` with a remote session and no container open: `remote_menu().1` is
    /// `"inventory"`, slot 561 maps there, so the swap succeeds and moves the chest armor to
    /// slot 0. Ignored in unit tests: `with_client_game` needs `HORIZON_TEST_RESOURCES`
    /// (daily job only).
    #[ignore = "daily"]
    #[test]
    fn swap_chest_armor_moves_armor_to_slot_0_with_remote_no_menu() {
        with_client_game(|game| {
            let _server = logged_client(game);
            // No container open: remote_menu() is (0, "inventory").
            let armor = ItemStack::new("minecraft:diamond_chestplate", 1);
            let hotbar0 = ItemStack::new("minecraft:iron_chestplate", 1);
            game.armor[1] = Some(armor.clone());
            game.inventory[0] = Some(hotbar0.clone());
            game.screen = Screen::Inventory;
            game.station = None;
            game.container = None;
            assert!(
                game.swap_chest_armor(0),
                "remote inventory menu: swap succeeds"
            );
            assert_eq!(
                game.armor[1].as_ref().map(|s| (s.item.as_ref(), s.count)),
                Some(("minecraft:iron_chestplate", 1)),
                "chest armor now holds what was in slot 0"
            );
            assert_eq!(
                game.inventory[0]
                    .as_ref()
                    .map(|s| (s.item.as_ref(), s.count)),
                Some(("minecraft:diamond_chestplate", 1)),
                "chest plate moved to slot 0"
            );
        });
    }

    /// `swap_chest_armor` refuses on the creative screen: `click_menu_name` no longer accepts
    /// `Screen::Creative`, so the swap is rejected before any click.
    /// Ignored in unit tests: `with_client_game` needs `HORIZON_TEST_RESOURCES` (daily job only).
    #[ignore = "daily"]
    #[test]
    fn swap_chest_armor_refuses_on_creative_screen() {
        with_client_game(|game| {
            let _server = logged_client(game);
            let stack = ItemStack::new("minecraft:diamond_chestplate", 1);
            game.armor[1] = Some(stack.clone());
            game.screen = Screen::Creative;
            game.station = None;
            game.container = None;
            let carried_before = game.carried.clone();
            assert!(
                !game.swap_chest_armor(0),
                "creative screen: refuses (no slot-561 menu)"
            );
            assert_eq!(game.armor[1], Some(stack), "chest armor unchanged");
            assert_eq!(game.carried, carried_before, "carried unchanged");
        });
    }

    /// With a chest (or any container) open on the remote, `remote_menu().1` is not
    /// `"inventory"` and slot 561 is not in that menu, so `swap_chest_armor`
    /// must refuse before any click, leaving armor and carried untouched.
    /// Ignored in unit tests: `with_client_game` needs `HORIZON_TEST_RESOURCES` (daily job only).
    #[ignore = "daily"]
    #[test]
    fn swap_chest_armor_refuses_with_chest_open() {
        with_client_game(|game| {
            let _server = logged_client(game);
            let stack = ItemStack::new("minecraft:diamond_chestplate", 1);
            game.armor[1] = Some(stack.clone());
            if let Some(r) = game.remote.as_mut() {
                r.menu.set(Some((1, "minecraft:chest".to_owned())));
            }
            let carried_before = game.carried.clone();
            assert!(!game.swap_chest_armor(0), "chest open: refuses");
            assert_eq!(game.armor[1], Some(stack), "chest armor unchanged");
            assert_eq!(game.carried, carried_before, "carried unchanged");
        });
    }

    /// `can_click_menu_slot` accepts a remote server with no menu open: `remote_menu().1` is
    /// `"inventory"`, and both an inventory slot and the armor slot 561 map in it.
    #[ignore = "daily"]
    #[test]
    fn can_click_menu_slot_accepts_remote_without_menu() {
        with_client_game(|game| {
            let _server = logged_client(game);
            game.remote.as_mut().unwrap().menu.set(None);
            assert!(game.can_click_menu_slot(0, false), "inventory slot maps");
            assert!(
                game.can_click_menu_slot(561, true),
                "armor slot maps (chest requirement met)"
            );
        });
    }

    /// `can_click_menu_slot` rejects a remote server with a non-inventory menu open: slot 561
    /// does not map in a furnace menu, so neither an inventory slot nor the armor slot map
    /// when the chest requirement is applied.
    #[ignore = "daily"]
    #[test]
    fn can_click_menu_slot_refuses_remote_furnace_menu() {
        with_client_game(|game| {
            let _server = logged_client(game);
            game.remote
                .as_mut()
                .unwrap()
                .menu
                .set(Some((1, "minecraft:furnace".to_owned())));
            assert!(
                !game.can_click_menu_slot(0, true),
                "furnace: slot 0 refused (armor slot 561 absent)"
            );
            assert!(
                !game.can_click_menu_slot(561, true),
                "furnace: armor slot refused"
            );
        });
    }

    /// `can_click_menu_slot` refuses the creative screen: the creative screen is rejected
    /// before the menu is consulted, so creative-screen tabs are never clicked. A logged-in
    /// remote session is required so the remote creative-screen guard is actually exercised.
    /// Ignored in unit tests: `with_client_game` needs `HORIZON_TEST_RESOURCES` (daily job only).
    #[ignore = "daily"]
    #[test]
    fn can_click_menu_slot_refuses_creative_menu() {
        with_client_game(|game| {
            let _server = logged_client(game);
            game.screen = Screen::Creative;
            game.station = None;
            game.container = None;
            assert!(
                !game.can_click_menu_slot(0, false),
                "creative: hotbar slot refused"
            );
            assert!(
                !game.can_click_menu_slot(561, true),
                "creative: armor slot refused"
            );
        });
    }

    /// `swap_inventory_slots` swaps two distinct items in the local inventory: a stack in
    /// slot 9 and a stack in slot 10 exchange places, and nothing is carried afterward.
    #[ignore = "daily"]
    #[test]
    fn swap_inventory_slots_swaps_distinct_items() {
        with_client_game(|game| {
            let _server = logged_client(game);
            game.screen = Screen::Inventory;
            game.station = None;
            game.container = None;
            game.inventory[9] = Some(ItemStack::new("minecraft:diamond", 4));
            game.inventory[10] = Some(ItemStack::new("minecraft:iron_ingot", 7));
            assert!(game.swap_inventory_slots(9, 10), "swap succeeds");
            assert_eq!(
                game.inventory[9].as_ref().map(|s| s.item.as_ref()),
                Some("minecraft:iron_ingot"),
                "slot 9 now holds the ingot"
            );
            assert_eq!(
                game.inventory[10].as_ref().map(|s| s.item.as_ref()),
                Some("minecraft:diamond"),
                "slot 10 now holds the diamond"
            );
            assert_eq!(game.inventory[9].as_ref().map(|s| s.count), Some(7));
            assert_eq!(game.inventory[10].as_ref().map(|s| s.count), Some(4));
            assert!(game.carried.is_none(), "nothing carried afterward");
        });
    }

    /// `swap_inventory_slots` on two slots holding the same item type performs pure SWAP
    /// clicks, so no stacks merge and nothing is carried: the counts exchange and slot 0
    /// (the hotbar bridge) is left intact.
    #[ignore = "daily"]
    #[test]
    fn swap_inventory_slots_same_item_type_documented() {
        with_client_game(|game| {
            let _server = logged_client(game);
            game.screen = Screen::Inventory;
            game.station = None;
            game.container = None;
            game.inventory[9] = Some(ItemStack::new("minecraft:diamond", 4));
            game.inventory[10] = Some(ItemStack::new("minecraft:diamond", 7));
            game.inventory[0] = Some(ItemStack::new("minecraft:stick", 1));
            assert!(game.swap_inventory_slots(9, 10), "same-type swap succeeds");
            assert_eq!(game.inventory[9].as_ref().map(|s| s.count), Some(7));
            assert_eq!(game.inventory[10].as_ref().map(|s| s.count), Some(4));
            assert_eq!(
                game.inventory[0]
                    .as_ref()
                    .map(|s| (s.item.as_ref(), s.count)),
                Some(("minecraft:stick", 1)),
                "hotbar bridge slot 0 intact"
            );
            assert!(game.carried.is_none(), "nothing carried afterward");
        });
    }

    /// `swap_inventory_slots` refuses a real rejection: a logged-in remote session while the
    /// hand holds a stack (`carried.is_some()`) — the clicks need an empty hand. Also rejects
    /// for a spectator or past-the-36 slots; nothing changes.
    /// Ignored in unit tests: `with_client_game` needs `HORIZON_TEST_RESOURCES` (daily job only).
    #[ignore = "daily"]
    #[test]
    fn swap_inventory_slots_refuses_without_screen() {
        with_client_game(|game| {
            let _server = logged_client(game);
            game.screen = Screen::Inventory;
            game.station = None;
            game.container = None;
            game.inventory[9] = Some(ItemStack::new("minecraft:diamond", 4));
            game.inventory[10] = Some(ItemStack::new("minecraft:iron_ingot", 7));
            // Holding a stack: the clicks need an empty hand.
            game.carried = Some(ItemStack::new("minecraft:stick", 1));
            let before = game.inventory.clone();
            let carried_before = game.carried.clone();
            assert!(!game.swap_inventory_slots(9, 10), "carried stack: refuses");
            assert_eq!(game.inventory, before, "inventory unchanged");
            assert_eq!(game.carried, carried_before, "carried unchanged");
        });
    }

    /// `send_use_item_on` refuses a face above `5`, sending nothing; faces `0..=5` are accepted.
    #[ignore = "daily"]
    #[test]
    fn send_use_item_on_refuses_face_above_5() {
        with_client_game(|game| {
            let _server = crate::game::remote::tests::connect_menu_test(game);
            crate::game::remote::tests::spawn_menu_test(game);
            assert!(
                !game.send_use_item_on([0, 0, 0], 6, false),
                "face 6 refused"
            );
            assert!(
                !game.send_use_item_on([0, 0, 0], 255, false),
                "face 255 refused"
            );
            assert!(
                game.send_use_item_on([0, 0, 0], 5, false),
                "face 5 accepted"
            );
            assert!(
                game.send_use_item_on([0, 0, 0], 0, false),
                "face 0 accepted"
            );
        });
    }

    /// `send_spectator_teleport` refuses when the local player is not a spectator.
    #[ignore = "daily"]
    #[test]
    fn send_spectator_teleport_refuses_non_spectator() {
        with_client_game(|game| {
            let _server = logged_client(game);
            assert!(
                !game.send_spectator_teleport([0, 0]),
                "non-spectator teleport refused"
            );
        });
    }

    /// `set_local_rotation_previous`, `local_body_yaw` and the local head/body yaw setters: each
    /// writes its own field without disturbing the others, and needs a logged-in client world
    /// with a local player.
    #[ignore = "daily"]
    #[test]
    fn local_head_body_yaw_and_previous_rotation_setters() {
        use mod_api::LocalRotationError;
        with_client_game(|game| {
            assert_eq!(game.local_body_yaw(), None, "no client world");
            assert_eq!(
                game.set_local_body_yaw(10.0),
                Err(LocalRotationError::NoWorld)
            );
            assert_eq!(
                game.set_local_rotation_previous(10.0, 5.0),
                Err(LocalRotationError::NoWorld)
            );
            let _server = logged_client(game);
            assert_eq!(game.local_body_yaw(), None, "no local player");
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            game.yaw = 15.0;
            game.pitch = -30.0;
            game.rope_rot_old = (1.0, 2.0);
            assert_eq!(game.local_body_yaw(), Some([0.0, 0.0]));

            // Each yaw setter may be the one that builds the model: the pitch the view turns
            // from is kept.
            for set in [
                super::Game::set_local_head_yaw,
                super::Game::set_local_head_yaw_previous,
                super::Game::set_local_body_yaw,
                super::Game::set_local_body_yaw_previous,
            ] {
                game.player_model = None;
                assert_eq!(set(game, 5.0), Ok(()));
                let model = game.player_model.as_ref().unwrap();
                assert_eq!((model.previous_head_pitch, model.head_pitch), (2.0, -30.0));
            }
            game.player_model = None;

            assert_eq!(game.set_local_rotation_previous(100.0, -12.0), Ok(()));
            assert_eq!(game.rope_rot_old, (100.0, -12.0));
            assert_eq!(game.local_rotation(), Some([15.0, -30.0]));
            assert_eq!(
                game.set_local_rotation_previous(f32::NAN, 0.0),
                Err(LocalRotationError::NotFinite)
            );
            assert_eq!(game.rope_rot_old, (100.0, -12.0));

            assert_eq!(game.set_local_body_yaw(395.5), Ok(()));
            assert_eq!(game.local_body_yaw(), Some([395.5, 0.0]));
            assert_eq!(game.set_local_body_yaw_previous(12.5), Ok(()));
            assert_eq!(game.local_body_yaw(), Some([395.5, 12.5]));
            assert_eq!(
                game.set_local_body_yaw(f32::INFINITY),
                Err(LocalRotationError::NotFinite)
            );
            assert_eq!(game.local_body_yaw(), Some([395.5, 12.5]));

            assert_eq!(game.set_local_head_yaw(77.0), Ok(()));
            assert_eq!(game.set_local_head_yaw_previous(66.0), Ok(()));
            let model = game.player_model.as_ref().unwrap();
            assert_eq!((model.head_yaw, model.previous_head_yaw), (77.0, 66.0));
            assert_eq!(model.previous_head_pitch, -12.0);
            assert_eq!(
                game.set_local_head_yaw(f32::NAN),
                Err(LocalRotationError::NotFinite)
            );
            assert_eq!(
                game.set_local_head_yaw_previous(f32::NAN),
                Err(LocalRotationError::NotFinite)
            );
            let model = game.player_model.as_ref().unwrap();
            assert_eq!((model.head_yaw, model.previous_head_yaw), (77.0, 66.0));
            assert_eq!(game.yaw, 15.0, "the view yaw is untouched");
            assert_eq!(game.pitch, -30.0, "the view pitch is untouched");

            let player = game.local_player().unwrap();
            game.player = None;
            assert!(
                matches!(game.player_set_body_yaw(player, 1.0), Ok(false)),
                "a model left without its player is not written"
            );
            assert_eq!(game.player_model.as_ref().unwrap().body_yaw, 395.5);
        });
    }

    /// The shown head pitch: what the model is posed with and the reads give, holding across a
    /// turn of the view and gone at the next client tick, the look itself never written.
    #[ignore = "daily"]
    #[test]
    fn local_head_pitch_is_drawn_without_turning_the_look() {
        use mod_api::LocalRotationError;
        with_client_game(|game| {
            assert_eq!(game.local_head_yaw(), None, "no client world");
            assert_eq!(game.local_head_pitch(), None, "no client world");
            assert_eq!(
                game.set_local_head_pitch(10.0),
                Err(LocalRotationError::NoWorld)
            );
            assert_eq!(
                game.set_local_head_pitch_previous(10.0),
                Err(LocalRotationError::NoWorld)
            );
            let _server = logged_client(game);
            assert_eq!(game.local_head_pitch(), None, "no local player");
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            game.yaw = 15.0;
            game.pitch = -30.0;
            game.rope_rot_old = (1.0, 2.0);
            assert_eq!(game.local_head_yaw(), Some([15.0, 15.0]));
            assert_eq!(game.local_head_pitch(), Some([-30.0, 2.0]));

            assert_eq!(game.set_local_head_pitch(400.0), Ok(()));
            assert_eq!(game.local_head_pitch(), Some([40.0, 2.0]), "% 360");
            assert_eq!(game.set_local_head_pitch(120.0), Ok(()));
            assert_eq!(game.set_local_head_pitch_previous(135.0), Ok(()));
            assert_eq!(game.local_head_pitch(), Some([90.0, 135.0]));
            for bad in [f32::NAN, f32::INFINITY] {
                assert_eq!(
                    game.set_local_head_pitch(bad),
                    Err(LocalRotationError::NotFinite)
                );
                assert_eq!(
                    game.set_local_head_pitch_previous(bad),
                    Err(LocalRotationError::NotFinite)
                );
            }
            assert_eq!(game.local_head_pitch(), Some([90.0, 135.0]));
            assert_eq!(game.local_rotation(), Some([15.0, -30.0]));
            assert_eq!(game.rope_rot_old, (1.0, 2.0));
            let model = game.player_model.as_ref().unwrap();
            assert_eq!((model.head_pitch, model.previous_head_pitch), (-30.0, 2.0));

            game.turn_player(0.0, 40.0);
            assert_ne!(game.pitch, -30.0, "the view turned");
            assert_eq!(game.local_head_pitch(), Some([90.0, 135.0]), "still held");

            let look = game.pitch;
            game.tick_player_model();
            assert_eq!(game.local_head_pitch(), Some([look, 90.0]), "eased back");
            game.tick_player_model();
            assert_eq!(game.local_head_pitch(), Some([look, look]));
        });
    }

    /// The player-info reads: every entry past the overlay's 80, unlisted ones included, and
    /// one by UUID, following the server's updates and removals.
    #[ignore = "daily"]
    #[test]
    fn player_info_reads_every_entry_listed_or_not() {
        use horizon_protocol::packets::play;
        use play::Clientbound as C;
        with_client_game(|game| {
            assert_eq!(game.client_player_infos(), None, "no client world");
            assert_eq!(game.client_player_info(1), None, "no client world");
            let _server = logged_client(game);
            assert_eq!(game.client_player_infos(), Some(Vec::new()));
            // Add 100 players and list all but the last.
            let entries = (1..=100u128)
                .map(|uuid| play::PlayerInfo {
                    uuid,
                    name: Some(format!("p{uuid:03}")),
                    listed: Some(uuid != 100),
                    latency: Some(5),
                    ..Default::default()
                })
                .collect();
            game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                actions: 1 | 8 | 16,
                entries,
            }))
            .unwrap();
            assert_eq!(game.client_tab_list().unwrap().entries.len(), 80);
            let all = game.client_player_infos().unwrap();
            assert_eq!(all.len(), 100);
            assert_eq!(all.iter().filter(|p| p.listed).count(), 99);
            let names: Vec<_> = all.iter().map(|p| p.player.name.clone()).collect();
            let sorted: Vec<_> = (1..=100).map(|i| format!("p{i:03}")).collect();
            assert_eq!(names, sorted, "the overlay's order");
            let drawn: Vec<_> = game.client_tab_list().unwrap().entries;
            assert!(drawn.iter().eq(all.iter().map(|p| &p.player).take(80)));
            let hidden = game.client_player_info(100).unwrap();
            assert!(!hidden.listed);
            assert_eq!(hidden.player.name, "p100");
            assert_eq!(hidden.player.latency, 5);
            assert_eq!(game.client_player_info(101), None);

            game.handle_packet(C::PlayerInfoUpdate(play::PlayerInfoUpdate {
                actions: 64 | 128,
                entries: vec![play::PlayerInfo {
                    uuid: 100,
                    list_order: Some(3),
                    show_hat: Some(true),
                    ..Default::default()
                }],
            }))
            .unwrap();
            let moved = game.client_player_info(100).unwrap();
            assert_eq!((moved.list_order, moved.show_hat), (3, true));
            assert_eq!(game.client_player_infos().unwrap()[0].player.uuid, 100);

            game.handle_packet(C::PlayerInfoRemove(play::PlayerInfoRemove {
                uuids: vec![100],
            }))
            .unwrap();
            assert_eq!(game.client_player_info(100), None);
            assert_eq!(game.client_player_infos().unwrap().len(), 99);
        });
    }

    #[ignore = "daily"]
    #[test]
    fn local_equipment_reads_each_slot_from_its_own_place() {
        use horizon_core::equipment_slot::EquipmentSlot as Slot;
        with_client_game(|game| {
            let _server = logged_client(game);
            let stack = |item: &str| Some(ItemStack::new(item, 1));
            game.selected = 2;
            game.inventory[2] = stack("minecraft:stick");
            game.offhand = stack("minecraft:shield");
            game.armor = [
                stack("minecraft:iron_helmet"),
                stack("minecraft:iron_chestplate"),
                stack("minecraft:iron_leggings"),
                None,
            ];
            let read = |slot| game.local_equipment(slot).map(|s| s.item.to_string());
            assert_eq!(read(Slot::MainHand).as_deref(), Some("minecraft:stick"));
            assert_eq!(read(Slot::OffHand).as_deref(), Some("minecraft:shield"));
            assert_eq!(read(Slot::Head).as_deref(), Some("minecraft:iron_helmet"));
            assert_eq!(
                read(Slot::Chest).as_deref(),
                Some("minecraft:iron_chestplate")
            );
            assert_eq!(read(Slot::Legs).as_deref(), Some("minecraft:iron_leggings"));
            assert_eq!(read(Slot::Feet), None, "nothing worn");
            assert_eq!(read(Slot::Body), None);
        });
    }

    /// `local_chest_armor` returns `None` when the chest armor slot is empty and `Some`
    /// when occupied; `local_selected_slot` and `local_rotation`
    /// work on a logged-in client.
    #[ignore = "daily"]
    #[test]
    fn local_chest_armor_and_local_reads_smoke() {
        with_client_game(|game| {
            let _server = logged_client(game);
            assert_eq!(game.local_chest_armor(), None, "empty chest armor slot");
            let chest = ItemStack::new("minecraft:iron_chestplate", 1);
            game.armor[1] = Some(chest.clone());
            assert_eq!(
                game.local_chest_armor().as_ref().map(|s| s.item.as_ref()),
                Some("minecraft:iron_chestplate"),
                "occupied chest armor slot"
            );
            assert!(game.local_selected_slot().is_some(), "selected slot reads");
            // `local_rotation` needs the local player the logged-in fixture does not install.
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            game.yaw = 12.5;
            game.pitch = -30.0;
            assert_eq!(
                game.local_rotation(),
                Some([12.5, -30.0]),
                "rotation reads the live view angles"
            );
        });
    }

    /// `local_advancement_progress` reads the synced local tree: untouched,
    /// partial with the packet's real obtained date, and complete; unknown,
    /// orphan, removed, and reset-away ids read `None`, as does a read with
    /// no logged-in client world. A snapshot already read does not change
    /// when later progress arrives. `local_advancement_ids` lists exactly
    /// the ids that progress read answers `Some` for, in tree order, `None`
    /// before login and an empty list while logged in before the tree
    /// arrives; orphans and cycles stay out of both reads.
    #[test]
    #[ignore = "daily"]
    fn local_advancement_progress_reads_the_synced_tree() {
        use horizon_client::advancements::{Advancement, Tree};
        use horizon_protocol::packets::play::{
            Advancement as WireAdvancement, Clientbound, UpdateAdvancements,
        };
        use std::sync::Arc;
        fn listed_matches_progress(game: &Game<'_>, extra: &[mod_api::Identifier]) {
            let listed = game
                .local_advancement_ids()
                .expect("logged-in enumeration returns a list");
            for id in &listed {
                assert!(
                    game.local_advancement_progress(id).is_some(),
                    "listed id {id} must read Some through local_advancement_progress"
                );
            }
            for advancement in &game.adv.tree.list {
                if let Ok(id) = mod_api::Identifier::parse(&advancement.id) {
                    let held = game.local_advancement_progress(&id).is_some();
                    assert_eq!(
                        listed.contains(&id),
                        held,
                        "enumeration and the single-id read must agree on {id}"
                    );
                }
            }
            for id in extra {
                let held = game.local_advancement_progress(id).is_some();
                assert_eq!(
                    listed.contains(id),
                    held,
                    "enumeration and the single-id read must agree on {id}"
                );
            }
        }
        fn wire(id: &str, parent: Option<&str>, requirements: Vec<Vec<&str>>) -> WireAdvancement {
            WireAdvancement {
                id: id.to_owned(),
                parent: parent.map(str::to_owned),
                display: None,
                requirements: requirements
                    .into_iter()
                    .map(|group| group.into_iter().map(str::to_owned).collect())
                    .collect(),
                telemetry: false,
                x: 0.0,
                y: 0.0,
            }
        }
        let two_step = mod_api::Identifier::parse("testmod:two_step").unwrap();
        let untouched = mod_api::Identifier::parse("testmod:untouched").unwrap();
        let orphan = mod_api::Identifier::parse("testmod:orphan").unwrap();
        let missing = mod_api::Identifier::parse("testmod:missing").unwrap();
        with_client_game(|game| {
            // No logged-in client world yet.
            assert_eq!(game.local_advancement_progress(&two_step), None);
            assert_eq!(game.local_advancement_ids(), None);
            let _server = logged_client(game);
            // Logged in, but no tree sent yet: unknown, not not-started.
            assert_eq!(game.local_advancement_progress(&two_step), None);
            assert_eq!(game.local_advancement_ids(), Some(Vec::new()));
            listed_matches_progress(
                game,
                &[
                    two_step.clone(),
                    untouched.clone(),
                    orphan.clone(),
                    missing.clone(),
                ],
            );
            game.apply_packet(Clientbound::UpdateAdvancements(UpdateAdvancements {
                reset: true,
                added: vec![
                    wire(
                        "testmod:two_step",
                        None,
                        vec![vec!["alpha", "beta"], vec!["gamma"]],
                    ),
                    wire("testmod:untouched", None, vec![vec!["done"]]),
                    wire("testmod:orphan", Some("testmod:absent"), vec![vec!["done"]]),
                ],
                removed: Vec::new(),
                progress: vec![(
                    "testmod:two_step".to_owned(),
                    vec![
                        // 2026-11-11 10:00:00 UTC in epoch milliseconds.
                        ("alpha".to_owned(), Some(1_794_391_200_000)),
                        ("beta".to_owned(), None),
                        ("gamma".to_owned(), None),
                    ],
                )],
                show: false,
            }))
            .unwrap();
            let partial = game.local_advancement_progress(&two_step).unwrap();
            assert_eq!(
                partial.criteria,
                vec![
                    mod_api::CriterionProgress::new(
                        "alpha".into(),
                        Some("2026-11-11 10:00:00 +0000".into()),
                    ),
                    mod_api::CriterionProgress::new("beta".into(), None),
                    mod_api::CriterionProgress::new("gamma".into(), None),
                ],
                "the packet's obtained time reads back as a real date, never empty"
            );
            assert_eq!(partial.completed_requirements, 1);
            assert!(!partial.done);
            let fresh = game.local_advancement_progress(&untouched).unwrap();
            assert_eq!(
                fresh.criteria,
                vec![mod_api::CriterionProgress::new("done".into(), None)]
            );
            assert_eq!(fresh.completed_requirements, 0);
            assert!(!fresh.done);
            assert_eq!(game.local_advancement_progress(&orphan), None);
            assert_eq!(game.local_advancement_progress(&missing), None);
            assert_eq!(
                game.local_advancement_ids(),
                Some(vec![two_step.clone(), untouched.clone()]),
                "held and untouched ids list in tree order; the orphan stays out"
            );
            let held_list = game.local_advancement_ids().unwrap();
            listed_matches_progress(
                game,
                &[
                    two_step.clone(),
                    untouched.clone(),
                    orphan.clone(),
                    missing.clone(),
                ],
            );
            // Completing the last group flips done; the earlier snapshot stays.
            game.apply_packet(Clientbound::UpdateAdvancements(UpdateAdvancements {
                reset: false,
                added: Vec::new(),
                removed: Vec::new(),
                progress: vec![(
                    "testmod:two_step".to_owned(),
                    vec![
                        ("alpha".to_owned(), Some(1_794_391_200_000)),
                        ("gamma".to_owned(), Some(1_794_391_500_000)),
                    ],
                )],
                show: false,
            }))
            .unwrap();
            let complete = game.local_advancement_progress(&two_step).unwrap();
            assert_eq!(complete.completed_requirements, 2);
            assert!(complete.done);
            assert_eq!(
                complete.criteria[2].obtained_at.as_deref(),
                Some("2026-11-11 10:05:00 +0000")
            );
            assert!(!partial.done, "a held snapshot does not change");
            // A removal drops the id back to unknown.
            game.remote_advancements(UpdateAdvancements {
                reset: false,
                added: Vec::new(),
                removed: vec!["testmod:two_step".to_owned()],
                progress: Vec::new(),
                show: false,
            });
            assert_eq!(game.local_advancement_progress(&two_step), None);
            assert_eq!(
                game.local_advancement_ids(),
                Some(vec![untouched.clone()]),
                "a removal drops the id from the next list"
            );
            assert_eq!(
                held_list,
                vec![two_step.clone(), untouched.clone()],
                "a list already read does not change when a later removal arrives"
            );
            listed_matches_progress(
                game,
                &[
                    two_step.clone(),
                    untouched.clone(),
                    orphan.clone(),
                    missing.clone(),
                ],
            );
            // Give `untouched` obtained progress so the reset has something to clear.
            game.apply_packet(Clientbound::UpdateAdvancements(UpdateAdvancements {
                reset: false,
                added: Vec::new(),
                removed: Vec::new(),
                progress: vec![(
                    "testmod:untouched".to_owned(),
                    vec![("done".to_owned(), Some(1_794_391_200_000))],
                )],
                show: false,
            }))
            .unwrap();
            let seeded = game.local_advancement_progress(&untouched).unwrap();
            assert_eq!(
                seeded.criteria,
                vec![mod_api::CriterionProgress::new(
                    "done".into(),
                    Some("2026-11-11 10:00:00 +0000".into()),
                )],
                "seeded progress reads back before the reset"
            );
            assert!(seeded.done);
            // A reset replaces the tree wholesale; nothing leaks across.
            game.remote_advancements(UpdateAdvancements {
                reset: true,
                added: vec![wire("testmod:untouched", None, vec![vec!["done"]])],
                removed: Vec::new(),
                progress: Vec::new(),
                show: false,
            });
            assert_eq!(game.local_advancement_progress(&two_step), None);
            let after_reset = game.local_advancement_progress(&untouched).unwrap();
            assert_eq!(
                after_reset.criteria,
                vec![mod_api::CriterionProgress::new("done".into(), None)],
                "the reset cleared the seeded progress"
            );
            assert_eq!(after_reset.completed_requirements, 0);
            assert!(!after_reset.done);
            assert_eq!(
                game.local_advancement_ids(),
                Some(vec![untouched.clone()]),
                "a reset lists only the replacement tree's ids"
            );
            listed_matches_progress(
                game,
                &[
                    two_step.clone(),
                    untouched.clone(),
                    orphan.clone(),
                    missing.clone(),
                ],
            );

            // A cycle present in a locally loaded tree: both ids stay out,
            // the bounded walk returns, and the single-id read agrees.
            let cycle_a = mod_api::Identifier::parse("testmod:cycle_a").unwrap();
            let cycle_b = mod_api::Identifier::parse("testmod:cycle_b").unwrap();
            let mut cycle = Tree::default();
            for (id, parent) in [
                ("testmod:cycle_a", "testmod:cycle_b"),
                ("testmod:cycle_b", "testmod:cycle_a"),
            ] {
                let index = cycle.list.len();
                cycle.by_id.insert(id.to_owned(), index);
                cycle.list.push(Advancement {
                    id: id.to_owned(),
                    parent: Some(parent.to_owned()),
                    display: None,
                    criteria: Vec::new(),
                    requirements: vec![vec!["done".into()]],
                    rewards: Default::default(),
                });
            }
            game.adv.tree = Arc::new(cycle);
            assert_eq!(game.local_advancement_progress(&cycle_a), None);
            assert_eq!(game.local_advancement_progress(&cycle_b), None);
            assert_eq!(
                game.local_advancement_ids(),
                Some(Vec::new()),
                "a parent cycle is excluded from the list"
            );
            listed_matches_progress(game, &[cycle_a, cycle_b]);

            // Raw spellings arriving as a packet: a bare id and its canonical
            // twin list once, and a spelling the progress lookup cannot find
            // (`:foo`) stays out instead of promising an unreadable id.
            game.apply_packet(Clientbound::UpdateAdvancements(UpdateAdvancements {
                reset: true,
                added: vec![
                    wire("example", None, vec![vec!["done"]]),
                    wire("minecraft:example", None, vec![vec!["done"]]),
                    wire(":foo", None, vec![vec!["done"]]),
                ],
                removed: Vec::new(),
                progress: Vec::new(),
                show: false,
            }))
            .unwrap();
            let example = mod_api::Identifier::parse("minecraft:example").unwrap();
            let foo = mod_api::Identifier::parse("minecraft:foo").unwrap();
            assert_eq!(
                game.local_advancement_ids(),
                Some(vec![example.clone()]),
                "the bare and canonical spellings list once; `:foo` stays out"
            );
            assert!(game.local_advancement_progress(&example).is_some());
            assert_eq!(game.local_advancement_progress(&foo), None);
            listed_matches_progress(game, &[example, foo]);

            // The same pair arriving as a packet never enters the tree.
            game.apply_packet(Clientbound::UpdateAdvancements(UpdateAdvancements {
                reset: true,
                added: vec![
                    wire(
                        "testmod:cycle_a",
                        Some("testmod:cycle_b"),
                        vec![vec!["done"]],
                    ),
                    wire(
                        "testmod:cycle_b",
                        Some("testmod:cycle_a"),
                        vec![vec!["done"]],
                    ),
                ],
                removed: Vec::new(),
                progress: Vec::new(),
                show: false,
            }))
            .unwrap();
            assert_eq!(
                game.local_advancement_progress(
                    &mod_api::Identifier::parse("testmod:cycle_a").unwrap()
                ),
                None
            );
            assert_eq!(
                game.local_advancement_progress(
                    &mod_api::Identifier::parse("testmod:cycle_b").unwrap()
                ),
                None
            );
            assert_eq!(game.local_advancement_ids(), Some(Vec::new()));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn client_body_yaw_and_level_tick_rate_work_including_while_frozen() {
        with_client_game(|game| {
            let _server = logged_client(game);
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            let player = game.local_player().unwrap();
            let level = game.native_client_level().unwrap();

            // Client PlayerRef::set_body_yaw writes raw body_yaw without wrapping
            // or overwriting previous_body_yaw, and rejects non-finite / non-local.
            assert_eq!(player.set_body_yaw(game, 395.0), Ok(true));
            let model = game.player_model.as_ref().unwrap();
            assert_eq!(model.body_yaw, 395.0);
            assert_eq!(model.previous_body_yaw, 0.0);
            assert_eq!(player.set_body_yaw(game, f32::NAN), Ok(false));
            let other = mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(player.entity().epoch(), 999),
                999,
            );
            assert_eq!(other.set_body_yaw(game, 10.0), Ok(false));

            if let Some(path) = std::env::var_os("HORIZON_BODY_YAW_REFERENCE") {
                let yaw: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                game.yaw = 15.0;
                let at = game.player.as_ref().unwrap().position;
                game.previous_position = at;
                for kind in ["horse", "camel", "chicken", "pig"] {
                    let ty = game
                        .res
                        .mob_types()
                        .get(&format!("minecraft:{kind}"))
                        .unwrap()
                        .clone();
                    let mut mount = horizon_client::mobs::Mob::new(8, ty, at, 0.0);
                    mount.body_yaw = 405.0;
                    game.mobs.push(mount);
                    game.riding = Some(8);
                    assert_eq!(player.set_body_yaw(game, 15.0), Ok(true));
                    game.tick_player_model();
                    let model = game.player_model.as_ref().unwrap();
                    assert_eq!(model.previous_body_yaw, 15.0);
                    assert_eq!(model.body_yaw, yaw[kind].as_f64().unwrap() as f32, "{kind}");
                    game.riding = None;
                    game.mobs.clear();
                }
            }

            // LevelRef::tick_rate reads the configured rate even while frozen,
            // and returns Ok(None) for other levels, stale handles, or no level.
            assert_eq!(level.tick_rate(game), Ok(Some(20.0)));
            game.clock.set_rate(40.0);
            game.clock.set_frozen(true);
            assert_eq!(level.tick_rate(game), Ok(Some(40.0)));
            use mod_api::{ClientHost, Hooks, ModEntry, RenderFramePostEvent, RenderFramePreEvent};
            use std::{sync::Arc, sync::Mutex, time::Duration};

            struct Rates(mod_api::LevelRef, Arc<Mutex<[Option<f32>; 2]>>);
            #[mod_api::__subscriptions]
            impl Hooks for Rates {
                fn render_frame_pre(&self, host: &mut dyn ClientHost, _: &mut RenderFramePreEvent) {
                    self.1.lock().unwrap()[0] = self.0.tick_rate(host).unwrap();
                }
                fn render_frame_post(
                    &self,
                    host: &mut dyn ClientHost,
                    _: &mut RenderFramePostEvent,
                ) {
                    self.1.lock().unwrap()[1] = self.0.tick_rate(host).unwrap();
                }
            }
            let rates = Arc::new(Mutex::new([None; 2]));
            let listener = ModEntry::new("rates", Box::new(Rates(level, rates.clone())));
            mod_platform::testing::with_mods(vec![listener].into(), || {
                game.native_render_frame_pre(Duration::ZERO, 1.0, 0.5);
                game.native_render_frame_post(Duration::ZERO, 1.0, 0.5);
            });
            assert_eq!(*rates.lock().unwrap(), [Some(40.0); 2]);
            let other_level =
                mod_api::LevelRef::new(level.epoch(), super::super::Dim::Nether.key());
            assert_eq!(other_level.tick_rate(game), Ok(None));
            game.remote = None;
            assert_eq!(level.tick_rate(game), Ok(None));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn the_jump_riding_scale_follows_the_charge_on_a_jumpable_mount() {
        with_client_game(|game| {
            // Outside a client world, even a non-zero field reads as 0.0.
            game.mount.jump_scale = 0.5;
            assert_eq!(
                mod_api::prelude::ClientViewClientHost::jump_riding_scale(game),
                0.0
            );
            game.mount.reset_jump();

            let _server = logged_client(game);
            game.remote.as_mut().unwrap().first_passenger = true;
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                )
                .unwrap(),
            );
            // Off a mount, the scale is 0.0.
            assert_eq!(
                mod_api::prelude::ClientViewClientHost::jump_riding_scale(game),
                0.0
            );

            // Riding an unsaddled horse is not jumpable: still 0.0.
            let horse_kind = game.res.mob_types().get("minecraft:horse").unwrap().clone();
            let horse = horizon_client::mobs::Mob::new(
                10,
                horse_kind,
                horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            game.mobs.clear();
            game.mobs.push(horse);
            game.riding = Some(10);
            game.mount.jump_scale = 0.5;
            assert_eq!(
                mod_api::prelude::ClientViewClientHost::jump_riding_scale(game),
                0.0
            );
            game.mount.reset_jump();

            // Saddled horse: holding jump charges 0.0, 0.1, 0.2, 0.3 across four ticks.
            game.mobs[0].set_saddle(Some(horizon_client::items::ItemStack::new(
                "minecraft:saddle",
                1,
            )));
            let hold_jump = horizon_client::sprint::Keys {
                jump: true,
                ..Default::default()
            };
            for expected in [0.0_f32, 0.1, 0.2, 0.3] {
                game.charge_mount_jump(0, hold_jump);
                let actual = mod_api::prelude::ClientViewClientHost::jump_riding_scale(game);
                assert!(
                    (actual - expected).abs() < 1e-6,
                    "expected {expected}, got {actual}"
                );
                assert_eq!(actual, game.mount.jump_scale);
            }

            // Second passenger on a mount does not control it: 0.0.
            game.remote.as_mut().unwrap().first_passenger = false;
            assert_eq!(
                mod_api::prelude::ClientViewClientHost::jump_riding_scale(game),
                0.0
            );
            game.remote.as_mut().unwrap().first_passenger = true;

            // After dismounting, the scale is 0.0 again.
            game.riding = None;
            assert_eq!(
                mod_api::prelude::ClientViewClientHost::jump_riding_scale(game),
                0.0
            );
        });
    }
}
