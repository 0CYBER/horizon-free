//! A player's ender pearls with regions on (`lan_ender_pearls.rs`): they leave with the player wherever the level
//! holds them and come back where their chunks are, and one that lands takes its thrower, whichever region
//! holds each.
use super::*;
use horizon_client::lan::playerdata;
use horizon_client::projectiles::ProjectileKind;
use horizon_core::nbt::Tag;

/// `name`'s UUID as the ints an `Owner` tag holds.
fn owner_ints(name: &str) -> [i32; 4] {
    playerdata::uuid_ints(offline_uuid(name))
}

/// The places of the ender pearls of `owner` that `w` holds in its level.
fn pearls_of(w: &Game<'_>, owner: [i32; 4]) -> Vec<[f64; 3]> {
    w.creatures
        .projectiles
        .iter()
        .filter(|p| matches!(p.kind, ProjectileKind::EnderPearl) && p.owner_uuid == Some(owner))
        .map(|p| [p.position.x, p.position.y, p.position.z])
        .collect()
}

/// The ender pearls of `owner` in the Overworld: the server's game of it and every region of it, each at rest.
fn pearls_in_world(game: &mut Game<'_>, owner: [i32; 4]) -> Vec<[f64; 3]> {
    let back = game.dim;
    game.enter_level(Dim::Overworld).unwrap();
    let mut out = pearls_of(game, owner);
    if let Some(set) = game.regions.resident.get_mut(&Dim::Overworld) {
        for slot in &mut set.games {
            let _ = slot.home(Some(Instant::now() + Duration::from_secs(5)));
            if let Some(w) = slot.game.as_deref() {
                out.extend(pearls_of(w, owner));
            }
        }
    }
    game.enter_level(back).unwrap();
    out.sort_by(|a, b| a.partial_cmp(b).unwrap());
    out
}

/// How many pearls the file of the player `name` holds (`ServerPlayer.saveEnderPearls`).
fn pearls_in_file(game: &Game<'_>, name: &str) -> usize {
    let file = playerdata::path(&game.world_root, offline_uuid(name));
    horizon_client::save::read_dat(&file).map_or(0, |tag| match tag.get("ender_pearls") {
        Some(Tag::List(pearls)) => pearls.len(),
        _ => 0,
    })
}

/// A pearl `owner` threw, summoned by `bot` at `at`; `still` holds it there.
fn summon_pearl(bot: &Bot, owner: [i32; 4], at: [f64; 3], still: bool) {
    let [a, b, c, d] = owner;
    let state = if still {
        "NoGravity:1b,Motion:[0.0d,0.0d,0.0d],"
    } else {
        ""
    };
    bot.command(&format!(
        "summon minecraft:ender_pearl {} {} {} {{{state}Owner:[I;{a},{b},{c},{d}]}}",
        at[0], at[1], at[2]
    ));
}

fn same_places(got: &[[f64; 3]], want: &[[f64; 3]]) -> bool {
    got.len() == want.len()
        && got
            .iter()
            .zip(want)
            .all(|(g, w)| g.iter().zip(w).all(|(g, w)| (g - w).abs() < 1e-3))
}

/// Alpha threw two pearls that wait where they are, one next to them and one in the region of Bravo, 4800 blocks
/// east. When Alpha leaves, both go into their file and out of the world, whichever region holds each
/// (`PlayerList.remove`); when Alpha joins again, both are in the world again where they were, the far one in
/// the ground of the region that owns it.
#[test]
#[ignore = "daily"]
fn a_players_pearls_leave_with_them_and_come_back_in_the_region_that_holds_each() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots) = alpha_in_a_region(&mut resources, "region-pearls", true);
        let port = game.lan.as_ref().unwrap().settings.port;
        let owner = owner_ints("Alpha");
        let at = find(&mut game, "Alpha").unwrap().position;
        let near = [
            at[0].floor() + 3.5,
            at[1].floor() + 1.0,
            at[2].floor() + 3.5,
        ];
        let far = [4803.5, at[1].floor() + 1.0, 8.5];
        summon_pearl(&bots[0], owner, near, true);
        summon_pearl(&bots[1], owner, far, true);
        let places = [near, far];
        until(&mut game, "both pearls in the world", 60, |g| {
            same_places(&pearls_in_world(g, owner), &places)
        });

        bots[0].hang_up();
        until(
            &mut game,
            "Alpha gone with both pearls in their file",
            60,
            |g| {
                find(g, "Alpha").is_none()
                    && pearls_in_file(g, "Alpha") == 2
                    && pearls_in_world(g, owner).is_empty()
            },
        );

        let _alpha = join_bot(&mut game, port, "Alpha");
        until(&mut game, "both pearls back in the world", 60, |g| {
            find(g, "Alpha").is_some() && same_places(&pearls_in_world(g, owner), &places)
        });
    });
}

/// Alpha's pearls land: one a few blocks from them takes them there, and one that lands in Bravo's region, 4800
/// blocks away, takes them there, into that region's game, as with regions off (`ThrownEnderpearl.onHit`).
#[test]
#[ignore = "daily"]
fn a_pearl_that_lands_takes_its_thrower_whichever_region_it_lands_in() {
    on_server_stack(|| {
        let mut resources = None;
        let (mut game, bots) = alpha_in_a_region(&mut resources, "region-pearl-landing", true);
        let owner = owner_ints("Alpha");
        let at = find(&mut game, "Alpha").unwrap().position;
        let height = at[1].floor() + 8.0;
        let near = [at[0].floor() + 6.5, at[2].floor() + 0.5];
        summon_pearl(&bots[0], owner, [near[0], height, near[1]], false);
        let lands_near = |g: &mut Game<'_>| {
            find(g, "Alpha").is_some_and(|h| {
                (h.position[0] - near[0]).abs() < 2.0 && (h.position[2] - near[1]).abs() < 2.0
            })
        };
        until(
            &mut game,
            "Alpha taken to where their pearl landed",
            60,
            lands_near,
        );

        let far = [4806.5, 5.5];
        summon_pearl(&bots[1], owner, [far[0], height, far[1]], false);
        let lands_far = |g: &mut Game<'_>| {
            find(g, "Alpha").is_some_and(|h| {
                (h.position[0] - far[0]).abs() < 2.0
                    && (h.position[2] - far[1]).abs() < 2.0
                    && h.region == find(g, "Bravo").and_then(|b| b.region)
            })
        };
        until(
            &mut game,
            "Alpha taken into Bravo's region by a pearl",
            60,
            lands_far,
        );
        assert!(
            pearls_in_world(&mut game, owner).is_empty(),
            "both pearls were spent"
        );
    });
}
