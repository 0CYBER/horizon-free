//! Crash teardown saves a player whose turn a panic interrupted with the world, both as the
//! panic left them: what that player moved between their inventory and the world since their
//! file was last written is in exactly one save, a deposit in the world's and a withdrawal in
//! theirs. The players leave first, as in any stop: what closing their menus throws out is in
//! the world's save.
use super::*;
use horizon_core::nbt::Tag;

/// Every diamond in the guests' inventories and in the chest.
fn diamonds(game: &Game<'_>) -> u32 {
    let is = |stack: &&ItemStack| &*stack.item == "minecraft:diamond";
    let host = game.lan.as_ref().unwrap();
    let held: u32 = (host.hub.guests.iter())
        .flat_map(|guest| guest.inventory.iter().flatten().filter(is))
        .map(|stack| stack.count)
        .sum();
    let chest = block_stacks(game)
        .into_iter()
        .filter(|(pos, _)| *pos == CHESTS[0]);
    held + chest
        .map(|(_, stack)| stack)
        .filter(|stack| is(&stack))
        .map(|s| s.count)
        .sum::<u32>()
}

/// The server's save, as a dedicated server makes it: the world and every placed player.
fn save(game: &mut Game<'_>) {
    use crate::game::execution_role::ExecutionRole;
    let role = std::mem::replace(
        &mut game.options.execution_role,
        ExecutionRole::DedicatedServer,
    );
    game.save_game().unwrap();
    game.options.execution_role = role;
}

/// The diamonds the chunk's saved item entities hold.
fn thrown(game: &Game<'_>) -> u32 {
    fn count(tag: &Tag) -> u32 {
        let id = |tag: &Tag| match tag.get("id") {
            Some(Tag::String(id)) => id.to_string_lossy(),
            _ => String::new(),
        };
        match (tag, tag.get("count")) {
            (Tag::Compound(_), Some(Tag::Int(n))) if id(tag) == "minecraft:diamond" => *n as u32,
            (Tag::Compound(c), _) => c.values().map(count).sum(),
            (Tag::List(list), _) => list.iter().map(count).sum(),
            _ => 0,
        }
    }
    game.save.load_entities(0, 0).iter().map(count).sum()
}

/// The anti-dupe ledger, watching every stack.
fn ledger(game: &mut Game<'_>, dir: &std::path::Path) -> Arc<dyn Sink> {
    let config = "[antidupe]\nenabled=true\ntrack='all'\nmode='quarantine'\nlog=''";
    let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(config, dir) else {
        panic!("ledger did not open");
    };
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .set_provenance(Some(sink.clone()));
    sink
}

/// Nothing the ledger found, before or after the restart.
fn assert_quiet(game: &mut Game<'_>, sink: &Arc<dyn Sink>) {
    let census = game.collect_chunk_provenance([(0, 0)]).unwrap();
    game.publish_provenance_census(Pass::Load, &census);
    let (mut alerts, mut standing) = (Vec::new(), Vec::new());
    sink.alerts(&mut alerts);
    sink.standing(&mut standing);
    assert!(
        alerts.is_empty() && standing.is_empty(),
        "{alerts:?} {standing:?}"
    );
}

/// The restart: guest 12 from their file, the chest from the chunk's save.
fn restart(game: &mut Game<'_>) {
    let hub = &mut game.lan.as_mut().unwrap().hub;
    hub.update_guest(12, |guest| {
        guest.placed = false;
        guest.inventory.fill(None);
    })
    .unwrap();
    game.lan_guest_joined(12, &[], [3.0, 64.0, 5.0]);
    let (registry, biomes) = (&game.pack.assets.registry, game.res.biomes());
    let mut loaded = game.save.load(0, 0, registry, biomes).unwrap();
    game.world.block_entities.clear();
    game.world.install_chunk_block_entities(&mut loaded);
    game.world.chunks.insert((0, 0), Arc::new(loaded));
}

/// Guest 12 moves the stack in their first hotbar slot, or the chest's first slot, with a
/// shift-click: a deposit or a withdrawal.
fn shift_click(game: &mut Game<'_>, slot: i16) {
    click(game, slot, 1);
}

/// Guest 12's left click on `slot` of their open menu: a pickup, or with `input` 1 a shift-click.
fn click(game: &mut Game<'_>, slot: i16, input: i32) {
    let (container, state, _) = window(game, 12);
    let click = play::ContainerClick {
        container,
        state,
        slot,
        button: 0,
        input,
        changed: vec![],
        carried: None,
    };
    game.lan_guest_packet(12, play::Serverbound::ContainerClick(click));
}

fn panic_in_a_turn_then_crash(game: &mut Game<'_>) {
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        game.as_guest(12, |_| panic!("a bug in guest 12's turn"))
    }));
    assert!(panic.is_err());
    crash(game);
}

