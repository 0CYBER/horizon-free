//! The world's NeoForge block maps on fire, weathering, lightning, waxing and the axe, each
//! against vanilla's answer with no map, and vanilla's answers again once a reload installs none.
use super::*;
use crate::level::BlockMaps;
use crate::level::tests::{World, fixture};
use serde_json::json;
use std::sync::Arc;

/// The tests that install maps share one fixture and `set_block_maps` replaces the whole slot:
/// each holds this lock from its installation to its cleanup.
static MAPS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Takes the maps off the shared fixture's behaviours however the test ends, holding the maps'
/// lock for as long.
struct Uninstall<'b>(
    &'b Behaviours,
    #[allow(dead_code)] std::sync::MutexGuard<'static, ()>,
);
impl<'b> Uninstall<'b> {
    fn new(behaviours: &'b Behaviours) -> Self {
        Self(behaviours, MAPS.lock().unwrap_or_else(|e| e.into_inner()))
    }
}
impl Drop for Uninstall<'_> {
    fn drop(&mut self) {
        self.0.set_block_maps(None);
    }
}

#[test]
#[ignore = "daily"]
fn the_block_maps_drive_fire_weathering_waxing_and_scraping_until_a_reload_removes_them() {
    let f = fixture();
    let mut w = World::new(f);
    let b = w.b();
    let _uninstall = Uninstall::new(b);
    // Blocks no other level test burns, weathers or waxes: the fixture's behaviours are shared.
    let end_stone = w.id("end_stone", &[]);
    let stair_props = [
        ("facing", "east"),
        ("half", "top"),
        ("shape", "straight"),
        ("waterlogged", "false"),
    ];
    let stairs = w.id("stone_brick_stairs", &stair_props);
    let mossy = w.id("mossy_stone_brick_stairs", &stair_props);
    let slab = |name: &str| w.id(name, &[("type", "top"), ("waterlogged", "false")]);
    let (unoxidized, exposed, weathered, oxidized) = (
        slab("cut_copper_slab"),
        slab("exposed_cut_copper_slab"),
        slab("weathered_cut_copper_slab"),
        slab("oxidized_cut_copper_slab"),
    );
    let copper = w.id("copper_block", &[]);
    let exposed_copper = w.id("exposed_copper", &[]);
    let waxed_copper = w.id("waxed_copper_block", &[]);
    let air = b.air();
    let at = BlockPos::new(4, 8, 4);
    let below = at.offset(0, -1, 0);

    // Random ticks on an exposed slab until it weathers: what it became.
    let weather = |w: &mut World| {
        w.put(at, exposed);
        for _ in 0..2000 {
            b.sim(&mut w.level, &mut w.ticks)
                .random_tick_block(exposed, at);
            if w.get(at) != exposed {
                break;
            }
        }
        w.get(at)
    };
    // Lightning on an oxidized slab: what the struck block went back to.
    let strike = |w: &mut World| {
        w.put(at, oxidized);
        b.sim(&mut w.level, &mut w.ticks).lightning_clear_copper(at);
        w.get(at)
    };
    // Fire in the air above end stone: its spread odds, and whether the highest burn chance
    // burns the end stone.
    let fire = |w: &mut World| {
        w.put(at, air);
        w.put(below, end_stone);
        let spread = {
            let mut sim = b.sim(&mut w.level, &mut w.ticks);
            let spread = sim.fire_ignite_odds_at(at);
            sim.fire_check_burn_out(at, Direction::Down, 300, 0);
            spread
        };
        (spread, w.get(below) != end_stone)
    };
    let vanilla = |w: &mut World| {
        let sim = b.sim(&mut w.level, &mut w.ticks);
        assert_eq!(sim.ignite_odds(end_stone, below, Direction::Up), 0);
        assert_eq!(sim.burn_odds(end_stone, below, Direction::Up), 0);
        assert_eq!(sim.copper_next(exposed), Some(weathered));
        assert_eq!(sim.copper_next(copper), Some(exposed_copper));
        assert_eq!(sim.copper_stepped(oxidized, false), Some(weathered));
        assert_eq!(b.mapped_waxed(stairs), None);
        assert_eq!(b.mapped_waxed(copper), None);
        assert_eq!(b.mapped_unwaxed(mossy), None);
        assert_eq!(b.mapped_scraped(oxidized), None);
        assert!(b.is_waxed(waxed_copper) && !b.is_waxed(mossy));
        assert_eq!(fire(w), (0, false));
        assert_eq!(weather(w), weathered);
        assert_eq!(strike(w), unoxidized);
    };
    vanilla(&mut w);

    let flammable = json!({"ignite_odds": 5, "burn_odds": 300});
    let skips_a_stage = json!({"next_oxidation_stage": "minecraft:oxidized_cut_copper_slab"});
    let mossy_wax = json!({"waxed": "minecraft:mossy_stone_brick_stairs"});
    let rank = |name: &str| {
        b.table
            .block_by_name(name)
            .map_or(u32::MAX, |id| u32::from(id.0))
    };
    b.set_block_maps(Some(Arc::new(BlockMaps::from_values(
        [("minecraft:end_stone", &flammable)],
        [("minecraft:exposed_cut_copper_slab", &skips_a_stage)],
        [("minecraft:stone_brick_stairs", &mossy_wax)],
        rank,
    ))));
    {
        let sim = b.sim(&mut w.level, &mut w.ticks);
        assert_eq!(sim.ignite_odds(end_stone, below, Direction::Up), 5);
        assert_eq!(sim.burn_odds(end_stone, below, Direction::Up), 300);
        // The map's next stage, properties kept; an unmapped block keeps vanilla's.
        assert_eq!(sim.copper_next(exposed), Some(oxidized));
        assert_eq!(sim.copper_next(copper), Some(exposed_copper));
        // One scrape back goes through the derived inverse.
        assert_eq!(sim.copper_stepped(oxidized, false), Some(exposed));
    }
    assert_eq!(fire(&mut w), (5, true));
    // The fire hook comes before the map.
    w.level.fire_odds.insert((end_stone, None), (0, 0));
    assert_eq!(fire(&mut w), (0, false));
    w.level.fire_odds.clear();
    // A random tick weathers past weathered; lightning walks the derived inverse back to
    // exposed, then vanilla's naming the rest of the way.
    assert_eq!(weather(&mut w), oxidized);
    assert_eq!(strike(&mut w), unoxidized);
    // Honeycomb waxes to the map's twin; the axe takes the wax off and scrapes, properties kept.
    assert_eq!(b.mapped_waxed(stairs), Some(mossy));
    assert_eq!(b.mapped_unwaxed(mossy), Some(stairs));
    assert_eq!(b.mapped_scraped(oxidized), Some(exposed));
    assert!(b.is_waxed(mossy) && b.is_waxed(waxed_copper));
    assert_eq!(b.mapped_waxed(copper), None);

    // A reload whose packs give no maps installs none: vanilla's answers come back.
    b.set_block_maps(None);
    vanilla(&mut w);
}

