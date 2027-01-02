/// Keep each block's contribution while vanilla merges stacks across blocks.
#[derive(Default)]
struct ExplosionDrops {
    stacks: Vec<([i32; 3], ItemStack)>,
    blocks: Vec<ExplosionBlockDrops>,
    departures: Vec<horizon_core::provenance::Held>,
}

struct ExplosionBlockDrops {
    pos: [i32; 3],
    state: BlockStateId,
    pieces: Vec<ExplosionDropPiece>,
}

struct ExplosionDropPiece {
    group: usize,
    count: u32,
}

impl Game<'_> {
    /// `ServerLevel.getDestroyType`: a drop decay rule picks between decaying
    /// and plain destruction.
    pub(super) fn destroy_type(
        &self,
        rule: horizon_client::gamerules::RuleIndex,
    ) -> BlockInteraction {
        if self.ui.rules.bool_at(rule) {
            BlockInteraction::DestroyWithDecay
        } else {
            BlockInteraction::Destroy
        }
    }
    /// Runs an explosion whose source empties the hives it destroys
    /// (`BeehiveBlock.getDrops`: primed TNT, creeper, wither skull, wither,
    /// TNT minecart).
    pub(in crate::game) fn with_hive_emptying_blast<R>(
        &mut self,
        blast: impl FnOnce(&mut Self) -> R,
    ) -> R {
        self.combat.hive_emptying_blast = true;
        let result = blast(self);
        self.combat.hive_emptying_blast = false;
        result
    }
    /// `Level.explode` on the server: positions, entities, blocks, fire; then
    /// the client's explosion sound.
    pub(super) fn server_explode(
        &mut self,
        center: [f64; 3],
        radius: f32,
        interaction: BlockInteraction,
        fire: bool,
    ) -> Result<()> {
        self.server_explode_from(
            center,
            radius,
            interaction,
            fire,
            ExplosionSource::default(),
        )
    }
    /// `ServerLevel.explode`: only the direct source's `isSilent` suppresses
    /// the sound; terrain, entity damage and the visual packet are unchanged.
    pub(super) fn server_explode_from(
        &mut self,
        center: [f64; 3],
        radius: f32,
        interaction: BlockInteraction,
        fire: bool,
        source: ExplosionSource,
    ) -> Result<()> {
        self.server_explode_from_cause(center, radius, interaction, fire, source, None)
    }
    /// An explicit `DamageSource` is independent of the blast's indirect owner.
    /// `Some(None)` is explicitly ownerless; `None` keeps the ordinary source.
    pub(super) fn server_explode_from_cause(
        &mut self,
        center: [f64; 3],
        radius: f32,
        interaction: BlockInteraction,
        fire: bool,
        source: ExplosionSource,
        cause: Option<Option<ExplosionCause>>,
    ) -> Result<()> {
        // What the blast breaks is the explosion's, by the entity that went off (`block_changed_by`).
        if horizon_world::level::change_cause::active() {
            let (kind, uuid) = match source.entity {
                Some((id, kind)) => {
                    let words = self.uuid_for(id);
                    let uuid = words
                        .iter()
                        .fold(0u128, |uuid, w| (uuid << 32) | u128::from(*w as u32));
                    (Some(kind.to_owned()), Some(uuid))
                }
                None => (None, None),
            };
            return horizon_world::level::change_cause::scope(
                || horizon_world::level::change_cause::ChangeCause::Explosion { kind, uuid },
                || self.server_explode_caused(center, radius, interaction, fire, source, cause),
            );
        }
        self.server_explode_caused(center, radius, interaction, fire, source, cause)
    }

    fn server_explode_caused(
        &mut self,
        center: [f64; 3],
        radius: f32,
        interaction: BlockInteraction,
        fire: bool,
        source: ExplosionSource,
        cause: Option<Option<ExplosionCause>>,
    ) -> Result<()> {
        let blast = |g: &mut Self| {
            let damage_type = g.blast_damage_type();
            g.server_explode_as_source(center, radius, interaction, fire, damage_type, None, source)
        };
        match cause {
            // A player causes it (a lit TNT's igniter, a mod blast's source):
            // their hits land as that player's.
            None if self.combat.blast_owner_player => {
                let attack = self.blast_owner_attack();
                self.with_attack(attack, blast)
            }
            None => blast(self),
            Some(cause) => {
                let (id, kind) = source.entity.ok_or_else(|| {
                    io::Error::other("an explicit explosion cause needs its direct entity")
                })?;
                let direct = (id, self.explosion_entity_name(id, kind));
                // A player's (who lit the cart or hit the crystal): its hits land as theirs,
                // also when nothing of theirs is going on, as a fuse runs out.
                let attack = cause
                    .as_ref()
                    .filter(|c| c.player)
                    .map(|c| self.player_blast_attack(c.entity.0, c.guest));
                let run = |g: &mut Self| g.with_explosion_cause(cause, direct, blast);
                match attack {
                    Some(attack) => self.with_attack(attack, run),
                    None => run(self),
                }
            }
        }
    }

    /// The blast going off now as the hooks hear it, with the source and
    /// causing entity the combat state holds.
    pub(super) fn explosion_start<'a>(
        &self,
        center: [f64; 3],
        radius: f32,
        interaction: BlockInteraction,
        fire: bool,
        damage_type: &'a str,
    ) -> ExplosionStart<'a> {
        ExplosionStart::from(mod_api::__private::built::ExplosionStart {
            dimension: self.dim.id(),
            center,
            radius,
            fire,
            interaction: match interaction {
                BlockInteraction::Keep => mod_api::BlockInteraction::Keep,
                BlockInteraction::Destroy => mod_api::BlockInteraction::Destroy,
                BlockInteraction::DestroyWithDecay => mod_api::BlockInteraction::DestroyWithDecay,
                BlockInteraction::Trigger => mod_api::BlockInteraction::TriggerBlock,
            },
            damage_type,
            source: self.combat.explosion_source,
            // `getIndirectSourceEntity`, as the blast's attacker is.
            owner: self.blast_attacker().map(|(id, _)| id),
        })
    }
    /// `server_explode` with the damage type the player takes and a block
    /// whose explosion resistance the damage calculator overrides.
    pub(super) fn server_explode_as(
        &mut self,
        center: [f64; 3],
        radius: f32,
        interaction: BlockInteraction,
        fire: bool,
        damage_type: &str,
        resists: Option<([i32; 3], f32)>,
    ) -> Result<()> {
        // A bed's or a respawn anchor's blast: an explosion with no entity behind it.
        horizon_world::level::change_cause::scope(
            || horizon_world::level::change_cause::ChangeCause::Explosion {
                kind: None,
                uuid: None,
            },
            || {
                self.server_explode_as_source(
                    center,
                    radius,
                    interaction,
                    fire,
                    damage_type,
                    resists,
                    ExplosionSource::default(),
                )
            },
        )
    }
    fn server_explode_as_source(
        &mut self,
        center: [f64; 3],
        radius: f32,
        interaction: BlockInteraction,
        fire: bool,
        damage_type: &str,
        resists: Option<([i32; 3], f32)>,
        source: ExplosionSource,
    ) -> Result<()> {
        let start = self.explosion_start(center, radius, interaction, fire, damage_type);
        if self.serving.is_some() || self.options.dedicated.is_some() {
            if self.explosion_start_cancelled(&start) {
                return Ok(());
            }
            self.native_explosion_prime(center, radius);
        }
        // ServerExplosion.explode: the blast is heard from its source.
        self.explode_event(center, source.event);
        let mut targets =
            self.exploded_positions(center, radius, resists, source.portal_proof, &start);
        // `shouldBlockExplode`: a calculator that explodes no blocks keeps none.
        if !self.blast_explodes_blocks() {
            targets = ExplosionTargets::ordered(Vec::new());
        }
        // These hooks read the list before we can recheck the terrain.
        if targets.first_visits
            && (mod_api::__private::listened(mod_api::HookId::ExplosionDetonate)
                || mod_api::__private::listened(mod_api::HookId::ExplosionKnockback)
                || !mod_api::__private::mods().is_empty())
        {
            targets.order();
        }
        // The walks that hurt entities follow the list a listening
        // `explosion_detonate` leaves: a blast set off inside one of them
        // (its own detonate, a nested `level_explode`) keeps its own list.
        let outer = std::mem::take(&mut self.combat.blast_hit_list);
        let outer_ids = std::mem::take(&mut self.combat.blast_hit_ids);
        self.explosion_detonate(center, radius, source.tnt_owner, &mut targets.positions);
        let pushed = self.explosion_hurt_entities(
            center,
            radius,
            damage_type,
            interaction,
            &targets.positions,
            source.entity,
        );
        self.combat.blast_hit_list = outer;
        self.combat.blast_hit_ids = outer_ids;
        // Damage or a nested blast may have changed the world since the
        // rays ran. Only the target count escapes this call. With no fire
        // and nothing to hit, consume the shuffle without moving the cells.
        let facts = self.res.facts();
        let can_skip = !fire
            && interaction.affects_blocklike()
            && !mod_api::__private::listened(mod_api::HookId::BlockDrops);
        if let Some(len) =
            targets.prepare_block_step(&self.world, can_skip, |state| facts.is_air(state))
        {
            self.world.random.skip_shuffle(len);
        } else {
            self.explosion_block_step(&mut targets.positions, radius, interaction, fire, &start)?;
        }
        let effects = self.blast_effects();
        if !source.silent {
            let pitch = (1.0 + (client_float() - client_float()) * 0.2) * 0.7;
            self.audio.play(&effects.sound, Some(center), 4.0, pitch);
        }
        // ServerLevel.explode sends toBlow.size() whatever the interaction, and
        // `ServerExplosion.isSmall` also covers an explosion that keeps blocks.
        let block_count = targets.positions.len();
        let small = radius < 2.0 || interaction == BlockInteraction::Keep;
        let emitter = effects.emitter(small);
        // A server with no window never draws these (each client makes its own
        // from the packet), and ticking the debris costs a chain reaction.
        if self.serving.is_none() && self.options.dedicated.is_none() {
            self.particles.explosion(
                center,
                emitter,
                block_count,
                radius,
                &effects.block_particles,
            );
        }
        self.lan_explode(center, small, radius, block_count, pushed, effects);
        Ok(())
    }
    /// `InfestedBlock.spawnAfterBreak` without a tool that prevents it: while
    /// blocks drop, its silverfish (`spawnInfestation`) comes out at the
    /// bottom centre of the block, with its spawn animation.
    pub(super) fn spawn_infestation(&mut self, pos: [i32; 3]) {
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::BLOCK_DROPS)
        {
            return;
        }
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]),
            f64::from(pos[2]) + 0.5,
        ];
        if let Some(id) = self.spawn_mob(
            "minecraft:silverfish",
            at,
            false,
            crate::game::creatures::SpawnSite::Plain,
        ) {
            self.mob_poof(id);
        }
    }
    /// `BlockBehaviour.onExplosionHit` (TNT: `wasExploded` primes a short fuse).
    /// The blast's block step on `targets` (`ServerExplosion.explode` from
    /// `interactWithBlocks` to `createFire`): a trigger blast works the
    /// blocks it may; one that breaks blocks shuffles them with the level's
    /// random and hits each, its drops merged across all of them and popped
    /// after the last; then, with `fire`, a third of the cells left air above
    /// a solid block catch fire, whatever the interaction. The number of
    /// blocks hit: the ones that were not air when their turn came.
    pub(super) fn explosion_block_step(
        &mut self,
        targets: &mut [[i32; 3]],
        radius: f32,
        interaction: BlockInteraction,
        fire: bool,
        start: &ExplosionStart<'_>,
    ) -> Result<usize> {
        let mut hit = 0;
        if interaction == BlockInteraction::Trigger {
            self.explosion_trigger_blocks(targets)?;
        } else if interaction != BlockInteraction::Keep {
            // Util.shuffle(list, level.random)
            for i in (2..=targets.len()).rev() {
                let swap = self.world.random.next_int_bound(i as i32).unwrap_or(0) as usize;
                targets.swap(i - 1, swap);
            }
            let mut drops = ExplosionDrops::default();
            for &pos in targets.iter() {
                if self.explosion_hit_block(pos, radius, interaction, start, &mut drops)? {
                    hit += 1;
                }
            }
            let before = std::mem::take(&mut drops.departures);
            let existing_dropped = (!before.is_empty()).then(|| self.provenance_dropped_snapshot());
            self.spawn_explosion_drops(drops);
            if let Some(existing_dropped) = existing_dropped {
                self.record_provenance_block_departure(&existing_dropped, &before);
            }
        }
        if fire {
            for &pos in targets.iter() {
                if self.world.random.next_int_bound(3).unwrap_or(1) == 0
                    && self
                        .res
                        .facts()
                        .is_air(self.world.block(pos[0], pos[1], pos[2]))
                    && self
                        .res
                        .facts()
                        .get(self.world.block(pos[0], pos[1] - 1, pos[2]))
                        .solid_render
                {
                    // BaseFireBlock.getState: soul fire on its base blocks,
                    // fire shaped by its neighbours elsewhere.
                    let at = BlockPos::new(pos[0], pos[1], pos[2]);
                    let fire =
                        self.with_level(|b, level, ticks| b.fire_state_for(level, ticks, at));
                    self.level_set(pos, fire)?;
                }
            }
        }
        Ok(hit)
    }
    fn explosion_hit_block(
        &mut self,
        pos: [i32; 3],
        radius: f32,
        interaction: BlockInteraction,
        explosion: &ExplosionStart<'_>,
        dropped: &mut ExplosionDrops,
    ) -> Result<bool> {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if self.res.facts().is_air(state) {
            return Ok(false);
        }
        let name = self.res.facts().get(state).name.clone();
        let is_tnt = &*name == "minecraft:tnt";
        // CreakingHeartBlock.onExplosionHit: its creaking dies, and a blast
        // whose indirect source is a player (a primed TNT's owner) awards
        // the heart's experience (`tryAwardExperience`).
        if &*name == "minecraft:creaking_heart" {
            // tryAwardExperience checks the TNT owner's own abilities.
            let award = match self.combat.blast_guest {
                Some(conn) => self
                    .command_guest(conn)
                    .is_some_and(|g| !g.creative() && !g.spectator()),
                None => self.combat.blast_owner_player && !self.creative && !self.spectator(),
            };
            self.creaking_heart_broken_by(pos, award);
        }
        // Block.onExplosionHit: the drops copy from the block entity, which
        // then spills its contents as the block turns to air.
        let key = (pos[0], pos[1], pos[2]);
        let is_hive = matches!(
            horizon_client::block_entity_types::factory_acts_as(&name),
            "minecraft:beehive" | "minecraft:bee_nest"
        );
        // BeehiveBlock.getDrops: the bees of a hive blown up by TNT, a
        // creeper, a wither skull, a wither or a TNT minecart come out.
        if is_hive && self.combat.hive_emptying_blast {
            let facing = self
                .pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get("facing").cloned());
            self.empty_hive(
                pos,
                horizon_client::beehive::facing_step(facing.as_deref()),
                horizon_client::beehive::Release::Emergency,
            );
        }
        if let Some(entity) = self.world.block_entities.get(&key).cloned() {
            self.pending.record_from(&self.world, pos, &entity, &name);
        } else if let Some(tag) = super::spill::saved_entity(&self.world, pos) {
            self.pending.record_saved(pos, &tag);
        }
        // Block.dropFromExplosion (only TntBlock refuses), or what the
        // block's parts answer: it gates spawnAfterBreak and the loot.
        let drops = self
            .part_drops_from_explosion(pos, state, explosion)
            .unwrap_or(!is_tnt);
        // Block.onExplosionHit runs spawnAfterBreak before the drops.
        if drops && name.starts_with("minecraft:infested_") {
            self.spawn_infestation(pos);
        }
        // Its dropExperience is whether the blast's indirect source is a
        // player (a primed TNT's owner, not a mob's): ores, sculk and spawners
        // sample their experience then, and pop it while blocks drop.
        if drops && self.combat.blast_owner_player {
            let xp = horizon_world::level::removal::break_experience(
                &mut self.world.random,
                self.res.core.facts.experience(&name),
            )
            .unwrap_or(0);
            if xp > 0
                && self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::BLOCK_DROPS)
            {
                self.spawn_orbs(pos.map(|v| f64::from(v) + 0.5), xp);
            }
        }
        let before = (drops && self.res.behaviours().is_shulker_box(state))
            .then(|| self.provenance_block_departure(pos))
            .flatten();
        if drops {
            let dynamic = self.pending.dynamic(pos, &self.items().component_defaults);
            // LootContextParams.EXPLOSION_RADIUS under DESTROY_WITH_DECAY: the
            // tables' survives_explosion and explosion_decay draw from their
            // random sequence.
            let decay = (interaction == BlockInteraction::DestroyWithDecay).then_some(radius);
            let block_entity = self.loot_block_entity(pos, &name);
            let implicit = block_entity
                .as_ref()
                .and_then(|_| self.mod_entity_components(pos));
            let mut place = self.loot_place_with_block(
                pos.map(|v| f64::from(v) + 0.5),
                block_entity,
                Some(state),
            );
            crate::game::api_values::add_implicit_components(
                &mut place.block_entity_components,
                implicit,
            );
            // `Explosion.getDirectSourceEntity`.
            let entity = self
                .combat
                .explosion_direct
                .or(self.combat.explosion_source);
            let mut drops = horizon_world::loot::with_native_loot_place(place, || {
                let roll = horizon_client::items::BlockLootRoll {
                    dynamic: &dynamic,
                    explosion: decay,
                    breaker: entity.is_some(),
                    ..Default::default()
                };
                self.roll_block_loot(pos, state, entity, roll)
            });
            self.native_block_loot(pos, state, None, None, Some(radius), &mut drops);
            drops.retain(|stack| &*stack.item != "minecraft:air" && stack.count > 0);
            let drops = self.pending.attach_and_split(self.res.items(), pos, drops);
            let mut pieces: Vec<ExplosionDropPiece> = Vec::new();
            let listened = mod_api::__private::listened(mod_api::HookId::BlockDrops);
            for stack in drops {
                let items = self.res.items();
                add_or_append_stack(
                    &mut dropped.stacks,
                    stack,
                    pos,
                    &|s| drop_max_stack(items, s),
                    |group, count| {
                        if !listened {
                            return;
                        }
                        if let Some(piece) = pieces.iter_mut().find(|p| p.group == group) {
                            piece.count += count;
                        } else {
                            pieces.push(ExplosionDropPiece { group, count });
                        }
                    },
                );
            }
            if listened {
                dropped
                    .blocks
                    .push(ExplosionBlockDrops { pos, state, pieces });
            }
        }
        // A mod's box that dropped nothing to carry them spills its contents.
        for stack in self.pending.take_leftover(pos, &name) {
            self.pop_resource(pos, stack);
        }
        self.pending.clear(pos);
        self.notify_block_exploded(pos, state, explosion);
        self.level_set(pos, self.world.air)?;
        if let Some(before) = before
            && self.world.block(pos[0], pos[1], pos[2]) == self.world.air
        {
            dropped.departures.extend(before);
        }
        // BeehiveBlock.onExplosionHit: the bees about turn on the player.
        if is_hive {
            self.anger_nearby_bees(pos);
        }
        // TntBlock.wasExploded: new PrimedTnt (its push drawn first), then
        // getRandomShortFuse(80); no game event.
        if is_tnt
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES)
        {
            let r = &mut self.world.random;
            let rot = r.next_double() * f64::from(std::f32::consts::TAU);
            let fuse = r.next_int_bound(20).unwrap_or(0) + 10;
            // TntBlock.wasExploded hands the new TNT the blast's indirect
            // source, so a chain reaction keeps a primed TNT's owner or the
            // mob whose blast primed it.
            let (owner, guest) = match self.blast_indirect_source() {
                Some(Who::Player) => (Some(Who::Player), self.combat.blast_guest),
                Some(Who::Mob(id)) => (Some(Who::Mob(id)), None),
                None => (None, None),
            };
            self.add_primed_tnt(
                BlockPos::new(pos[0], pos[1], pos[2]),
                rot,
                fuse,
                owner,
                guest,
            );
        }
        Ok(true)
    }
    /// Build the merged entities before the events, without extra level-random
    /// draws. Each block owns only its contribution to a merged stack: canceling
    /// it cannot take another block's loot. Unedited contributions rejoin their
    /// original entity; edited or added entities spawn exactly as returned.
    fn spawn_explosion_drops(&mut self, drops: ExplosionDrops) {
        if !mod_api::__private::listened(mod_api::HookId::BlockDrops) {
            for (pos, stack) in drops.stacks {
                self.pop_resource(pos, stack);
            }
            return;
        }
        let items: Vec<_> = self.with_level(|_, level, _| {
            drops
                .stacks
                .into_iter()
                .map(|(pos, stack)| level.block_drop_item(pos, stack))
                .collect()
        });
        let mut merged: Vec<Option<super::spill::BlockItemDrop>> = vec![None; items.len()];
        let mut edited = Vec::new();
        for block in drops.blocks {
            let mut originals: Vec<_> = block
                .pieces
                .into_iter()
                .map(|piece| {
                    let mut item = items[piece.group].clone();
                    item.stack.count = piece.count;
                    (piece, item)
                })
                .collect();
            let dropped = self.with_level(|_, level, _| {
                level.block_drops_ready(
                    BlockPos::new(block.pos[0], block.pos[1], block.pos[2]),
                    block.state,
                    None,
                    None,
                    super::spill::BlockDrops {
                        items: originals.iter().map(|(_, item)| item.clone()).collect(),
                        experience: 0,
                        canceled: false,
                    },
                )
            });
            for item in dropped.items {
                if let Some(index) = originals.iter().position(|(_, original)| *original == item) {
                    let (piece, _) = originals.swap_remove(index);
                    match &mut merged[piece.group] {
                        Some(existing) => existing.stack.count += item.stack.count,
                        slot @ None => *slot = Some(item),
                    }
                } else {
                    edited.push(item);
                }
            }
            // Keep the blast path's zero base XP; the event may award some.
            if dropped.experience > 0 {
                self.spawn_orbs(block.pos.map(|v| f64::from(v) + 0.5), dropped.experience);
            }
        }
        for item in merged.into_iter().flatten().chain(edited) {
            // A fresh constructor random, as `spawn_item` draws, with the state a hook set.
            let random = None;
            self.add_item_drop(super::spill::BlockItemDrop { random, ..item }, None);
        }
    }

    /// ServerExplosion: rays from a 16^3 grid lose (resistance + 0.3) * 0.3 per step.
    /// A mob explosion (`ServerLevel.explode` with `ExplosionInteraction.MOB`:
    /// blocks are kept without mobGriefing, else the mob_explosion_drop_decay
    /// rule picks decay).
    pub(super) fn explode(
        &mut self,
        source: Option<u32>,
        center: [f64; 3],
        radius: f32,
        blast: ExplosionSource,
    ) -> Result<()> {
        self.explode_with(source, center, radius, false, blast)
    }
    /// `ServerLevel.explode` with `ExplosionInteraction.MOB` and the caller's fire flag.
    pub(super) fn explode_mob(
        &mut self,
        center: [f64; 3],
        radius: f32,
        fire: bool,
        blast: ExplosionSource,
    ) -> Result<()> {
        self.explode_with(None, center, radius, fire, blast)
    }
    /// `SulfurCube.tickFuse`: `ExplosionInteraction.TNT` (the
    /// tnt_explosion_drop_decay rule) with mobGriefing, `NONE` without.
    pub(super) fn explode_sulfur_cube(
        &mut self,
        source: Option<u32>,
        center: [f64; 3],
        radius: f32,
        blast: ExplosionSource,
    ) -> Result<()> {
        let interaction = if !self.can_entity_grief(source) {
            BlockInteraction::Keep
        } else {
            self.destroy_type(horizon_client::gamerules::vanilla::TNT_EXPLOSION_DROP_DECAY)
        };
        self.server_explode_from(center, radius, interaction, false, blast)
    }
}

