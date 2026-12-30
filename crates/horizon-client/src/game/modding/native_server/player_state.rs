// Server player lookups, state queries/mutations, chunk watches, sleep, respawn, and visibility.

impl Game<'_> {
    /// Resolve a real online player by UUID, never a fake. A fake is reached
    /// through the handle returned by its factory. During a nested player swap,
    /// outer players whose records are displaced return None.
    pub(super) fn player(&self, uuid: u128) -> Option<PlayerRef> {
        let epoch = self.native_lifecycle.epoch()?;
        if let Some(remote) = self
            .remote
            .as_ref()
            .filter(|r| r.logged_in && r.profile == uuid)
        {
            return Some(mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(epoch, super::wire_entity_id_to_u32(remote.entity_id)),
                uuid,
            ));
        }
        let Some((_, id)) = self.player_lookup(uuid) else {
            // Spawn-location listeners can hide the newcomer before the first roster packet.
            // Keep them out of online enumeration and normal player-state lookups until placed.
            if let Some(host) = &self.lan
                && let Some(conn) = host.placing
                && let Some(guest) = host.hub.guest(conn)
                && guest.uuid == uuid
                && guest.participates_online()
            {
                return Some(mod_api::__private::game::player_ref(
                    mod_api::EntityRef::new(epoch, guest.entity_id as u32),
                    uuid,
                ));
            }
            // A player another region holds (native_far_players.rs).
            return self.far_player_ref(&self.far_player(uuid)?);
        };
        Some(mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(epoch, id),
            uuid,
        ))
    }

    /// The player `uuid` with the entity id `id`, both as the caller knows them: for a hook told
    /// of a player [`Self::player`] doesn't find, such as a fake one or another player on a
    /// client. None with no world open.
    pub(in crate::game) fn player_handle_of(&self, uuid: u128, id: u32) -> Option<PlayerRef> {
        let entity = mod_api::EntityRef::new(self.native_lifecycle.epoch()?, id);
        Some(mod_api::__private::game::player_ref(entity, uuid))
    }

    /// The chunks players started and stopped watching that the hub
    /// recorded (`lan::chunk_watch`), told to the mods in the hub's order,
    /// with no player's state swapped in, and a sent chunk's passages sent
    /// after it. The player handle is built from the record, so an unwatch
    /// after a disconnect still names them. Nothing while the log is empty.
    pub(super) fn run_chunk_watches(&mut self) {
        use horizon_client::lan::chunk_watch::ChunkWatchKind;
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if host.hub.chunk_watches.is_empty() {
            return;
        }
        let runs = host.hub.chunk_watches.take();
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return;
        };
        for run in runs {
            // A level the server no longer holds: nothing to name.
            let Some(level) = self.level(&run.dimension) else {
                continue;
            };
            for watch in run.watches {
                let id = super::wire_entity_id_to_u32(watch.entity_id);
                let player = mod_api::__private::game::player_ref(
                    mod_api::EntityRef::new(epoch, id),
                    watch.uuid,
                );
                let chunk = mod_api::ChunkRef::new(level, watch.chunk);
                match watch.kind {
                    ChunkWatchKind::Watch => self.native_chunk_watch(player, chunk),
                    ChunkWatchKind::Sent => {
                        self.native_chunk_sent(player, chunk);
                        self.send_chunk_passages(level, watch.uuid, watch.chunk);
                    }
                    ChunkWatchKind::Unwatch => self.native_chunk_unwatch(player, chunk),
                }
            }
        }
    }

    /// The level changes the level in place's tickets made since the last
    /// call (`ChunkTickets::take_changes`), told to the mods in order as
    /// `chunk_ticket_level_updated`, with no player's state swapped in. The
    /// tickets keep them only while a mod listens (`update_chunk_tickets`).
    pub(in crate::game) fn run_chunk_ticket_level_updates(&mut self) {
        use horizon_client::ticket_levels::UNLOADED;
        let changes = self.tickets.take_changes();
        if changes.is_empty() {
            return;
        }
        let Some(level) = self.level(self.dim.id()) else {
            return;
        };
        let told = |level| match level {
            UNLOADED => mod_api::ChunkTicketLevel::Unloaded,
            level => mod_api::ChunkTicketLevel::Loaded(level),
        };
        for change in changes {
            let chunk = mod_api::ChunkRef::new(level, [change.chunk.0, change.chunk.1]);
            self.native_chunk_ticket_level_updated(chunk, told(change.old), told(change.new));
        }
    }

    /// The identity in place on the server, including a fake during its turn.
    /// An incomplete actor must not fall through to the integrated host.
    pub(super) fn server_body_identity(&self) -> Option<(u128, u32)> {
        if let Some(uuid) = self.lan_acting_uuid {
            return Some((uuid, self.lan_acting_entity?));
        }
        if self.lan_acting_fake || self.serving.is_none() {
            return None;
        }
        Some((
            horizon_client::lan::playerdata::ints_uuid(self.level.player_uuid?),
            u32::try_from(self.player.as_ref()?.entity_id).ok()?,
        ))
    }

    fn player_lookup(&self, uuid: u128) -> Option<(PlayerRead<'_>, u32)> {
        // The real actor takes precedence over its swapped-out record. Otherwise
        // prefer an online guest to the integrated host; never find a fake by UUID.
        if (self.lan_acting_uuid != Some(uuid) || self.lan_acting_fake)
            && let Some(guest) = self.lan.as_ref().and_then(|host| {
                host.hub
                    .guests
                    .simulation_iter()
                    .find(|guest| {
                        guest.placed
                            && guest.participates_online()
                            && guest.uuid == uuid
                            && !self.lan_guest_swaps.contains(&guest.conn)
                    })
                    .or_else(|| {
                        host.hub.virtual_operator().filter(|guest| {
                            guest.uuid == uuid && !self.lan_guest_swaps.contains(&guest.conn)
                        })
                    })
            })
        {
            return Some((PlayerRead::Guest(guest), guest.entity_id as u32));
        }
        let (actor, id) = self.server_body_identity()?;
        if self.lan_acting_fake || actor != uuid {
            return None;
        }
        Some((
            PlayerRead::Acting {
                mode: self.mode_id(),
                body: self.player.as_ref(),
                abilities: self.acting_abilities,
                last_death: self.level.last_death.as_ref(),
            },
            id,
        ))
    }

    /// The dimension id and block of the player's last death, through the
    /// shared player resolver. None for a stale or unavailable player.
    pub(super) fn native_player_last_death_record(
        &self,
        player: PlayerRef,
    ) -> Option<(String, [i32; 3])> {
        if !self.is_logical_server() {
            // A client's copy: what the login and respawn packets carried.
            return (self.local_player()? == player)
                .then(|| self.level.last_death.clone())
                .flatten();
        }
        self.player_handle_read(player)?.last_death().cloned()
    }

    /// `player_handle_read` for the reads that work on both sides. On a
    /// client the local player (`Minecraft.player`) reads its own copy of
    /// what the server sent (`LocalPlayer`): the game mode, food, abilities,
    /// hotbar slot and experience. Any other player reads None there: the
    /// client is not sent their state.
    pub(super) fn player_read_both(&self, player: PlayerRef) -> Option<PlayerRead<'_>> {
        if self.is_logical_server() {
            return self.player_handle_read(player);
        }
        (self.local_player()? == player).then(|| PlayerRead::Acting {
            mode: self.mode_id(),
            body: self.player.as_ref(),
            abilities: Some(self.client_abilities()),
            last_death: self.level.last_death.as_ref(),
        })
    }
    /// The local player's `Abilities` on a client: what its game mode gives
    /// (`GameType.updatePlayerAbilities`, `mayBuild` among them), then the
    /// flags and speeds `ClientPacketListener.handlePlayerAbilities` took.
    /// `flying` is the body's own: a double jump toggles `LocalPlayer`'s
    /// abilities before the server hears of it, and the server sends none back.
    fn client_abilities(&self) -> PlayerAbilities {
        let mut a = PlayerAbilities::default();
        a.update_for_mode(self.mode_id());
        if let Some(p) = self.remote_abilities() {
            a.invulnerable = p.flags & 1 != 0;
            a.flying = p.flags & 2 != 0;
            a.may_fly = p.flags & 4 != 0;
            a.instabuild = p.flags & 8 != 0;
            a.flying_speed = p.flying_speed;
            a.walking_speed = p.walking_speed;
        }
        if let Some(body) = self.player.as_ref() {
            a.flying = body.flying;
        }
        a
    }

    pub(super) fn player_handle_read(&self, player: PlayerRef) -> Option<PlayerRead<'_>> {
        (self.native_lifecycle.epoch()? == player.fields().entity.epoch()).then_some(())?;
        if self.lan_acting_fake
            && self.lan_acting_uuid == Some(player.fields().uuid)
            && self.lan_acting_entity == Some(player.fields().entity.id())
        {
            return Some(PlayerRead::Acting {
                mode: self.mode_id(),
                body: self.player.as_ref(),
                abilities: self.acting_abilities,
                last_death: self.level.last_death.as_ref(),
            });
        }
        if let Some((read, id)) = self.player_lookup(player.fields().uuid)
            && id == player.fields().entity.id()
        {
            return Some(read);
        }
        let guests = &self.lan.as_ref()?.hub.guests;
        let guest = guests
            .get(guests.identity_index(player.fields().uuid, player.fields().entity.id())?)?;
        if !guest.placed
            || !(guest.is_fake() || guest.is_virtual_operator())
            || self.lan_guest_swaps.contains(&guest.conn)
        {
            return None;
        }
        Some(PlayerRead::Guest(guest))
    }

    /// `ServerPlayerGameMode.getGameModeForPlayer`; Paper `HumanEntity#getGameMode`.
    /// None for stale, offline or unavailable players (including displaced outer players).
    pub(super) fn player_game_mode(&self, player: PlayerRef) -> Option<GameMode> {
        let Some(read) = self.player_read_both(player) else {
            return GameMode::from_id(self.far_of(player)?.place?.game_mode);
        };
        match read {
            PlayerRead::Acting { .. } => Some(self.mode),
            PlayerRead::Guest(guest) => GameMode::from_id(guest.game_mode),
        }
    }

    /// Changes a player's game mode as `ServerPlayer.setGameMode` and
    /// `/gamemode` do, including the cancellable change hook and ability
    /// updates. Returns false for a stale or unavailable player, an active
    /// outer guest, no change, or a canceled change.
    pub(super) fn player_set_game_mode(&mut self, player: PlayerRef, mode: GameMode) -> bool {
        if self.player_handle_read(player).is_none() {
            return false;
        }
        let mut changed = false;
        self.native_as_player_handle(player, |game| {
            changed = game.set_game_mode_because(mode, "plugin");
        }) && changed
    }

    /// Stores a server player's `Abilities` and tells their client
    /// (`ServerPlayer.onUpdateAbilities`). They stay as written until the
    /// player's game mode changes (`GameType.updatePlayerAbilities`), and are
    /// saved with the player. A speed that is not finite refuses the write
    /// (vanilla's setters take any float). Returns false for a
    /// stale or unavailable player, a displaced outer player, and a speed
    /// that is not finite.
    pub(super) fn player_set_abilities(
        &mut self,
        player: PlayerRef,
        abilities: mod_api::PlayerAbilities,
    ) -> bool {
        if !abilities.fly_speed.is_finite() || !abilities.walk_speed.is_finite() {
            return false;
        }
        let stored = PlayerAbilities {
            invulnerable: abilities.invulnerable,
            flying: abilities.flying,
            may_fly: abilities.may_fly,
            instabuild: abilities.instabuild,
            may_build: abilities.may_build,
            flying_speed: abilities.fly_speed,
            walking_speed: abilities.walk_speed,
        };
        if self.player_handle_read(player).is_none() {
            return false;
        }
        let mut stored_here = false;
        self.native_as_player_handle(player, |game| {
            let Some(slot) = game.acting_abilities.as_mut() else {
                return;
            };
            *slot = stored;
            if let Some(body) = game.player.as_mut() {
                body.invulnerable = stored.invulnerable;
                body.may_fly = stored.may_fly;
                body.flying = stored.flying;
                body.flying_speed = stored.flying_speed;
            }
            stored_here = true;
        }) && stored_here
    }

    /// `Player.isCreative`; Paper `HumanEntity#getGameMode`.
    pub(super) fn player_is_creative(&self, player: PlayerRef) -> Option<bool> {
        Some(self.player_read_both(player)?.creative())
    }

    /// `Inventory.getSelectedSlot`: the hotbar slot the player holds, 0..9.
    pub(super) fn player_selected_slot(&self, player: PlayerRef) -> Option<usize> {
        Some(match self.player_read_both(player)? {
            PlayerRead::Acting { .. } => self.selected,
            PlayerRead::Guest(guest) => guest.selected,
        })
    }

    /// `Inventory.setSelectedSlot` for a server write: `slot` (0 to 8) becomes the hotbar slot the
    /// player holds and a guest's client is told (`SetHeldSlot`). A new slot ends a main-hand use,
    /// as `handleSetCarriedItem` does, without `player_switch_hotbar_slot_pre`, which is for the
    /// player's own input. False for a slot past 8, a stale or dead player.
    pub(super) fn player_set_selected_slot(&mut self, player: PlayerRef, slot: usize) -> bool {
        if slot >= 9 {
            return false;
        }
        // The connection to tell: a parked guest's, or the acting guest's, whose state is in
        // place for their turn (`leave_guest` stores the slot back but sends nothing). The host
        // has none.
        let conn = match self.player_handle_read(player) {
            Some(PlayerRead::Guest(guest)) => Some(guest.conn),
            Some(PlayerRead::Acting { .. }) => self.lan_acting_uuid.and_then(|uuid| {
                self.lan
                    .as_ref()?
                    .hub
                    .guests
                    .iter()
                    .find(|guest| guest.uuid == uuid)
                    .map(|guest| guest.conn)
            }),
            None => None,
        };
        let changed = self.player_selected_slot(player) != Some(slot);
        if !self.native_as_player_handle(player, |game| {
            if changed
                && game
                    .using
                    .is_some_and(|(held, _)| held != crate::game::shield::OFFHAND_SLOT)
            {
                game.stop_active_item_use();
            }
            game.selected = slot;
        }) {
            return false;
        }
        if let (Some(conn), Some(host)) = (conn, self.lan.as_ref()) {
            host.hub.send_to(
                conn,
                &C::SetHeldSlot(play::SetHeldSlot { slot: slot as i32 }),
            );
        }
        true
    }

    /// `Player.drop(stack, false, thrown_by_player)`: `stack` thrown from the player's eyes along
    /// their view as an item entity with the drop key's pickup delay, the main hand swinging and
    /// `item_toss` asked first. Nothing is taken from an inventory: the stack is the caller's
    /// (take it out through the item places first). `thrown_by_player` names the player as the
    /// thrower, as the drop key does. None once the item is in the world; the stack back,
    /// untouched, for an empty stack, a stale or dead player and a toss a mod canceled, so a
    /// refused drop never loses items.
    pub(super) fn player_drop_stack(
        &mut self,
        player: PlayerRef,
        stack: ItemStack,
        thrown_by_player: bool,
    ) -> Option<ItemStack> {
        if self.entity_ids_exhausted() {
            return Some(stack);
        }
        if stack.count == 0 {
            return Some(stack);
        }
        let mut dropped = false;
        self.native_as_player_handle(player, |game| {
            let Some(eye) = game.drop_origin(&stack) else {
                return;
            };
            let (at, v) = game.throw_path(eye, false);
            let thrower = thrown_by_player.then(|| game.acting_player_uuid());
            // The caller still owns a refused stack, even if a listener requested
            // restitution. Neither cancellation point may see a reusable derived id.
            let Ok(id) = game.admit_item_toss(stack.clone(), at, v, thrower) else {
                return;
            };
            game.join_item_entity(id, at);
            let Some(item) = game.dropped_item_mut(id) else {
                return;
            };
            dropped = true;
            if item
                .stack
                .data()
                .is_some_and(|d| d.map_post_processing.is_some())
            {
                let mut delivered = item.stack.clone();
                let maps = game.prepare_map_handout(&mut delivered);
                let count = delivered.count;
                game.dropped_item_mut(id).unwrap().stack = delivered;
                game.accept_map_handout(player.uuid(), maps, count);
            }
        });
        (!dropped).then_some(stack)
    }

    /// `Player.isSpectator`; Paper `HumanEntity#getGameMode`.
    pub(super) fn player_is_spectator(&self, player: PlayerRef) -> Option<bool> {
        Some(self.player_read_both(player)?.mode() == 3)
    }

    /// `Player.mayBuild`; Paper `HumanEntity#getGameMode`.
    pub(super) fn player_may_build(&self, player: PlayerRef) -> Option<bool> {
        Some(self.player_read_both(player)?.may_build())
    }

    /// `FoodData.getFoodLevel/getSaturationLevel/getExhaustionLevel`; Paper
    /// `HumanEntity#getFoodLevel/getSaturation/getExhaustion`. None until the
    /// guest's body exists, as well as for stale or unavailable players.
    pub(super) fn player_food(&self, player: PlayerRef) -> Option<PlayerFood> {
        let mut food = self.player_read_both(player)?.food()?;
        // A client is not sent exhaustion in SetHealth. Report the channel value
        // when it has arrived; otherwise the documented 0.
        if !self.is_logical_server() {
            food.exhaustion = self
                .remote
                .as_ref()
                .and_then(|remote| remote.exhaustion)
                .unwrap_or(0.0);
        }
        Some(food)
    }

    /// `Player.getAbilities`; Paper `Player#getAllowFlight/isFlying/getFlySpeed/getWalkSpeed`.
    pub(super) fn player_abilities(&self, player: PlayerRef) -> Option<mod_api::PlayerAbilities> {
        self.player_read_both(player)?.abilities()
    }

    /// The players on this server, in the order they joined; in single player that
    /// includes the world's owner, who joins its server like any player. Empty on a client.
    pub(super) fn native_server_players(&self) -> Vec<PlayerRef> {
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return Vec::new();
        };
        let Some(host) = &self.lan else {
            return Vec::new();
        };
        // Construct from the online records, not the live-body resolver: outer
        // players remain connected while their bodies are displaced by a turn.
        let mut players: Vec<PlayerRef> = host
            .hub
            .online_players()
            .map(|g| {
                mod_api::__private::game::player_ref(
                    mod_api::EntityRef::new(epoch, g.entity_id as u32),
                    g.uuid,
                )
            })
            .collect();
        // The players other regions hold, and with regions on the server's own when this is a region.
        host.hub.for_each_far_player_id(|entity_id, uuid| {
            players.push(mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(epoch, entity_id),
                uuid,
            ));
        });
        players
    }

    /// Find a connected player by their account name, case-insensitively.
    pub(super) fn native_player_by_name(&self, name: &str) -> Option<PlayerRef> {
        let epoch = self.native_lifecycle.epoch()?;
        let hub = &self.lan.as_ref()?.hub;
        let Some(player) = hub
            .online_players()
            .find(|player| player.name.eq_ignore_ascii_case(name))
        else {
            return self.far_player_ref(&hub.far_player_named(name)?);
        };
        Some(mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(epoch, player.entity_id as u32),
            player.uuid,
        ))
    }

    /// A connected player's record, including one displaced by a nested turn.
    pub(super) fn online_player_record(&self, player: PlayerRef) -> Option<&Guest> {
        (self.native_lifecycle.epoch()? == player.entity().epoch()).then_some(())?;
        self.lan
            .as_ref()?
            .hub
            .online_players()
            .find(|g| g.uuid == player.uuid() && g.entity_id as u32 == player.entity().id())
    }

    /// The active virtual operator's record when `player` names it.
    pub(super) fn virtual_operator_record(&self, player: PlayerRef) -> Option<&Guest> {
        (self.native_lifecycle.epoch()? == player.entity().epoch()).then_some(())?;
        self.lan
            .as_ref()?
            .hub
            .virtual_operator()
            .filter(|g| g.uuid == player.uuid() && g.entity_id as u32 == player.entity().id())
    }

    /// The stable name of a connected or acting player. None for a stale or
    /// unavailable player; displaced online players retain their identity.
    pub(super) fn player_name(&self, player: PlayerRef) -> Option<String> {
        if self.native_acting_player() == Some(player) {
            return self.lan_acting_name.clone();
        }
        match self
            .online_player_record(player)
            .or_else(|| self.virtual_operator_record(player))
        {
            Some(guest) => Some(guest.name.clone()),
            None => Some(self.far_of(player)?.name),
        }
    }

    /// The dimension key of an online player (`ServerPlayer.level().dimension()`):
    /// the dimension the player is placed in.
    pub(super) fn player_dimension_key(&self, player: PlayerRef) -> Option<mod_api::DimensionKey> {
        let epoch = self.native_lifecycle.epoch()?;
        if epoch != player.fields().entity.epoch() {
            return None;
        }
        if !self.is_logical_server() {
            return (self.local_player()? == player).then(|| self.native_level_key());
        }
        if self.native_acting_player() == Some(player) {
            let dim = match self.lan_acting {
                Some(conn) => {
                    let g = self.command_guest(conn)?;
                    Dim::from_name(g.dimension).key()
                }
                None => self.dim.key(),
            };
            return Some(dim);
        }
        if let Some(guest) = self
            .online_player_record(player)
            .or_else(|| self.virtual_operator_record(player))
        {
            return Some(Dim::from_name(guest.dimension).key());
        }
        if let Some(far) = self.far_of(player) {
            return Some(Dim::from_id(&far.place?.dimension).key());
        }
        if self.serving.is_some()
            && self.player(player.uuid()) == Some(player)
            && self
                .level
                .player_uuid
                .map(horizon_client::lan::playerdata::ints_uuid)
                == Some(player.uuid())
        {
            return Some(self.dim.key());
        }
        None
    }

    /// The level the online player is in (`ServerPlayer.level`): on an integrated
    /// server or dedicated server, the player's current dimension; on a client,
    /// the client's level. None for a stale or unavailable player.
    pub(super) fn player_level(&self, player: PlayerRef) -> Option<LevelRef> {
        let dim = self.player_dimension_key(player)?;
        Some(self.level_ref(player.fields().entity.epoch(), dim))
    }

    /// The dimension the online player is in (`ServerPlayer.level().dimension()`):
    /// `minecraft:overworld`, `minecraft:the_nether`, ... None for a stale
    /// or unavailable player.
    pub(super) fn player_dimension(&self, player: PlayerRef) -> Option<Identifier> {
        let level = self.player_level(player)?;
        Identifier::parse(level.dimension_id()).ok()
    }

    /// The IP address the player connects from, without the port (behind a
    /// Velocity proxy, the address the proxy forwards). Displaced connected
    /// players keep their address; an acting player with no known connection
    /// has an empty address. None for a stale or unavailable player.
    pub(super) fn player_address(&self, player: PlayerRef) -> Option<String> {
        if let Some(guest) = self.online_player_record(player) {
            return Some(guest.address.ip().to_string());
        }
        (self.native_acting_player() == Some(player)).then(String::new)
    }

    /// The host and port the player's client typed in its handshake: the connection's
    /// `PlayerSender` carries them from the login. None for a stale player and one with none.
    pub(super) fn player_connect_address(
        &self,
        player: PlayerRef,
    ) -> Option<mod_api::ConnectAddress> {
        let (host, port) = self.online_player_record(player)?.sender.connect.as_ref()?;
        Some(mod_api::ConnectAddress::new(&**host, *port))
    }

    /// The brand the player's client announced when it connected (`ServerPlayer.clientBrand`),
    /// empty when it sent none. Displaced connected players keep theirs; an acting player with
    /// no known connection has an empty one. None for a stale or unavailable player.
    pub(super) fn player_client_brand(&self, player: PlayerRef) -> Option<String> {
        if let Some(guest) = self.online_player_record(player) {
            return Some(guest.brand.clone());
        }
        (self.native_acting_player() == Some(player)).then(String::new)
    }

    /// The plugin channels the player's client announced (`minecraft:register` less
    /// `minecraft:unregister`), kept by its connection from configuration on.
    pub(super) fn player_announced_channels(&self, player: PlayerRef) -> Option<Vec<String>> {
        if let Some(guest) = self.online_player_record(player) {
            return Some(guest.sender.announced.list());
        }
        (self.native_acting_player() == Some(player)).then(Vec::new)
    }

    /// Validate identity without requiring a live body: sending to an online
    /// displaced player still works, as it did through the UUID send path.
    pub(super) fn message_player_uuid(&self, player: PlayerRef) -> Option<u128> {
        (self.native_acting_player() == Some(player)
            || self.online_player_record(player).is_some()
            || self.virtual_operator_record(player).is_some()
            || self.far_of(player).is_some())
        .then_some(player.uuid())
    }

    /// The lines over and under that player's list of players (Tab):
    /// `ClientboundTabListPacket`, an empty text for none. False when they
    /// aren't on.
    pub(super) fn player_tab_list(
        &mut self,
        player: PlayerRef,
        header: &Text,
        footer: &Text,
    ) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let packet = C::TabList(play::TabList {
            header: component_nbt(&header.component()),
            footer: component_nbt(&footer.component()),
        });
        self.native_send(uuid, packet)
    }

    /// Whether that player counts for `players_sleeping_percentage`: an
    /// ignored player who isn't in bed is left out of the players the night
    /// needs asleep, as a spectator is (an away-from-keyboard mod). Kept
    /// until a mod sets it back or the server stops, also if they leave and
    /// come back. False when the server list is unavailable, the handle is
    /// stale or the player isn't online.
    pub(super) fn player_set_sleep_ignored(&mut self, player: PlayerRef, ignored: bool) -> bool {
        let Some(uuid) = self.sleep_list_uuid(player) else {
            return false;
        };
        let Some(host) = &mut self.lan else {
            return false;
        };
        if ignored {
            host.sleep_ignored.insert(uuid);
        } else {
            host.sleep_ignored.remove(&uuid);
        }
        true
    }
    /// The UUID of a player the server list holds, whom the sleep count can
    /// leave out: None when the list is unavailable, the handle is stale or
    /// the player isn't online.
    fn sleep_list_uuid(&self, player: PlayerRef) -> Option<u128> {
        let uuid = self.message_player_uuid(player)?;
        self.lan
            .as_ref()?
            .hub
            .online_players()
            .any(|g| g.uuid == uuid)
            .then_some(uuid)
    }
    /// Whether `player_set_sleep_ignored` left the player out of the sleep
    /// count. None as the write's false.
    pub(super) fn player_sleep_ignored(&self, player: PlayerRef) -> Option<bool> {
        let uuid = self.sleep_list_uuid(player)?;
        Some(self.lan.as_ref()?.sleep_ignored.contains(&uuid))
    }
    /// Whether `SleepStatus.update` counts the player: not a spectator, not a
    /// fake, and not an ignored player who is out of bed (`sleep_counts`'s
    /// own rule). None for a stale or unavailable player.
    pub(super) fn player_counts_for_sleep(&self, player: PlayerRef) -> Option<bool> {
        let ignored = |game: &Self| {
            game.lan
                .as_ref()
                .is_some_and(|host| host.sleep_ignored.contains(&player.uuid()))
        };
        Some(match self.player_handle_read(player)? {
            // The player in place: the host's own, or a guest in their turn.
            PlayerRead::Acting { .. } => {
                !self.lan_acting_fake
                    && !self.spectator()
                    && (self.sleeping.is_some() || !ignored(self))
            }
            PlayerRead::Guest(guest) => self.guest_counts_for_sleep(guest),
        })
    }
    /// `Player.getSleepTimer`: the ticks in bed (`sleepCounter`), in the
    /// record of a guest or in place for the acting player. None for a
    /// stale or unavailable player.
    pub(super) fn player_sleep_timer(&self, player: PlayerRef) -> Option<u32> {
        Some(match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => self.sleep_timer,
            PlayerRead::Guest(guest) => guest.sleep_timer,
        })
    }
    /// Sets `Player.sleepCounter` to `ticks`, 0 to 109 (what `tick_sleep_timer`
    /// reaches), through the sleep writes' guard: false for a fake player,
    /// a guest in another level and a stale player.
    pub(super) fn player_set_sleep_timer(&mut self, player: PlayerRef, ticks: u32) -> bool {
        if ticks > super::MAX_SLEEP_TIMER || self.player_handle_read(player).is_none() {
            return false;
        }
        let Some(target) = self.native_entity_target(player.entity()) else {
            return false;
        };
        self.native_player_sleep_write(target, |game| {
            game.sleep_timer = ticks;
            true
        })
    }
    /// `ServerPlayer.isTextFilteringEnabled`: what the client's
    /// `ClientInformation` said, false for the player running the server and
    /// for an acting player with no connection. None for a stale or
    /// unavailable player.
    pub(crate) fn player_text_filtering(&self, player: PlayerRef) -> Option<bool> {
        if let Some(guest) = self.online_player_record(player) {
            return Some(guest.info.text_filtering);
        }
        (self.native_acting_player() == Some(player)).then_some(false)
    }
    pub(super) fn player_locale(&self, player: PlayerRef) -> Option<String> {
        Some(self.online_player_record(player)?.info.language.clone())
    }
    /// `ServerPlayer.getRespawnConfig`: the player's respawn point as the
    /// game keeps it (the guest's record, or the acting player's in place),
    /// `Some(None)` when they have none. None for a stale or unavailable
    /// player, or a dimension key the API can't name.
    pub(super) fn player_respawn_config(
        &self,
        player: PlayerRef,
    ) -> Option<Option<PlayerRespawnConfig>> {
        let saved = match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => self.respawn_config.map(|c| c.saved()),
            PlayerRead::Guest(guest) => guest.respawn_elsewhere.clone(),
        };
        let Some((dimension, [x, y, z], yaw, _pitch, forced)) = saved else {
            return Some(None);
        };
        Some(Some(PlayerRespawnConfig {
            position: GlobalPos::new(Identifier::parse(&dimension).ok()?, BlockPos::new(x, y, z)),
            yaw,
            forced,
        }))
    }
    /// `ServerPlayer.setRespawnPosition`, as `/spawnpoint` sets it (the
    /// same `set_respawn_point`): `config`, or none for None. False for a
    /// stale, unavailable or dead player, a dimension the game doesn't
    /// have, a yaw that isn't finite and a change a mod canceled.
    pub(super) fn player_set_respawn_config(
        &mut self,
        player: PlayerRef,
        config: Option<PlayerRespawnConfig>,
    ) -> bool {
        let stored = match config {
            Some(config) => {
                let dimension = config.position.dimension().to_string();
                if !config.yaw.is_finite() || !Dim::exists(&dimension) {
                    return false;
                }
                let at = config.position.pos();
                Some(RespawnConfig::wrapped(
                    Dim::from_id(&dimension),
                    [at.x, at.y, at.z],
                    config.yaw,
                    config.forced,
                ))
            }
            None => None,
        };
        let mut set = false;
        self.native_as_player_handle(player, |game| set = game.set_respawn_point(stored)) && set
    }
    /// Hides that player (a vanish) from the players below permission
    /// `level`, or shows them again (None): from the next tick those players
    /// lose them from the Tab list and the world (their client stops
    /// tracking the player, as it does a spectator), and don't read their
    /// joining or leaving; players of `level` or more still see them, and
    /// a player made an operator meanwhile sees them again. Kept by UUID, even
    /// after this handle disconnects (the player rejoins hidden), until a mod sets it again
    /// or the server stops. Works inside a player's hook too; false for a stale
    /// world epoch and on a client.
    pub(super) fn player_hide(&mut self, player: PlayerRef, level: Option<u8>) -> bool {
        if self.native_lifecycle.epoch() != Some(player.entity().epoch()) {
            return false;
        }
        let uuid = player.uuid();
        let Some(host) = &mut self.lan else {
            return false;
        };
        // Pull any cross-region node hide first so replacing it refreshes local sight too.
        let synced = host.hub.sync_shared_names();
        let had_node =
            host.hub.take_node_sight_dirty() | synced | host.hub.node_hidden.contains_key(&uuid);
        // Every hub of the server takes it (with regions on, the other regions at their next tick).
        // A level replaces any hide by a permission node (`player_hide_node`).
        host.hub.set_hidden(uuid, level);
        self.node_hidden.clone_from(&host.hub.node_hidden);
        if had_node {
            self.refresh_node_sight();
        }
        true
    }
    /// Shows `nickname` in place of that player's name in chat (their
    /// messages, `/me`, `/msg`) and in the Tab list; None shows their name
    /// again. Hovering the shown name gives the real one, which stays in the
    /// log, commands, selectors and the server's events. Kept until a mod
    /// sets it again or the server stops (also if they leave and come back).
    /// Plain text: the mod checks it (its words, its length,
    /// other players' names). False when the server list is unavailable,
    /// the handle is stale or the player isn't online.
    pub(super) fn player_set_nickname(
        &mut self,
        player: PlayerRef,
        nickname: Option<&str>,
    ) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let Some(host) = &mut self.lan else {
            return false;
        };
        if !host.hub.online_players().any(|g| g.uuid == uuid) && host.hub.far_player(uuid).is_none()
        {
            return false;
        }
        host.hub.set_nickname(uuid, nickname.map(str::to_owned));
        true
    }
}
