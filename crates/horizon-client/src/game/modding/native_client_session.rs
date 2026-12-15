//! Read-only projections of the connected client's existing state.

use super::{Game, remote::Remote};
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

    /// The locator bar's tracked waypoints ([`waypoints`]); None outside a logged-in
    /// client world.
    pub(super) fn native_client_waypoints(&self) -> Option<mod_api::ClientWaypoints> {
        self.native_session()?;
        Some(waypoints(&self.waypoints))
    }
    /// The local player's fishing hook: its position and whether a fish is biting. None
    /// when no hook is out or outside a logged-in client world.
    pub(super) fn native_client_fishing_hook(&self) -> Option<mod_api::ClientFishingHook> {
        self.native_session()?;
        let (position, biting) = self.local_fishing_hook()?;
        Some(mod_api::ClientFishingHook::new(
            mod_api::Vec3::new(position.x, position.y, position.z),
            biting,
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

    /// `setYRot` / `setXRot` of the local player by a client mod: yaw as given, pitch `% 360`
    /// clamped to -90..90, the previous angles moved by as much (`Entity.turn`). Sends nothing:
    /// the tick's player sync (`remote_send_state`) carries the look.
    pub(in crate::game) fn set_local_rotation(
        &mut self,
        yaw: f32,
        pitch: f32,
    ) -> Result<(), mod_api::LocalRotationError> {
        if self.native_session().is_none() || self.player.is_none() {
            return Err(mod_api::LocalRotationError::NoWorld);
        }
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
}

/// `PlayerTabOverlay`'s list: the overlay's own order and cap (`tab_list::sorted_players`) and
/// names (`tab_list::name_for_display`), so the read cannot drift from what is drawn.
fn tab_list(
    players: &[horizon_client::tab_list::TabPlayer],
    board: &horizon_client::scoreboard::Scoreboard,
    header: Option<&horizon_client::text::Text>,
    footer: Option<&horizon_client::text::Text>,
) -> mod_api::ClientTabList {
    use super::api_values::TryIntoApi;
    use horizon_client::tab_list::{name_for_display, sorted_players};
    // A text too deep for the API reads as its plain words rather than dropping the entry.
    let text = |text: &horizon_client::text::Text| {
        text.try_into_api()
            .unwrap_or_else(|_| mod_api::Text::literal(text.plain()))
    };
    let entries = sorted_players(players, board)
        .into_iter()
        .map(|p| {
            mod_api::ClientTabListEntry::new(
                p.name.clone(),
                p.uuid,
                // `GameType.byId`: an id it lacks is survival.
                mod_api::GameMode::from_id(p.game_mode).unwrap_or(mod_api::GameMode::Survival),
                p.latency,
                text(&name_for_display(p, board)),
            )
        })
        .collect();
    mod_api::ClientTabList::new(entries, header.map(text), footer.map(text))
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
            // `Ident::read` validates the style on the wire, so a server-sent style always
            // parses; keep the entry on the default style rather than dropping it.
            let style = mod_api::Identifier::parse(&w.style).unwrap_or_else(|_| {
                mod_api::Identifier::parse("minecraft:default")
                    .expect("the default waypoint style is a valid identifier")
            });
            mod_api::ClientWaypointEntry::new(
                id,
                target,
                style,
                // The packet stores the colour as ARGB; the API takes RGB, as
                // `living_set_waypoint_color` does.
                w.color.map(|c| (c as u32) & 0x00FF_FFFF),
            )
        })
        .collect();
    mod_api::ClientWaypoints::new(entries)
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::native_entity_refs::tests::with_client_game;
    use super::*;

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
        named.display_name = Some(serde_json::json!({"text": "Captain"}));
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
            style: style.into(),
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
            "minecraft:default",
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
        assert_eq!(list.entries[1].color, None, "no colour sent stays none");
        assert_eq!(
            list.entries[2].target,
            mod_api::ClientWaypointTarget::Chunk([3, -2])
        );
        // Untracking drops the entry; the read follows the table.
        table.apply(&TrackedWaypoint {
            operation: waypoint_operation::UNTRACK,
            id: WaypointId::Uuid(9),
            style: "minecraft:default".into(),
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
        use horizon_protocol::packets::play::{self, Clientbound as C};

        fn s(text: &str) -> Tag {
            Tag::String(text.into())
        }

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

    /// The fishing hook a client reads is the local player's own, and its bite follows
    /// what the server sent.
    #[test]
    #[ignore = "daily"]
    fn fishing_hook_read_follows_the_local_players_bobber() {
        use horizon_protocol::{
            entity_data::{Value, serializer},
            packets::play::{self, Clientbound as C},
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
            game.last_server.connecting("stale.example:25565", "OldPlayer", false);
            assert_eq!(game.client_session().client_server(), None);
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
