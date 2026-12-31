use super::*;
use crate::items::ItemStack;
use crate::merchant::{ItemCost, MerchantOffer, Trader};
use crate::mobs::world::with_built_test_world;
use horizon_world::registry::BlockRegistry;
use std::sync::Arc;

const FLOOR: i32 = 63;
const SPOT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

fn villager(types: &crate::mobs::MobTypes, id: u32) -> Mob {
    Mob::new(
        id,
        Arc::new(types.types["minecraft:villager"].clone()),
        SPOT,
        0.0,
    )
}

/// A stone floor with a 1×1 cell at the origin: stone on its four sides, two high. `sides` replaces
/// the block east of the cell (x = 1) at feet and head height, `lid` is put over its head.
fn build(
    world: &mut crate::world::World,
    registry: &BlockRegistry,
    walls: bool,
    east: Option<&str>,
    lid: Option<&str>,
) {
    for cx in -1..=0 {
        for cz in -1..=0 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    let state = |name: &str| registry.default_state(name).unwrap();
    for x in -4..=4 {
        for z in -4..=4 {
            world.set(x, FLOOR, z, state("minecraft:stone")).unwrap();
        }
    }
    if walls {
        for (x, z) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for y in [64, 65] {
                world.set(x, y, z, state("minecraft:stone")).unwrap();
            }
        }
    }
    if let Some(block) = east {
        for y in [64, 65] {
            world.set(1, y, 0, state("minecraft:air")).unwrap();
        }
        if block != "minecraft:air" {
            world.set(1, 64, 0, state(block)).unwrap();
        }
    }
    if let Some(lid) = lid {
        world.set(0, 65, 0, state(lid)).unwrap();
    }
}

fn stuck_in(
    walls: bool,
    east: Option<&str>,
    lid: Option<&str>,
    prepare: impl FnOnce(&mut Mob),
) -> Option<bool> {
    let mut result = None;
    with_built_test_world(
        &[],
        |world, registry| build(world, registry, walls, east, lid),
        |w, types| {
            let mut m = villager(types, 1);
            prepare(&mut m);
            result = Some(is_stuck(&m, w));
        },
    )
    .then_some(())?;
    result
}

#[test]
#[ignore = "daily"]
fn a_villager_in_a_one_by_one_cell_is_stuck_and_one_in_the_open_is_not() {
    // `None`: the prepared vanilla data is missing here, as in a fresh checkout.
    let Some(cell) = stuck_in(true, None, None, |_| {}) else {
        return;
    };
    assert!(cell, "walled in");
    assert_eq!(
        stuck_in(true, None, Some("minecraft:oak_trapdoor"), |_| {}),
        Some(true)
    );
    assert_eq!(
        stuck_in(true, None, Some("minecraft:stone_slab"), |_| {}),
        Some(true)
    );
    assert_eq!(
        stuck_in(false, None, None, |_| {}),
        Some(false),
        "open field"
    );
    // One side open, a step up to a half block (a slab, jumpable), or a door villagers open.
    assert_eq!(
        stuck_in(true, Some("minecraft:air"), None, |_| {}),
        Some(false)
    );
    assert_eq!(
        stuck_in(true, Some("minecraft:oak_door"), None, |_| {}),
        Some(false)
    );
    // A fence one and a half blocks high is no way out.
    assert_eq!(
        stuck_in(true, Some("minecraft:oak_fence"), None, |_| {}),
        Some(true)
    );
}

#[test]
#[ignore = "daily"]
fn a_rider_is_stuck_in_the_open_and_a_sleeper_is_not_in_a_cell() {
    let Some(rider) = stuck_in(false, None, None, |m| m.extra.mount = Some(7)) else {
        return;
    };
    assert!(rider);
    assert_eq!(
        stuck_in(true, None, None, |m| m.extra.ints[1] = 1),
        Some(false),
        "the brain has to wake a sleeper"
    );
}

