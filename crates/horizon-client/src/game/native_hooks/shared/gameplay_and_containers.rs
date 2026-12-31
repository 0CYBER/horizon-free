/// A mob's kind as the hook points name it (`minecraft:zombie`).
pub(super) fn mob_kind(mob: &horizon_client::mobs::Mob) -> String {
    crate::game::native_namespaced_id::namespaced(&mob.kind.id)
}

/// The level behaviour's answer, or `None` to try `useWithoutItem`.
/// `ServerPlayerGameMode.useItemOn` lets both FAIL and PASS go to the item.
/// Both success swing sources swing on this server path.
pub(super) fn block_use_result(
    answer: mod_api::InteractionResult,
) -> Option<horizon_world::level::InteractionResult> {
    use horizon_world::level::InteractionResult;
    match answer {
        mod_api::InteractionResult::Success | mod_api::InteractionResult::SuccessServer => {
            Some(InteractionResult::Success)
        }
        mod_api::InteractionResult::Consume => Some(InteractionResult::Consume),
        mod_api::InteractionResult::TryWithEmptyHand => None,
        _ => Some(InteractionResult::Pass),
    }
}

/// What the mods answered a right click on a block (`right_click_block`).
pub(super) enum BlockClickAnswer {
    /// Cancelled: this answers the click instead of the block and the item.
    Canceled(mod_api::InteractionResult),
    /// The block's use and the item's `useOn` run as these say.
    Go {
        use_block: TriState,
        use_item: TriState,
    },
}

/// What `BonemealEvent` settled for one use of bone meal.
pub(super) struct BonemealAsk {
    /// `Some(successful)` when a mod canceled the event: `growCrop`'s answer.
    pub crop: Option<bool>,
    /// `isValidBonemealTarget` as the event asked it, when a mod listens:
    /// `growCrop` takes it instead of asking again.
    pub check: Option<BonemealCheck>,
}

