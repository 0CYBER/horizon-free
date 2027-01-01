//! Core world tick loop, block mining/breaking, landing, container menus, combat, and XP.

use super::*;

impl Game<'_> {
    /// `DecoratedPotBlock.playerWillDestroy`: a pot mined with an item in
    /// `breaks_decorated_pots`, unless an enchantment prevents shattering, is
    /// cracked first (flags 260), so it shatters into its sherds.
    pub(super) fn crack_mined_pot(&mut self, pos: [i32; 3], state: BlockStateId) -> BlockStateId {
        let registry = &self.pack.assets.registry;
        let Some(mut pot) = registry
            .state(state)
            .filter(|s| s.name == "minecraft:decorated_pot")
            .cloned()
        else {
            return state;
        };
        let Some(held) = self.held() else {
            return state;
        };
        let breaks = self
            .res
            .items()
            .item_tags
            .get("minecraft:breaks_decorated_pots")
            .is_some_and(|t| t.contains(&*held.item));
        let enchantments = &self.stations().enchantments;
        // `EnchantmentHelper.hasTag`.
        let kept = held
            .all_enchantments()
            .iter()
            .any(|(e, _)| enchantments.in_tag("minecraft:prevents_decorated_pot_shattering", e));
        if !breaks || kept {
            return state;
        }
        pot.properties.insert("cracked".into(), "true".into());
        let Ok(cracked) = registry.resolve(&pot) else {
            return state;
        };
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| b.set_block(level, ticks, at, cracked, 260));
        cracked
    }
    /// The checks and `break_block` hook of `ServerPlayerGameMode.destroyBlock`
    /// (`CommonHooks.fireBlockBreak`): `Ok(Some((state, exp_to_drop)))` when the break may
    /// proceed, `Ok(None)` when a check or a `break_block` listener refused it. A real break
    /// (`real_break`) takes a held debug stick's click and prepares part break experience; a veto
    /// ask answers the same refusal without selecting a property on the held stack, firing
    /// `exp_drop`, or advancing the level RNG.
    pub(in crate::game) fn break_block_allowed(
        &mut self,
        pos: [i32; 3],
        real_break: bool,
    ) -> Result<Option<(horizon_world::registry::BlockStateId, Option<u32>)>> {
        // DebugStickItem.canDestroyBlock: a left click selects a property and
        // never destroys the block.
        if !self.debug_stick_can_destroy(pos, real_break)? {
            return Ok(None);
        }
        // ServerPlayerGameMode.destroyBlock.
        if self.block_action_restricted(pos) {
            return Ok(None);
        }
        if !self
            .res
            .items()
            .can_destroy_block(self.held(), self.creative)
        {
            return Ok(None);
        }
        // ServerPlayerGameMode.destroyBlock (and MultiPlayerGameMode.destroyBlock
        // on the client): a GameMasterBlock stays when the player cannot use
        // game master blocks (Player.canUseGameMasterBlocks).
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if !self.can_use_game_master_blocks()
            && is_game_master_block(&self.res.facts().get(state).name)
        {
            return Ok(None);
        }
        // Native mods, once the game allowed the break: a canceled one keeps
        // the block, and a guest's acknowledgement puts it back in its world.
        let mut canceled = false;
        let mut exp_to_drop = None;
        if real_break {
            self.native_break_block(pos, state, &mut canceled, &mut exp_to_drop);
        } else {
            self.native_break_block_veto(pos, state, &mut canceled);
        }
        if canceled {
            return Ok(None);
        }
        Ok(Some((state, exp_to_drop)))
    }
    pub(super) fn break_block_as_player(&mut self, pos: [i32; 3]) -> Result<bool> {
        let Some((state, exp_to_drop)) = self.break_block_allowed(pos, true)? else {
            return Ok(false);
        };
        let broken = state;
        let facts = self.res.facts().get(state).clone();
        let held = self.held().cloned();
        let key = (pos[0], pos[1], pos[2]);
        // `ShulkerBoxBlock.getDrops` unpacks a loot-table box with the
        // breaking player (`RandomizableContainer.unpackLootTable`): luck,
        // this-entity and the generate-loot trigger. Other containers
        // unpack playerless on break, and a creative break never drops.
        let loot_player = (!self.creative && storage::is_shulker_box_name(&facts.name))
            .then(|| self.breaking_player())
            .flatten();
        self.unpack_loot(container_loot::LootTarget::Block(key), loot_player);
        let loot_entity = if self.creative {
            None
        } else {
            self.loot_block_entity(pos, &facts.name)
        };
        // `BlockEntity.collectImplicitComponents`, asked while the block entity still stands.
        let implicit = loot_entity
            .as_ref()
            .and_then(|_| self.mod_entity_components(pos));
        let live = self.live_block_entity(key, &facts.name);
        if let Some((entity, _)) = &live {
            self.pending
                .record_from(&self.world, pos, entity, &facts.name);
        } else if let Some(tag) = spill::saved_entity(&self.world, pos) {
            self.pending.record_saved(pos, &tag);
        }
        let hive = match self.world.block_entities.get(&key) {
            Some(BlockEntity::Beehive(h)) => self.hive_state(pos).map(|s| ((**h).clone(), s)),
            _ => None,
        };
        let filled_hive = hive
            .as_ref()
            .is_some_and(|(h, (honey, _))| !h.bees.is_empty() || honey.is_some_and(|l| l > 0));
        let creative = self.creative;
        // `DoublePlantBlock.playerWillDestroy` drops before the removal, while
        // its loot table still finds the other half; its `playerDestroy` drops
        // nothing more.
        let double_plant = !creative
            && self
                .res
                .behaviours()
                .data(state)
                .is(horizon_world::level::classes::Class::DoublePlant);
        let plant_drops =
            double_plant.then(|| self.block_loot_at(pos, state, held.as_ref(), None, None));
        // The block's parts first, then playerWillDestroy and Level.removeBlock.
        let (removed, state, harvest) =
            self.player_destroy_block_removal(pos, state, &facts, held.as_ref(), filled_hive);
        if !creative {
            // The stack as the removal left it: a listener may have swapped it.
            let held = self.held().cloned();
            // `ServerPlayerGameMode.destroyBlock` calls `mineBlock` for a block already
            // gone too, also when a `break_block` listener took it. A block a mod's part
            // kept is still there.
            let there = self.world.block(pos[0], pos[1], pos[2]);
            let gone = matches!(
                &*self.res.facts().get(there).name,
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            );
            if removed || gone {
                self.mine_block_with_held(&facts.name, facts.hardness);
            }
            if removed && harvest {
                // Block.playerDestroy: the mined statistic, the exhaustion and the drops.
                self.award_stat("mined", &facts.name, 1);
                if let Some(p) = self.player.as_mut() {
                    p.cause_food_exhaustion(0.005);
                }
                let stacks = plant_drops.unwrap_or_else(|| {
                    self.block_loot_at(pos, state, held.as_ref(), loot_entity, implicit)
                });
                let silk = held
                    .as_ref()
                    .is_some_and(|h| h.enchantment_level("minecraft:silk_touch") > 0);
                // `BeehiveBlock.playerDestroy`: `EnchantmentHelper.hasTag`
                // for `#prevents_bee_spawns_when_mining`, which a data pack
                // may add enchantments to beyond silk touch.
                let prevent_bee_spawns = held.as_ref().is_some_and(|h| {
                    self.stations()
                        .enchantments
                        .has_tag(h, "minecraft:prevents_bee_spawns_when_mining")
                });
                // Block.dropResources: the item entities, then spawnAfterBreak's
                // experience, with the mods' say between the two.
                let breaker = Some(self.native_acting_id());
                let dropped = self.player_block_dropped(
                    (pos, state),
                    (breaker, held.as_ref(), live),
                    (stacks, exp_to_drop),
                );
                let canceled = dropped.canceled;
                if let Some(kept) = self.break_collect.as_mut() {
                    kept.extend(dropped.items.into_iter().map(|item| item.stack));
                    if dropped.experience > 0 {
                        self.spawn_orbs(pos.map(|v| f64::from(v) + 0.5), dropped.experience);
                    }
                } else {
                    self.spawn_block_drops(pos, dropped);
                }
                // BeehiveBlock.playerDestroy: a preventing enchantment keeps
                // the bees in, so the trigger counts them; otherwise they
                // are out already.
                if let Some((hive, (honey, facing))) = hive {
                    let bees = if prevent_bee_spawns {
                        hive.bees.len() as i64
                    } else {
                        0
                    };
                    if !prevent_bee_spawns {
                        self.hive_broken_by_player(pos, hive, honey, facing);
                    }
                    self.trigger_bee_nest_destroyed(broken, held.as_ref(), bees);
                }
                // InfestedBlock.spawnAfterBreak: its silverfish comes out unless the
                // tool has silk touch (#prevents_infested_spawns) or blocks don't drop.
                if facts.name.starts_with("minecraft:infested_")
                    && !silk
                    && !canceled
                    && self
                        .ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::BLOCK_DROPS)
                {
                    let at = [
                        f64::from(pos[0]) + 0.5,
                        f64::from(pos[1]),
                        f64::from(pos[2]) + 0.5,
                    ];
                    if let Some(id) = self.spawn_mob(
                        "minecraft:silverfish",
                        at,
                        false,
                        creatures::SpawnSite::Plain,
                    ) {
                        self.mob_poof(id);
                    }
                }
                // TurtleEggBlock.playerDestroy: after the drops, one egg of a
                // mined stack is taken and the rest stay.
                horizon_threads::work::clear_work();
                self.with_level(|b, level, ticks| {
                    b.turtle_egg_destroyed_by_player(
                        level,
                        ticks,
                        BlockPos::new(pos[0], pos[1], pos[2]),
                        broken,
                    );
                });
            }
            // IceBlock.playerDestroy: the ice melts back into water (the
            // #prevents_ice_melting tool tag holds only silk touch).
            let prevents_melting = held
                .as_ref()
                .is_some_and(|h| h.enchantment_level("minecraft:silk_touch") > 0);
            if removed {
                horizon_threads::work::clear_work();
                self.with_level(|b, level, ticks| {
                    b.ice_destroyed_by_player(
                        level,
                        ticks,
                        BlockPos::new(pos[0], pos[1], pos[2]),
                        broken,
                        prevents_melting,
                    );
                });
            }
        }
        // A mod's box that no drop carried (a wrong tool, a box whose item places
        // no shulker box) spills its contents. A creative break's box item has
        // them already (`drop_creative_shulker`).
        if removed && !(creative && spill::places_shulker_box(self.res.items(), &facts.item)) {
            for stack in self.pending.take_leftover(pos, &facts.name) {
                match self.break_collect.as_mut() {
                    Some(kept) => kept.push(stack),
                    None => self.pop_resource(pos, stack),
                }
            }
        }
        self.pending.clear(pos);
        self.process_level_events()?;
        Ok(removed)
    }
    /// The `ItemStack.interactLivingEntity` fallback in `Player.interactOn`,
    /// currently for native Mob entries after the entity's own action passed.
    pub(super) fn item_interact_mob(&mut self, target: Option<InteractTarget>) -> bool {
        if self.spectator() || !mod_api::__private::has_part_hook(mod_api::HookId::ItemInteractMob)
        {
            return false;
        }
        let Some(index) = self.mob_interaction_target(target) else {
            return false;
        };
        let mob = &self.mobs[index];
        if mob.removed || !mob.alive() {
            return false;
        }
        let (entity, kind) = (
            mob.id as i32,
            horizon_client::command::args::normalize(&mob.kind.id),
        );
        let Some(stack) = self.held().filter(|stack| stack.count > 0).cloned() else {
            return false;
        };
        let mut result = None;
        self.native_item_interact_mob(self.hand, entity, &kind, &stack, &mut result);
        result.is_some_and(|answer| self.interaction_consumed(answer))
    }
    /// `ItemStack.applyAfterUseComponentSideEffects`: a used stack with a
    /// `use_cooldown` component starts its entry (`UseCooldown.apply`). A
    /// server's guest also gets `ClientboundCooldownPacket`
    /// (`ServerItemCooldowns.onCooldownStarted`), queued for their turn's end.
    pub(crate) fn apply_use_cooldown(&mut self, stack: &ItemStack) {
        let default = self
            .res
            .items()
            .get(&stack.item)
            .and_then(|i| i.use_cooldown.clone());
        let Some(component) = horizon_client::cooldowns::component(stack, default.as_ref()) else {
            return;
        };
        let group = horizon_client::cooldowns::group(stack, default.as_ref());
        let mut cancel = false;
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            self.native_player_item_cooldown(
                player,
                &name,
                &stack.item,
                component.ticks(),
                &mut cancel,
            );
        }
        if !cancel {
            self.add_cooldown(group, component.ticks());
        } else if self.lan_acting.is_some() {
            // The guest's client started the cooldown itself; 0 ends it there.
            self.guest_cooldowns.push((group, 0));
        }
    }
    /// `ItemCooldowns.addCooldown` (a guest also gets the packet).
    pub(crate) fn add_cooldown(&mut self, group: Arc<str>, ticks: i32) {
        self.cooldowns.add(Arc::clone(&group), ticks);
        if self.lan_acting.is_some() {
            self.guest_cooldowns.push((group, ticks));
        }
    }
    pub(super) fn tick_mining(&mut self) -> Result<()> {
        if self.destroy_delay > 0 {
            self.destroy_delay -= 1;
        }
        if !self.left || self.screen != Screen::Playing || self.dialog_open() {
            self.mining = None;
            return Ok(());
        }
        let Some(hit) = self.pick() else {
            self.mining = None;
            return Ok(());
        };
        // Local-only guards: guests check restrictions on START/destroyBlock, not on tick.
        if self.lan_acting.is_none()
            && (self.block_action_restricted(hit.pos)
                || !self
                    .res
                    .items()
                    .can_destroy_block(self.held(), self.creative))
        {
            self.mining = None;
            return Ok(());
        }
        if self.creative && self.lan_acting.is_none() {
            if self.destroy_delay == 0 {
                self.break_block(hit.pos)?;
                self.destroy_delay = 5;
            }
            return Ok(());
        }
        if self.destroy_delay > 0 {
            return Ok(());
        }
        if self.mining.as_ref().is_none_or(|m| m.pos != hit.pos) {
            self.attack_block(hit.pos)?;
            self.mining = Some(Mining {
                pos: hit.pos,
                progress: 0.0,
                per_tick: 0.0,
                ticks: 0,
            });
        }
        let state = self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
        // An unbreakable block counts its destroy ticks without a swing, unless a
        // block part answers its dig: the answer replaces the whole rule, hardness
        // included, so an answered dig there runs the normal path below.
        let answered = if self.res.facts().get(state).hardness < 0.0 {
            self.destroy_progress_answered(hit.pos)
        } else {
            None
        };
        if self.res.facts().get(state).hardness < 0.0 && answered.is_none() {
            // The server still counts its destroy ticks on an unbreakable block.
            let m = self.mining.as_mut().ok_or("mining")?;
            m.per_tick = 0.0;
            m.ticks += 1;
            let (pos, ticks) = (m.pos, m.ticks);
            self.destroy_progress_event(pos, hit.face, ticks);
            return Ok(());
        }
        let progress = match answered {
            Some(progress) => progress,
            None => self.destroy_progress(hit.pos),
        };
        self.swing_arm();
        let m = self.mining.as_mut().ok_or("mining")?;
        m.per_tick = progress;
        m.progress += progress;
        m.ticks += 1;
        // An instant break at START sends no destroy events.
        if m.progress < 1.0 || m.ticks > 1 {
            let (pos, ticks) = (m.pos, m.ticks);
            self.destroy_progress_event(pos, hit.face, ticks);
        }
        let m = self.mining.as_mut().ok_or("mining")?;
        // ServerPlayerGameMode breaks a player's block at once only when it is instant (START's
        // insta-mine); otherwise it waits for the client's STOP_DESTROY_BLOCK
        // (`guest_stop_digging`), never breaking it on its own count. Breaking it here would
        // take the block from under the player's crack before the player's client predicts the
        // break, so it gets neither particles nor sound.
        if m.progress >= 1.0 && (self.lan_acting.is_none() || m.ticks == 1) {
            let pos = m.pos;
            self.mining = None;
            self.break_block(pos)?;
            self.destroy_delay = 5;
        }
        Ok(())
    }
    /// A column whose surface is a full solid, non-fluid, non-leaf block open to the sky.
    pub(super) fn land_column(&self, x: i32, z: i32) -> Option<i32> {
        if self.dim == Dim::Nether {
            // Below the bedrock ceiling: a solid floor with two air blocks above.
            for y in (32..120).rev() {
                let floor = self.res.facts().get(self.world.block(x, y - 1, z));
                if floor.full_collision
                    && floor.fluid == Fluid::None
                    && self.res.facts().is_air(self.world.block(x, y, z))
                    && self.res.facts().is_air(self.world.block(x, y + 1, z))
                {
                    return Some(y);
                }
            }
            return None;
        }
        let mut y = self.world.top_y() - 1;
        while y > self.world.bottom_y() {
            let s = self.world.block(x, y, z);
            if !self.res.facts().is_air(s) {
                let f = self.res.facts().get(s);
                let ok = f.full_collision
                    && f.fluid == Fluid::None
                    && !f.name.contains("leaves")
                    && f.hardness >= 0.0;
                return ok.then_some(y + 1);
            }
            y -= 1;
        }
        None
    }
    /// Landing rules (farmland trampling, turtle eggs) wrote or removed the block
    /// raw: finish `Level.setBlock`'s neighbour updates, so a crop on trampled
    /// farmland breaks. The local player's and every server player's landings.
    /// The level events they send go out too: a turtle egg's break particles
    /// and sound (`decreaseEggs`' 2001, `Level.destroyBlock`'s for the last).
    ///
    /// A mod hears the change first (`native_entity_change_block_pre`, Bukkit's
    /// `EntityChangeBlockEvent`): cancelling puts the block back and skips the
    /// updates and the events, so nothing the change would have caused happens -
    /// the crop on trampled farmland stays, because breaking it is the
    /// neighbour update below and not a write of its own.
    ///
    /// The game event the rule posts comes back for the caller to post with the
    /// landing player in place (`post_landing_vibration`).
    pub(super) fn landing_block_updates(
        &mut self,
        player: Option<u128>,
        event: &horizon_client::landing::FallEvent,
    ) -> Option<LandingVibration> {
        use horizon_client::landing::FallEvent;
        use horizon_world::block_landing::LandingEvent;
        let mut vibration = None;
        if let FallEvent::BrittleIceStep { position } = *event {
            if let Err(error) = self.brittle_ice_step(position) {
                log::warn!("Horizon: brittle ice step: {error}");
            }
            return None;
        }
        // The block the landing changed, what it replaced, and what it became.
        let (position, from, to, flags) = match *event {
            FallEvent::Write {
                position,
                from,
                state,
                flags,
            } => (position, from, state, flags as i32),
            FallEvent::Destroy {
                position, state, ..
            } => {
                // `Level.destroyBlock`: BLOCK_DESTROY with no source, after the
                // write (`TurtleEggBlock.decreaseEggs`' last egg).
                vibration = Some(LandingVibration {
                    event: "minecraft:block_destroy",
                    position,
                    state,
                    from_entity: false,
                });
                (position, state, self.air_state(), level_flags::UPDATE_ALL)
            }
            // `FarmlandBlock.turnToBaseBlock`'s BLOCK_CHANGE from the entity that
            // trampled it, and `TurtleEggBlock.decreaseEggs`' BLOCK_DESTROY
            // (`Context.of(state)`, no source): the write is already applied.
            FallEvent::BlockEvent {
                kind,
                position,
                state,
                with_entity,
            } => {
                // A cancelled change put the block back: nothing happened.
                let current = self.world.block(position.x, position.y, position.z);
                let cancelled = match kind {
                    LandingEvent::BlockChange => current != state,
                    LandingEvent::BlockDestroy => current == state,
                };
                if cancelled {
                    return None;
                }
                return Some(LandingVibration {
                    event: match kind {
                        LandingEvent::BlockChange => "minecraft:block_change",
                        LandingEvent::BlockDestroy => "minecraft:block_destroy",
                    },
                    position,
                    state,
                    from_entity: matches!(kind, LandingEvent::BlockChange) && with_entity,
                });
            }
            FallEvent::LevelEvent {
                event,
                position,
                data,
            } => {
                self.level_event_at(event, [position.x, position.y, position.z], data);
                return None;
            }
            _ => return None,
        };
        if self.landing_change_cancelled(player, position, from, to) {
            self.world
                .set(position.x, position.y, position.z, from)
                .ok();
            return None;
        }
        if matches!(event, FallEvent::Destroy { .. }) {
            self.level_event_at(2001, [position.x, position.y, position.z], from.0 as i32);
        }
        self.with_level(|b, level, ticks| b.notify_written(level, ticks, position, flags));
        vibration
    }
    /// Post a landing's block game event (`FarmlandBlock.turnToBaseBlock`'s
    /// BLOCK_CHANGE, `TurtleEggBlock.decreaseEggs`' BLOCK_DESTROY) as the player
    /// whose landing it was, who must be in place (`as_guest`). A sculk sensor, a
    /// calibrated sensor and a warden hear it.
    pub(super) fn post_landing_vibration(&mut self, vibration: LandingVibration) {
        let at = [
            vibration.position.x,
            vibration.position.y,
            vibration.position.z,
        ];
        let who = vibration
            .from_entity
            .then_some(horizon_client::mobs::Who::Player);
        self.post_block_game_event(vibration.event, at, who, Some(vibration.state));
    }
    /// `Blocks.AIR.defaultBlockState`: what a landing's destroy leaves.
    pub(super) fn air_state(&self) -> BlockStateId {
        self.pack
            .assets
            .registry
            .default_state("minecraft:air")
            .unwrap_or(BlockStateId(0))
    }
    /// Whether a mod cancelled a landing's block change
    /// (`native_entity_change_block_pre`): asked with the two blocks' names and
    /// the player whose landing it was (`None` when no player did it).
    pub(super) fn landing_change_cancelled(
        &mut self,
        player: Option<u128>,
        position: BlockPos,
        from: BlockStateId,
        to: BlockStateId,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::EntityChangeBlockPre) {
            return false;
        }
        let mut cancel = false;
        self.native_entity_change_block_pre(native_hooks::EntityChangeBlockPreCall {
            player,
            entity: None,
            kind: "minecraft:player",
            pos: [position.x, position.y, position.z],
            from,
            to,
            cancel: &mut cancel,
        });
        cancel
    }
    pub(super) fn tick(&mut self) -> Result<()> {
        if self.agent.hold_server {
            return Ok(());
        }
        self.abort_open_transactions();
        // A logical server has no window to lead and never follows another server.
        if !self.is_logical_server() {
            // Screen and other shared-host hooks can only stage payloads; publish them now.
            self.flush_shared_payloads();
            horizon_client::spans::time("ct_lead", || self.tick_client_lead())?;
            if self.remote.is_some() {
                return self.with_residency_tick(Self::tick_remote);
            }
            // No connection: a client with no level of its own to simulate.
            // The frame loop does not tick at all here (the title screen);
            // the authoritative ticks below are a logical server's alone
            // (`tick_server`'s first level), never the window's.
            return Ok(());
        }
        self.tick_first_level()
    }
    /// One level's authoritative tick: effects, the world's entities and
    /// blocks, and the network hub. A logical server's alone (the first
    /// level through `tick_first_level`, the rest from `tick_server`); a
    /// connected client's copies of the window's own ticks live on the
    /// remote path (`tick_remote_level_body`, `tick_remote_player_body`).
    pub(super) fn tick_world(&mut self, running: bool) -> Result<()> {
        let began = Instant::now();
        // Entities added since the last tick join the level before it ticks.
        span("mods_joins_flush", || self.native_joins_flush(false, 0));
        span("share_spawn_conditions", || self.share_spawn_conditions());
        horizon_client::mobs::sulfur_cube::set_tnt_explodes(
            self.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES),
        );
        self.update_chunk_tickets();
        horizon_client::spans::time("tier_terrain", || self.tier_terrain());
        self.score_destroyed_entities();
        // Prime sculk trackers before any entity moves this tick (see
        // `sculk_prime_if_listening`): a listener that arrived between
        // ticks baselines start-of-tick state, so this tick's movement
        // events are posted, not folded into the baseline.
        self.sculk_prime_if_listening();
        horizon_client::spans::time("tick_effects", || self.tick_effects(running));
        // Player.tick's ItemCooldowns.tick for the window's player (a
        // server's players count theirs down in `tick_guests`).
        self.shield_cooldown = self.shield_cooldown.saturating_sub(1);
        self.cooldowns.tick();
        horizon_client::spans::time("tick_using", || self.tick_using());
        // The player's digging comes in with its packets, before the level
        // ticks; ServerLevel.tick then runs the scheduled and random block
        // ticks before any entity, so what they drop or spawn (dispensed
        // items, popped crops) moves on the tick it appears, as in vanilla.
        // On the server thread the window is a hub guest: drain its packets
        // here too, before falling-block schedules run (#4510).
        horizon_client::spans::time("tick_local_hand", || self.tick_local_hand())?;
        horizon_client::spans::time("postprocess_chunks", || self.postprocess_chunks())?;
        let mut sent = None;
        let mut after_regions = Instant::now();
        if running {
            let started = self.regions.prof.add(region_profile::Step::Pre, began);
            horizon_client::spans::time("tick_lan_packets", || self.tick_lan_packets());
            self.regions.prof.add(region_profile::Step::Net, started);
            // With the parallel tick on, the level's blocks and entities tick by regions on threads of
            // their own (`regions.rs`); the phases below run on what this thread still holds (the data no
            // region owns: chunks outside every region, a fight's dragon, mobs of a level not split).
            horizon_client::spans::time("tick_regions", || self.tick_world_regions())?;
            after_regions = Instant::now();
            sent = horizon_client::spans::time("tick_blocks", || self.tick_blocks())?;
            // What the blocks spawned (a dispensed minecart, a lit TNT, a
            // placed boat) joins before the entities tick.
            span("mods_joins_flush", || self.native_joins_flush(false, 0));
            span("lan_mark_synced", || self.lan_mark_synced());
            // `ServerLevel.addDuringTeleport`: arrivals from an earlier-ticked
            // level must join before both entity-pass cutoffs, so they tick
            // here in the same server tick.
            span("portal_arrivals", || self.tick_portal_arrivals());
            // `EntityTickList.forEach`: what joined before the entity pass
            // (function summons, dropped or dispensed items) ticks in it;
            // what joins during it waits for the next tick
            // (`ensureActiveIsNotIterated`). Primed TNT and falling blocks
            // keep their own packet cutoff (`ordered.announced`, #10063).
            self.ticked_entities_through = self.next_entity;
        }
        // ChunkMap still ticks while /tick freeze holds block/entity ticks.
        if !running {
            self.land_frozen_level();
            // Retry any landed region save obligation or crossed-entity resave that failed earlier.
            self.retry_pending_landed_saves();
            span("save_chunks_eagerly", || self.save_chunks_eagerly());
        }
        self.begin_ordered_ticks();
        // Set beside the early stands below, read again after the mobs.
        let mut late_stands = std::collections::HashSet::new();
        if running {
            horizon_client::spans::time("tick_paintings", || self.tick_paintings());
            horizon_client::spans::time("tick_item_frames", || self.tick_item_frames());
            self.tick_explicit_knots();
            self.tick_summoned_eyes();
            span("vehicle_portals", || self.handle_vehicle_portals());
            self.ordered_before(ordered_tick::Batch::ArmorStands)?;
            // Stands an earlier-joined shulker can reach wait for the mobs
            // below, so its lid push lands before they travel, as in
            // vanilla's join-order tick (`ServerLevel.tick`'s
            // `entityTickList.forEach`); the rest tick here, ahead of a
            // later shulker's push.
            late_stands = self.late_armor_stand_joins();
            self.ordered.hold_after_late_stands(&late_stands);
            horizon_client::spans::time("tick_armor_stands", || {
                self.tick_armor_stands_if(|a| !late_stands.contains(&a.join))
            })?;
            horizon_client::spans::time("tick_cushions", || self.tick_cushions());
            self.ordered_before(ordered_tick::Batch::Boats)?;
            horizon_client::spans::time("tick_boats", || self.tick_ordered_boats())?;
            self.ordered_before(ordered_tick::Batch::Carts)?;
            horizon_client::spans::time("tick_carts", || self.tick_ordered_carts())?;
            self.tick_vehicle_watch();
            horizon_client::spans::time("tick_lecterns", || self.tick_lecterns());
            horizon_client::spans::time("tick_maps", || self.tick_maps());
            self.tick_lodestone_compasses();
            horizon_client::spans::time("tick_bolts", || self.tick_bolts());
            horizon_client::spans::time("tick_fishing", || self.tick_fishing());
            self.ordered_before(ordered_tick::Batch::Tridents)?;
            horizon_client::spans::time("tick_tridents", || self.tick_tridents());
            self.ordered_before(ordered_tick::Batch::Rockets)?;
            horizon_client::spans::time("tick_rockets", || self.tick_rockets());
            horizon_client::spans::time("tick_ominous_item_spawners", || {
                self.tick_ominous_item_spawners()
            });
        }
        if running {
            horizon_client::spans::time("entity_portals", || {
                self.handle_entity_portals();
                self.handle_end_gateway_portals();
            });
            self.items_before_mobs()?;
            // Merged, burnt, despawned or picked up.
            span("mods_leaves_flush", || self.native_leaves_flush());
            span("mods_joins_flush", || self.native_joins_flush(false, 0));
            horizon_client::spans::time("touch_arrows", || self.touch_arrows());
        }
        horizon_client::spans::time("spawn_loaded_entities", || self.spawn_loaded_entities());
        // The players' ender pearls whose chunks have loaded, after the chunks' own entities.
        self.land_waiting_ender_pearls();
        // The ride the player's file names, once the vehicle is in the world.
        self.restore_root_vehicle();
        if running {
            self.ordered_before(ordered_tick::Batch::Mobs)?;
            horizon_client::spans::time("tick_mobs", || self.tick_mobs())?;
            let late_cut = self.ordered.late_stand_cut();
            // The stands an earlier shulker can reach travel now, behind its
            // lid push (delivered with the mobs' events above); stands that
            // joined during the tick wait for the next one, as in vanilla.
            // Each stand ticks at its own join, with the ordered entities that
            // joined before it drained first.
            let mut late_joins: Vec<_> = late_stands.iter().copied().collect();
            late_joins.sort_unstable();
            let born = self.ordered.born;
            let mut moved_stands = Vec::new();
            for join in late_joins {
                let cut = join.min(self.ordered.general_min());
                self.ordered_before_cut(cut)?;
                let moved = horizon_client::spans::time("tick_armor_stands_late", || {
                    self.tick_armor_stands_if(|a| a.join == join && a.join < born)
                })?;
                moved_stands.extend(moved);
            }
            if !moved_stands.is_empty() {
                // `positionRider` for the late stands' passengers: the
                // mobs' seating ran before these stands travelled, so a
                // rider would sit where its stand stood last tick. Only
                // the moved stands' passengers are re-seated (their
                // chains included) — a second full seating pass would
                // re-run the boat seats, which are not idempotent.
                self.position_stand_riders(&moved_stands);
            }
            if late_cut < horizon_client::join_seq::JoinSeq::MAX {
                let late_projectile_min = self
                    .creatures
                    .projectiles
                    .iter()
                    .filter(|p| p.join >= late_cut)
                    .map(|p| p.join)
                    .min()
                    .unwrap_or(horizon_client::join_seq::JoinSeq::MAX);
                let cut = late_projectile_min.min(self.ordered.general_min());
                self.ordered_before_cut(cut)?;
                horizon_client::spans::time("tick_projectiles_late", || {
                    self.tick_projectiles_until(
                        late_cut,
                        horizon_client::join_seq::JoinSeq::MAX,
                        false,
                    )
                })?;
            }
            // Dead, despawned or gone into a hive.
            span("mods_leaves_flush", || self.native_leaves_flush());
            horizon_client::spans::time("recheck_golem_openers", || self.recheck_golem_openers());
            span("mod_viewers", || self.tick_mod_container_viewers());
            // The mobile kinds' entities that joined before the earliest
            // general row still to tick go first, in join order; then the
            // general rows (arismoko/horizon#792), then the mobile kinds' remainder.
            self.ordered_before(ordered_tick::Batch::General)?;
            horizon_client::spans::time("tick_general", || self.tick_general())?;
            // Any remaining ordered entities, including late item turns.
            self.finish_ordered_ticks()?;
            horizon_client::spans::time("tick_experience", || self.tick_experience());
            // Merged, despawned or picked up.
            span("mods_leaves_flush", || self.native_leaves_flush());
            horizon_client::spans::time("entity_portals", || {
                self.find_entity_portals();
                self.resolve_arrivals();
            });
            span("entity_contacts", || self.tick_entity_contacts())?;
        }
        // The rest of the tick's spawns join, and what left is told of.
        span("mods_joins_flush", || self.native_joins_flush(false, 0));
        span("mods_leaves_flush", || self.native_leaves_flush());
        // ServerLevel.tick broadcasts the changed blocks after the scheduled and
        // random ticks (`tick_blocks`), before the block events, the entities
        // and the block entities: what those change goes out with the next
        // tick's. A piston's moved block reaches the clients once their own
        // copy of it finished moving, so a slow tick rate shows it slide
        // (#8430).
        if let (Some(sent), Some(log)) = (sent, self.world.block_log.as_mut()) {
            self.world.block_log_held = log.split_off(sent.min(log.len()));
        }
        let before_lan = self
            .regions
            .prof
            .add(region_profile::Step::Leftover, after_regions);
        horizon_client::spans::time("tick_lan", || self.tick_lan(false));
        let after_lan = self.regions.prof.add(region_profile::Step::Lan, before_lan);
        let held = std::mem::take(&mut self.world.block_log_held);
        if let Some(log) = self.world.block_log.as_mut() {
            log.extend(held);
        }
        span("tick_friends", || self.tick_friends());
        horizon_client::spans::time("tick_sleep", || self.tick_sleep());
        span("sleep_status", || self.announce_sleep_status());
        span("sleep_status", || self.free_left_beds());
        if running {
            horizon_client::spans::time("tick_end", || self.tick_end())?;
            horizon_client::spans::time("end_gateways", || {
                self.find_end_gateway_portals();
                self.resolve_end_gateway_arrivals()
            })?;
            span("end_gateways", || self.keep_gateway_destinations());
        }
        if running {
            // Primed TNT and falling blocks that joined since the spawn packets.
            self.run_ordered_ticks(horizon_client::join_seq::JoinSeq::MAX, true)?;
            span("late_wind_pushes", || self.apply_late_wind_pushes());
            span("late_contacts", || self.tick_late_contacts());
        }
        // Everything that has joined has had its spawn packet and, if it joined
        // before the entity passes (TNT a piston or repeater primed), its first
        // tick in the late pass above (#10063).
        self.ordered.announced = horizon_client::join_seq::JoinSeq::upcoming();
        if running {
            horizon_client::spans::time("tick_moving_pistons", || self.tick_moving_pistons())?;
            horizon_client::spans::time("tick_block_entities", || self.tick_block_entities())?;
            horizon_client::spans::time("tick_sculk_entities", || self.tick_sculk_entities());
            horizon_client::spans::time("tick_sculk_blocks", || self.tick_sculk_blocks())?;
        }
        if running {
            // The bells' and conduits' server tickers (not while paused or frozen).
            // The client copies' anims tick on the remote path instead.
            horizon_client::spans::time("tick_block_entity_servers", || {
                self.tick_block_entity_servers()
            });
            // A conduit's hurt teleports an enderman now (`Enderman.hurtServer`).
            span("settle_hurt_teleports", || self.settle_hurt_teleports())?;
            horizon_client::spans::time("tick_particles", || self.tick_particles());
        }
        // ServerLevel.tick's `entityManager.tick()`, frozen or not, after every
        // block entity ticker (the bells, conduits and gateways above too): the
        // chunks loaded before this pass have their entities loaded from the next.
        self.world.entities_pending.clear();
        if running {
            // MinecraftServer.tickServer: GameTestTicker.SINGLETON.tick().
            span("tick_game_tests", || self.tick_game_tests());
        }
        // ServerBossEvent broadcasts, after this level's entities have ticked.
        span("publish_boss_bars", || self.publish_boss_bars());
        if running {
            horizon_client::spans::time("lan_note_joined", || self.lan_note_joined());
        }
        self.take_vehicle_baselines();
        self.regions.prof.add(region_profile::Step::Late, after_lan);
        Ok(())
    }
    /// The title remains the no-level sentinel while a screen of the game's own
    /// or a mod's own screen covers it: debug options, a link confirmation asked
    /// from the options, or a mod screen. Only UI dispatch ignores it; world
    /// loading and simulation still see it.
    pub(super) fn title_input_active(&self) -> bool {
        self.title.is_some()
            && !matches!(
                self.screen,
                Screen::DebugOptions | Screen::ConfirmLink | Screen::Mod
            )
    }
    /// `EditBox.keyPressed` on the title screens' caret fields: Backspace,
    /// Delete, the arrows, Home and End, word-stepping on
    /// `hasControlDownWithQuirk`.
    pub(super) fn title_caret_key(&mut self, key: KeyCode) {
        let (ctrl, shift) = (self.has_control_down_with_quirk(), self.has_shift_down());
        if let Some(t) = self.title.as_mut() {
            t.field_key(key, ctrl, shift);
        }
    }

    /// The crafting table at `pos` opens: its 3x3 takes `craft_grid`, and the local player's 2x2
    /// waits in `parked_inventory_grid` until `close_container`.
    pub(super) fn use_table_grid(&mut self, pos: [i32; 3]) {
        if self.craft_size == 2 && self.lan_acting.is_none() && self.remote.is_none() {
            self.craft_grid[..4].swap_with_slice(&mut self.parked_inventory_grid);
        }
        self.craft_size = 3;
        self.craft_table = Some(pos);
    }

    /// The cursor and the crafting grid go back to the acting player's inventory, or to the ground
    /// when it is full (`AbstractContainerMenu.removed`, `clearContainer`).
    pub(super) fn return_menu_items(&mut self) {
        let mut returned: Vec<ItemStack> = self.carried.take().into_iter().collect();
        returned.extend(self.craft_grid.iter_mut().filter_map(Option::take));
        for stack in returned {
            if let Some(rest) = self.add_stack_to_inventory(stack)
                && let Some(eye) = self.eye_position()
            {
                // AbstractContainerMenu.dropOrPlaceInInventory: `drop(stack, false)`.
                self.throw_from_eyes(rest, eye, false, false);
            }
        }
    }

    /// `return_menu_items`; behind a crafting table, the local player's 2x2 comes back.
    pub(super) fn leave_grid(&mut self) {
        self.return_menu_items();
        if self.craft_size == 3 && self.lan_acting.is_none() {
            self.craft_grid[..4].swap_with_slice(&mut self.parked_inventory_grid);
        }
        self.craft_size = 2;
        self.craft_table = None;
    }

    pub(crate) fn close_container(&mut self) {
        // `Gui.setScreen` clears the old screen's focus before it goes: the
        // key that closed the container (Tab bound to the inventory) has
        // already moved the focus, and it must not outlive the screen.
        self.pad_clear_focus();
        self.mod_browser_closed();
        self.reset_inventory_clicks();
        self.close_station();
        self.mount_closed();
        self.recipe_ui.reset_screen();
        if self.remote.is_some() {
            return self.remote_close_container();
        }
        self.leave_grid();
        self.open_container_slots = None;
        if let Some(key) = self.container.take() {
            // A cart's or chest boat's items go back to it.
            self.close_cart_container(key);
            let last = self.container_opener_event(key, false);
            if self.mod_menu_at(key).is_some()
                || self
                    .mod_container_viewers
                    .contains_key(&(self.dim.id(), key))
            {
                if last {
                    self.container_edge_sound(key, false);
                }
                if self.lan_acting.is_none() && !self.spectator() {
                    self.mod_container_opener_changed(
                        key,
                        false,
                        Some(horizon_client::mobs::Who::Player),
                    );
                }
            } else if last {
                self.container_edge(key, false, None);
            }
            self.world.mark_dirty((key.0 >> 4, key.2 >> 4));
        }
        self.close_ender_chest();
    }

    /// `ServerLevel.destroyBlockProgress`: breaker `breaker`'s crack on `pos`
    /// (0..=9, anything else takes it away), for every other player strictly
    /// within 32 blocks (`distSqr < 1024.0`).
    pub(crate) fn server_destroy_block_progress(
        &mut self,
        breaker: i32,
        pos: [i32; 3],
        progress: i32,
    ) {
        self.destroy_block_progress(breaker, pos, progress);
        if let Some(host) = self.lan.as_ref() {
            // Vanilla leaves out the breaker itself (`player.getId() != id`).
            let except = host
                .hub
                .guests
                .iter()
                .find(|g| g.entity_id == breaker)
                .map(|g| g.conn);
            host.hub.broadcast_near(
                [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
                32.0,
                &horizon_protocol::packets::play::Clientbound::BlockDestruction(
                    horizon_protocol::packets::play::BlockDestruction {
                        id: breaker,
                        pos,
                        progress: if (0..10).contains(&progress) {
                            progress as u8
                        } else {
                            255
                        },
                    },
                ),
                except,
            );
        }
    }

    /// The mob hit along the view, the distance to it and the point the ray
    /// met its box at, measured from the mob's feet (`EntityHitResult
    /// .getLocation() - entity.position()`, the interact packet's location).
    pub(super) fn mob_hit(&self) -> Option<(usize, f64, [f64; 3])> {
        if let client_targeting::Pick::Fixed(hit) = self.crosshair.mob {
            // The tick's pick was cached before its clicks ran: a mob one of them discarded
            // (a fish in a bucket, whose entry the creature pass drops only at the tick's
            // end) is gone from the level at once, as `Entity.discard` leaves it in vanilla,
            // so a later click this tick finds nothing, not the cached hit.
            return hit.filter(|(i, _, _)| self.mobs.get(*i).is_some_and(|m| !m.removed));
        }
        self.mob_hit_within(self.entity_interaction_range())
    }
    /// [`Game::mob_hit`] out to `reach` instead of the entity interaction range
    /// (`ProjectileUtil.getHitResultOnViewVector` with another range).
    pub(crate) fn mob_hit_within(&self, reach: f64) -> Option<(usize, f64, [f64; 3])> {
        let (eye, dir) = self.aim()?;
        // ProjectileUtil.getEntityHitResult also skips whatever shares the
        // camera entity's root vehicle chain: resolve that root and the
        // passenger links once for the whole pick.
        let camera_root = self.camera_root_vehicle();
        let parents = self.vehicle_parents(camera_root);
        // Only the mob a mod aimed the crosshair at, if it did.
        let range = self.crosshair_mobs();
        pick_entity::pick_mob_within(
            self.mobs.get(range.clone())?,
            eye,
            dir,
            reach,
            [self.riding, self.remote_camera_id()],
            camera_root,
            &|id| parents.get(&id).copied(),
        )
        .map(|(i, distance, at)| (range.start + i, distance, at))
    }
    /// `Player.isSweepAttack` with the player's speed as it is, then
    /// `native_sweep_attack`, on either side: whether the hit on `target` sweeps.
    pub(crate) fn sweep_decision(&mut self, scale: f32, crit: bool, target: &str) -> bool {
        let Some(p) = self.player.as_ref() else {
            return false;
        };
        let sword = self.held().is_some_and(|s| {
            let vanilla = self
                .res
                .items()
                .item_tags
                .get("minecraft:swords")
                .is_some_and(|tag| tag.contains(&*s.item));
            self.stack_can_perform(s, item_abilities::ability::SWORD_SWEEP, vanilla)
        });
        let vanilla = p.is_sweep_attack(scale, crit, sword);
        let (mut sweeping, mut canceled) = (vanilla, false);
        // `setCanceled` skips later mods and keeps the current `sweeping`.
        self.native_sweep_attack(target, vanilla, &mut sweeping, &mut canceled);
        sweeping
    }
    /// `Player.attack`'s `isSweepAttack`, decided before the hit as vanilla does
    /// (`crit`: the hit on a living target is critical): where the sweep plays,
    /// none without one. Reads the charge, so before the hit resets it.
    pub(crate) fn sweep_before_hit(&mut self, target: &str, crit: bool) -> Option<[f64; 3]> {
        let scale = self.attack_strength_scale();
        self.sweep_attack_position(scale, crit, target)
    }
    /// `Player.attack`'s sounds when a vehicle takes the hit (it always does, and
    /// can't be hit critically): knockback when sprinting at full strength, then
    /// strong or weak, or the `sweep` decided before the hit around the vehicle's
    /// box `area`. Before the hit resets the charge (`Player.onAttack`).
    pub(crate) fn vehicle_attack_sounds(
        &mut self,
        area: Aabb,
        sweep: Option<[f64; 3]>,
        magic: Option<i32>,
    ) {
        self.attack_effects(area, sweep, None, false, mace::Spared::Nothing, magic);
    }
    /// A mob explosion (`ServerLevel.explode` with `ExplosionInteraction.MOB`:
    /// blocks are kept without mobGriefing, else the mob_explosion_drop_decay
    /// rule picks decay). Mods are asked through `can_entity_grief` for
    /// `source`, the exploding entity (the rule alone without one).
    pub(super) fn explode_with(
        &mut self,
        source: Option<u32>,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        blast: explosion::ExplosionSource,
    ) -> Result<()> {
        let interaction = if !self.can_entity_grief(source) {
            explosion::BlockInteraction::Keep
        } else {
            self.destroy_type(horizon_client::gamerules::vanilla::MOB_EXPLOSION_DROP_DECAY)
        };
        self.server_explode_from(center, radius, interaction, fire, blast)
    }
    /// Copies of a save batch carrying its live block entities and save data.
    pub(super) fn with_entities<'a>(
        &self,
        chunks: impl IntoIterator<Item = &'a Arc<horizon_client::chunk::Chunk>>,
    ) -> Vec<Arc<horizon_client::chunk::Chunk>> {
        let mut chunks = horizon_client::save::chunks_with_revised_block_entities(
            chunks,
            &self.world.block_entities,
            &self.world.block_names,
        );
        self.attach_save_data_batch(&mut chunks);
        chunks.into_iter().map(Arc::new).collect()
    }
    pub(super) fn tick_mobs(&mut self) -> Result<()> {
        self.sync_mob_death_protection();
        self.tick_creatures()?;
        if !self.entity_attachments.is_empty() {
            self.prune_entity_attachments();
        }
        self.native_mobs_equipment();
        self.tick_equipment_attributes();
        self.position_rider();
        self.tick_player_stat_counters();
        self.tick_scoreboard();
        self.load_bossbars();
        self.tick_worldborder();
        self.tick_subtitles();
        self.spawn_phantoms();
        self.tick_advancements();
        self.tick_player_model();
        Ok(())
    }

    /// `ExperienceOrb.followNearbyPlayer`'s candidates: each orb goes for the
    /// nearest living player within 8 blocks, the host's own or a guest. Each
    /// is the player's feet, the point the orb homes on and the player's UUID.
    pub(crate) fn orb_followed(&self) -> Vec<xp_orb_targeting::OrbCandidate> {
        let spectator = self.spectator();
        let player = self
            .player
            .as_ref()
            .filter(|p| !p.health.dead_or_dying() && !spectator && !self.lan_acting_fake);
        // ExperienceOrb.followNearbyPlayer: each orb goes for the nearest
        // living player within 8 blocks, the host's own or a guest.
        let uuid = self
            .level
            .player_uuid
            .map(horizon_client::lan::playerdata::ints_uuid);
        let mut followed: Vec<xp_orb_targeting::OrbCandidate> = player
            .map(|p| {
                let feet = [p.position.x, p.position.y, p.position.z];
                let eye = f64::from(p.dimensions.eye_height);
                (
                    feet,
                    [feet[0], feet[1] + eye / 2.0, feet[2]],
                    uuid,
                    p.entity_id as u32,
                )
            })
            .into_iter()
            .collect();
        if let Some(host) = self.lan.as_ref() {
            followed.extend(
                host.hub
                    .guests
                    .iter()
                    .filter(|g| {
                        g.placed
                            && g.participates_in_player_simulation()
                            && g.loaded
                            && !g.dead
                            && g.health > 0.0
                    })
                    .filter(|g| !g.spectator())
                    .map(|g| {
                        let p = g.position;
                        (
                            p,
                            [p[0], p[1] + g.eye_height() / 2.0, p[2]],
                            Some(g.uuid),
                            g.entity_id as u32,
                        )
                    }),
            );
        }
        followed
    }
    /// `Player.getVehicle().getBoundingBox()` for the local player's vehicle
    /// (`riding`): a mob, one of `object_target`'s kinds (boat, cart, armour
    /// stand, item frame, painting, the level's own `minecraft:interaction`) or a
    /// tracked special — the same chain `guest_target_box` resolves a guest's
    /// vehicle through.
    pub(super) fn riding_box(&self) -> Option<Aabb> {
        let id = self.riding?;
        if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
            return Some(m.bounds());
        }
        if let Some((lo, hi, _)) = self.object_target(id as i32) {
            return Some(Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            ));
        }
        self.tracked_special_box(id as i32)
    }
    /// `Player.giveExperiencePoints`: `add_experience_levels` runs once for each
    /// level gained or lost, and the mods hear of the level change once.
    pub(crate) fn give_experience_points(&mut self, points: i32) {
        let Some(points) = self.xp_change(points) else {
            return;
        };
        let old_level = self.experience.level;
        self.experience.add_points(points);
        while self.experience.progress < 0.0 {
            let xp = &self.experience;
            let lost = xp.progress * horizon_client::entities::Experience::needed(xp.level) as f32;
            let had_level = xp.level > 0;
            self.add_experience_levels(-1);
            let xp = &mut self.experience;
            xp.progress = if had_level {
                1.0 + lost / horizon_client::entities::Experience::needed(xp.level) as f32
            } else {
                0.0
            };
        }
        while self.experience.progress >= 1.0 {
            let xp = &mut self.experience;
            xp.progress =
                (xp.progress - 1.0) * horizon_client::entities::Experience::needed(xp.level) as f32;
            self.add_experience_levels(1);
            let xp = &mut self.experience;
            xp.progress /= horizon_client::entities::Experience::needed(xp.level) as f32;
        }
        self.native_player_level_changed(old_level);
    }
}
