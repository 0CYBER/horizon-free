// Included in lan/hub.rs to preserve its existing module scope.
// Player display/tab names, vanish/hide visibility, profile refreshes, viewer entities, and far-player lookups.

pub(super) fn string(s: &str) -> Tag {
    Tag::String(JavaString::from(s))
}

pub(super) fn formatted_player_name(context: &LoopContext, name: &str, component: Tag) -> Tag {
    if !crate::native_client_hooks::has_mods() {
        return component;
    }
    let username = crate::text::Text::literal(name);
    let original = crate::scoreboard::tag_to_json(&component);
    let mut displayname = crate::scoreboard::comp_text(&original).with_component(original.clone());
    native_player_name_format(context, &username, &mut displayname);
    let result = displayname.component();
    if result == original {
        component
    } else {
        crate::scoreboard::component_tag(&result)
    }
}

/// Player.getDisplayName for a player in no team: the name, suggesting
/// `/tell NAME `, showing the player on hover and inserting the name.
pub fn display_name(context: &LoopContext, uuid: u128, name: &str) -> Tag {
    let words = [
        (uuid >> 96) as i32,
        (uuid >> 64) as i32,
        (uuid >> 32) as i32,
        uuid as i32,
    ];
    let component = Tag::compound([
        ("text", string(name)),
        (
            "click_event",
            Tag::compound([
                ("action", string("suggest_command")),
                ("command", string(&format!("/tell {name} "))),
            ]),
        ),
        (
            "hover_event",
            Tag::compound([
                ("action", string("show_entity")),
                ("id", string("minecraft:player")),
                ("uuid", Tag::IntArray(words.to_vec())),
                ("name", string(name)),
            ]),
        ),
        ("insertion", string(name)),
    ]);
    formatted_player_name(context, name, component)
}

/// What the entries of one `PlayerInfoUpdate` may add up to: the frame limit less room for the packet
/// id, the actions byte and the entry count.
pub(super) const INFO_BATCH_LIMIT: usize = horizon_protocol::frame::MAX_FRAME - 1024;

/// `entries` split, in order, into packets whose frames stay under the frame limit: a batch ends before
/// the entry that would pass `INFO_BATCH_LIMIT` (an entry is measured as it is encoded, which is
/// above the frame's compressed size). One entry alone is under the limit (a profile holds at most 16
/// properties of at most 32767 characters), so a batch is never empty, except for no entries at all:
/// that gives one empty batch, as the join always sent its list.
pub(super) fn info_batches(
    actions: u8,
    entries: Vec<play::PlayerInfo>,
) -> Vec<Vec<play::PlayerInfo>> {
    use horizon_protocol::buf::{Codec, Writer};
    let mut batches = vec![Vec::new()];
    let mut size = 0;
    for entry in entries {
        let mut one = play::PlayerInfoUpdate {
            actions,
            entries: vec![entry],
        };
        let mut w = Writer::new();
        play::PlayerInfoUpdate::write(&one, &mut w);
        let entry_size = w.data.len();
        let entry = one.entries.pop().expect("the entry just put in");
        let batch = batches.last_mut().expect("a batch is always open");
        if !batch.is_empty() && size + entry_size > INFO_BATCH_LIMIT {
            batches.push(vec![entry]);
            size = entry_size;
        } else {
            batch.push(entry);
            size += entry_size;
        }
    }
    batches
}

/// `ExtraCodecs.PROPERTY_MAP`'s limit: a client rejects a player list update with more properties.
pub const MAX_LISTED_PROPERTIES: usize = 16;

/// The profile properties the player list gives a player: those it logged
/// in with, or for the integrated server's owner (who logs in with none) the
/// signed-in account's, once fetched (`IntegratedServer.getSingleplayerProfile`),
/// with the properties a mod set (`overrides`) over them by name. An override neither takes the
/// account's other properties away nor, set before the fetch finished, keeps the fetched skin
/// from showing. At most 16 are listed (a client refuses more): the overrides win, and the
/// properties that are not overridden fill the slots left, in their order.
pub(super) fn listed_properties(
    logged_in: &[horizon_protocol::packets::login::Property],
    overrides: &[horizon_protocol::packets::login::Property],
    owner: bool,
    profile: Option<&super::OwnerProfile>,
) -> Vec<horizon_protocol::packets::login::Property> {
    type Property = horizon_protocol::packets::login::Property;
    let base: &[Property] = match profile {
        Some(profile) if owner => profile.properties(),
        _ => logged_in,
    };
    // The overrides, one a name (the later wins), at most 16.
    let mut wins: Vec<&Property> = Vec::new();
    for property in overrides {
        match wins.iter_mut().find(|p| p.name == property.name) {
            Some(old) => *old = property,
            None => wins.push(property),
        }
    }
    wins.truncate(MAX_LISTED_PROPERTIES);
    let mut room = MAX_LISTED_PROPERTIES - wins.len();
    let mut listed: Vec<Property> = Vec::with_capacity(MAX_LISTED_PROPERTIES);
    for property in base {
        match wins.iter().find(|p| p.name == property.name) {
            Some(win) => {
                if !listed.iter().any(|p| p.name == win.name) {
                    listed.push((*win).clone());
                }
            }
            None if room > 0 => {
                room -= 1;
                listed.push(property.clone());
            }
            None => {}
        }
    }
    for win in wins {
        if !listed.iter().any(|p| p.name == win.name) {
            listed.push(win.clone());
        }
    }
    listed
}

