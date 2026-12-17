//! Crash teardown through the server's real stop (`run_server_lifecycle`), with the panic in the
//! tick or in a player's turn, as a crash has it. Every player is saved before the world, from the
//! same moment, and no player after it: what a player moved between their inventory and the world
//! is in exactly one save. Each test checks that its clicks took effect, then counts the diamonds
//! on disk after the stop: in guest 12's file, in the chest and in the chunk's item entities.
use super::*;
use crate::game::dedicated::TEST_CRASH_FIXTURE;
use crate::game::execution_role::ExecutionRole;
use crate::game::native_guest_turn_tests::with_guests;
use horizon_core::nbt::Tag;
use mod_api::{Hooks, ModEntry, ServerHost};
use mod_platform::testing::with_mods;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const CHEST: (i32, i32, i32) = (4, 64, 5);
const GUEST: u32 = 12;

fn is_diamond(stack: &ItemStack) -> bool {
    &*stack.item == "minecraft:diamond"
}

/// The diamonds a saved compound holds, at any depth.
fn diamonds_in(tag: &Tag) -> u32 {
    let id = |tag: &Tag| match tag.get("id") {
        Some(Tag::String(id)) => id.to_string_lossy(),
        _ => String::new(),
    };
    match (tag, tag.get("count")) {
        (Tag::Compound(_), Some(Tag::Int(n))) if id(tag) == "minecraft:diamond" => *n as u32,
        (Tag::Compound(c), _) => c.values().map(diamonds_in).sum(),
        (Tag::List(list), _) => list.iter().map(diamonds_in).sum(),
        _ => 0,
    }
}

/// The diamonds on disk: in guest 12's file, in the chest (the chunk's save) and in the chunk's
/// saved item entities, read through a storage opened afresh, which has no pending writes.
fn on_disk(game: &Game<'_>) -> (u32, u32, u32) {
    let file = horizon_client::lan::playerdata::path(&game.world_root, u128::from(GUEST));
    let player = horizon_client::save::read_dat(&file).map_or(0, |tag| diamonds_in(&tag));
    let save = horizon_client::save::SaveDir::new(game.save.root.clone(), game.save.shape);
    let chunk = save
        .raw_chunk(0, 0)
        .map_or(0, |chunk| diamonds_in(&chunk.tag));
    let thrown = save.load_entities(0, 0).iter().map(diamonds_in).sum();
    (player, chunk, thrown)
}

/// The diamonds guest 12 has, in the inventory and on the cursor, and those in the chest.
fn live(game: &Game<'_>) -> (u32, u32) {
    let guest = game.lan.as_ref().unwrap().hub.guest(GUEST).unwrap();
    let held = (guest.inventory.iter().flatten())
        .chain(guest.carried.as_ref())
        .filter(|stack| is_diamond(stack))
        .map(|stack| stack.count)
        .sum();
    let chest = game
        .world
        .block_entities
        .get(&CHEST)
        .map(|entity| entity.contents());
    let chest = chest.into_iter().flatten().filter(is_diamond);
    (held, chest.map(|stack| stack.count).sum())
}

/// A dedicated server's world with a chest, its storage owned, so its stop saves.
fn world(game: &mut Game<'_>) {
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(horizon_core::position::BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command("fill 0 63 0 15 63 15 stone"));
    let (x, y, z) = CHEST;
    assert!(game.run_command(&format!("setblock {x} {y} {z} chest")));
    game.world_root = game.save.root.clone();
    game.options.execution_role = ExecutionRole::DedicatedServer;
    game.session_lock = Some(horizon_client::save::SessionLock::acquire(&game.world_root).unwrap());
    game.world_adopted = true;
}

fn fill_chest(game: &mut Game<'_>) {
    let (x, y, z) = CHEST;
    let fill = format!("item replace block {x} {y} {z} container.0 with diamond 64");
    assert!(game.run_command(&fill));
}

/// The server's run ends in `crash`, which panics, and its real stop follows. Returns the run's
/// error.
fn crash(game: &mut Game<'_>, crash: impl FnOnce(&mut Game<'_>)) -> String {
    let result = game.run_server_lifecycle(true, |game, began| {
        *began = true;
        crash(game);
        Ok(())
    });
    assert!(game.lan.is_none(), "the stop sent the players away");
    assert!(!game.world_adopted, "the stop finished");
    result.unwrap_err().to_string()
}