/// Where the game calls the hook points.
impl Game<'_> {
    /// `BonemealEvent` for bone meal from `stack` on `pos`, used by the
    /// acting player (`by_player`) or by a dispenser or a villager:
    /// `Some(successful)` when a mod canceled it, the answer `growCrop`
    /// gives in vanilla's place. The caller keeps what the mods did to
    /// `stack`.
    pub(super) fn bonemeal(
        &mut self,
        pos: BlockPos,
        by_player: bool,
        stack: &mut ItemStack,
    ) -> BonemealAsk {
        if !mod_api::__private::listened(mod_api::HookId::Bonemeal) {
            return BonemealAsk {
                crop: None,
                check: None,
            };
        }
        let client = self.remote.is_some();
        let check = self.with_level(|b, level, _| b.is_valid_bonemeal_target(level, pos, client));
        let valid = check.is_valid();
        let state = self.world.block(pos.x, pos.y, pos.z);
        let (player, player_entity_id) = if by_player {
            let (uuid, entity) = self.native_clicker();
            (Some(uuid), Some(entity))
        } else {
            (None, None)
        };
        let (mut successful, mut canceled) = (false, false);
        let mut snapshot = Some(stack.clone());
        self.native_bonemeal(crate::game::native_hooks::fire::BonemealCall {
            dimension: self.dim.level(),
            player,
            player_entity_id,
            pos,
            state,
            source: BonemealSource::Interaction,
            stack: &mut snapshot,
            valid_bonemeal_target: valid,
            successful: &mut successful,
            canceled: &mut canceled,
        });
        match snapshot {
            Some(next) => *stack = next,
            None => stack.count = 0,
        }
        BonemealAsk {
            crop: canceled.then_some(successful),
            check: Some(check),
        }
    }
    /// Whether a mod canceled `placer` writing `state` at `pos` (`entity_place`):
    /// `placer` is an entity id, `placed_against` the block it goes against and
    /// `companion` the second half of a bed, door or tall plant.
    pub(super) fn place_canceled(
        &mut self,
        placer: u32,
        pos: BlockPos,
        state: BlockStateId,
        placed_against: BlockStateId,
        companion: Option<(BlockPos, BlockStateId)>,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::EntityPlace) {
            return false;
        }
        let placement = match companion {
            None => Placement::Single,
            Some((at, extra)) => {
                let (Ok(state), Ok(extra)) = (state.try_into_api(), extra.try_into_api()) else {
                    return false;
                };
                Placement::Multi(Vec::from([
                    BlockPlacement::new(pos, state),
                    BlockPlacement::new(at, extra),
                ]))
            }
        };
        let placer = self.entity(placer);
        let mut canceled = false;
        self.native_entity_place(placer, pos, state, placed_against, placement, &mut canceled);
        canceled
    }
    /// Asks the mods about the block the player's `ctx` would place (`entity_place`): nothing is
    /// previewed unless a mod listens.
    pub(super) fn review_player_placement(
        &mut self,
        ctx: &PlaceContext,
        stack: &ItemStack,
    ) -> PlacementReview {
        if !mod_api::__private::listened(mod_api::HookId::EntityPlace) {
            return PlacementReview::Unasked;
        }
        let Some(reviewed) = self.with_placed_stack(stack, |b, level, ticks| {
            b.review_placement(level, ticks, ctx)
        }) else {
            return PlacementReview::Nothing;
        };
        let preview = reviewed.plan;
        let against_pos = ctx.placed_against_pos(preview.pos);
        let against = self
            .world
            .block(against_pos.x, against_pos.y, against_pos.z);
        let (_, entity) = self.native_clicker();
        if self.place_canceled(
            entity.cast_unsigned(),
            preview.pos,
            preview.state,
            against,
            preview.companion,
        ) {
            PlacementReview::Canceled
        } else {
            PlacementReview::Reviewed(reviewed)
        }
    }
    /// Places what `review` let through: a listener that changes what the placement rules read
    /// must not send the block to a position or state no listener was shown.
    pub(super) fn place_reviewed(
        &mut self,
        ctx: &PlaceContext,
        stack: &ItemStack,
        review: &PlacementReview,
    ) -> horizon_world::level::PlaceOutcome {
        self.with_placed_stack(stack, |b, level, ticks| match review {
            PlacementReview::Unasked => b.place_block(level, ticks, ctx),
            PlacementReview::Nothing => b.place_block_reviewed(level, ticks, ctx, None),
            PlacementReview::Canceled => horizon_world::level::PlaceOutcome::Failed,
            PlacementReview::Reviewed(reviewed) => {
                b.place_block_reviewed(level, ticks, ctx, Some(reviewed))
            }
        })
    }
    /// `MobEvent::PlaceBlock`: a mob sets `state` at `pos` unless a mod
    /// cancels `entity_place`. Enderman attempts use `enderman_place_block`.
    pub(super) fn mob_place_block(
        &mut self,
        mob: u32,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> crate::Result<()> {
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let against = self.world.block(pos[0], pos[1] - 1, pos[2]);
        let kind = self
            .mobs
            .iter()
            .find(|m| m.id == mob)
            .map(|m| m.kind.id.clone());
        if self.place_canceled(mob, at, state, against, None) {
            return Ok(());
        }
        let facts = self.res.facts();
        let from = facts
            .get(self.world.block(pos[0], pos[1], pos[2]))
            .name
            .clone();
        let to = facts.get(state).name.clone();
        self.level_set(pos, state)?;
        if let Some(kind) = kind {
            self.native_entity_change_block(mob, &kind, pos, &from, &to);
        }
        Ok(())
    }
    /// The player clicking, as the block-use hooks name them: the acting
    /// player's UUID and entity id on a server, this client's own player on
    /// a client.
    pub(super) fn native_clicker(&mut self) -> (u128, i32) {
        if self.remote.is_some() {
            return (self.own_uuid(), self.own_entity_id());
        }
        let entity = self
            .lan_acting_entity
            .map_or_else(|| self.own_entity_id(), |id| id as i32);
        (self.native_acting_id(), entity)
    }
    /// `PlayerInteractEvent.RightClickBlock` for a click on `hit` with
    /// `hand` holding `stack`: what the mods let it use.
    pub(super) fn right_click_block(
        &mut self,
        hit: &super::Hit,
        hand: Hand,
        stack: Option<&ItemStack>,
    ) -> BlockClickAnswer {
        let (mut use_block, mut use_item) = (TriState::Default, TriState::Default);
        if !mod_api::__private::listened(mod_api::HookId::RightClickBlock) {
            return BlockClickAnswer::Go {
                use_block,
                use_item,
            };
        }
        let Ok(snapshot) = stack.try_into_api() else {
            return BlockClickAnswer::Go {
                use_block,
                use_item,
            };
        };
        let click = self.block_click(hit, hand, snapshot.as_ref());
        let (mut result, mut canceled) = (mod_api::InteractionResult::Pass, false);
        self.native_right_click_block(
            &click,
            &mut use_block,
            &mut use_item,
            &mut result,
            &mut canceled,
        );
        if canceled {
            BlockClickAnswer::Canceled(result)
        } else {
            BlockClickAnswer::Go {
                use_block,
                use_item,
            }
        }
    }
    /// The chosen phase's broadcast event, before its scoped behaviour.
    pub(super) fn use_item_on_block(
        &mut self,
        hit: &super::Hit,
        hand: Hand,
        stack: Option<&ItemStack>,
        phase: UsePhase,
    ) -> Option<mod_api::InteractionResult> {
        if !mod_api::__private::listened(mod_api::HookId::UseItemOnBlock) {
            return None;
        }
        let snapshot = stack.try_into_api().ok()?;
        let click = self.block_click(hit, hand, snapshot.as_ref());
        let (mut result, mut canceled) = (mod_api::InteractionResult::TryWithEmptyHand, false);
        self.native_use_item_on_block(&click, phase, &mut result, &mut canceled);
        if !canceled {
            return None;
        }
        if phase == UsePhase::ItemAfterBlock
            && result.consumes_action()
            && let Some(stack) = stack
        {
            self.with_hand(hand, |game| {
                if game.remote.is_none() {
                    game.award_stat("used", &stack.item, 1);
                }
                game.apply_after_use_components(stack);
            });
        }
        Some(result)
    }
    /// `ItemStack.onItemUseFirst` for a click on a block: the broadcast
    /// event's `ItemBeforeBlock` phase, then the held item's Part. Canceling skips that Part.
    /// Only `Pass` continues to the block.
    pub(super) fn item_use_first(
        &mut self,
        hit: &super::Hit,
        hand: Hand,
        stack: &ItemStack,
    ) -> Option<mod_api::InteractionResult> {
        if let Some(answer) =
            self.use_item_on_block(hit, hand, Some(stack), UsePhase::ItemBeforeBlock)
        {
            return Some(answer);
        }
        if !mod_api::__private::has_part_hook(mod_api::HookId::OnItemUseFirst) {
            return None;
        }
        let snapshot = stack.try_into_api().ok()?;
        let click = self.block_click(hit, hand, Some(&snapshot));
        let mut answer = None;
        self.native_on_item_use_first(&snapshot, &click, &mut answer);
        answer.filter(|answer| *answer != mod_api::InteractionResult::Pass)
    }
    /// `GameRuleChangedEvent` once the server set the rule `name` to `value`
    /// (`GameRules.set` with a server).
    pub(super) fn game_rule_changed(
        &mut self,
        name: &str,
        value: GameRuleValue,
        actor: Option<&GameRuleActor<'_>>,
    ) {
        if mod_api::__private::listened(mod_api::HookId::GameRuleChanged) {
            self.native_game_rule_changed(name, value, actor);
        }
    }
    /// `MobSplitEvent` for the dying cube mob `m`, which made `count`
    /// children: how many to spawn.
    pub(super) fn mob_split_count(&mut self, m: &horizon_client::mobs::Mob, count: u32) -> u32 {
        if !mod_api::__private::listened(mod_api::HookId::MobSplit) {
            return count;
        }
        let (size, kind) = (m.extra.size, mob_kind(m));
        let (mut count, mut cancel) = (count, false);
        self.native_mob_split(m.id, &kind, size, size / 2, &mut count, &mut cancel);
        if cancel { 0 } else { count.min(64) }
    }
    /// `AnimalTameEvent` for the mob at `index`, whose taming roll by the
    /// player `tamer` (`tamer_entity_id`) succeeded: true when a mod cancels
    /// it, and the taming fails.
    pub(super) fn animal_tame_cancelled(
        &mut self,
        index: usize,
        tamer: u128,
        tamer_entity_id: i32,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::AnimalTame) {
            return false;
        }
        let m = &self.mobs[index];
        let (entity, kind) = (m.id, mob_kind(m));
        let mut cancel = false;
        self.native_animal_tame(tamer, tamer_entity_id, entity, &kind, &mut cancel);
        cancel
    }
    /// `entity_tame` for the pet at `index`, just tamed by its owner.
    pub(super) fn pet_tamed(&mut self, index: usize) {
        if !mod_api::__private::listened(mod_api::HookId::EntityTame) {
            return;
        }
        let m = &self.mobs[index];
        let (entity, kind) = (m.id, mob_kind(m));
        let owner = m
            .extra
            .owner
            .map(horizon_client::lan::playerdata::ints_uuid);
        self.native_entity_tame(entity, &kind, owner);
    }
    /// The acting player as the hook points name one: the guest whose turn
    /// it is, else the host.
    pub(super) fn native_acting_id(&mut self) -> u128 {
        horizon_client::lan::playerdata::ints_uuid(self.acting_player_uuid())
    }

    /// Tells the mods of the chunks that came into this level.
    pub(super) fn native_chunks_loaded(&mut self) {
        let loaded = std::mem::take(&mut self.world.loaded_chunks);
        if self.remote.is_some() {
            return;
        }
        let dimension = self.dim.id();
        if let Some(host) = self.lan.as_mut() {
            host.hub
                .terrain_residency_changed(loaded.iter().map(|&(x, z, _)| (x, z)));
            let lit = self
                .world
                .light_log
                .iter()
                .flat_map(|log| log.keys().copied());
            host.hub.warm_admitted_terrain(
                &self.world,
                &self.streaming,
                loaded.iter().map(|&(x, z, _)| (x, z)).chain(lit),
            );
        }
        if let Some(census) = self.collect_chunk_provenance(loaded.iter().map(|&(x, z, _)| (x, z)))
        {
            self.publish_provenance_census(horizon_core::provenance::Pass::Load, &census);
        }
        for (x, z, new) in loaded {
            self.native_chunk_load(dimension, [x, z], new);
        }
    }
    /// Tells the mods of the chunks leaving this level, after their last save.
    pub(super) fn native_chunks_unloaded(
        &mut self,
        unloaded: &[std::sync::Arc<horizon_client::chunk::Chunk>],
    ) {
        if self.remote.is_some() {
            return;
        }
        self.unload_fishing_hooks(unloaded);
        let dimension = self.dim.id();
        if let Some(host) = self.lan.as_mut() {
            host.hub
                .terrain_residency_changed(unloaded.iter().map(|chunk| (chunk.x, chunk.z)));
        }
        for chunk in unloaded {
            self.native_chunk_and_block_entities_unload(dimension, [chunk.x, chunk.z]);
        }
    }
    /// The players still here leave with the server (`PlayerList.removeAll`):
    /// the mods hear it once, whichever path closes it.
    pub(super) fn native_players_leaving(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if std::mem::replace(&mut host.players_told_left, true) {
            return;
        }
        let players: Vec<(u32, u128, String, crate::game::Dim)> = host
            .hub
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online())
            .map(|g| {
                (
                    g.conn,
                    g.uuid,
                    g.name.clone(),
                    crate::game::Dim::from_name(g.dimension),
                )
            })
            .collect();
        // They are all still here: each hears of its leave first, then of its logout, in the
        // level they are in.
        let back = self.dim;
        for (conn, player, name, level) in &players {
            if self.enter_level(*level).is_ok() {
                self.announce_player_leaving(*conn, *player, name, "Server closed");
            }
        }
        if let Err(e) = self.enter_level(back) {
            log::error!("could not reopen {}: {e}", back.id());
        }
        for (_, player, name, _) in players {
            self.native_player_logged_out(player, &name);
        }
    }
    /// The mobs from index `from` on are new in the world.
    pub(super) fn native_mobs_joined(&mut self, from: usize, natural: bool) {
        self.join_spawn_tags(from);
        // A mod can keep a mob out; it is then taken out and not told of.
        self.native_joins_flush(false, 0);
        // One branch for the whole batch, before any kind string is built: with no
        // `mob_spawned` listener the dispatch would only build nothing and return.
        if !mod_api::__private::listened(mod_api::HookId::MobSpawned) {
            return;
        }
        for i in from..self.mobs.len() {
            let m = &self.mobs[i];
            let (kind, pos) = (mob_kind(m), [m.position.x, m.position.y, m.position.z]);
            self.native_mob_spawned(self.dim.id(), &kind, pos, natural);
        }
    }
    /// The acting player's blow killed mob `index`.
    pub(super) fn native_kill_event(&mut self, index: usize) {
        // Resolve the acting player first, listener or not: for the host this
        // lazily creates `level.player_uuid`, which the kill's caller reads
        // next (e.g. thorns' `remember_mob_player_credit`, a no-op while the
        // UUID is still `None`). Only the kind string and dispatch are skipped.
        let player = self.native_acting_id();
        if !mod_api::__private::listened(mod_api::HookId::MobKilled) {
            return;
        }
        let (entity, kind) = (self.mobs[index].id, mob_kind(&self.mobs[index]));
        self.native_mob_killed(player, entity, &kind);
    }
    /// The acting player's hit landed on mob `index`, holding `stack`.
    pub(super) fn native_hurt_enemy_event(&mut self, stack: &ItemStack, index: usize) {
        let mob = &self.mobs[index];
        let kind = ["minecraft:", mob.kind.id.trim_start_matches("minecraft:")].concat();
        self.native_hurt_enemy(stack, mob.id, &kind);
    }
    /// `Inventory.tick` for the acting player: each carried stack goes through
    /// `native_inventory_tick`.
    pub(super) fn native_inventory_ticks(&mut self) {
        if self.player.is_none() {
            return;
        }
        for i in 0..self.inventory.len() {
            self.native_slot_tick(i as i32, i == self.selected);
        }
        // Head first here; `Inventory` saves feet as 100 and head as 103.
        for i in 0..self.armor.len() {
            self.native_slot_tick(103 - i as i32, false);
        }
        self.native_slot_tick(-106, false);
    }
    fn native_slot_tick(&mut self, slot: i32, selected: bool) {
        if !mod_api::__private::has_part_hook(mod_api::HookId::InventoryTick) {
            return;
        }
        let Some(stack) = self.native_carried_slot(slot).and_then(|s| s.clone()) else {
            return;
        };
        self.native_inventory_tick(&stack, slot, selected);
        if let Some(stack) = self.native_carried_slot(slot)
            && stack.as_ref().is_some_and(|s| s.count == 0)
        {
            *stack = None;
        }
    }
    /// The slot a player's carried stack is in, by `native_inventory_tick`'s
    /// numbers: none for another number.
    pub(super) fn native_carried_slot(&mut self, slot: i32) -> Option<&mut Option<ItemStack>> {
        match slot {
            0.. if (slot as usize) < self.inventory.len() => self.inventory.get_mut(slot as usize),
            100..=103 => self.armor.get_mut(103 - slot as usize),
            -106 => Some(&mut self.offhand),
            _ => None,
        }
    }
    /// `EntityBlock.newBlockEntity` of block `name`: Horizon's own, else a
    /// native mod's, made as a write of the level creates it
    /// (`GameLevel::new_block_entity`). Only a declared mod type builds the
    /// level.
    pub(super) fn new_block_entity(&mut self, name: &str) -> Option<BlockEntity> {
        if horizon_client::block_entity_types::type_for(name).is_none() {
            return block_entity_for_block(
                &self.pack.assets.registry,
                self.res.facts(),
                name,
                Compound::default(),
            );
        }
        self.with_level(|_, level, _| level.new_block_entity(name))
    }
    /// Compile static state-factory ownership once per level, including on clients.
    pub(super) fn ensure_stateful_entity_table(&mut self) {
        if self.world.block_entities.has_stateful_entity_table() {
            return;
        }
        let registry = &self.pack.assets.registry;
        use horizon_client::block_entity_types::{WATER_CAULDRON, type_for};
        let water_cauldron = type_for(WATER_CAULDRON).is_some();
        let mut blocks = FxHashMap::default();
        let states = (0..registry.len() as u32)
            .map(|id| {
                let Some(state) = registry.state(BlockStateId(id)) else {
                    return false;
                };
                if water_cauldron && state.name == WATER_CAULDRON {
                    return true;
                }
                if state.name.starts_with("minecraft:") {
                    return false;
                }
                *blocks.entry(state.name.as_str()).or_insert_with(|| {
                    let mut stateful = false;
                    self.native_stateful_block_entity(&state.name, &mut stateful);
                    stateful
                })
            })
            .collect();
        self.world.block_entities.set_stateful_entities(states);
    }
    /// Create a block entity from an actual state using the level's creation hook.
    pub(super) fn new_block_entity_for_state(
        &mut self,
        state: BlockStateId,
    ) -> Option<BlockEntity> {
        self.ensure_stateful_entity_table();
        if self.world.block_entities.stateful_entity(state.0) {
            return self.with_level(|_, level, _| level.new_block_entity_for_state(state));
        }
        // Only a mod's block entity needs the level. Its view lists every player,
        // cart, arrow and open menu, and this runs for every block a packet writes.
        let registry = &self.pack.assets.registry;
        let info = registry.state(state)?;
        if horizon_client::block_entity_types::type_for(&info.name).is_some() {
            return self.with_level(|_, level, _| level.new_block_entity_for_state(state));
        }
        let mut entity =
            block_entity_for_block(registry, self.res.facts(), &info.name, Compound::default())?;
        entity.apply_state_mode(info.properties.get("mode").map(String::as_str));
        Some(entity)
    }
    /// The tables of the mod blocks' block entities of one kind, by block state: `table` of each
    /// mod block, made once, shared by its states. A table with a `facing` property (given the
    /// block; the table is written for the block facing north) is turned for each state by that
    /// property's value (`machines::turned_faces`); a block whose states don't all give a
    /// direction there keeps it unturned, with a warning.
    fn mod_tables_by_state<T>(
        &self,
        kind: &str,
        mut table: impl FnMut(&str) -> Option<T>,
        facing: impl Fn(&str, &T) -> Option<String>,
        turn: impl Fn(&T, Direction) -> T,
    ) -> FxHashMap<u32, Arc<T>> {
        use crate::game::machines::dir_from_name;
        let registry = &self.pack.assets.registry;
        let mut states: FxHashMap<&str, Vec<(u32, &horizon_world::chunk::BlockProperties)>> =
            FxHashMap::default();
        for i in 0..registry.len() as u32 {
            let Some(state) = registry.state(horizon_world::registry::BlockStateId(i)) else {
                continue;
            };
            if !state.name.starts_with("minecraft:") {
                let block = states.entry(state.name.as_str()).or_default();
                block.push((i, &state.properties));
            }
        }
        let mut out = FxHashMap::default();
        for (block, states) in states {
            let Some(base) = table(block) else {
                continue;
            };
            let Some(property) = facing(block, &base) else {
                let base = Arc::new(base);
                out.extend(states.iter().map(|&(i, _)| (i, Arc::clone(&base))));
                continue;
            };
            let faced: Option<Vec<(u32, Direction)>> = states
                .iter()
                .map(|&(i, properties)| {
                    let value = properties.get(&property)?;
                    Some((i, dir_from_name(value)?))
                })
                .collect();
            let Some(faced) = faced else {
                // Kept, unturned: refusing the declaration would also cost the block the game's
                // own handling of what it stores, such as scattering its items when it is broken.
                log::warn!(
                    "mod block {kind} for {block} keep faces fixed to the world: they turn with \
                     the property `{property}`, which not all of its states give as a direction",
                );
                let base = Arc::new(base);
                out.extend(states.iter().map(|&(i, _)| (i, Arc::clone(&base))));
                continue;
            };
            let mut turned: FxHashMap<Direction, Arc<T>> = FxHashMap::default();
            for (i, toward) in faced {
                let table = turned
                    .entry(toward)
                    .or_insert_with(|| Arc::new(turn(&base, toward)));
                out.insert(i, Arc::clone(table));
            }
        }
        out
    }
    /// The containers of the mod blocks' block entities, by block state
    /// (`native_block_entity_container`), checked; turned by their `facing`.
    pub(super) fn native_containers(&self) -> FxHashMap<u32, Arc<ModContainer>> {
        self.mod_tables_by_state(
            "item slots",
            |block| {
                let mut container = None;
                self.native_block_entity_container(block, &mut container);
                // A content mod's block names its menu in `block/<name>.json`;
                // no native hook answers for it.
                if container.is_none() {
                    container = content_container(block);
                }
                container.and_then(|c| checked_block_container(block, c))
            },
            |block, _| mod_api::__private::parts_installation::block_container_facing(block),
            |c, toward| ModContainer {
                faces: crate::game::machines::turned_faces(&c.faces, toward),
                ..c.clone()
            },
        )
    }
    /// The fluid tanks of the mod blocks' block entities, by block state
    /// (`native_block_entity_fluids`), checked as the containers are; turned by their `facing`.
    pub(super) fn native_fluid_tables(&self) -> FxHashMap<u32, Arc<ModFluidTanks>> {
        self.mod_tables_by_state(
            "fluid tanks",
            |block| {
                let mut fluids = None;
                self.native_block_entity_fluids(block, &mut fluids);
                fluids.map(|mut f| {
                    f.tanks.truncate(16);
                    super::machines::native_fluids::check_filters(
                        &mut f,
                        self.native_tag_items(),
                        |problem| {
                            log::warn!("mod block {} fluid filters: {problem}", block);
                        },
                    );
                    // Clamped, not dropped: the face and fill lists name
                    // tanks by number, which must not shift.
                    for c in &mut f.tanks {
                        *c = (*c).clamp(1, 1_000_000);
                    }
                    let n = f.tanks.len();
                    for list in f.faces.iter_mut().chain([&mut f.inputs, &mut f.outputs]) {
                        list.retain(|&t| t < n);
                    }
                    f
                })
            },
            |_, f| f.facing.clone(),
            |f, toward| {
                let mut turned = f.clone();
                turned.faces = crate::game::machines::turned_faces(&f.faces, toward);
                turned
            },
        )
    }
    /// The energy buffers of the mod blocks' block entities, by block state
    /// (`native_block_entity_energy`), checked as the containers are; turned by their `facing`.
    pub(super) fn native_energy_tables(&self) -> FxHashMap<u32, Arc<ModEnergyBuffer>> {
        self.mod_tables_by_state(
            "energy faces",
            |block| {
                let mut energy = None;
                self.native_block_entity_energy(block, &mut energy);
                energy.filter(|e| e.capacity >= 1).map(|mut e| {
                    e.max_insert = e.max_insert.clamp(0, e.capacity);
                    e.max_extract = e.max_extract.clamp(0, e.capacity);
                    e
                })
            },
            |block, _| mod_api::__private::parts_installation::block_energy_facing(block),
            |e, toward| ModEnergyBuffer {
                insert_faces: crate::game::machines::turned_faces(&e.insert_faces, toward),
                extract_faces: crate::game::machines::turned_faces(&e.extract_faces, toward),
                ..e.clone()
            },
        )
    }
    /// Whether a native mod's block `name` has a ticking block entity.
    pub(in crate::game) fn native_ticks(&self, name: &str) -> bool {
        let mut ticks = false;
        self.native_block_entity_ticks(name, &mut ticks);
        ticks
    }
    /// A mod block's container at `key` opens its menu: its slots grown to
    /// the menu's. False for any other block.
    pub(super) fn open_mod_menu(&mut self, key: Pos) -> bool {
        let state = self.world.block(key.0, key.1, key.2).0;
        let Some(c) = self.world.block_entities.mod_container(state) else {
            return false;
        };
        let slots = c.slots;
        let Some(menu) = c.menu.clone() else {
            return false;
        };
        // A content mod's block keeps no block entity until its menu is first opened.
        if !matches!(
            self.world.block_entities.get(&key),
            Some(BlockEntity::Mod(_))
        ) {
            self.world.block_entities.insert(
                key,
                BlockEntity::Mod(Box::new(crate::containers::ModBlockEntity::new(
                    menu,
                    crate::containers::ModBlockEntityFields {
                        items: vec![None; slots],
                        ..Default::default()
                    },
                ))),
            );
        }
        let Some(BlockEntity::Mod(m)) = self.world.block_entities.get_mut(&key) else {
            return false;
        };
        if m.items.len() < slots {
            m.items.resize(slots, None);
        }
        true
    }
    /// Updates the tracked opener count for a mod container immediately on
    /// open/close (`ContainerOpenersCounter.incrementOpeners` /
    /// `decrementOpeners`). Returns `Some((previous, count))` when the count
    /// changed.
    fn apply_mod_container_opener_delta(
        &mut self,
        pos: (i32, i32, i32),
        open: bool,
    ) -> Option<(u32, u32)> {
        if open && self.mod_menu_at(pos).is_none() {
            return None;
        }
        mod_container_opener_delta(
            &mut self.mod_container_viewers,
            self.dim.id(),
            pos,
            open,
            self.world.game_time,
        )
    }
    /// Immediate `ContainerOpenersCounter.incrementOpeners` /
    /// `decrementOpeners` for a mod container opened or closed by the host
    /// player or a copper golem. Fires `mod_container_viewers` immediately and
    /// posts `minecraft:container_open` / `minecraft:container_close` on zero
    /// crossings.
    pub(in crate::game) fn mod_container_opener_changed(
        &mut self,
        pos: (i32, i32, i32),
        open: bool,
        who: Option<horizon_client::mobs::Who>,
    ) {
        let Some((previous, count)) = self.apply_mod_container_opener_delta(pos, open) else {
            return;
        };
        let dim = self.dim.id();
        self.native_mod_container_viewers(dim, [pos.0, pos.1, pos.2], count, previous);
        if let Some(event) =
            mod_container_zero_crossing_event(previous, count, self.mod_menu_at(pos).is_some())
        {
            self.post_block_game_event(event, [pos.0, pos.1, pos.2], who, None);
        }
    }
    /// Immediate `ContainerOpenersCounter.incrementOpeners` /
    /// `decrementOpeners` for a mod container opened or closed by guest `conn`.
    pub(in crate::game) fn mod_container_guest_opener_changed(
        &mut self,
        conn: u32,
        pos: (i32, i32, i32),
        open: bool,
    ) {
        let Some((previous, count)) = self.apply_mod_container_opener_delta(pos, open) else {
            return;
        };
        let dim = self.dim.id();
        self.native_mod_container_viewers(dim, [pos.0, pos.1, pos.2], count, previous);
        if let Some(event) =
            mod_container_zero_crossing_event(previous, count, self.mod_menu_at(pos).is_some())
        {
            let post = |game: &mut Self| {
                game.post_block_game_event(
                    event,
                    [pos.0, pos.1, pos.2],
                    Some(horizon_client::mobs::Who::Player),
                    None,
                );
            };
            if self.lan_acting == Some(conn) {
                post(self);
            } else {
                self.as_guest(conn, post);
            }
        }
    }
    /// `ContainerOpenersCounter.getOpenCount` for the mod container at `pos`:
    /// non-spectator guests in this level, the host's own player, and copper
    /// golems (`chest_openers`).
    fn count_mod_container_openers(&self, pos: (i32, i32, i32)) -> u32 {
        if self.mod_menu_at(pos).is_none() {
            return 0;
        }
        let mut count = 0u32;
        if let Some(host) = &self.lan {
            for g in host
                .hub
                .guests
                .iter()
                .filter(|g| host.hub.here(g) && !g.spectator())
            {
                if let Some(m) = &g.menu
                    && m.slots == Slots::Block(pos)
                {
                    count = count.saturating_add(1);
                }
            }
        }
        if self.container == Some(pos) && !self.spectator() {
            count = count.saturating_add(1);
        }
        // The golems' openers are kept at the container's stored position.
        let stored = self.world.block_entities.stored(pos);
        if let Some(&(golems, _)) = self.world.chest_openers.get(&stored) {
            count = count.saturating_add(golems.max(0) as u32);
        }
        count
    }
    /// `ContainerOpenersCounter.recheckOpeners` for the open mod containers of
    /// the level in place: every five ticks while open (`CHECK_TICK_DELAY`),
    /// recount openers and reconcile any drift (for example, a viewer switching
    /// to spectator or the block disappearing), emitting `mod_container_viewers`
    /// on changes and `container_open` / `container_close` on zero crossings.
    pub(super) fn tick_mod_container_viewers(&mut self) {
        let dim = self.dim.id();
        let now = self.world.game_time;
        let mut due: Vec<(i32, i32, i32)> = self
            .mod_container_viewers
            .iter()
            .filter_map(|(&(d, pos), &(_, next_recheck))| {
                (d == dim && now >= next_recheck).then_some(pos)
            })
            .collect();
        if due.is_empty() {
            return;
        }
        due.sort_unstable();
        for pos in due {
            let count = self.count_mod_container_openers(pos);
            let Some((previous, count)) =
                mod_container_recheck_entry(&mut self.mod_container_viewers, dim, pos, count, now)
            else {
                continue;
            };
            self.native_mod_container_viewers(dim, [pos.0, pos.1, pos.2], count, previous);
            if let Some(event) =
                mod_container_zero_crossing_event(previous, count, self.mod_menu_at(pos).is_some())
            {
                self.post_block_game_event(event, [pos.0, pos.1, pos.2], None, None);
            }
        }
    }
}
