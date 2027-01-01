// Included in lan/hub.rs to preserve its existing module scope.
// Respawn, dimension changes, level landing, and network item/enchantment helpers.

impl Hub {
    pub fn item_name(&self, id: i32) -> Option<std::sync::Arc<str>> {
        self.sync
            .builtin
            .get("minecraft:item")?
            .name(id)
            .map(std::sync::Arc::from)
    }
    pub fn enchantment_name(&self, id: i32) -> Option<String> {
        self.sync
            .dynamic
            .name("minecraft:enchantment", id)
            .map(str::to_owned)
    }
    /// A stack a client sent (`SetCreativeModeSlot`), read with this
    /// server's registries.
    pub fn stack_from_network(
        &mut self,
        gi: usize,
        s: &horizon_protocol::item::Stack,
    ) -> Option<crate::items::ItemStack> {
        let stack = crate::item_sync::creative_stack(
            s,
            &self.sync.builtin,
            &self.sync.dynamic,
            self.encoder.blocks.as_ref(),
        );
        // Vanilla fails in validatedStreamCodec before the handler. Our
        // decoder can reject more, so undo the client's prediction without
        // disconnecting it or treating a failed decode as an empty slot.
        if stack.is_none() && self.guests[gi].creative() {
            self.send_inventory(gi);
        }
        stack
    }
    /// ServerLevel.removePlayerImmediately, then addRespawnedPlayer: the other players
    /// lose the dead player's entity (ServerEntity.removePairing) and are sent the
    /// respawned one as a new entity at the next tick. Their clients would otherwise keep
    /// the dead body, lying down, wherever the player goes.
    pub fn respawned(&mut self, id: i32) {
        self.guests
            .update_all(|g| super::viewed_levels::entities::forget_entity(g, id));
    }
    /// A respawn point whose block is gone or blocked: the respawning player
    /// is sent NO_RESPAWN_BLOCK_AVAILABLE and says
    /// `block.minecraft.spawn.not_valid` in its chat.
    pub fn missing_respawn_block(&self, conn: u32) {
        self.send_to(
            conn,
            &C::GameEvent(play::GameEvent {
                event: game_event::NO_RESPAWN_BLOCK_AVAILABLE,
                param: 0.0,
            }),
        );
    }
    /// The game dropped guest `i`'s replay for a new player: the recorder's window on the old one
    /// ends there.
    pub(super) fn replay_dropped(&mut self, i: usize) {
        let conn = self.guests[i].conn;
        if let Some(r) = self
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.recorder.as_deref_mut())
        {
            r.replay_dropped(conn);
        }
    }
    /// PlayerList.respawn: back to `at` with a fresh start. The vanilla client waits on its
    /// level loading screen from the Respawn packet until the level info's "level chunks load
    /// start" event and the chunk under the player, so the packets follow vanilla's order.
    /// `rotation` is the facing a mod's `player_respawn_position` chose; none
    /// is the level's respawn direction.
    pub fn respawn(&mut self, i: usize, at: [f64; 3], rotation: Option<[f32; 2]>, ctx: &TickCtx) {
        self.respawn_with(i, at, rotation, ctx, true);
    }
    // A late acceptance from the old level must neither move the player
    // back nor be mistaken for a second acceptance of the current id.
    pub(super) fn begin_landing(g: &mut Guest) {
        g.landing = true;
        g.awaiting_teleport = None;
        g.teleport_barrier_ping = None;
        g.teleport_counter = g.teleport_counter.wrapping_add(1) & 0x7FFF_FFFF;
    }
    /// Stage the credits return while the spawn chunks load. Move the tickets
    /// now, but keep the respawn packets together until the search has a final point.
    pub fn begin_credits_respawn(&mut self, i: usize, at: [f64; 3]) {
        self.prepare_respawn(i);
        self.guests.update(i, |g| {
            g.level_entered = self.ticks;
            g.place(at);
            Self::begin_landing(g);
            g.credits_pending = true;
        });
    }
    pub(super) fn prepare_respawn(&mut self, i: usize) {
        self.close_container_for(i);
        if self.guests[i].replay.is_some() {
            self.replay_dropped(i);
        }
        let id = self.guests.update(i, |g| {
            // The old player leaves its level with its chunks (ChunkMap.removeEntity).
            super::chunk_watch::unwatch_all(&mut self.chunk_watches, g);
            // A mod's weather and time for the player were the old level's (as `change_level`);
            // a respawn in the same level keeps them.
            if g.dimension != self.config.dimension {
                g.weather_override = None;
                g.time_override = None;
            }
            // PlayerList.respawn: into the level in place (the respawn level).
            g.dimension = self.config.dimension.as_str().into();
            g.displacements.clear();
            // A new player: a mod's collision exclusions were the dead one's (arismoko/horizon#3717),
            // and so were the blocks told under its ground claims.
            g.collision_exclusions.clear();
            g.claim_blocks = ghost_blocks::ClaimBlocks::entered(&g.dimension);
            g.lift = None;
            // restartClientLoadTimerAfterRespawn: the client loads a whole new level before it
            // reports it loaded. A previous landing hold does not survive respawn.
            g.load_timeout = super::guest::CLIENT_LOADED_TIMEOUT;
            g.loading = true;
            g.landing = false;
            g.tp_held = false;
            // The new player hovers over nothing until its chunks come (a respawn out of the End
            // is no death, which would have ended the floating).
            g.client_is_floating = false;
            g.hover_excused = false;
            g.above_ground_ticks = 0;
            // PlayerList.respawn builds a fresh ServerPlayer, whose collision flags start false.
            g.horizontal_collision = false;
            g.vertical_collision = false;
            g.vertical_collision_below = false;
            if let Some(m) = g.motion.as_deref_mut() {
                m.collision = Default::default();
            }
            // The client's new player uses nothing (ClientPacketListener.handleRespawn): a Riptide
            // charge, its launch and the use the hub heard were the dead one's.
            (g.riptide_charge, g.riptide_launch, g.heard_use) = (None, None, None);
            // Nor does it spin: the replay starts anew at the teleport that places it, without
            // the old player's launch or the old ticks still unplayed. Its backlog credit goes on.
            super::prediction::LagCredit::park(g, self.ticks);
            // ServerLevel.removePlayerImmediately: the dead player's
            // Entity.setRemoved (KILLED) stops its riding; the new player rides
            // nothing.
            g.stop_riding();
            // ServerLevel.removePlayerImmediately: every entity paired with the dead player is
            // removed (ServerEntity.removePairing, one packet each). Its chunks are dropped
            // without ForgetLevelChunk (PlayerChunkSender.dropChunk skips dead players): the
            // client keeps them and they are all sent again.
            for id in g.tracker.ids() {
                g.send(&C::RemoveEntities(play::RemoveEntities { ids: vec![id] }));
            }
            g.tracker.clear();
            g.sent_chunks.clear();
            g.far_sent_chunks.clear();
            g.chunk_queue.clear();
            g.far_queue.clear();
            g.far_retry = None;
            g.far_retry_deferred = false;
            g.viewed.forget_views();
            g.entity_id
        });
        self.respawned(id);
    }
    /// `PlayerList.respawn`, with the command tree left out when `send_tree`
    /// is false: the game then asks the permission nodes in the respawn level.
    /// The credits route keeps the player alive: no respawn_anchor_deplete
    /// sound for consuming a charge, nor a dimension teleport's portal event.
    pub fn respawn_with(
        &mut self,
        i: usize,
        at: [f64; 3],
        rotation: Option<[f32; 2]>,
        ctx: &TickCtx,
        send_tree: bool,
    ) {
        let info = self.spawn_info(i, 0, ctx.sea_level);
        self.anticheat_grace(i, horizon_anticheat::GraceReason::Respawn);
        let credits = self.guests[i].credits_pending;
        if !credits {
            self.prepare_respawn(i);
        }
        self.guests.update(i, |g| {
            if credits {
                if g.dimension != self.config.dimension {
                    g.dimension = self.config.dimension.as_str().into();
                    g.weather_override = None;
                    g.time_override = None;
                    g.claim_blocks = ghost_blocks::ClaimBlocks::entered(&g.dimension);
                    g.lift = None;
                }
                g.level_entered = self.ticks;
                g.credits_pending = false;
                g.landing = false;
                g.load_timeout = super::guest::CLIENT_LOADED_TIMEOUT;
                g.loading = true;
                g.sent_health = None;
                g.reset_sent_exhaustion();
                g.sent_effects.clear();
                g.horizontal_collision = false;
                g.vertical_collision = false;
                g.vertical_collision_below = false;
                if let Some(m) = g.motion.as_deref_mut() {
                    m.collision = Default::default();
                }
            }
            // The client's loading and chunk grace start with the Respawn,
            // not with a possibly long server-side spawn search.
            g.loading_exempt_until = self.ticks + super::guest::LOADING_GRACE;
            g.unsent_exempt_until = self.ticks + super::guest::ARRIVAL_GRACE;
            // ClientPacketListener.handleRespawn: neither KEEP_ATTRIBUTES nor
            // KEEP_NONE copies entity data. Compare against a fresh player,
            // not the last values published to the previous one (#17123).
            g.sent_bed = None;
            g.sent_air = (300, 0.0);
            g.sent_frozen = 0;
            g.sent_shared = 0;
            g.sent_living = Some(0);
            g.sent_pose = crate::pose::Pose::Standing;
            g.sent_main_hand = 1;
            g.sent_skin = 0;
            g.sent_shoulders = [None; 2];
            g.sent_stuck = (0, 0);
            g.sent_score = 0;
            // ServerPlayer.restoreFrom: the game mode again (onUpdateAbilities).
            g.send(&g.abilities_packet());
        });
        if credits {
            // restoreFrom adds each copied effect to the new player.
            self.sync_effects(i);
        }
        self.guests.update(i, |g| {
            // The new player faces the level's respawn direction (snapTo), or
            // the one its TeleportTransition carries.
            [g.yaw, g.pitch] = rotation.unwrap_or(ctx.spawn_angle);
            g.body_yaw = 0.0;
            g.place(at);
            g.send(&C::Respawn(play::Respawn {
                spawn: info,
                // KEEP_ATTRIBUTES only, not a portal's KEEP_ALL_DATA.
                keep: i8::from(credits),
            }));
            // ClientPacketListener.handleRespawn without KEEP_ENTITY_DATA: the client's new player
            // starts with wasSprinting false. (A level change keeps it: the new player sprints on, or
            // says STOP.)
            g.client_sprinting = false;
            // It holds no key either (`LocalPlayer.lastSentInput`, `ServerPlayer.lastClientInput`), and reports
            // its keys only when they differ from none.
            g.input = 0;
            if !credits {
                g.effects = Default::default();
                g.sent_effects.clear();
            }
            g.center = None;
            g.sent_chunks.clear();
            g.far_sent_chunks.clear();
            g.chunk_queue.clear();
            g.far_queue.clear();
            g.far_retry = None;
            g.far_retry_deferred = false;
            g.tracker.clear();
        });
        self.resend_teleport(i, None);
        let spawn = self.default_spawn(ctx.spawn_dimension, ctx.spawn, ctx.spawn_angle);
        self.guests.update(i, |g| {
            g.send(&spawn);
            g.send(&C::ChangeDifficulty(play::ChangeDifficulty {
                difficulty: ctx.difficulty,
                locked: ctx.difficulty_locked,
            }));
            let xp = (g.xp_progress, g.xp_level, g.xp_total);
            g.send(&C::SetExperience(play::SetExperience {
                progress: xp.0,
                level: xp.1,
                total: xp.2,
            }));
            g.sent_xp = (!credits).then_some(xp);
        });
        if credits {
            self.send_active_effects(i);
        }
        self.guests.update(i, |g| {
            // ServerPlayer.sendPostEffects.
            let list = g.post_effects.clone();
            g.post_effects_dirty = false;
            g.send(&C::PostEffects(play::PostEffects { effects: list }));
        });
        self.send_level_info(i, ctx, true);
        if send_tree {
            self.send_permission_level(i);
        } else {
            self.send_level_event(i);
        }
        // ServerLevel.addRespawnedPlayer: the chunk tracking starts again at the player; a mod's
        // view centre ends with the player it was set for.
        self.guests.update(i, |g| {
            g.view_center = None;
            let (cx, cz) = g.chunk();
            g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x: cx,
                z: cz,
            }));
            g.center = None;
            g.center_sent = Some((cx, cz));
            // ServerPlayer.initInventoryMenu.
        });
        self.send_inventory(i);
    }
    /// The level the players are in: the server holds one at a time, and the
    /// hub's packets name it.
    pub fn set_dimension(&mut self, dimension: &str) {
        if self.config.dimension == dimension {
            return;
        }
        // What this level's players were told stays with it.
        let leaving = LevelSync {
            last_clock: self.last_clock,
            last_rate: self.last_rate,
            last_level_clock: self.last_level_clock,
            clock_revision_told: self.clock_revision_told,
            weather: self.weather,
        };
        let entering = self.level_sync.remove(dimension).unwrap_or_default();
        self.level_sync
            .insert(std::mem::take(&mut self.config.dimension), leaving);
        (
            self.last_clock,
            self.last_rate,
            self.last_level_clock,
            self.clock_revision_told,
            self.weather,
        ) = (
            entering.last_clock,
            entering.last_rate,
            entering.last_level_clock,
            entering.clock_revision_told,
            entering.weather,
        );
        self.config.dimension = dimension.to_owned();
        self.refresh_dimension_shape();
    }
    pub(super) fn refresh_dimension_shape(&mut self) {
        let dimension = &self.config.dimension;
        self.dimension_type = self
            .sync
            .id(
                "minecraft:dimension_type",
                self.config.levels.dimension_type(dimension),
            )
            .unwrap_or(0);
        self.encoder
            .set_dimension(self.config.levels.get(dimension));
    }
    /// ServerPlayer.teleport(TeleportTransition) into the level the hub now names
    /// (`set_dimension`): ClientboundRespawnPacket keeping all data, then vanilla's packet order.
    /// Nothing tracked in the old level is removed one by one: the client drops its whole level.
    ///
    /// Through a `portal`, vanilla finds the exit (an End platform, a Nether
    /// portal, a spawn column) before the teleport; here it is found once
    /// the destination has loaded around `at`. Until [`Self::land`] the
    /// client gets no position, so it stays on its level loading screen
    /// instead of showing the player in the air at `at`.
    pub fn change_level(
        &mut self,
        i: usize,
        at: [f64; 3],
        yaw: f32,
        pitch: Option<f32>,
        portal: bool,
        portal_cooldown: i32,
        ctx: &TickCtx,
    ) {
        self.change_level_with(i, at, yaw, pitch, portal, portal_cooldown, ctx, true);
    }
    /// [`Self::change_level`], with the command tree left out when `send_tree` is false: the
    /// game then asks the permission nodes with the player in the new level and sends the tree
    /// itself (`send_commands`).
    pub fn change_level_with(
        &mut self,
        i: usize,
        at: [f64; 3],
        yaw: f32,
        pitch: Option<f32>,
        portal: bool,
        portal_cooldown: i32,
        ctx: &TickCtx,
        send_tree: bool,
    ) {
        if self.guests[i].credits_pending {
            let rotation = [yaw, pitch.unwrap_or(self.guests[i].pitch)];
            self.respawn_with(i, at, Some(rotation), ctx, send_tree);
            return;
        }
        let info = self.spawn_info(i, portal_cooldown, ctx.sea_level);
        self.close_container_for(i);
        self.before_travel(i);
        if self.guests[i].replay.is_some() {
            self.replay_dropped(i);
        }
        let left = self.guests[i].dimension;
        self.guests.update(i, |g| {
            // Out of the old level with its chunks (ChunkMap.removeEntity).
            super::chunk_watch::unwatch_all(&mut self.chunk_watches, g);
            g.dimension = self.config.dimension.as_str().into();
            g.level_entered = self.ticks;
            g.credits_pending = false;
            g.displacements.clear();
            // A mod's collision exclusions were the old level's (arismoko/horizon#3717).
            g.collision_exclusions.clear();
            // A mod's weather and time for the player were the old level's.
            g.weather_override = None;
            g.time_override = None;
            // So were the blocks told under its ground claims, and their repair.
            g.claim_blocks = ghost_blocks::ClaimBlocks::entered(&g.dimension);
            g.lift = None;
            // The load timer is not restarted: vanilla resets the client's loaded state on death and
            // respawn only, and covers a level change with its separate `isChangingDimension` term.
            g.center = None;
            // A mod's view centre named a chunk of the level left.
            g.view_center = None;
            // The client's new player uses nothing (ClientPacketListener.handleRespawn, and the
            // server's stopUsingItem after the change): a Riptide charge, its launch and the use
            // the hub heard were the old one's.
            (g.riptide_charge, g.riptide_launch, g.heard_use) = (None, None, None);
            // Nor does it spin: the replay starts anew at the teleport that places it, without
            // the old player's launch or the old ticks still unplayed (the recorder's keyframe in
            // the new level has none). Its backlog credit goes on.
            super::prediction::LagCredit::park(g, self.ticks);
            g.yaw = yaw;
            if let Some(pitch) = pitch {
                g.pitch = pitch;
            }
            g.place(at);
            g.send(&C::Respawn(play::Respawn {
                spawn: info,
                // ClientboundRespawnPacket.KEEP_ALL_DATA.
                keep: 3,
            }));
        });
        // Its chunks, queues and entities left behind, or kept as a viewed level (arismoko/horizon#3716).
        self.leave_level(i, &left);
        self.guests[i].send(&C::ChangeDifficulty(play::ChangeDifficulty {
            difficulty: ctx.difficulty,
            locked: ctx.difficulty_locked,
        }));
        if send_tree {
            self.send_permission_level(i);
        } else {
            self.send_level_event(i);
        }
        if portal {
            self.guests.update(i, Self::begin_landing);
        } else {
            self.guests.update(i, |g| {
                g.landing = false;
                g.tp_held = false;
            });
            self.resend_teleport(i, None);
        }
        let g = &self.guests[i];
        g.send(&g.abilities_packet());
        self.send_level_info(i, ctx, !portal);
        // PlayerList.sendAllPlayerInfo: the inventory and the held slot.
        self.send_inventory(i);
        let g = &self.guests[i];
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: g.selected as i32,
        }));
        self.send_active_effects(i);
        self.guests.update(i, |g| {
            // ServerPlayer.sendPostEffects.
            let list = g.post_effects.clone();
            g.post_effects_dirty = false;
            g.send(&C::PostEffects(play::PostEffects { effects: list }));
            // lastSentExp, lastSentHealth and lastSentFood; the client's new
            // player starts with the default air and no absorption.
            g.sent_health = None;
            g.reset_sent_exhaustion();
            g.sent_xp = None;
            g.sent_score = 0;
            g.sent_air = (300, 0.0);
            g.sent_frozen = 0;
            g.sent_no_gravity = false;
            // Respawn KEEP_ALL_DATA copies the old player's tracked values,
            // including shared flags. Preserve the publication baseline so a
            // flag cleared after the level change is still sent to that client.
            g.sent_shoulders = [None; 2];
            g.sent_stuck = (0, 0);
            let (cx, cz) = g.chunk();
            g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
                x: cx,
                z: cz,
            }));
            g.center_sent = Some((cx, cz));
        });
    }
    /// The rest of a portal's [`Self::change_level`] once its exit is found:
    /// the position, LEVEL_CHUNKS_LOAD_START (the client's loading screen
    /// closes once its chunk is in) and TeleportTransition.PLAY_PORTAL_SOUND.
    pub fn land(&mut self, i: usize, at: [f64; 3]) {
        {
            let value = false;
            self.guests.update(i, |guest| guest.landing = value);
        }
        self.guests.update(i, |g| g.place(at)); // hold the exit chunk
        self.teleport(i, Some(at));
        let g = &self.guests[i];
        g.send(&C::GameEvent(play::GameEvent {
            event: game_event::LEVEL_CHUNKS_LOAD_START,
            param: 0.0,
        }));
        g.send(&C::LevelEvent(play::LevelEvent {
            kind: 1032,
            pos: [0, 0, 0],
            data: 0,
            global: false,
        }));
    }
}