fn panic_in_a_turn(game: &mut Game<'_>) {
    game.as_guest(GUEST, |_| panic!("a bug in guest 12's turn"));
}

/// Guest 12's left click on `slot` of the open chest: a pickup, or with `input` 1 a
/// shift-click, which moves a stack between the chest and the inventory.
fn click(game: &mut Game<'_>, slot: i16, input: i32) {
    click_as(game, GUEST, slot, input);
}

fn click_as(game: &mut Game<'_>, conn: u32, slot: i16, input: i32) {
    let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
    let menu = guest.menu.as_ref().expect("the chest is open");
    let click = play::ContainerClick {
        container: menu.window,
        state: menu.state,
        slot,
        button: 0,
        input,
        changed: vec![],
        carried: None,
    };
    game.lan_guest_packet(conn, play::Serverbound::ContainerClick(click));
}

/// The open chest's window slot for guest 12's first hotbar slot.
fn hotbar_slot(game: &Game<'_>) -> i16 {
    let guest = game.lan.as_ref().unwrap().hub.guest(GUEST).unwrap();
    (guest.menu.as_ref().expect("the chest is open").size + 27) as i16
}

/// Guest 12, with a full inventory, holds the chest's diamonds on the cursor.
fn full_inventory_with_a_stack_on_the_cursor(game: &mut Game<'_>) {
    fill_chest(game);
    for slot in 0..36 {
        let dirt = format!("item replace entity guest12 container.{slot} with dirt 64");
        assert!(game.run_command(&dirt));
    }
    game.save_game().unwrap();
    assert!(game.lan_open_container(GUEST, CHEST));
    click(game, 0, 0);
    assert_eq!(live(game), (64, 0), "the stack is on the cursor");
}

/// The panic is in the turn that threw the stack, after the throw.
#[test]
#[ignore = "daily"]
fn a_crash_in_the_turn_that_threw_a_stack_keeps_one_copy() {
    with_guests(|game| {
        world(game);
        assert!(game.run_command("item replace entity guest12 hotbar.0 with diamond 64"));
        game.save_game().unwrap();
        assert_eq!(on_disk(game), (64, 0, 0));
        crash(game, |game| {
            game.as_guest(GUEST, |game| {
                assert!(!game.drop_held(true));
                assert!(
                    game.inventory[game.selected].is_none(),
                    "the stack is thrown"
                );
                panic!("a bug after the throw");
            });
        });
        assert_eq!(on_disk(game), (0, 0, 64));
    });
}

/// Leaving, a guest with a full inventory throws out what is on the cursor of an open chest,
/// before the world's save.
#[test]
#[ignore = "daily"]
fn a_crash_keeps_what_a_full_inventory_throws_off_the_cursor() {
    with_guests(|game| {
        world(game);
        full_inventory_with_a_stack_on_the_cursor(game);
        crash(game, |_| panic!("a bug in the tick"));
        assert_eq!(on_disk(game), (0, 0, 64));
    });
}

/// A stop with the inventory still open returns the item in its 2x2 crafting grid to the
/// inventory before saving the player (#25016). The grid is not in the player file.
#[test]
#[ignore = "daily"]
fn a_stop_saves_a_crafting_grid_item_in_the_inventory() {
    with_guests(|game| {
        world(game);
        game.options.execution_role = ExecutionRole::IntegratedServer;
        game.save_game().unwrap();
        assert_eq!(
            on_disk(game),
            (0, 0, 0),
            "the previous save is diamond-free"
        );
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(GUEST, |guest| {
                guest.inventory.fill(None);
                guest.craft_grid[0] = Some(ItemStack::new("minecraft:diamond", 1));
            })
            .expect("guest 12 remains connected");
        assert_eq!(live(game), (0, 0), "the diamond is in the open 2x2 grid");
        let result = game.run_server_lifecycle(false, |_, began| {
            *began = true;
            Ok(())
        });
        result.unwrap();
        assert_eq!(
            on_disk(game),
            (1, 0, 0),
            "the grid item is saved in the inventory"
        );
    });
}

