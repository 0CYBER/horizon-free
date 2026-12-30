use super::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_core::position::BlockPos;
use horizon_core::provenance::{Actor, AlertKind, Loaded, Location, Pass, Sink};
use std::sync::Arc;

fn parse(input: &str) -> Tag {
    let (tag, used) = horizon_core::nbt::parse_snbt(input).unwrap();
    assert_eq!(used, input.len());
    tag
}
fn chunk_saved(game: &Game<'_>, pos: (i32, i32, i32)) -> Tag {
    let resident = game.world.chunks.get(&(0, 0)).unwrap();
    let snapshot = game.with_entities([resident]).remove(0);
    let encoded = save::encode(&snapshot, &game.pack.assets.registry, game.res.biomes());
    let Tag::List(entities) = encoded.tag.get("block_entities").unwrap() else {
        panic!("actual chunk entities")
    };
    let saved = entities
        .iter()
        .find(|tag| {
            save::number(tag.get("x")) == Some(i64::from(pos.0))
                && save::number(tag.get("y")) == Some(i64::from(pos.1))
                && save::number(tag.get("z")) == Some(i64::from(pos.2))
        })
        .expect("actual saved block entity")
        .clone();
    let decoded = save::decode(&encoded, &game.pack.assets.registry, game.res.biomes()).unwrap();
    assert!(decoded.block_entities.iter().any(|(at, _)| *at == pos));
    saved
}
fn views(game: &Game<'_>, pos: (i32, i32, i32), want: Option<&Tag>, missing: &mut Vec<String>) {
    assert!(game.world.loaded(pos.0, pos.2));
    let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get(&pos) else {
        panic!("actual modeled container")
    };
    assert_eq!(slots[0].as_ref().unwrap().count, 3);
    assert_eq!(slots[26].as_ref().unwrap().count, 5);
    assert_eq!(&*slots[0].as_ref().unwrap().item, "minecraft:diamond");
    assert_eq!(&*slots[26].as_ref().unwrap().item, "minecraft:apple");
    let no_raw = game.saved_block_entity(pos).unwrap();
    let command = game.block_entity_nbt([pos.0, pos.1, pos.2]).unwrap();
    let chunk = chunk_saved(game, pos);
    for (route, saved) in [
        ("modeled/pick", no_raw),
        ("command", command),
        ("chunk", chunk),
    ] {
        assert_eq!(save::number(saved.get("x")), Some(i64::from(pos.0)));
        assert_eq!(save::number(saved.get("y")), Some(i64::from(pos.1)));
        assert_eq!(save::number(saved.get("z")), Some(i64::from(pos.2)));
        if saved.get("CustomName") != want {
            missing.push(format!(
                "{route} {pos:?}: {:?} != {want:?}",
                saved.get("CustomName")
            ));
        }
    }
}

const DEFAULT_LEDGER: &str = "[antidupe]\nenabled=true\nlog=''";
const VALUABLES_LEDGER: &str = "[antidupe]\nenabled=true\ntrack='valuables'\nlog=''";

fn open_ledger(dir: &tempfile::TempDir, config: &str) -> Arc<dyn Sink> {
    let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(config, dir.path()) else {
        panic!("expected ledger")
    };
    sink
}

