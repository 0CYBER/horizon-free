//! `/item` on the cursor, the inventory's 2x2 grid and a mob's own inventory: `Player.getSlot`,
//! `AbstractVillager.getSlot`, `Piglin.getSlot` and `Pillager.getSlot`.
use super::*;
use crate::game::{
    game_tests::tests::server_game, lan_actions::GuestCommand, native_guest_turn_tests::with_guests,
};

fn count(stack: Option<&ItemStack>, item: &str) -> u32 {
    stack
        .filter(|s| s.item.strip_prefix("minecraft:") == Some(item))
        .map_or(0, |s| s.count)
}

/// `mob.inventory.N` below the size of the mob's `SimpleContainer`; emptying one slot moves no other,
/// and the saved list has only the stacks.
#[test]
#[ignore = "daily"]
fn a_mobs_inventory_slots_keep_their_places() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command("forceload add 0 0 15 15"));
    // Peaceful refuses the pillager and the zombie.
    game.ui.difficulty = 2;
    for (kind, size) in [
        ("villager", 8),
        ("wandering_trader", 8),
        ("piglin", 8),
        ("pillager", 5),
        ("zombie", 0),
    ] {
        let target = format!("@e[type={kind},limit=1]");
        let summon = format!("summon {kind} 4.5 200 4.5 {{NoAI:1b}}");
        assert!(game.run_command(&summon), "{kind}");
        for slot in 0..8 {
            let put = format!(
                "item replace entity {target} mob.inventory.{slot} with stone {}",
                slot + 1
            );
            assert_eq!(game.run_command(&put), slot < size, "{kind} {slot}");
        }
        if size == 0 {
            continue;
        }
        let empty = format!("item replace entity {target} mob.inventory.1 with air");
        assert!(game.run_command(&empty), "{kind}");
        let id = game.mobs.last().unwrap().id;
        for slot in 0..size {
            let stack = game.slot_get(&Slot::MobInventory(id, slot));
            let expected = if slot == 1 { 0 } else { slot as u32 + 1 };
            assert_eq!(count(stack.as_ref(), "stone"), expected, "{kind} {slot}");
        }
        for (index, there) in [(size - 2, true), (size - 1, false)] {
            let saved = format!("execute if data entity {target} Inventory[{index}]");
            assert_eq!(game.run_command(&saved), there, "{kind} saved {index}");
        }
    }
}

/// The world's own player: a crafting table's 3x3 is another menu's grid, and closing it leaves what
/// the inventory's 2x2 holds.
#[test]
#[ignore = "daily"]
fn the_2x2_waits_behind_an_open_crafting_table() {
    with_guests(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        // The player the commands run as: `@s` is them.
        let feet = horizon_core::geometry::Vec3::new(4.5, 200.0, 4.5);
        game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, feet).unwrap());
        let run = |game: &mut Game<'_>, command: &str| {
            assert!(game.run_command(command), "{command}");
        };
        run(game, "item replace entity @s player.cursor with diamond 3");
        assert_eq!(count(game.carried.as_ref(), "diamond"), 3);
        run(
            game,
            "item replace entity @s player.crafting.3 with gold_ingot 2",
        );
        assert_eq!(count(game.craft_grid[3].as_ref(), "gold_ingot"), 2);
        // `getSlot` gets a number: the names that share one reach the same slot.
        run(game, "execute if items entity @s horse.chest diamond");
        run(game, "execute if items entity @s horse.3 gold_ingot");

        game.use_table_grid([1, 64, 1]);
        assert!(game.craft_grid.iter().all(Option::is_none));
        game.craft_grid[0] = Some(ItemStack::new("minecraft:stone", 1));
        assert!(!game.run_command("execute if items entity @s player.crafting.* stone"));
        run(
            game,
            "execute if items entity @s player.crafting.3 gold_ingot",
        );
        run(game, "item replace entity @s player.crafting.0 with stick");
        assert_eq!(count(game.craft_grid[0].as_ref(), "stone"), 1);
        run(game, "clear @s gold_ingot");

        game.close_container();
        assert_eq!(count(game.craft_grid[0].as_ref(), "stick"), 1);
        assert!(game.craft_grid[1..].iter().all(Option::is_none));
        for (item, there) in [
            ("diamond", 3),
            ("stone", 1),
            ("stick", 0),
            ("gold_ingot", 0),
        ] {
            let held: u32 = (game.inventory.iter())
                .map(|slot| count(slot.as_ref(), item))
                .sum();
            assert_eq!(held, there, "{item}");
        }
        // The inventory itself closes, as it does when the world is left.
        game.close_container();
        assert!(game.craft_grid.iter().all(Option::is_none));
        run(game, "execute if items entity @s container.* stick");
    });
}

