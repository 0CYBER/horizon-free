use super::*;
use crate::health::TestLevel;
use crate::mobs::sensor_scan_tests::kind;
use crate::mobs::world::with_built_test_world;
use std::sync::Arc;

/// A village bell at (5, 1, 5), and the section the fox stands in lit as
/// shade everywhere but its own block: sky above the fox, a roof beside it.
fn village_with_shade(
    world: &mut crate::world::World,
    registry: &horizon_world::registry::BlockRegistry,
) {
    for cx in -1..=1 {
        for cz in -1..=1 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    let bell = registry.default_state("minecraft:bell").unwrap();
    world.set(5, 1, 5, bell).unwrap();
    let chunk = Arc::make_mut(world.chunks.get_mut(&(0, 0)).unwrap());
    // Section 4 is y 0..16: the one the fox stands in.
    let section = Arc::make_mut(&mut chunk.sections[4]);
    let lit = crate::chunk::index(0, 1, 0);
    section.light =
        crate::chunk::Light::full(&std::array::from_fn(|i| if i == lit { 0xF0 } else { 0 }));
}

/// A villager of a village whose bell is at (5, 1, 5): the fox's section.
fn villager_of_the_bell() -> Seen {
    let mut kind = (*kind()).clone();
    kind.species = Species::Villager;
    let mut seen = Mob::new(2, Arc::new(kind), Vec3::new(5.5, 1.0, 5.5), 0.0)
        .seen(None, &crate::items::Items::empty());
    seen.meeting = Some([5, 1, 5]);
    seen
}

/// `SeekShelterGoal.canUse` for a fox under open sky, its 100-tick wait
/// over, `others` being the only villagers there are; `end` puts the fox
/// in a fixed-time dimension (bright outside is then never true).
fn seeks_shelter(others: &[Seen], end: bool) -> Option<bool> {
    let mut out = None;
    with_built_test_world(others, village_with_shade, |w, types| {
        let mut world = w.clone();
        if end {
            world.dimension_type =
                horizon_world::dimension_type::DimensionFacts::vanilla("minecraft:the_end")
                    .unwrap();
        }
        let kind = Arc::new(types.types["minecraft:fox"].clone());
        let mut fox = Mob::new(1, kind, Vec3::new(0.5, 1.0, 0.5), 0.0);
        let mut goal = SeekShelter::new(1.25);
        goal.interval = 0;
        let mut level = TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w: &world,
            level: &mut level.level(),
            events: &mut events,
        };
        out = Some(goal.can_use(&mut fox, &mut cx));
    });
    out
}

/// `Fox.SeekShelterGoal.canUse`: under open sky by day a fox looks for
/// shade, but not while it stands in a village (`ServerLevel.isVillage`):
/// there it stays out in the sun.
#[test]
#[ignore = "daily"]
fn a_village_fox_does_not_look_for_shade() {
    let (Some(open), Some(village)) = (
        seeks_shelter(&[], false),
        seeks_shelter(&[villager_of_the_bell()], false),
    ) else {
        // No prepared resources under .local/horizon-client (CI).
        return;
    };
    assert!(open, "outside a village the fox looks for shade");
    assert!(!village, "inside a village it stays in the open");
}

/// `village_with_shade` with a dim sky light (14 of 15) on the shaded
/// block beside the fox's: `SleepGoal`'s shelter test also wants a walk
/// target value there, which an animal scores from the light, and a
/// fully dark block scores below zero.
fn village_with_dim_shade(
    world: &mut crate::world::World,
    registry: &horizon_world::registry::BlockRegistry,
) {
    village_with_shade(world, registry);
    let chunk = Arc::make_mut(world.chunks.get_mut(&(0, 0)).unwrap());
    let section = Arc::make_mut(&mut chunk.sections[4]);
    if let crate::chunk::Light::Full(lit) = &mut section.light {
        // The shelter test reads at the fox's head block; light both
        // rows it can name from a fox standing at y 1.
        let mut packed = [0u8; 4096];
        for (i, v) in packed.iter_mut().enumerate() {
            *v = lit.sky.get(i) << 4 | lit.block.get(i);
        }
        packed[crate::chunk::index(1, 1, 0)] = 0xE0;
        packed[crate::chunk::index(1, 2, 0)] = 0xE0;
        lit.sky = crate::chunk::NibbleRows::from_high(&packed);
        lit.block = crate::chunk::NibbleRows::from_low(&packed);
    }
}

/// `Fox.SeekShelterGoal.canUse` and `Fox.SleepGoal.canSleep` both gate on
/// `Level.isBrightOutside`: in a fixed-time dimension (the End) a fox
/// under open sky seeks no shelter, and one in the shade does not nap,
/// however bright the sky-darken reads.
#[test]
#[ignore = "daily"]
fn a_fixed_time_fox_neither_seeks_shelter_nor_sleeps() {
    let mut outcomes = None;
    let ran = with_built_test_world(&[], village_with_dim_shade, |w, types| {
        let kind = Arc::new(types.types["minecraft:fox"].clone());
        let mut end = w.clone();
        end.dimension_type =
            horizon_world::dimension_type::DimensionFacts::vanilla("minecraft:the_end").unwrap();
        let mut results = Vec::new();
        for world in [w, &end] {
            assert!(world.daylight, "the sky-darken forgets fixed time");
            let mut open_fox = Mob::new(1, kind.clone(), Vec3::new(0.5, 1.0, 0.5), 0.0);
            let mut goal = SeekShelter::new(1.25);
            goal.interval = 0;
            let mut level = TestLevel::new(0);
            let mut events = Vec::new();
            let mut cx = Cx {
                w: world,
                level: &mut level.level(),
                events: &mut events,
            };
            let seeks = goal.can_use(&mut open_fox, &mut cx);
            let shaded_fox = Mob::new(1, kind.clone(), Vec3::new(1.5, 1.0, 0.5), 0.0);
            let sleeps = Sleep { countdown: 0 }.can_sleep(&shaded_fox, world);
            results.push((seeks, sleeps));
        }
        outcomes = Some(results);
    });
    assert!(ran, "vanilla data is missing");
    let results = outcomes.expect("the test world ran");
    assert_eq!(
        results,
        [(true, true), (false, false)],
        "overworld: seeks shelter and sleeps in shade; fixed time: neither"
    );
}

/// `SeekShelterGoal.canUse` reads `Level.isBrightOutside`, which a
/// fixed-time dimension (the End) never is, however bright its sky: the
/// same open-sky fox looks for shade overworld-side only.
#[test]
#[ignore = "daily"]
fn a_fox_in_the_end_does_not_look_for_shade() {
    let (Some(open), Some(end)) = (seeks_shelter(&[], false), seeks_shelter(&[], true)) else {
        return;
    };
    assert!(open, "overworld day under open sky: looks for shade");
    assert!(!end, "in the End it is never bright outside");
}
