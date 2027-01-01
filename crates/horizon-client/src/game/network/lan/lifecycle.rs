// LAN host lifecycle: open/close/disconnect, control/status, and world spawn.

pub const HELP: &[&str] = &[
    "lan open [PORT] [commands] [force]  open the world to the network (PORT 0 picks one)",
    "lan close                      stop hosting",
    "lan status                     the hosting state and the guests",
];

impl Game<'_> {
    /// The level's default point, independently of the acting player's bed or spawnpoint.
    pub(super) fn world_spawn_position(&self) -> [f64; 3] {
        Self::spawn_centre(self.border_adjusted_world_spawn().unwrap_or([0, 80, 0]))
    }

    /// The world spawn as `level.dat` stores it, outside the border included.
    pub(super) fn raw_world_spawn_position(&self) -> [f64; 3] {
        Self::spawn_centre(self.level.world_spawn.unwrap_or([0, 80, 0]))
    }

    /// `Vec3.atBottomCenterOf` of a spawn block.
    fn spawn_centre([x, y, z]: [i32; 3]) -> [f64; 3] {
        [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]
    }

    /// `horizon-ctl lan ...`.
    pub(super) fn lan_control(&mut self, words: &[&str]) -> Result<Option<serde_json::Value>> {
        use serde_json::json;
        if words[0] != "lan" {
            return Ok(None);
        }
        if let Some(server) = &self.integrated
            && words.get(1) == Some(&"status")
        {
            // The hub is the server thread's.
            let status = server
                .call(|g| g.lan_status())
                .ok_or(super::integrated::NO_ANSWER)?;
            return Ok(Some(status));
        }
        match words.get(1).copied() {
            Some("open") => {
                if self.title.is_some() {
                    return Err("open a world first".into());
                }
                let mut settings = control::open_settings(&words[2..])?;
                if settings.port == 0 {
                    settings.port = lan::available_port();
                }
                self.lan_open(settings)?;
                Ok(Some(json!({ "ok": true, "port": self.lan_port() })))
            }
            Some("close") => {
                self.lan_close(true);
                Ok(Some(json!({ "ok": true })))
            }
            Some("status") => Ok(Some(self.lan_status())),
            _ => Err("lan open|close|status|op".into()),
        }
    }

    /// `horizon-ctl lan status`.
    fn lan_status(&self) -> serde_json::Value {
        use serde_json::json;
        match &self.lan {
            Some(h) if !self.serving() || self.published_port().is_some() => json!({
                "open": true,
                // The owner's profile name.
                "host": self.options.player_name(),
                "port": h.settings.port,
                "guest_commands": h.hub.config.guest_commands,
                "force_game_mode": h.hub.config.force_game_mode,
                // The server's own world: its finished chunks and how many it
                // has generated or loaded so far.
                "world": {
                    "chunks": self.world.chunks.len(),
                    "generated": self.streaming.generated_total,
                },
                "guests": h.hub.guests.iter().map(|g| json!({
                    "name": g.name,
                    "position": g.position,
                    "placed": g.placed,
                    "loaded": g.loaded,
                    "game_mode": g.game_mode,
                    // ItemCooldowns: the ticks the shield an axe disabled stays down.
                    "shield_cooldown": h.play.get(&g.conn).map_or(0, |p| p.shield_cooldown),
                    // The item the server has this guest using: its slot and ticks.
                    "using": h.play.get(&g.conn).and_then(|p| p.using())
                        .map(|(slot, ticks)| json!({ "slot": slot, "ticks": ticks })),
                    "sneaking": g.sneaking,
                    // The server's Elytra glide (shared flag 7).
                    "fall_flying": g.fall_flying,
                    "sleeping": g.bed,
                    "health": g.health,
                    // The server's body: its air supply and golden hearts.
                    "air": g.motion.as_ref().map(|m| m.air),
                    "absorption": g.motion.as_ref().map(|m| m.health.absorption()),
                    // FoodData: food level, saturation and exhaustion.
                    "food": [
                        f64::from(g.food),
                        f64::from(g.saturation),
                        g.motion.as_ref().map_or(0.0, |m| f64::from(m.health.food.exhaustion)),
                    ],
                    "chunks": g.sent_chunks.len(),
                    "tracked": g.tracker.len(),
                })).collect::<Vec<_>>(),
            }),
            _ => json!({ "open": false }),
        }
    }

    pub(super) fn lan_open(&mut self, settings: LanSettings) -> Result<()> {
        let port = if let Some(server) = &self.integrated {
            // ShareToLanScreen: IntegratedServer.publishServer.
            server
                .call(move |g| g.publish(settings))
                .ok_or(super::integrated::NO_ANSWER)??
        } else if self.serving() {
            return self.publish(settings).map(drop).map_err(Into::into);
        } else {
            return Err("no world of this game to open".into());
        };
        self.system_message(publish_message::lan_started(i32::from(port)));
        Ok(())
    }
    pub(super) fn start_lan_hub(
        &mut self,
        settings: LanSettings,
        net: NetConfig,
        config: HubConfig,
    ) -> Result<()> {
        let mut sync = sync::sync_data(
            &self.options.resources,
            &self.res.core.item_data,
            &self.pack_files(),
        )?;
        let features = if self.level.enabled_features.is_empty() {
            vec!["minecraft:vanilla".to_owned()]
        } else {
            self.level.enabled_features.to_vec()
        };
        // A world whose packs change biomes sends its own biome registry.
        let packed = self.world_biomes.clone().filter(|b| b.has_packs());
        if packed.is_some()
            || sync.features.iter().any(|f| !features.contains(f))
            || features.iter().any(|f| !sync.features.contains(f))
        {
            // The shared resource preload has vanilla flags and vanilla biomes.
            // Feature flags and biomes belong to this world, not to the cached
            // resources or the next world opened.
            let mut world_sync = SyncData::load_over(
                &self.options.resources,
                &self.pack_files(),
                packed.as_deref(),
                &sync,
                self.res.item_defaults(),
                sync::server_sources(
                    &self.options.resources,
                    &self.res.core.item_data,
                    &self.pack_files(),
                )?
                .as_ref(),
            )?;
            world_sync.features = features;
            sync = Arc::new(world_sync);
        }
        self.sync_dialog_ids(&sync);
        // The table the world plays with (`world_biomes!`): a world with
        // biome data packs sends their ids past the built-in list, as the
        // encoder's `SectionCoder` expects.
        let biome_names: Vec<String> = world_biomes!(self)
            .list
            .iter()
            .map(|b| b.name.clone())
            .collect();
        let registry: Vec<String> = sync
            .dynamic
            .registries
            .get(BIOME_REGISTRY)
            .map(|v| v.iter().map(|(n, _)| n.clone()).collect())
            .unwrap_or_default();
        let mut encoder = ChunkEncoder::with_signs(
            self.res.facts().states.iter().map(|s| {
                (
                    s.name.clone(),
                    s.fluid_level > 0 || s.waterlogged,
                    s.sign_form(),
                )
            }),
            &sync.builtin,
            &biome_names,
            &registry,
        );
        encoder.blocks = Some(self.pack.assets.registry.clone());
        encoder.tables = Some(
            self.save
                .tables
                .get_or_init(|| Arc::new(horizon_client::save::SaveTables::new(&self.pack.assets)))
                .clone(),
        );
        self.lan_update_tag_sources(&mut encoder);
        let far = (net.lod_distance > 0)
            .then(|| horizon_client::lod_net::Service::new(net.lod_distance, biome_names.clone()));
        let lan = Lan::start_far(sync.clone(), net, far.as_ref().map(|f| f.front()))?;
        lan.shared.chunk_refs.open(&self.save.root);
        let mut hub = Hub::new(lan, sync, encoder, config, self.loop_context.clone());
        self.bind_guest_residency(&mut hub);
        self.passages.record_on(&mut hub);
        hub.rule_registry = self.level.rule_registry.clone();
        hub.sync_attachments = !mod_api::__private::mods().is_empty()
            || !mod_api::__private::general_entity_type_declarations().is_empty();
        hub.flat_world = self.world_flat;
        hub.debug_world = self.world_debug;
        let port = hub.lan.port;
        self.world.block_log = Some(Vec::new());
        self.world.light_log = Some(Default::default());
        self.lan = Some(LanHost {
            region_fakes: Vec::new(),
            placing: None,
            players_told_left: false,
            braked: std::time::Instant::now(),
            hub,
            settings: LanSettings { port, ..settings },
            play: Default::default(),
            menus: Default::default(),
            broken: Vec::new(),
            mob_state: HashMap::new(),
            poses: HashMap::new(),
            mob_players: Default::default(),
            owner: None,
            waypoints: Default::default(),
            waypoint_dead: Default::default(),
            silent_mob_revisions: Default::default(),
            border_sent: None,
            commands: Vec::new(),
            deferred_commands: Vec::new(),
            events: Default::default(),
            quiet: std::collections::VecDeque::new(),
            far,
            native_commands_sent: None,
            sleep_ignored: Default::default(),
            states: Default::default(),
            states_next_entity: None,
            states_prev_next_entity: None,
            joined_early: Default::default(),
            idle_states: Default::default(),
            ender_pearls: Vec::new(),
        });
        self.sync_hub_clocks();
        self.audio.capture = Some(Vec::new());
        Ok(())
    }

    /// IntegratedServer.unpublishServer: the guests are sent away.
    pub(super) fn lan_close(&mut self, announce: bool) {
        if self.integrated.is_some() || self.serving() {
            let closed = match &self.integrated {
                Some(server) => server.call(|g| g.unpublish()).unwrap_or(false),
                None => self.unpublish(),
            };
            if closed {
                self.friends_lan_closed();
            }
            if closed && announce && self.integrated.is_some() {
                self.system_message(Text::translate(
                    "menu.multiplayerOptions.publish.stopped",
                    &[],
                ));
            }
            return;
        }
        self.friends_lan_closed();
        self.native_players_leaving();
        if self.lan.is_none() {
            return;
        }
        self.award_leave_game_to_all();
        self.save_leaving_guests();
        self.lan_disconnect(announce);
    }

    /// The transport close, separate from player callbacks and saves so that
    /// server shutdown can still disconnect after one of those unwinds.
    pub(super) fn lan_disconnect(&mut self, announce: bool) {
        let Some(mut host) = self.lan.take() else {
            return;
        };
        host.hub.drain_provenance_alerts();
        host.hub.disconnect_all();
        // The disconnect packets reach the sockets before the stop goes on. A
        // connection tells the hub it left before its thread goes on to the next
        // one, so what the threads hand over is read and dropped meanwhile.
        let until = std::time::Instant::now() + std::time::Duration::from_millis(100);
        loop {
            drop(host.hub.lan.poll());
            let sent =
                horizon_client::lan::wait_for_disconnects(std::time::Duration::from_millis(1));
            if sent || std::time::Instant::now() >= until {
                break;
            }
        }
        self.world.block_log = None;
        self.world.light_log = None;
        self.audio.capture = None;
        self.bound_sounds.clear();
        self.level_outbox.events.clear();
        self.hub_outbox.songs.clear();
        self.level_outbox.critical_hits.clear();
        self.hub_outbox.cushion_breaks.clear();
        self.streaming.extra.clear();
        if announce {
            self.system_message(Text::translate(
                "menu.multiplayerOptions.publish.stopped",
                &[],
            ));
        }
    }
}
