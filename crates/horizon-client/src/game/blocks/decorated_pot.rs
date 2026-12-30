//! Decorated pots, which Horizon keeps as loaded (the chunk's saved block
//! entities): the loot table a trial chamber pot holds, rolled into its item
//! the first time the item is read (`RandomizableContainer.unpackLootTable`),
//! and `DecoratedPotBlock.useItemOn` / `useWithoutItem`.
use super::{Game, spill};
use horizon_client::{
    items::ItemStack,
    mobs::Who,
    particles::{ParticleOptions, ParticleType},
    random_sequences::RandomSequences,
    save,
};
use horizon_core::random::LegacyRandom;
use {horizon_core::nbt::Tag, horizon_world::loot::LootData};

/// `DecoratedPotBlockEntity.WobbleStyle` ordinals.
const WOBBLE_POSITIVE: i32 = 0;
const WOBBLE_NEGATIVE: i32 = 1;

/// `RandomizableContainer.unpackLootTable(null)` on a pot's saved tag: the
/// loot table, if any, is removed and `LootTable.fill` puts its roll in
/// `item`. The roll draws from `LootTableSeed`, else the table's random
/// sequence, else the level random (`LootContext.Builder.create`).
pub(super) fn unpack_loot(
    tag: &mut Tag,
    loot: Option<&LootData>,
    random: &mut LegacyRandom,
    sequences: &mut RandomSequences,
    world_seed: i64,
    mint: impl FnOnce(&mut ItemStack),
) {
    let Tag::Compound(map) = tag else {
        return;
    };
    let Some(Tag::String(table)) = map.remove(&"LootTable".into()) else {
        return;
    };
    let seed = match map.remove(&"LootTableSeed".into()) {
        Some(Tag::Long(seed)) => seed,
        _ => 0,
    };
    map.remove(&"item".into());
    let Some(loot) = loot else {
        return;
    };
    let table = table.to_string_lossy();
    // No origin biome: the pot tables have no location checks.
    let slots = if seed != 0 {
        loot.fill(&table, seed, 1, None)
    } else if let Some(sequence) = loot.random_sequence(&table) {
        loot.fill_with(&table, sequences.get(sequence, world_seed), 1, None)
    } else {
        loot.fill_with(&table, random, 1, None)
    };
    if let Some(stack) = slots.into_iter().next().flatten() {
        let mut item = horizon_client::structure_blocks::loot_item_with_components(&stack);
        mint(&mut item);
        let saved =
            horizon_client::lan::provenance::maybe_disk_codec(item.stack_id.is_tracked(), || {
                save::item_to_nbt(&item)
            });
        map.insert("item".into(), saved);
    }
}