/// The stop panics too, in guest 12's turn as it closes their chest: the players are still
/// saved before the world, so the stack thrown off the cursor is in the world's save.
#[test]
#[ignore = "daily"]
fn a_second_panic_in_the_stop_still_saves_the_players_before_the_world() {
    with_guests(|game| {
        world(game);
        full_inventory_with_a_stack_on_the_cursor(game);
        TEST_CRASH_FIXTURE.with(|fixture| fixture.set(Some(("guest", 2))));
        let error = crash(game, |game| {
            game.as_guest(GUEST, |_| ());
        });
        let left = TEST_CRASH_FIXTURE.with(|fixture| fixture.replace(None));
        assert_eq!(left, Some(("guest", 0)), "the stop panicked too");
        assert_eq!(error, "the server thread panicked: crash fixture at guest");
        assert_eq!(on_disk(game), (0, 0, 64));
    });
}

/// The stop panics in a player's turn as it closes their chest, and the stop's fallback again: the
/// other players still leave and are saved before the world, here guest 13 with a full inventory
/// and a stack on the cursor.
#[test]
#[ignore = "daily"]
fn a_panic_for_one_leaving_player_still_saves_the_others_before_the_world() {
    with_guests(|game| {
        world(game);
        fill_chest(game);
        for slot in 0..36 {
            let dirt = format!("item replace entity guest13 container.{slot} with dirt 64");
            assert!(game.run_command(&dirt));
        }
        game.save_game().unwrap();
        assert!(game.lan_open_container(GUEST, CHEST));
        assert!(game.lan_open_container(13, CHEST));
        click_as(game, 13, 0, 0);
        let carried = &game.lan.as_ref().unwrap().hub.guest(13).unwrap().carried;
        assert_eq!(carried.as_ref().map(|stack| stack.count), Some(64));
        TEST_CRASH_FIXTURE.with(|fixture| fixture.set(Some(("guest", 3))));
        crash(game, |game| {
            game.as_guest(GUEST, |_| ());
        });
        let left = TEST_CRASH_FIXTURE.with(|fixture| fixture.replace(None));
        assert_eq!(
            left,
            Some(("guest", 0)),
            "the stop and its fallback panicked too"
        );
        assert_eq!(
            on_disk(game).2,
            64,
            "guest 13's stack is in the world's save"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_crash_in_a_players_turn_neither_duplicates_nor_loses_what_they_deposited() {
    with_guests(|game| {
        world(game);
        assert!(game.run_command("item replace entity guest12 hotbar.0 with diamond 64"));
        game.save_game().unwrap();
        assert!(game.lan_open_container(GUEST, CHEST));
        let slot = hotbar_slot(game);
        click(game, slot, 1);
        assert_eq!(live(game), (0, 64), "the deposit");
        crash(game, panic_in_a_turn);
        assert_eq!(on_disk(game), (0, 64, 0));
    });
}

#[test]
#[ignore = "daily"]
fn a_crash_in_a_players_turn_neither_duplicates_nor_loses_what_they_withdrew() {
    with_guests(|game| {
        world(game);
        fill_chest(game);
        game.save_game().unwrap();
        assert!(game.lan_open_container(GUEST, CHEST));
        click(game, 0, 1);
        assert_eq!(live(game), (64, 0), "the withdrawal");
        crash(game, panic_in_a_turn);
        assert_eq!(on_disk(game), (64, 0, 0));
    });
}

/// A native command that panics.
struct Boom;

#[mod_api::__subscriptions]
impl Hooks for Boom {
    fn register_commands(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        event.commands.push(mod_api::Command::new("boom"));
    }

    fn run_mod_command(
        &self,
        _: &mut dyn ServerHost,
        _: &mut mod_api::RunModCommandEvent<'_>,
    ) -> mod_api::Flow {
        panic!("a bug in a mod's command");
    }
}

/// A panic in a guest's command, a turn opened without `as_guest`, still puts the swap back:
/// the guest is saved with the world.
#[test]
#[ignore = "daily"]
fn a_panic_in_a_players_command_puts_their_record_back() {
    let boom = vec![ModEntry::new("boom", Box::new(Boom))];
    with_mods(boom.into(), || {
        with_guests(|game| {
            world(game);
            game.register_native_commands();
            game.save_game().unwrap();
            assert!(game.run_command("item replace entity guest12 hotbar.0 with diamond 64"));
            let command = GuestCommand {
                conn: GUEST,
                command: "boom".into(),
                permission: 4,
                integrated: false,
                quiet: false,
            };
            let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                game.run_guest_command_told(command)
            }));
            assert!(panic.is_err(), "the command panicked");
            assert!(game.lan_guest_swaps.is_empty(), "the swap is back");
            assert_eq!(live(game), (64, 0));
            crash(game, |_| panic!("a bug in the tick"));
            assert_eq!(on_disk(game), (64, 0, 0));
        });
    });
}

/// A panic while the network tick has the hub out of the game puts it back: the players are
/// saved with the world.
#[test]
#[ignore = "daily"]
fn a_crash_while_the_hub_reads_the_connections_still_saves_the_players() {
    with_guests(|game| {
        world(game);
        game.save_game().unwrap();
        assert!(game.run_command("item replace entity guest12 hotbar.0 with diamond 64"));
        TEST_CRASH_FIXTURE.with(|fixture| fixture.set(Some(("hub", 1))));
        crash(game, |game| game.tick_lan_packets());
        let left = TEST_CRASH_FIXTURE.with(|fixture| fixture.replace(None));
        assert_eq!(left, Some(("hub", 0)), "the network tick panicked");
        assert_eq!(on_disk(game), (64, 0, 0));
    });
}

/// The limit (`keep_interrupted_players`): a hub lost to a panic leaves every player their last
/// saved file, while the world is saved newer.
#[test]
#[ignore = "daily"]
fn a_crash_that_loses_the_hub_keeps_the_players_last_files() {
    with_guests(|game| {
        world(game);
        assert!(game.run_command("item replace entity guest12 hotbar.0 with diamond 64"));
        game.save_game().unwrap();
        // The diamonds go into the chest after the player's last save.
        assert!(game.run_command("item replace entity guest12 hotbar.0 with air"));
        fill_chest(game);
        crash(game, |game| {
            let _lost = game.lan.take();
            panic!("a bug with the hub out of the game");
        });
        assert_eq!(
            on_disk(game),
            (64, 64, 0),
            "the file as last saved, the chest newer"
        );
    });
}

/// Where a row's stop fails.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fault {
    None,
    /// The turn closing guest 12's open chest panics as it ends, before their state is back in
    /// their record.
    CloseTurn,
    /// Guest 12's save callback enters guest 13's turn, which panics as it ends.
    SwapBack,
    /// Guest 12's save callback panics.
    SaveCallback,
    /// The player's file cannot be written the first time, and can the second. The player threw
    /// an ender pearl, which the retry still writes.
    WriteOnce(u32),
    /// The player's file can never be written.
    WriteAlways(u32),
    /// Guest 12's file cannot be written until the levels close, after the stop tried it twice;
    /// guest 13's save callback panics, so the stop's fallback runs after that.
    WriteUntilClose,
    /// The integrated owner has no file, only the legacy `Data.Player` of an older world's
    /// level.dat, and their file can never be written.
    LegacyOwner,
    /// Guest 12's leaving listener, in their turn, enters guest 13's turn, which panics as it
    /// ends: the stop unwinds with both records displaced, guest 13's left open and guest 12's
    /// holding guest 13's state.
    LeavingSwapBack,
    /// `LeavingSwapBack` in the integrated tick loop's own crash stop, after its first tick
    /// panicked.
    CrashLeavingSwapBack,
    /// Guest 12's leaving listener panics, and as the stop's panic handler closes the levels, a
    /// level's unload listener enters guest 13's turn, which panics as it ends.
    CloseFailedSwapBack,
    /// Guest 12 threw an ender pearl, and their save in the stop panics just after the stop took
    /// it out of the world: the stop's fallback saves them, pearl included.
    PearlsThenPanic,
}

