// End crystal placement, dragon respawn sequence, and spike rebuilding.

/// Respawning the dragon with end crystals on the exit portal
/// (`EndCrystalItem.useOn`, `EnderDragonFight.tryRespawn`, `DragonRespawnStage`).
impl Game<'_> {
    /// `EndCrystalItem.useOn`'s checks, which are the same on a client level:
    /// obsidian or bedrock clicked, air above it, and no entity in the 1x2x1 room.
    /// SUCCESS when they hold, FAIL otherwise.
    pub(super) fn end_crystal_fits(&self, hit: &super::Hit) -> bool {
        let name = &self
            .res
            .facts()
            .get(self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]))
            .name;
        if !matches!(&**name, "minecraft:obsidian" | "minecraft:bedrock") {
            return false;
        }
        let above = [hit.pos[0], hit.pos[1] + 1, hit.pos[2]];
        if !self
            .res
            .facts()
            .is_air(self.world.block(above[0], above[1], above[2]))
        {
            return false;
        }
        let (x, y, z) = (
            f64::from(above[0]),
            f64::from(above[1]),
            f64::from(above[2]),
        );
        let room = Aabb::new(Vec3::new(x, y, z), Vec3::new(x + 1.0, y + 2.0, z + 1.0));
        !self.entity_in(room)
    }
    /// `EndCrystalItem.useOn`: on obsidian or bedrock with a free cell above
    /// holding no entity (its FAIL is a `false`).
    pub(super) fn place_end_crystal(
        &mut self,
        hit: &super::Hit,
        stack: &horizon_client::items::ItemStack,
    ) -> bool {
        if &*stack.item != "minecraft:end_crystal" || !self.end_crystal_fits(hit) {
            return false;
        }
        let above = [hit.pos[0], hit.pos[1] + 1, hit.pos[2]];
        let (x, y, z) = (
            f64::from(above[0]),
            f64::from(above[1]),
            f64::from(above[2]),
        );
        let at = Vec3::new(x + 0.5, y, z + 0.5);
        let time = Crystal::initial_time(at, self.clock.still());
        // EndCrystal's constructor takes an id from the entity counter, so
        // the crystal is an entity a command can name (`@e[type=end_crystal]`).
        self.next_entity += 1;
        let crystal_id = self.next_entity;
        self.crystals.push(Crystal {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: crystal_id,
            position: at,
            show_bottom: false,
            time,
            beam: None,
            invulnerable: false,
            fire_ticks: 0,
            fall: (false, 0.0),
            motion: Vec3::ZERO,
            rotation: [0.0, 0.0],
        });
        if self.lan.as_ref().is_some_and(|h| h.hub.recorder_active()) {
            let cpos = at.components();
            let placer_conn = self.lan_acting;
            let (host_uuid, host_entity) = self.recorded_host();
            if let Some(host) = self.lan.as_mut() {
                let (placer_uuid, placer_entity, placer_part) = placer_conn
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
                let (placer_uuid, placer_entity) = if placer_conn.is_none() {
                    (host_uuid, host_entity)
                } else {
                    (placer_uuid, placer_entity)
                };
                let dim = host.hub.config.dimension.clone();
                let targets: Vec<u32> = host
                    .hub
                    .guests
                    .iter()
                    .filter(|g| {
                        Some(g.conn) == placer_conn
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
                    let other = if Some(conn) == placer_conn {
                        None
                    } else {
                        placer_part.clone()
                    };
                    host.hub.record_combat_event(
                        conn,
                        horizon_client::lan::prediction::window::CombatEventKind::CrystalPlace {
                            crystal_id,
                            pos: cpos,
                            support: hit.pos,
                            placer_uuid,
                            placer_entity,
                        },
                        Some(hit.pos),
                        other,
                    );
                }
            }
        }
        // EndCrystalItem.useOn: ENTITY_PLACE at the block above, by the player.
        self.post_block_game_event("minecraft:entity_place", above, self.sculk_actor(), None);
        self.world.mark_dirty((above[0] >> 4, above[2] >> 4));
        if self.dimension_type().has_ender_dragon_fight {
            self.try_respawn();
        }
        if !self.creative {
            self.consume_held();
        }
        // ItemStack.useOn counts the use.
        self.award_stat("used", &stack.item, 1);
        self.swing_arm();
        true
    }
    /// `EndCrystal.kill` (`/kill`): the crystal is removed, without a blast
    /// (`Entity.kill` does not hurt it).
    pub(super) fn kill_crystal(&mut self, id: u32) {
        if let Some(i) = self.crystals.iter().position(|c| c.id == id) {
            let c = self.crystals[i].clone();
            let has_fight = self.dimension_type().has_ender_dragon_fight;
            let respawn = has_fight && self.fight.respawn.is_some() && self.is_respawn_crystal(&c);
            if has_fight {
                self.crystal_destroyed(&c, None, respawn);
            }
            self.crystals.retain(|crystal| crystal.id != id);
            self.entity_killed_event([c.position.x, c.position.y, c.position.z], false);
        }
    }
    /// Any entity touching `room` (`Level.getEntities(null, box)`): every kind,
    /// no spectators, none removed (`Entity.setRemoved` leaves the level at once).
    pub(super) fn entity_in(&self, room: Aabb) -> bool {
        use super::entity::{Entity as _, with_entity};
        let touches = |b: Aabb| b.intersects(room);
        let extents = |(lo, hi): ([f64; 3], [f64; 3])| {
            Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )
        };
        self.fight_players().iter().any(|p| !p.spectator && touches(p.bounds))
            || self.crystals.iter().any(|c| touches(c.bounds()))
            // Level.getEntities also checks each dragon and each dragon part.
            || self.dragon.iter().any(|d| {
                touches(d.whole_box()) || (0..8).any(|i| touches(d.part_box(i)))
            })
            || self.paintings.iter().any(|p| touches(extents(p.bounds())))
            || self.item_frames.iter().any(|f| touches(extents(f.bounds())))
            || self.cushions.iter().any(|c| touches(extents(c.bounds())))
            || self.entity_handles().any(|h| {
                with_entity!(self, h, e => !e.is_removed()
                    // Another player on a connected client is one of the mobs.
                    && !e.is_spectator()
                    && !self.dragon.iter().any(|d| d.id == e.id())
                    && touches(e.bounds()))
            })
            || self.unlisted_entity_in(room)
    }
    /// [`Self::entity_in`] for the kinds outside the entity lists, and a connected client's
    /// own copies of the ones it keeps apart. The sizes are `EntityType`'s; a cloud's is
    /// `AreaEffectCloud.getDimensions`.
    fn unlisted_entity_in(&self, room: Aabb) -> bool {
        let meets = |at: [f64; 3], width: f32, height: f32| {
            let at = Vec3::new(at[0], at[1], at[2]);
            super::entity_sizes::make_bounding_box(at, width, height).intersects(room)
        };
        let knot = |fence: [i32; 3]| {
            let at = horizon_client::mobs::leash::knot_state(fence);
            meets(at.position.components(), 0.375, 0.5)
        };
        // Gone at once (`Entity.setRemoved`), before its list drops it.
        let here = |target: Target| !self.target_removed(&target);
        self.fishing_hooks_here()
            .any(|(h, _)| h.bounds().intersects(room) && here(Target::Hook(h.id())))
            || self
                .remote_hooks
                .iter()
                .any(|h| h.bounds().intersects(room))
            || self
                .resident_entities
                .knots
                .iter()
                .any(|k| knot(k.fence) && here(Target::Knot(k.id)))
            || self.remote_knots.values().any(|&fence| knot(fence))
            || self
                .fangs
                .list
                .iter()
                .any(|f| meets(f.pos, 0.5, 0.8) && here(Target::Fangs(f.id)))
            || self
                .breath_clouds
                .iter()
                .any(|c| meets(c.at, c.radius * 2.0, 0.5) && here(Target::Cloud(c.id)))
            || self
                .potions
                .clouds
                .iter()
                .any(|c| meets(c.at, c.radius * 2.0, 0.5))
            || self
                .ominous_spawners
                .iter()
                .any(|s| meets(s.position, 0.25, 0.25) && here(Target::Spawner(s.id)))
            || self
                .potions
                .thrown
                .iter()
                .any(|t| meets(t.position.components(), 0.25, 0.25))
            || self
                .end
                .eye_motions()
                .any(|(_, _, at)| meets(at.to_array(), 0.25, 0.25))
            || self.bolts.iter().any(|b| meets(b.at, 0.0, 0.0))
            || self.interactions.iter().any(|(&id, i)| {
                self.client_interaction_bounds(id as u32, i)
                    .intersects(room)
            })
            || self
                .text_displays
                .values()
                .any(|d| meets(d.position().to_array(), 0.0, 0.0))
            || self.others.iter().any(|o| {
                let there = match &o.interaction {
                    Some(i) => i.bounds(o.position).intersects(room),
                    None => {
                        let size = self.registered_entity_dimensions(&o.kind);
                        let [w, h] = size.unwrap_or_default();
                        meets(o.position.components(), w, h)
                    }
                };
                there && here(Target::Other(o.id))
            })
    }
    /// `EnderDragonFight.tryRespawn`: a crystal on each side of the portal.
    pub(super) fn try_respawn(&mut self) -> bool {
        self.load_fight();
        if !self.fight.killed || self.fight.respawn.is_some() {
            return false;
        }
        let origin = match self.fight.exit_portal {
            Some(o) => o,
            None => {
                let _ = self.activate_exit_portal();
                match self.fight.exit_portal {
                    Some(o) => o,
                    None => return false,
                }
            }
        };
        let mut found = Vec::new();
        for d in [[0, -1], [0, 1], [-1, 0], [1, 0]] {
            // new AABB(center.relative(direction, 3)): the block cube.
            let cell = [origin[0] + d[0] * 3, origin[1] + 1, origin[2] + d[1] * 3];
            let lo = Vec3::new(f64::from(cell[0]), f64::from(cell[1]), f64::from(cell[2]));
            let hits: Vec<u32> = self
                .crystals
                .iter()
                .filter(|c| {
                    let p = c.position;
                    p.x + 1.0 > lo.x
                        && p.x - 1.0 < lo.x + 1.0
                        && p.y + 2.0 > lo.y
                        && p.y < lo.y + 1.0
                        && p.z + 1.0 > lo.z
                        && p.z - 1.0 < lo.z + 1.0
                })
                .map(|c| c.id)
                .collect();
            if hits.is_empty() {
                return false;
            }
            found.extend(hits);
        }
        // respawnDragon: the podium goes back to end stone, then inactive.
        for y in origin[1] - 1..=origin[1] + 3 {
            for z in origin[2] - 3..=origin[2] + 3 {
                for x in origin[0] - 3..=origin[0] + 3 {
                    let name = self.block_name_at([x, y, z]);
                    if matches!(&*name, "minecraft:bedrock" | "minecraft:end_portal") {
                        let _ = self.set_state_named([x, y, z], "minecraft:end_stone", &[]);
                    }
                }
            }
        }
        let _ = self.place_podium(origin, false);
        self.fight.respawn = Some((Respawn::Start, 0));
        // `EntityReference.of(crystal)`: each crystal by its UUID.
        self.fight.respawn_crystals = found
            .into_iter()
            .map(|id| RespawnCrystal::Uuid(self.uuid_for(id)))
            .collect();
        self.fight.dirty = true;
        self.fire_dragon_respawn_stage_hook(mod_api::DragonRespawnStage::Start);
        true
    }
    fn block_name_at(&self, p: [i32; 3]) -> std::sync::Arc<str> {
        self.res
            .facts()
            .get(self.world.block(p[0], p[1], p[2]))
            .name
            .clone()
    }
    /// `respawnCrystals.contains(EntityReference.of(crystal))`.
    fn is_respawn_crystal(&self, c: &Crystal) -> bool {
        let uuid = self.persist.uuids.get(&c.id).copied();
        self.fight.respawn_crystals.iter().any(|r| r.is(c, uuid))
    }
    fn respawn_beams(&mut self, target: Option<[i32; 3]>) {
        let ids: Vec<u32> = self
            .crystals
            .iter()
            .filter(|c| self.is_respawn_crystal(c))
            .map(|c| c.id)
            .collect();
        for c in &mut self.crystals {
            if ids.contains(&c.id) {
                c.beam = target;
            }
        }
    }
    /// `LevelEvent 3001`: the dragon's growl over the island.
    fn respawn_growl(&mut self) {
        let pitch = 0.8 + self.world.random.next_float() * 0.3;
        self.audio.play(
            "minecraft:entity.ender_dragon.growl",
            Some([0.5, 128.5, 0.5]),
            64.0,
            pitch,
        );
    }
    fn set_respawn(&mut self, stage: Option<Respawn>) {
        self.fight.respawn = stage.map(|s| (s, 0));
        self.fight.dirty = true;
        if let Some(stage) = stage {
            self.fire_dragon_respawn_stage_hook(stage.to_mod_api());
        }
    }
    /// `EnderDragonFight.tick` with a respawn in progress.
    fn tick_respawn(&mut self) {
        let Some((stage, time)) = self.fight.respawn else {
            return;
        };
        // The references that still find their crystal.
        let alive = self.crystals.iter().any(|c| self.is_respawn_crystal(c));
        if !alive {
            self.abort_respawn();
            return;
        }
        if let Some(r) = self.fight.respawn.as_mut() {
            r.1 += 1;
        }
        const CENTER: [i32; 3] = [0, 128, 0];
        match stage {
            Respawn::Start => {
                self.respawn_beams(Some(CENTER));
                self.set_respawn(Some(Respawn::Preparing));
            }
            Respawn::Preparing => {
                if time < 100 {
                    if matches!(time, 0 | 50..=52) || time >= 95 {
                        self.respawn_growl();
                    }
                } else {
                    self.set_respawn(Some(Respawn::Pillars));
                }
            }
            Respawn::Pillars => {
                let (start, end) = (time % 40 == 0, time % 40 == 39);
                if !(start || end) {
                    return;
                }
                let spikes = horizon_world::worldgen::end_spike::spikes_for_seed(self.level.seed);
                let index = (time / 40) as usize;
                if let Some(spike) = spikes.get(index) {
                    if start {
                        self.respawn_beams(Some([
                            spike.center_x,
                            spike.height + 1,
                            spike.center_z,
                        ]));
                    } else {
                        self.rebuild_spike(spike);
                    }
                } else if start {
                    self.set_respawn(Some(Respawn::Summoning));
                }
            }
            Respawn::Summoning => {
                if time >= 100 {
                    self.finish_respawn();
                } else if time >= 80 || (1..5).contains(&time) {
                    self.respawn_growl();
                } else if time == 0 {
                    self.respawn_beams(Some(CENTER));
                }
            }
        }
    }
    /// SUMMONING_PILLARS at the end of a beam: the spike is cleared, blown up
    /// and grown again with a guarded crystal.
    fn rebuild_spike(&mut self, spike: &horizon_world::worldgen::end_spike::EndSpike) {
        let (cx, cz, h) = (spike.center_x, spike.center_z, spike.height);
        let air = self.pack.assets.registry.default_state("minecraft:air");
        let Some(air) = air else {
            return;
        };
        for y in h - 10..=h + 10 {
            for z in cz - 10..=cz + 10 {
                for x in cx - 10..=cx + 10 {
                    if !self.res.facts().is_air(self.world.block(x, y, z)) {
                        let _ = self.level_set([x, y, z], air);
                    }
                }
            }
        }
        // DragonRespawnStage.SUMMONING_PILLARS: ExplosionInteraction.BLOCK.
        let interaction =
            self.destroy_type(horizon_client::gamerules::vanilla::BLOCK_EXPLOSION_DROP_DECAY);
        let _ = self.server_explode(
            [f64::from(cx) + 0.5, f64::from(h), f64::from(cz) + 0.5],
            5.0,
            interaction,
            false,
        );
        // EndSpikeFeature.placeSpike with crystal_invulnerable and the beam.
        let r = spike.radius;
        for z in cz - r..=cz + r {
            for y in 0..=h + 10 {
                for x in cx - r..=cx + r {
                    let (dx, dz) = (f64::from(x - cx), f64::from(z - cz));
                    if dx * dx + dz * dz <= f64::from(r * r + 1) && y < h {
                        if &*self.block_name_at([x, y, z]) != "minecraft:obsidian" {
                            let _ = self.set_state_named([x, y, z], "minecraft:obsidian", &[]);
                        }
                    } else if y > 65 && !self.res.facts().is_air(self.world.block(x, y, z)) {
                        let _ = self.level_set([x, y, z], air);
                    }
                }
            }
        }
        if spike.guarded {
            for dx in -2i32..=2 {
                for dz in -2i32..=2 {
                    for dy in 0..=3 {
                        let top = dy == 3;
                        if !(dx.abs() == 2 || dz.abs() == 2 || top) {
                            continue;
                        }
                        let x_edge = dx.abs() == 2 || top;
                        let z_edge = dz.abs() == 2 || top;
                        self.set_bars(
                            [cx + dx, h + dy, cz + dz],
                            [
                                x_edge && dz != -2,
                                x_edge && dz != 2,
                                z_edge && dx != -2,
                                z_edge && dx != 2,
                            ],
                        );
                    }
                }
            }
        }
        let at = Vec3::new(f64::from(cx) + 0.5, f64::from(h + 1), f64::from(cz) + 0.5);
        self.crystals
            .retain(|c| c.position.distance_squared(at) > 0.01);
        let time = Crystal::initial_time(at, self.clock.still());
        self.crystals.push(Crystal {
            beam: Some([0, 128, 0]),
            invulnerable: true,
            ..Crystal::new(0, at, true, time)
        });
        let _ = self.set_state_named([cx, h, cz], "minecraft:bedrock", &[]);
        let _ = self.set_state_named([cx, h + 1, cz], "minecraft:fire", &[]);
        self.world.mark_dirty((cx >> 4, cz >> 4));
    }
    /// Iron bars connected north, south, west and east.
    fn set_bars(&mut self, pos: [i32; 3], sides: [bool; 4]) {
        let registry = &self.pack.assets.registry;
        let Some(mut state) = registry
            .default_state("minecraft:iron_bars")
            .and_then(|d| registry.state(d).cloned())
        else {
            return;
        };
        for (name, on) in ["north", "south", "west", "east"].into_iter().zip(sides) {
            state
                .properties
                .insert(name.into(), if on { "true" } else { "false" }.into());
        }
        if let Ok(id) = registry.resolve(&state) {
            let _ = self.level_set(pos, id);
        }
    }
    /// `resetSpikeCrystals`: spike crystals lose their beams and protection.
    pub(super) fn reset_spike_crystals(&mut self) {
        let spikes = horizon_world::worldgen::end_spike::spikes_for_seed(self.level.seed);
        for c in &mut self.crystals {
            let on_spike = spikes.iter().any(|s| {
                (c.position.x - f64::from(s.center_x) - 0.5).abs() <= f64::from(s.radius)
                    && (c.position.z - f64::from(s.center_z) - 0.5).abs() <= f64::from(s.radius)
                    && c.position.y >= f64::from(s.height)
            });
            if on_spike {
                c.invulnerable = false;
                c.beam = None;
            }
        }
    }
    /// `EnderDragonFight.createNewDragon`: over the podium, holding pattern, a random yaw.
    /// It becomes the fight's dragon (`dragonUUID = dragon.getUUID()`).
    fn create_new_dragon(&mut self) -> u32 {
        let yaw = self.world.random.next_float() * 360.0;
        let seed = random_source::unique_seed();
        let mut dragon = Dragon::new(Vec3::new(0.0, 128.0, 0.0), yaw, seed);
        dragon.join = horizon_client::join_seq::JoinSeq::next();
        dragon.id = self.next_entity + 1;
        dragon.phase = Phase::Holding {
            path: None,
            target: None,
            clockwise: false,
        };
        self.next_entity += 9;
        let id = dragon.id;
        self.dragon.push(dragon);
        self.fight.dragon_uuid = Some(self.uuid_for(id));
        self.fight.dirty = true;
        id
    }
    /// `EnderDragonFight.findOrCreateDragon`: the End's first living dragon
    /// becomes the fight's, or a new one is made.
    fn find_or_create_dragon(&mut self) {
        match self.dragon.iter().find(|d| d.alive()).map(|d| d.id) {
            Some(id) => {
                self.fight.dragon_uuid = Some(self.uuid_for(id));
                self.fight.dirty = true;
            }
            None => {
                if self.fight.dragon_uuid.is_some() {
                    log::warn!(
                        "End fight: replacing missing dragon after {} unseen ticks",
                        self.fight.dragon_unseen
                    );
                }
                self.create_new_dragon();
            }
        }
    }
    /// `EnderDragonFight.scanState`, for a world from before the fight was
    /// saved: an active exit portal means the dragon was killed before. A
    /// living dragon there (the first one) is the fight's, unless there is no active portal:
    /// then it is removed for a new one.
    fn scan_state(&mut self) {
        let active = self.end_portal_active();
        self.fight.previously_killed = active;
        match self.dragon.iter().find(|d| d.alive()).map(|d| d.id) {
            Some(id) => {
                self.fight.dragon_uuid = Some(self.uuid_for(id));
                self.fight.killed = false;
                if !active {
                    // `Entity.discard`: `Scoreboard.entityRemoved`, before the UUID is forgotten.
                    self.score_destroyed_vehicle_once(id);
                    self.remove_resident_dragon(id);
                    self.fight.dragon_uuid = None;
                }
            }
            None => self.fight.killed = true,
        }
        if !self.fight.previously_killed && self.fight.killed {
            self.fight.killed = false;
        }
    }
    /// The dragon acted on is the End fight's own (`EnderDragon.dragonFight`,
    /// set only for the dragon whose UUID is the fight's `dragonUUID`).
    pub(super) fn is_fight_dragon(&self) -> bool {
        self.dragon
            .as_ref()
            .is_some_and(|d| self.fight_dragon_id() == Some(d.id))
    }
    /// The END stage: the portal crystals blow up (no block damage) and a
    /// new dragon takes over.
    fn finish_respawn(&mut self) {
        // Portal crystals are not on spikes; clear their revival beams before
        // the spike reset and before they are removed (vanilla resetEndCrystals).
        self.respawn_beams(None);
        self.reset_spike_crystals();
        self.fight.respawn = None;
        let list = std::mem::take(&mut self.fight.respawn_crystals);
        for r in list {
            if let Some(i) = self
                .crystals
                .iter()
                .position(|c| r.is(c, self.persist.uuids.get(&c.id).copied()))
            {
                let c = self.crystals.remove(i);
                self.world.mark_dirty((
                    c.position.x.floor() as i32 >> 4,
                    c.position.z.floor() as i32 >> 4,
                ));
                let _ = self.server_explode_from(
                    [c.position.x, c.position.y, c.position.z],
                    6.0,
                    super::explosion::BlockInteraction::Keep,
                    false,
                    super::explosion::ExplosionSource::default()
                        .with_silence(self.entity_silent(c.id))
                        .with_entity(c.id, "minecraft:end_crystal"),
                );
            }
        }
        self.fight.killed = false;
        // setRespawnStage(END): the new dragon is summoned for every player
        // of the fight (the boss bar's players: alive within 192 blocks).
        let id = self.create_new_dragon();
        let view = self
            .dragon
            .get(id)
            .map(|d| horizon_client::advancements::EntityView {
                kind: "minecraft:ender_dragon".to_owned(),
                position: [d.position.x, d.position.y, d.position.z],
                ..Default::default()
            });
        if let Some(view) = view {
            self.for_each_player(|g| {
                let near = g.player.as_ref().is_some_and(|p| {
                    !p.health.dead_or_dying()
                        && p.position.x.powi(2)
                            + (p.position.y - 128.0).powi(2)
                            + p.position.z.powi(2)
                            <= 192.0 * 192.0
                });
                if near {
                    g.trigger_entity("minecraft:summoned_entity", "entity", &view);
                }
            });
        }
        self.fight.dirty = true;
        self.count_crystals();
        self.fire_dragon_respawn_stage_hook(mod_api::DragonRespawnStage::End);
    }
    /// `EnderDragonFight.abortRespawnSequence`. Only spike crystals are reset
    /// (`resetSpikeCrystals`): the portal crystals still alive keep the beam
    /// the last stage gave them, as vanilla clears it only on success.
    fn abort_respawn(&mut self) {
        self.fight.respawn = None;
        self.fight.respawn_crystals.clear();
        self.reset_spike_crystals();
        let _ = self.activate_exit_portal();
        self.fight.dirty = true;
    }
    /// Run the healing-beam search without waiting for a random tick.
    #[cfg(test)]
    pub(super) fn choose_test_healing_crystal(&mut self) {
        let at = self.dragon.as_ref().unwrap().position;
        self.dragon.as_mut().unwrap().nearest_crystal = self.nearest_crystal_to(at);
    }

    /// `EnderDragon.checkCrystals`' search: the nearest crystal whose box
    /// meets the dragon's box grown by 32.
    fn nearest_crystal_to(&self, p: Vec3) -> Option<horizon_client::join_seq::JoinSeq> {
        // The dragon's 16 by 8 box.
        let reach = Aabb::new(
            Vec3::new(p.x - 8.0, p.y, p.z - 8.0),
            Vec3::new(p.x + 8.0, p.y + 8.0, p.z + 8.0),
        )
        .inflate(Vec3::new(32.0, 32.0, 32.0));
        self.crystals
            .iter()
            .filter(|c| {
                // An end crystal's 2 by 2 box.
                reach.intersects(Aabb::new(
                    Vec3::new(c.position.x - 1.0, c.position.y, c.position.z - 1.0),
                    Vec3::new(c.position.x + 1.0, c.position.y + 2.0, c.position.z + 1.0),
                ))
            })
            .min_by(|a, b| {
                let da = (a.position.x - p.x).powi(2)
                    + (a.position.y - p.y).powi(2)
                    + (a.position.z - p.z).powi(2);
                let db = (b.position.x - p.x).powi(2)
                    + (b.position.y - p.y).powi(2)
                    + (b.position.z - p.z).powi(2);
                da.total_cmp(&db)
            })
            .map(|c| c.join)
    }
}