impl Game<'_> {
    /// `DecoratedPotBlockEntity.saveAdditional` for commands: a pure view of
    /// the existing saved state. Unlike pot_tag, this never unpacks loot.
    pub(super) fn pot_data(&self, pos: [i32; 3]) -> Option<Tag> {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if &*self.res.facts().get(state).name != "minecraft:decorated_pot" {
            return None;
        }
        let mut tag = spill::saved_entity(&self.world, pos).unwrap_or_else(|| {
            Tag::compound([
                ("id", Tag::String("minecraft:decorated_pot".into())),
                ("x", Tag::Int(pos[0])),
                ("y", Tag::Int(pos[1])),
                ("z", Tag::Int(pos[2])),
            ])
        });
        tag = horizon_client::block_entity_nbt::canonical(&tag)?;
        // A pot from a loaded chunk keeps its compound as saved until it is used.
        self.clean_saved_stack(&mut tag, "item");
        if let Tag::Compound(map) = &mut tag {
            map.remove(&"keepPacked".into());
        }
        Some(tag)
    }
    /// `DecoratedPotBlockEntity.loadAdditional`: command edits and BlockInput
    /// loading write back to the same saved tag that live pot interactions use.
    pub(super) fn set_pot_data(&mut self, pos: [i32; 3], input: &Tag) -> Option<bool> {
        let before = self.pot_data(pos)?;
        let mut input = input.clone();
        if let Tag::Compound(map) = &mut input {
            for key in ["id", "x", "y", "z"] {
                map.insert(key.into(), before.get(key)?.clone());
            }
        }
        let mut tag = horizon_client::block_entity_nbt::canonical(&input)?;
        self.clean_saved_stack(&mut tag, "item");
        if let Tag::Compound(map) = &mut tag {
            map.remove(&"keepPacked".into());
        }
        let changed = tag != before;
        spill::put_saved_entity(&mut self.world, pos, tag);
        self.mark_block_entity_updated((pos[0], pos[1], pos[2]));
        Some(changed)
    }
    /// The pot's saved tag at `pos` with its loot unpacked (a new one for a
    /// pot without), or None when no pot is there.
    pub(super) fn pot_tag(&mut self, pos: [i32; 3]) -> Option<Tag> {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if &*self.res.facts().get(state).name != "minecraft:decorated_pot" {
            return None;
        }
        let mut tag = spill::saved_entity(&self.world, pos).unwrap_or_else(|| {
            Tag::compound([
                ("id", Tag::String("minecraft:decorated_pot".into())),
                ("x", Tag::Int(pos[0])),
                ("y", Tag::Int(pos[1])),
                ("z", Tag::Int(pos[2])),
            ])
        });
        let loot = self.server_loot.get();
        let mint = super::provenance_mint::MintHost::new(self.lan.as_ref(), self.dim);
        let items = world_items!(self);
        unpack_loot(
            &mut tag,
            loot.as_deref(),
            &mut self.world.random,
            &mut self.rand_sequences,
            self.level.seed,
            |stack| {
                if let Some(mint) = mint {
                    mint.loot_stack(
                        items,
                        stack,
                        horizon_core::provenance::Actor::Server,
                        pos,
                        0,
                    );
                }
            },
        );
        Some(tag)
    }
    /// The pot's item or empty-hand method, on the captured block state.
    pub(super) fn use_decorated_pot(
        &mut self,
        pos: [i32; 3],
        state: horizon_world::registry::BlockStateId,
        held: Option<&ItemStack>,
        branch: horizon_world::level::UseBranch,
    ) -> Option<mod_api::InteractionResult> {
        use mod_api::InteractionResult as Answer;
        if &*self.res.facts().get(state).name != "minecraft:decorated_pot" {
            return None;
        }
        if matches!(branch, horizon_world::level::UseBranch::WithoutItem) {
            let current = self.world.block(pos[0], pos[1], pos[2]);
            if &*self.res.facts().get(current).name != "minecraft:decorated_pot" {
                return Some(Answer::Pass);
            }
            self.audio.play(
                "minecraft:block.decorated_pot.insert_fail",
                Some(pos.map(|v| f64::from(v) + 0.5)),
                1.0,
                1.0,
            );
            self.block_entity_event(pos, 1, WOBBLE_NEGATIVE);
            self.lan_block_event(pos, 1, WOBBLE_NEGATIVE);
            self.post_block_game_event("minecraft:block_change", pos, Some(Who::Player), None);
            return Some(Answer::Success);
        }
        let Some(mut tag) = self.pot_tag(pos) else {
            return Some(Answer::Pass);
        };
        let mut pot_item = self.pot_item_for_transfer(&tag);
        let insertable = held.filter(|stack| match &pot_item {
            None => true,
            Some(p) => p.same_item_same_components(stack) && p.count < self.max_stack(p),
        });
        let center = pos.map(|v| f64::from(v) + 0.5);
        let Some(stack) = insertable else {
            spill::put_saved_entity(&mut self.world, pos, tag);
            return Some(Answer::TryWithEmptyHand);
        };
        let stack = stack.clone();
        self.block_entity_event(pos, 1, WOBBLE_POSITIVE);
        self.lan_block_event(pos, 1, WOBBLE_POSITIVE);
        self.award_stat("used", &stack.item, 1);
        // consumeAndReturn(1): one item goes in (a creative player keeps theirs).
        let inserted = match &mut pot_item {
            Some(p) => {
                p.count += 1;
                p
            }
            None => pot_item.insert(ItemStack {
                count: 1,
                stack_id: if stack.count == 1 && !self.creative {
                    stack.stack_id
                } else {
                    horizon_core::provenance::StackId::NONE
                },
                ..stack.clone()
            }),
        };
        let pitch_bend = inserted.count as f32 / self.max_stack(inserted) as f32;
        self.pot_store((pos[0], pos[1], pos[2]), &mut tag, pot_item);
        self.consume_held_for_transfer();
        self.audio.play(
            "minecraft:block.decorated_pot.insert",
            Some(center),
            1.0,
            0.7 + 0.5 * pitch_bend,
        );
        // ServerLevel.sendParticles(DUST_PLUME, x + 0.5, y + 1.2, z + 0.5, 7, 0, 0, 0, 0):
        // the server draws none of it; the players within 32 blocks do, the window included.
        let plume = ParticleOptions::simple(ParticleType::DustPlume);
        let plume_at = [center[0], f64::from(pos[1]) + 1.2, center[2]];
        self.particles
            .send_particles(&plume, plume_at, [0.0; 3], 0.0, 7);
        self.lan_send_particles(super::lan_particles::QueuedParticle {
            dimension: self.dim.id(),
            options: plume.into(),
            state: None,
            at: plume_at,
            spread: [0.0; 3],
            speed: [0.0; 3],
            count: 7,
            randomization: 0,
            force: false,
        });
        // `DecoratedPotBlockEntity.setChanged()`: a comparator beside the pot re-reads it.
        self.container_changed((pos[0], pos[1], pos[2]));
        self.post_block_game_event("minecraft:block_change", pos, Some(Who::Player), None);
        Some(Answer::Success)
    }
}