/// A mount's menu keeps the cursor and closes an open crafting table (`ServerPlayer.openHorseInventory`):
/// no stack is lost.
#[test]
#[ignore = "daily"]
fn a_mounts_menu_loses_neither_the_cursor_nor_a_grid() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    game.set_allow_commands(true);
    let feet = horizon_core::geometry::Vec3::new(4.5, 64.0, 4.5);
    game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, feet).unwrap());
    let kind = game
        .res
        .mob_types()
        .get("minecraft:donkey")
        .unwrap()
        .clone();
    let mut donkey = horizon_client::mobs::Mob::new(40, kind, feet, 0.0);
    donkey.extra.tame = true;
    game.mobs.push(donkey);
    let held = |game: &Game<'_>, item: &str| -> u32 {
        (game.inventory.iter())
            .map(|slot| count(slot.as_ref(), item))
            .sum()
    };

    assert!(game.run_command("item replace entity @s player.cursor with diamond 3"));
    game.open_mount_menu(0);
    assert_eq!(count(game.carried.as_ref(), "diamond"), 3);
    game.close_container();
    assert_eq!(held(&game, "diamond"), 3);

    assert!(game.run_command("item replace entity @s player.crafting.3 with gold_ingot 2"));
    game.use_table_grid([1, 64, 1]);
    game.craft_grid[0] = Some(ItemStack::new("minecraft:stone", 1));
    game.open_mount_menu(0);
    assert_eq!(held(&game, "stone"), 1);
    assert!(game.run_command("execute if items entity @s player.crafting.3 gold_ingot"));
    game.close_container();
    assert_eq!(held(&game, "gold_ingot"), 2);
}

/// A guest's cursor and grid, with the result `InventoryMenu.slotsChanged` makes.
#[test]
#[ignore = "daily"]
fn a_guests_cursor_and_grid_take_what_a_command_gives() {
    with_guests(|game| {
        game.build_registries();
        let run = |game: &mut Game<'_>, command: &str| {
            assert!(
                game.run_guest_command(GuestCommand {
                    conn: 12,
                    command: command.to_owned(),
                    permission: 2,
                    integrated: false,
                    quiet: false,
                }),
                "{command}"
            );
        };
        let guest = |game: &Game<'_>| {
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            let grid = count(guest.craft_grid[2].as_ref(), "oak_log");
            let result = count(guest.craft_result.as_ref(), "oak_planks");
            (count(guest.carried.as_ref(), "diamond"), grid, result)
        };
        run(game, "item replace entity @s player.cursor with diamond 3");
        run(
            game,
            "item replace entity @s player.crafting.2 with oak_log 5",
        );
        assert_eq!(guest(game), (3, 5, 4));
        run(game, "execute if items entity @s player.cursor diamond");
        run(game, "execute if items entity @s player.crafting.* oak_log");
        run(game, "item replace entity @s player.cursor with air");
        run(game, "item replace entity @s player.crafting.2 with air");
        assert_eq!(guest(game), (0, 0, 0));
        assert!(game.carried.is_none(), "the host's cursor is their own");
    });
}
