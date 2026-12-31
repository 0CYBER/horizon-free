// Included in commands/mod.rs to preserve its existing module scope.

impl Game<'_> {
    /// BlockStateArgument -> registry state.
    pub(super) fn block_state(&self, b: &BlockInput) -> R<BlockStateId> {
        let state = horizon_world::chunk::BlockState {
            name: b.id.clone(),
            properties: b.properties.iter().cloned().collect(),
        };
        self.pack
            .assets
            .registry
            .resolve(&state)
            .map_err(|_| err("argument.block.id.invalid", &[&b.id]))
    }
    /// BlockPredicateArgument test of the block at `p`: its state, then any
    /// `{...}` against the block entity's `saveWithFullMetadata`
    /// (`NbtUtils.compareNbt(…, true)`); no block entity fails.
    fn block_matches(&self, b: &BlockInput, p: [i32; 3]) -> bool {
        let state = self.world.block(p[0], p[1], p[2]);
        if !self.command_block_state_matches(b, state) {
            return false;
        }
        let Some(nbt) = &b.nbt else { return true };
        // (the argument's own grammar, `TagParser`, as the predicate was read)
        let Ok(pattern) = horizon_client::command::snbt::parse_fully(nbt) else {
            return false;
        };
        horizon_client::nbt_path::compare_nbt(&pattern, self.block_entity_nbt(p).as_ref())
    }
    /// The state part of `block_matches`: name or tag, then properties.
    fn command_block_state_matches(&self, b: &BlockInput, state: BlockStateId) -> bool {
        block_input_matches(
            &self.pack.assets.registry,
            [&self.res.items().block_tags, &self.items().block_tags],
            b,
            state,
        )
    }
    /// `BlockInput.overwriteWithDefinedProperties`: restore explicit command
    /// properties after normalizing the state against neighbouring blocks.
    fn block_input_state(
        &mut self,
        pos: [i32; 3],
        input: &BlockInput,
        state: BlockStateId,
        strict: bool,
    ) -> R<BlockStateId> {
        if strict {
            return Ok(state);
        }
        let updated = self.with_level(|b, level, ticks| {
            let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
            let updated = b.update_from_neighbour_shapes(level, ticks, at, state);
            if b.is_air(updated) { state } else { updated }
        });
        let registry = &self.pack.assets.registry;
        let mut descriptor = registry
            .state(updated)
            .expect("registered block state")
            .clone();
        for (key, value) in &input.properties {
            if descriptor.properties.contains_key(key) {
                descriptor.properties.insert(key.clone(), value.clone());
            }
        }
        registry
            .resolve(&descriptor)
            .map_err(|_| err("argument.block.id.invalid", &[&input.id]))
    }
    /// Place a state like BlockInput.place: false when nothing changed.
    /// `BlockInput.place` for a block of a command. `command`: `/setblock` and `/fill` place with
    /// `UPDATE_CLIENTS | UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS`, so `Level.setBlock` notifies no neighbour,
    /// and send that notice themselves once the shape updates are done (`update_neighbours_on_block_set`):
    /// a block those shape updates pop off is gone before its neighbours are told of it.
    pub(super) fn place_state(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        strict: bool,
        command: bool,
    ) -> R<bool> {
        let previous = self.world.block(pos[0], pos[1], pos[2]);
        if previous == state {
            return Ok(false);
        }
        self.ensure_stateful_entity_table();
        self.sculk_prepare();
        // A different block replaces the block entity (Level.setBlock).
        let (old, new) = (
            self.res.facts().get(previous).name.clone(),
            self.res.facts().get(state).name.clone(),
        );
        // The command clears the old block entity without its side effects
        // (UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS); the new block gets a fresh one.
        let key = (pos[0], pos[1], pos[2]);
        if old != new {
            self.jukebox_removed(pos);
            // `block_changed_by` hears what the write takes away, though it's cleared first.
            if super::block_change_cause::heard()
                && let Some(entity) = self.world.block_entities.get(&key)
            {
                let data = super::native_block_entity_refs::save_without_metadata(
                    &self.world,
                    key,
                    entity,
                    &old,
                );
                super::block_change_cause::stash_cleared(key, data);
            }
            // The level's own removal finds no mod block entity after this, so what is kept
            // beside it (its name, lock, components and pending loot) has to go here too. For
            // the game's own the level decides: copper chests keep it as they age.
            let removed = self.world.block_entities.remove(&key);
            if let Some(horizon_client::containers::BlockEntity::Mod(_)) = removed {
                self.world.set_block_name(key, None);
                self.world.forget_block_entity_source(key);
            }
            self.world.clear_block_stack_id(key);
        }
        let written = self.place_state_written(pos, state, strict, command);
        // A write that didn't happen leaves nothing for the next one.
        super::block_change_cause::stash_cleared(key, None);
        written
    }

    fn place_state_written(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        strict: bool,
        command: bool,
    ) -> R<bool> {
        let (old, new) = (
            self.res
                .facts()
                .get(self.world.block(pos[0], pos[1], pos[2]))
                .name
                .clone(),
            self.res.facts().get(state).name.clone(),
        );
        let key = (pos[0], pos[1], pos[2]);
        if strict {
            self.with_level(|b, level, ticks| {
                b.set_block(
                    level,
                    ticks,
                    horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
                    state,
                    horizon_world::level::flags::UPDATE_CLIENTS
                        | horizon_world::level::flags::UPDATE_SKIP_ALL_SIDEEFFECTS,
                );
            });
            self.process_level_events()
                .map_err(|e| CommandError::new(Text::literal(e.to_string())))?;
        } else if command {
            self.level_set_with_flags(
                pos,
                state,
                horizon_world::level::flags::UPDATE_CLIENTS
                    | horizon_world::level::flags::UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS,
            )
            .map_err(|e| CommandError::new(Text::literal(e.to_string())))?;
        } else {
            self.level_set(pos, state)
                .map_err(|e| CommandError::new(Text::literal(e.to_string())))?;
        }
        // LevelChunk.setBlockState creates it when the block, not the state, is still
        // there after onPlace: a powered hopper turns itself `enabled=false`.
        let landed = self.world.block(pos[0], pos[1], pos[2]);
        let needs_entity = !self.world.block_entities.stateful_entity(landed.0) && old != new;
        if needs_entity
            && self.res.facts().get(landed).name == new
            && !self.sculk_place_entity(key, landed)
            && let Some(entity) = self.new_block_entity_for_state(landed)
        {
            self.world.block_entities.insert(key, entity);
        }
        Ok(true)
    }
    fn cmd_setblock(&mut self, ctx: &Context) -> R<i32> {
        let pos = self.block_pos_arg(ctx, "pos")?;
        let Some(Arg::Block(b)) = ctx.get("block").cloned() else {
            return Ok(0);
        };
        let state = self.block_state(&b)?;
        // SetBlockCommand.setBlock: `ServerLevel.isDebug` fails it.
        if self.world_debug {
            return Err(err("commands.setblock.failed", &[]));
        }
        // Level.getBlockState reaches ServerChunkCache.getChunk(FULL, true).
        self.streaming
            .record_full_column_access(&self.world, (pos[0] >> 4, pos[2] >> 4));
        let current = self.world.block(pos[0], pos[1], pos[2]);
        if ctx.has("keep") && !self.res.facts().is_air(current) {
            return Err(err("commands.setblock.failed", &[]));
        }
        // SetBlockCommand.setBlock skips placement when destruction already
        // leaves an air state and the requested state is also air.
        let place_needed = if ctx.has("destroy") {
            self.destroy_block_dropping(pos)?;
            let remaining = self.world.block(pos[0], pos[1], pos[2]);
            !(self.res.facts().is_air(state) && self.res.facts().is_air(remaining))
        } else {
            true
        };
        if place_needed {
            let state = self.block_input_state(pos, &b, state, ctx.has("strict"))?;
            // SetBlockCommand.setBlock reads the old state after a destroy.
            let old_state = self.world.block(pos[0], pos[1], pos[2]);
            let placed = self.place_state(pos, state, ctx.has("strict"), true)?;
            let loaded = match &b.nbt {
                Some(nbt) => self.load_block_entity_nbt(pos, nbt),
                None => false,
            };
            if loaded {
                self.provenance_replaced_command_block(pos);
            }
            if !placed && !loaded {
                return Err(err("commands.setblock.failed", &[]));
            }
            if !ctx.has("strict") {
                self.update_neighbours_on_block_set(pos, old_state)?;
            }
        } else if !ctx.has("strict") {
            // ServerLevel.updateNeighboursOnBlockSet still runs when placing
            // air was unnecessary. The unchanged air has no analog output or
            // removal side effects, so only its neighbours need notification.
            let remaining = self.world.block(pos[0], pos[1], pos[2]);
            self.with_level(|b, level, ticks| {
                b.update_neighbors_at(
                    level,
                    ticks,
                    horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
                    b.block(remaining),
                );
            });
            self.process_level_events()
                .map_err(|e| CommandError::new(Text::literal(e.to_string())))?;
        }
        self.feedback(Text::tr(
            "commands.setblock.success",
            &[&pos[0], &pos[1], &pos[2]],
        ));
        Ok(1)
    }
    /// `ServerLevel.updateNeighboursOnBlockSet` (`Behaviours::update_neighbours_on_block_set`) for the
    /// block now at `pos`, which replaced `old`.
    fn update_neighbours_on_block_set(&mut self, pos: [i32; 3], old: BlockStateId) -> R<()> {
        self.with_level(|b, level, ticks| {
            b.update_neighbours_on_block_set(
                level,
                ticks,
                horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
                old,
            );
        });
        self.process_level_events()
            .map_err(|e| CommandError::new(Text::literal(e.to_string())))
    }
    /// `Level.destroyBlock(pos, true)` through the behaviour library: the
    /// destroy event, the block's drops without a tool or breaker, then its
    /// fluid's block, the block entity spilling its contents on the way.
    pub(super) fn destroy_block_dropping(&mut self, pos: [i32; 3]) -> R<()> {
        self.destroy_block_by(pos, None)
    }
    /// `Level.destroyBlock(pos, true, entity)`: [`Self::destroy_block_dropping`]
    /// with `entity` as the loot's `LootContextParams.THIS_ENTITY`.
    pub(super) fn destroy_block_by(&mut self, pos: [i32; 3], entity: Option<u32>) -> R<()> {
        let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let entity = self.loot_entity_ref(entity);
        self.with_level(|b, level, ticks| {
            level.drop_entity = entity;
            level.drop_breaker_at = entity.map(|_| at);
            b.destroy_block(level, ticks, at, true)
        });
        self.process_level_events()
            .map_err(|e| CommandError::new(Text::literal(e.to_string())))
    }
    /// The block entity part of `BlockInput.place`: load the block entity
    /// from the argument's tag; true when its saved data changed.
    pub(super) fn load_block_entity_nbt(&mut self, pos: [i32; 3], nbt: &str) -> bool {
        let Ok((tag, _)) = horizon_core::nbt::parse_snbt(nbt) else {
            return false;
        };
        self.load_block_entity_tag(pos, tag)
    }

    /// `RandomizableContainer.unpackLootTable` for a player who opens a
    /// container: a roll the container still holds fires
    /// `player_generates_container_loot` for its table, and from then on the
    /// container saves its items, not the table.
    pub(super) fn unpack_opened_loot(&mut self, key: (i32, i32, i32), _name: &str) {
        let player = self.native_acting_player();
        self.unpack_loot(crate::game::container_loot::LootTarget::Block(key), player);
        if let Some((other, _)) = self.chest_partner(key) {
            self.unpack_loot(
                crate::game::container_loot::LootTarget::Block(other),
                player,
            );
        }
    }
    fn cmd_fill(&mut self, ctx: &Context) -> R<i32> {
        let a = self.block_pos_arg(ctx, "from")?;
        let b = self.block_pos_arg(ctx, "to")?;
        let Some(Arg::Block(block)) = ctx.get("block").cloned() else {
            return Ok(0);
        };
        let filter = match ctx.get("filter") {
            Some(Arg::Block(f)) => Some(f.clone()),
            _ => None,
        };
        let min = [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])];
        let max = [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])];
        let area = (0..3)
            .map(|i| i64::from(max[i] - min[i] + 1))
            .product::<i64>();
        let vanilla_limit = self
            .ui
            .rules
            .int_at(horizon_client::gamerules::vanilla::MAX_BLOCK_MODIFICATIONS);
        let mut limit_override = None;
        self.native_command_block_modification_limit(vanilla_limit, &mut limit_override);
        let limit = limit_override.unwrap_or(vanilla_limit).max(1);
        if area > i64::from(limit) {
            return Err(err("commands.fill.toobig", &[&limit, &area]));
        }
        // FillCommand.fillBlocks: `ServerLevel.isDebug` fails it.
        if self.world_debug {
            return Err(err("commands.fill.failed", &[]));
        }
        let state = self.block_state(&block)?;
        let (hollow, outline, destroy, strict, keep) = (
            ctx.has("hollow"),
            ctx.has("outline"),
            ctx.has("destroy"),
            ctx.has("strict"),
            ctx.has("keep"),
        );
        let normalize_note = !strict
            && self
                .res
                .behaviours()
                .data(state)
                .is(horizon_world::level::classes::Class::Note);
        let mut count = 0;
        // What was placed, and what it replaced, for the notices after the last block.
        let mut updated: Vec<([i32; 3], BlockStateId)> = Vec::new();
        // Whether the filter takes a state, worked out once per state: a fill visits up to 32768 blocks of a handful
        // of states, and matching a tag is a name lookup.
        let mut matched: std::collections::HashMap<BlockStateId, bool> =
            std::collections::HashMap::new();
        // A tag can change a block entity whose block is already in place.
        let plain = !(destroy || hollow || outline) && block.nbt.is_none();
        let mut last_column = None;
        for y in min[1]..=max[1] {
            for z in min[2]..=max[2] {
                for x in min[0]..=max[0] {
                    // Adjacent reads in one column hit the FULL cache. Revisit its ticket
                    // when the walk crosses into it again after other columns.
                    let column = (x >> 4, z >> 4);
                    if last_column != Some(column) && self.world.chunks.contains_key(&column) {
                        self.streaming
                            .record_full_column_access(&self.world, column);
                        last_column = Some(column);
                    }
                    let current = self.world.block(x, y, z);
                    if keep && !self.res.facts().is_air(current) {
                        continue;
                    }
                    // Already the block it would become: nothing to place (place_state would do nothing either).
                    // `BlockInput.place` can change a note's instrument even
                    // when the raw input equals the current state.
                    if plain && current == state && !normalize_note {
                        continue;
                    }
                    if let Some(f) = &filter {
                        // (a filter with NBT reads each block's own block entity)
                        let ok = if f.nbt.is_some() {
                            self.block_matches(f, [x, y, z])
                        } else {
                            match matched.get(&current) {
                                Some(&ok) => ok,
                                None => {
                                    let ok = self.command_block_state_matches(f, current);
                                    matched.insert(current, ok);
                                    ok
                                }
                            }
                        };
                        if !ok {
                            continue;
                        }
                    }
                    let edge = x == min[0]
                        || x == max[0]
                        || y == min[1]
                        || y == max[1]
                        || z == min[2]
                        || z == max[2];
                    let mut affected = false;
                    if destroy && !self.res.facts().is_air(current) {
                        self.destroy_block_dropping([x, y, z])?;
                        affected = true;
                    }
                    let core = (outline || hollow) && !edge;
                    let target = if core {
                        if outline {
                            if affected {
                                count += 1;
                            }
                            continue;
                        }
                        self.world.air
                    } else {
                        state
                    };
                    let target = if normalize_note && target == state {
                        self.block_input_state([x, y, z], &block, target, strict)?
                    } else {
                        target
                    };
                    let previous = self.world.block(x, y, z);
                    let placed = self.place_state([x, y, z], target, strict, true)?;
                    // BlockInput.place loads the tag into the block entity now
                    // there; a tag that changed it counts the block as placed.
                    // A hollow fill's core is plain air.
                    let loaded = !core
                        && block
                            .nbt
                            .as_deref()
                            .is_some_and(|nbt| self.load_block_entity_nbt([x, y, z], nbt));
                    if loaded {
                        self.provenance_replaced_command_block([x, y, z]);
                    }
                    if placed || loaded {
                        count += 1;
                        if !strict {
                            updated.push(([x, y, z], previous));
                        }
                    } else if affected {
                        count += 1;
                    }
                }
            }
        }
        // FillCommand.fillBlocks: every block is in before any neighbour hears of one.
        for (pos, previous) in updated {
            self.update_neighbours_on_block_set(pos, previous)?;
        }
        if count == 0 {
            return Err(err("commands.fill.failed", &[]));
        }
        self.feedback(Text::tr("commands.fill.success", &[&count]));
        Ok(count)
    }
}