impl Hub {
    /// Player.getDisplayName: the name formatted for the player's team
    /// (PlayerTeam.formatNameForTeam), suggesting `/tell NAME `, showing the
    /// player on hover and inserting the name.
    /// A nickname (`nicknames`) takes the name's place in the text; the
    /// hover, the suggested `/tell` and the insertion keep the real name.
    pub fn player_display_name(&self, uuid: u128, name: &str) -> Tag {
        let shown = self.nicknames.get(&uuid).map_or(name, String::as_str);
        let team = self.teams.iter().find(|t| t.players.contains(name));
        if team.is_none() && shown == name {
            return display_name(&self.loop_context, uuid, name);
        }
        let mut c = match team {
            Some(team) => team.formatted_name_comp(&crate::scoreboard::literal(shown)),
            None => serde_json::json!({ "text": shown }),
        };
        c["click_event"] =
            serde_json::json!({"action": "suggest_command", "command": format!("/tell {name} ")});
        c["hover_event"] = serde_json::json!({"action": "show_entity", "id": "minecraft:player",
            "uuid": horizon_protocol::crypto::uuid_string(uuid), "name": name});
        c["insertion"] = name.into();
        formatted_player_name(
            &self.loop_context,
            name,
            crate::scoreboard::component_tag(&c),
        )
    }
    /// PlayerList.placeNewPlayer's join line: `multiplayer.player.joined`, or
    /// `multiplayer.player.joined.renamed` with the cached old name when the
    /// player's name changed (ignoring case) since the user cache last saw it.
    pub(super) fn joined_line(&mut self, uuid: u128, name: &str) -> Tag {
        let display = self.player_display_name(uuid, name);
        match self
            .former_names
            .remove(&uuid)
            .filter(|old| !old.eq_ignore_ascii_case(name))
        {
            Some(old) => yellow_names(
                "multiplayer.player.joined.renamed",
                vec![display, string(&old)],
            ),
            None => yellow_names("multiplayer.player.joined", vec![display]),
        }
    }
    /// [`Hub::sees`] for the viewer `viewer`: a player hidden by a permission node is seen by the
    /// viewers the game found it grants (`Tracker::sees_hidden`).
    pub fn sees_from(&self, viewer: &Guest, uuid: u128) -> bool {
        self.sees(viewer.permission, uuid)
            || (self.node_hidden.contains_key(&uuid)
                && viewer.tracker.sees_hidden(uuid)
                && !self.is_refreshing(uuid))
    }
    /// Whether `viewer` can see `target` as a live entity (neither hidden by vanish level/node
    /// without a grant nor hidden per-viewer via `entity_set_visible_to`).
    pub fn viewer_sees_guest(&self, viewer: &Guest, target: &Guest) -> bool {
        self.sees_from(viewer, target.uuid) && !viewer.tracker.entity_hidden(target.uuid)
    }
    /// Melee must not deliver a blow or knockback from a vanished attacker.
    /// Right-click tools only require that the user can see the target.
    pub fn guests_can_melee(&self, attacker: &Guest, target: &Guest) -> bool {
        self.viewer_sees_guest(attacker, target) && self.sees_from(target, attacker.uuid)
    }
    /// Whether the staff tools vanished the player `uuid`.
    pub fn staff_vanished(&self, uuid: u128) -> bool {
        self.node_hidden
            .get(&uuid)
            .is_some_and(|node| node.name == "staff-tools.vanish.see")
    }
    /// [`super::Shared::mark_joined`].
    pub fn mark_joined(&self, uuid: u128) {
        self.lan.shared.mark_joined(uuid);
    }
    /// Whether the entity `id` is a player the staff tools vanished.
    pub fn vanished_entity(&self, id: u32) -> bool {
        self.guests
            .iter()
            .any(|g| g.entity_id as u32 == id && self.staff_vanished(g.uuid))
    }
    /// Whether the player `uuid` is being sent again (`refresh_player`), out of everyone's sight.
    pub fn is_refreshing(&self, uuid: u128) -> bool {
        self.refresh_pending(uuid)
    }
    pub(super) fn refresh_pending(&self, uuid: u128) -> bool {
        self.refreshing.iter().any(|r| r.0 == uuid)
    }
    /// Whether a player of `permission` sees the player `uuid`: not one a
    /// native mod hid from players below a higher level.
    pub fn sees(&self, permission: u8, uuid: u128) -> bool {
        // A player being sent again (`refresh_player`) is out of everyone's lists for that time; the level a
        // mod hid them at is a separate thing and stays what the mod set.
        !self.refresh_pending(uuid)
            && self
                .hidden
                .get(&uuid)
                .is_none_or(|&level| permission >= level)
    }
    /// Paper's `Player.hideEntity` and `showEntity`: the entity `entity` is never paired with
    /// the client of the placed player `viewer` while hidden (`Tracker::hidden`), and is paired
    /// again once shown. `None` when no such player is placed; otherwise whether it changed. A
    /// change has the tracker check that client's pairs again on the next pass. Kept until the
    /// player leaves.
    pub fn set_entity_hidden_from(
        &mut self,
        viewer: u128,
        entity: u128,
        hidden: bool,
    ) -> Option<bool> {
        self.guests.update_by_uuid(
            viewer,
            |g| g.placed,
            |g| {
                let changed = g.tracker.set_entity_hidden(entity, hidden);
                g.moved |= changed;
                changed
            },
        )
    }
    /// Runs `f` on the entity tracker of the placed player `viewer`; `None` when there is none.
    /// A native mod keeps per-client entity state there (data it watches, fake entities).
    pub fn with_viewer_tracker<R>(
        &mut self,
        viewer: u128,
        f: impl FnOnce(&mut super::entity::Tracker) -> R,
    ) -> Option<R> {
        self.guests
            .update_by_uuid(viewer, |g| g.placed, |g| f(&mut g.tracker))
    }
    /// An entity type's registry id by name, for a fake entity.
    pub fn entity_type_id(&mut self, kind: &str) -> Option<i32> {
        entity_type(&mut self.entity_types, &self.sync, kind)
    }
    /// Whether `Player.hideEntity` hid the entity `entity` from the placed player `viewer`.
    pub fn entity_hidden_from(&self, viewer: u128, entity: u128) -> Option<bool> {
        let guest = self.guests.find_by_uuid(viewer, |g| g.placed)?;
        Some(guest.tracker.entity_hidden(entity))
    }
    pub(super) fn player_info(
        &self,
        uuid: u128,
        name: &str,
        mode: i32,
        latency: i32,
    ) -> play::PlayerInfo {
        let guest = self.guests.find_by_uuid(uuid, |g| g.participates_online());
        play::PlayerInfo {
            uuid,
            name: Some(
                guest
                    .and_then(|g| g.profile_name.clone())
                    .unwrap_or_else(|| name.to_owned()),
            ),
            properties: guest
                .map(|g| {
                    listed_properties(
                        &g.properties,
                        &g.profile_overrides,
                        self.singleplayer_owner == Some(g.uuid),
                        self.lan.shared.config.owner_profile.as_deref(),
                    )
                })
                .unwrap_or_default(),
            chat_session: guest.and_then(|g| g.chain.session()).map(|s| s.data()),
            game_mode: Some(mode),
            listed: Some(true),
            latency: Some(latency),
            display_name: Some(self.tab_list_name(uuid, name)),
            list_order: Some(0),
            show_hat: Some(guest.is_none_or(|g| g.info.model_customisation & 0x40 != 0)),
        }
    }
    /// ServerPlayer.getTabListDisplayName: a mod's list name, else the nickname, if any, as
    /// mods format it.
    /// The Tab list name before the format hook: a mod's list name, else the nickname.
    pub(super) fn tab_list_base(&self, uuid: u128) -> Option<crate::text::Text> {
        self.list_names
            .get(&uuid)
            .cloned()
            .or_else(|| self.nicknames.get(&uuid).map(crate::text::Text::literal))
    }
    pub(super) fn tab_list_name(&self, uuid: u128, name: &str) -> Option<Tag> {
        let mut display_name = self.tab_list_base(uuid);
        native_player_tab_list_name_format(&self.loop_context, uuid, name, &mut display_name);
        display_name.map(|text| crate::scoreboard::component_tag(&text.component()))
    }
    /// Set a guest's game mode and tell everyone (ServerPlayer.setGameMode).
    pub fn set_game_mode(
        &mut self,
        conn: u32,
        mode: i32,
        world: &World,
        collision: Option<&BlockCollisionRegistry>,
    ) {
        let Some(uuid) = self
            .update_guest(conn, |g| {
                let was_spectator = g.spectator();
                g.change_game_mode(mode);
                // Leaving spectator (`ServerPlayer.setGameMode`): the worn
                // armor's location-changed effects run on the next tick even
                // in the same block on the ground.
                if was_spectator && !g.spectator() {
                    g.force_location_effects = true;
                }
                // GameType.updatePlayerAbilities: the mode's flags, on the abilities
                // the fork keeps them in (spectator flies, creative keeps what it had).
                g.abilities.update_for_mode(mode);
                // ServerPlayerGameMode.changeGameModeForPlayer: a player left flying
                // by the change lands when the ground is within a block.
                if !g.spectator()
                    && g.abilities.flying
                    && let Some(binding) = collision
                {
                    let mut scene = SceneCollisions {
                        world,
                        binding,
                        subject: None,
                    };
                    if in_range_of_ground(&mut scene, g.bounds()) {
                        g.abilities.flying = false;
                    }
                }
                let uuid = g.uuid;
                g.send(&C::GameEvent(play::GameEvent {
                    event: game_event::CHANGE_GAME_MODE,
                    param: mode as f32,
                }));
                g.send(&g.abilities_packet());
                g.participates_online().then_some(uuid)
            })
            .flatten()
        else {
            return;
        };
        self.broadcast_tab(&C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 4,
            entries: vec![play::PlayerInfo {
                uuid,
                game_mode: Some(mode),
                ..Default::default()
            }],
        }));
    }
    /// A player's nickname changed (None: their name again): kept for chat,
    /// and the Tab list shows it (PlayerInfo UPDATE_DISPLAY_NAME for
    /// everyone).
    /// Paper's `hidePlayer` then `showPlayer` for every other player (as
    /// SkinsRestorer refreshes a skin): the next tick takes the player out of
    /// their Tab lists and worlds (`sync_tab_lists`, the entity tracker), the one
    /// after brings them back with their profile as it is then. A level a mod
    /// hid them at is kept.
    pub fn refresh_player(&mut self, uuid: u128) {
        if let Some(pending) = self.refreshing.iter_mut().find(|r| r.0 == uuid) {
            pending.1 = self.ticks;
            return;
        }
        self.refreshing.push((uuid, self.ticks));
    }
    /// Sends the placed player their own list entry again (`PlayerInfoRemove`, then an add with the
    /// profile as it is now), so their client takes their own skin from the new properties. False
    /// when no placed, online guest has `uuid`.
    pub fn resend_own_profile(&mut self, uuid: u128) -> bool {
        let Some(i) = self
            .guests
            .iter()
            .position(|g| g.uuid == uuid && g.placed && g.participates_online())
        else {
            return false;
        };
        let g = &self.guests[i];
        let add = C::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: Self::INFO_ACTIONS,
            entries: vec![self.player_info(
                uuid,
                &g.name,
                g.game_mode,
                g.latency.load(Ordering::Relaxed),
            )],
        });
        let remove = C::PlayerInfoRemove(play::PlayerInfoRemove { uuids: vec![uuid] });
        self.guests.update(i, |g| {
            g.send(&remove);
            g.send(&add);
        });
        true
    }
    /// SkinsRestorer's refresh of the player's own view (Paper: a respawn into the same level, then the
    /// position, abilities, inventory and health again), so the client builds its own player again with the
    /// skin of the list entry sent just before (`resend_own_profile`) instead of only after a death. The
    /// level, chunks and entity stay: `KEEP_ALL_DATA`, as a level change sends it. False for a player who
    /// is not placed and online.
    pub fn resend_own_respawn(&mut self, uuid: u128, sea_level: i32) -> bool {
        let Some(i) = self
            .guests
            .iter()
            .position(|g| g.uuid == uuid && g.placed && g.participates_online())
        else {
            return false;
        };
        // A player still joining (their client has not reported its level loaded) builds its own player
        // from the list entry sent just before: a Respawn now would drop the chunks it is loading and leave
        // it at "Loading terrain" for good.
        if !self.guests[i].client_loaded() {
            return true;
        }
        // The guest's own level, not the one the hub follows now: they may be in the Nether while the
        // Overworld is being ticked.
        let level = self.guests[i].dimension.as_str().to_owned();
        let info = self.spawn_info_in(i, &level, 0, sea_level);
        // The client closes its container in `handleRespawn`, as `respawn` and `change_level` close theirs.
        self.close_container_for(i);
        self.guests.update(i, |g| {
            // The client drops its chunk cache on a Respawn: what it was sent is sent again
            // (`PlayerList.respawn` makes a new ServerPlayer with a new chunk sender).
            super::chunk_watch::unwatch_all(&mut self.chunk_watches, g);
            g.sent_chunks.clear();
            g.far_sent_chunks.clear();
            g.chunk_queue.clear();
            g.far_queue.clear();
            // `Tracker::clear` sends nothing, and a same-level respawn keeps the client's entities: they are
            // removed first (as `respawn_with` does), so one that vanishes before the next tracking pass is
            // not left standing on the client.
            for id in g.tracker.ids() {
                g.send(&C::RemoveEntities(play::RemoveEntities { ids: vec![id] }));
            }
            g.tracker.clear();
            // The client drops every world it viewed on a Respawn that is no travel into one of them
            // (`enter_respawn_level`): the server forgets them too, and opens again what the areas ask.
            g.viewed.forget_views();
            g.center = None;
            g.center_sent = None;
            g.send(&C::Respawn(play::Respawn {
                spawn: info,
                keep: 3,
            }));
            let (cx, cz) = g.chunk();
            g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x: cx,
                z: cz,
            }));
            g.center_sent = Some((cx, cz));
        });
        self.resend_teleport(i, None);
        self.guests[i].send(&C::GameEvent(play::GameEvent {
            event: game_event::LEVEL_CHUNKS_LOAD_START,
            param: 0.0,
        }));
        let g = &self.guests[i];
        g.send(&g.abilities_packet());
        self.send_inventory(i);
        let g = &self.guests[i];
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: g.selected as i32,
        }));
        self.send_active_effects(i);
        self.guests.update(i, |g| {
            // The client's new player starts from the defaults: health, experience and the rest follow.
            g.sent_health = None;
            g.reset_sent_exhaustion();
            g.sent_xp = None;
            g.sent_score = 0;
            g.sent_air = (300, 0.0);
            g.sent_frozen = 0;
            // It uses nothing, whatever flags it took from the old player: those are sent again.
            g.sent_living = None;
            (g.riptide_charge, g.riptide_launch, g.heard_use) = (None, None, None);
            g.sent_shoulders = [None; 2];
            g.sent_stuck = (0, 0);
            // `PlayerList.respawn` sends the post effects: the new client player starts without them.
            let list = g.post_effects.clone();
            g.post_effects_dirty = false;
            g.send(&C::PostEffects(play::PostEffects { effects: list }));
        });
        // The remove and the Respawn dropped the client's player and level attachments: they are queued again, as
        // `send_level_info` does for the other respawn paths.
        if self.sync_attachments {
            let uuid = self.guests[i].uuid;
            queue_snapshots(
                &mut self.attachment_snapshots,
                uuid,
                [Holder::Level, Holder::Player(uuid)],
            );
        }
        // `PlayerList.respawn` ends with `sendPlayerPermissionLevel`: the new client player has no operator level
        // yet (the command tree follows from the caller, which asks the permission nodes).
        self.send_level_event(i);
        true
    }
    /// The level the placed, online guest `uuid` is in (`Guest::dimension`), which may not be the one
    /// the hub follows now.
    pub fn guest_level(&self, uuid: u128) -> Option<String> {
        self.guests
            .iter()
            .find(|g| g.uuid == uuid && g.placed && g.participates_online())
            .map(|g| g.dimension.as_str().to_owned())
    }
    /// The permission level of the player `uuid`: the one a connected guest's record holds (also
    /// before they are placed), else what the server would give them now. A connectionless fake player
    /// of a mod holds level 0 whatever its UUID's operator level is, so it does not answer: a real login
    /// of that UUID gets the default.
    pub fn permission_of(&self, uuid: u128) -> u8 {
        self.guests
            .iter()
            .find(|g| g.uuid == uuid && g.participates_online())
            .map_or_else(|| self.default_permission(uuid), |g| g.permission)
    }
    /// The level `tracker_hidden` gives a player being sent again (`refresh_player`): out of every
    /// viewer's world, a viewer a permission node grants included.
    pub const REFRESH_HIDDEN: u8 = u8::MAX;
    /// The level a player hidden by a permission node is hidden at (the game's `player_hide_node`):
    /// no operator level reaches it, and each viewer the node grants sees the player anyway.
    pub const NODE_HIDDEN: u8 = u8::MAX - 1;
    /// The permission level the entity tracker hides a player from: everyone's while the player is
    /// being sent again (`refresh_player`, so watching clients get the removal and the respawn around the
    /// profile update), else the level a mod hid them at.
    pub fn tracker_hidden(&self, uuid: u128) -> Option<u8> {
        if self.refresh_pending(uuid) {
            return Some(Self::REFRESH_HIDDEN);
        }
        self.hidden.get(&uuid).copied()
    }
    /// The profile properties the player list gives the guest at `i` now: those it logged in with, or for
    /// the integrated server's owner the signed-in account's once fetched, with a mod's overrides by name.
    pub fn listed_profile_properties(
        &self,
        i: usize,
    ) -> Vec<horizon_protocol::packets::login::Property> {
        let g = &self.guests[i];
        listed_properties(
            &g.properties,
            &g.profile_overrides,
            self.singleplayer_owner == Some(g.uuid),
            self.lan.shared.config.owner_profile.as_deref(),
        )
    }
    /// Shows the players `refresh_player` took out of the lists a whole tick ago again, at the level a mod
    /// hides them at (or to everyone): the refresh never touched that level.
    pub fn end_refreshes(&mut self) {
        let ticks = self.ticks;
        self.refreshing.retain(|r| r.1 + 1 >= ticks);
    }
    pub fn set_nickname(&mut self, uuid: u128, nickname: Option<String>) {
        let shared = nickname.clone();
        self.lan
            .shared
            .change_names(self.hub_number, uuid, |n| match shared {
                Some(s) => {
                    n.nicknames.insert(uuid, s);
                }
                None => {
                    n.nicknames.remove(&uuid);
                }
            });
        match nickname {
            Some(n) => self.nicknames.insert(uuid, n),
            None => self.nicknames.remove(&uuid),
        };
        let Some(name) = self.online_name(uuid) else {
            return;
        };
        self.send_display_name(uuid, &name, true);
    }
    /// The name of a player on the server: one of this hub's, or one another hub holds (the shared roster).
    pub fn online_name(&self, uuid: u128) -> Option<String> {
        if let Some(g) = self.guests.find_by_uuid(uuid, |g| g.participates_online()) {
            return Some(g.name.clone());
        }
        self.far_player(uuid).map(|f| f.name)
    }
    /// A player another hub holds (a resident region's, or the server's for a region's hub), as the shared roster
    /// last had them. None for one of this hub's, and with regions off.
    pub fn far_player(&self, uuid: u128) -> Option<super::FarPlayer> {
        self.lan
            .shared
            .roster_far(|c| self.guest(c).is_some(), |e| e.uuid == uuid)
    }
    /// [`Self::far_player`] by entity id.
    pub fn far_player_by_entity(&self, entity_id: u32) -> Option<super::FarPlayer> {
        self.lan
            .shared
            .roster_far(|c| self.guest(c).is_some(), |e| e.entity_id == entity_id)
    }
    /// [`Self::far_player`] by name, in any case.
    pub fn far_player_named(&self, name: &str) -> Option<super::FarPlayer> {
        self.lan.shared.roster_far(
            |c| self.guest(c).is_some(),
            |e| e.name.eq_ignore_ascii_case(name),
        )
    }
    /// Every player the other hubs hold.
    pub fn far_players(&self) -> Vec<super::FarPlayer> {
        self.lan.shared.roster_far_all(|c| self.guest(c).is_some())
    }
    /// Visit `(entity_id, uuid)` of every player the other hubs hold without cloning [`super::FarPlayer`].
    pub fn for_each_far_player_id(&self, visit: impl FnMut(u32, u128)) {
        self.lan
            .shared
            .roster_far_ids(|c| self.guest(c).is_some(), visit);
    }
    /// Hides `uuid` from the players below `level` (None: shows them again), for every hub of the server: this
    /// hub's lists follow at its tick (`sync_tab_lists`), the others' at theirs (`sync_shared_names`).
    /// Replaces any permission-node hide on `uuid` across every hub.
    pub fn set_hidden(&mut self, uuid: u128, level: Option<u8>) {
        self.lan.shared.change_names(self.hub_number, uuid, |n| {
            n.node_hidden.remove(&uuid);
            match level {
                Some(l) => {
                    n.hidden.insert(uuid, l);
                }
                None => {
                    n.hidden.remove(&uuid);
                }
            }
        });
        self.node_hidden.remove(&uuid);
        match level {
            Some(level) => self.hidden.insert(uuid, level),
            None => self.hidden.remove(&uuid),
        };
    }
    /// Hides `uuid` behind a permission node (`Some(node)` at [`Self::NODE_HIDDEN`]) or clears a
    /// node hide (`None`, leaving any plain level hide from [`Self::set_hidden`] intact), for
    /// every hub of the server.
    pub fn set_node_hidden(&mut self, uuid: u128, node: Option<mod_api::PermissionNode>) -> bool {
        match node {
            Some(node) => {
                let shared_node = node.clone();
                self.lan.shared.change_names(self.hub_number, uuid, |n| {
                    n.hidden.insert(uuid, Self::NODE_HIDDEN);
                    n.node_hidden.insert(uuid, shared_node);
                });
                self.hidden.insert(uuid, Self::NODE_HIDDEN);
                self.take_node(uuid, node);
                true
            }
            None => {
                // Pull any node hide another hub set earlier in this tick before checking.
                self.node_sight_dirty |= self.sync_shared_names();
                // Only a node hide is cleared: a level a mod set with `player_hide` is its own.
                if self.node_hidden.remove(&uuid).is_some() {
                    if self.hidden.get(&uuid) == Some(&Self::NODE_HIDDEN) {
                        self.hidden.remove(&uuid);
                    }
                    self.lan.shared.change_names(self.hub_number, uuid, |n| {
                        if n.node_hidden.remove(&uuid).is_some()
                            && n.hidden.get(&uuid) == Some(&Self::NODE_HIDDEN)
                        {
                            n.hidden.remove(&uuid);
                        }
                    });
                    true
                } else {
                    false
                }
            }
        }
    }
    /// `uuid` is hidden by `node` now: grants for another node are void until they are asked again.
    pub(super) fn take_node(&mut self, uuid: u128, node: mod_api::PermissionNode) {
        if self.node_hidden.get(&uuid) != Some(&node) {
            self.guests.update_where(
                |g| g.tracker.sees_hidden(uuid),
                |g| g.tracker.forget_node_grant(uuid),
            );
            self.node_hidden.insert(uuid, node);
        }
    }
    /// Whether a shared `node_hidden` change was synced since the last
    /// [`Self::take_node_sight_dirty`].
    pub fn node_sight_dirty(&self) -> bool {
        self.node_sight_dirty
    }
    /// Returns and clears whether a shared `node_hidden` change requires refreshing local viewers'
    /// `sees_hidden` sets (`Game::refresh_node_sight`).
    pub fn take_node_sight_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.node_sight_dirty, false)
    }
    /// Clears every node hide kept on this hub (when the server closes its permission service).
    pub fn clear_node_hidden(&mut self) {
        self.node_sight_dirty |= self.sync_shared_names();
        let uuids: Vec<u128> = self.node_hidden.keys().copied().collect();
        for uuid in uuids {
            if self.node_hidden.remove(&uuid).is_some() {
                self.node_sight_dirty = true;
                if self.hidden.get(&uuid) == Some(&Self::NODE_HIDDEN) {
                    self.hidden.remove(&uuid);
                }
                self.lan.shared.change_names(self.hub_number, uuid, |n| {
                    if n.node_hidden.remove(&uuid).is_some()
                        && n.hidden.get(&uuid) == Some(&Self::NODE_HIDDEN)
                    {
                        n.hidden.remove(&uuid);
                    }
                });
            }
        }
    }
    /// Takes in the nicknames, Tab list names, hides and node hides another hub of the server set
    /// since this one last looked (`Shared::names_since`), and tells this hub's players: a new
    /// name in their lists at once, a hide or a show by `sync_tab_lists`. Returns whether
    /// `node_hidden` changed (so the game refreshes local viewers' `sees_hidden` sets before
    /// `sync_tab_lists` sends player-list updates). A load of an atomic while nothing changed, so
    /// with regions off it costs nothing.
    pub fn sync_shared_names(&mut self) -> bool {
        let shared = Arc::clone(&self.lan.shared);
        if shared.names_revision() == self.names_seen {
            return false;
        }
        let local: Vec<u128> = self
            .nicknames
            .keys()
            .chain(self.list_names.keys())
            .chain(self.hidden.keys())
            .chain(self.node_hidden.keys())
            .copied()
            .collect();
        type Entry = (
            u128,
            Option<String>,
            Option<crate::text::Text>,
            Option<u8>,
            Option<mod_api::PermissionNode>,
        );
        let (changed, now): (Vec<Entry>, u64) =
            shared.names_since(self.hub_number, self.names_seen, |names, since| {
                let mut players: Vec<u128> = match since {
                    super::NamesSince::Nothing => Vec::new(),
                    super::NamesSince::Players(p) => p,
                    super::NamesSince::All => names
                        .nicknames
                        .keys()
                        .chain(names.list_names.keys())
                        .chain(names.hidden.keys())
                        .chain(names.node_hidden.keys())
                        .copied()
                        .chain(local)
                        .collect(),
                };
                players.sort_unstable();
                players.dedup();
                players
                    .into_iter()
                    .map(|u| {
                        (
                            u,
                            names.nicknames.get(&u).cloned(),
                            names.list_names.get(&u).cloned(),
                            names.hidden.get(&u).copied(),
                            names.node_hidden.get(&u).cloned(),
                        )
                    })
                    .collect()
            });
        self.names_seen = now;
        let mut node_hidden_changed = false;
        for (uuid, nickname, list_name, hidden, node_hidden) in changed {
            let shown = (self.nicknames.get(&uuid), self.list_names.get(&uuid))
                != (nickname.as_ref(), list_name.as_ref());
            match nickname {
                Some(n) => self.nicknames.insert(uuid, n),
                None => self.nicknames.remove(&uuid),
            };
            match list_name {
                Some(n) => self.list_names.insert(uuid, n),
                None => self.list_names.remove(&uuid),
            };
            match hidden {
                Some(l) => self.hidden.insert(uuid, l),
                None => self.hidden.remove(&uuid),
            };
            if self.node_hidden.get(&uuid) != node_hidden.as_ref() {
                node_hidden_changed = true;
                match node_hidden {
                    Some(node) => self.take_node(uuid, node),
                    None => {
                        self.node_hidden.remove(&uuid);
                    }
                }
            }
            // The player's own hub has the last word, for everyone: two hubs may have named them at once.
            let own = self
                .guests
                .find_by_uuid(uuid, |g| g.participates_online())
                .is_some();
            if (shown || own)
                && let Some(name) = self.online_name(uuid)
            {
                self.send_display_name(uuid, &name, own);
            }
        }
        if node_hidden_changed {
            self.node_sight_dirty = true;
        }
        node_hidden_changed
    }
    /// The player's Tab list name as it is now, to this hub's players who list them, and with `far` to
    /// the other hubs'.
    pub(super) fn send_display_name(&self, uuid: u128, name: &str, far: bool) {
        let update = Self::list_name_update(uuid, self.tab_list_name(uuid, name));
        self.update_tab_entries(&update, far);
    }
    pub(super) fn list_name_update(
        uuid: u128,
        display_name: Option<Tag>,
    ) -> play::PlayerInfoUpdate {
        play::PlayerInfoUpdate {
            actions: 0x20,
            entries: vec![play::PlayerInfo {
                uuid,
                display_name: Some(display_name),
                ..Default::default()
            }],
        }
    }
    /// `viewer_entity_spawn`: an `AddEntity` of `kind` (its registry id, `entity_type`) with entity id
    /// `id` at `pos`, to `viewer`'s client alone. False when the viewer has no client or `kind` is not
    /// an entity type. The UUID is the id itself: the entity is not in the level.
    pub fn spawn_viewer_entity(
        &mut self,
        viewer: u128,
        id: u32,
        kind: &str,
        pos: [f64; 3],
    ) -> bool {
        let Some(index) = self
            .guests
            .find_index_by_uuid(viewer, |g| g.participates_online())
        else {
            return false;
        };
        let (types, sync) = (&mut self.entity_types, &self.sync);
        let Some(kind_id) = entity_type(types, sync, kind) else {
            return false;
        };
        self.guests[index].send(&C::AddEntity(play::AddEntity {
            id: id as i32,
            uuid: u128::from(id),
            kind: kind_id,
            position: pos,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }));
        self.viewer_entities.insert((viewer, id));
        true
    }
    /// `viewer_entity_move`: a `TeleportEntity` of the client-only entity `id` to `pos`, to `viewer`'s
    /// client alone. False when the viewer has no such entity or no client.
    pub fn move_viewer_entity(&mut self, viewer: u128, id: u32, pos: [f64; 3]) -> bool {
        if !self.viewer_entities.contains(&(viewer, id)) {
            return false;
        }
        let Some(index) = self
            .guests
            .find_index_by_uuid(viewer, |g| g.participates_online())
        else {
            return false;
        };
        self.guests[index].send(&C::TeleportEntity(play::TeleportEntity {
            id: id as i32,
            position: pos,
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: 0,
            on_ground: false,
        }));
        true
    }
    /// `viewer_entity_remove`: a `RemoveEntities` of the client-only entity `id`, to `viewer`'s client
    /// alone. False when the viewer has no such entity or no client.
    pub fn remove_viewer_entity(&mut self, viewer: u128, id: u32) -> bool {
        if !self.viewer_entities.remove(&(viewer, id)) {
            return false;
        }
        let Some(index) = self
            .guests
            .find_index_by_uuid(viewer, |g| g.participates_online())
        else {
            return false;
        };
        self.guests[index].send(&C::RemoveEntities(play::RemoveEntities {
            ids: vec![id as i32],
        }));
        true
    }
    /// `player_set_display_score`: a score under `target`'s name in `viewer`'s client only, in the Tab
    /// list (slot 0) or below the name (slot 2). The client gets one objective per slot, made on the
    /// first score and removed with its last, when the slot goes back to `world`, the world's display
    /// objective for it. False when a player is not online or the slot is neither 0 nor 2.
    pub fn set_display_score(
        &mut self,
        viewer: u128,
        slot: u8,
        target: u128,
        score: Option<i32>,
        world: Option<String>,
    ) -> bool {
        if slot != 0 && slot != 2 {
            return false;
        }
        let Some(index) = self
            .guests
            .iter()
            .position(|g| g.uuid == viewer && g.participates_online())
        else {
            return false;
        };
        let Some(holder) = self.online_name(target) else {
            return false;
        };
        // Commands take only `[A-Za-z0-9_.+-]` in a name, so the space keeps this client-only
        // objective apart from every world objective.
        let objective = format!("horizon slot {slot}");
        let mut packets = Vec::new();
        match score {
            Some(value) => {
                let made = self.guests.update(index, |g| {
                    let made = !g.display_objectives.contains_key(&slot);
                    g.display_objectives
                        .entry(slot)
                        .or_default()
                        .insert(holder.clone());
                    made
                });
                if made {
                    packets.push(C::SetObjective(play::SetObjective {
                        name: objective.clone(),
                        method: 0,
                        display: Some((
                            crate::scoreboard::component_tag(
                                &crate::text::Text::literal("").component(),
                            ),
                            0,
                            None,
                        )),
                    }));
                }
                packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                    slot: i32::from(slot),
                    objective: objective.clone(),
                }));
                packets.push(C::SetScore(play::SetScore {
                    owner: holder,
                    objective,
                    score: value,
                    display: None,
                    number_format: None,
                }));
            }
            None => {
                packets.push(C::ResetScore(play::ResetScore {
                    owner: holder.clone(),
                    objective: Some(objective.clone()),
                }));
                let emptied = self.guests.update(index, |g| {
                    let emptied = g.display_objectives.get_mut(&slot).is_some_and(|held| {
                        held.remove(&holder);
                        held.is_empty()
                    });
                    if emptied {
                        g.display_objectives.remove(&slot);
                    }
                    emptied
                });
                if emptied {
                    packets.push(C::SetObjective(play::SetObjective {
                        name: objective,
                        method: 1,
                        display: None,
                    }));
                    if let Some(objective) = world {
                        packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                            slot: i32::from(slot),
                            objective,
                        }));
                    }
                }
            }
        }
        for packet in &packets {
            self.guests[index].send(packet);
        }
        true
    }
    /// Paper's `Player.setPlayerListName`: `name` in place of the player's name in the Tab
    /// list (None: the nickname or real name again), sent to everyone at once
    /// (`ClientboundPlayerInfoUpdatePacket` `UPDATE_DISPLAY_NAME`) and kept for a rejoin.
    pub fn set_list_name(&mut self, uuid: u128, name: Option<crate::text::Text>) {
        let shared = name.clone();
        self.lan
            .shared
            .change_names(self.hub_number, uuid, |n| match shared {
                Some(s) => {
                    n.list_names.insert(uuid, s);
                }
                None => {
                    n.list_names.remove(&uuid);
                }
            });
        match name {
            Some(name) => self.list_names.insert(uuid, name),
            None => self.list_names.remove(&uuid),
        };
        let Some(name) = self.online_name(uuid) else {
            return;
        };
        // Also an unchanged name: a mod's format may show it otherwise now.
        self.send_display_name(uuid, &name, true);
    }
    pub fn disconnect_all(&mut self) {
        let reason = translatable("multiplayer.disconnect.server_shutdown", &[]);
        for g in &self.guests {
            g.sender.disconnect(reason.clone());
        }
    }
}