/// A mod's own oxidation chain (a block that is not a weathering copper class, only in the
/// `neoforge:oxidizables` map) is cleaned by lightning as vanilla's copper is: the struck block
/// walks back to the chain's start.
#[test]
#[ignore = "daily"]
fn lightning_cleans_a_chain_that_only_the_oxidizables_map_names() {
    let f = fixture();
    let mut w = World::new(f);
    let b = w.b();
    let _uninstall = Uninstall::new(b);
    // Blocks no copper class covers; no other level test maps them.
    let start = w.id("stone_bricks", &[]);
    let middle = w.id("cracked_stone_bricks", &[]);
    let end = w.id("mossy_stone_bricks", &[]);
    let at = BlockPos::new(4, 8, 4);
    let strike = |w: &mut World, from| {
        w.put(at, from);
        b.sim(&mut w.level, &mut w.ticks).lightning_clear_copper(at);
        w.get(at)
    };
    // No map: the blocks are not copper, lightning leaves them.
    assert_eq!(strike(&mut w, end), end);
    let step = |to: &str| json!({ "next_oxidation_stage": to });
    let (to_middle, to_end) = (
        step("minecraft:cracked_stone_bricks"),
        step("minecraft:mossy_stone_bricks"),
    );
    let rank = |name: &str| {
        b.table
            .block_by_name(name)
            .map_or(u32::MAX, |id| u32::from(id.0))
    };
    b.set_block_maps(Some(Arc::new(BlockMaps::from_values(
        std::iter::empty::<(&str, &serde_json::Value)>(),
        [
            ("minecraft:stone_bricks", &to_middle),
            ("minecraft:cracked_stone_bricks", &to_end),
        ],
        std::iter::empty::<(&str, &serde_json::Value)>(),
        rank,
    ))));
    // The struck end of the chain goes all the way back to its start, a middle one too.
    assert_eq!(strike(&mut w, end), start);
    assert_eq!(strike(&mut w, middle), start);
    // The chain's own start has no earlier stage: it stays.
    assert_eq!(strike(&mut w, start), start);
    // A stage with a block entity is left as it is: the earlier stage would drop its data.
    let furnace = w.id("furnace", &[("facing", "north"), ("lit", "false")]);
    let blast = w.id("blast_furnace", &[("facing", "north"), ("lit", "false")]);
    let to_blast = step("minecraft:blast_furnace");
    b.set_block_maps(Some(Arc::new(BlockMaps::from_values(
        std::iter::empty::<(&str, &serde_json::Value)>(),
        [("minecraft:furnace", &to_blast)],
        std::iter::empty::<(&str, &serde_json::Value)>(),
        rank,
    ))));
    assert_eq!(strike(&mut w, blast), blast);
    assert_ne!(furnace, blast);
    // Taking the maps away puts vanilla's answer back.
    b.set_block_maps(None);
    assert_eq!(strike(&mut w, end), end);
}

