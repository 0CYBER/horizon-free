//! `GameLevel` bridge helpers, block loot, item drops, and block-state mutations.

use super::*;

pub(super) fn write_level_for_role(
    level: &mut Level,
    dir: &std::path::Path,
    role: execution_role::ExecutionRole,
) -> Result<()> {
    if role.writes_singleplayer_player() {
        level.write(dir)
    } else {
        level.write_without_player(dir)
    }
}

/// [`write_level_for_role`] without the final level file write: the build, for the game's
/// metadata writer.
pub(super) fn build_level_for_role(
    level: &mut Level,
    dir: &std::path::Path,
    role: execution_role::ExecutionRole,
) -> Result<horizon_client::save::LevelDat> {
    if role.writes_singleplayer_player() {
        level.build_dat(dir, true, false, false)
    } else {
        level.build_dat(dir, false, false, false)
    }
}

impl Game<'_> {
    /// Joins an item only after drop hooks have seen its constructor's motion.
    pub(super) fn add_item_entity_prepared(
        &mut self,
        mut stack: ItemStack,
        position: [f64; 3],
        velocity: Option<[f64; 3]>,
        pickup_delay: u32,
        random: Option<spill::ItemRandom>,
    ) -> Option<(u32, [f64; 3])> {
        // `ExplorationMapFunction.run` searches from the roll's ORIGIN: the broken block or
        // the entity, which is where its drop appears.
        if !self.search_loot_maps(&mut stack, Some(position)) {
            return None;
        }
        let (id, velocity) =
            self.try_push_item_entity(stack, position, velocity, pickup_delay, random)?;
        self.join_item_entity(id, position);
        Some((id, velocity))
    }
    /// The block entity at `pos` saved with its id and position
    /// (`saveWithFullMetadata`), or the saved one Horizon keeps as loaded:
    /// what a broken block's loot sees as `LootContextParams.BLOCK_ENTITY`.
    pub(super) fn loot_block_entity(
        &self,
        pos: [i32; 3],
        block: &str,
    ) -> Option<horizon_core::nbt::Tag> {
        let key = (pos[0], pos[1], pos[2]);
        let Some(entity) = self.world.block_entities.get(&key) else {
            return spill::saved_entity(&self.world, pos);
        };
        // The model encode alone drops the fields Horizon keeps outside it (a
        // container's `components`/`lock`, another type's unmodelled keys);
        // merge the tag it was loaded with back in, as a chunk save does.
        let source = self.world.block_entity_source(key);
        Some(horizon_client::save::full_block_entity_data(
            key,
            entity,
            block,
            source,
            self.world.block_name(key),
            self.world.block_lock(key),
        ))
    }
    /// `CampfireBlock.isSmokeyPos` at `pos` from this game's own readers:
    /// a loot place is captured for every roll, so it must not build a
    /// `MobWorld` (and its mob/team view) to ask.
    pub(in crate::game) fn smokey_at(&self, pos: [i32; 3]) -> bool {
        horizon_client::beehive::smokey_with_source(
            pos,
            |x, y, z| &self.res.facts().get(self.world.block(x, y, z)).name,
            |x, y, z, key| {
                self.pack
                    .assets
                    .registry
                    .state(self.world.block(x, y, z))
                    .and_then(|s| s.properties.get(key))
                    .map(String::as_str)
            },
            |tag, block| {
                self.items()
                    .block_tags
                    .get(tag)
                    .is_some_and(|s| s.contains(block))
            },
            |x, y, z| {
                let mut scene = horizon_client::collisions::SceneCollisions {
                    world: &self.world,
                    binding: self.collision,
                    subject: None,
                };
                self.collision
                    .collision_shape_with_context(
                        &mut scene,
                        self.world.block(x, y, z),
                        horizon_core::position::BlockPos::new(x, y, z),
                        &horizon_world::collision_context::CollisionContext::empty(false),
                    )
                    .map(|shape| {
                        let offset = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
                        shape.boxes().iter().map(|b| b.move_by(offset)).collect()
                    })
                    .unwrap_or_default()
            },
            |x, y, z| self.mod_smokey_source(x, y, z),
        )
    }
    /// Where a loot roll at `origin` happens, for a mod's own loot kinds:
    /// the block entity it may copy from, the block and light facts at the
    /// origin (`LocationPredicate`), and this level as
    /// `LootContext.getLevel` gives it (`Level.isRaining`: rain above 0.2;
    /// `isThundering`: thunder above 0.9; neither where `canHaveWeather` is
    /// false: a level with a ceiling or no sky light, or the End).
    pub(super) fn loot_place_at(
        &self,
        origin: [f64; 3],
        block_entity: Option<horizon_core::nbt::Tag>,
    ) -> horizon_world::loot::LootPlace {
        self.loot_place_with_block(origin, block_entity, None)
    }

    /// `EnvironmentAttributeSystem.BiomeLayer`: all numeric attributes
    /// use the noise biome, at the floored origin, without interpolation.
    pub(super) fn loot_biome(
        &self,
        [x, y, z]: [i32; 3],
    ) -> Option<&horizon_client::biome::BiomeInfo> {
        let chunk = self.world.chunks.get(&(x >> 4, z >> 4))?;
        Some(world_biomes!(self).get(chunk.biome(x, y, z)))
    }

    pub(super) fn loot_level(
        &self,
        biome: Option<&horizon_client::biome::BiomeInfo>,
    ) -> horizon_world::loot::LootLevel {
        let (environment, weather, _) = self.level_environment_in(&self.world, self.dim);
        let providers = world_providers!(self);
        horizon_world::loot::LootLevel {
            dimension: self.dim.id().to_owned(),
            game_time: self.world.game_time,
            day_time: self.world.day_time,
            raining: weather.0 > 0.2,
            thundering: weather.1 > 0.9,
            clocks: self.loot_clocks(),
            int_providers: providers.shared_ints(),
            float_providers: providers.shared_floats(),
            environment: Some(environment.loot_environment(weather, biome)),
        }
    }
    /// `loot_place_at` for the roll of a block that is gone from the world
    /// (broken, blown up): `at_state` is the state it had, which the origin's
    /// block facts report in place of what the level holds there now.
    pub(super) fn loot_place_with_block(
        &self,
        origin: [f64; 3],
        block_entity: Option<horizon_core::nbt::Tag>,
        at_state: Option<BlockStateId>,
    ) -> horizon_world::loot::LootPlace {
        // `BlockEntity.collectComponents` for a block predicate's `components`.
        let block_entity_components = block_entity.as_ref().map(|tag| {
            horizon_core::nbt::Tag::Compound(crate::block_entity_item::collected_components(tag))
        });
        let pos = origin.map(|v| v.floor() as i32);
        let biome = self.loot_biome(pos);
        // `Level.isLoaded`: outside the build height or in an unloaded chunk
        // there is no block, light or fluid to read; those facts stay unset
        // so a predicate asking for them fails instead of reading the air and
        // full light an absent chunk falls back to. A caller that passes the
        // state a block broke with keeps it.
        let loaded = self.world.is_loaded_at(pos[0], pos[1], pos[2]);
        // A broken block's own drops still name it after the removal, so the
        // caller passes the state it broke; every other roll reads the block
        // it started on.
        let state = at_state.or_else(|| loaded.then(|| self.world.block(pos[0], pos[1], pos[2])));
        let facts = state.map(|state| self.res.facts().get(state));
        let packed = loaded.then(|| self.world.light(pos[0], pos[1], pos[2]));
        // `Level.getFluidState` at the origin: a known block with no
        // fluid is the captured empty fluid; no known block (unloaded,
        // no supplied state) leaves it uncaptured so a fluid predicate
        // fails there, as `FluidPredicate` does unloaded.
        let fluid = facts.map(|facts| match facts.fluid {
            crate::blocks::Fluid::Water => "minecraft:water".to_owned(),
            crate::blocks::Fluid::Lava => "minecraft:lava".to_owned(),
            _ => "minecraft:empty".to_owned(),
        });
        horizon_world::loot::LootPlace {
            origin: Some(origin),
            block_entity,
            block_entity_components,
            level: Some(self.loot_level(biome)),
            // `Level.getBiome` at ORIGIN: the chunk holds the biome even
            // outside the build height, so only a missing chunk has none.
            biome: biome.map(|b| b.name.clone()),
            block: state.map(|state| horizon_world::loot::LootBlockState {
                name: self.res.facts().get(state).name.to_string(),
                properties: self
                    .pack
                    .assets
                    .registry
                    .state(state)
                    .map(|s| s.properties.clone())
                    .unwrap_or_default(),
            }),
            // Level.getMaxLocalRawBrightness: block light, or sky light less
            // the sky darkening.
            light: packed.map(|packed| {
                let sky = i32::from(packed >> 4);
                i32::from(packed & 15).max(sky - self.sky_darken())
            }),
            can_see_sky: packed.map(|packed| packed >> 4 >= 15),
            fluid,
            // Read from the block at the origin (or the state a broken
            // block left): captured exactly where `state` was read.
            fluid_captured: state.is_some(),
            // `StructureManager.getStructureAt` / `getStructureWithPieceAt`
            // at the origin: which structures' start boxes reach it, and
            // whether one of their pieces covers it too.
            structures: loaded.then(|| {
                self.structures_reaching(pos)
                    .into_iter()
                    .map(|(name, piece)| horizon_world::loot::LootStructure { name, piece })
                    .collect()
            }),
            // `CampfireBlock.isSmokeyPos` at the origin's block, as the
            // advancement predicate view reads it.
            smokey: loaded.then(|| self.smokey_at(pos)),
        }
    }
    /// `Block.getDrops` for a block a player breaks: the block's loot table
    /// with the player as `this`, drawing from its server random sequence
    /// (`LootContext.Builder.create`), else the level random. The roll's
    /// origin is the block's centre and `block_entity` the entity it had, with `implicit` the
    /// components a mod block entity added (`mod_entity_components`) before it was removed.
    pub(super) fn block_loot_at(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        held: Option<&ItemStack>,
        block_entity: Option<horizon_core::nbt::Tag>,
        implicit: Option<horizon_core::nbt::Compound>,
    ) -> Vec<ItemStack> {
        let dynamic = self.pending.dynamic(pos, &self.items().component_defaults);
        let mut place =
            self.loot_place_with_block(pos.map(|v| f64::from(v) + 0.5), block_entity, Some(state));
        api_values::add_implicit_components(&mut place.block_entity_components, implicit);
        let (_, entity) = self.native_clicker();
        let mut drops = horizon_world::loot::with_native_loot_place(place, || {
            let roll = horizon_client::items::BlockLootRoll {
                held,
                dynamic: &dynamic,
                breaker: true,
                ..Default::default()
            };
            self.roll_block_loot(pos, state, Some(entity as u32), roll)
        });
        let player = self.native_acting_id();
        self.native_block_loot(pos, state, Some(player), held, None, &mut drops);
        drops
    }
    /// `Player.drop`: the statistics and a thrown item entity in front of the player.
    pub(crate) fn player_drop(&mut self, thrown: ItemStack) -> Option<u32> {
        if thrown.count == 0 || &*thrown.item == "minecraft:air" {
            return None;
        }
        let eye = self.eye_position()?;
        // LivingEntity.drop: every drop swings the main hand, a menu's
        // THROW and a creative tab's drop included.
        self.swing_hand(Hand::Main, SwingAnimation::DEFAULT);
        // ServerPlayer.drop: the drop statistics, only when an item entity came of it.
        let (item, count) = (thrown.item.clone(), thrown.count as i32);
        let dropped = self.throw_from_eyes(thrown, eye, false, true)?;
        self.award_stat("dropped", &item, count);
        self.award_custom_stat("drop", 1);
        Some(dropped)
    }
    /// `Player.drop(stack, false, thrown_from_hand)`: the stack thrown from the eyes along the
    /// view, the main hand swinging for every drop (`LivingEntity.drop`; `PREDICTED` only keeps
    /// the swing from being sent back to the player who made it). `thrown_from_hand` names the
    /// player as the thrower, as the drop key does. The item's id, none for an empty stack or a
    /// toss a mod canceled.
    pub(crate) fn drop_stack_from_eyes(
        &mut self,
        stack: ItemStack,
        thrown_from_hand: bool,
    ) -> Option<u32> {
        let eye = self.drop_origin(&stack)?;
        self.throw_from_eyes(stack, eye, false, thrown_from_hand)
    }

    pub(super) fn drop_origin(&mut self, stack: &ItemStack) -> Option<[f64; 3]> {
        if stack.count == 0 || &*stack.item == "minecraft:air" {
            return None;
        }
        self.swing_hand(Hand::Main, SwingAnimation::DEFAULT);
        self.eye_position()
    }
    /// The UUID of the player acting: the guest whose turn it is, else the host.
    pub(crate) fn acting_player_uuid(&mut self) -> [i32; 4] {
        match self.lan_acting_uuid {
            Some(guest) => horizon_client::lan::playerdata::uuid_ints(guest),
            None => self.level.ensure_player_uuid(),
        }
    }
    /// `Entity.doWaterSplashEffect` for a dropped item. The client draws the
    /// bubble and splash particles (`Level.addParticle` is empty on a server).
    /// The server plays `entity.generic.splash` (`Entity.playSound`); a
    /// client's `playSeededSound` ignores that call.
    pub(crate) fn apply_item_splash(&mut self, splash: horizon_client::entities::ItemSplash) {
        use horizon_client::entities::ItemSplash;
        let client = self.options.execution_role.is_client();
        match splash {
            ItemSplash::Sound { at, volume, pitch } if !client => {
                self.audio
                    .play("minecraft:entity.generic.splash", Some(at), volume, pitch);
            }
            ItemSplash::Particle {
                bubble,
                at,
                velocity,
            } if client => {
                use horizon_client::particles::{ParticleOptions, ParticleType};
                let kind = if bubble {
                    ParticleType::Bubble
                } else {
                    ParticleType::Splash
                };
                self.particles
                    .add(&ParticleOptions::simple(kind), at, velocity);
            }
            _ => {}
        }
    }
    /// `Block.fallOn` for item `id`, which fell `distance` onto the block at `on`
    /// (`Entity.checkFallDamage`): a mod block's `fall_on` Part hears it, through the same
    /// `block_contact::fall` as a player's and a mob's landing. An item takes no fall damage.
    /// Nothing is lent or built unless a Part of that block listens.
    pub(super) fn item_fall_on(
        &mut self,
        id: u32,
        on: horizon_core::position::BlockPos,
        distance: f64,
    ) {
        let state = self.world.block(on.x, on.y, on.z);
        if !horizon_client::block_contact::fall_listens(state) {
            return;
        }
        let mut lent = horizon_client::health::LentLevel::take(&mut self.world);
        // A native fall_on Part can unwind. Keep the persistent level carrier
        // outside the callback's temporary views, and return its progressed state
        // before propagating the original panic. This does not restore the item batch.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut level = horizon_client::health::DamageLevel::lent(
                &self.world,
                &self.pack.assets.registry,
                &mut lent,
                Some(world_items!(self)),
                Some(&self.pack.block_registries),
                &self.damage_hooks,
            );
            let contact = horizon_client::block_contact::Contact {
                entity: id as i32,
                kind: "minecraft:item",
                state,
                position: on,
            };
            let _ = horizon_client::block_contact::fall(&mut level, contact, distance, 0.0);
        }));
        lent.give_back(&mut self.world);
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    }
    /// The item entities `tick_dropped_items` took out, back in the level,
    /// before those its hooks spawned meanwhile (`addFreshEntity` appends).
    /// They keep their join numbers; the spawned ones got theirs on joining.
    pub(super) fn put_back_dropped(
        &mut self,
        items: horizon_client::join_seq::JoinList<ItemEntity>,
    ) {
        self.dropped.restore(
            items,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
    }
    /// Run vanilla block behaviour against the world through `LevelAccess`.
    pub(super) fn with_level<R>(
        &mut self,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        self.with_level_players(true, f)
    }
    /// [`with_level`](Self::with_level) for a question about the level alone (the weather, a biome, the
    /// blocks) that reads no entity and writes nothing: the guests of the level are not listed (their boxes,
    /// fire places, hooks and open menus stay empty). The rain check of every player each tick asked through
    /// `with_level`, which walked every guest several times for each player.
    pub(crate) fn with_level_alone<R>(
        &mut self,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        self.with_level_players(false, f)
    }
    /// `with_level` for a placement from `stack`, which the mod blocks asked whether they may be
    /// replaced (`can_be_replaced`) then see. It is copied only when one of them listens.
    pub(crate) fn with_placed_stack<R>(
        &mut self,
        stack: &ItemStack,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        let placed = mod_api::__private::has_part_hook(mod_api::HookId::CanBeReplaced)
            .then(|| stack.clone());
        self.with_level(|behaviours, level, ticks| {
            level.placed_stack = placed;
            f(behaviours, level, ticks)
        })
    }
    /// Read-only `GameLevel` view for dry-run queries (such as `LevelRef::state_for_placement`):
    /// shares `GameLevel` construction with [`with_level`](Self::with_level), but skips entity/trigger/
    /// container snapshots and `ensure_stateful_entity_table`, passes `&GameLevel` and `&Ticks` shared,
    /// and never drains queued spills, LAN particles, or native sounds.
    pub(crate) fn with_level_dry<R>(
        &mut self,
        f: impl FnOnce(&Behaviours, &GameLevel<'_>, &Ticks) -> R,
    ) -> R {
        let open_containers: Vec<(i32, i32, i32)> = Vec::new();
        let golem_chests: Vec<(i32, i32, i32)> = Vec::new();
        self.with_level_inner(
            LevelViewSnapshots {
                player_box: None,
                guest_boxes: Default::default(),
                building_player_boxes: None,
                player_collision: None,
                cart_boxes: Vec::new(),
                arrow_boxes: Vec::new(),
                fire_players: Vec::new(),
                trigger_hooks: Vec::new(),
                trigger_extras: Vec::new(),
                open_containers: &open_containers,
                golem_chests: &golem_chests,
            },
            |behaviours, level, ticks| f(behaviours, level, ticks),
        )
        .0
    }
    pub(super) fn with_level_players<R>(
        &mut self,
        players: bool,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        self.ensure_stateful_entity_table();
        // Spectators ignore block triggers (Entity.isIgnoringBlockTriggers).
        let spectator = self.spectator();
        let triggers_blocks = !spectator && !self.current_staff_vanished();
        let player_box = self.player.as_ref().filter(|_| triggers_blocks).map(|p| {
            let w = f64::from(p.dimensions.width) / 2.0;
            (
                [p.position.x - w, p.position.y, p.position.z - w],
                [
                    p.position.x + w,
                    p.position.y + f64::from(p.dimensions.height),
                    p.position.z + w,
                ],
            )
        });
        let player_collision = self.player.as_ref().filter(|_| !spectator).map(|p| {
            let main_hand = self.inventory.get(self.selected).and_then(Option::as_ref);
            PlayerCollision {
                y: p.position.y,
                descending: p.velocity.y < 0.0,
                fall_distance: p.fall_distance,
                main_hand_item: main_hand.map_or_else(
                    || Arc::from("minecraft:air"),
                    |stack| Arc::clone(&stack.item),
                ),
                main_hand_count: main_hand.map_or(0, |stack| stack.count as i32),
                leather_boots: worn_boots::leather_boots(&self.armor),
            }
        });
        let cart_boxes = self
            .carts
            .iter()
            .map(|c| {
                let bounds = c.bounds();
                (
                    bounds.min_position().components(),
                    bounds.max_position().components(),
                )
            })
            .collect();
        let arrow_boxes = self
            .creatures
            .projectiles
            .iter()
            .filter(|p| p.arrow.is_some())
            .map(|p| p.position)
            .chain(self.tridents.iter().map(|t| t.position))
            .map(|at| {
                let b = horizon_client::arrows::arrow_bounds(at);
                (b.min_position().components(), b.max_position().components())
            })
            .collect();
        let (guest_boxes, guest_fire, guest_hooks, guest_containers) = if players {
            self.lan_level_guests()
        } else {
            Default::default()
        };
        let building_player_boxes = (players && self.lan_acting.is_some())
            .then(|| self.lan_building_boxes.boxes(self.dim, self.lan.as_ref()));
        let fire_players: Vec<[f64; 3]> = self
            .player
            .iter()
            .filter(|_| triggers_blocks)
            .map(|p| [p.position.x, p.position.y, p.position.z])
            .chain(guest_fire)
            .collect();
        let mut trigger_hooks: Vec<(Aabb, bool)> = fishing::hook_in(&self.hook, self.dim)
            .into_iter()
            .map(|h| (h.bounds(), h.applies_block_effects()))
            .collect();
        trigger_hooks.extend(guest_hooks);
        // EntityType.LIGHTNING_BOLT: 0 x 0.
        let trigger_extras: Vec<Aabb> = self
            .bolts
            .iter()
            .map(|b| {
                let at = Vec3::new(b.at[0], b.at[1], b.at[2]);
                Aabb::new(at, at)
            })
            .collect();
        // `ContainerOpenersCounter.getEntitiesWithContainerOpen`: the players
        // whose menu still holds a container of the block at a position. A
        // double chest answers for both halves (`ChestBlockEntity$1` takes a
        // `CompoundContainer`), and a spectator's menu counts for nothing.
        let mut open_containers: Vec<(i32, i32, i32)> = Vec::new();
        for key in self
            .container
            .into_iter()
            .filter(|_| triggers_blocks)
            .chain(guest_containers)
        {
            open_containers.push(key);
            if let Some(other) = self.chest_other_half(key) {
                open_containers.push(other);
            }
        }
        // CopperGolem.hasContainerOpen: the chest a golem opened, and its other half.
        let mut golem_chests: Vec<(i32, i32, i32)> = Vec::new();
        for &key in self.world.chest_openers.keys() {
            golem_chests.push(key);
            golem_chests.extend(self.chest_other_half(key));
        }
        let (result, client_block_changes) = self.with_level_inner(
            LevelViewSnapshots {
                player_box,
                guest_boxes,
                building_player_boxes,
                player_collision,
                cart_boxes,
                arrow_boxes,
                fire_players,
                trigger_hooks,
                trigger_extras,
                open_containers: &open_containers,
                golem_chests: &golem_chests,
            },
            f,
        );
        for (pos, old, new) in client_block_changes {
            self.deferred_client_block_changed(pos, old, new);
        }
        self.flush_spill();
        if self.lan.is_some() {
            self.flush_lan_particles();
            self.flush_native_sounds();
        }
        result
    }
    pub(super) fn with_level_inner<R>(
        &mut self,
        snapshots: LevelViewSnapshots<'_>,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> (R, Vec<(BlockPos, BlockStateId, BlockStateId)>) {
        let darken = self.sky_darken();
        let (rain, thunder) = self.weather_levels(1.0);
        let dimension = self.dim.level();
        let rules = self.level_rules();
        let native_authoritative = self.native_authoritative();
        // The selection `level_environment_in` makes, by field so the level
        // below can still borrow the world mutably: a server's own stack for
        // a remote level, else any active test timelines or bound world
        // environment for this dimension's type, else the built-in environment.
        let type_id = &self.dimension_type_of(self.dim).id;
        let environment = match &self.remote {
            Some(remote) => remote.level_environment.as_ref().map(|own| &own.base),
            None => self
                .test_timelines
                .get(&self.dim)
                .map(|(_, env)| env)
                .or_else(|| {
                    self.world_tables
                        .as_ref()?
                        .bound
                        .environment(self.dim.id(), type_id)
                }),
        }
        .unwrap_or_else(|| match self.dim {
            Dim::Overworld => self.res.environment(),
            Dim::Extra(_) => horizon_client::environment::Environment::for_level(
                self.dim.id(),
                self.res.environment(),
            ),
            Dim::Nether => self.res.nether_environment(),
            Dim::End => self.res.end_environment(),
        });
        // The clocks a timeline layer may read: the active and End clocks and
        // every clock this world has met, at this tick's totals.
        let mut clock_times: Vec<(&str, i64)> =
            Vec::with_capacity(self.ui.command_clocks.len() + 2);
        let active = if self.ui.active_clock.is_empty() {
            // `OVERWORLD_CLOCK` (game/interface/chat.rs).
            "minecraft:overworld"
        } else {
            &self.ui.active_clock
        };
        clock_times.push((active, self.named_clock_time(active)));
        clock_times.push((
            "minecraft:the_end",
            self.named_clock_time("minecraft:the_end"),
        ));
        for name in self.ui.command_clocks.keys() {
            clock_times.push((name, self.named_clock_time(name)));
        }
        let other_entities = entity::entity_lists_of!(self, without_carts);
        let state_transforms = self.state_transforms();
        let providers = world_providers!(self);
        let mut level = GameLevel {
            provenance_mint: provenance_mint::MintHost::new(self.lan.as_ref(), self.dim),
            cake_probe: false,
            cake_requested: std::cell::Cell::new(false),
            cake_answer: None,
            placed_stack: None,
            api_level: self.level(self.dim.id()),
            command_block_transition: None,
            positions: piston_carry_state::PositionState {
                gateways: &mut self.be_anims.gateway_servers,
                hoppers: &mut self.block_activity.hoppers,
            },
            border: self.border.geometry(),
            redstone_experiments: self
                .level
                .enabled_features
                .iter()
                .any(|feature| feature == "minecraft:redstone_experiments"),
            exploits: self.exploits,
            cart_boxes: snapshots.cart_boxes,
            item_frames: &self.item_frames,
            carts: &mut self.carts,
            arrow_boxes: snapshots.arrow_boxes,
            other_entities,
            crystals: &self.crystals,
            trigger_hooks: snapshots.trigger_hooks,
            trigger_extras: snapshots.trigger_extras,
            world: &mut self.world,
            client_random: self.particles.level_random(),
            facts: self.res.facts(),
            collision: self.collision,
            events: &mut self.level_events,
            queued_explosions: &mut self.queued_explosions,
            dimension,
            darken,
            environment,
            clock_times,
            int_providers: providers.shared_ints(),
            float_providers: providers.shared_floats(),
            weather_levels: (rain, thunder),
            raining: rain > 0.2,
            thundering: thunder > 0.9,
            enabled_features: self
                .remote
                .as_ref()
                .map_or(&self.level.enabled_features, |remote| &remote.features),
            player_box: snapshots.player_box,
            guest_boxes: snapshots.guest_boxes,
            building_player_boxes: snapshots.building_player_boxes,
            player_collision: snapshots.player_collision,
            biomes: world_biomes!(self),
            seed: self.level.seed,
            behaviours: self.res.behaviours(),
            items: world_items!(self),
            synced_tags: self
                .remote
                .as_ref()
                .map(|r| horizon_protocol::registry::SyncedNames {
                    builtin: &r.builtin,
                    dynamic: &r.registries,
                }),
            recipes: world_recipes!(self),
            // A client rolls no loot (LootTable.getRandomItems needs a
            // ServerLevel): it doesn't load the tables on its game thread.
            loot: if self.remote.is_some() {
                None
            } else {
                self.server_loot.get()
            },
            registry: &self.pack.assets.registry,
            block_registries: &self.pack.block_registries,
            block_tables: native_block_states::BlockTables {
                registry: &self.pack.assets.registry,
                block_registries: &self.pack.block_registries,
                facts: self.res.facts(),
                behaviours: self.res.behaviours(),
                items: world_items!(self),
                tag_items: world_tag_items!(self),
                motion: self.motion,
                collision: self.collision,
                suffocation: match &self.world_tables {
                    Some(t) => &t.suffocation,
                    None => self.res.suffocation(),
                },
                mob_data: self.res.rest.get().map(|rest| &rest.mob_data),
                mob_types: self.res.rest.get().map(|rest| &rest.mob_types),
                stations: match &self.world_tables {
                    Some(t) => &t.stations,
                    None => self.res.stations(),
                },
                profession_declarations: self.mods.profession_declarations.get().map(Vec::as_slice),
                state_transforms,
            },
            rules,
            difficulty: i32::from(self.ui.difficulty),
            fire_players: snapshots.fire_players,
            rand_sequences: &mut self.rand_sequences,
            pending: &mut self.pending,
            spill: &mut self.spill,
            tickets: self.tickets.levels(),
            command_harness_scheduled_tick_range: self.command_harness_scheduled_tick_range,
            random_tick_sections: &mut self.random_tick_sections,
            lid_openers: &mut self.block_activity.lid_openers,
            open_containers: snapshots.open_containers,
            golem_chests: snapshots.golem_chests,
            client_side: self.remote.is_some(),
            client_block_changes: Vec::new(),
            native_authoritative,
            native_player: self.lan_acting_uuid,
            native_player_entity: self.lan_acting_entity.map(|id| id as i32),
            debug: self.world_debug,
            native_sounds: &mut self.creatures.lan_sounds,
            loop_context: &self.loop_context,
            native_particles: &mut self.creatures.lan_particles,
            sound_seeds: self.lan.as_ref().map(|host| &host.hub),
            drop_tool: None,
            drop_entity: None,
            drop_breaker_at: None,
            drop_into: None,
        };
        let result = f(self.res.behaviours(), &mut level, &mut self.block_ticks);
        (result, level.client_block_changes)
    }
    /// [`with_level`](Self::with_level) for a callback that does something only at a block of `class`
    /// (a bell's, a big dripleaf's or a target block's projectile hit: each answers `false` or `None` at
    /// any other block, which is `R::default()`). The block is read first, and the level (with every
    /// player of it listed, each time) is built only when the block is of that class. Where the call is
    /// left out, what `with_level` does around its callback is done all the same: the stateful entity
    /// table before, the spill and the queued particles and sounds after.
    pub(crate) fn with_level_at_class<R: Default>(
        &mut self,
        pos: [i32; 3],
        class: horizon_world::level::classes::Class,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        #[cfg(test)]
        let build_always = BUILD_LEVEL_AT_ANY_BLOCK.get();
        #[cfg(not(test))]
        let build_always = false;
        if !build_always {
            let state = self.world.block(pos[0], pos[1], pos[2]);
            if !self.res.behaviours().data(state).is(class) {
                self.skip_level_call();
                return R::default();
            }
        }
        self.with_level(f)
    }
    /// What [`with_level`](Self::with_level) does besides building the level and running the callback.
    pub(super) fn skip_level_call(&mut self) {
        self.ensure_stateful_entity_table();
        self.flush_spill();
        if self.lan.is_some() {
            self.flush_lan_particles();
            self.flush_native_sounds();
        }
    }
    pub(crate) fn native_block_ignite_allowed(
        &mut self,
        pos: BlockPos,
        cause: &'static str,
    ) -> bool {
        self.with_level(|_, level, _| level.allow_block_ignite(pos, cause))
    }
    pub(crate) fn native_cauldron_level_change_allowed(
        &mut self,
        pos: BlockPos,
        from: i32,
        to: i32,
        reason: &'static str,
    ) -> bool {
        self.with_level(|_, level, _| level.allow_cauldron_level_change(pos, from, to, reason))
    }
    /// Level.setBlock(pos, state, UPDATE_ALL) with neighbour/shape updates.
    pub(super) fn level_set(&mut self, pos: [i32; 3], state: BlockStateId) -> Result<()> {
        self.level_set_with_flags(pos, state, level_flags::UPDATE_ALL)
    }
    /// Level.setBlock with the caller's update flags.
    pub(super) fn level_set_with_flags(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
    ) -> Result<()> {
        self.with_level(|b, level, ticks| {
            b.set_block(
                level,
                ticks,
                BlockPos::new(pos[0], pos[1], pos[2]),
                state,
                flags,
            );
        });
        self.process_level_events()
    }
    /// `BlockState.canSurvive(level, pos)` for `state` at `pos` in the level in
    /// place: the rule a placement checks before `level_set` (a sapling on
    /// grass, a torch on a wall), with a mod block's own `native_can_survive`
    /// hook. False for an invalid state, an unloaded or out-of-height
    /// position, and on a client.
    ///
    /// This is the non-closure equivalent of `with_level(|b, level, ticks|
    /// b.can_survive(level, ticks, pos, state))`, for a wasm mod whose
    /// internals view cannot send a closure.
    // A wasm mod's staged internals table calls this; nothing in Horizon does.
    #[allow(dead_code)]
    pub(super) fn level_can_survive(&mut self, pos: [i32; 3], state: BlockStateId) -> bool {
        if !self.is_logical_server()
            || !self.world.loaded(pos[0], pos[2])
            || !self.world.shape.contains_y(pos[1])
            || self.pack.assets.registry.state(state).is_none()
        {
            return false;
        }
        self.with_level(|b, level, ticks| {
            b.can_survive(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]), state)
        })
    }
    pub(super) fn attack_block(&mut self, pos: [i32; 3]) -> Result<()> {
        let note = self.with_level(|b, level, ticks| {
            b.attack_block(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]))
        });
        // NoteBlock.attack awards the statistic.
        if note {
            self.award_custom_stat("play_noteblock", 1);
        }
        self.process_level_events()
    }
}
