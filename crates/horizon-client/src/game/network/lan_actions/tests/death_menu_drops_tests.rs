//! A dead player keeps nothing its menus held (held stacks excepted: quarantine keeps
//! those with their holder through the death). `Player.remove` (the body's twentieth death
//! tick, or `PlayerList.respawn` before it) runs `InventoryMenu.removed`, and closing an open
//! menu runs its `removed`: the cursor stack, the 2x2 grid and a table's or station's inputs
//! go through `AbstractContainerMenu.dropOrPlaceInInventory`, which drops them for a removed
//! player, where it died, whether keepInventory kept the inventory or not.

use crate::game::{
    Game, native_entity_refs::tests::with_game, native_player_death::tests::add_guest,
    stations::Kind as StationKind,
};
use horizon_client::{chunk::Chunk, gamerules::Value, items::ItemStack};
use horizon_core::provenance::{Actor, Loaded, Location, MintSource, Minted, Query, StackId};
use std::{collections::BTreeMap, sync::Arc};

const CONN: u32 = 1;
const AT: [f64; 3] = [4.5, 81.0, 4.5];

fn stack(item: &str, count: u32) -> ItemStack {
    ItemStack::new(&format!("minecraft:{item}"), count)
}

fn tally<'a>(stacks: impl IntoIterator<Item = &'a ItemStack>) -> BTreeMap<String, u32> {
    let mut counts = BTreeMap::new();
    for s in stacks {
        *counts.entry(s.item.to_string()).or_default() += s.count;
    }
    counts
}

/// A stone floor at y 80 with one guest (conn 1) standing on it at `AT`.
fn world(game: &mut Game<'_>) {
    game.build_registries();
    game.load_server_loot();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("fill 0 80 0 15 80 15 stone"));
    add_guest(game);
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        g.dimension = "minecraft:overworld".into();
        g.position = AT;
        g.loaded = true;
        g.load_timeout = 0;
    });
}

/// Everything the guest holds: inventory, armour, off hand, cursor, 2x2 grid and its result.
fn held(game: &Game<'_>) -> BTreeMap<String, u32> {
    let g = &game.lan.as_ref().unwrap().hub.guests[0];
    tally(
        g.inventory
            .iter()
            .chain(&g.armor)
            .chain(&g.craft_grid)
            .chain([&g.offhand, &g.carried, &g.craft_result])
            .flatten(),
    )
}

/// The item entities that joined after the first `since`, each checked to have left from
/// where the guest died.
fn ground(game: &Game<'_>, since: usize) -> BTreeMap<String, u32> {
    for e in game.dropped.iter().skip(since) {
        let (dx, dz) = (e.position.x - AT[0], e.position.z - AT[2]);
        assert!(
            dx.hypot(dz) < 1.0,
            "{} left from {:?}",
            e.stack.item,
            e.position
        );
    }
    tally(game.dropped.iter().skip(since).map(|e| &e.stack))
}

/// The guest dies, its body stays `ticks` ticks (20 removes it), then it respawns.
fn die_and_respawn(game: &mut Game<'_>, ticks: u32) {
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .guests
        .update(0, |g| g.health = 0.0);
    game.guest_die(0, CONN);
    assert!(game.lan.as_ref().unwrap().hub.guests[0].dead);
    for _ in 0..ticks {
        game.tick_guests();
    }
    game.guest_respawn(CONN);
    assert!(!game.lan.as_ref().unwrap().hub.guests[0].dead);
}

fn counts(items: &[(&str, u32)]) -> BTreeMap<String, u32> {
    let mut counts = BTreeMap::new();
    for (item, count) in items {
        *counts.entry(format!("minecraft:{item}")).or_default() += count;
    }
    counts
}