/// A waxable whose entry says `generate_block_transform` false still waxes
/// forward and still counts as waxed, but the axe has no mapped wax-off.
#[test]
#[ignore = "daily"]
fn a_waxable_without_a_generated_transform_is_still_waxed_on_the_installed_maps() {
    let f = fixture();
    let w = World::new(f);
    let b = w.b();
    let _uninstall = Uninstall::new(b);
    let stair_props = [
        ("facing", "east"),
        ("half", "top"),
        ("shape", "straight"),
        ("waterlogged", "false"),
    ];
    let stairs = w.id("stone_brick_stairs", &stair_props);
    let mossy = w.id("mossy_stone_brick_stairs", &stair_props);
    let one_way = json!({
        "waxed": "minecraft:mossy_stone_brick_stairs",
        "generate_block_transform": false
    });
    let rank = |name: &str| {
        b.table
            .block_by_name(name)
            .map_or(u32::MAX, |id| u32::from(id.0))
    };
    b.set_block_maps(Some(Arc::new(BlockMaps::from_values(
        std::iter::empty::<(&str, &serde_json::Value)>(),
        std::iter::empty::<(&str, &serde_json::Value)>(),
        [("minecraft:stone_brick_stairs", &one_way)],
        rank,
    ))));
    assert_eq!(b.mapped_waxed(stairs), Some(mossy));
    assert_eq!(b.mapped_unwaxed(mossy), None);
    assert!(b.is_waxed(mossy));
}

/// A `generate_block_transform` false entry stops the axe only: the full inverse
/// still records the step, so lightning steps back through it.
#[test]
#[ignore = "daily"]
fn lightning_steps_back_past_a_false_entry() {
    let f = fixture();
    let mut w = World::new(f);
    let b = w.b();
    let _uninstall = Uninstall::new(b);
    let at = BlockPos::new(4, 8, 4);
    let rank = |name: &str| {
        b.table
            .block_by_name(name)
            .map_or(u32::MAX, |id| u32::from(id.0))
    };
    // The false entry still fills the full inverse: weathered steps back to exposed.
    let one_way = json!({
        "next_oxidation_stage": "minecraft:weathered_copper",
        "generate_block_transform": false
    });
    b.set_block_maps(Some(Arc::new(BlockMaps::from_values(
        std::iter::empty::<(&str, &serde_json::Value)>(),
        [("minecraft:exposed_copper", &one_way)],
        std::iter::empty::<(&str, &serde_json::Value)>(),
        rank,
    ))));
    let copper = w.id("copper_block", &[]);
    let exposed = w.id("exposed_copper", &[]);
    let weathered = w.id("weathered_copper", &[]);
    let oxidized = w.id("oxidized_copper", &[]);
    {
        let sim = b.sim(&mut w.level, &mut w.ticks);
        assert_eq!(sim.copper_stepped(weathered, false), Some(exposed));
        // Oxidized names back to weathered, the inverse reaches exposed, then
        // registry naming reaches copper_block.
        assert_eq!(sim.copper_stepped(weathered, true), Some(copper));
        assert_eq!(sim.copper_stepped(oxidized, true), Some(copper));
    }
    // The axe reads only generating entries: no mapped scrape from weathered.
    assert_eq!(b.mapped_scraped(weathered), None);
    w.put(at, oxidized);
    b.sim(&mut w.level, &mut w.ticks).lightning_clear_copper(at);
    assert_eq!(w.get(at), copper);

    // A custom chain whose last step is a false entry: lightning still walks
    // the whole chain back, while the axe leaves the end as it is.
    let start = w.id("stone_bricks", &[]);
    let middle = w.id("cracked_stone_bricks", &[]);
    let end = w.id("mossy_stone_bricks", &[]);
    let to_middle = json!({ "next_oxidation_stage": "minecraft:cracked_stone_bricks" });
    let to_end = json!({
        "next_oxidation_stage": "minecraft:mossy_stone_bricks",
        "generate_block_transform": false
    });
    b.set_block_maps(Some(Arc::new(BlockMaps::from_values(
        std::iter::empty::<(&str, &serde_json::Value)>(),
        [
            ("minecraft:stone_bricks", &to_middle),
            ("minecraft:cracked_stone_bricks", &to_end),
        ],
        std::iter::empty::<(&str, &serde_json::Value)>(),
        rank,
    ))));
    assert_eq!(b.mapped_scraped(end), None);
    assert_eq!(b.mapped_scraped(middle), Some(start));
    let mut neighbors = Vec::new();
    for x in -1..=1 {
        for y in -1..=1 {
            for z in -1..=1 {
                if (x, y, z) != (0, 0, 0) {
                    let pos = at.offset(x, y, z);
                    w.put(pos, middle);
                    neighbors.push(pos);
                }
            }
        }
    }
    w.put(at, end);
    b.sim(&mut w.level, &mut w.ticks).lightning_clear_copper(at);
    assert_eq!(w.get(at), start);
    assert!(
        neighbors.iter().any(|pos| w.get(*pos) == start),
        "the walks cleaned no neighbor"
    );
}