/// A crash's stop, in the order of any stop: the players leave and are saved, the world is
/// saved, and the closing connection saves the players again. Then the restart.
fn crash(game: &mut Game<'_>) {
    assert!(game.keep_interrupted_players().is_none());
    game.save_leaving_guests();
    save(game);
    game.save_leaving_guests();
    restart(game);
}

fn world(game: &mut Game<'_>) {
    game.build_registries();
    game.set_allow_commands(true);
    // A join waits for the 7x7 chunks around its spawn (`PrepareSpawnTask`).
    for (cx, cz) in (-4..=4).flat_map(|cx| (-4..=4).map(move |cz| (cx, cz))) {
        let chunk = horizon_client::chunk::Chunk::empty(cx, cz);
        game.world.chunks.insert((cx, cz), Arc::new(chunk));
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(cx, cz))
            .unwrap();
    }
    assert!(game.run_command("fill 0 63 0 15 63 15 stone"));
    let (x, y, z) = CHESTS[0];
    assert!(game.run_command(&format!("setblock {x} {y} {z} chest")));
    game.world_root = game.save.root.clone();
}

/// The panic is in the turn that threw the stack, before the ledger heard of the throw.
#[test]
#[ignore = "daily"]
fn a_crash_in_the_turn_that_threw_a_stack_keeps_one_copy() {
    let dir = tempfile::tempdir().unwrap();
    horizon_client::random_source::repeat_seeds(1, || {
        with_guests(|game| {
            world(game);
            let sink = ledger(game, dir.path());
            assert!(game.run_command("item replace entity guest12 hotbar.0 with diamond 64"));
            save(game);
            let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let drop = horizon_core::provenance::Cause::Drop;
                game.provenance_player_action(12, drop, |game| {
                    game.as_guest(12, |game| {
                        assert!(!game.drop_held(true));
                        assert!(game.inventory[game.selected].is_none());
                        panic!("a bug after the throw");
                    })
                })
            }));
            assert!(panic.is_err());
            crash(game);
            assert_eq!((diamonds(game), thrown(game)), (0, 64));
            assert_quiet(game, &sink);
        });
    });
}

/// A guest with a full inventory holds a stack on the cursor of an open chest: leaving, they
/// throw it out, before the world's save.
#[test]
#[ignore = "daily"]
fn a_crash_keeps_what_a_full_inventory_throws_off_the_cursor() {
    let dir = tempfile::tempdir().unwrap();
    horizon_client::random_source::repeat_seeds(1, || {
        with_guests(|game| {
            world(game);
            let sink = ledger(game, dir.path());
            let (x, y, z) = CHESTS[0];
            let fill = format!("item replace block {x} {y} {z} container.0 with diamond 64");
            assert!(game.run_command(&fill));
            for slot in 0..36 {
                let dirt = format!("item replace entity guest12 container.{slot} with dirt 64");
                assert!(game.run_command(&dirt));
            }
            save(game);
            assert!(game.lan_open_container(12, CHESTS[0]));
            click(game, 0, 0);
            let carried = &game.lan.as_ref().unwrap().hub.guest(12).unwrap().carried;
            assert_eq!(carried.as_ref().map(|stack| stack.count), Some(64));
            crash(game);
            assert_eq!((diamonds(game), thrown(game)), (0, 64));
            assert_quiet(game, &sink);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_crash_in_a_players_turn_neither_duplicates_nor_loses_what_they_deposited() {
    let dir = tempfile::tempdir().unwrap();
    horizon_client::random_source::repeat_seeds(1, || {
        with_guests(|game| {
            world(game);
            let sink = ledger(game, dir.path());
            assert!(game.run_command("item replace entity guest12 hotbar.0 with diamond 64"));
            save(game);
            assert!(game.lan_open_container(12, CHESTS[0]));
            shift_click(game, Fuzz::window_slot(game, 12, 0));
            assert_eq!(diamonds(game), 64);
            panic_in_a_turn_then_crash(game);
            assert_eq!(
                diamonds(game),
                64,
                "the deposit is in the chest and in the file"
            );
            assert_quiet(game, &sink);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_crash_in_a_players_turn_neither_duplicates_nor_loses_what_they_withdrew() {
    let dir = tempfile::tempdir().unwrap();
    horizon_client::random_source::repeat_seeds(1, || {
        with_guests(|game| {
            world(game);
            let sink = ledger(game, dir.path());
            let (x, y, z) = CHESTS[0];
            let fill = format!("item replace block {x} {y} {z} container.0 with diamond 64");
            assert!(game.run_command(&fill));
            save(game);
            assert!(game.lan_open_container(12, CHESTS[0]));
            shift_click(game, 0);
            assert_eq!(diamonds(game), 64);
            panic_in_a_turn_then_crash(game);
            assert_eq!(diamonds(game), 64, "the withdrawal is in neither save");
            assert_quiet(game, &sink);
        });
    });
}
