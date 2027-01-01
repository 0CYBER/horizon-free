//! Decorated pots answer `ITEMS` as a one-slot container on every side, matching
//! hopper insertion. Pending-loot pots answer nothing until unpacked, the same
//! gate `saved_pot_view` uses for hoppers and comparators.
use super::*;
use crate::game::{api_values::TryIntoApi, spill};
use horizon_client::{chunk::Chunk, items::ItemStack, save};
use horizon_core::{geometry::Direction, nbt::Tag, position::BlockPos};
use horizon_world::level::LevelAccess;
use mod_api::{Host, ItemResource, run_transaction};

const POS: [i32; 3] = [2, 64, 2];

fn wheat(count: u32) -> ItemResource {
    ItemResource::of(
        &ItemStack::new("minecraft:wheat", count)
            .try_into_api()
            .unwrap(),
    )
}

fn carrot(count: u32) -> ItemResource {
    ItemResource::of(
        &ItemStack::new("minecraft:carrot", count)
            .try_into_api()
            .unwrap(),
    )
}

fn setup(game: &mut Game<'_>) {
    game.build_registries();
    game.set_allow_commands(true);
    for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
        let mut chunk = Chunk::empty(x, z);
        chunk.lit = true;
        game.world.chunks.insert((x, z), std::sync::Arc::new(chunk));
    }
    game.block_ticks
        .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("setblock 2 64 2 minecraft:decorated_pot"));
}

fn saved_item(game: &Game<'_>, pos: [i32; 3]) -> Option<ItemStack> {
    let tag = spill::saved_entity(&game.world, pos)?;
    tag.get("item").and_then(save::item_from_nbt)
}

fn signal(game: &mut Game<'_>, pos: Pos) -> i32 {
    let state = game.world.block(pos.0, pos.1, pos.2);
    game.with_level(|_, level, _| {
        level.block_entity_analog_signal(BlockPos::new(pos.0, pos.1, pos.2), state, Direction::West)
    })
}

