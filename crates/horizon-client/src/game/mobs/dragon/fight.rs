// `EnderDragonFight` persistence, arena players, crystal ticking, and kill handling.

impl Game<'_> {
    pub(super) fn fight_path(&self) -> std::path::PathBuf {
        horizon_client::save::dimension_dir(&self.world_root, "minecraft:the_end").join(FIGHT_FILE)
    }
    /// The saved fight, or `createDefault` with the gateways shuffled by the seed.
    pub(super) fn load_fight(&mut self) {
        if self.fight.loaded {
            return;
        }
        let tag = horizon_client::save::read_saved_dat(&self.fight_path());
        let data = tag.as_ref().and_then(|t| t.get("data"));
        let flag = |k: &str, default: bool| match data.and_then(|d| d.get(k)) {
            Some(Tag::Byte(v)) => *v != 0,
            _ => default,
        };
        let mut fight = Fight {
            loaded: true,
            needs_scan: flag("needs_state_scanning", true),
            killed: flag("dragon_killed", false),
            previously_killed: flag("previously_killed", false),
            gateways: match data.and_then(|d| d.get("gateways")) {
                Some(Tag::IntArray(v)) => v.clone(),
                Some(Tag::List(v)) => v
                    .iter()
                    .filter_map(|t| match t {
                        Tag::Int(i) => Some(*i),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            },
            respawn: match data.and_then(|d| d.get("respawn_stage")) {
                Some(Tag::String(name)) => {
                    Respawn::from_name(&name.to_string().unwrap_or_default()).map(|r| {
                        let time = match data.and_then(|d| d.get("respawn_time")) {
                            Some(Tag::Int(t)) => *t,
                            _ => 0,
                        };
                        (r, time)
                    })
                }
                _ => None,
            },
            respawn_crystals: respawn_crystals_from_nbt(data),
            exit_portal: match data.and_then(|d| d.get("exit_portal_location")) {
                Some(Tag::IntArray(v)) if v.len() == 3 => Some([v[0], v[1], v[2]]),
                _ => None,
            },
            dragon_uuid: match data.and_then(|d| d.get("dragon_uuid")) {
                Some(Tag::IntArray(v)) if v.len() == 4 => Some([v[0], v[1], v[2], v[3]]),
                _ => None,
            },
            // The first tick scans for players.
            player_scan: 21,
            ..Default::default()
        };
        if fight.gateways.is_empty() {
            // Util.shuffle(0..20, RandomSource.create(seed)).
            let mut gateways: Vec<i32> = (0..20).collect();
            let mut random = LegacyRandom::new(self.level.seed);
            for i in (2..=gateways.len()).rev() {
                let j = random.next_int_bound(i as i32).unwrap_or(0) as usize;
                gateways.swap(i - 1, j);
            }
            fight.gateways = gateways;
            fight.dirty = true;
        }
        // A world from before this fight existed: one with an active portal
        // already won it.
        if tag.is_none() && self.end_portal_active() {
            fight.killed = true;
            fight.previously_killed = true;
            fight.needs_scan = false;
        }
        if let Some(Tag::IntArray(v)) = data.and_then(|d| d.get("horizon_pending_gateways")) {
            self.end.pending_gateways = v
                .as_chunks::<3>()
                .0
                .iter()
                .map(|b| [b[0], b[1], b[2]])
                .collect();
        }
        self.fight = fight;
    }
    fn end_portal_active(&self) -> bool {
        (0..256).any(|y| {
            &*self.res.facts().get(self.world.block(0, y, 0)).name == "minecraft:bedrock"
                && (-3..=3).any(|d| {
                    &*self.res.facts().get(self.world.block(d, y, 0)).name == "minecraft:end_portal"
                })
        })
    }
    pub(super) fn save_fight(&mut self) {
        if !self.fight.loaded
            || !self.fight.dirty
            || self.fight.elsewhere
            || !self.region_write_allowed()
        {
            return;
        }
        // A crystal found where an older file put one is saved by its UUID.
        for i in 0..self.fight.respawn_crystals.len() {
            if let RespawnCrystal::At(p) = self.fight.respawn_crystals[i]
                && let Some(id) = self
                    .crystals
                    .iter()
                    .find(|c| c.position.distance_squared(p) < 0.01)
                    .map(|c| c.id)
            {
                self.fight.respawn_crystals[i] = RespawnCrystal::Uuid(self.uuid_for(id));
            }
        }
        let f = &self.fight;
        let b = |v: bool| Tag::Byte(i8::from(v));
        let mut data = vec![
            ("needs_state_scanning", b(f.needs_scan)),
            ("dragon_killed", b(f.killed)),
            ("previously_killed", b(f.previously_killed)),
            ("respawn_time", Tag::Int(f.respawn.map_or(0, |r| r.1))),
            ("gateways", Tag::IntArray(f.gateways.clone())),
        ];
        if let Some(p) = f.exit_portal {
            data.push(("exit_portal_location", Tag::IntArray(p.to_vec())));
        }
        if !self.end.pending_gateways.is_empty() {
            data.push((
                "horizon_pending_gateways",
                Tag::IntArray(
                    self.end
                        .pending_gateways
                        .iter()
                        .flat_map(|p| [p[0], p[1], p[2]])
                        .collect(),
                ),
            ));
        }
        if let Some(u) = f.dragon_uuid {
            data.push(("dragon_uuid", Tag::IntArray(u.to_vec())));
        }
        if let Some((stage, _)) = f.respawn {
            data.push(("respawn_stage", Tag::String(stage.name().into())));
        }
        data.extend(respawn_crystals_to_nbt(&f.respawn_crystals));
        let tag = Tag::compound([
            ("data", Tag::compound(data)),
            ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
        ]);
        let path = self.fight_path();
        let ok = if self.shares_level_data() {
            self.write_shared_fight(&path, tag)
        } else {
            self.region_write_allowed() && horizon_client::save::write_dat(&path, tag).is_ok()
        };
        if ok {
            self.fight.dirty = false;
        }
    }
    /// The island's centre chunks are lit (the arena is "loaded").
    fn arena_loaded(&self) -> bool {
        (-2..=1).all(|cz| (-2..=1).all(|cx| self.streaming.is_lit(cx, cz)))
    }
    /// A player's entity id: the acting player's body has it, another
    /// player's comes from the hub (0 when no such player is available).
    fn fight_entity(&self, who: FightWho) -> i32 {
        if who == self.acting_player() {
            return self.player.as_ref().map_or(0, |p| p.entity_id);
        }
        let host = self.lan.as_ref();
        match who {
            FightWho::Host => 0,
            FightWho::Guest(conn) => host
                .and_then(|h| h.hub.guest(conn))
                .map_or(0, |g| g.entity_id),
        }
    }
    /// The player acting now: the guest whose turn it is, else the host.
    pub(super) fn acting_player(&self) -> FightWho {
        self.lan_acting.map_or(FightWho::Host, FightWho::Guest)
    }
    /// The causing player shared by the crystal/deflected-fireball blast.
    pub(super) fn crystal_blast_player(&self) -> Option<super::commands::Target> {
        self.fight.blast_by.map(|who| match who {
            FightWho::Host => super::commands::Target::Player,
            FightWho::Guest(conn) => super::commands::Target::Guest(conn),
        })
    }
    /// Names the acting player behind the blast about to go off (a large
    /// fireball they shot), or no one, for the dragon's kill credit.
    pub(super) fn set_blast_by_player(&mut self, by_player: bool) {
        self.fight.blast_by = by_player.then(|| self.acting_player());
    }
    /// The players in the level the dragon sees (`level.players()`): the
    /// window's own, then every guest in the level.
    /// The window's own player, as a combat recording names them; nothing on a dedicated server.
    fn recorded_host(&self) -> (Option<u128>, Option<i32>) {
        let uuid = self
            .level
            .player_uuid
            .map(horizon_client::lan::playerdata::ints_uuid);
        let entity = uuid.and(self.player.as_ref()).map(|p| p.entity_id);
        (uuid, entity)
    }

    /// The living of [`Self::fight_players`] whose box meets `area`, in its order, without what
    /// it works out for each player (how visible each one's armor and effects leave it).
    pub(super) fn fight_players_in(&self, area: Aabb) -> Vec<FightWho> {
        let host = self.player.as_ref().filter(|p| {
            p.bounds().intersects(area)
                && !p.health.dead_or_dying()
                && !self.current_staff_vanished()
        });
        let guests = self.lan.iter().flat_map(|h| {
            h.hub.guests.iter().filter(move |g| {
                super::lan_mobs::guest_bounds(g).intersects(area)
                    && !g.dead
                    && h.hub.here(g)
                    && g.loaded
                    && !h.staff_vanished(g.uuid)
            })
        });
        host.map(|_| FightWho::Host)
            .into_iter()
            .chain(guests.map(|g| FightWho::Guest(g.conn)))
            .collect()
    }

    pub(super) fn fight_players(&self) -> Vec<FightPlayer> {
        let mut out = Vec::new();
        if let Some(p) = self.player.as_ref()
            && !self.current_staff_vanished()
        {
            out.push(FightPlayer {
                who: FightWho::Host,
                position: p.position,
                bounds: p.bounds(),
                alive: !p.health.dead_or_dying(),
                creative: self.creative,
                spectator: self.spectator(),
                visibility: self.dragon_visibility(
                    horizon_client::lan::playerdata::ints_uuid(self.acting_uuid()),
                    visibility_percent(
                        self.keys.held(horizon_client::actions::Action::Sneak),
                        self.potions.effects.get("invisibility").is_some(),
                        armor_cover(&self.armor),
                        &horizon_client::mobs::visibility::player_worn(
                            self.items(),
                            self.inventory.get(self.selected).and_then(Option::as_ref),
                            self.offhand.as_ref(),
                            &self.armor,
                            &self.equipment,
                        ),
                    ),
                ),
            });
        }
        if let Some(h) = self.lan.as_ref() {
            for g in h
                .hub
                .guests
                .iter()
                .filter(|g| h.hub.here(g) && g.loaded && !h.staff_vanished(g.uuid))
            {
                let [x, y, z] = g.position;
                out.push(FightPlayer {
                    who: FightWho::Guest(g.conn),
                    position: Vec3::new(x, y, z),
                    bounds: super::lan_mobs::guest_bounds(g),
                    alive: !g.dead,
                    creative: g.creative(),
                    spectator: g.spectator(),
                    visibility: self.dragon_visibility(
                        g.uuid,
                        visibility_percent(
                            g.sneaking,
                            g.effects.get("invisibility").is_some(),
                            armor_cover(&g.armor),
                            &horizon_client::mobs::visibility::player_worn(
                                self.items(),
                                g.inventory.get(g.selected).and_then(Option::as_ref),
                                g.offhand.as_ref(),
                                &g.armor,
                                &g.equipment,
                            ),
                        ),
                    ),
                });
            }
        }
        out
    }
    /// The end of `LivingEntity.getVisibilityPercent(level, dragon)` for the
    /// player `uuid`: a mod's `living_visibility` scales it, then it clamps to
    /// 0..=10 as vanilla's does.
    fn dragon_visibility(&self, uuid: u128, visibility: f64) -> f64 {
        let scaled = match (self.dragon.as_ref(), self.player(uuid)) {
            (Some(d), Some(player)) => {
                self.scaled_visibility(|_| player.entity(), d.id, visibility)
            }
            _ => visibility,
        };
        scaled.clamp(0.0, 10.0)
    }
    /// Run `f` as the fight's player `who` (a guest's turn, its knockback
    /// sent to its client).
    pub(super) fn as_fight_player(&mut self, who: FightWho, f: impl FnOnce(&mut Self)) {
        match who {
            FightWho::Host => f(self),
            FightWho::Guest(conn) => {
                self.guest_hit_by(conn, f);
            }
        }
    }
    /// `EnderDragonFight.validPlayer`: the players alive within 192 blocks of
    /// (0, 128, 0), the host and the guests in the level alike.
    fn fight_has_players(&self) -> bool {
        let near =
            |p: [f64; 3]| p[0].powi(2) + (p[1] - 128.0).powi(2) + p[2].powi(2) <= 192.0 * 192.0;
        let host = self.player.as_ref().is_some_and(|p| {
            !self.current_staff_vanished()
                && !p.health.dead_or_dying()
                && near([p.position.x, p.position.y, p.position.z])
        });
        host || self.lan.as_ref().is_some_and(|h| {
            // A view-only guest must not hold the arena's independent DRAGON ticket.
            h.hub.guests.iter().any(|g| {
                h.hub.here(g)
                    && g.loaded
                    && !g.dead
                    && near(g.position)
                    && !h.staff_vanished(g.uuid)
            })
        })
    }
    /// `EnderDragonFight.tick` and the fight's entities, while the End is
    /// ticked (in place for its player, or on a server with players in it).
    pub(super) fn tick_fight(&mut self) {
        // A dragon outside the End (`/summon`) has no fight: `ServerLevel.getDragonFight` is
        // null there, but `EnderDragon.aiStep` still flies it.
        if !self.dimension_type().has_ender_dragon_fight {
            self.each_dragon(None, |game, _| game.tick_dragon());
            return;
        }
        // Another game holds the End's fight (regions on): the region that owns the island ticks it.
        // Only the fight's own dragon goes with it.
        if self.fight.elsewhere {
            self.each_dragon(None, |game, _| game.tick_dragon());
            return;
        }
        self.load_fight();
        let mut canceled = false;
        if mod_api::__private::listened(mod_api::HookId::DragonFightTick)
            && let Some(level) = self.native_level_here()
        {
            self.native_dragon_fight_tick(level, &mut canceled);
        }
        if !canceled {
            // updatePlayers, every 20 ticks.
            self.fight.player_scan += 1;
            if self.fight.player_scan >= 20 {
                self.fight.player_scan = 0;
                self.fight.players = self.fight_has_players();
            }
            if !self.arena_loaded() {
                // The fight waits for its arena; a dragon that is not its own does not.
                let own = self.fight_dragon_id();
                self.each_dragon(own, |game, _| game.tick_dragon());
                return;
            }
            // The spikes' crystals are not placed here: `EndSpikeFeature.placeSpike`
            // adds them once, as fresh entities of the generating chunk, so a
            // destroyed one stays destroyed.
            if self.fight.players {
                if self.fight.needs_scan {
                    self.scan_state();
                    self.fight.needs_scan = false;
                    self.fight.dirty = true;
                }
                if self.fight.respawn.is_some() {
                    self.tick_respawn();
                }
                if !self.fight.killed {
                    // Without a dragon of its own, or 1200 ticks after it last
                    // ticked, the fight takes the End's dragon or makes one
                    // (`findOrCreateDragon`).
                    let look = match self.fight.dragon_uuid {
                        None => true,
                        Some(_) => {
                            self.fight.dragon_unseen += 1;
                            self.fight.dragon_unseen >= 1200
                        }
                    };
                    if look {
                        self.find_or_create_dragon();
                        self.fight.dragon_unseen = 0;
                    }
                    self.fight.crystal_scan += 1;
                    if self.fight.crystal_scan >= 100 {
                        self.count_crystals();
                    }
                }
            }
        }
        self.assign_dragon_and_crystal_ids();
        // updateDragon runs when the fight dragon ticks or dies, but not with NoAI.
        let ticks = self
            .fight_dragon_id()
            .and_then(|id| self.dragon.get(id))
            .is_some_and(|d| !d.alive() || !d.no_ai);
        if ticks {
            self.fight.dragon_unseen = 0;
        }
        self.each_dragon(None, |game, _| game.tick_dragon());
    }

    pub(super) fn assign_dragon_and_crystal_ids(&mut self) {
        // EnderDragon's constructor takes its id and its parts' from the
        // entity counter (a dragon loaded from the save gets them here too).
        let pending: Vec<_> = self
            .dragon
            .iter()
            .filter(|d| d.id == 0)
            .map(|d| d.join)
            .collect();
        for join in pending {
            let id = self.next_entity + 1;
            self.next_entity += 9;
            if let Some(d) = self.dragon.get_mut_join(join) {
                d.id = id;
            }
            self.dragon.id_assigned();
        }
        // The spikes' crystals too (EndCrystal's constructor): an id whether
        // or not a client has tracked them yet, to be aimed at by it.
        self.assign_resident_crystal_ids();
    }
    /// `updateCrystalCount`: crystals on the spike tops.
    fn count_crystals(&mut self) {
        self.fight.crystal_scan = 0;
        let spikes = horizon_world::worldgen::end_spike::spikes_for_seed(self.level.seed);
        self.fight.alive_crystals = self
            .crystals
            .iter()
            .filter(|c| {
                spikes.iter().any(|s| {
                    (c.position.x - f64::from(s.center_x) - 0.5).abs() <= f64::from(s.radius)
                        && (c.position.z - f64::from(s.center_z) - 0.5).abs() <= f64::from(s.radius)
                        && c.position.y >= f64::from(s.height)
                })
            })
            .count() as i32;
    }
    /// `EndCrystal.tick` in every dimension: the time (the spin and bob),
    /// the portal it stands in, and fire at its block where there is a dragon
    /// fight (the End).
    pub(super) fn tick_crystals(&mut self) {
        let fire = (self.dimension_type().has_ender_dragon_fight)
            .then(|| self.pack.assets.registry.default_state("minecraft:fire"))
            .flatten();
        let ticking = self.entity_ticking_area();
        let mut leaving = Vec::new();
        // A blast in the pass may take other crystals, so each is found again by its id.
        let ids: Vec<u32> = self.crystals.iter().map(|c| c.id).collect();
        for (at, id) in ids.into_iter().enumerate() {
            let Some(i) = (0..self.crystals.len().min(at + 1))
                .rev()
                .find(|&i| self.crystals[i].id == id)
            else {
                continue;
            };
            // The spin and bob are the client's `time`: `ClientLevel.tickEntities`
            // ticks every crystal in a chunk it has loaded.
            self.crystals[i].time += 1;
            // ServerLevel.tick: the server ticks one only in an entity-ticking chunk.
            let at = self.crystals[i].position;
            if !ticking(at.x.floor() as i32, at.z.floor() as i32) {
                continue;
            }
            if self.crystal_block_effects(i) {
                let entry = self.crystal_portal(i);
                leaving.extend(entry.map(|entry| (id, entry)));
            }
            let b = at.components().map(jmath::floor_i32);
            if let Some(fire) = fire
                && self.res.facts().is_air(self.world.block(b[0], b[1], b[2]))
                && self.world.loaded(b[0], b[2])
            {
                let _ = self.level_set(b, fire);
            }
        }
        for (id, entry) in leaving {
            self.leave_through_portal(id, entry);
        }
    }
    /// `EndCrystal.hurtServer`: remove it, blast only for non-explosion damage,
    /// then notify the dragon fight even when no blast was created.
    fn destroy_crystal(&mut self, index: usize, by: Option<FightWho>, damage: CrystalDamage) {
        if index >= self.crystals.len() || self.crystals[index].invulnerable {
            return;
        }
        let c = self.crystals.remove(index);
        if self.lan.as_ref().is_some_and(|h| h.hub.recorder_active()) {
            let cpos = c.position.components();
            let focus = cpos.map(jmath::floor_i32);
            let actor_conn = match by {
                Some(FightWho::Guest(conn)) => Some(conn),
                _ => None,
            };
            let (host_uuid, host_entity) = self.recorded_host();
            if let Some(host) = self.lan.as_mut() {
                let (actor_uuid, actor_entity, actor_part) = actor_conn
                    .and_then(|conn| host.hub.guest(conn))
                    .map(|g| {
                        (
                            Some(g.uuid),
                            Some(g.entity_id),
                            Some(horizon_client::lan::prediction::window::Participant {
                                uuid: g.uuid,
                                name: g.name.clone(),
                                entity_id: g.entity_id,
                            }),
                        )
                    })
                    .unwrap_or((None, None, None));
                let (actor_uuid, actor_entity) = if by == Some(FightWho::Host) {
                    (host_uuid, host_entity)
                } else {
                    (actor_uuid, actor_entity)
                };
                let dim = host.hub.config.dimension.clone();
                let targets: Vec<u32> = host
                    .hub
                    .guests
                    .iter()
                    .filter(|g| {
                        Some(g.conn) == actor_conn
                            || (g.placed && !g.spectator() && g.dimension == dim && {
                                let dx = g.position[0] - cpos[0];
                                let dy = g.position[1] - cpos[1];
                                let dz = g.position[2] - cpos[2];
                                dx * dx + dy * dy + dz * dz <= 24.0 * 24.0
                            })
                    })
                    .map(|g| g.conn)
                    .collect();
                for conn in targets {
                    let other = if Some(conn) == actor_conn {
                        None
                    } else {
                        actor_part.clone()
                    };
                    host.hub.record_combat_event(
                        conn,
                        horizon_client::lan::prediction::window::CombatEventKind::CrystalDetonate {
                            crystal_id: c.id,
                            pos: cpos,
                            direct_blast: damage == CrystalDamage::Direct,
                            actor_uuid,
                            actor_entity,
                        },
                        Some(focus),
                        other,
                    );
                }
            }
        }
        let has_fight = self.dimension_type().has_ender_dragon_fight;
        // Read before the blast, which can take other respawn crystals.
        let respawn_crystal =
            has_fight && self.fight.respawn.is_some() && self.is_respawn_crystal(&c);
        if damage == CrystalDamage::Direct {
            let at = [c.position.x, c.position.y, c.position.z];
            // The blast's damage source carries the player, so the dragon
            // remembers them before the blast can kill it.
            self.fight.blast_by = by;
            // EndCrystal.hurtServer: ExplosionInteraction.BLOCK.
            let interaction =
                self.destroy_type(horizon_client::gamerules::vanilla::BLOCK_EXPLOSION_DROP_DECAY);
            // EndCrystal is 2 by 2 blocks: its box decides `isInWater`.
            let (x, y, z) = (c.position.x, c.position.y, c.position.z);
            self.combat.explosion_in_water = self.bounds_in_water(Aabb::new(
                Vec3::new(x - 1.0, y, z - 1.0),
                Vec3::new(x + 1.0, y + 2.0, z + 1.0),
            ));
            self.combat.explosion_direct = Some(c.id);
            // `EndCrystal.hurtServer`: the blast's damage source is
            // `explosion(this, source.getEntity())`, so the player who
            // destroyed the crystal carries its blast.
            let cause = by.and_then(|who| match who {
                FightWho::Host => Some(super::explosion::ExplosionCause {
                    entity: (self.own_entity_id() as u32, self.player_display_text()),
                    player: true,
                    guest: None,
                    species: None,
                }),
                FightWho::Guest(conn) => self.player_attacker(Some(conn)).map(|entity| {
                    super::explosion::ExplosionCause {
                        entity,
                        player: true,
                        guest: Some(conn),
                        species: None,
                    }
                }),
            });
            // `level.explode(this, ...)`: the crystal is the blast's source.
            let _ = self.server_explode_from_cause(
                at,
                6.0,
                interaction,
                false,
                super::explosion::ExplosionSource::default()
                    .with_entity(c.id, "minecraft:end_crystal"),
                cause.map(Some),
            );
            self.combat.explosion_direct = None;
            self.combat.explosion_in_water = false;
            self.fight.blast_by = None;
        }
        if has_fight {
            self.crystal_destroyed(&c, by, respawn_crystal);
        }
    }
    /// `EndCrystal.onDestroyedBy`: also called before removal by EndCrystal.kill.
    fn crystal_destroyed(&mut self, c: &Crystal, by: Option<FightWho>, respawn_crystal: bool) {
        if !self.dimension_type().has_ender_dragon_fight {
            return;
        }
        if respawn_crystal {
            self.abort_respawn();
            self.fire_end_crystal_destroyed_hook(c, true);
            return;
        }
        // EnderDragonFight.onCrystalDestroyed.
        self.count_crystals();
        // EnderDragon.onCrystalDestroyed: the player behind the damage, else
        // the one nearest the crystal's block (`CRYSTAL_DESTROY_TARGETING`).
        // Its search has no targeter, so `TargetingConditions.test` skips the
        // range and refuses everyone on Peaceful.
        let player = by.or_else(|| {
            if self.ui.difficulty == 0 {
                return None;
            }
            let p = c.position;
            let at = Vec3::new(p.x.floor(), p.y.floor(), p.z.floor());
            nearest_enemy(&self.fight_players(), at, None, |_| true).map(|p| p.who)
        });
        if let Some(dragon_id) = self.fight_dragon_id() {
            self.with_dragon(dragon_id, |game| {
                let healing = game
                    .dragon
                    .as_ref()
                    .is_some_and(|d| d.nearest_crystal == Some(c.join));
                if healing {
                    // EnderDragon.onCrystalDestroyed calls hurt(head, ...) directly.
                    // A pack can remove this explosion from #no_knockback.
                    let kind = DamageKind::Explosion;
                    let source = HurtSource {
                        direct: c.id as i32,
                        position: Some(c.position.components()),
                        ..hurt_source(kind, player.map(|who| game.fight_entity(who)), None)
                    };
                    game.hurt_dragon_part_at(
                        0,
                        10.0,
                        player,
                        kind,
                        DragonHitOrigin {
                            source,
                            from: Some(c.position),
                            through_part: false,
                        },
                    );
                }
                let target =
                    player.and_then(|who| game.fight_players().into_iter().find(|p| p.who == who));
                if let Some(d) = game.dragon.as_mut() {
                    if healing {
                        d.nearest_crystal = None;
                    }
                    d.strafe_after_crystal(target.as_ref());
                }
            });
        }
        self.fire_end_crystal_destroyed_hook(c, false);
    }
    fn fire_end_crystal_destroyed_hook(&mut self, c: &Crystal, respawn_crystal: bool) {
        if !mod_api::__private::listened(mod_api::HookId::EndCrystalDestroyed) {
            return;
        }
        let Some(level) = self.native_level_here() else {
            return;
        };
        let pos = [c.position.x, c.position.y, c.position.z];
        self.native_end_crystal_destroyed(level, pos, respawn_crystal);
    }
    fn fire_dragon_respawn_stage_hook(&mut self, stage: mod_api::DragonRespawnStage) {
        if !mod_api::__private::listened(mod_api::HookId::DragonRespawnStage) {
            return;
        }
        let Some(level) = self.native_level_here() else {
            return;
        };
        self.native_dragon_respawn_stage(level, stage);
    }
    /// `EnderDragonFight.setDragonKilled`.
    fn dragon_killed(&mut self) {
        match self.activate_exit_portal() {
            Err(error) => log::error!("End fight: exit portal activation failed: {error}"),
            Ok(()) if !self.end_portal_active() => {
                log::error!(
                    "End fight: fountain inactive after placement at {:?}",
                    self.fight.exit_portal
                );
            }
            Ok(()) => log::info!(
                "End fight: exit portal active at {:?}",
                self.fight.exit_portal
            ),
        }
        if let Some(g) = self.fight.gateways.pop() {
            let a = 2.0 * (-std::f64::consts::PI + std::f64::consts::PI / 20.0 * f64::from(g));
            let pos = [
                (96.0 * jmath::cos(a)).floor() as i32,
                75,
                (96.0 * jmath::sin(a)).floor() as i32,
            ];
            self.level_event_at(3000, pos, 0);
            let _ = self.place_gateway_at(pos);
        }
        if let Some(egg) = self
            .pack
            .assets
            .registry
            .default_state("minecraft:dragon_egg")
        {
            // `getHeightmapPos(MOTION_BLOCKING, getPodiumLocation(origin))`: one above the
            // column's top block in `blocks_motion_in_heightmap` or holding a fluid.
            let pos =
                self.with_level(|b, level, _| b.motion_blocking_top(level, BlockPos::new(0, 0, 0)));
            let y = pos.y;
            let won_before = self.fight.previously_killed;
            let allowed = self.with_level(|_, level, _| {
                // Vanilla's egg, on the first win only, which `dragon_egg_form` may cancel;
                // then `dragon_fight_won`, asked on every win, may place one or leave it.
                let mut forms = !won_before;
                if level.native_authoritative {
                    if forms {
                        let mut cancel = false;
                        level.native_dragon_egg_form(level.dimension, pos, &mut cancel);
                        forms = !cancel;
                    }
                    let mut egg = None;
                    level.native_dragon_fight_won(
                        level.dimension,
                        pos,
                        won_before,
                        forms,
                        &mut egg,
                    );
                    forms = egg.unwrap_or(forms);
                }
                forms
            });
            if allowed {
                let _ = self.level_set([0, y, 0], egg);
            }
        }
        self.fight.previously_killed = true;
        self.fight.killed = true;
        self.fight.dirty = true;
        self.save_fight();
    }
}
