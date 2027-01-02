// Included in creatures/mod.rs to preserve its existing module scope.
// Mob creation, natural/chunk spawning, conversions, and spawn finalization.

impl Game<'_> {
    /// Biome facts at `level.getBiome(pos)` (zoomed) for finalizeSpawn and variants.
    pub(in crate::game) fn biome_facts(&self, x: i32, y: i32, z: i32) -> BiomeFacts {
        let Some(id) = self.zoomed_biome_id([x, y, z]) else {
            return BiomeFacts::default();
        };
        biome_facts::biome_facts_of(
            &self.world,
            world_biomes!(self),
            self.res.mob_data(),
            self.dimension_type(),
            id,
        )
    }
    /// Create a mob of `kind` at a position, finalized like a natural spawn.
    pub(in crate::game) fn spawn_mob(
        &mut self,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
        site: SpawnSite,
    ) -> Option<u32> {
        let mob = self.create_mob_reason(kind, at, persistent, site, None)?;
        self.insert_spawned_mob(mob)
    }
    /// [`spawn_mob`](Self::spawn_mob) for a creation that snaps the mob to a
    /// yaw (`snapTo(pos, yaw, 0)`): the facing takes no draw from the level.
    pub(in crate::game) fn spawn_mob_facing(
        &mut self,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
        site: SpawnSite,
        yaw: f32,
    ) -> Option<u32> {
        let mob = self.create_mob_reason(kind, at, persistent, site, Some(yaw))?;
        self.insert_spawned_mob(mob)
    }
    /// Create a mob of `kind` at a position without `finalizeSpawn`'s rolls,
    /// matching vanilla `EntityType.create(level, reason)`.
    pub(in crate::game) fn spawn_mob_raw(
        &mut self,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
    ) -> Option<u32> {
        self.spawn_mob(kind, at, persistent, SpawnSite::Raw)
    }
    /// `SummonCommand` and `SpawnEggItem`: vanilla spawns the mob, but it
    /// never calls `Mob.setPersistenceRequired` for it, so the mob is not
    /// persistent: the despawn rule holds it like any other mob, and only
    /// its NBT can make it persistent.
    pub(in crate::game) fn spawn_mob_spawned(
        &mut self,
        kind: &str,
        at: [f64; 3],
        site: SpawnSite,
    ) -> Option<u32> {
        // Dragons have a separate entity implementation, but eggs use the same spawn path.
        if matches!(kind, "ender_dragon" | "minecraft:ender_dragon") {
            return self.spawn_dragon_spawned(at, site);
        }
        // The spawn is not a natural one (no jockeys, the patrol leader roll
        // stays), but the mob is not persistent: vanilla's SummonCommand
        // never calls setPersistenceRequired. The flag is false from the
        // start, before the mob joins the level, so a mod's own write in the
        // entity_join hook survives it - clearing it after the join would
        // wipe what the hook set (Mob.setPersistenceRequired from
        // entity_join_level).
        self.spawn_mob(kind, at, false, site)
    }
    pub(super) fn create_mob_reason(
        &mut self,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
        site: SpawnSite,
        fixed_yaw: Option<f32>,
    ) -> Option<Mob> {
        let kind = if kind.contains(':') {
            kind.to_owned()
        } else {
            format!("minecraft:{kind}")
        };
        let t = self.res.mob_types().get(&kind).cloned()?;
        self.next_entity += 1;
        // Yaw belongs to the vanilla creation path, independently of whether
        // the fork's SpawnSite allows finalizeSpawn (and its hook).
        let yaw = match (fixed_yaw, site) {
            (Some(yaw), _) => yaw,
            (None, SpawnSite::Finalizing(SpawnReason::Command)) => 0.0,
            (None, SpawnSite::Finalizing(SpawnReason::SpawnItemUse | SpawnReason::Dispenser)) => {
                horizon_client::camera::wrap_degrees(self.world.random.next_float() * 360.0)
            }
            _ => self.world.random.next_float() * 360.0,
        };
        // Entity.random first supplies the UUID, then LivingEntity's initial
        // yaw; species constructor draws continue from that same stream.
        let (own, uuid) = horizon_client::mobs::living_random();
        self.persist.uuids.insert(self.next_entity, uuid);
        let mut mob = Mob::with_random(
            self.next_entity,
            t,
            Vec3::new(at[0], at[1], at[2]),
            yaw,
            own,
        );
        // `EntityType.create`: the mob is constructed before `finalizeSpawn`.
        self.initialize_entity(mod_api::Holder::Entity(mob.id), &kind);
        mob.persistent = persistent;
        match site {
            SpawnSite::Raw => return Some(mob),
            SpawnSite::Finalizing(reason) => match self.finalize_with(&mut mob, reason, None) {
                Finalized::Cancelled => return self.discard_unjoined_mob(mob.id),
                Finalized::Skipped => return Some(mob),
                Finalized::Done => horizon_client::mobs::shulker::finalize_spawn(&mut mob),
            },
            // A plain spawn finalizes as a summoned one (vanilla's /summon
            // and egg path): its few reason-gated arms behave the same.
            SpawnSite::Plain => {
                let difficulty =
                    self.local_difficulty([mob.position.x, mob.position.y, mob.position.z]);
                self.finalize_plain(
                    &mut mob,
                    &difficulty,
                    horizon_client::mobs::spawn_rules::Reason::MobSummoned,
                );
                horizon_client::mobs::shulker::finalize_spawn(&mut mob);
            }
        }
        Some(mob)
    }
    pub(super) fn insert_spawned_mob(&mut self, mob: Mob) -> Option<u32> {
        let id = mob.id;
        self.mobs.push(mob);
        self.native_mobs_joined(self.mobs.len() - 1, false);
        if !self.mobs.iter().any(|m| m.id == id) {
            return None;
        }
        Some(id)
    }
    /// Finalize a converted frog or witch before it joins the level.
    pub(super) fn finalize_converted(&mut self, mob: &mut Mob) {
        // A mod that stops a conversion's finalization leaves the mob as converted.
        self.finalize_with(mob, SpawnReason::Conversion, None);
        mob.persistent = true;
    }
    /// `Mob.convertTo(type, ConversionParams.single(...))`: a new mob of
    /// `kind`, made without spawn finalization unless its conversion asks, takes
    /// its place with what `conversion::single` carries over, and the old
    /// mob's riders move onto it. A zombie that comes out of it rolls
    /// `Zombie.handleAttributes(special, CONVERSION)` (the
    /// `postConversionStep` of its `ConversionTracker`). `pre_checked` skips
    /// `LivingConversionEvent.Pre`, which the lightning asks before it picks
    /// its outcome.
    pub(in crate::game) fn convert_to(
        &mut self,
        from: &Mob,
        kind: &str,
        params: horizon_client::mobs::conversion::Params,
        pre_checked: bool,
        after: impl FnOnce(&mut Self, &mut Mob),
    ) -> Option<u32> {
        // Tick conversions can have been removed from the tick list before
        // their queued event is handled. Restore them until Post has returned.
        match self.mobs.iter_mut().find(|m| m.id == from.id) {
            Some(old) => old.removed = false,
            None => {
                let mut old = from.clone();
                old.removed = false;
                self.mobs.push(old);
            }
        }
        let t = self.res.mob_types().get(kind).cloned()?;
        let mut cancel = false;
        let from_kind = (mod_api::__private::listened(mod_api::HookId::LivingConversionPre)
            || mod_api::__private::listened(mod_api::HookId::LivingConversionPost))
        .then(|| super::native_hooks::mob_kind(from));
        if !pre_checked && let Some(from_kind) = &from_kind {
            self.native_living_conversion_pre(from.id, from_kind, kind, &mut cancel);
        }
        if cancel {
            return None;
        }
        let from = self.mobs.iter().find(|m| m.id == from.id)?.clone();
        self.next_entity += 1;
        let mut mob = Mob::new(self.next_entity, t, from.position, from.yaw);
        horizon_client::mobs::conversion::single(&from, &mut mob, params);
        self.transfer_conversion_identity(from.id, mob.id);
        self.copy_conversion_data(from.id, mob.id);
        if horizon_client::mobs::doors::is_zombie(from.species())
            && horizon_client::mobs::doors::is_zombie(mob.species())
        {
            let at = [from.position.x, from.position.y, from.position.z];
            let special = self.local_difficulty(at).special();
            horizon_client::mobs::finalize::zombie_attributes(
                &mut mob,
                special,
                horizon_client::mobs::spawn_rules::Reason::Conversion,
            );
        }
        match (from.species(), kind) {
            (Species::Tadpole, "minecraft:frog") | (Species::Villager, "minecraft:witch") => {
                self.finalize_converted(&mut mob);
            }
            (Species::Pig, "minecraft:zombified_piglin") => {
                let old = self.mobs.iter_mut().find(|m| m.id == from.id)?;
                horizon_client::mobs::conversion::pig_thunder_hit(old, &mut mob);
            }
            (Species::Hoglin, "minecraft:zoglin")
            | (Species::Piglin | Species::PiglinBrute, "minecraft:zombified_piglin") => {
                mob.add_effect("minecraft:nausea", 200, 0);
            }
            _ => {}
        }
        after(self, &mut mob);
        let id = mob.id;
        self.mobs.push(mob);
        // ConversionType.SINGLE: `to.startRiding(vehicle, false, false)`.
        self.seat_mob(id);
        self.copy_conversion_attachments(from.id, id, kind);
        self.native_mobs_joined(self.mobs.len() - 1, false);
        let transformed = self.mobs.iter().find(|m| m.id == id)?;
        let transformed_kind = from_kind.as_ref().map(|_| transformed.kind.id.clone());
        // Only move passengers once the new mob's join has succeeded.
        for rider in self.mobs.iter_mut() {
            if rider.extra.mount == Some(from.id) {
                rider.extra.mount = Some(id);
            }
        }
        if let (Some(from_kind), Some(transformed_kind)) = (from_kind, transformed_kind) {
            self.native_living_conversion_post(from.id, &from_kind, id, &transformed_kind);
        }
        if let Some(old) = self.mobs.iter_mut().find(|m| m.id == from.id) {
            old.removed = true;
        }
        // The join succeeded: the replacement carries the portal cooldown
        // (copied in `transfer_conversion_identity`), so the source's
        // id-keyed entry goes now.
        self.portals.level.entities.remove(&from.id);
        Some(id)
    }
    /// Default position for a summon command (3 blocks in front of the player).
    pub(in crate::game) fn default_summon_position(&self) -> Result<[f64; 3]> {
        let p = self.player.as_ref().ok_or("no player yet")?;
        let d = view_vector(self.yaw, 0.0);
        Ok([
            p.position.x + d[0] * 3.0,
            p.position.y,
            p.position.z + d[2] * 3.0,
        ])
    }
    /// The `summon` command: spawn a mob in front of the player or at a position.
    pub(in crate::game) fn summon_command_mob(
        &mut self,
        kind: &str,
        at: Option<[f64; 3]>,
        baby: bool,
    ) -> Result<u32> {
        let at = match at {
            Some(a) => a,
            None => self.default_summon_position()?,
        };
        let id = self
            .spawn_mob_spawned(kind, at, SpawnSite::Finalizing(SpawnReason::Command))
            .ok_or_else(|| format!("unknown or unsupported mob {kind}"))?;
        if baby && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            m.extra.age = if m.species() == Species::Sniffer {
                horizon_client::mobs::sniffer::BABY_START_AGE
            } else {
                -24000
            };
        }
        Ok(id)
    }
    /// The `mobs` command: nearby mobs with position, health and running goals.
    pub(in crate::game) fn control_mobs(&self, radius: f64) -> serde_json::Value {
        let center = self.player.as_ref().map_or(Vec3::ZERO, |p| p.position);
        self.control_mobs_at(radius, center)
    }
    pub(in crate::game) fn control_mobs_at(&self, radius: f64, center: Vec3) -> serde_json::Value {
        let list: Vec<serde_json::Value> = self
            .mobs
            .iter()
            .filter(|m| m.distance_sqr(center) <= radius * radius)
            .map(|m| {
                let mut state = serde_json::json!({
                    "id": m.id,
                    "kind": m.kind.id,
                    "pos": [m.position.x, m.position.y, m.position.z],
                    "health": m.health,
                    "baby": m.is_baby(),
                    "target": m.ai.target.map(|t| format!("{t:?}")),
                    "goals": m.ai.goals.running_names(),
                    "held": m.extra.main_hand_id(),
                    "mount": m.extra.mount,
                    "rider": m.extra.rider,
                    // A player's input this tick, and whether it steers.
                    "ridden": m.rider.map(|r| r.steer),
                    "controlled": horizon_client::mobs::equine::controlled(m),
                    "saddled": m.extra.saddled(),
                    "enchants": horizon_client::mobs::gear::gear(m).map(|g| g.slots.iter().map(|s| s.iter().map(|(e, l)| format!("{e}:{l}")).collect::<Vec<_>>()).collect::<Vec<_>>()),
                    "ints": m.extra.ints,
                    "pois": [m.extra.home, m.extra.bed, m.extra.meeting],
                    "profession": m.extra.profession.index(),
                    "targets": m.ai.targets.running_names(),
                    "path": m.ai.nav.path.as_ref().map(|p| p.nodes.len() - p.next.min(p.nodes.len())),
                    "on_ground": m.on_ground,
                    "variant": m.extra.variant,
                    "color": m.extra.color,
                    "sheared": m.extra.sheared,
                    "burning": m.fire_ticks > 0,
                    "size": m.extra.size,
                    "leash": m.extra.leash.map(|h| format!("{h:?}")),
                    "tame": m.extra.tame,
                    "sitting": m.extra.sitting,
                    "temper": if horizon_client::mobs::equine::is_equine(m.species()) {
                        horizon_client::mobs::equine::temper(m)
                    } else { i32::from(m.extra.variant3) },
                    "chested": m.extra.chested,
                });
                // Set apart: one json! with every key goes past the default macro recursion
                // limit, and horizon-client can't raise it (#8169).
                // `sitting` is the saved order; clients only learn the rendered pose.
                state["sitting_pose"] = m.extra.sitting_pose.into();
                state["head"] = m.extra.head_id().into();
                state["body"] = m.extra.body_id().into();
                state["warden"] = serde_json::json!(horizon_client::mobs::warden::describe(m));
                state["villager"] = serde_json::json!(horizon_client::mobs::villager::ext(m).map(|e| serde_json::json!({
                    "food_level": e.food_level,
                    "inventory": e.inventory.iter().map(|s| format!("{}x{}", s.count, s.item)).collect::<Vec<_>>(),
                    "gossips": e.gossips.len(),
                    "last_slept": e.last_slept,
                    "raid": e.raid,
                })));
                state["raider"] = serde_json::json!(horizon_client::mobs::raider::state(m).map(|s| serde_json::json!({
                    "raid": s.raid_id,
                    "wave": s.wave,
                    "leader": s.patrol_leader,
                    "patrolling": s.patrolling,
                    "patrol_target": s.patrol_target,
                    "vehicle": m.extra.mount,
                })));
                // Drawn seated (Entity.isPassenger).
                state["passenger"] = m.extra.passenger.into();
                state["guardian_beam"] = serde_json::json!(horizon_client::mobs::guardian::beam(m, 0.0));
                state
            })
            .collect();
        serde_json::json!({ "count": self.mobs.len(), "near": list, "projectiles": self.creatures.projectiles.len() })
    }
    /// `getHeight(Heightmap.Types.MOTION_BLOCKING_NO_LEAVES, x, z)`: one above
    /// the highest block in its tag or holding a fluid.
    pub(in crate::game) fn motion_top(&self, x: i32, z: i32) -> i32 {
        self.motion_top_in(&self.world, x, z)
    }
    /// [`Self::motion_top`] in any open level's world (in place or parked).
    pub(in crate::game) fn motion_top_in(
        &self,
        world: &horizon_client::world::World,
        x: i32,
        z: i32,
    ) -> i32 {
        use horizon_world::{heightmap::HeightmapType, worldgen::terrain::TerrainBlockStates};
        let properties = &self.pack.assets.properties;
        (world.shape.min_y..world.shape.max_y())
            .rev()
            .find(|&y| {
                HeightmapType::MotionBlockingNoLeaves
                    .is_opaque(properties.heightmap_state(world.block(x, y, z)))
            })
            .map_or(world.shape.min_y, |y| y + 1)
    }
    /// What the generator finalizes this level's structure mobs with.
    pub(in crate::game) fn share_spawn_conditions(&self) {
        if let Some(terrain) = self.end.locator() {
            terrain.set_spawn_conditions(self.difficulty_id() as u8, self.world.day_time);
        }
    }
    /// `Mob.finalizeSpawn` behind `FinalizeSpawnEvent`: the one fire point for
    /// the mobs the game spawns where vanilla calls `finalizeSpawn`. The class's
    /// follow-ups (raider flags and the like) are part of `finalizeSpawn`, so a
    /// site skips them on [`Finalized::Skipped`].
    pub(in crate::game) fn finalize_with(
        &mut self,
        mob: &mut Mob,
        reason: SpawnReason,
        spawner: Option<mod_api::SpawnSource>,
    ) -> Finalized {
        let mut group = None;
        let (outcome, difficulty) = self.finalize_spawn_event(mob, reason, spawner, &mut group);
        if outcome == Finalized::Done {
            self.finalize_grouped(mob, &difficulty, reason, group);
        }
        outcome
    }
    /// `Mob.finalizeSpawn`'s event, the half listeners own: they hear the
    /// spawn, cancel it, take it over, set its difficulty, edit the mob
    /// through its lend and change the pack's `group`, which finalization then
    /// reads. The decision and the difficulty the spawn finalizes with come
    /// back together.
    pub(in crate::game) fn finalize_spawn_event(
        &self,
        mob: &mut Mob,
        reason: SpawnReason,
        spawner: Option<mod_api::SpawnSource>,
        group: &mut Option<Group>,
    ) -> (Finalized, spawning::LocalDifficulty) {
        let at = [mob.position.x, mob.position.y, mob.position.z];
        let difficulty = self.local_difficulty(at);
        if !mod_api::__private::listened(mod_api::HookId::FinalizeSpawn) {
            return (Finalized::Done, difficulty);
        }
        let kind = mob.kind.id.clone();
        self.finalize_spawn_lent(&kind, at, reason, spawner, difficulty, Some(mob), group)
    }
    /// `Mob.getMaxSpawnClusterSize` as the entity parts of the finalized `mob`'s type answer it
    /// (`EntityPart::spawn_cluster_size`), asked with `mob` lent as it stands before it joins the
    /// level: the first part in dispatch order to answer wins, and none answering leaves vanilla's
    /// `vanilla` to the spawner. A type with no part costs one table lookup. Server-side.
    pub(in crate::game) fn spawn_cluster_size(
        &self,
        mob: &mut Mob,
        reason: SpawnReason,
        spawner: Option<mod_api::SpawnSource>,
        vanilla: u32,
    ) -> Option<u32> {
        if !mod_api::__private::has_entity_parts() {
            return None;
        }
        let parts = mod_api::__private::entity_parts();
        let kind = mob.kind.id.clone();
        let list = parts.entity_parts(&kind);
        if list.is_empty() {
            return None;
        }
        let at = [mob.position.x, mob.position.y, mob.position.z];
        self.lend_unspawned(&kind, at, Some(mob), |lent, _| {
            list.iter().find_map(|attached| {
                let _guard =
                    mod_api::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
                        id: attached.mod_id(),
                        hook: "spawn_cluster_size",
                        part: Some(attached.type_name()),
                    });
                attached
                    .part()
                    .spawn_cluster_size(self, lent, reason, spawner, vanilla)
            })
        })
    }
    /// The shared finalization decision for a mob type the game keeps apart
    /// from mobs (the dragon), before the entity joins the level: its lend has
    /// a kind and a position and no mob.
    pub(in crate::game) fn finalize_spawn_at(
        &self,
        kind: &str,
        at: [f64; 3],
        reason: SpawnReason,
        spawner: Option<mod_api::SpawnSource>,
    ) -> (Finalized, spawning::LocalDifficulty) {
        let difficulty = self.local_difficulty(at);
        if !mod_api::__private::listened(mod_api::HookId::FinalizeSpawn) {
            return (Finalized::Done, difficulty);
        }
        self.finalize_spawn_lent(kind, at, reason, spawner, difficulty, None, &mut None)
    }
    /// Fires `finalize_spawn` with `mob` lent to it and the group data as the
    /// API's; a group the listener changed comes back as the game's.
    pub(super) fn finalize_spawn_lent(
        &self,
        kind: &str,
        at: [f64; 3],
        reason: SpawnReason,
        spawner: Option<mod_api::SpawnSource>,
        difficulty: spawning::LocalDifficulty,
        mob: Option<&mut Mob>,
        group: &mut Option<Group>,
    ) -> (Finalized, spawning::LocalDifficulty) {
        let mut heard = mod_api::Difficulty::from(difficulty);
        let (mut spawn_cancelled, mut skip) = (false, false);
        let given = group
            .as_ref()
            .and_then(|g| super::native_unspawned_mob::native_spawn_group(g, self.lend_epoch()));
        let mut native_group = given.clone();
        self.lend_unspawned(kind, at, mob, |mob, edits| {
            self.native_finalize_spawn(mod_api::__private::FinalizeSpawnCall {
                dimension: self.dim.id(),
                kind,
                reason,
                pos: at,
                spawner,
                difficulty: &mut heard,
                spawn_cancelled: &mut spawn_cancelled,
                mob,
                edits,
                group: &mut native_group,
                cancel: &mut skip,
            });
        });
        if native_group != given {
            *group = native_group
                .as_ref()
                .and_then(super::native_unspawned_mob::spawn_group);
        }
        if spawn_cancelled {
            return (Finalized::Cancelled, difficulty);
        }
        if skip {
            return (Finalized::Skipped, difficulty);
        }
        (Finalized::Done, heard.into())
    }
    /// `ServerLevel.getCurrentDifficultyAt` in the level in place.
    pub(in crate::game) fn local_difficulty(&self, at: [f64; 3]) -> spawning::LocalDifficulty {
        let moon = self.moon_brightness_at(&self.world, self.dim, at);
        self.local_difficulty_with_moon(at, moon)
    }
    /// [`Self::local_difficulty`] with its moon brightness already sampled (it
    /// depends only on the loaded chunk's biome at `at`, the clocks and the
    /// weather, so a caller sampling many positions of one tick can reuse it
    /// per biome).
    pub(in crate::game) fn local_difficulty_with_moon(
        &self,
        at: [f64; 3],
        moon: Option<f32>,
    ) -> spawning::LocalDifficulty {
        let dimension = self.dimension_type();
        local_difficulty_in(
            &self.world,
            dimension,
            at,
            self.named_clock_time("minecraft:overworld"),
            moon,
        )
    }
    /// `ServerLevel.getMoonBrightness(at)` in `world` of the level `dimension`: the
    /// `visual/moon_phase` environment attribute sampled at `at` (a timeline
    /// track reads the clock it names, a biome layer the biome stored there),
    /// through `MOON_BRIGHTNESS_PER_PHASE`. None where the chunk at `at` is
    /// not loaded, matching the difficulty's own gate. The environment is the
    /// level's own (a custom level's registered one, not the Overworld's for
    /// want of a dimension-type table) and the biome is read through the
    /// world's biome table, whose ids the chunks store.
    pub(in crate::game) fn moon_brightness_at(
        &self,
        world: &horizon_client::world::World,
        dimension: Dim,
        at: [f64; 3],
    ) -> Option<f32> {
        use horizon_world::dimension_type::MOON_BRIGHTNESS_PER_PHASE;
        use horizon_world::environment_attributes::Value;
        let (x, y, z) = (
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        );
        let chunk = world.chunks.get(&(x >> 4, z >> 4))?;
        let info = world_biomes!(self).get(chunk.biome(x, y, z));
        let (environment, _, _) = self.level_environment_in(world, dimension);
        let attributes = environment.biome(&info.name).unwrap_or(&info.attributes);
        let weather = if std::ptr::eq(world, &self.world) {
            self.weather_levels(1.0)
        } else {
            (0.0, 0.0)
        };
        let value = environment.value_at(
            "visual/moon_phase",
            &|name: &str| self.named_clock_time(name),
            weather,
            Some(attributes),
            Some(attributes),
        )?;
        // `MoonPhase.index` of the sampled name, `FULL_MOON` (0) for the
        // attribute's default and anything unrecognized.
        let phase = match &value {
            Value::Other(name) => match name.as_str() {
                Some("waning_gibbous") => 1,
                Some("third_quarter") => 2,
                Some("waning_crescent") => 3,
                Some("new_moon") => 4,
                Some("waxing_crescent") => 5,
                Some("first_quarter") => 6,
                Some("waxing_gibbous") => 7,
                _ => 0,
            },
            _ => 0,
        };
        Some(MOON_BRIGHTNESS_PER_PHASE[phase])
    }
    /// Generation's animals for the chunks generated since, once lit: chunk
    /// generation places them whether the level ticks or not.
    pub(in crate::game) fn spawn_fresh_chunks(&mut self) {
        if !self.world.chunks.has_fresh() {
            return;
        }
        let fresh = (self.world.chunks).fresh_keys_ordered_where(|c| c.fresh && c.lit);
        for key in fresh {
            let spawn = (self.world.chunks.get(&key)).is_some_and(|c| !c.no_original_mobs);
            self.world.chunks.mutate_chunk(key, |c| {
                Arc::make_mut(c).fresh = false;
            });
            self.world.chunks.remove_fresh(&key);
            // A stand-in's saved chunk had its own, which are stored beside it: more would join
            // them on every visit.
            if spawn && !self.is_stand_in(key) {
                self.spawn_generation_creatures(key.0, key.1);
            }
        }
    }
    pub(super) fn apply_setup(&mut self, id: u32, setup: &SpawnSetup) {
        // `EvokerSummonSpellGoal.performSpellCasting` (Evoker.java:256,269-271):
        // each summoned vex joins its summoner's scoreboard team, when the
        // summoner has one, before the vex enters the level. `owner_mob` is
        // that summoner; like a conversion's team transfer
        // (`transfer_conversion_identity`), the team is read here, where the
        // scoreboard lives, because the mob tick that emitted the spawn has
        // no scoreboard of its own.
        let summon_team = setup.owner_mob.and_then(|owner| {
            if !self.mobs.iter().any(|m| m.id == owner && m.id != id)
                || !self.mobs.iter().any(|m| m.id == id)
            {
                return None;
            }
            self.load_scoreboard();
            let owner_name = horizon_client::save::uuid_text(self.uuid_for(owner));
            let team = self
                .score
                .board
                .players_team(&owner_name)
                .map(|t| t.name.clone())?;
            let vex_name = horizon_client::save::uuid_text(self.uuid_for(id));
            Some((vex_name, team))
        });
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        if setup.baby {
            m.extra.age = -24000;
        }
        if setup.nausea {
            m.add_effect("minecraft:nausea", 200, 0);
        }
        if setup.size > 0 {
            m.extra.size = setup.size;
        }
        m.yaw = setup.yaw;
        m.body_yaw = setup.yaw;
        m.head_yaw = setup.yaw;
        m.velocity = Vec3::new(setup.velocity[0], setup.velocity[1], setup.velocity[2]);
        if let Some(h) = setup.health {
            m.health = h;
        }
        if let Some(v) = setup.variant {
            if m.species() == horizon_client::mobs::Species::Rabbit {
                horizon_client::mobs::rabbit::set_variant(m, v);
            } else {
                m.extra.variant = v;
            }
        }
        if let Some(owner) = setup.owner_mob {
            m.extra.counter2 = owner as i32;
        }
        if let Some(home) = setup.home {
            m.extra.home = Some(home);
        }
        if let Some(life) = setup.life {
            m.extra.egg_time = life;
        }
        if let Some((vex_name, team)) = &summon_team {
            self.score.board.add_to_team(vex_name, team);
        }
    }
}

