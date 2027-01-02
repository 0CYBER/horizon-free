//! Terrain tiers, chunk tickets, piston sync, level-event dispatch, and block-effect menus.

use super::*;

impl Game<'_> {
    /// `DistanceManager`'s tickets of the level in place, from every player in
    /// it (the local player, LAN guests, a server's players; a spectator the
    /// rule skips holds none), its forced chunks and its portal tickets. A game
    /// with neither a server nor a player (the headless fixtures) ticks
    /// everywhere.
    /// A server's terrain in two tiers (terrain_tiers.rs): the columns of its level
    /// that simulation can't reach (no chunk within one of them is `FULL` or better on the
    /// simulation track) pack their block words, a few a tick, and unpack when it can again.
    /// `HORIZON_TERRAIN_TIERS=0` keeps every column as it is.
    pub(super) fn tier_terrain(&mut self) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let flags = self
            .serving
            .as_ref()
            .map(integrated::Serving::debug_flags)
            .or_else(|| self.serving_flags.clone());
        let integrated = flags.is_some();
        if !(integrated || self.is_dedicated_server() || self.regions.worker)
            || !*ON.get_or_init(|| std::env::var("HORIZON_TERRAIN_TIERS").as_deref() != Ok("0"))
        {
            return;
        }
        let levels = self.tickets.levels();
        let reach = |x: i32, z: i32| {
            (-1..=1).any(|dz| {
                (-1..=1).any(|dx| {
                    levels.simulation_level(x.saturating_add(dx), z.saturating_add(dz))
                        <= horizon_client::ticket_levels::FULL
                })
            })
        };
        // Splitscreen's players are several windows and a swap reaches one: the sections
        // they hold are left as they are.
        let windows = self.lan.as_ref().map_or(0, |host| {
            host.hub
                .guests
                .iter()
                .filter(|g| g.address == horizon_client::lan::conn::MEMORY_ADDRESS && !g.is_fake())
                .count()
        });
        let split_players = flags
            .as_ref()
            .is_some_and(|flags| flags.has_split_players());
        let swaps = (integrated && windows <= 1 && !split_players)
            .then(|| &*horizon_client::lan::handoff::SWAPS);
        self.terrain_tiers
            .tick(self.ticks, &mut self.world.chunks, reach, swaps);
    }
    pub(super) fn update_chunk_tickets(&mut self) {
        let rule = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPECTATORS_GENERATE_CHUNKS);
        let view_distance = self.settings.render_distance.clamp(2, 32);
        let mut viewed = self.viewed_tickets();
        let mut players = Vec::new();
        // Even a skipped spectator must keep the headless tick-everywhere fallback off.
        let mut any_player = self.player.is_some();
        if let Some(host) = &mut self.lan {
            // A region can inherit a guest before its first network visibility sync.
            host.hub.sync_shared_names();
            for guest in host
                .hub
                .guests
                .iter()
                .filter(|g| host.hub.here(g) && !g.is_fake())
            {
                any_player = true;
                // A mod's view centre supplements the player's own ticket.
                let centers = std::iter::once(guest.ticket_chunk()).chain(guest.view_center);
                if host.staff_vanished(guest.uuid) {
                    viewed.extend(centers.map(|center| {
                        horizon_client::ticket_levels::ViewedTicket {
                            center,
                            radius: view_distance + 1,
                            ticking: false,
                        }
                    }));
                } else if game_mode::loads_chunks(rule, guest.spectator()) {
                    players.extend(centers);
                }
            }
            for bot in host.fake_chunk_loaders(&host.hub.config.dimension, rule) {
                any_player = true;
                players.push(bot.at);
            }
        }
        if let Some(p) = &self.player
            && !self.acting_view_only()
            && game_mode::loads_chunks(rule, self.spectator())
        {
            players.push((
                (p.position.x.floor() as i32) >> 4,
                (p.position.z.floor() as i32) >> 4,
            ));
        }
        let sources = (!self.options.execution_role.is_client() || any_player).then(|| {
            let mut forced = Vec::with_capacity(self.streaming.forced.len());
            let mut compact = Vec::with_capacity(self.streaming.compact_forced.len());
            for &c in &self.streaming.forced {
                if let Some(&cf) = self.streaming.compact_forced.get(&c) {
                    if cf.also_vanilla {
                        forced.push(c);
                    }
                    if cf.compact_1x1 {
                        compact.push(horizon_client::ticket_levels::CompactTicket {
                            center: c,
                            radius: 0,
                        });
                    }
                    if cf.compact_3x3 {
                        compact.push(horizon_client::ticket_levels::CompactTicket {
                            center: c,
                            radius: 1,
                        });
                    }
                } else {
                    forced.push(c);
                }
            }
            horizon_client::ticket_levels::Sources {
                players,
                forced,
                compact,
                // Filled from the `PORTAL` tickets by `update`.
                portal: Vec::new(),
                // EnderDragonFight.tick: while a player watches the fight, the arena holds a
                // `DRAGON` ticket of radius 9 at (0, 0), so its island ticks out to 7 chunks
                // whatever the watcher's simulation distance. The fight is where the type has one.
                dragon: (self.dimension_type().has_ender_dragon_fight
                    && self.fight.arena_watched())
                .then_some((0, 0)),
                viewed,
                view_distance,
                // As written: DistanceManager.getPlayerTicketLevel floors the level, not the
                // distance (the integrated server raises its window's option to 2 itself).
                simulation_distance: self.settings.simulation_distance,
            }
        });
        // The levels' changes are kept only for a listener, so that a tick
        // with none looks at no chunk.
        self.tickets.record_changes(
            self.is_logical_server()
                && mod_api::__private::listened(mod_api::HookId::ChunkTicketLevelUpdated),
        );
        // An aliased level's levels are by stored chunk.
        self.tickets.set_alias(self.world.chunks.alias());
        self.tickets.update(sources);
        self.run_chunk_ticket_level_updates();
    }
    /// `ServerLevel.startTickingChunk`: a loaded chunk's saved ticks are
    /// scheduled from the game time at which it becomes a ticking chunk
    /// (block ticking, with its neighbours loaded). Chunks become ticking
    /// between ticks in vanilla: before this tick's clock advanced.
    pub(super) fn start_ticking_chunks(&mut self) {
        let levels = self.tickets.levels();
        let world = &self.world;
        let started = self
            .tick_chunks
            .start_ticking(|(x, z)| levels.loaded_ticking(x, z) && ticking_chunk(world, x, z));
        let time = self.world.game_time - 1;
        for (x, z) in started {
            let pos = horizon_core::position::ChunkPos::new(x, z);
            self.block_ticks.blocks.unpack_chunk(pos, time);
            self.block_ticks.fluids.unpack_chunk(pos, time);
        }
    }

    /// Copies the moving-piston block entities into the world, where the
    /// collision queries and the renderer read them.
    ///
    /// A client runs this for every block change that ends a piston's move,
    /// so it stays linear in the pistons moving: a clock of a thousand pistons
    /// ends two thousand moves at once.
    pub(super) fn sync_moving_pistons(&mut self) {
        use horizon_client::fast_hash::FxHashSet;
        let previous = std::mem::take(&mut self.world.moving_pistons);
        let current: Vec<_> = self
            .block_ticks
            .moving_pistons
            .iter()
            .map(|(p, piston)| ([p.x, p.y, p.z], piston.shape_state()))
            .collect();
        // The positions drawn by `current` or `fallback` so far.
        let mut drawn: FxHashSet<[i32; 3]> = current.iter().map(|(p, _)| *p).collect();
        let mut fallback: Vec<_> = previous
            .into_iter()
            .filter(|(pos, _)| !drawn.contains(pos))
            .collect();
        drawn.extend(fallback.iter().map(|(p, _)| *p));
        // A finished piston stays drawn until the chunk mesh shows the block
        // it placed, however many ticks that takes. Pistons share a few
        // sections, so each section is asked once.
        let older = std::mem::take(&mut self.world.moving_piston_fallback);
        let mut pending: FxHashMap<(i32, i32, i32), bool> = FxHashMap::default();
        for (pos, piston) in older {
            if drawn.contains(&pos) {
                continue;
            }
            let Some(section) = self.section_of(pos) else {
                continue;
            };
            if *pending
                .entry(section)
                .or_insert_with(|| self.section_mesh_pending_in(section))
            {
                drawn.insert(pos);
                fallback.push((pos, piston));
            }
        }
        self.world.moving_piston_fallback = fallback;
        self.world.moving_pistons = current;
    }
    /// The food effect of one slice, shared by the server and the predicting client.
    pub(super) fn eat_cake_slice(food: &mut horizon_world::food::FoodData) {
        food.eat(2, 0.1);
    }

    /// Side effects reported by the behaviour library, in vanilla order.
    pub(super) fn process_level_events(&mut self) -> Result<()> {
        // Blasts a level write queued go off first, as `LevelRef::explode` sets them off
        // now that the write is done: the blocks they break queue their own level events
        // below. A blast queued by one of these blasts' writes runs after it, in order.
        // One refused here (a stale source, refused settings) explodes nothing.
        // Blasts are popped one at a time from the front, never taken as a detached
        // batch: a blast's writes can reenter this through a nested `level_set`, and
        // a nested drain must still run blasts queued earlier (still in this queue)
        // before one queued during the blast now running.
        while let Some(blast) = self.queued_explosions.pop_front() {
            let _ = self.level_explode(
                blast.level,
                blast.source,
                blast.center,
                blast.radius,
                blast.fire,
                blast.interaction,
                blast.settings,
            );
        }
        let events = std::mem::take(&mut self.level_events);
        self.lan_record_events(&events);
        dispense_fixture::record_events(&events);
        for event in events {
            // Only the client plays an event: the integrated server's `Game` raises the same ones and
            // sends them on, so a mod would hear each twice in single player.
            if let LevelEvent::LevelEvent { id, pos, data, .. } = &event
                && self.options.execution_role.is_client()
                && mod_api::__private::listened(mod_api::HookId::ClientLevelEvent)
            {
                self.native_client_level_event(mod_api::__private::ClientLevelEventCall {
                    event: *id,
                    pos: *pos,
                    data: *data,
                });
            }
            // `ServerLevel.levelEvent` only sends the event: each client plays
            // its sound from `LevelEventHandler.levelEvent`, and every event
            // reached the guests above (`lan_record_events`). What the handler
            // plays here is this `Game`'s own copy, kept out of the capture so
            // the guests don't also get it as a sound packet.
            let shared = match event {
                LevelEvent::LevelEvent { .. } => self.audio.capture.as_ref().map(Vec::len),
                _ => None,
            };
            match event {
                LevelEvent::LevelEvent {
                    id: 2001,
                    pos,
                    data,
                    ..
                } => {
                    // LevelEventHandler: destroy particles and the block's
                    // break sound (none for air).
                    let state = BlockStateId(data as u32);
                    let p = [pos.x, pos.y, pos.z];
                    self.destroy_particles(p, state);
                    self.play_break_sound(p, state);
                }
                LevelEvent::LevelEvent {
                    id: 3006,
                    pos,
                    data,
                    ..
                } => self.sculk_charge_event(pos, data),
                LevelEvent::LevelEvent { id: 3007, pos, .. } => self.shriek_event(pos),
                // LevelEventHandler 1010 and 1011: a jukebox's song starts
                // (`playJukeboxSong`) or stops, and the parrots nearby dance or stop.
                LevelEvent::LevelEvent {
                    id: 1010,
                    pos,
                    data,
                    ..
                } => self.jukebox_song_event([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent { id: 1011, pos, .. } => {
                    self.jukebox_stop_event([pos.x, pos.y, pos.z])
                }
                // LevelEventHandler 2019 and 2020: the crack on a face of the
                // block being mined, with its hit sound for 2020.
                LevelEvent::LevelEvent {
                    id: id @ (2019 | 2020),
                    pos,
                    data,
                    ..
                } => {
                    let face = horizon_core::geometry::Direction::ALL[data.clamp(0, 5) as usize];
                    self.breaking_block_effects([pos.x, pos.y, pos.z], face.normal(), id == 2020);
                }
                LevelEvent::LevelEvent {
                    id: 3008,
                    pos,
                    data,
                    ..
                } => self.brush_complete_event([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent { id: 2004, pos, .. } => {
                    self.spawner_burst([pos.x, pos.y, pos.z])
                }
                // LevelEventHandler 1505: the growth particles, then the sound.
                LevelEvent::LevelEvent {
                    id: 1505,
                    pos,
                    data,
                    ..
                } => {
                    self.growth_particles(pos, data);
                    let at = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
                    self.audio
                        .play("minecraft:item.bone_meal.use", Some(at), 1.0, 1.0);
                }
                LevelEvent::LevelEvent {
                    id: 2015,
                    pos,
                    data,
                    ..
                } => self.dragon_egg_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent {
                    id: 2016,
                    pos,
                    data,
                    ..
                } => self.shulker_teleport_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent {
                    id: 2017,
                    pos,
                    data,
                    ..
                } => self.consume_teleport_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent {
                    id: 2018,
                    pos,
                    data,
                    ..
                } => self.enderman_teleport_particles([pos.x, pos.y, pos.z], data),
                LevelEvent::LevelEvent { id: 2003, pos, .. } => {
                    self.eye_break_particles([pos.x, pos.y, pos.z]);
                }
                LevelEvent::LevelEvent {
                    id: 2013,
                    pos,
                    data,
                    ..
                } => self.smash_dust(pos, data),
                // LevelEventHandler 2002 and 2007: a potion's splash.
                LevelEvent::LevelEvent {
                    id: 2002,
                    pos,
                    data,
                    ..
                } => self.potion_splash_particles(pos, data, false),
                LevelEvent::LevelEvent {
                    id: 2007,
                    pos,
                    data,
                    ..
                } => self.potion_splash_particles(pos, data, true),
                LevelEvent::LevelEvent {
                    id: id @ 3002..=3005,
                    pos,
                    data,
                    ..
                } => self.block_particle_event(id, pos, data),
                LevelEvent::LevelEvent {
                    id: 1500,
                    pos,
                    data,
                    ..
                } => self.composter_fill_event(pos, data == 1),
                // LevelEventHandler 1504: the stalactite's drip particle.
                LevelEvent::LevelEvent { id: 1504, pos, .. } => self.dripstone_drip_particle(pos),
                // LevelEventHandler 2006: the dragon fireball's burst.
                LevelEvent::LevelEvent {
                    id: 2006,
                    pos,
                    data,
                    ..
                } => self.dragon_fireball_burst(pos, data),
                // LevelEventHandler 2009: a wet sponge drying.
                LevelEvent::LevelEvent { id: 2009, pos, .. } => {
                    self.puffs_above_block(pos, horizon_client::particles::ParticleType::Cloud)
                }
                // LevelEventHandler 2011 and 2012: a bee growing a crop, a
                // turtle egg laid.
                LevelEvent::LevelEvent {
                    id: 2011 | 2012,
                    pos,
                    data,
                    ..
                } => self.turtle_egg_particles(pos, data),
                // LevelEventHandler 2014: a straw bed destroyed, with no sound.
                LevelEvent::LevelEvent {
                    id: 2014,
                    pos,
                    data,
                    ..
                } => self.destroy_particles([pos.x, pos.y, pos.z], BlockStateId(data as u32)),
                // EnderDragonFight.spawnNewGateway: an always-visible burst
                // and a sound at the gateway for every nearby player.
                LevelEvent::LevelEvent { id: 3000, pos, .. } => {
                    let at = [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ];
                    self.particles.add_with(
                        &horizon_client::particles::ParticleOptions::simple(
                            horizon_client::particles::ParticleType::ExplosionEmitter,
                        ),
                        at,
                        [0.0; 3],
                        true,
                        true,
                    );
                    let random = self.particles.level_random();
                    let pitch = (1.0 + (random.next_float() - random.next_float()) * 0.2) * 0.7;
                    self.audio.play_unshared(
                        "minecraft:block.end_gateway.spawn",
                        Some(at),
                        10.0,
                        pitch,
                    );
                }
                // LevelEventHandler 3009: a sniffer egg cracking.
                LevelEvent::LevelEvent { id: 3009, pos, .. } => {
                    self.sniffer_egg_crack_particles(pos)
                }
                LevelEvent::LevelEvent {
                    id: id @ 3011..=3021,
                    pos,
                    data,
                    ..
                } => self.trial_level_event(id, [pos.x, pos.y, pos.z], data),
                // LevelEventHandler 1000-1004, 1018 and 1049-1051 (dispenser,
                // crafter, blaze and wind charge sounds), 2000 and 2010 (smoke
                // shot out of a dispenser's or crafter's front). Horizon's
                // server plays these with `dispenser_event` itself, so they
                // arrive as level events only from another server: kept out
                // of a host's capture, as the guests play the event.
                LevelEvent::LevelEvent {
                    id: id @ (1000 | 1001 | 1002 | 1004 | 1018 | 1049 | 1050 | 1051 | 2000 | 2010),
                    pos,
                    data,
                    ..
                } => {
                    let capture = self.audio.capture.take();
                    self.dispenser_event(id, (pos.x, pos.y, pos.z), data);
                    self.audio.capture = capture;
                }
                // LevelEventHandler 2008: one explosion at the block's centre
                // (the dying dragon's puffs).
                LevelEvent::LevelEvent { id: 2008, pos, .. } => self.particles.add(
                    &horizon_client::particles::ParticleOptions::simple(
                        horizon_client::particles::ParticleType::Explosion,
                    ),
                    [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ],
                    [0.0; 3],
                ),
                // LevelEvent.SOUND_PORTAL_TRAVEL: LevelEventHandler.levelEvent
                // plays SimpleSoundInstance.forLocalAmbience (ambient, no
                // position). EndPortalBlock.entityInside travels through
                // TeleportTransition.PLAY_PORTAL_SOUND, which sends 1032 to
                // the traveling player. The packet's position is BlockPos.ZERO,
                // so a positional play would not be heard; at None is the
                // relative sound, and it is not captured for other players.
                LevelEvent::LevelEvent { id: 1032, .. } => {
                    let pitch = self.particles.level_random().next_float() * 0.4 + 0.8;
                    self.audio.play_on(
                        horizon_client::sound_engine::AMBIENT,
                        "minecraft:block.portal.travel",
                        None,
                        0.25,
                        pitch,
                    );
                }
                LevelEvent::LevelEvent { id, pos, .. } => {
                    let c = Some([
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ]);
                    let sound = match id {
                        1503 => Some(("minecraft:block.end_portal_frame.fill", 1.0)),
                        1501 => Some(("minecraft:block.lava.extinguish", 0.5)),
                        1009 => Some(("minecraft:block.fire.extinguish", 0.5)),
                        1502 => Some(("minecraft:block.redstone_torch.burnout", 0.5)),
                        1033 => Some(("minecraft:block.chorus_flower.grow", 1.0)),
                        1034 => Some(("minecraft:block.chorus_flower.death", 1.0)),
                        1045 => Some(("minecraft:block.pointed_dripstone.land", 2.0)),
                        1052 => Some(("minecraft:block.sulfur_spike.land", 2.0)),
                        1055 => Some(("minecraft:block.icicle.land", 2.0)),
                        1046 => Some((
                            "minecraft:block.pointed_dripstone.drip_lava_into_cauldron",
                            2.0,
                        )),
                        1047 => Some((
                            "minecraft:block.pointed_dripstone.drip_water_into_cauldron",
                            2.0,
                        )),
                        // A zombie at a wooden and an iron door, and through a wooden one.
                        1019 => Some(("minecraft:entity.zombie.attack_wooden_door", 2.0)),
                        1020 => Some(("minecraft:entity.zombie.attack_iron_door", 2.0)),
                        1021 => Some(("minecraft:entity.zombie.break_wooden_door", 2.0)),
                        1026 => Some(("minecraft:entity.zombie.infect", 2.0)),
                        1027 => Some(("minecraft:entity.zombie_villager.converted", 2.0)),
                        1030 => Some(("minecraft:block.anvil.use", 1.0)),
                        1029 => Some(("minecraft:block.anvil.destroy", 1.0)),
                        1031 => Some(("minecraft:block.anvil.land", 0.3)),
                        1042 => Some(("minecraft:block.grindstone.use", 1.0)),
                        1044 => Some(("minecraft:block.smithing_table.use", 1.0)),
                        // LevelEvent.SOUND_PAGE_TURN (a lectern's page).
                        1043 => Some(("minecraft:item.book.page_turn", 1.0)),
                        // LevelEvent.SOUND_PHANTOM_BITE: a phantom's bite.
                        1039 => Some(("minecraft:entity.phantom.bite", 0.3)),
                        // LevelEvent.SOUND_SPLASH_POTION and its instant twin.
                        1053 | 1054 => Some(("minecraft:entity.splash_potion.break", 1.0)),
                        // A ghast's warning and fireball, the dragon's fireball.
                        1015 => Some(("minecraft:entity.ghast.warn", 10.0)),
                        1016 => Some(("minecraft:entity.ghast.shoot", 10.0)),
                        1017 => Some(("minecraft:entity.ender_dragon.shoot", 10.0)),
                        // The wither breaking blocks and shooting a skull.
                        1022 => Some(("minecraft:entity.wither.break_block", 2.0)),
                        1024 => Some(("minecraft:entity.wither.shoot", 2.0)),
                        1025 => Some(("minecraft:entity.bat.takeoff", 0.05)),
                        1035 => Some(("minecraft:block.brewing_stand.brew", 1.0)),
                        // Zombie to drowned, husk to zombie, skeleton to stray.
                        1040 => Some(("minecraft:entity.zombie.converted_to_drowned", 2.0)),
                        1041 => Some(("minecraft:entity.husk.converted_to_zombie", 2.0)),
                        1048 => Some(("minecraft:entity.skeleton.converted_to_stray", 2.0)),
                        // Zombie to frostbite and back, drowned to zombie.
                        1056 => Some(("minecraft:entity.zombie.converted_to_frostbite", 2.0)),
                        1057 => Some(("minecraft:entity.frostbite.converted_to_zombie", 2.0)),
                        1058 => Some(("minecraft:entity.drowned.converted_to_zombie", 2.0)),
                        // The dragon's growl as its respawn starts.
                        3001 => Some(("minecraft:entity.ender_dragon.growl", 64.0)),
                        _ => None,
                    };
                    if let Some((name, volume)) = sound {
                        let pitch = match id {
                            1009 => {
                                2.6 + (self.world.random.next_float()
                                    - self.world.random.next_float())
                                    * 0.8
                            }
                            // LevelEventHandler draws these from the client
                            // level's random, before 1501's and 1502's smoke.
                            1501 | 1502 => {
                                let r = self.particles.level_random();
                                2.6 + (r.next_float() - r.next_float()) * 0.8
                            }
                            1039 | 1045 | 1046 | 1047 | 1052..=1057 => {
                                // LevelEventHandler draws these from the client
                                // level's random, not the server's.
                                self.particles.level_random().next_float() * 0.1 + 0.9
                            }
                            1029 | 1030 | 1042 | 1043 | 1044 => {
                                self.world.random.next_float() * 0.1 + 0.9
                            }
                            1015 | 1016 | 1017 | 1020 | 1022 | 1024 | 1025 | 1026 | 1027 | 1040
                            | 1041 | 1048 | 1058 => {
                                let r = self.particles.level_random();
                                (r.next_float() - r.next_float()) * 0.2 + 1.0
                            }
                            3001 => 0.8 + self.particles.level_random().next_float() * 0.3,
                            1019 | 1021 => {
                                (self.world.random.next_float() - self.world.random.next_float())
                                    * 0.2
                                    + 1.0
                            }
                            _ => 1.0,
                        };
                        if matches!(
                            id,
                            1015 | 1016
                                | 1017
                                | 1019
                                | 1020
                                | 1021
                                | 1022
                                | 1024
                                | 1025
                                | 1035
                                | 1040
                                | 1041
                                | 1048
                                | 3001
                                | 1026
                                | 1027
                                | 1029
                                | 1030
                                | 1039
                                | 1045
                                | 1052..=1058 | 1501 | 1503
                        ) {
                            // Clients play these sounds from their level events;
                            // capturing it also sends a duplicate sound packet.
                            self.audio.play_unshared(name, c, volume, pitch);
                        } else {
                            self.audio.play(name, c, volume, pitch);
                        }
                    }
                    // LevelEventHandler draws smoke after the sound.
                    match id {
                        1501 => self.puffs_above_block(
                            pos,
                            horizon_client::particles::ParticleType::LargeSmoke,
                        ),
                        1502 => self.torch_burnout_smoke(pos),
                        1503 => self.end_portal_frame_smoke(pos),
                        _ => {}
                    }
                }
                LevelEvent::OperatorSignText { pos } => {
                    let key = (pos.x, pos.y, pos.z);
                    // The sign stays in the world meanwhile: its own lines may read it.
                    if let Some(mut entity) = self.world.block_entities.get(&key).cloned() {
                        self.resolve_loaded_sign([pos.x, pos.y, pos.z], &mut entity);
                        self.world.block_entities.insert(key, entity);
                        self.world.mark_dirty((pos.x >> 4, pos.z >> 4));
                    }
                }
                LevelEvent::ContainerLootTable { pos, tag } => {
                    let key = (pos.x, pos.y, pos.z);
                    if let Some(mut entity) = self.world.block_entities.remove(&key) {
                        self.take_loot_table(key, &tag, &mut entity);
                        self.world.block_entities.insert(key, entity);
                        self.world.mark_dirty((pos.x >> 4, pos.z >> 4));
                    }
                }
                // A prime the mods refused is silent: no fuse sound, no game event.
                LevelEvent::Sound { pos, ref sound, .. }
                    if self.tnt_refused == Some(pos)
                        && &**sound == "minecraft:entity.tnt.primed" => {}
                LevelEvent::GameEvent {
                    pos,
                    event: "minecraft:prime_fuse",
                    ..
                } if self.tnt_refused == Some(pos) => self.tnt_refused = None,
                // TntBlock.prime: at the PrimedTnt's feet, on BLOCKS.
                LevelEvent::Sound {
                    pos,
                    ref sound,
                    volume,
                    pitch,
                } if &**sound == "minecraft:entity.tnt.primed" => self.audio.play_on(
                    horizon_client::sound_engine::BLOCKS,
                    sound,
                    Some([
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y),
                        f64::from(pos.z) + 0.5,
                    ]),
                    volume,
                    pitch,
                ),
                LevelEvent::Sound {
                    pos,
                    sound,
                    volume,
                    pitch,
                } => {
                    let c = [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ];
                    let name = if sound.contains(':') {
                        sound.to_string()
                    } else {
                        format!("minecraft:{sound}")
                    };
                    self.audio.play(&name, Some(c), volume, pitch);
                }
                // Handled as the behaviour emits it (GameLevel::emit).
                LevelEvent::DropResources { pos, state } => {
                    self.with_level(|_, level, _| level.drop_resources_now(pos, state));
                }
                LevelEvent::FallingBlock {
                    pos,
                    state,
                    hurt_per_distance,
                } => {
                    let data = self.res.behaviours().data(state);
                    let mut damage = horizon_client::falling_block::Damage::falling(
                        data.is(horizon_world::level::classes::Class::Anvil),
                        data.is(horizon_world::level::classes::Class::Brushable),
                    );
                    if let Some(per_distance) = hurt_per_distance {
                        damage.hurt_entities = true;
                        damage.per_distance = per_distance;
                    }
                    let p = Vec3::new(
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y),
                        f64::from(pos.z) + 0.5,
                    );
                    self.add_falling_block(state, pos, p, Vec3::ZERO, damage, true);
                }
                LevelEvent::Player { pos, effect, .. } => match effect {
                    PlayerEffect::OpenMenu => self.open_block_effect_menu([pos.x, pos.y, pos.z]),
                    PlayerEffect::Sleep if self.beds_destroy_on_use([pos.x, pos.y, pos.z]) => {
                        self.destroy_bed_on_use([pos.x, pos.y, pos.z])?
                    }
                    PlayerEffect::Sleep => self.try_sleep([pos.x, pos.y, pos.z]),
                    PlayerEffect::GiveItem(item) => {
                        if let Some(rest) = self.add_stack_to_inventory(ItemStack::new_arc(item, 1))
                        {
                            self.pop_resource([pos.x, pos.y, pos.z], rest);
                        }
                    }
                    // Popped as the behaviour emits it (GameLevel::emit).
                    PlayerEffect::DropItem(_) => {}
                    PlayerEffect::EatCake => {
                        self.award_custom_stat("eat_cake_slice", 1);
                        if let Some(player) = self.player.as_mut() {
                            Self::eat_cake_slice(&mut player.health.food);
                        }
                    }
                    PlayerEffect::RespawnAnchor => {
                        self.respawn_anchor_used([pos.x, pos.y, pos.z])?
                    }
                    PlayerEffect::InteractLoot(_) => {}
                },
                LevelEvent::PrimeTnt { pos, rot } => self.prime_tnt_event(pos, rot),
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "feature_block_entity",
                } => {
                    let key = (pos.x, pos.y, pos.z);
                    // A later edit may have removed the entity before this event drained.
                    if self.world.block_entities.contains_key(&key)
                        && self
                            .res
                            .facts()
                            .get(self.world.block(pos.x, pos.y, pos.z))
                            .name
                            == self.res.facts().get(state).name
                    {
                        self.update_spawner_display(key);
                        self.block_entity_updated(key);
                        self.container_changed(key);
                    }
                }
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "dispense",
                } => self.dispense_from(pos, state)?,
                LevelEvent::BlockEvent {
                    pos, kind: "golem", ..
                } => self.check_golem_spawn([pos.x, pos.y, pos.z])?,
                LevelEvent::BlockEvent {
                    pos,
                    kind: "wither",
                    ..
                } => self.check_wither_spawn([pos.x, pos.y, pos.z])?,
                LevelEvent::BlockEvent {
                    pos,
                    kind: "command_block",
                    ..
                } => self.command_block_tick(pos),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "structure_block",
                    ..
                } => self.structure_block_neighbor_changed((pos.x, pos.y, pos.z)),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "test_block",
                    ..
                } => self.test_block_neighbor_changed((pos.x, pos.y, pos.z)),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "test_block_tick",
                    ..
                } => self.reset_test_block((pos.x, pos.y, pos.z)),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "brushable",
                    ..
                } => self.brushable_tick([pos.x, pos.y, pos.z]),
                LevelEvent::BlockEvent {
                    pos, kind: "hatch", ..
                } => {
                    // FrogspawnBlock.hatchFrogspawn: 2-5 tadpoles.
                    let at = [
                        f64::from(pos.x) + 0.5,
                        f64::from(pos.y) + 0.5,
                        f64::from(pos.z) + 0.5,
                    ];
                    self.audio
                        .play("minecraft:block.frogspawn.hatch", Some(at), 1.0, 1.0);
                    let count = 2 + self.world.random.next_int_bound(4).unwrap_or(0);
                    for _ in 0..count {
                        // getRandomTadpolePositionOffset: 0.2..0.8 inside the block.
                        let r = &mut self.world.random;
                        let off = |r: &mut horizon_core::random::LegacyRandom| {
                            f64::from(r.next_float()) * 0.6 + 0.2
                        };
                        let (dx, dz) = (off(r), off(r));
                        let spawn = [
                            f64::from(pos.x) + dx,
                            f64::from(pos.y) - 0.5,
                            f64::from(pos.z) + dz,
                        ];
                        let _ = self.spawn_mob(
                            "minecraft:tadpole",
                            spawn,
                            true,
                            creatures::SpawnSite::Plain,
                        );
                    }
                }
                LevelEvent::BlockEvent {
                    pos,
                    kind: "hatch_sniffer",
                    ..
                } => self.hatch_sniffer([pos.x, pos.y, pos.z]),
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "hatch_turtles",
                } => self.hatch_turtles([pos.x, pos.y, pos.z], state),
                LevelEvent::BlockEvent {
                    pos,
                    kind: "portal_spawn",
                    ..
                } => self.portal_spawn([pos.x, pos.y, pos.z]),
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "spawn_ghastling",
                } => self.spawn_ghastling([pos.x, pos.y, pos.z], state),
                LevelEvent::GameEvent {
                    pos,
                    event,
                    state,
                    sourceless,
                } => self.sculk_level_event(pos, event, state, sourceless),
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "shrieker_respond",
                } => self.shrieker_block_event(pos, state),
                LevelEvent::BlockEntityEvent {
                    pos,
                    a,
                    b,
                    run_local: true,
                    ..
                } => self.block_entity_event([pos.x, pos.y, pos.z], a, b),
                // NoteBlock.triggerEvent: a NOTE particle above, coloured by
                // the note (`note / 24.0` in the x speed).
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "note_particle",
                } => self.note_particle(pos, state),
                // EyeblossomBlock.Type.spawnTransformParticle.
                LevelEvent::TrailParticle {
                    pos,
                    target,
                    color,
                    duration,
                } => self.trail_particle(pos, target, color, duration),
                // NoteBlock.getCustomSoundId: the skull above's note block sound,
                // played at volume 3 (vanilla's pitch for a head is 1).
                LevelEvent::BlockEvent {
                    pos,
                    kind: "note_custom_sound",
                    ..
                } => {
                    if let Some(BlockEntity::Skull(skull)) =
                        self.world.block_entities.get(&(pos.x, pos.y + 1, pos.z))
                        && let Some(sound) = skull.note_block_sound.as_deref()
                    {
                        let at = [
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y) + 0.5,
                            f64::from(pos.z) + 0.5,
                        ];
                        // NoteBlock: a custom-head sound still plays on
                        // SoundSource.RECORDS whatever its sound id is.
                        let records = horizon_client::settings::SOUND_SOURCES
                            .iter()
                            .position(|n| *n == "record")
                            .unwrap_or(0);
                        self.audio.play_on(records, sound, Some(at), 3.0, 1.0);
                    }
                }
                // `level.addParticle`: only the local player's own click draws it.
                LevelEvent::BlockEvent {
                    kind: "candle_smoke",
                    ..
                } if self.lan_acting.is_some() => {}
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "candle_smoke",
                } => self.candle_smoke([pos.x, pos.y, pos.z], state),
                // The block at `pos` has just replaced `state`: Block.pushEntitiesUp.
                LevelEvent::BlockEvent {
                    pos,
                    state,
                    kind: "push_entities_up",
                } => self.push_entities_up(pos, state),
                LevelEvent::GrowTree { .. }
                | LevelEvent::PlaceFeature { .. }
                | LevelEvent::BlockEntityEvent {
                    run_local: false, ..
                }
                | LevelEvent::BlockEvent { .. } => {}
            }
            if let (Some(len), Some(capture)) = (shared, self.audio.capture.as_mut()) {
                capture.truncate(len);
            }
        }
        Ok(())
    }
    /// The statistic that the block's `useWithoutItem` awards after `openMenu`,
    /// whether or not the menu opened.
    fn award_open_stat(&mut self, key: (i32, i32, i32), name: &str) {
        let state = self.world.block(key.0, key.1, key.2);
        let is_anvil = self.res.behaviours().is_anvil(state);
        if let Some(stat) =
            storage::open_stat(name).or_else(|| stations::station_open_stat(name, is_anvil))
        {
            self.award_custom_stat(stat, 1);
        }
    }
    /// Menus opened by PlayerEffect::OpenMenu.
    pub(super) fn open_block_effect_menu(&mut self, pos: [i32; 3]) {
        if self.fake_blocks(mod_api::FakeEffect::Menu) {
            return;
        }
        let name = self
            .res
            .facts()
            .get(self.world.block(pos[0], pos[1], pos[2]))
            .name
            .clone();
        let key = (pos[0], pos[1], pos[2]);
        if self.chest_menu_blocked(key, &name) {
            // The use still succeeds, but no menu, stat or piglin anger.
            return;
        }
        // `ShulkerBoxBlock.useWithoutItem` asks for the lid's room before
        // `openMenu`, so a box that cannot open never reaches the lock.
        let shulker_block = self.world.block(pos[0], pos[1], pos[2]);
        if storage::is_shulker_box(self.res.behaviours(), shulker_block)
            && !self.shulker_can_open(pos)
        {
            return;
        }
        // `BaseContainerBlockEntity.createMenu`: a lock the opener cannot
        // unlock refuses the menu with vanilla's action bar and sound. The
        // block's `useWithoutItem` goes on regardless of what `openMenu`
        // returned: it awards the open stat and angers the piglins that see it.
        match self.refuse_locked_container(key, &name) {
            None => {}
            Some(storage::ContainerRefusal::CarrierFence) => return,
            Some(storage::ContainerRefusal::Locked) => {
                self.award_open_stat(key, &name);
                if self.guarded_by_piglins(&name) {
                    self.anger_piglins(true);
                }
                return;
            }
        }
        if books::is_lectern(&name) {
            self.open_lectern(pos, true);
            return;
        }
        if horizon_client::command_block::Mode::of_block(&name).is_some() {
            self.open_command_block(key);
            return;
        }
        // The game master blocks' screens open on the player's own client
        // (`TestInstanceBlock.useWithoutItem`: `level.isClientSide()` ->
        // `player.openTestInstanceBlock(be)`, and the structure, jigsaw and
        // test blocks likewise); the server has nothing to open. A remote
        // client already opened it by prediction, and a LAN guest's client
        // opens its own, so only the integrated local player opens here.
        if matches!(
            &*name,
            "minecraft:structure_block"
                | "minecraft:jigsaw"
                | "minecraft:test_block"
                | "minecraft:test_instance_block"
        ) {
            if self.remote.is_none() && self.lan_acting.is_none() {
                self.open_block_editor_if_editable(key);
            }
            return;
        }
        // SignBlock.useWithoutItem: the text editor, not a container.
        let block = self.world.block(pos[0], pos[1], pos[2]);
        if self.res.facts().get(block).sign_form().is_some() {
            self.use_sign_empty_hand(pos);
            return;
        }
        let menu = &*self.menu_block_at(pos).to_owned();
        if menu == "minecraft:crafting_table" {
            self.use_table_grid(pos);
            self.award_open_stat(key, menu);
        } else if &*name == "minecraft:ender_chest" {
            self.open_ender_chest(key);
            // EnderChestBlock.useWithoutItem
            self.award_custom_stat("open_enderchest", 1);
            self.anger_piglins(true);
            if self.container_opener_event(key, true) {
                self.container_edge(key, true, None);
            }
            if self.container != Some(key) {
                return;
            }
        } else if matches!(menu, "minecraft:beacon" | "minecraft:enchanting_table")
            && self.open_station(pos, menu, true)
        {
            // Station menus whose block has a block entity, not a container.
            self.world.block_entities.get_or_insert_with(key, || {
                BlockEntity::for_block(&name).unwrap_or(BlockEntity::Chest(Vec::new()))
            });
        } else if let Some(entity) = BlockEntity::for_block(&name) {
            self.world.block_entities.get_or_insert_with(key, || entity);
            horizon_client::spans::time("open_loot", || self.unpack_opened_loot(key, &name));
            let centre = [
                f64::from(key.0) + 0.5,
                f64::from(key.1) + 0.5,
                f64::from(key.2) + 0.5,
            ];
            horizon_client::spans::time("open_maps", || {
                self.resolve_container_maps(key, centre);
            });
            self.container = Some(key);
            self.open_container_slots = Some((key, self.open_container_size()));
            if self.container_opener_event(key, true) {
                if self.mod_menu_at(key).is_none() {
                    self.container_edge(key, true, None);
                } else {
                    self.container_edge_sound(key, true);
                }
            }
            self.award_open_stat(key, &name);
            // Opening a piglin-guarded container angers the piglins who see it.
            if self.guarded_by_piglins(&name) {
                self.anger_piglins(true);
            }
            // A game-event listener can remove this container synchronously.
            // Don't put its inventory back over the screen left by removal.
            if self.container != Some(key) {
                return;
            }
        } else if self.open_mod_menu(key) {
            horizon_client::spans::time("open_loot", || self.unpack_opened_loot(key, &name));
            self.container = Some(key);
            if self.container_opener_event(key, true) {
                self.container_edge_sound(key, true);
            }
        } else if self.open_station(pos, menu, true) {
            // Workstation menus: game/blocks/stations.rs.
        } else {
            self.message = Some((
                format!(
                    "{} is not available yet",
                    name.trim_start_matches("minecraft:").replace('_', " ")
                ),
                Instant::now(),
            ));
            return;
        }
        // Guest hand-offs count only after the menu is installed.
        if self.container == Some(key) && self.lan_acting.is_none() && !self.spectator() {
            self.mod_container_opener_changed(key, true, Some(horizon_client::mobs::Who::Player));
            if self.container != Some(key) {
                return;
            }
        }
        self.set_screen(Screen::Inventory);
        self.capture(false);
        self.right = false;
    }
}