#[cfg(test)]
mod provenance_tests {
    use super::*;
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_core::provenance::{Loaded, StackId};
    use horizon_world::level::UseBranch;
    use std::sync::Arc;

    #[test]
    #[ignore = "daily"]
    fn provenance_pot_hand_insert_retains_identity_only_for_a_whole_survival_stack() {
        with_guests(|game| {
            let dir = tempfile::tempdir().unwrap();
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\ntrack='all'\nlog=''",
                dir.path(),
            ) else {
                panic!("ledger did not open");
            };
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .set_provenance(Some(sink.clone()));
            game.build_registries();
            game.set_allow_commands(true);
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            for (x, count, creative) in [(4, 1, false), (5, 2, false), (6, 1, true)] {
                assert!(game.run_command(&format!("setblock {x} 64 5 decorated_pot")));
                let pos = [x, 64, 5];
                let state = game.world.block(x, 64, 5);
                let mut item = ItemStack::new("minecraft:diamond", count);
                item.stack_id = StackId::from_raw(sink.reserve(1).start);
                game.as_guest(12, |g| {
                    g.creative = creative;
                    g.selected = 0;
                    g.inventory[0] = Some(item.clone());
                    assert_eq!(
                        g.use_decorated_pot(pos, state, Some(&item), UseBranch::ItemOn),
                        Some(mod_api::InteractionResult::Success)
                    );
                    let left = g.inventory[0].as_ref();
                    assert_eq!(left.map_or(0, |s| s.count), count - u32::from(!creative));
                    assert!(left.is_none_or(|stack| stack.stack_id.same_id(item.stack_id)));
                })
                .unwrap();
                let saved = spill::saved_entity(&game.world, pos).unwrap();
                let inserted = game.pot_item_for_transfer(&saved).unwrap();
                assert_eq!(inserted.count, 1);
                let whole = count == 1 && !creative;
                assert!(inserted.stack_id.same_id(if whole {
                    item.stack_id
                } else {
                    StackId::NONE
                }));
            }
        });
    }
}