/// One stop of a server with guests 12 and 13 (on an integrated one, 12 owns the world).
struct Row {
    dedicated: bool,
    fault: Fault,
    /// Whether the stop wrote guest 12's and 13's files.
    written: [bool; 2],
    result: Result<(), &'static str>,
}

const PANICKED_AT_LEAVE: &str = "the server shutdown panicked: crash fixture at leave";
const NOT_SAVED: &str = "player files not saved: 1";

const ROWS: [Row; 15] = [
    Row {
        dedicated: true,
        fault: Fault::None,
        written: [true, true],
        result: Ok(()),
    },
    Row {
        dedicated: false,
        fault: Fault::None,
        written: [true, true],
        result: Ok(()),
    },
    Row {
        dedicated: true,
        fault: Fault::CloseTurn,
        written: [false, true],
        result: Err(PANICKED_AT_LEAVE),
    },
    Row {
        dedicated: false,
        fault: Fault::CloseTurn,
        written: [false, true],
        result: Err(PANICKED_AT_LEAVE),
    },
    Row {
        dedicated: true,
        fault: Fault::SwapBack,
        written: [true, false],
        result: Err(PANICKED_AT_LEAVE),
    },
    Row {
        dedicated: true,
        fault: Fault::WriteOnce(12),
        written: [true, true],
        result: Ok(()),
    },
    Row {
        dedicated: true,
        fault: Fault::WriteAlways(13),
        written: [true, false],
        result: Err(NOT_SAVED),
    },
    Row {
        dedicated: false,
        fault: Fault::WriteAlways(12),
        written: [false, true],
        result: Err(NOT_SAVED),
    },
    Row {
        dedicated: true,
        fault: Fault::WriteUntilClose,
        written: [false, true],
        result: Err("the server shutdown panicked: a bug in guest 13's save callback"),
    },
    Row {
        dedicated: false,
        fault: Fault::LegacyOwner,
        written: [false, true],
        result: Err(NOT_SAVED),
    },
    Row {
        dedicated: true,
        fault: Fault::LeavingSwapBack,
        written: [false, false],
        result: Err(PANICKED_AT_LEAVE),
    },
    Row {
        dedicated: true,
        fault: Fault::CloseFailedSwapBack,
        written: [true, false],
        result: Err("the server shutdown panicked: a bug in guest 12's leaving listener"),
    },
    Row {
        dedicated: false,
        fault: Fault::CrashLeavingSwapBack,
        written: [false, false],
        result: Err("the server thread panicked: integrated tick fixture"),
    },
    Row {
        dedicated: false,
        fault: Fault::SaveCallback,
        written: [true, true],
        result: Err("the server shutdown panicked: a bug in guest 12's save callback"),
    },
    Row {
        dedicated: true,
        fault: Fault::PearlsThenPanic,
        written: [true, true],
        result: Err("the server shutdown panicked: crash fixture at pearls_taken"),
    },
];