#[test]
#[ignore = "daily"]
fn items_answers_a_decorated_pot_on_every_side() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        let level = game.level("minecraft:overworld").unwrap();
        for side in [
            None,
            Some(Direction::Up),
            Some(Direction::Down),
            Some(Direction::North),
            Some(Direction::South),
            Some(Direction::West),
            Some(Direction::East),
        ] {
            let items = level
                .capability(game, &mod_api::ITEMS, POS, side)
                .unwrap_or_else(|| panic!("ITEMS on {side:?}"));
            assert_eq!(items.size(game), 1, "{side:?}");
            // Every side names the same slot, so a storage mod counts the pot once.
            assert_eq!(
                items.backing(game, 0),
                Some(mod_api::StorageSlot::new(level, POS, 0)),
                "{side:?}"
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn capability_insert_extract_follow_the_pot_and_its_comparator() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        let level = game.level("minecraft:overworld").unwrap();
        let items = level.capability(game, &mod_api::ITEMS, POS, None).unwrap();
        let wheat = wheat(1);
        assert_eq!(signal(game, (POS[0], POS[1], POS[2])), 0);
        run_transaction(game, |game, tx| {
            assert_eq!(items.insert(game, tx, 0, &wheat, 40), 40);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(saved_item(game, POS).map(|s| s.count), Some(40));
        assert_eq!(items.amount(game, 0), 40);
        assert_eq!(
            items.resource(game, 0).map(|r| {
                r.matches(&ItemStack::new("minecraft:wheat", 1).try_into_api().unwrap())
            }),
            Some(true)
        );
        // Vanilla lerpDiscrete(40/64, 0, 15) = floor(8.75) + 1 = 9.
        assert_eq!(signal(game, (POS[0], POS[1], POS[2])), 9);
        run_transaction(game, |game, tx| {
            assert_eq!(items.extract(game, tx, 0, &wheat, 15), 15);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(saved_item(game, POS).map(|s| s.count), Some(25));
        // Vanilla lerpDiscrete(25/64, 0, 15) = floor(5.46875) + 1 = 6.
        assert_eq!(signal(game, (POS[0], POS[1], POS[2])), 6);
        run_transaction(game, |game, tx| {
            assert_eq!(items.extract(game, tx, 0, &wheat, 25), 25);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert!(saved_item(game, POS).is_none());
        assert_eq!(items.amount(game, 0), 0);
        assert_eq!(signal(game, (POS[0], POS[1], POS[2])), 0);
    });
}

#[test]
#[ignore = "daily"]
fn a_full_or_mismatched_pot_refuses_capability_inserts() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        assert!(
            game.run_command("data merge block 2 64 2 {item:{id:\"minecraft:wheat\",count:64}}")
        );
        let before = spill::saved_entity(&game.world, POS).unwrap();
        let level = game.level("minecraft:overworld").unwrap();
        let items = level.capability(game, &mod_api::ITEMS, POS, None).unwrap();
        let wheat = wheat(1);
        let carrot = carrot(1);
        run_transaction(game, |game, tx| {
            assert_eq!(items.insert(game, tx, 0, &wheat, 8), 0);
            assert_eq!(items.insert(game, tx, 0, &carrot, 8), 0);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(spill::saved_entity(&game.world, POS).unwrap(), before);
        assert_eq!(saved_item(game, POS).map(|s| s.count), Some(64));
        assert!(game.dropped.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn pot_fits_and_listing_reflect_the_saved_stack() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        assert!(
            game.run_command("data merge block 2 64 2 {item:{id:\"minecraft:wheat\",count:10}}")
        );
        let level = game.level("minecraft:overworld").unwrap();
        let items = level.capability(game, &mod_api::ITEMS, POS, None).unwrap();
        let wheat = wheat(1);
        let carrot = carrot(1);
        assert_eq!(items.capacity(game, 0, &wheat), 64);
        assert_eq!(items.amount(game, 0), 10);
        let storage = level
            .capability(game, &mod_api::STORAGE, POS, Some(Direction::East))
            .unwrap();
        assert_eq!(storage.amount(game, &wheat), Ok(10));
        assert_eq!(storage.space_for(game, &wheat), Ok(54));
        assert_eq!(storage.space_for(game, &carrot), Ok(0));
        let mut page = mod_api::StoragePage::new(8).unwrap();
        assert_eq!(storage.page(game, 0, &mut page), Ok(None));
        assert_eq!(page.entries().len(), 1);
        assert_eq!(page.entries()[0].1, 10);
        assert!(
            page.entries()[0]
                .0
                .matches(&ItemStack::new("minecraft:wheat", 1).try_into_api().unwrap())
        );
    });
}

#[test]
#[ignore = "daily"]
fn an_aborted_capability_write_restores_the_pot_stack() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        assert!(
            game.run_command("data merge block 2 64 2 {item:{id:\"minecraft:wheat\",count:7}}")
        );
        let before = spill::saved_entity(&game.world, POS).unwrap();
        let level = game.level("minecraft:overworld").unwrap();
        let items = level.capability(game, &mod_api::ITEMS, POS, None).unwrap();
        let wheat = wheat(1);
        let aborted: std::result::Result<(), ()> = run_transaction(game, |game, tx| {
            assert_eq!(items.insert(game, tx, 0, &wheat, 5), 5);
            assert_eq!(saved_item(game, POS).map(|s| s.count), Some(12));
            Err(())
        });
        assert!(aborted.is_err());
        assert_eq!(spill::saved_entity(&game.world, POS).unwrap(), before);
        assert_eq!(saved_item(game, POS).map(|s| s.count), Some(7));
    });
}

#[test]
#[ignore = "daily"]
fn a_pending_loot_pot_answers_no_item_capability_until_unpacked() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        assert!(game.run_command(
            "data merge block 2 64 2 {LootTable:\"minecraft:chests/spawn_bonus_chest\"}"
        ));
        let tag = spill::saved_entity(&game.world, POS).unwrap();
        assert!(matches!(tag.get("LootTable"), Some(Tag::String(_))));
        let level = game.level("minecraft:overworld").unwrap();
        for side in [None, Some(Direction::Up), Some(Direction::North)] {
            assert!(
                level.capability(game, &mod_api::ITEMS, POS, side).is_none(),
                "{side:?}"
            );
        }
        assert_eq!(
            game.level_has_item_capability(level, POS, None),
            Some(false),
            "presence follows the same pending-loot gate as lookup"
        );
        assert_eq!(signal(game, (POS[0], POS[1], POS[2])), 0);
    });
}