#[test]
#[ignore = "daily"]
fn a_dead_players_crafting_grid_and_cursor_drop_where_it_died() {
    with_game(|game| {
        world(game);
        // keepInventory, and how long the body stays: removed at 20, or a respawn before it.
        for (keep, ticks) in [(false, 20), (false, 3), (true, 20), (true, 3)] {
            assert!(game.ui.rules.set("keep_inventory", Value::Bool(keep)));
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.position = AT;
                g.inventory[0] = Some(stack("stone", 5));
                g.craft_grid = std::array::from_fn(|_| Some(stack("oak_planks", 1)));
                g.craft_result = Some(stack("crafting_table", 1));
                g.carried = Some(stack("diamond", 2));
            });
            let since = game.dropped.len();
            die_and_respawn(game, ticks);
            let case = format!("keepInventory {keep}, body for {ticks} ticks");
            let mut dropped = counts(&[("oak_planks", 4), ("diamond", 2)]);
            let kept = if keep {
                counts(&[("stone", 5)])
            } else {
                dropped.insert("minecraft:stone".into(), 5);
                BTreeMap::new()
            };
            // The grid's result is not an item of its own (a copy of what the grid would
            // make): `InventoryMenu.removed` clears it and drops nothing for it, on purpose.
            assert_eq!(held(game), kept, "{case}");
            assert_eq!(ground(game, since), dropped, "{case}");
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.inventory[0] = None);
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_dead_players_table_and_station_inputs_drop_where_it_died() {
    with_game(|game| {
        world(game);
        let table = [6, 81, 4];
        let open: Vec<(&str, Option<StationKind>, Vec<(&str, u32)>)> = vec![
            (
                "crafting_table",
                None,
                vec![("oak_planks", 1), ("stick", 2)],
            ),
            (
                "stonecutter",
                Some(StationKind::Stonecutter),
                vec![("stone", 3)],
            ),
            (
                "anvil",
                Some(StationKind::Anvil),
                vec![("iron_sword", 1), ("iron_ingot", 2)],
            ),
            (
                "grindstone",
                Some(StationKind::Grindstone),
                vec![("iron_sword", 1)],
            ),
            (
                "loom",
                Some(StationKind::Loom),
                vec![("white_banner", 1), ("red_dye", 1)],
            ),
            (
                "smithing_table",
                Some(StationKind::Smithing),
                vec![
                    ("netherite_upgrade_smithing_template", 1),
                    ("diamond_sword", 1),
                    ("netherite_ingot", 1),
                ],
            ),
            (
                "enchanting_table",
                Some(StationKind::Enchanting),
                vec![("iron_sword", 1), ("lapis_lazuli", 3)],
            ),
            (
                "cartography_table",
                Some(StationKind::Cartography),
                vec![("map", 1), ("paper", 1)],
            ),
        ];
        // Each menu, and the crafting table once more with its block broken while its user
        // lies dead (the per-tick `stillValid` closes it then).
        let cases = open
            .iter()
            .map(|case| (case, false))
            .chain([(&open[0], true)]);
        for ((block, kind, inputs), broken) in cases {
            let case = format!("{block}, broken {broken}");
            // Back where it died last: a respawn lands it at the world spawn.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.position = AT);
            assert!(game.run_command(&format!(
                "setblock {} {} {} minecraft:{block}",
                table[0], table[1], table[2]
            )));
            let stacks: Vec<Option<ItemStack>> =
                inputs.iter().map(|(i, n)| Some(stack(i, *n))).collect();
            let window = match kind {
                None => {
                    let mut grid = vec![stacks[0].clone(), None, stacks[1].clone()];
                    grid.resize(9, None);
                    game.lan_open_crafting_with(CONN, table, grid)
                }
                Some(kind) => game
                    .lan_open_station_at(CONN, *kind, table, stacks)
                    .flatten(),
            };
            assert!(window.is_some(), "{case}");
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.inventory[0] = Some(stack("coal", 2));
                g.carried = Some(stack("apple", 1));
            });
            let since = game.dropped.len();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.health = 0.0);
            game.guest_die(0, CONN);
            if broken {
                assert!(game.run_command(&format!(
                    "setblock {} {} {} air",
                    table[0], table[1], table[2]
                )));
            }
            for _ in 0..20 {
                game.tick_guests();
            }
            game.guest_respawn(CONN);
            let mut dropped = counts(inputs);
            for (item, count) in counts(&[("coal", 2), ("apple", 1)]) {
                *dropped.entry(item).or_default() += count;
            }
            assert_eq!(held(game), BTreeMap::new(), "{case}");
            assert_eq!(ground(game, since), dropped, "{case}");
        }
    });
}

