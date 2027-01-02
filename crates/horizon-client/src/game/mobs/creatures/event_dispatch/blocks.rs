//! Block edits, including destruction checks and the drops of the replaced block.
use super::super::{BlockPos, Game, Result, SpawnSite, Who};
use horizon_world::registry::BlockStateId;

impl Game<'_> {
    pub(super) fn raid_crop(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        old: Option<BlockStateId>,
        mob: u32,
    ) -> Result<()> {
        self.level_set_with_flags(pos, state, horizon_world::level::flags::UPDATE_CLIENTS)?;
        if let Some(old) = old {
            self.post_block_game_event("minecraft:block_change", pos, Some(Who::Mob(mob)), None);
            self.level_event_at(2001, pos, old.0 as i32);
        }
        Ok(())
    }

    pub(super) fn take_enderman_block(
        &mut self,
        mob: u32,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Result<()> {
        // The block must still be the one the enderman picked.
        if self.world.block(pos[0], pos[1], pos[2]) == state && self.mob_may_destroy(mob, pos) {
            let air = self.world.air;
            self.level_set(pos, air)?;
        } else if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            m.extra.carried = None;
        }
        Ok(())
    }

    pub(super) fn break_door_for_mob(&mut self, mob: u32, pos: [i32; 3]) -> Result<()> {
        if !self.mob_may_destroy(mob, pos) {
            return Ok(());
        }
        // BreakDoorGoal.tick: removeBlock, then level events 1021
        // and 2001 with the state that is there now.
        let kind = self
            .mobs
            .iter()
            .find(|m| m.id == mob)
            .map(crate::game::native_hooks::mob_kind)
            .unwrap_or_default();
        let air = self.world.air;
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| b.set_block(level, ticks, at, air, 3));
        self.process_level_events()?;
        self.level_event_at(1021, pos, 0);
        let left = self.world.block(pos[0], pos[1], pos[2]);
        self.level_event_at(2001, pos, left.0 as i32);
        self.native_entity_break_door(mob, &kind, pos);
        Ok(())
    }

    pub(super) fn set_mob_block_by_name(
        &mut self,
        mob: Option<u32>,
        pos: [i32; 3],
        name: &'static str,
        effect: bool,
        flags: i32,
    ) -> Result<()> {
        if effect {
            // EatBlockGoal passes the block's default state constant
            // (Blocks.GRASS_BLOCK.defaultBlockState()), not the live state
            // (which could be snowy).
            let old = self.world.block(pos[0], pos[1], pos[2]);
            let state = self
                .pack
                .assets
                .registry
                .default_state(&self.res.facts().get(old).name)
                .unwrap_or(old);
            self.level_event_at(2001, pos, state.0 as i32);
        }
        if let Some(state) = self.pack.assets.registry.default_state(name) {
            let old_name = self
                .res
                .facts()
                .get(self.world.block(pos[0], pos[1], pos[2]))
                .name
                .clone();
            let mut cancel = false;
            if let Some(mob) = mob
                && let Some(kind) = self
                    .mobs
                    .iter()
                    .find(|m| m.id == mob)
                    .map(|m| m.kind.id.clone())
            {
                let from = self.world.block(pos[0], pos[1], pos[2]);
                self.native_entity_change_block_pre(
                    crate::game::native_hooks::EntityChangeBlockPreCall {
                        player: None,
                        entity: Some(mob),
                        kind: &kind,
                        pos,
                        from,
                        to: state,
                        cancel: &mut cancel,
                    },
                );
            }
            if !cancel {
                self.level_set_with_flags(pos, state, flags)?;
                if let Some(mob) = mob
                    && let Some(m) = self.mobs.iter().find(|m| m.id == mob)
                {
                    let kind = m.kind.id.clone();
                    self.native_entity_change_block(mob, &kind, pos, &old_name, name);
                }
            }
        }
        Ok(())
    }

    pub(super) fn toggle_infested_block(
        &mut self,
        pos: [i32; 3],
        infested: bool,
        poof: Option<u32>,
    ) -> Result<()> {
        let registry = &self.pack.assets.registry;
        let old = self.world.block(pos[0], pos[1], pos[2]);
        if let Some(mut state) = registry.state(old).cloned() {
            let (from, to) = if infested {
                ("minecraft:", "minecraft:infested_")
            } else {
                ("minecraft:infested_", "minecraft:")
            };
            state.name = state.name.replacen(from, to, 1);
            if let Ok(id) = registry.resolve(&state) {
                self.level_set(pos, id)?;
            }
        }
        if let Some(mob) = poof {
            self.mob_poof(mob);
        }
        Ok(())
    }

    pub(super) fn break_block_for_mob(
        &mut self,
        pos: [i32; 3],
        drop: bool,
        by: Option<u32>,
        breaker: Option<u32>,
        broke: &mut Vec<u32>,
    ) -> Result<()> {
        if let Some(mob) = by {
            if !self.mob_may_destroy(mob, pos) {
                return Ok(());
            }
            broke.push(mob);
        }
        let old = self.world.block(pos[0], pos[1], pos[2]);
        // Block.spawnDestroyParticles. 26.4 dropped
        // BaseFireBlock's empty override, so fire breaks emit
        // the generic destroy particles too.
        self.level_event_at(2001, pos, old.0 as i32);
        if drop {
            let entity = by.or(breaker);
            // `Level.destroyBlock` hands `dropResources` the block
            // entity: its drop copies from it (a shulker box's
            // contents, a name, a banner's layers, a pot's sherds).
            let key = (pos[0], pos[1], pos[2]);
            // `ShulkerBoxBlock.getDrops` unpacks a loot-table box;
            // other containers unpack as they spill.
            if self.res.behaviours().is_shulker_box(old) {
                self.unpack_loot(crate::game::container_loot::LootTarget::Block(key), None);
            }
            if let Some(block_entity) = self.world.block_entities.get(&key).cloned() {
                let name = self.res.facts().get(old).name.clone();
                self.pending
                    .record_from(&self.world, pos, &block_entity, &name);
            } else if let Some(tag) = crate::game::spill::saved_entity(&self.world, pos) {
                self.pending.record_saved(pos, &tag);
            }
            let dynamic = self.pending.dynamic(pos, &self.items().component_defaults);
            let roll = horizon_client::items::BlockLootRoll {
                dynamic: &dynamic,
                breaker: entity.is_some(),
                ..Default::default()
            };
            let mut drops = self.roll_block_loot(pos, old, entity, roll);
            self.native_block_loot(pos, old, None, None, None, &mut drops);
            let dropped = self.entity_block_dropped(pos, old, entity, drops);
            let canceled = dropped.canceled;
            self.spawn_block_drops(pos, dropped);
            self.pending.clear(pos);
            // InfestedBlock.spawnAfterBreak runs after the drops,
            // unless BlockDropsEvent canceled it.
            if !canceled
                && self
                    .res
                    .facts()
                    .get(old)
                    .name
                    .starts_with("minecraft:infested_")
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
                if let Some(id) =
                    self.spawn_mob("minecraft:silverfish", at, false, SpawnSite::Plain)
                {
                    self.mob_poof(id);
                }
            }
        }
        // Level.destroyBlock: setBlock(fluidState.createLegacyBlock(), 3),
        // so water stays water and a waterlogged block leaves its water.
        let b = self.res.behaviours();
        let left = b.legacy_block(b.fluid(old));
        if left != old {
            self.level_set(pos, left)?;
        }
        Ok(())
    }

    pub(super) fn ring_mob_bell(&mut self, bell: [i32; 3]) {
        let pos = BlockPos::new(bell[0], bell[1], bell[2]);
        let rang = self.with_level(|b, level, ticks| b.bell_attempt_to_ring(level, ticks, pos));
        if rang {
            let _ = self.process_level_events();
        }
    }

    pub(super) fn set_mob_door_open(&mut self, pos: [i32; 3], open: bool) -> Result<()> {
        let pos = BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| b.set_door_open(level, ticks, pos, open));
        self.process_level_events()?;
        Ok(())
    }
}