fn used_librarian_offer() -> Trader {
    Trader {
        xp: 1,
        offers: vec![MerchantOffer {
            base_cost_a: ItemCost {
                stack: ItemStack::new("minecraft:emerald", 4),
            },
            cost_b: None,
            result: ItemStack::new("minecraft:iron_boots", 1),
            uses: 12,
            max_uses: 12,
            reward_exp: true,
            special_price_diff: 0,
            demand: 0,
            price_multiplier: 0.2,
            xp: 1,
        }],
        ..Default::default()
    }
}

#[test]
#[ignore = "daily"]
fn a_stuck_librarian_restocks_only_at_its_own_workstation_within_reach() {
    // (block at the remembered site, its x, day time, restocked)
    for (block, x, day_time, restocked) in [
        // The villager stands at x = 0.5: a block in the wall beside it (x = 1) is in WorkAtPoi's 1.73.
        ("minecraft:lectern", 1, 3_000, true),
        ("minecraft:lectern", 1, 14_000, false),
        ("minecraft:air", 1, 3_000, false),
        ("minecraft:bell", 1, 3_000, false),
        ("minecraft:composter", 1, 3_000, false),
        // A lectern 2 blocks off or further is not.
        ("minecraft:lectern", 2, 3_000, false),
        ("minecraft:lectern", 3, 3_000, false),
        ("minecraft:lectern", -4, 3_000, false),
    ] {
        assert!(
            with_built_test_world(
                &[],
                |world, registry| {
                    build(world, registry, true, None, None);
                    world
                        .set(x, 64, 0, registry.default_state(block).unwrap())
                        .unwrap();
                },
                |w, types| {
                    let mut w = w.clone();
                    // Villager 1's turn to restock: (game_time + 1) is a multiple of 300.
                    w.game_time = 3_299;
                    w.day_time = day_time;
                    let mut m = villager(types, 1);
                    m.extra.profession =
                        super::super::ProfessionState::from_id("minecraft:librarian");
                    m.extra.home = Some([x, 64, 0]);
                    m.extra.trade = Some(Box::new(used_librarian_offer()));
                    let lobotomized = block == "minecraft:lectern" && x == 1;
                    assert_eq!(
                        step(&mut m, &w, 100, &mut Vec::new()),
                        lobotomized,
                        "{block} at x {x}, day time {day_time}"
                    );
                    if !lobotomized {
                        restock_at_job_site(&mut m, &w, &mut Vec::new());
                    }
                    let uses = m.extra.trade.as_ref().unwrap().offers[0].uses;
                    assert_eq!(
                        uses == 0,
                        restocked,
                        "{block} at x {x}, day time {day_time}"
                    );
                },
            ),
            "vanilla data is missing"
        );
    }
}

#[test]
#[ignore = "daily"]
fn a_released_villager_gets_its_brain_back_at_its_next_check() {
    assert!(
        with_built_test_world(
            &[],
            |world, registry| {
                build(world, registry, true, None, None);
                world
                    .set(
                        1,
                        64,
                        0,
                        registry.default_state("minecraft:lectern").unwrap(),
                    )
                    .unwrap();
                world
                    .set(
                        4,
                        64,
                        3,
                        registry.default_state("minecraft:lectern").unwrap(),
                    )
                    .unwrap();
            },
            |w, types| {
                let mut w = w.clone();
                let mut m = villager(types, 1);
                m.extra.profession = super::super::ProfessionState::from_id("minecraft:librarian");
                m.extra.villager_level = 2;
                m.extra.home = Some([1, 64, 0]);
                w.game_time = 50;
                assert!(step(&mut m, &w, 100, &mut Vec::new()), "walled in");
                // It leaves the cell (staying beside a lectern so reach stays valid); the cached
                // stuck answer stands until the villager's next recheck turn (game time 99).
                m.position = Vec3::new(3.5, 64.0, 3.5);
                m.extra.home = Some([4, 64, 3]);
                w.game_time = 60;
                assert!(
                    step(&mut m, &w, 100, &mut Vec::new()),
                    "no recheck before its turn"
                );
                w.game_time = 99;
                assert!(
                    !step(&mut m, &w, 100, &mut Vec::new()),
                    "free at its recheck"
                );
            },
        ),
        "vanilla data is missing"
    );
}

