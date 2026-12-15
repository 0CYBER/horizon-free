//! Block entities placed by commands in a region tick there, and again once the world reopens.
use super::*;
use horizon_client::containers::BlockEntity;

/// The output count of the furnace at `pos` where the server holds the ground of the player `name` (their region's
/// game, or the server's own).
fn smelted(game: &mut Game<'_>, name: &str, pos: [i32; 3]) -> Option<u32> {
    let read = |w: &mut Game<'_>| match w.world.block_entities.get(&(pos[0], pos[1], pos[2])) {
        Some(BlockEntity::Furnace(f)) => Some(f.items[2].as_ref().map_or(0, |s| s.count)),
        _ => None,
    };
    in_region(game, name, read).unwrap_or_else(|| read(game))
}

/// The `/setblock` that makes a furnace at `at` with raw iron to smelt and coal to burn.
fn furnace_line(at: [i32; 3]) -> String {
    format!(
        "setblock {} {} {} minecraft:furnace{{Items:[{{Slot:0b,id:\"minecraft:raw_iron\",count:64}},\
         {{Slot:1b,id:\"minecraft:coal\",count:16}}]}}",
        at[0], at[1], at[2]
    )
}

/// A furnace set by `/setblock` with raw iron and coal in each of two regions smelts there, and once the server
/// stops and the world opens again, both go on smelting.
#[test]
#[ignore = "daily"]
fn furnaces_set_by_commands_in_regions_smelt_before_and_after_a_restart() {
    crate::game::region_teleport_tests::on_server_stack(|| {
        let folder = "region-furnaces";
        let mut resources = None;
        let (mut game, port) = serve_by_regions(&mut resources, folder, 2);
        let alpha = join_bot(&mut game, port, "Alpha");
        let bravo = join_bot(&mut game, port, "Bravo");
        until(&mut game, "the bots in the world", 120, |g| {
            find(g, "Alpha").is_some() && find(g, "Bravo").is_some() && bravo.position().is_some()
        });
        let hub = &mut game.lan.as_mut().unwrap().hub;
        for name in ["Alpha", "Bravo"] {
            hub.ops.insert(offline_uuid(name), 4);
        }
        hub.refresh_permissions();
        let y = find(&mut game, "Alpha").unwrap().position[1];
        let yi = y.floor() as i32;
        // Bravo 480 blocks east: two regions (as the merge test).
        let far = 480.5;
        game.teleport_to(
            Target::Guest(guest_conn(&game, "Bravo")),
            [far, y, 0.5],
            None,
            true,
            false,
        );
        until(&mut game, "two regions of the Overworld", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && region_of_player(g, "Alpha").is_some()
                && region_of_player(g, "Bravo").is_some()
                && region_of_player(g, "Alpha") != region_of_player(g, "Bravo")
        });
        let (at_a, at_b) = ([2, yi, 2], [482, yi, 2]);
        until(&mut game, "Bravo's ground in its region", 120, |g| {
            in_region(g, "Bravo", |w| {
                w.world.chunks.contains_key(&(at_b[0] >> 4, at_b[2] >> 4))
            }) == Some(true)
        });
        // Alpha's ground too, lit in its region (as the redstone border test waits for its lamp's
        // ground): under load its chunk can still be coming up when Bravo's is ready, and a
        // `/setblock` into an unloaded chunk fails with `argument.pos.unloaded`.
        until(&mut game, "Alpha's ground in its region", 120, |g| {
            in_region(g, "Alpha", |w| {
                w.world
                    .chunks
                    .get(&(at_a[0] >> 4, at_a[2] >> 4))
                    .is_some_and(|c| c.lit)
            }) == Some(true)
        });
        alpha.command(&furnace_line(at_a));
        bravo.command(&furnace_line(at_b));
        until(&mut game, "an ingot in each region's furnace", 120, |g| {
            smelted(g, "Alpha", at_a).is_some_and(|n| n >= 1)
                && smelted(g, "Bravo", at_b).is_some_and(|n| n >= 1)
        });

        // The server stops and the world opens again: each furnace is read from its saved chunk.
        game.stop_dedicated(false).expect("the stop's save");
        drop(game);
        drop((alpha, bravo));
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let home = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join(folder);
        let mut resources = None;
        let mut game = open_flat_with(&mut resources, &root, &home, false);
        let port = serve(&mut game);
        let _alpha = join_bot(&mut game, port, "Alpha");
        let _bravo = join_bot(&mut game, port, "Bravo");
        until(&mut game, "two regions after the restart", 240, |g| {
            regions_of(g, Dim::Overworld) == 2
                && region_of_player(g, "Alpha").is_some()
                && region_of_player(g, "Bravo").is_some()
                && region_of_player(g, "Alpha") != region_of_player(g, "Bravo")
        });
        // The furnaces come back from their saved chunks, and their tickers through the regions' hand-offs: both smelt on.
        until(
            &mut game,
            "both furnaces smelting after the restart",
            120,
            |g| {
                smelted(g, "Alpha", at_a).is_some_and(|n| n >= 2)
                    && smelted(g, "Bravo", at_b).is_some_and(|n| n >= 2)
            },
        );
    });
}