/// `ServerLevel.getCurrentDifficultyAt` in `world`: the difficulty, the
/// overworld clock's `clock_total` (`Level.getOverworldClockTime`, shared by
/// every level as in vanilla, not this level's own `day_time`), and the
/// inhabited time and moon of the chunk at `at` (both 0 when it isn't
/// loaded). `moon` is the sampled `visual/moon_phase` brightness
/// (`ServerLevel.getMoonBrightness`) where the caller could sample it; a lane
/// without the game passes None and the dimension's moon timeline at the
/// overworld clock answers instead.
pub(in crate::game) fn local_difficulty_in(
    world: &horizon_client::world::World,
    dimension: &horizon_world::dimension_type::DimensionFacts,
    at: [f64; 3],
    clock_total: i64,
    moon: Option<f32>,
) -> spawning::LocalDifficulty {
    use horizon_world::food::Difficulty;
    let base = match world.health_rules.difficulty {
        Difficulty::Peaceful => 0,
        Difficulty::Easy => 1,
        Difficulty::Normal => 2,
        Difficulty::Hard => 3,
    };
    let key = ((at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4);
    let (inhabited, moon) = if world.chunks.contains_key(&key) {
        (
            world.inhabited.get(&key).copied().unwrap_or(0),
            moon.unwrap_or_else(|| dimension.moon_brightness(clock_total)),
        )
    } else {
        (0, 0.0)
    };
    spawning::LocalDifficulty::new(base, clock_total, inhabited, moon)
}