/// A walled pocket on the stone floor: `cells` (x, z) are open, every block around them is stone
/// two high, and `furnish` puts blocks (a bed, a workstation) into the pocket.
fn pocket_is_stuck(cells: &[(i32, i32)], furnish: &[(i32, i32, &str)]) -> Option<bool> {
    let mut result = None;
    with_built_test_world(
        &[],
        |world, registry| {
            build(world, registry, false, None, None);
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in -3..=4 {
                for z in -3..=3 {
                    if !cells.contains(&(x, z)) {
                        for y in [64, 65] {
                            world.set(x, y, z, stone).unwrap();
                        }
                    }
                }
            }
            for &(x, z, block) in furnish {
                world
                    .set(x, 64, z, registry.default_state(block).unwrap())
                    .unwrap();
            }
        },
        |w, types| result = Some(is_stuck(&villager(types, 1), w)),
    )
    .then_some(())?;
    result
}

#[test]
#[ignore = "daily"]
fn a_villager_with_a_bed_or_a_second_cell_is_still_stuck_but_a_room_is_not() {
    let Some(two) = pocket_is_stuck(&[(0, 0), (1, 0)], &[]) else {
        return;
    };
    assert!(two, "two cells");
    // A bed next to it (a half block it can step onto).
    assert_eq!(
        pocket_is_stuck(&[(0, 0), (1, 0), (2, 0)], &[(1, 0, "minecraft:red_bed")]),
        Some(true)
    );
    // 3×3 cells: it can wander, so it keeps its brain.
    let room: Vec<_> = (-1..=1)
        .flat_map(|x| (-1..=1).map(move |z| (x, z)))
        .collect();
    assert_eq!(pocket_is_stuck(&room, &[]), Some(false));
}

#[test]
fn unemployed_or_untraded_villager_in_cell_takes_job_while_traded_one_lobotomizes() {
    let mut fx = villager_brain::test_world::Fixture::new();
    fx.build_cell(0, 0);
    fx.set(1, 64, 0, "minecraft:lectern");
    let mut lent = crate::health::LentLevel::take(&mut fx.world);

    let mut m = villager_brain::test_world::villager(1, SPOT);
    assert!(
        is_stuck(&m, &fx.mob_world(&[], 1, 3_000)),
        "1x1 cell with adjacent lectern is geometrically stuck"
    );

    // Unemployed villager in a 1x1 cell must keep its brain under lobotomy and take the job.
    let mut events = Vec::new();
    for tick in 1..=200 {
        let w = fx.mob_world(&[], tick, 3_000);
        let skipped = step(&mut m, &w, 100, &mut events);
        assert!(
            !skipped,
            "unemployed/untraded villager must not be lobotomized at tick {tick}"
        );
        let mut lr = fx.damage_level(&mut lent);
        super::super::tick_brain(&mut m, &w, &mut lr, &mut events);
        if m.extra.profession == super::super::ProfessionState::from_id("minecraft:librarian") {
            break;
        }
    }
    assert_eq!(
        m.extra.profession,
        super::super::ProfessionState::from_id("minecraft:librarian"),
        "villager should take librarian job from adjacent lectern"
    );
    assert_eq!(
        remembered_job_site(&m),
        Some([1, 64, 0]),
        "villager should remember its claimed job site"
    );

    // Still untraded (xp == 0 && level <= 1): stays un-lobotomized so players can re-roll trades.
    let w = fx.mob_world(&[], 250, 3_000);
    assert!(
        !step(&mut m, &w, 100, &mut events),
        "re-rollable untraded villager keeps its brain"
    );

    // Once trade-locked (xp > 0) with a job site and not breeding: lobotomized.
    m.extra.trade = Some(Box::new(used_librarian_offer()));
    assert!(
        step(&mut m, &w, 100, &mut events),
        "traded job-site-holding non-breeding villager in 1x1 cell gets lobotomized"
    );

    // Babies keep their brain.
    m.extra.age = -100;
    assert!(!step(&mut m, &w, 100, &mut events), "baby keeps its brain");
    m.extra.age = 0;

    // Employed trade-locked villager holding a potential_job_site keeps its brain.
    villager_brain::mem(&mut m)
        .potential_job_site
        .set([1, 64, 0]);
    assert!(
        !step(&mut m, &w, 100, &mut events),
        "villager with potential_job_site keeps its brain"
    );
    villager_brain::mem(&mut m).potential_job_site.clear();

    // Employed trade-locked villager missing a job_site keeps its brain.
    villager_brain::mem(&mut m).job_site.clear();
    assert!(
        !step(&mut m, &w, 100, &mut events),
        "employed villager missing job_site keeps its brain"
    );
    villager_brain::mem(&mut m).job_site.set([1, 64, 0]);

    // Able to breed (food >= 12) keeps its brain.
    super::super::ext_mut(&mut m).food_level = 12;
    assert!(
        !step(&mut m, &w, 100, &mut events),
        "breeding-ready villager keeps its brain"
    );
    super::super::ext_mut(&mut m).food_level = 0;

    // Active breed_target keeps its brain.
    villager_brain::mem(&mut m)
        .breed_target
        .set(super::super::super::Who::Mob(2));
    assert!(
        !step(&mut m, &w, 100, &mut events),
        "villager with breed_target keeps its brain"
    );
    villager_brain::mem(&mut m).breed_target.clear();

    // Back to a traded, job-site-holding, non-breeding adult -> lobotomized again.
    assert!(
        step(&mut m, &w, 100, &mut events),
        "lobotomy resumes once breeding/job conditions end"
    );
}