/// The row's fault, and the stop's saves in order: `level` for a level's, `player N` for the
/// callback of player N's file, `closed` for a level closing and `13 is found` if guest 13
/// could be acted on then.
struct Faults {
    fault: Fault,
    events: Arc<Mutex<Vec<String>>>,
    /// What keeps a file from being written (`blocked`), removed in guest 13's save callback, or
    /// with `WriteUntilClose` as the levels close.
    unblock: Arc<Mutex<Option<PathBuf>>>,
}

#[mod_api::__subscriptions]
impl Hooks for Faults {
    fn level_save(&self, _: &mut dyn ServerHost, _: &mut mod_api::LevelSaveEvent<'_>) {
        self.events.lock().unwrap().push("level".into());
    }

    /// The step just before the players' menus close: the next turn to end, the close of guest
    /// 12's chest, panics.
    fn player_stat_award(
        &self,
        _: &mut dyn ServerHost,
        event: &mut mod_api::PlayerStatAwardEvent<'_>,
    ) -> mod_api::Flow {
        if self.fault == Fault::CloseTurn && *event.stat == "minecraft:leave_game" {
            TEST_CRASH_FIXTURE.with(|fixture| {
                if fixture.get().is_none() {
                    fixture.set(Some(("leave", 1)));
                }
            });
        }
        mod_api::Flow::Continue
    }

    fn player_leaving(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLeavingEvent<'_>,
    ) {
        let leaving = matches!(
            self.fault,
            Fault::LeavingSwapBack | Fault::CrashLeavingSwapBack
        );
        if leaving && event.player == 12 {
            TEST_CRASH_FIXTURE.with(|fixture| fixture.set(Some(("leave", 1))));
            swing_guest_13(host);
        }
        if self.fault == Fault::CloseFailedSwapBack && event.player == 12 {
            panic!("a bug in guest 12's leaving listener");
        }
    }

