//! Block transformations, cauldrons, waxing/scraping, and tool/fire interactions.

use super::*;

impl Game<'_> {
    /// The cauldron at `pos`, and whether water is above it
    /// (`CauldronInteractions.isUnderWater`).
    pub(crate) fn cauldron_at(
        &self,
        pos: [i32; 3],
    ) -> Option<(horizon_world::chunk::BlockState, bool)> {
        let registry = &self.pack.assets.registry;
        let id = self.world.block(pos[0], pos[1], pos[2]);
        let state = registry
            .state(id)
            .filter(|s| cauldron_interactions::snapshot().contains_block(&s.name))
            .cloned()?;
        let above = self.world.block(pos[0], pos[1] + 1, pos[2]);
        let under_water = cauldrons::is_under_water(self.res.facts(), above);
        Some((state, under_water))
    }

    /// What `BlockTransformer.transformBlock` would do with a held axe, hoe
    /// or shovel on the block at `pos`, without doing it: the new state, its
    /// sound, loot table, the durability it costs, its particle, its
    /// transform type, the loot's drop strategy, whether using it consumes
    /// it, and whether the new state is adjusted to its neighbours.
    pub(crate) fn block_transform(&self, stack: &ItemStack, hit: &Hit) -> Option<BlockTransform> {
        let blocking = self
            .offhand
            .as_ref()
            .is_some_and(|s| self.blocks_attacks(s).is_some())
            && !self.keys.held(Mapping::Sneak);
        self.block_transform_in(
            stack,
            hit,
            TransformContext {
                world: &self.world,
                player: self.player.is_some().then(|| self.own_entity_id() as u32),
                hand: self.hand,
                blocking,
                simulated: false,
            },
            None,
        )
    }

    pub(super) fn block_transform_in(
        &self,
        stack: &ItemStack,
        hit: &Hit,
        context: TransformContext<'_>,
        dispenser: Option<(&str, &mut horizon_core::random::LevelRandom)>,
    ) -> Option<BlockTransform> {
        use horizon_client::block_transform::Around;
        let TransformContext {
            world,
            player,
            hand,
            blocking,
            simulated,
        } = context;
        let Hit { pos, face, .. } = *hit;
        struct Column<'g, 'a> {
            game: &'g Game<'a>,
            world: &'g World,
            registry: &'g horizon_world::registry::BlockRegistry,
            pos: [i32; 3],
        }
        impl Column<'_, '_> {
            fn at(&self, o: [i32; 3]) -> [i32; 3] {
                std::array::from_fn(|i| self.pos[i] + o[i])
            }

            fn id(&self, o: [i32; 3]) -> BlockStateId {
                let [x, y, z] = self.at(o);
                self.world.block(x, y, z)
            }
        }
        impl Around for Column<'_, '_> {
            fn state(&self, o: [i32; 3]) -> horizon_world::chunk::BlockState {
                self.registry.state(self.id(o)).cloned().unwrap_or_else(|| {
                    horizon_world::chunk::BlockState {
                        name: "minecraft:air".into(),
                        properties: Default::default(),
                    }
                })
            }

            fn pos(&self) -> [i32; 3] {
                self.pos
            }

            fn height_bounds(&self) -> (i32, i32) {
                (self.world.shape.min_y, self.world.shape.height)
            }

            fn biome(&self, o: [i32; 3]) -> Option<String> {
                self.game.biome_name_at_block(self.at(o))
            }

            fn biome_in_tag(&self, o: [i32; 3], tag: &str) -> bool {
                self.biome(o)
                    .is_some_and(|biome| self.game.biome_matches(&format!("#{tag}"), &biome))
            }

            fn solid(&self, o: [i32; 3]) -> bool {
                self.game.res.behaviours().is_solid(self.id(o))
            }

            fn replaceable(&self, o: [i32; 3]) -> bool {
                self.game.res.behaviours().is_replaceable(self.id(o))
            }

            fn has_sturdy_face(&self, o: [i32; 3], direction: &str) -> bool {
                use mod_api::BlockFace;
                let face = match direction {
                    "down" => BlockFace::Down,
                    "up" => BlockFace::Up,
                    "north" => BlockFace::North,
                    "south" => BlockFace::South,
                    "west" => BlockFace::West,
                    _ => BlockFace::East,
                };
                native_entity_refs::face_sturdy_in(
                    self.world,
                    self.game.res.behaviours(),
                    self.game.res.collision(),
                    self.id(o),
                    self.at(o),
                    face,
                    mod_api::SupportType::Full,
                )
                .unwrap_or(false)
            }

            fn would_survive(&self, state: &horizon_world::chunk::BlockState, o: [i32; 3]) -> bool {
                let Ok(state) = self.registry.resolve(state) else {
                    return false;
                };
                let game = self.game;
                let view = native_level_world::RainView {
                    world: self.world,
                    facts: game.res.facts(),
                    biomes: world_biomes!(game),
                    dimension: game.dim.level(),
                    raining: false,
                    random: horizon_core::random::LegacyRandom::new(0),
                };
                let ticks = horizon_world::level::Ticks::default();
                let [x, y, z] = self.at(o);
                let pos = horizon_core::position::BlockPos::new(x, y, z);
                game.res
                    .behaviours()
                    .can_survive_read(&view, &ticks, pos, state)
            }

            fn unobstructed(&self, o: [i32; 3]) -> bool {
                let [x, y, z] = self.at(o).map(f64::from);
                let shape = horizon_core::geometry::VoxelShape::block().moved(Vec3::new(x, y, z));
                horizon_world::entity_obstruction::is_unobstructed(
                    &mut BuildingObstruction(self.game.building_blocker_boxes()),
                    None,
                    &shape,
                )
                .unwrap_or(false)
            }
        }
        let id = self
            .items()
            .get(&stack.item)
            .and_then(|item| item.block_transformer.as_deref());
        let id = dispenser.as_ref().map(|(id, _)| *id).or(id)?;
        // playerHasBlockingItemUseIntent: a shield in the off hand is raised
        // instead, unless sneaking.
        if blocking {
            return None;
        }
        let face_name = match face {
            [0, -1, 0] => "down",
            [0, 1, 0] => "up",
            [0, 0, -1] => "north",
            [0, 0, 1] => "south",
            [-1, 0, 0] => "west",
            _ => "east",
        };
        let registry = &self.pack.assets.registry;
        let block = world.block(pos[0], pos[1], pos[2]);
        let around = Column {
            game: self,
            world,
            registry,
            pos,
        };
        let transforms = self.transformers();
        let mut random = dispenser.map(|(_, random)| random);
        let vanilla = match random.as_deref_mut() {
            Some(random) => {
                transforms.apply_with_random(self.items(), registry, id, face_name, &around, random)
            }
            None => transforms.apply(self.items(), registry, id, face_name, &around),
        }
        .map(|(_, t, state)| (t, state))
        .or_else(|| {
            // `DataMapHooks.appendDatamapTransformers`: appenders after the
            // transformer's own list, then transformables.
            let map = self.block_transform_appenders()?;
            match random.as_deref_mut() {
                Some(random) => {
                    map.apply_with_random(self.items(), registry, id, face_name, &around, random)
                }
                None => map.apply(self.items(), registry, id, face_name, &around),
            }
        })
        .or_else(|| {
            // `DataMapHooks.getAllTransformers`: the data map's after vanilla's.
            let map = self.transformables()?;
            match random {
                Some(random) => {
                    map.apply_with_random(self.items(), registry, id, face_name, &around, random)
                }
                None => map.apply(self.items(), registry, id, face_name, &around),
            }
        })
        .and_then(|(t, state)| Some((registry.resolve(&state).ok()?, t)));
        let result = |new, t: &horizon_client::block_transform::Transform| {
            (
                new,
                t.sound.clone(),
                t.loot.clone(),
                t.damage,
                t.particle.clone(),
                t.transform_type.clone(),
                t.drop_strategy.clone(),
                t.consume_on_use,
                t.update_from_neighbors,
            )
        };
        let mapped = self.axe_mapped(id, block);
        if mod_api::__private::mods().is_empty() {
            if let Some((new, ability)) = mapped {
                return Some(Self::tool_ability_result(new, ability));
            }
            let (new, t) = vanilla?;
            return Some(result(new, t));
        }
        use mod_api::ToolAbility::*;
        let actions: &[_] = match id {
            "minecraft:axe" => &[AxeStrip, AxeScrape, AxeWaxOff],
            "minecraft:shovel" => &[ShovelFlatten],
            "minecraft:hoe" => &[HoeTill],
            _ => return vanilla.map(|(new, t)| result(new, t)),
        };
        for &ability in actions {
            let mut state = match mapped {
                Some((new, from)) => (from == ability).then_some(new),
                None => vanilla
                    .as_ref()
                    .and_then(|(state, t)| vanilla_tool_state(id, &t.particle, ability, *state)),
            };
            let matches_vanilla = state.is_some() && mapped.is_none();
            let mut cancel = false;
            let tool = mod_api::ToolUse::from(mod_api::__private::built::ToolUse {
                player,
                hand,
                pos,
                face,
                click: hit.point,
                ability,
                simulated,
            });
            self.mod_tool_modification(stack, block, &tool, &mut state, &mut cancel);
            if cancel {
                return None;
            }
            if let Some(new) = state {
                if matches_vanilla {
                    let (_, t) = vanilla?;
                    return Some(result(new, t));
                }
                return Some(Self::tool_ability_result(new, ability));
            }
        }
        None
    }
    /// `BlockTransformer.transformBlock` for a held axe, hoe or shovel.
    pub(super) fn use_block_transformer(&mut self, stack: &ItemStack, hit: &Hit) -> Result<bool> {
        let Some(transform) = self.block_transform(stack, hit) else {
            return Ok(false);
        };
        self.apply_block_transform(stack, hit, transform, false)?;
        Ok(true)
    }

    /// `BlockTransformer.transformBlock`: a dispenser supplies the item in its
    /// own slot and receives the remainder. Only players use the acting hand.
    pub(super) fn apply_block_transform(
        &mut self,
        stack: &ItemStack,
        hit: &Hit,
        transform: BlockTransform,
        dispenser: bool,
    ) -> Result<Option<ItemStack>> {
        let pos = hit.pos;
        let face = hit.face;
        let (
            new,
            sound,
            loot,
            damage,
            particle,
            transform_type,
            drop_strategy,
            consume_on_use,
            update_from_neighbors,
        ) = transform;
        // BlockTransformer.transformBlock: ITEM_USED_ON_BLOCK before the swap,
        // the provided state adjusted to its neighbours when asked, then the
        // loot table's drops, all before the block changes.
        if !dispenser {
            self.trigger_block("minecraft:item_used_on_block", pos, stack);
        }
        let new = if update_from_neighbors {
            self.with_level(|b, level, ticks| {
                b.update_from_neighbour_shapes(
                    level,
                    ticks,
                    BlockPos::new(pos[0], pos[1], pos[2]),
                    new,
                )
            })
        } else {
            new
        };
        if let Some(table) = &loot {
            let state = self.world.block(pos[0], pos[1], pos[2]);
            let mut drops = self.sequence_loot_block(table, table, Some(stack), state);
            let origin = pos.map(|c| f64::from(c) + 0.5);
            let player = (!dispenser).then(|| self.native_acting_id());
            self.native_use_drops(
                table,
                origin,
                Some((pos, state)),
                None,
                player,
                Some(stack),
                &mut drops,
            );
            for drop in drops {
                if drop_strategy == "clicked_face" {
                    self.pop_resource_from_face(pos, face, drop);
                } else {
                    self.pop_resource(pos, drop);
                }
            }
        }
        let old = self.world.block(pos[0], pos[1], pos[2]);
        let items = self.items();
        let info = items.get(&stack.item);
        let stackable = stack.max_stack_size(items) > 1
            && !(items.stack_max_damage(stack) > 0 && stack.effective_damage(info) > 0);
        let mut left = None;
        if dispenser {
            left = if stackable {
                let count = stack.count - u32::from(consume_on_use);
                (count > 0).then(|| ItemStack {
                    count,
                    ..stack.clone()
                })
            } else {
                self.damage_stack(stack, damage.min(i32::MAX as u32) as i32, false)
                    .0
            };
            self.level_set_with_flags(pos, new, level_flags::UPDATE_ALL_IMMEDIATE)?;
        } else {
            self.level_set(pos, new)?;
        }
        let at = pos.map(|v| f64::from(v) + 0.5);
        if dispenser {
            if sound != "minecraft:empty" {
                self.audio.play_on(
                    horizon_client::sound_engine::BLOCKS,
                    &sound,
                    Some(at),
                    1.0,
                    1.0,
                );
            }
            self.transform_particle(&particle, pos);
        } else {
            self.transform_particle(&particle, pos);
            // The player's client already predicted its sound.
            self.play_block_use_sound(&sound, at, 1.0);
            self.award_stat("used", &stack.item, 1);
            if !stackable {
                self.damage_held_in_slot(damage, self.acting_hand_slot());
            } else if consume_on_use {
                self.consume_held();
            }
        }
        let actor = if dispenser { None } else { self.sculk_actor() };
        self.post_block_game_event("minecraft:block_change", pos, actor, Some(new));
        if transform_type == "copper_chest" {
            self.transform_copper_chest_neighbour(pos, old, &particle, dispenser);
        }
        Ok(left)
    }
    /// `HoneycombItem.useOn`'s `Level.playSound(player, ...)`: the actor's client
    /// already played it in `predict_item_on_block`.
    pub(super) fn wax_on_sound(&mut self, at: [f64; 3]) {
        self.play_block_use_sound("minecraft:item.honeycomb.wax_on", at, 1.0);
    }
    /// `BlockTransformer.transformBlock`'s `COPPER_CHEST` extra: a double
    /// chest's other half hears a block change and gets the same particle.
    pub(super) fn transform_copper_chest_neighbour(
        &mut self,
        pos: [i32; 3],
        old: BlockStateId,
        particle: &str,
        dispenser: bool,
    ) {
        let id = old;
        let old = self.pack.assets.registry.state(id).cloned();
        let Some(old) = old else { return };
        // `BlockTransformer.transformBlock`'s `COPPER_CHEST` extra only reaches
        // a `CopperChestBlock`; ask the class, not an id ending in `copper_chest`.
        if !self
            .res
            .behaviours()
            .data(id)
            .is(horizon_world::level::classes::Class::CopperChest)
        {
            return;
        }
        let kind = old
            .properties
            .get("type")
            .map(String::as_str)
            .unwrap_or("single");
        let Some(facing) = old.properties.get("facing").map(String::as_str) else {
            return;
        };
        // `ChestBlock.getConnectedDirection`: LEFT is facing.getClockWise().
        let (dx, dz) = match (kind, facing) {
            ("left", "north") => (1, 0),
            ("left", "south") => (-1, 0),
            ("left", "west") => (0, -1),
            ("left", "east") => (0, 1),
            ("right", "north") => (-1, 0),
            ("right", "south") => (1, 0),
            ("right", "west") => (0, 1),
            ("right", "east") => (0, -1),
            _ => return,
        };
        let neighbour = [pos[0] + dx, pos[1], pos[2] + dz];
        let state = self.world.block(neighbour[0], neighbour[1], neighbour[2]);
        self.post_block_game_event(
            "minecraft:block_change",
            neighbour,
            if dispenser { None } else { self.sculk_actor() },
            Some(state),
        );
        self.transform_particle(particle, neighbour);
    }
    pub(super) fn set_state_named(
        &mut self,
        pos: [i32; 3],
        name: &str,
        keep: &[&str],
    ) -> Result<bool> {
        self.set_state_named_with_flags(pos, name, keep, level_flags::UPDATE_ALL)
    }
    /// `set_state_named` with the caller's `Level.setBlock` flags.
    pub(super) fn set_state_named_with_flags(
        &mut self,
        pos: [i32; 3],
        name: &str,
        keep: &[&str],
        flags: i32,
    ) -> Result<bool> {
        let registry = &self.pack.assets.registry;
        let old = self.world.block(pos[0], pos[1], pos[2]);
        let Some(default) = registry.default_state(name) else {
            return Ok(false);
        };
        let mut state = registry.state(default).cloned().ok_or("state")?;
        if let Some(previous) = registry.state(old) {
            for k in keep {
                if let Some(v) = previous.properties.get(*k) {
                    state.properties.insert((*k).to_owned(), v.clone());
                }
            }
        }
        let id = registry.resolve(&state).unwrap_or(default);
        self.level_set_with_flags(pos, id, flags)?;
        Ok(true)
    }
    /// Block tool use: distinguish success, failure and fall-through for hand feedback.
    pub(super) fn use_tool(
        &mut self,
        stack: &ItemStack,
        allow_block_actions: bool,
    ) -> Result<horizon_client::first_person::UseResult> {
        use horizon_client::first_person::UseResult;
        let item = stack.item.trim_start_matches("minecraft:").to_owned();
        let at = |p: [i32; 3]| {
            [
                f64::from(p[0]) + 0.5,
                f64::from(p[1]) + 0.5,
                f64::from(p[2]) + 0.5,
            ]
        };
        // BucketItem has no useOn: a guest's UseItemOn leaves it to UseItem.
        let bucket = horizon_client::items::bucket_contents(&stack.item);
        if matches!(self.guest_use, Some(GuestUse::OnBlock(_)))
            && (item == "bucket" || bucket.is_some())
        {
            return Ok(UseResult::Pass);
        }
        if item == "bucket" {
            let Some(hit) = self.bucket_hit() else {
                return Ok(UseResult::Pass);
            };
            // `BucketItem.use`: `level.mayInteract` and `mayUseItemAt`.
            if self.bucket_use_refused(hit.pos) {
                return Ok(UseResult::Fail);
            }
            let mut canceled = false;
            self.native_fill_bucket(stack, hit.pos, &mut canceled);
            if canceled {
                return Ok(UseResult::Fail);
            }
            if self.is_powder_snow(hit.pos) {
                self.pick_up_powder_snow(hit.pos)?;
                return Ok(UseResult::Success { swing: true });
            }
            // `BucketPickup.pickupBlock`: a fluid source, a waterlogged block
            // or powder snow. A block that gives nothing fails the click.
            let pos = BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]);
            let creative = self.creative;
            let Some(filled) =
                self.with_level(|b, level, ticks| b.bucket_pickup(level, ticks, pos, creative))
            else {
                return Ok(UseResult::Fail);
            };
            self.process_level_events()?;
            // `player.awardStat(Stats.ITEM_USED.get(this))`,
            // `getPickupSound` and `level.gameEvent(player, FLUID_PICKUP)`.
            self.award_stat("used", "minecraft:bucket", 1);
            let sound = if filled == "minecraft:lava_bucket" {
                "minecraft:item.bucket.fill_lava"
            } else {
                "minecraft:item.bucket.fill"
            };
            self.audio.play(sound, Some(at(hit.pos)), 1.0, 1.0);
            self.post_block_game_event(
                "minecraft:fluid_pickup",
                hit.pos,
                Some(horizon_client::mobs::Who::Player),
                None,
            );
            let filled = ItemStack::new(filled, 1);
            self.filled_result(filled.clone());
            self.trigger_item("minecraft:filled_bucket", &filled);
            return Ok(UseResult::Success { swing: true });
        }
        // BucketItem.use has its own ray, even when the crosshair hits an entity.
        if !allow_block_actions && bucket.is_none() {
            return Ok(UseResult::Pass);
        }
        let Some(hit) = self.pick() else {
            return Ok(UseResult::Pass);
        };
        let clicked = self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
        if let Some((content, sound, mob)) = bucket {
            if self.bucket_use_refused(hit.pos) {
                return Ok(UseResult::Fail);
            }
            let target = self.bucket_target(content, &hit);
            let mut canceled = false;
            self.native_fill_bucket(stack, target, &mut canceled);
            // `mayUseItemAt(blockPos2)`: a block that refuses the fluid passes
            // it to the block beside, so a mod hears that block too (powder
            // snow places like a block and never goes there).
            let beside_too = content != BucketContent::Powder && hit.beside() != target;
            if !canceled && beside_too {
                self.native_fill_bucket(stack, hit.beside(), &mut canceled);
            }
            if canceled
                || self.bucket_empty_cancelled(stack, target)
                || beside_too && self.bucket_empty_cancelled(stack, hit.beside())
            {
                return Ok(UseResult::Fail);
            }
            if let Some(result) = self.player_empty_contents(stack, target, &hit) {
                return Ok(result);
            }
            let pos = BlockPos::new(target[0], target[1], target[2]);
            let [x, y, z] = hit.beside();
            let beside = Some(BlockPos::new(x, y, z));
            // `Player.isShiftKeyDown`: a block that refuses the fluid (any
            // non-air block under Shift) passes it to the block beside, where
            // Shift no longer counts.
            let sneaking = self.keys.held(Mapping::Sneak);
            let creative = self.creative;
            // A lit campfire at either place the pour can land, before the
            // water puts it out (`CampfireBlock.placeLiquid`).
            let douse_target = self.lit_campfire_signal(target);
            let douse_beside = self.lit_campfire_signal(hit.beside());
            let emptied = self.with_level(|b, level, ticks| {
                b.bucket_empty(
                    level, ticks, pos, beside, content, sound, sneaking, creative,
                )
            });
            self.process_level_events()?;
            let Some(emptied) = emptied else {
                return Ok(UseResult::Fail);
            };
            if self.dimension_type().water_evaporates && content.is_water() {
                self.evaporation_smoke([emptied.x, emptied.y, emptied.z]);
            }
            // `CampfireBlock.douse` draws its twenty puffs on the pouring
            // player's own client only (a guest's client predicts them on
            // its DryLevel, as the shovel's are drawn in
            // `use_campfire_douse`); where water evaporates the pour hisses
            // away instead and puts nothing out.
            if self.lan_acting.is_none()
                && content.is_water()
                && !self.dimension_type().water_evaporates
            {
                let at = [emptied.x, emptied.y, emptied.z];
                let signal = if at == target {
                    douse_target
                } else if at == hit.beside() {
                    douse_beside
                } else {
                    None
                };
                if let Some(signal) = signal {
                    self.campfire_douse_puffs(at, signal);
                }
            }
            // `BucketItem.emptyContents` uses `playSound(player, …)`: the
            // actor's client already played the empty / evaporate sound from
            // its DryLevel prediction (#4684).
            self.keep_guest_bucket_sounds(sound, mob.is_some());
            if let Some(kind) = mob {
                if let Some(id) = self.spawn_bucket_mob(kind, (target[0], target[1], target[2])) {
                    self.mob_placed(id, stack)?;
                }
                self.post_block_game_event(
                    "minecraft:entity_place",
                    target,
                    self.sculk_actor(),
                    None,
                );
            }
            self.trigger_block("minecraft:placed_block", target, stack);
            self.bucket_emptied(&stack.item);
            return Ok(UseResult::Success { swing: true });
        }
        if self.may_use_on(hit.pos) && self.use_block_transformer(stack, &hit)? {
            return Ok(UseResult::Success { swing: true });
        }
        if self.may_use_on(hit.pos) && item == "honeycomb" {
            let registry = &self.pack.assets.registry;
            let old = registry.state(clicked);
            if let Some(state) = self.honeycomb_waxed(clicked) {
                let other = old.and_then(|old| {
                    storage::chest_connected_pos(self.res.behaviours(), old, clicked, hit.pos)
                });
                // HoneycombItem.useOn: ITEM_USED_ON_BLOCK before the swap.
                self.trigger_block("minecraft:item_used_on_block", hit.pos, stack);
                self.level_set(hit.pos, state)?;
                let source = self
                    .lan_acting_uuid
                    .map(horizon_world::level::LevelEventPlayer);
                self.level_event_from(source, 3003, hit.pos, 0);
                self.wax_on_sound(at(hit.pos));
                // HoneycombItem.useOn's game event, and ItemStack.useOn's used statistic.
                self.post_block_game_event(
                    "minecraft:block_change",
                    hit.pos,
                    self.sculk_actor(),
                    Some(state),
                );
                // A double chest's other half: its game event and particles, and
                // a second sound from the clicked block.
                if let Some(other) = other {
                    let now = self.world.block(other[0], other[1], other[2]);
                    self.post_block_game_event(
                        "minecraft:block_change",
                        other,
                        self.sculk_actor(),
                        Some(now),
                    );
                    self.level_event_at(3003, other, 0);
                    self.wax_on_sound(at(hit.pos));
                }
                self.award_stat("used", &stack.item, 1);
                if !self.creative {
                    self.consume_held();
                }
                return Ok(UseResult::Success { swing: true });
            }
        }
        let fire_starter_item = item == "flint_and_steel" || item == "fire_charge";
        if fire_starter_item || self.stack_fire_starter(stack) {
            if !self.may_build() && !self.can_place_on_in_adventure(hit.pos) {
                return Ok(UseResult::Fail);
            }
            let player = self.player.is_some().then(|| self.own_entity_id() as u32);
            if let Some(lit) =
                self.fire_starter_lit(hit.pos, hit.face, hit.point, player, self.hand, stack)
            {
                self.level_set(hit.pos, lit)?;
                let sound = if item == "fire_charge" {
                    "minecraft:item.firecharge.use"
                } else {
                    "minecraft:item.flintandsteel.use"
                };
                let pitch = horizon_client::items::fire_starter_pitch(
                    item == "fire_charge",
                    &mut self.world.random,
                );
                self.play_block_use_sound(sound, at(hit.pos), pitch);
                // FlintAndSteelItem / FireChargeItem.useOn: BLOCK_CHANGE at the lit block,
                // and ItemStack.useOn's used statistic.
                self.post_block_game_event(
                    "minecraft:block_change",
                    hit.pos,
                    self.sculk_actor(),
                    None,
                );
                self.award_stat("used", &stack.item, 1);
                if item == "fire_charge" {
                    self.consume_held();
                } else {
                    self.damage_held(1);
                }
                return Ok(UseResult::Success { swing: true });
            }
            // A stack granted `firestarter_light` lights by hand above; placing
            // fire on the clicked face stays with flint and steel and fire charges.
            if !fire_starter_item {
                return Ok(UseResult::Pass);
            }
            let target = [
                hit.pos[0] + hit.face[0],
                hit.pos[1] + hit.face[1],
                hit.pos[2] + hit.face[2],
            ];
            if self.can_place_used_fire(target) {
                // With mods, the fire goes in and `BaseFireBlock.onPlace`
                // fills the frame, as vanilla's order is, so that
                // `portal_spawn` is asked once, where vanilla asks it.
                if !mod_api::__private::mods().is_empty() || !self.try_light_portal(target)? {
                    self.place_used_fire(target)?;
                }
                let sound = horizon_client::items::fire_starter_sound(item == "fire_charge");
                let pitch = horizon_client::items::fire_starter_pitch(
                    item == "fire_charge",
                    &mut self.world.random,
                );
                self.play_block_use_sound(sound, at(target), pitch);
                // BLOCK_PLACE: flint and steel names the clicked block, a fire charge the
                // fire. Then ItemStack.useOn's used statistic.
                let placed_at = if item == "fire_charge" {
                    target
                } else {
                    hit.pos
                };
                self.post_block_game_event(
                    "minecraft:block_place",
                    placed_at,
                    self.sculk_actor(),
                    None,
                );
                // `FlintAndSteelItem.useOn`: PLACED_BLOCK on the ServerPlayer at
                // the fire, before the stack is hurt. A fire charge has no
                // trigger in vanilla.
                if item == "flint_and_steel" {
                    self.trigger_block("minecraft:placed_block", target, stack);
                }
                self.award_stat("used", &stack.item, 1);
                if item == "fire_charge" {
                    self.consume_held();
                } else {
                    self.damage_held(1);
                }
                return Ok(UseResult::Success { swing: true });
            }
            return Ok(UseResult::Fail);
        }
        Ok(UseResult::Pass)
    }
    pub(crate) fn can_place_used_fire(&mut self, target: [i32; 3]) -> bool {
        let pos = BlockPos::new(target[0], target[1], target[2]);
        let direction = match ((self.yaw / 90.0 + 0.5).floor() as i32).rem_euclid(4) {
            0 => Direction::South,
            1 => Direction::West,
            2 => Direction::North,
            _ => Direction::East,
        };
        self.with_level(|b, level, ticks| b.fire_can_be_placed_at(level, ticks, pos, direction))
    }
    pub(super) fn place_used_fire(&mut self, target: [i32; 3]) -> Result<()> {
        let pos = BlockPos::new(target[0], target[1], target[2]);
        let state = self.with_level(|b, level, ticks| b.fire_state_for(level, ticks, pos));
        self.level_set(target, state)
    }
}