#[test]
fn breaking_workstation_wakes_lobotomized_villager_immediately() {
    let mut fx = villager_brain::test_world::Fixture::new();
    fx.build_cell(0, 0);
    fx.set(1, 64, 0, "minecraft:lectern");

    let mut m = villager_brain::test_world::villager(1, SPOT);
    m.extra.profession = super::super::ProfessionState::from_id("minecraft:librarian");
    m.extra.trade = Some(Box::new(used_librarian_offer()));
    villager_brain::init(&mut m, 1, 3_000, 1);
    villager_brain::mem(&mut m).job_site.set([1, 64, 0]);

    let mut events = Vec::new();
    let w = fx.mob_world(&[], 50, 3_000);
    assert!(
        step(&mut m, &w, 100, &mut events),
        "traded librarian with intact lectern in 1x1 cell gets lobotomized"
    );

    // Breaking the lectern must wake the villager on the very next tick, without waiting for the
    // check_interval boundary.
    fx.set(1, 64, 0, "minecraft:air");
    let w = fx.mob_world(&[], 51, 3_000);
    assert!(
        !step(&mut m, &w, 100, &mut events),
        "breaking the lectern wakes the lobotomized villager immediately"
    );

    // Replacing the lectern with a non-matching block keeps it awake.
    fx.set(1, 64, 0, "minecraft:stone");
    let w = fx.mob_world(&[], 52, 3_000);
    assert!(
        !step(&mut m, &w, 100, &mut events),
        "non-matching block at remembered job site keeps the villager awake"
    );

    // Restoring the lectern lets it lobotomize again.
    fx.set(1, 64, 0, "minecraft:lectern");
    let w = fx.mob_world(&[], 53, 3_000);
    assert!(
        step(&mut m, &w, 100, &mut events),
        "intact lectern allows lobotomy to resume"
    );

    // An unloaded chunk at a within-reach remembered job site (across the chunk border x=31|32)
    // must not falsely read as air and wake the lobotomized villager.
    m.position = Vec3::new(31.5, 64.0, 0.5);
    m.extra.mount = Some(7);
    villager_brain::mem(&mut m).job_site.set([32, 64, 0]);
    let w = fx.mob_world(&[], 54, 3_000);
    assert!(
        step(&mut m, &w, 100, &mut events),
        "unloaded job-site chunk does not wake lobotomized villager"
    );
}