    fn level_unload(&self, host: &mut dyn ServerHost, _: &mut mod_api::LevelUnloadEvent<'_>) {
        let mut events = self.events.lock().unwrap();
        events.push("closed".into());
        if host.player(13).is_some() {
            events.push("13 is found".into());
        }
        drop(events);
        if self.fault == Fault::CloseFailedSwapBack
            && TEST_CRASH_FIXTURE.with(|fixture| fixture.get().is_none())
        {
            TEST_CRASH_FIXTURE.with(|fixture| fixture.set(Some(("leave", 1))));
            swing_guest_13(host);
        }
        if self.fault == Fault::WriteUntilClose
            && let Some(blocked) = self.unblock.lock().unwrap().take()
        {
            std::fs::remove_dir(blocked).unwrap();
        }
    }

    fn player_save_to_file(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerSaveToFileEvent<'_>,
    ) {
        let player = event.player;
        self.events.lock().unwrap().push(format!("player {player}"));
        match self.fault {
            Fault::SwapBack if player == 12 => {
                TEST_CRASH_FIXTURE.with(|fixture| fixture.set(Some(("leave", 1))));
                swing_guest_13(host);
            }
            Fault::SaveCallback if player == 12 => panic!("a bug in guest 12's save callback"),
            Fault::WriteUntilClose if player == 13 => panic!("a bug in guest 13's save callback"),
            _ if player == 13 => {
                if let Some(blocked) = self.unblock.lock().unwrap().take() {
                    std::fs::remove_dir(blocked).unwrap();
                }
            }
            _ => {}
        }
    }
}

/// Guest 13 swings their arm, in their own turn.
fn swing_guest_13(host: &mut dyn ServerHost) {
    let other = host.player(13).expect("guest 13").entity();
    let other = host.living(other).expect("guest 13 lives");
    other.swing(host, mod_api::Hand::Main, false);
}

/// The diamonds in `conn`'s file and in the one before it (`.dat_old`).
fn generations(world: &std::path::Path, conn: u32) -> (u32, u32) {
    let file = horizon_client::lan::playerdata::path(world, u128::from(conn));
    let read = |file: &std::path::Path| {
        horizon_client::save::read_dat(file).map_or(0, |tag| diamonds_in(&tag))
    };
    (read(&file), read(&file.with_extension("dat_old")))
}

/// An ender pearl in flight, thrown by player `conn`.
fn pearl_of(conn: u32) -> Tag {
    let [a, b, c, d] = horizon_client::lan::playerdata::uuid_ints(u128::from(conn));
    horizon_core::nbt::parse_snbt(&format!(
        "{{id:\"minecraft:ender_pearl\",Pos:[4.5d,70d,5.5d],Motion:[0d,0d,0d],         UUID:[I;7,7,7,{conn}],Owner:[I;{a},{b},{c},{d}]}}"
    ))
    .unwrap()
    .0
}

/// How many ender pearls player `conn` threw are in their file, and how many in the world.
fn pearls(game: &Game<'_>, conn: u32) -> (usize, usize) {
    let owner = horizon_client::lan::playerdata::uuid_ints(u128::from(conn));
    let file = horizon_client::lan::playerdata::path(&game.world_root, u128::from(conn));
    let filed =
        horizon_client::save::read_dat(&file).map_or(0, |tag| match tag.get("ender_pearls") {
            Some(Tag::List(pearls)) => pearls.len(),
            _ => 0,
        });
    let live = (game.creatures.projectiles.iter())
        .filter(|p| {
            matches!(
                p.kind,
                horizon_client::projectiles::ProjectileKind::EnderPearl
            ) && p.owner_uuid == Some(owner)
        })
        .count();
    (filed, live)
}

/// A directory where the writer puts `conn`'s file before renaming it into place: the write
/// fails.
fn blocked(world: &std::path::Path, conn: u32) -> PathBuf {
    let file = horizon_client::lan::playerdata::path(world, u128::from(conn));
    let blocked = PathBuf::from(format!("{}_new", file.display()));
    std::fs::create_dir_all(&blocked).unwrap();
    blocked
}