/// A chest open at death (`Guest::menu`, the hub's container menu) closes as the other menus
/// do: its cursor stack drops where the guest died, its slots stay in the chest, and the
/// guest has no menu left when it respawns. Both when the body is removed (20 ticks) and
/// when the respawn comes first (`PlayerList.respawn` removes it then).
#[test]
#[ignore = "daily"]
fn a_dead_players_chest_closes_and_its_cursor_drops_where_it_died() {
    with_game(|game| {
        world(game);
        let chest = (6, 81, 4);
        assert!(game.run_command(&format!(
            "setblock {} {} {} minecraft:chest",
            chest.0, chest.1, chest.2
        )));
        assert!(game.run_command(&format!(
            "item replace block {} {} {} container.0 with minecraft:gold_ingot 3",
            chest.0, chest.1, chest.2
        )));
        for ticks in [20, 3] {
            let case = format!("body for {ticks} ticks");
            // Back where it died last: a respawn lands it at the world spawn.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.position = AT);
            assert!(game.lan_open_container(CONN, chest), "{case}");
            assert!(
                game.lan.as_ref().unwrap().hub.guests[0].menu.is_some(),
                "{case}"
            );
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.inventory[0] = Some(stack("coal", 2));
                g.carried = Some(stack("apple", 1));
            });
            let since = game.dropped.len();
            die_and_respawn(game, ticks);
            assert!(
                game.lan.as_ref().unwrap().hub.guests[0].menu.is_none(),
                "{case}"
            );
            assert_eq!(held(game), BTreeMap::new(), "{case}");
            assert_eq!(
                ground(game, since),
                counts(&[("coal", 2), ("apple", 1)]),
                "{case}"
            );
            // The chest keeps its own slot.
            let Some(horizon_client::containers::BlockEntity::Chest(items)) =
                game.world.block_entities.get(&chest)
            else {
                panic!("the chest has no block entity");
            };
            assert!(
                items[0]
                    .as_ref()
                    .is_some_and(|s| s.matches(&stack("gold_ingot", 3))),
                "{case}"
            );
        }
    });
}

/// Quarantine keeps a held stack with its holder through the death (`drop_inventory`):
/// a held cursor stack stays in custody (a free slot, else the cursor) and a held 2x2
/// grid stack keeps its grid slot, while the non-held grid stacks drop where the guest
/// died.
#[test]
#[ignore = "daily"]
fn a_dead_players_held_cursor_and_grid_stay_in_custody_while_the_rest_drops() {
    with_game(|game| {
        world(game);
        let dir = tempfile::tempdir().unwrap();
        let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
            "[antidupe]\nenabled=true\nmode='quarantine'\nlog=''",
            dir.path(),
        ) else {
            panic!("expected quarantine ledger")
        };
        let held = |item: &str, count: u32| {
            let mut stack = ItemStack::new(item, count);
            stack.stack_id = StackId::from_raw(sink.reserve(1).start);
            sink.minted(&Minted {
                tick: 0,
                id: stack.stack_id,
                item: stack.item.clone(),
                count,
                actor: Actor::Server,
                source: MintSource::Command,
                at: Location::PlayerSlot { player: 1, slot: 0 },
            });
            assert!(
                sink.query_as(0, &Query::Quarantine(stack.stack_id), 1, Actor::Server)
                    .lines[0]
                    .ends_with("held.")
            );
            stack
        };
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .set_provenance(Some(sink.clone()));
        for keep in [false, true] {
            assert!(game.ui.rules.set("keep_inventory", Value::Bool(keep)));
            let cursor = held("minecraft:diamond", 2);
            let grid_held = held("minecraft:oak_planks", 1);
            let (cursor_id, grid_id) = (cursor.stack_id.raw(), grid_held.stack_id.raw());
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.position = AT;
                g.inventory.fill(None);
                g.inventory[0] = Some(stack("stone", 5));
                g.craft_grid = [
                    Some(grid_held.clone()),
                    Some(stack("stick", 3)),
                    None,
                    Some(stack("coal", 1)),
                ];
                g.craft_result = Some(stack("crafting_table", 1));
                g.carried = Some(cursor.clone());
            });
            let since = game.dropped.len();
            die_and_respawn(game, 20);
            let case = format!("keepInventory {keep}");
            let mut dropped = counts(&[("stick", 3), ("coal", 1)]);
            if !keep {
                dropped.insert("minecraft:stone".into(), 5);
            }
            assert_eq!(ground(game, since), dropped, "{case}");
            let ground_ids: Vec<u64> = game
                .dropped
                .iter()
                .skip(since)
                .map(|e| e.stack.stack_id.raw())
                .collect();
            assert!(!ground_ids.contains(&cursor_id), "{case}");
            assert!(!ground_ids.contains(&grid_id), "{case}");
            let g = &game.lan.as_ref().unwrap().hub.guests[0];
            let mut custody: Vec<u64> = g
                .inventory
                .iter()
                .chain(g.armor.iter())
                .chain(g.craft_grid.iter())
                .chain([&g.offhand, &g.carried])
                .flatten()
                .map(|s| s.stack_id.raw())
                .collect();
            custody.extend(g.retained_inputs.iter().map(|s| s.stack_id.raw()));
            assert_eq!(
                custody.iter().filter(|&&id| id == cursor_id).count(),
                1,
                "{case}"
            );
            assert_eq!(
                custody.iter().filter(|&&id| id == grid_id).count(),
                1,
                "{case}"
            );
            // A held grid stack keeps its slot through the death and the respawn.
            assert_eq!(
                g.craft_grid[0].as_ref().map(|s| s.stack_id.raw()),
                Some(grid_id),
                "{case}"
            );
            assert!(g.craft_result.is_none(), "{case}");
        }
    });
}