#[test]
#[ignore = "daily"]
fn storage_presence_and_coverage_agree_for_decorated_pots() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        assert!(
            game.run_command("data merge block 2 64 2 {item:{id:\"minecraft:wheat\",count:3}}")
        );
        let level = game.level("minecraft:overworld").unwrap();
        let storage = level
            .capability(game, &mod_api::STORAGE, POS, None)
            .unwrap();
        let wheat = wheat(1);
        assert_eq!(storage.amount(game, &wheat), Ok(3));
        let mut page = mod_api::StoragePage::new(8).unwrap();
        assert_eq!(storage.page(game, 0, &mut page), Ok(None));
        assert_eq!(page.entries()[0].1, 3);
        assert_eq!(game.level_has_item_capability(level, POS, None), Some(true));
        assert_eq!(
            game.level_has_item_capability(level, POS, Some(Direction::West)),
            Some(true)
        );
    });
}

const COMPARATOR: BlockPos = BlockPos::new(3, 64, 2);

fn comparator_pending(game: &Game<'_>) -> bool {
    let state = game.world.block(COMPARATOR.x, COMPARATOR.y, COMPARATOR.z);
    let kind = horizon_core::ticks::TickTypeId(u32::from(game.res.behaviours().block(state).0));
    game.block_ticks.blocks.has_scheduled(COMPARATOR, kind)
}

fn level_ticks(game: &mut Game<'_>, n: u32) {
    for _ in 0..n {
        game.world.game_time += 1;
        game.tick_blocks().unwrap();
    }
}

fn comparator_output(game: &Game<'_>) -> i32 {
    game.block_ticks
        .comparator_outputs
        .get(&COMPARATOR)
        .copied()
        .unwrap_or(0)
}

fn settle_comparator(game: &mut Game<'_>) {
    game.settings.simulation_distance = 4;
    game.settings.render_distance = 8;
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(0.5, 64.0, 2.5),
        )
        .unwrap(),
    );
    game.update_chunk_tickets();
    assert!(game.run_command("fill 0 63 0 15 63 15 stone"));
    assert!(game.run_command("setblock 3 64 2 minecraft:comparator[facing=west]"));
    game.with_level(|b, level, ticks| b.scheduled_block_tick(level, ticks, COMPARATOR));
    level_ticks(game, 4);
    assert!(!comparator_pending(game), "the comparator settled");
}