fn with_provenance_box(
    config: &str,
    test: impl FnOnce(&mut Game<'_>, &dyn Sink, [i32; 3], horizon_core::provenance::StackId),
) {
    let dir = tempfile::tempdir().unwrap();
    let sink = open_ledger(&dir, config);
    crate::game::native_guest_turn_tests::with_guests(|game| {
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
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        let pos = [4, 64, 5];
        assert!(game.run_command("setblock 4 64 5 minecraft:shulker_box"));
        game.as_guest(12, |game| {
            game.selected = 0;
            game.inventory[0] = Some(ItemStack::new("minecraft:shulker_box", 1));
        })
        .unwrap();
        let shell = game.lan.as_ref().unwrap().hub.guest(12).unwrap().inventory[0]
            .clone()
            .unwrap();
        let id = shell.stack_id;
        game.as_guest(12, |game| {
            game.consume_held_for_transfer();
            game.provenance_place_shulker(
                pos,
                Location::PlayerSlot {
                    player: 12,
                    slot: 0,
                },
                shell,
                Actor::Player {
                    uuid: 12,
                    creative: false,
                    op: 0,
                },
            );
        })
        .unwrap();
        assert!(id.is_tracked() && game.world.block_stack_id((4, 64, 5)).same_id(id));
        test(game, &*sink, pos, id);
    });
}

#[test]
#[ignore = "daily"]
fn provenance_same_block_commands_replace_the_shulker_shell() {
    with_provenance_box(DEFAULT_LEDGER, |game, sink, pos, original| {
        assert!(game.run_command(r#"setblock 4 64 5 minecraft:shulker_box{Items:[{Slot:3b,id:"minecraft:diamond_sword",count:1}]}"#));
        let key = (4, 64, 5);
        assert!(!game.world.block_stack_id(key).is_tracked());
        game.destroy_block_dropping(pos).unwrap();
        let replacement = game
            .dropped
            .iter()
            .find(|item| item.stack.item.as_ref() == "minecraft:shulker_box")
            .unwrap();
        let replacement_id = replacement.stack.stack_id;
        assert!(replacement_id.is_tracked() && !replacement_id.same_id(original));

        assert!(game.run_command("setblock 4 64 5 minecraft:shulker_box"));
        let fresh = horizon_core::provenance::StackId::from_raw(sink.reserve(1).start);
        game.world.set_block_stack_id(key, fresh);
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(horizon_core::provenance::Pass::Save, &census);
        let first_entity = game.next_entity;
        assert!(game.run_command(r#"fill 4 64 5 4 64 5 minecraft:shulker_box{Items:[{Slot:3b,id:"minecraft:diamond_pickaxe",count:1}]}"#));
        assert!(!game.world.block_stack_id(key).is_tracked());
        game.destroy_block_dropping(pos).unwrap();
        let filled = game
            .dropped
            .iter()
            .find(|item| {
                item.id > first_entity && item.stack.item.as_ref() == "minecraft:shulker_box"
            })
            .unwrap();
        assert!(filled.stack.stack_id.is_tracked() && !filled.stack.stack_id.same_id(fresh));
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");
    });
}

/// An unload census runs after streaming removed the column: the ID it
/// assigns to a legacy stack must still queue the chunk for its unload
/// save, or the ID is lost when the block entities drop unsaved.
#[test]
#[ignore = "daily"]
fn provenance_unload_census_queues_the_removed_chunk_for_saving() {
    with_provenance_box(DEFAULT_LEDGER, |game, _sink, _pos, _id| {
        assert!(game.run_command(r#"setblock 4 64 5 minecraft:shulker_box{Items:[{Slot:3b,id:"minecraft:diamond_sword",count:1}]}"#));
        let key = (4, 64, 5);
        // A legacy stack already in the box: reset directly, so no
        // command path has minted it an ID.
        game.world.block_entities.get_mut(&key).unwrap().slots_mut()[3] =
            Some(ItemStack::new("minecraft:diamond_sword", 1));
        assert!(
            !game.world.block_entities.get(&key).unwrap().slots()[3]
                .as_ref()
                .unwrap()
                .stack_id
                .is_tracked()
        );
        game.world.modified.clear();
        game.world.unload_chunk((0, 0));
        game.collect_chunk_provenance([(0, 0)]).unwrap();
        assert!(
            game.world.block_entities.get(&key).unwrap().slots()[3]
                .as_ref()
                .unwrap()
                .stack_id
                .is_tracked()
        );
        assert!(
            game.world.modified.contains(&(0, 0)),
            "the unload census must queue the removed chunk for saving"
        );
    });
}

#[test]
#[ignore = "daily"]
fn provenance_rejected_unload_keeps_the_chunk_dirty() {
    with_provenance_box(DEFAULT_LEDGER, |game, _, _, _| {
        let mut extra = horizon_client::save::ChunkExtras::default();
        extra
            .root
            .insert("example:bad".into(), horizon_core::nbt::Tag::End);
        Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap()).saved = Some(Arc::new(extra));
        game.world.modified.insert((0, 0));
        assert!(!game.save_departing_chunk_keys(&[(0, 0)]));
        assert!(game.save.failed_chunk_writes().contains(&(0, 0)));
        assert!(game.world.modified.contains(&(0, 0)));
    });
}

#[test]
#[ignore = "daily"]
fn provenance_two_blasts_move_then_consume_the_shulker_shell() {
    use crate::game::explosion::{BlockInteraction, ExplosionSource};
    with_provenance_box(DEFAULT_LEDGER, |game, sink, pos, id| {
        let before = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Save, &before);
        let center = pos.map(|n| f64::from(n) + 0.5);
        game.server_explode_from(
            center,
            4.0,
            BlockInteraction::Destroy,
            false,
            ExplosionSource::default(),
        )
        .unwrap();
        assert_eq!(game.world.block(pos[0], pos[1], pos[2]), game.world.air);
        let drop = game
            .dropped
            .iter()
            .find(|item| item.stack.stack_id.same_id(id))
            .expect("first blast drops the shell");
        let center = [drop.position.x, drop.position.y, drop.position.z];
        game.server_explode_from(
            center,
            4.0,
            BlockInteraction::Destroy,
            false,
            ExplosionSource::default(),
        )
        .unwrap();
        assert!(
            !game
                .dropped
                .iter()
                .any(|item| item.stack.stack_id.same_id(id))
        );
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");
        game.publish_provenance_census(Pass::Load, &before);
        sink.alerts(&mut alerts);
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        assert!(
            alerts[0].id.same_id(id)
                && matches!(alerts[0].kind, AlertKind::Resurrection)
                && alerts[0].detail.contains("terminal"),
            "{alerts:?}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn provenance_placed_shulker_survives_disk_and_break_and_clone_rekeys_contents() {
    use horizon_core::provenance::STACK_ID_NBT_KEY;
    let dir = tempfile::tempdir().unwrap();
    let sink = open_ledger(&dir, DEFAULT_LEDGER);
    crate::game::native_guest_turn_tests::with_guests(|game| {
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
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        let pos = [4, 64, 5];
        let key = (4, 64, 5);
        assert!(game.run_command("setblock 4 64 5 minecraft:shulker_box"));
        let mut shell = ItemStack::new("minecraft:shulker_box", 1);
        shell
            .data_mut()
            .container
            .push((3, ItemStack::new("minecraft:diamond_sword", 1)));
        game.as_guest(12, |game| {
            game.selected = 0;
            game.inventory[0] = Some(shell);
        })
        .unwrap();
        let shell = game.lan.as_ref().unwrap().hub.guest(12).unwrap().inventory[0]
            .clone()
            .unwrap();
        let self_id = shell.stack_id;
        let child_id = shell.data().unwrap().container[0].1.stack_id;
        assert!(game.run_command("setblock 6 64 5 minecraft:shulker_box"));
        game.as_guest(12, |game| {
            game.creative = true;
            game.apply_placed_item([6, 64, 5], &shell, false);
            game.consume_held();
            assert!(game.held().unwrap().stack_id.same_id(self_id));
            game.creative = false;
        })
        .unwrap();
        assert!(!game.world.block_stack_id((6, 64, 5)).is_tracked());
        assert!(
            !game.world.block_entities.get(&(6, 64, 5)).unwrap().slots()[3]
                .as_ref()
                .unwrap()
                .stack_id
                .is_tracked()
        );
        assert!(self_id.is_tracked() && child_id.is_tracked());
        game.as_guest(12, |game| {
            game.apply_placed_item(pos, &shell, false);
            game.consume_held_for_transfer();
            game.provenance_place_shulker(
                pos,
                Location::PlayerSlot {
                    player: 12,
                    slot: 0,
                },
                shell.clone(),
                Actor::Player {
                    uuid: 12,
                    creative: false,
                    op: 0,
                },
            );
        })
        .unwrap();
        assert!(game.world.block_stack_id(key).same_id(self_id));
        assert!(
            game.block_entity_nbt(pos)
                .unwrap()
                .get(STACK_ID_NBT_KEY)
                .is_none()
        );
        assert!(chunk_saved(game, key).get(STACK_ID_NBT_KEY).is_none());
        assert!(game.run_command("clone 4 64 5 4 64 5 7 64 5"));
        assert!(!game.world.block_stack_id((7, 64, 5)).is_tracked());
        assert!(
            !game.world.block_entities.get(&(7, 64, 5)).unwrap().slots()[3]
                .as_ref()
                .unwrap()
                .stack_id
                .same_id(child_id)
        );
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Save, &census);
        let resident = game.world.chunks.get(&(0, 0)).unwrap();
        let chunks = game.with_entities([resident]);
        let registry = &game.pack.assets.registry;
        let biomes = game.res.biomes();
        game.save.set_provenance(true);
        game.save.save(&chunks, registry, biomes).unwrap();
        let mut loaded = game.save.load(0, 0, registry, biomes).unwrap();
        let extras = loaded.saved.as_ref().unwrap();
        assert!(
            extras
                .block_stack_ids
                .iter()
                .any(|(pos, id)| *pos == key && id.same_id(self_id))
        );
        assert!(
            extras
                .block_entity_sources
                .iter()
                .all(|(_, tag)| tag.get(STACK_ID_NBT_KEY).is_none())
        );
        game.world.install_chunk_block_entities(&mut loaded);
        game.world.chunks.insert((0, 0), Arc::new(loaded));
        let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Load, &census);
        game.destroy_block_dropping(pos).unwrap();
        assert!(!game.world.block_stack_id(key).is_tracked());
        let drop = game
            .dropped
            .iter()
            .find(|item| item.stack.stack_id.same_id(self_id))
            .expect("dropped placed box");
        assert!(
            drop.stack.data().unwrap().container[0]
                .1
                .stack_id
                .same_id(child_id)
        );
        let picked = drop.id;
        let at = [drop.position.x, drop.position.y, drop.position.z];
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| guest.position = at)
            .unwrap();
        game.dropped
            .iter_mut()
            .find(|item| item.id == picked)
            .unwrap()
            .pickup_delay = 0;
        game.guest_pickups(game.guest_index(12).unwrap());
        let picked = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guest(12)
            .unwrap()
            .inventory
            .iter()
            .flatten()
            .find(|stack| stack.stack_id.same_id(self_id))
            .expect("picked up placed box");
        assert!(
            picked.data().unwrap().container[0]
                .1
                .stack_id
                .same_id(child_id)
        );
        let updated = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Save, &updated);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "{alerts:?}");
        // The chunk leaves, and comes back from a file that still has the box.
        game.publish_provenance_census(Pass::Unload, &updated);
        game.publish_provenance_census(Pass::Load, &census);
        sink.alerts(&mut alerts);
        assert!(
            alerts.iter().any(|alert| alert.id.same_id(self_id)
                && matches!(
                    alert.kind,
                    AlertKind::Resurrection | AlertKind::LocationCollision
                )),
            "{alerts:?}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn actual_container_names_load_place_mutate_and_save_without_raw() {
    with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        // The name round trip needs a resident chunk, not terrain generation.
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        assert!(game.world.loaded(4, 4));
        let clock = game.world.game_time;
        let contents = "Items:[{Slot:0b,id:\"minecraft:diamond\",count:3,components:{\"minecraft:custom_data\":{h210:1}}},{Slot:26b,id:\"minecraft:apple\",count:5}]";
        let styled = "{text:\"Styled\",color:\"aqua\",bold:0b,extra:[{text:\"Box\",italic:1b}]}";
        let translated = "{translate:\"container.chest\",color:\"red\",italic:0b}";
        let changed = "{text:\"Changed\",color:\"gold\",italic:1b}";
        let mut missing = Vec::new();
        for (x, kind, name) in [
            (2, "chest", Some("\"Plain\"")),
            (5, "barrel", Some(styled)),
            (8, "shulker_box", Some(translated)),
            (11, "chest", None),
        ] {
            let extra = name.map_or(String::new(), |n| format!(",CustomName:{n}"));
            assert!(game.run_command(&format!(
                "setblock {x} 200 4 minecraft:{kind}{{{contents}{extra}}}"
            )));
            assert_eq!(
                &*game.res.facts().get(game.world.block(x, 200, 4)).name,
                format!("minecraft:{kind}")
            );
            let want = name.map(parse);
            if x == 2 {
                assert_eq!(
                    game.block_entity_nbt([x, 200, 4])
                        .unwrap()
                        .get("CustomName"),
                    want.as_ref(),
                    "plain-name admission"
                );
            }
            game.world.forget_block_entity_source((x, 200, 4));
            assert!(
                game.world
                    .chunks
                    .get(&(0, 0))
                    .unwrap()
                    .saved
                    .as_ref()
                    .is_none_or(|s| !s
                        .block_entity_sources
                        .iter()
                        .any(|(p, _)| *p == (x, 200, 4)))
            );
            views(game, (x, 200, 4), want.as_ref(), &mut missing);
        }
        // The real source snapshot stays Old while an actual data command changes
        // only the live name. It must not be used as the saved answer.
        assert!(game.run_command(&format!("setblock 5 200 8 barrel{{{contents},CustomName:\"Old\",lock:{{items:\"minecraft:diamond\"}}}}")));
        let stale_pos = (5, 200, 8);
        assert!(game.world.block_lock(stale_pos).is_some());
        assert!(game.run_command(&format!(
            "data merge block 5 200 8 {{CustomName:{changed}}}"
        )));
        let source = game
            .world
            .chunks
            .get(&(0, 0))
            .unwrap()
            .saved
            .as_ref()
            .unwrap()
            .block_entity_sources
            .iter()
            .find(|(p, _)| *p == stale_pos)
            .unwrap();
        assert_eq!(
            source.1.get("CustomName"),
            Some(&parse("\"Old\"")),
            "actual stale source admission"
        );
        let want = parse(changed);
        views(game, stale_pos, Some(&want), &mut missing);
        game.world.forget_block_entity_source(stale_pos);
        views(game, stale_pos, Some(&want), &mut missing);
        if !game.run_command("data remove block 5 200 8 CustomName") {
            missing.push("actual styled-name remove had no modeled source".into());
        }
        views(game, stale_pos, None, &mut missing);
        // The real Game placement helper consumes the source stack components;
        // connected-owner consumption/ACK is independently covered at runtime.
        assert!(game.run_command(&format!("setblock 8 200 11 chest{{{contents}}}")));
        let source = parse(&format!(
            "{{id:\"minecraft:chest\",count:1,components:{{\"minecraft:custom_name\":{styled},\"minecraft:container\":[{{slot:0,item:{{id:\"minecraft:diamond\",count:3,components:{{\"minecraft:custom_data\":{{h210:1}}}}}}}},{{slot:26,item:{{id:\"minecraft:apple\",count:5}}}}]}}}}"
        ));
        let stack = save::item_from_nbt(&source).expect("real item codec source");
        assert_eq!(stack.count, 1);
        assert_eq!(
            stack.data().unwrap().custom_name.as_ref(),
            Some(&parse(styled))
        );
        game.apply_placed_item([8, 200, 11], &stack, false);
        views(game, (8, 200, 11), Some(&parse(styled)), &mut missing);
        assert_eq!(stack.count, 1, "placement-helper source is unchanged");
        assert!(game.run_command("clone 8 200 4 8 200 4 11 200 8 replace"));
        views(game, (11, 200, 8), Some(&parse(translated)), &mut missing);
        assert_eq!(game.world.game_time, clock);
        assert!(
            missing.is_empty(),
            "actual styled-name model/save mismatches: {missing:?}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn provenance_eager_save_seals_chunk_before_unload_and_still_flags_inflation() {
    let dir = tempfile::tempdir().unwrap();
    let sink = open_ledger(&dir, VALUABLES_LEDGER);
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.world_root = dir.path().to_path_buf();
        game.save.set_provenance(true);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
        chunk.lit = true;
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        let chest_state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        game.world.set(2, 64, 2, chest_state).unwrap();
        game.world.block_entities.insert(
            (2, 64, 2),
            BlockEntity::for_block("minecraft:chest").unwrap(),
        );
        // Initial save seals the chunk at 0 diamonds.
        let initial = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Save, &initial);

        // Deposit 24 diamonds and let `save_chunks_eagerly` write the chunk and clear `modified`.
        game.world
            .block_entities
            .get_mut(&(2, 64, 2))
            .unwrap()
            .slots_mut()[0] = Some(ItemStack::new("minecraft:diamond", 24));
        game.world.mark_dirty((0, 0));
        game.save_chunks_eagerly();
        assert!(
            !game.world.modified.contains(&(0, 0)),
            "eager save should clear the dirty mark"
        );

        // Unloading an unmodified chunk publishes Pass::Unload without another Pass::Save.
        assert!(game.save_departing_chunk_keys(&[(0, 0)]));
        let mut unloaded = vec![game.world.chunks.remove(&(0, 0)).unwrap()];
        game.persist_unloaded_chunks(&unloaded);

        // Reloading the chunk with its 24 diamonds must raise no false CountInflation.
        game.world.chunks.insert((0, 0), unloaded.pop().unwrap());
        let reloaded = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Load, &reloaded);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "unexpected alerts: {alerts:?}");

        // Genuine inflation (disk reloads 48 diamonds after sealing 24) must still alert.
        assert!(game.save_departing_chunk_keys(&[(0, 0)]));
        let mut unloaded = vec![game.world.chunks.remove(&(0, 0)).unwrap()];
        game.persist_unloaded_chunks(&unloaded);
        game.world.chunks.insert((0, 0), unloaded.pop().unwrap());
        game.world
            .block_entities
            .get_mut(&(2, 64, 2))
            .unwrap()
            .slots_mut()[0] = Some(ItemStack::new("minecraft:diamond", 48));
        let inflated = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Load, &inflated);
        sink.alerts(&mut alerts);
        assert!(
            alerts
                .iter()
                .any(|a| matches!(a.kind, AlertKind::CountInflation)
                    && a.item.as_ref() == "minecraft:diamond"),
            "genuine chunk diamond inflation must still alert: {alerts:?}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn provenance_unloaded_chunk_census_preserves_placed_shulker_and_flags_stale_reload() {
    with_provenance_box(VALUABLES_LEDGER, |game, sink, _, id| {
        // Save departing chunks while `(0, 0)` is still resident in `world.chunks`, then
        // remove it as `streaming.complete_commit` does before `persist_unloaded_chunks`.
        game.world.mark_dirty((0, 0));
        assert!(game.save_departing_chunk_keys(&[(0, 0)]));
        let mut unloaded = vec![game.world.chunks.remove(&(0, 0)).unwrap()];
        game.persist_unloaded_chunks(&unloaded);

        // Re-inserting and loading the chunk must see the placed shulker as saved (no Resurrection).
        let chunk = unloaded.pop().unwrap();
        game.world.chunks.insert((0, 0), Arc::clone(&chunk));
        let reloaded = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Load, &reloaded);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(alerts.is_empty(), "unexpected alerts: {alerts:?}");

        // Genuine stale reload after the shulker was removed and saved must still raise Resurrection.
        game.world.clear_block_stack_id((4, 64, 5));
        game.world.mark_dirty((0, 0));
        assert!(game.save_departing_chunk_keys(&[(0, 0)]));
        let empty_unload = vec![game.world.chunks.remove(&(0, 0)).unwrap()];
        game.persist_unloaded_chunks(&empty_unload);
        game.world.chunks.insert((0, 0), chunk);
        let stale = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Load, &stale);
        sink.alerts(&mut alerts);
        assert!(
            alerts
                .iter()
                .any(|a| matches!(a.kind, AlertKind::Resurrection) && a.id.same_id(id)),
            "stale reload of removed shulker must still raise Resurrection: {alerts:?}"
        );
    });
}

/// The record of (0, 0) holds 24 diamonds but did not read, so an empty chest stands in for
/// it. Saving that one with a readable neighbour keeps the record and what was last told of it,
/// and saves and tells the neighbour's 24. A sword put in the stand-in is gone once it unloads.
#[test]
#[ignore = "daily"]
fn provenance_a_stand_in_is_not_told_as_saved_but_its_neighbour_is() {
    for departing in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let sink = open_ledger(&dir, VALUABLES_LEDGER);
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.world_root = dir.path().to_path_buf();
            game.save.set_provenance(true);
            (game.lan.as_mut().unwrap().hub).set_provenance(Some(sink.clone()));
            let registry = &game.pack.assets.registry.clone();
            let chest = registry.default_state("minecraft:chest").unwrap();
            let keys = [(0, 0), (1, 0)];
            let at = |(x, _): (i32, i32)| (x * 16 + 2, 64, 2);
            let put = |game: &mut Game<'_>, key, count| {
                let mut entity = BlockEntity::for_block("minecraft:chest").unwrap();
                entity.slots_mut()[0] =
                    (count > 0).then(|| ItemStack::new("minecraft:diamond", count));
                game.world.block_entities.insert(at(key), entity);
                game.world.mark_dirty(key);
            };
            for key in keys {
                let mut chunk = horizon_client::chunk::Chunk::empty(key.0, key.1);
                chunk.lit = true;
                game.world.chunks.insert(key, Arc::new(chunk));
                let (x, y, z) = at(key);
                game.world.set(x, y, z, chest).unwrap();
            }
            put(game, (0, 0), 24);
            put(game, (1, 0), 0);
            game.save_level(true).unwrap();

            Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap()).stand_in = true;
            put(game, (0, 0), 0);
            put(game, (1, 0), 24);
            if departing {
                let chest = game.world.block_entities.get_mut(&at((0, 0))).unwrap();
                chest.slots_mut()[1] = Some(ItemStack::new("minecraft:diamond_sword", 1));
                let held = game.collect_chunk_provenance(keys).unwrap();
                game.publish_provenance_census(Pass::Load, &held);
                let sword = (held[0].1.iter())
                    .find(|held| held.item.as_ref() == "minecraft:diamond_sword")
                    .unwrap();
                let live = |sink: &dyn Sink| {
                    let trace = horizon_core::provenance::Query::Trace(sword.id);
                    sink.query(0, &trace).lines[0].contains("missing=None")
                };
                assert!(live(&*sink));
                assert!(game.save_departing_chunk_keys(&keys));
                assert!(!live(&*sink), "still told as kept");
            } else {
                game.save_level(true).unwrap();
                let held = game.collect_chunk_provenance(keys).unwrap();
                game.publish_provenance_census(Pass::Unload, &held);
            }
            game.save.flush().unwrap();

            for key in keys {
                let mut loaded = (game.save)
                    .load(key.0, key.1, registry, game.res.biomes())
                    .unwrap();
                game.world.install_chunk_block_entities(&mut loaded);
                game.world.chunks.insert(key, Arc::new(loaded));
                let entity = game.world.block_entities.get(&at(key)).unwrap();
                let count = entity.slots()[0].as_ref().map(|stack| stack.count);
                assert_eq!(count, Some(24), "{key:?} on the disk");
            }
            let loaded = game.collect_chunk_provenance(keys).unwrap();
            game.publish_provenance_census(Pass::Load, &loaded);
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "departing {departing}: {alerts:?}");
        });
    }
}