/// A creeper blast that kills the guest: vanilla's hurt lands the killing
/// blow inside ServerExplosion.hurtEntities, so the inventory drops where
/// the guest stood and that same blast cannot hurt the drops (its entity
/// list predates them). Horizon's guest dies in its tick after the blast;
/// the drops must still land at the death spot, whole, and keepInventory
/// must suppress them instead.
#[test]
#[ignore = "daily"]
fn a_creeper_blast_kills_a_guest_and_drops_its_inventory_where_it_stood() {
    with_game(|game| {
        world(game);
        assert!(game.run_command("difficulty normal"));
        for keep in [false, true] {
            assert!(game.ui.rules.set("keep_inventory", Value::Bool(keep)));
            game.dropped.clear();
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.dead = false;
                // Wounded, so the adjacent blast kills it whatever its
                // exposure and the difficulty scaling leave of the damage.
                // The blast hurts the body, not the guest record: a second
                // rule value reuses the body the first death left dead at
                // zero, and the blast would be refused.
                g.health = 10.0;
                if let Some(body) = g.motion.as_mut() {
                    body.health.dead = false;
                    let _ = body.set_health(10.0, false);
                }
                g.position = AT;
                g.inventory[0] = Some(stack("diamond", 10));
                g.inventory[1] = Some(stack("oak_log", 32));
                g.offhand = Some(stack("iron_sword", 1));
            });
            assert!(game.run_command("fill 0 80 0 15 80 15 stone"));
            let since = game.dropped.len();
            assert!(game.run_command("summon minecraft:creeper 5.0 81 4.5 {Fuse:1s,ignited:1b}"));
            // The ignited fuse runs out in the creature ticks and the blast
            // hurts the guest there, before any guest tick of its own.
            for _ in 0..40 {
                if game.lan.as_ref().unwrap().hub.guests[0].health <= 0.0 {
                    break;
                }
                game.tick_creature_entities().unwrap();
            }
            let case = format!("keepInventory {keep}");
            assert!(
                game.lan.as_ref().unwrap().hub.guests[0].health <= 0.0,
                "{case}: the blast killed the guest"
            );
            game.tick_guests();
            let guest = &game.lan.as_ref().unwrap().hub.guests[0];
            assert!(guest.dead, "{case}");
            let carried = counts(&[("diamond", 10), ("oak_log", 32), ("iron_sword", 1)]);
            if keep {
                assert_eq!(held(game), carried, "{case}");
            } else {
                assert!(held(game).is_empty(), "{case}: held {:?}", held(game));
            }
            let mut on_ground = BTreeMap::new();
            for e in game.dropped.iter().skip(since) {
                if !matches!(
                    &*e.stack.item,
                    "minecraft:diamond" | "minecraft:oak_log" | "minecraft:iron_sword"
                ) {
                    continue;
                }
                let (dx, dz) = (e.position.x - AT[0], e.position.z - AT[2]);
                assert!(
                    dx.hypot(dz) < 1.0,
                    "{case}: {} dropped at {:?}, not where the guest stood {AT:?}",
                    e.stack.item,
                    e.position
                );
                *on_ground.entry(e.stack.item.to_string()).or_default() += e.stack.count;
            }
            if keep {
                assert!(on_ground.is_empty(), "{case}: {on_ground:?}");
            } else {
                assert_eq!(on_ground, carried, "{case}");
            }
        }
    });
}