#[test]
#[ignore = "daily"]
fn a_committed_capability_write_delivers_the_comparator_beside_the_pot() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        settle_comparator(game);
        assert_eq!(comparator_output(game), 0, "an empty pot");
        let level = game.level("minecraft:overworld").unwrap();
        let items = level.capability(game, &mod_api::ITEMS, POS, None).unwrap();
        let wheat = wheat(1);
        run_transaction(game, |game, tx| {
            assert_eq!(items.insert(game, tx, 0, &wheat, 40), 40);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert!(
            comparator_pending(game),
            "a committed insert schedules the comparator"
        );
        level_ticks(game, 4);
        // Vanilla lerpDiscrete(40/64, 0, 15) = floor(8.75) + 1 = 9.
        assert_eq!(comparator_output(game), 9, "insert delivered");
        assert!(!comparator_pending(game));
        run_transaction(game, |game, tx| {
            assert_eq!(items.extract(game, tx, 0, &wheat, 15), 15);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert!(
            comparator_pending(game),
            "a committed extract schedules the comparator"
        );
        level_ticks(game, 4);
        // Vanilla lerpDiscrete(25/64, 0, 15) = floor(5.46875) + 1 = 6.
        assert_eq!(comparator_output(game), 6, "extract delivered");
        let held = comparator_output(game);
        let aborted: std::result::Result<(), ()> = run_transaction(game, |game, tx| {
            assert_eq!(items.insert(game, tx, 0, &wheat, 5), 5);
            Err(())
        });
        assert!(aborted.is_err());
        assert!(
            !comparator_pending(game),
            "an aborted write schedules no comparator tick"
        );
        assert_eq!(comparator_output(game), held);
        level_ticks(game, 4);
        assert_eq!(
            comparator_output(game),
            held,
            "abort left the comparator output unchanged"
        );
        assert!(!comparator_pending(game));
    });
}

#[test]
#[ignore = "daily"]
fn a_partly_filled_pot_refuses_a_mismatched_capability_insert() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        assert!(
            game.run_command("data merge block 2 64 2 {item:{id:\"minecraft:wheat\",count:10}}")
        );
        let before = spill::saved_entity(&game.world, POS).unwrap();
        let level = game.level("minecraft:overworld").unwrap();
        let items = level.capability(game, &mod_api::ITEMS, POS, None).unwrap();
        let storage = level
            .capability(game, &mod_api::STORAGE, POS, None)
            .unwrap();
        let carrot = carrot(1);
        run_transaction(game, |game, tx| {
            assert_eq!(items.insert(game, tx, 0, &carrot, 8), 0);
            assert_eq!(storage.insert(game, tx, &carrot, 8), 0);
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(spill::saved_entity(&game.world, POS).unwrap(), before);
        assert_eq!(saved_item(game, POS).map(|s| s.count), Some(10));
        assert!(game.dropped.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn provenance_and_quarantine_roll_back_with_the_pot_tag() {
    use horizon_core::provenance::{Actor, Loaded, Location, MintSource, Minted, Query, StackId};

    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        crate::game::native_item_places::tests::open_to_lan(game);
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected quarantine ledger");
        };

        let mut tracked = ItemStack::new("minecraft:wheat", 7);
        tracked.stack_id = StackId::from_raw(sink.reserve(1).start);
        sink.minted(&Minted {
            tick: 0,
            id: tracked.stack_id,
            item: tracked.item.clone(),
            count: tracked.count,
            actor: Actor::Server,
            source: MintSource::Command,
            at: Location::Block {
                dim: 0,
                pos: POS,
                slot: 0,
            },
        });
        let mut held = ItemStack::new("minecraft:wheat", 10);
        held.stack_id = StackId::from_raw(sink.reserve(1).start);
        sink.minted(&Minted {
            tick: 0,
            id: held.stack_id,
            item: held.item.clone(),
            count: held.count,
            actor: Actor::Server,
            source: MintSource::Command,
            at: Location::Block {
                dim: 0,
                pos: POS,
                slot: 0,
            },
        });
        assert!(
            sink.query_as(0, &Query::Quarantine(held.stack_id), 1, Actor::Server)
                .lines[0]
                .ends_with("held.")
        );
        {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.set_provenance(Some(sink));
        }

        let mut tag = game.pot_data(POS).unwrap();
        game.pot_store((POS[0], POS[1], POS[2]), &mut tag, Some(tracked.clone()));
        let before = spill::saved_entity(&game.world, POS).unwrap();
        let before_item = game.pot_item_for_transfer(&before).unwrap();
        assert!(before_item.stack_id.same_id(tracked.stack_id));
        assert_eq!(before_item.count, 7);

        let level = game.level("minecraft:overworld").unwrap();
        let items = level.capability(game, &mod_api::ITEMS, POS, None).unwrap();
        let wheat = wheat(1);
        let aborted: std::result::Result<(), ()> = run_transaction(game, |game, tx| {
            assert_eq!(items.insert(game, tx, 0, &wheat, 5), 5);
            Err(())
        });
        assert!(aborted.is_err());
        let restored = spill::saved_entity(&game.world, POS).unwrap();
        assert_eq!(restored, before);
        let restored_item = game.pot_item_for_transfer(&restored).unwrap();
        assert!(restored_item.stack_id.same_id(tracked.stack_id));
        assert_eq!(restored_item.count, 7);

        let mut tag = game.pot_data(POS).unwrap();
        game.pot_store((POS[0], POS[1], POS[2]), &mut tag, Some(held.clone()));
        let held_before = spill::saved_entity(&game.world, POS).unwrap();
        run_transaction(game, |game, tx| {
            assert_eq!(
                items.insert(game, tx, 0, &wheat, 4),
                0,
                "quarantine holds the pot stack, so insert accepts nothing"
            );
            assert_eq!(
                items.extract(game, tx, 0, &wheat, 4),
                0,
                "quarantine holds the pot stack, so extract takes nothing"
            );
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(spill::saved_entity(&game.world, POS).unwrap(), held_before);
        let held_item = game
            .pot_item_for_transfer(&spill::saved_entity(&game.world, POS).unwrap())
            .unwrap();
        assert!(held_item.stack_id.same_id(held.stack_id));
        assert_eq!(held_item.count, 10);
        assert!(game.dropped.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn abort_does_not_restore_a_replaced_pots_saved_tag() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        // Block writes land only where the world is simulated.
        game.options.dedicated = Some(Vec::new());
        setup(game);
        assert!(
            game.run_command("data merge block 2 64 2 {item:{id:\"minecraft:wheat\",count:7}}")
        );
        let wheat_tag = spill::saved_entity(&game.world, POS).unwrap();
        let carrot_item = ItemStack::new("minecraft:carrot", 3);
        let carrot_tag = Tag::compound([
            ("id", Tag::String("minecraft:decorated_pot".into())),
            ("x", Tag::Int(POS[0])),
            ("y", Tag::Int(POS[1])),
            ("z", Tag::Int(POS[2])),
            ("item", save::item_to_nbt(&carrot_item)),
        ]);
        let level = game.level("minecraft:overworld").unwrap();
        let items = level.capability(game, &mod_api::ITEMS, POS, None).unwrap();
        let wheat = wheat(1);
        let aborted: std::result::Result<(), ()> = run_transaction(game, |game, tx| {
            assert_eq!(items.insert(game, tx, 0, &wheat, 5), 5);
            let stone = <dyn Host>::block_state_id(game, "minecraft:stone").unwrap();
            let pot = <dyn Host>::block_state_id(game, "minecraft:decorated_pot").unwrap();
            assert!(
                level
                    .set_block(game, POS, stone, mod_api::BlockUpdateFlags::NONE)
                    .unwrap(),
                "the unjournaled stone write lands"
            );
            assert!(
                level
                    .set_block(game, POS, pot, mod_api::BlockUpdateFlags::NONE)
                    .unwrap(),
                "the replacement pot lands"
            );
            spill::put_saved_entity(&mut game.world, POS, carrot_tag.clone());
            Err(())
        });
        assert!(aborted.is_err());
        let state = game.world.block(POS[0], POS[1], POS[2]);
        assert_eq!(
            &*game.res.facts().get(state).name,
            "minecraft:decorated_pot",
            "the replacement pot stands"
        );
        let after = spill::saved_entity(&game.world, POS).unwrap();
        assert_eq!(after, carrot_tag, "the replacement pot keeps its own tag");
        assert_ne!(after, wheat_tag, "the original wheat tag is not restored");
        let kept = saved_item(game, POS).expect("the replacement pot keeps its carrot");
        assert_eq!(&*kept.item, "minecraft:carrot");
        assert_eq!(kept.count, 3);
    });
}

/// Two takers of one tick share the seven items there are, whether they commit apart or nested.
#[test]
#[ignore = "daily"]
fn two_takers_in_one_tick_never_take_more_than_the_pot_holds() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        let level = game.level("minecraft:overworld").unwrap();
        let top = level
            .capability(game, &mod_api::ITEMS, POS, Some(Direction::Up))
            .unwrap();
        let side = level
            .capability(game, &mod_api::ITEMS, POS, Some(Direction::East))
            .unwrap();
        let wheat = wheat(1);
        for nested in [false, true] {
            assert!(
                game.run_command("data merge block 2 64 2 {item:{id:\"minecraft:wheat\",count:7}}")
            );
            let took = if nested {
                run_transaction(game, |game, tx| {
                    let first = top.extract(game, tx, 0, &wheat, 5);
                    let second = run_transaction(game, |game, tx| {
                        Ok::<_, ()>(side.extract(game, tx, 0, &wheat, 5))
                    })?;
                    Ok::<_, ()>([first, second])
                })
                .unwrap()
            } else {
                [&top, &side].map(|items| {
                    run_transaction(game, |game, tx| {
                        Ok::<_, ()>(items.extract(game, tx, 0, &wheat, 5))
                    })
                    .unwrap()
                })
            };
            assert_eq!(took, [5, 2], "nested: {nested}");
            assert!(saved_item(game, POS).is_none());
        }
        // The first taker's abort gives back what both took.
        assert!(
            game.run_command("data merge block 2 64 2 {item:{id:\"minecraft:wheat\",count:7}}")
        );
        let aborted: std::result::Result<(), ()> = run_transaction(game, |game, tx| {
            assert_eq!(top.extract(game, tx, 0, &wheat, 5), 5);
            run_transaction(game, |game, tx| {
                Ok::<_, ()>(side.extract(game, tx, 0, &wheat, 5))
            })?;
            Err(())
        });
        assert!(aborted.is_err());
        assert_eq!(saved_item(game, POS).map(|s| s.count), Some(7));
    });
}

/// A hopper and a capability writer filling one pot in the same tick keep every item.
#[test]
#[ignore = "daily"]
fn a_hopper_and_a_capability_insert_in_one_tick_keep_every_item() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        assert!(
            game.run_command("data merge block 2 64 2 {item:{id:\"minecraft:wheat\",count:62}}")
        );
        assert!(game.run_command(
            "setblock 1 64 2 hopper[facing=east]{Items:[{Slot:0b,id:\"minecraft:wheat\",count:4}]}"
        ));
        let level = game.level("minecraft:overworld").unwrap();
        let items = level.capability(game, &mod_api::ITEMS, POS, None).unwrap();
        game.world.game_time += 1;
        game.tick_hopper((1, 64, 2));
        let went = run_transaction(game, |game, tx| {
            Ok::<_, ()>(items.insert(game, tx, 0, &wheat(1), 5))
        })
        .unwrap();
        assert_eq!(went, 1);
        assert_eq!(saved_item(game, POS).map(|s| s.count), Some(64));
        for _ in 0..9 {
            game.world.game_time += 1;
            game.tick_hopper((1, 64, 2));
        }
        let left = game.world.block_entities[&(1, 64, 2)].slots()[0].clone();
        assert_eq!(left.map(|s| s.count), Some(3));
        assert_eq!(saved_item(game, POS).map(|s| s.count), Some(64));
    });
}

/// `EnderChestBlockEntity` is no `Container`: a pipe finds no slots in the block, as a hopper does,
/// and a jukebox below takes it for no playlist (`JukeboxBlockEntity.isInPlaylistMode`).
#[test]
#[ignore = "daily"]
fn items_finds_nothing_in_an_ender_chest() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        setup(game);
        let level = game.level("minecraft:overworld").unwrap();
        for (block, answers) in [("chest", true), ("ender_chest", false)] {
            assert!(game.run_command(&format!("setblock 2 64 2 minecraft:{block}")));
            for side in [None, Some(Direction::Down)] {
                let items = level.capability(game, &mod_api::ITEMS, POS, side);
                assert_eq!(items.is_some(), answers, "{block} on {side:?}");
                assert_eq!(
                    game.level_has_item_capability(level, POS, side),
                    Some(answers),
                    "{block} on {side:?}"
                );
            }
            let container = game.with_level(|_, level, _| {
                level.block_entity_is_container(BlockPos::new(POS[0], POS[1], POS[2]))
            });
            assert_eq!(container, answers, "{block} on a jukebox");
        }
    });
}
