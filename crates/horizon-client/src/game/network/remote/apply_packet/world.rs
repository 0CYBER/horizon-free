use super::*;

impl Game<'_> {
    pub(super) fn apply_block_event_packet(&mut self, p: &play::BlockEvent) -> Result<()> {
        // Level.blockEvent cannot trigger a piston in an out-of-view slot.
        if !self.remote_chunk_in_range(p.pos[0] >> 4, p.pos[2] >> 4)
            || self.client_mod_block_event(Self::native_client_level, p)
        {
            return Ok(());
        }
        let pos = horizon_core::position::BlockPos::new(p.pos[0], p.pos[1], p.pos[2]);
        let triggered = self.with_level(|b, level, ticks| {
            b.client_block_event(level, ticks, pos, i32::from(p.b0), i32::from(p.b1))
        });
        self.moving_pistons_stale = true;
        self.process_level_events()?;
        if !triggered {
            let state = self.world.block(p.pos[0], p.pos[1], p.pos[2]);
            let block = &self.res.facts().get(state).name;
            let named = self.remote.as_ref().and_then(|r| {
                r.builtin
                    .get("minecraft:block")?
                    .name(p.block)
                    .map(str::to_owned)
            });
            if named.as_deref() == Some(&**block) {
                self.block_entity_event(p.pos, i32::from(p.b0), i32::from(p.b1));
            }
        }
        Ok(())
    }

    pub(super) fn apply_game_event_packet(&mut self, p: &play::GameEvent) {
        match p.event {
            // NO_RESPAWN_BLOCK_AVAILABLE: ClientPacketListener.handleGameEvent
            // sends the player this system message.
            0 => self.system_message(horizon_client::text::Text::translate(
                "block.minecraft.spawn.not_valid",
                &[],
            )),
            // LEVEL_CHUNKS_LOAD_START: the server has begun sending the level.
            13 => {
                if let Some(r) = self.remote.as_mut() {
                    r.level_load.loading_packets_received();
                }
            }
            // GUARDIAN_ELDER_EFFECT: the apparition, and the curse sound
            // unless the elder guardian is silent.
            10 => {
                self.particles.elder_guardian();
                if p.param == 1.0
                    && let Some(at) = self.player.as_ref().map(|m| m.position)
                {
                    self.play_client_local_sound(
                        LevelSound::new(
                            "minecraft:entity.elder_guardian.curse",
                            [at.x, at.y, at.z],
                            1.0,
                            1.0,
                        )
                        .in_source(mod_api::SoundSource::Hostile),
                    );
                }
            }
            // WIN_GAME: the poem and credits, then PERFORM_RESPAWN.
            4 if self.screen != Screen::Win => {
                self.open_win_screen(true, super::super::super::win::Finish::RemoteRespawn);
            }
            // START_RAINING, STOP_RAINING, RAIN_LEVEL_CHANGE and THUNDER_LEVEL_CHANGE.
            event @ (1 | 2 | 7 | 8) => self.world.weather.game_event(event, p.param),
            3 => {
                let mode = p.param as i32;
                self.set_mode_id(mode);
                if let Some(r) = self.remote.as_mut() {
                    r.game_mode = mode;
                }
            }
            // IMMEDIATE_RESPAWN: LocalPlayer.setShowDeathScreen.
            11 => {
                if let Some(r) = self.remote.as_mut() {
                    r.show_death_screen = p.param == 0.0;
                }
            }
            // PLAY_ARROW_HIT_SOUND: ClientPacketListener.handleGameEvent
            // plays ARROW_HIT_PLAYER at player eye height.
            6 => {
                if let Some(at) = self.eye_position() {
                    self.play_client_local_sound(
                        LevelSound::new("minecraft:entity.arrow.hit_player", at, 0.18, 0.45)
                            .in_source(mod_api::SoundSource::Players),
                    );
                }
            }
            // PUFFER_FISH_STING: ClientPacketListener.handleGameEvent
            // plays PUFFER_FISH_STING at player position.
            9 => {
                if let Some(at) = self.player.as_ref().map(|m| m.position) {
                    self.play_client_local_sound(
                        LevelSound::new(
                            "minecraft:entity.puffer_fish.sting",
                            [at.x, at.y, at.z],
                            1.0,
                            1.0,
                        )
                        .in_source(mod_api::SoundSource::Neutral),
                    );
                }
            }
            // DEMO_EVENT: the demo intro popup, or a help line in chat.
            5 => self.demo_event(p.param),
            // LIMITED_CRAFTING: LocalPlayer.setDoLimitedCrafting.
            12 => {
                if let Some(r) = self.remote.as_mut() {
                    r.do_limited_crafting = p.param == 1.0;
                }
            }
            _ => {}
        }
    }

    pub(super) fn apply_set_default_spawn_position_packet(
        &mut self,
        p: play::SetDefaultSpawnPosition,
    ) {
        let height = |x, z| {
            self.world.motion_blocking(x, z, |s| {
                horizon_world::heightmap::HeightmapType::MotionBlocking.is_opaque(
                    horizon_world::worldgen::terrain::TerrainBlockStates::heightmap_state(
                        &self.pack.assets.properties,
                        s,
                    ),
                )
            })
        };
        let border = self.border.geometry();
        let [x, y, z] = received_spawn(border, self.dim.id(), &p.pos, height);
        self.spawn = Some(Vec3::new(
            f64::from(x) + 0.5,
            f64::from(y),
            f64::from(z) + 0.5,
        ));
        if let Some(r) = self.remote.as_mut() {
            r.spawn_dimension = Some(p.pos.dimension);
        }
        // 1.20.2 handleSetSpawn notified ReceivingLevelScreen here; the later
        // LEVEL_CHUNKS_LOAD_START game event did not exist yet.
        if let Some(r) = self.remote.as_mut()
            && r.session
                .server_version()
                .at_most(horizon_protocol::adapter::ServerVersion::V1_20_2)
        {
            r.level_load.loading_packets_received();
        }
    }

    pub(super) fn apply_award_stats_packet(&mut self, p: play::AwardStats) {
        let Some(r) = self.remote.as_ref() else {
            return;
        };
        let mut known = Vec::new();
        for (ty, value, count) in p.stats {
            let Some(ty) = r
                .builtin
                .get("minecraft:stat_type")
                .and_then(|t| t.name(ty))
            else {
                continue;
            };
            let values = match ty {
                "minecraft:mined" => "minecraft:block",
                "minecraft:killed" | "minecraft:killed_by" => "minecraft:entity_type",
                "minecraft:custom" => "minecraft:custom_stat",
                _ => "minecraft:item",
            };
            if let Some(key) = r.builtin.get(values).and_then(|v| v.name(value)) {
                known.push((ty.to_owned(), key.to_owned(), count));
            }
        }
        for (ty, key, count) in known {
            self.stats.set_received(ty, key, count);
        }
        self.stats_received();
    }
}