#[test]
fn lobotomized_villager_restocks_and_rechecks_under_dab_regardless_of_phase() {
    let mut fx = villager_brain::test_world::Fixture::new();
    fx.build_cell(0, 0);
    fx.set(1, 64, 0, "minecraft:lectern");

    // Test all 4 phase offsets `(game_time + id - age) % 4` under DAB interval = 4.
    // With `m.age = tick + 1` and DAB running only when `m.age % 4 == 0`, ticks are 3, 7, 11, ...;
    // modulo `(game_time + id) % 300 == 0` permanently phase-locked 3 of these 4 IDs.
    for id in 1_u32..=4 {
        let mut m = villager_brain::test_world::villager(id, SPOT);
        m.extra.profession = super::super::ProfessionState::from_id("minecraft:librarian");
        m.extra.home = Some([1, 64, 0]);
        m.extra.trade = Some(Box::new(used_librarian_offer()));

        let mut events = Vec::new();
        for game_time in 1_i64..=400 {
            m.age = (game_time + 1) as u32;
            if !m.age.is_multiple_of(4) {
                continue;
            }
            let w = fx.mob_world(&[], game_time, 3_000);
            assert!(
                step(&mut m, &w, 100, &mut events),
                "villager id {id} stays lobotomized in 1x1 cell at tick {game_time}"
            );
        }
        assert_eq!(
            m.extra.trade.as_ref().unwrap().offers[0].uses,
            0,
            "villager id {id} must restock under DAB interval 4 regardless of phase"
        );

        // Open the west wall and ensure recheck wakes the villager within ~100 ticks under DAB.
        fx.set(-1, 64, 0, "minecraft:air");
        fx.set(-1, 65, 0, "minecraft:air");
        let mut woke = false;
        for game_time in 401_i64..=520 {
            m.age = (game_time + 1) as u32;
            if !m.age.is_multiple_of(4) {
                continue;
            }
            let w = fx.mob_world(&[], game_time, 3_000);
            if !step(&mut m, &w, 100, &mut events) {
                woke = true;
                break;
            }
        }
        assert!(
            woke,
            "villager id {id} must recheck and wake under DAB interval 4 when released"
        );
        // Restore the west wall for the next ID.
        fx.set(-1, 64, 0, "minecraft:stone");
        fx.set(-1, 65, 0, "minecraft:stone");
    }
}

#[test]
fn booth_villager_beyond_workstation_reach_keeps_brain_until_close() {
    let mut fx = villager_brain::test_world::Fixture::new();
    // 2x3 walled booth (6 walkable cells == MAX_ROOM): open cells are x in 0..=2, z in 0..=1.
    let booth = [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1), (2, 1)];
    for x in -1..=3 {
        for z in -1..=2 {
            if !booth.contains(&(x, z)) {
                fx.set(x, 64, z, "minecraft:stone");
                fx.set(x, 65, z, "minecraft:stone");
            }
        }
    }
    // Lectern in the east wall at (3, 64, 0).
    fx.set(3, 64, 0, "minecraft:lectern");

    let mut m = villager_brain::test_world::villager(1, Vec3::new(0.5, 64.0, 0.5));
    m.extra.profession = super::super::ProfessionState::from_id("minecraft:librarian");
    m.extra.home = Some([3, 64, 0]);
    m.extra.trade = Some(Box::new(used_librarian_offer()));

    let w = fx.mob_world(&[], 299, 3_000);
    assert!(
        is_stuck(&m, &w),
        "2x3 booth has <= MAX_ROOM cells so geometry reports stuck"
    );
    assert!(
        !step(&mut m, &w, 100, &mut Vec::new()),
        "villager standing >= 1.73 blocks from its lectern must keep its brain to avoid restock deadlock"
    );

    // Once the villager walks adjacent to the lectern (< 1.73 blocks), it can lobotomize and restock.
    m.position = Vec3::new(2.5, 64.0, 0.5);
    assert!(
        step(&mut m, &w, 100, &mut Vec::new()),
        "villager within 1.73 blocks of its lectern can lobotomize"
    );
    assert_eq!(
        m.extra.trade.as_ref().unwrap().offers[0].uses,
        0,
        "lobotomized villager within 1.73 blocks restocks on schedule"
    );
}