/// Runs `row`'s stop. Each player has three generations of diamonds: 1 (12) or 11 (13) in their
/// `.dat_old`, one more in their file and two more in their record. A file the stop did not
/// write still holds the first two, one it wrote once holds the last two; anything else, such
/// as a displaced record written or a file written twice, fails the row. Returns the failures.
fn run_row(row: &Row) -> Vec<String> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let unblock = Arc::new(Mutex::new(None));
    let probe = Faults {
        fault: row.fault,
        events: events.clone(),
        unblock: unblock.clone(),
    };
    let mut failures = Vec::new();
    with_mods(
        vec![ModEntry::new("faults", Box::new(probe))].into(),
        || {
            with_guests(|game| {
                world(game);
                if !row.dedicated {
                    game.options.execution_role = ExecutionRole::IntegratedServer;
                    let owner = crate::game::lan::Owner {
                        uuid: u128::from(GUEST),
                        saved: None,
                    };
                    game.lan.as_mut().unwrap().owner = Some(owner);
                }
                let root = game.world_root.clone();
                for (conn, first) in [(GUEST, 1), (13, 11)] {
                    for n in first..first + 3 {
                        let give =
                            format!("item replace entity guest{conn} hotbar.0 with diamond {n}");
                        assert!(game.run_command(&give));
                        let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                        if row.fault == Fault::LegacyOwner && conn == GUEST {
                            // An older world: the owner's only record is level.dat's.
                            if n == first {
                                let player = horizon_client::lan::playerdata::player_tag(guest);
                                let data = Tag::compound([("Player", player)]);
                                let level = Tag::compound([("Data", data)]);
                                let file = root.join("level.dat");
                                horizon_client::save::write_dat(&file, level).unwrap();
                            }
                        } else if n < first + 2 {
                            assert!(horizon_client::lan::playerdata::save(guest, &root));
                        }
                    }
                }
                match row.fault {
                    Fault::CloseTurn => assert!(game.lan_open_container(GUEST, CHEST)),
                    Fault::WriteOnce(conn) => *unblock.lock().unwrap() = Some(blocked(&root, conn)),
                    Fault::WriteAlways(conn) => drop(blocked(&root, conn)),
                    Fault::WriteUntilClose => {
                        *unblock.lock().unwrap() = Some(blocked(&root, GUEST));
                    }
                    Fault::LegacyOwner => drop(blocked(&root, GUEST)),
                    _ => {}
                }
                let pearl_owner = match row.fault {
                    Fault::WriteOnce(conn) => Some(conn),
                    Fault::PearlsThenPanic => Some(GUEST),
                    _ => None,
                };
                if let Some(conn) = pearl_owner {
                    game.load_throwable(pearl_of(conn), Some([7, 7, 7, conn as i32]), None);
                    assert_eq!(pearls(game, conn), (0, 1), "the pearl is in flight");
                }
                if matches!(
                    row.fault,
                    Fault::WriteUntilClose | Fault::LeavingSwapBack | Fault::CloseFailedSwapBack
                ) {
                    game.native_level_opened(crate::game::Dim::Overworld);
                }
                let armed = (row.fault == Fault::PearlsThenPanic).then_some(("pearls_taken", 1));
                TEST_CRASH_FIXTURE.with(|fixture| fixture.set(armed));
                let result = if row.fault == Fault::CrashLeavingSwapBack {
                    crate::game::integrated::tests::run_a_failing_integrated_tick(game)
                } else {
                    game.run_server_lifecycle(row.dedicated, |_, began| {
                        *began = true;
                        Ok(())
                    })
                };
                let result = result.map_err(|error| error.to_string());
                let same = match (&result, row.result) {
                    (Ok(()), Ok(())) => true,
                    (Err(error), Err(want)) => error == want,
                    _ => false,
                };
                if !same {
                    failures.push(format!("the stop's result: {result:?}"));
                }
                if matches!(
                    row.fault,
                    Fault::CloseTurn
                        | Fault::SwapBack
                        | Fault::LeavingSwapBack
                        | Fault::CrashLeavingSwapBack
                        | Fault::CloseFailedSwapBack
                ) {
                    let left = TEST_CRASH_FIXTURE.with(|fixture| fixture.replace(None));
                    if left != Some(("leave", 0)) {
                        failures.push(format!("the turn did not panic: {left:?}"));
                    }
                }
                if let Some(conn) = pearl_owner {
                    // Taken out of the world into the file once, however often the stop tried.
                    let found = pearls(game, conn);
                    if found != (1, 0) {
                        failures.push(format!("guest {conn}'s pearl (file, world): {found:?}"));
                    }
                }
                let events = events.lock().unwrap().clone();
                if row.fault == Fault::LeavingSwapBack {
                    if !events.iter().any(|e| e == "closed") {
                        failures.push("no level closed".into());
                    }
                    if events.iter().any(|e| e == "13 is found") {
                        failures.push("guest 13 was found as the levels closed".into());
                    }
                }
                if row.fault == Fault::LegacyOwner {
                    let level = horizon_client::save::Level::read(&root);
                    let legacy = level.and_then(|level| level.player_extra);
                    if legacy.as_ref().map_or(0, diamonds_in) != 1 {
                        failures.push(format!("the owner's legacy record: {legacy:?}"));
                    }
                }
                let levels = events.iter().position(|e| e == "level");
                match levels {
                    None => failures.push("the world was not saved".into()),
                    Some(at) if events[at..].iter().any(|e| e.starts_with("player")) => {
                        failures.push(format!("a player's file after the world's: {events:?}"));
                    }
                    Some(_) => {}
                }
                for ((conn, first), written) in [(GUEST, 1), (13, 11)].into_iter().zip(row.written)
                {
                    let want = if written {
                        (first + 2, first + 1)
                    } else if row.fault == Fault::LegacyOwner && conn == GUEST {
                        (0, 0)
                    } else {
                        (first + 1, first)
                    };
                    let files = generations(&root, conn);
                    if files != want {
                        failures.push(format!("guest {conn}'s files: {files:?}, not {want:?}"));
                    }
                    let heard = events.iter().filter(|e| **e == format!("player {conn}"));
                    if heard.count() != usize::from(written) {
                        failures.push(format!("guest {conn}'s save callbacks: {events:?}"));
                    }
                }
            });
        },
    );
    failures
}