#[test]
#[ignore = "daily"]
fn provenance_eager_save_defers_seal_until_write_persists_and_skips_failed_write() {
    use horizon_client::save::{Backend, BackendChunk, BackendContext, BackendRecord, SaveDir};
    use std::sync::{Condvar, Mutex};

    struct GatedSaveBackend {
        started: Mutex<usize>,
        started_cv: Condvar,
        release: Mutex<Option<std::result::Result<(), String>>>,
        release_cv: Condvar,
    }

    impl GatedSaveBackend {
        fn new() -> Self {
            Self {
                started: Mutex::new(0),
                started_cv: Condvar::new(),
                release: Mutex::new(None),
                release_cv: Condvar::new(),
            }
        }
        fn wait_for_write_start(&self, expected: usize) {
            let mut started = self.started.lock().unwrap();
            while *started < expected {
                started = self.started_cv.wait(started).unwrap();
            }
        }
        fn release_next(&self, result: std::result::Result<(), String>) {
            let mut release = self.release.lock().unwrap();
            *release = Some(result);
            self.release_cv.notify_all();
        }
    }

    impl Backend for GatedSaveBackend {
        fn load_chunk(
            &self,
            _x: i32,
            _z: i32,
            _context: &BackendContext<'_>,
        ) -> horizon_client::Result<Option<BackendChunk>> {
            Ok(None)
        }
        fn read_tag(
            &self,
            _folder: &str,
            _x: i32,
            _z: i32,
        ) -> horizon_client::Result<Option<horizon_core::nbt::NamedTag>> {
            Ok(None)
        }
        fn write_batch(
            &self,
            folder: &str,
            records: &[((i32, i32), BackendRecord<'_>)],
            _reject: &mut dyn FnMut((i32, i32), &std::io::Error),
        ) -> horizon_client::Result<()> {
            if folder != "region" || records.is_empty() {
                return Ok(());
            }
            {
                let mut started = self.started.lock().unwrap();
                *started += 1;
                self.started_cv.notify_all();
            }
            let mut release = self.release.lock().unwrap();
            while release.is_none() {
                release = self.release_cv.wait(release).unwrap();
            }
            match release.take().unwrap() {
                Ok(()) => Ok(()),
                Err(msg) => Err(msg.into()),
            }
        }
        fn region_chunks(&self, _rx: i32, _rz: i32) -> horizon_client::Result<Vec<(i32, i32)>> {
            Ok(Vec::new())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let sink = open_ledger(&dir, VALUABLES_LEDGER);
    crate::game::native_guest_turn_tests::with_guests(|game| {
        let backend = Arc::new(GatedSaveBackend::new());
        let save = Arc::new(SaveDir::with_backend(
            dir.path().to_path_buf(),
            game.save.shape,
            backend.clone(),
        ));
        save.set_provenance(true);
        game.save = save;
        game.world_root = dir.path().to_path_buf();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));

        let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
        chunk.lit = true;
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        let chest_state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:chest")
            .unwrap();
        game.world.set(2, 64, 2, chest_state).unwrap();
        game.world.block_entities.insert(
            (2, 64, 2),
            BlockEntity::for_block("minecraft:chest").unwrap(),
        );

        // Initial save seals the chunk at 48 diamonds.
        game.world
            .block_entities
            .get_mut(&(2, 64, 2))
            .unwrap()
            .slots_mut()[0] = Some(ItemStack::new("minecraft:diamond", 48));
        let initial_48 = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Save, &initial_48);

        // Withdraw 24 diamonds (chest now has 24) and trigger async eager save.
        game.world
            .block_entities
            .get_mut(&(2, 64, 2))
            .unwrap()
            .slots_mut()[0] = Some(ItemStack::new("minecraft:diamond", 24));
        game.world.mark_dirty((0, 0));
        game.save_chunks_eagerly();
        backend.wait_for_write_start(1);

        // While the write is still in flight, the ledger must still be sealed at 48:
        // simulating a crash-reload of the old 48-diamond disk chunk must not alert.
        game.publish_provenance_census(Pass::Load, &initial_48);
        let mut alerts = Vec::new();
        sink.alerts(&mut alerts);
        assert!(
            alerts.is_empty(),
            "queued (uncompleted) eager save must not seal lower total prematurely: {alerts:?}"
        );
        // A load ends the seal and is the only one until the chunk leaves again.
        game.publish_provenance_census(Pass::Unload, &initial_48);

        // Fail the disk write: the ledger must STILL not seal 24.
        backend.release_next(Err("simulated region write error".into()));
        assert!(game.save.flush().is_err());
        game.publish_provenance_census(Pass::Load, &initial_48);
        sink.alerts(&mut alerts);
        assert!(
            alerts.is_empty(),
            "failed eager save must not publish Pass::Save census: {alerts:?}"
        );

        // Now complete an eager save cleanly with a succeeding backend.
        let ok_backend = Arc::new(GatedSaveBackend::new());
        let ok_save = Arc::new(SaveDir::with_backend(
            dir.path().to_path_buf(),
            game.save.shape,
            ok_backend.clone(),
        ));
        ok_save.set_provenance(true);
        game.save = ok_save;
        // An eager save leaves the chunk alone for ten seconds; an autosave ends that wait.
        game.world
            .modified
            .autosaved(&[], std::time::Instant::now());
        game.world.mark_dirty((0, 0));
        game.save_chunks_eagerly();
        ok_backend.wait_for_write_start(1);
        ok_backend.release_next(Ok(()));
        game.save.flush().unwrap();

        // After durable completion, the ledger is sealed at 24: reloading 24 is clean,
        // while reloading 48 raises CountInflation.
        let current_24 = game.collect_chunk_provenance([(0, 0)]).unwrap();
        game.publish_provenance_census(Pass::Load, &current_24);
        sink.alerts(&mut alerts);
        assert!(
            alerts.is_empty(),
            "unexpected alerts after completed save: {alerts:?}"
        );
        game.publish_provenance_census(Pass::Unload, &current_24);

        game.publish_provenance_census(Pass::Load, &initial_48);
        sink.alerts(&mut alerts);
        assert!(
            alerts
                .iter()
                .any(|a| matches!(a.kind, AlertKind::CountInflation)
                    && a.item.as_ref() == "minecraft:diamond"),
            "completed eager save must seal 24 so reloading 48 raises CountInflation: {alerts:?}"
        );
    });
}