#[cfg(test)]
mod saved_stack_tests {
    /// Vanilla 26.4.1: `/setblock ~ ~ ~ decorated_pot{item:{id:"minecraft:stone",count:2,
    /// components:{"minecraft:max_stack_size":64,"minecraft:custom_data":{keep:881}}}}`, then
    /// `/data get block ~ ~ ~ item` shows only the `custom_data` component.
    #[test]
    #[ignore = "daily"]
    fn a_pots_loaded_stack_drops_the_components_its_items_prototype_has() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            let chunk = horizon_client::chunk::Chunk::empty(0, 0);
            game.world.chunks.insert((0, 0), std::sync::Arc::new(chunk));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command("setblock 1 64 1 minecraft:decorated_pot"));
            let parse = |snbt: &str| horizon_core::nbt::parse_snbt(snbt).unwrap().0;
            game.set_pot_data([1, 64, 1], &parse(r#"{item:{id:"minecraft:stone",count:2,components:{"minecraft:max_stack_size":64,"minecraft:custom_data":{keep:881}}}}"#)).unwrap();
            let pot = game.pot_data([1, 64, 1]).unwrap();
            assert_eq!(
                pot.get("item").and_then(|item| item.get("components")),
                Some(&parse(r#"{"minecraft:custom_data":{keep:881}}"#))
            );
            // The tracked identity of a stack inside the pot's stack stays with it.
            for key in ["minecraft:container", ":container"] {
                let container =
                    r#"[{slot:0,item:{id:"minecraft:diamond",count:1,"horizon:stack_id":77L}}]"#;
                let mut pot = parse(&format!(
                    r#"{{item:{{id:"minecraft:shulker_box",count:1,components:{{max_stack_size:1,"{key}":{container}}}}}}}"#
                ));
                assert!(game.clean_saved_stack(&mut pot, "item"));
                assert_eq!(
                    pot.get("item").and_then(|item| item.get("components")),
                    Some(&parse(&format!(r#"{{"{key}":{container}}}"#)))
                );
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_pot_drops_empty_book_content_even_without_another_default() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            let parse = |snbt: &str| horizon_core::nbt::parse_snbt(snbt).unwrap().0;
            let mut pot = parse(
                r#"{item:{id:"minecraft:writable_book",count:1,components:{"minecraft:writable_book_content":{}}}}"#,
            );
            assert!(game.clean_saved_stack(&mut pot, "item"));
            assert_eq!(
                pot,
                parse(r#"{item:{id:"minecraft:writable_book",count:1}}"#)
            );
            assert!(!game.clean_saved_stack(&mut pot, "item"));
        });
    }

    /// The same pot from a chunk on disk: the chunk's next save writes the stack
    /// as `ItemStack.CODEC` read it, though nobody used the pot.
    #[test]
    #[ignore = "daily"]
    fn a_chunk_saved_again_writes_its_pots_stack_without_those_components() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            let chunk = horizon_client::chunk::Chunk::empty(0, 0);
            game.world.chunks.insert((0, 0), std::sync::Arc::new(chunk));
            game.block_ticks
                .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command("setblock 1 64 1 minecraft:decorated_pot"));
            let parse = |snbt: &str| horizon_core::nbt::parse_snbt(snbt).unwrap().0;
            let saved = parse(
                r#"{id:"minecraft:decorated_pot",x:1,y:64,z:1,item:{id:"minecraft:stone",count:2,components:{"minecraft:max_stack_size":64,"minecraft:custom_data":{keep:881}}}}"#,
            );
            super::spill::put_saved_entity(&mut game.world, [1, 64, 1], saved);
            // The second record belongs to this list even with a stale saved x.
            assert!(game.run_command("setblock 2 64 1 minecraft:decorated_pot"));
            let second = parse(
                r#"{id:"minecraft:decorated_pot",x:18s,y:64,z:1,item:{id:"minecraft:stone",count:3,components:{max_stack_size:64}}}"#,
            );
            super::spill::put_saved_entity(&mut game.world, [2, 64, 1], second);
            game.world.loaded_chunks = vec![(0, 0, false)];
            game.clean_loaded_stacks();
            let chunk = &game.world.chunks[&(0, 0)];
            let root =
                horizon_client::save::encode(chunk, &game.pack.assets.registry, game.res.biomes());
            let Some(horizon_core::nbt::Tag::List(pots)) = root.tag.get("block_entities") else {
                panic!("the chunk keeps its block entities");
            };
            assert_eq!(pots.len(), 2);
            assert_eq!(
                pots[1].get("item"),
                Some(&parse(r#"{id:"minecraft:stone",count:3}"#))
            );
            assert_eq!(
                pots[0].get("item").and_then(|item| item.get("components")),
                Some(&parse(r#"{"minecraft:custom_data":{keep:881}}"#))
            );
        });
    }
}