/// `ItemStack.getMaxStackSize`, which `ItemEntity.areMergable` and `merge`
/// read: the stack's own `max_stack_size`, so a loot roll split at it stays
/// split.
fn drop_max_stack(items: &horizon_client::items::Items, stack: &ItemStack) -> u32 {
    stack.max_stack_size(items)
}

/// `ServerExplosion.addOrAppendStack`: `ItemEntity.areMergable` (same item and
/// components, combined count within the stack's max stack size), then
/// `ItemEntity.merge(.., 16)`.
fn add_or_append_stack(
    stacks: &mut Vec<([i32; 3], ItemStack)>,
    mut stack: ItemStack,
    pos: [i32; 3],
    max_stack: &dyn Fn(&ItemStack) -> u32,
    mut piece: impl FnMut(usize, u32),
) {
    let max = i64::from(max_stack(&stack));
    for (index, (_, existing)) in stacks.iter_mut().enumerate() {
        if existing.same_item_same_components(&stack)
            && i64::from(existing.count) + i64::from(stack.count) <= max
        {
            let moved = (max.min(16) - i64::from(existing.count))
                .min(i64::from(stack.count))
                .max(0) as u32;
            existing.count += moved;
            stack.count -= moved;
            if moved > 0 {
                piece(index, moved);
            }
            if stack.count == 0 {
                return;
            }
        }
    }
    piece(stacks.len(), stack.count);
    stacks.push((pos, stack));
}