#[test]
fn lobotomy_keeps_brain_active_for_hostile_bed_and_farmer_near_farmland() {
    let mut fx = villager_brain::test_world::Fixture::new();
    fx.build_cell(0, 0);
    fx.set(1, 64, 0, "minecraft:lectern");

    let mut lib = villager_brain::test_world::villager(1, SPOT);
    lib.extra.profession = super::super::ProfessionState::from_id("minecraft:librarian");
    lib.extra.home = Some([1, 64, 0]);
    lib.extra.trade = Some(Box::new(used_librarian_offer()));

    let mut events = Vec::new();
    assert!(
        step(&mut lib, &fx.mob_world(&[], 10, 3_000), 100, &mut events),
        "baseline traded librarian in 1x1 cell lobotomizes"
    );

    // 1) Nearby hostile (zombie within 8 blocks) wakes the villager for iron farms / panic.
    let near_zombie = villager_brain::test_world::zombie(2, Vec3::new(4.5, 64.0, 0.5));
    let others_near = [near_zombie.seen(None, fx.items())];
    assert!(
        !step(
            &mut lib,
            &fx.mob_world(&others_near, 11, 3_000),
            100,
            &mut events
        ),
        "nearby zombie must keep villager brain active"
    );
    let far_zombie = villager_brain::test_world::zombie(2, Vec3::new(12.5, 64.0, 0.5));
    let others_far = [far_zombie.seen(None, fx.items())];
    assert!(
        step(
            &mut lib,
            &fx.mob_world(&others_far, 12, 3_000),
            100,
            &mut events
        ),
        "zombie outside acceptable distance allows lobotomy to resume"
    );

    // 2) Nearby bed keeps the villager brain active for sleeping and trading-hall iron farms.
    fx.set(-2, 64, 0, "minecraft:red_bed");
    assert!(
        !step(&mut lib, &fx.mob_world(&[], 13, 3_000), 100, &mut events),
        "nearby bed must keep villager brain active"
    );
    fx.set(-2, 64, 0, "minecraft:air");
    assert!(
        step(&mut lib, &fx.mob_world(&[], 14, 3_000), 100, &mut events),
        "removing the bed allows lobotomy to resume"
    );

    // 3) Farmer adjacent to farmland keeps its brain active (micro crop cells), while a farmer
    //    without nearby farmland and a librarian beside farmland still lobotomize.
    fx.set(0, 63, 0, "minecraft:farmland");
    assert!(
        step(&mut lib, &fx.mob_world(&[], 15, 3_000), 100, &mut events),
        "non-farmer beside farmland still lobotomizes"
    );

    fx.set(1, 64, 0, "minecraft:composter");
    let mut farmer = villager_brain::test_world::villager(3, SPOT);
    farmer.extra.profession = super::super::ProfessionState::from_id("minecraft:farmer");
    farmer.extra.home = Some([1, 64, 0]);
    farmer.extra.trade = Some(Box::new(used_librarian_offer()));
    assert!(
        !step(&mut farmer, &fx.mob_world(&[], 16, 3_000), 100, &mut events),
        "farmer adjacent to farmland must keep its brain active"
    );

    fx.set(0, 63, 0, "minecraft:stone");
    assert!(
        step(&mut farmer, &fx.mob_world(&[], 17, 3_000), 100, &mut events),
        "trading-hall farmer without nearby farmland still lobotomizes"
    );
}

/// A bed near a stuck villager is an `AbstractBedBlock`, as for a sleeper, whatever its id says.
#[test]
fn a_nearby_bed_is_known_by_its_class_not_its_id() {
    let mut fx = crate::mobs::villager_brain::test_world::Fixture::new();
    fx.set(1, 64, 0, "minecraft:red_bed");
    let m = crate::mobs::villager_brain::test_world::villager(1, SPOT);
    for (name, classes, bed) in [
        ("demo:canopy", &["AbstractBedBlock"][..], true),
        ("demo:office_bed", &[], false),
    ] {
        let facts = fx.facts_as("minecraft:red_bed", name, classes);
        let mut w = fx.mob_world(&[], 0, 0);
        w.facts = &facts;
        assert_eq!(nearby_bed_or_farmland(&m, &w), bed, "{name}");
    }
}