/// Every failure point of a stop's player phase: a player's file is either their last one or the
/// stop's, written once, never one from a displaced record; their save callback is heard once
/// for each file written; the stop fails when a player is not saved, and saves the world all the
/// same, and tries a failed write once more at most. On an integrated server the owner's
/// `.dat_old` is their file from before the stop, and an older world's legacy record of the
/// owner stays until their file is written. A stop that unwinds settles the players before any
/// listener runs.
#[test]
#[ignore = "daily"]
fn a_stops_player_phase_writes_each_file_once_and_never_a_displaced_one() {
    let mut failures = Vec::new();
    for row in &ROWS {
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_row(row)));
        let row_failures = run.unwrap_or_else(|payload| {
            vec![crate::game::dedicated::panic_message(payload.as_ref())]
        });
        for failure in row_failures {
            failures.push(format!(
                "{:?}, dedicated {}: {failure}",
                row.fault, row.dedicated
            ));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Deletes guest 12's file in `world_saved`, once `file` names it: any later player save writes
/// it again.
struct DeleteOnWorldSaved {
    file: Arc<Mutex<Option<PathBuf>>>,
    existed: Arc<AtomicBool>,
}

#[mod_api::__subscriptions]
impl Hooks for DeleteOnWorldSaved {
    fn world_saved(&self, _: &mut dyn ServerHost, _: &mut mod_api::WorldSavedEvent) {
        if let Some(file) = self.file.lock().unwrap().as_ref() {
            self.existed.store(file.exists(), Ordering::Relaxed);
            std::fs::remove_file(file).unwrap();
        }
    }
}

/// A stop saves the players before the world and none after it: `world_saved` runs after the
/// last player save, on a dedicated and an integrated server.
#[test]
#[ignore = "daily"]
fn a_stop_saves_no_player_after_the_world() {
    for dedicated in [true, false] {
        let file = Arc::new(Mutex::new(None));
        let existed = Arc::new(AtomicBool::new(false));
        let probe = DeleteOnWorldSaved {
            file: file.clone(),
            existed: existed.clone(),
        };
        with_mods(vec![ModEntry::new("probe", Box::new(probe))].into(), || {
            with_guests(|game| {
                world(game);
                if !dedicated {
                    game.options.execution_role = ExecutionRole::IntegratedServer;
                }
                let path = horizon_client::lan::playerdata::path(&game.world_root, 12);
                *file.lock().unwrap() = Some(path.clone());
                let result = game.run_server_lifecycle(dedicated, |_, began| {
                    *began = true;
                    Ok(())
                });
                result.unwrap();
                assert!(
                    existed.load(Ordering::Relaxed),
                    "{dedicated}: saved before the world"
                );
                assert!(!path.exists(), "{dedicated}: saved again after the world");
            });
        });
    }
}
