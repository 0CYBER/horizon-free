use std::collections::HashMap;

use super::*;
use crate::{BlockStateRecord, DimensionKey, WorldEpoch};

const AIR: BlockKey = BlockKey(0);
const CASING: BlockKey = BlockKey(1);
const GLASS: BlockKey = BlockKey(2);
const VALVE: BlockKey = BlockKey(3);
const DIRT: BlockKey = BlockKey(4);
const FACES_TAG: &str = "test:tank_faces";

fn state(block: BlockKey) -> BlockState {
    BlockStateRecord::new(block, 0).into()
}

struct World {
    blocks: HashMap<[i32; 3], BlockState>,
}

impl World {
    /// A tank with a casing frame, glass faces and air inside, wrapped in a loaded layer of air.
    fn tank(low: [i32; 3], high: [i32; 3]) -> Self {
        let mut blocks = HashMap::new();
        for y in low[1] - 1..=high[1] + 1 {
            for z in low[2] - 1..=high[2] + 1 {
                for x in low[0] - 1..=high[0] + 1 {
                    let pos = [x, y, z];
                    let inside = (0..3).all(|axis| (low[axis]..=high[axis]).contains(&pos[axis]));
                    let block = match (inside, outer_planes(pos, low, high)) {
                        (false, _) | (true, 0) => AIR,
                        (true, 1) => GLASS,
                        (true, _) => CASING,
                    };
                    blocks.insert(pos, state(block));
                }
            }
        }
        Self { blocks }
    }

    fn set(&mut self, pos: [i32; 3], block: BlockKey) -> &mut Self {
        self.blocks.insert(pos, state(block));
        self
    }
}

impl PatternWorld for World {
    fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
        self.blocks.get(&pos).copied()
    }

    fn is_air(&self, state: BlockState) -> bool {
        state.block() == AIR
    }

    fn block_in_tag(&self, block: BlockKey, tag: &str) -> Option<bool> {
        Some(tag == FACES_TAG && [CASING, GLASS, VALVE].contains(&block))
    }
}

fn tank_pattern() -> CuboidPattern {
    CuboidPattern::new(
        [3, 3, 3],
        [18, 18, 18],
        CellMatcher::Block(CASING),
        CellMatcher::Tag(format!("#{FACES_TAG}")),
        CellMatcher::Air,
    )
    .expect("valid limits")
}

#[test]
fn finds_a_tank_from_any_frame_or_face_block() {
    let (low, high) = ([10, 64, -5], [12, 66, -3]);
    let world = World::tank(low, high);
    let pattern = tank_pattern();
    for origin in [
        low,
        high,
        [11, 64, -5],
        [10, 65, -4],
        [11, 66, -4],
        [12, 65, -4],
    ] {
        let found = pattern.find(&world, origin).expect("the tank is found");
        assert_eq!(
            (found.min(), found.max(), found.size()),
            (low, high, [3, 3, 3])
        );
    }
}

#[test]
fn reports_the_size_and_parts_of_a_larger_tank() {
    let (low, high) = ([0, 0, 0], [3, 4, 2]);
    let world = World::tank(low, high);
    let found = tank_pattern()
        .find(&world, [3, 2, 1])
        .expect("the tank is found");
    assert_eq!(
        (found.min(), found.max(), found.size()),
        (low, high, [4, 5, 3])
    );
    assert!(found.is_frame([0, 0, 0]) && found.is_frame([3, 2, 0]));
    assert!(found.is_face([1, 2, 0]) && !found.is_frame([1, 2, 0]));
    assert!(found.is_interior([1, 2, 1]) && found.is_interior([2, 3, 1]));
    assert!(!found.contains([4, 0, 0]) && !found.is_face([-1, 2, 1]));
    let shell = found.shell().count();
    assert_eq!(shell, 4 * 5 * 3 - 2 * 3);
    assert!(found.shell().all(|(pos, _)| !found.is_interior(pos)));
}

#[test]
fn names_the_valves_on_its_faces() {
    let (low, high) = ([0, 0, 0], [4, 4, 4]);
    let mut world = World::tank(low, high);
    world.set([2, 2, 0], VALVE).set([4, 1, 3], VALVE);
    let found = tank_pattern()
        .find(&world, [2, 2, 0])
        .expect("a valve counts as a face block");
    let mut valves: Vec<_> = found
        .positions_matching(&world, &CellMatcher::Block(VALVE))
        .collect();
    valves.sort_unstable();
    assert_eq!(valves, [[2, 2, 0], [4, 1, 3]]);
}

#[test]
fn refuses_a_hole_a_wrong_face_or_a_filled_inside() {
    let (low, high) = ([0, 0, 0], [4, 4, 4]);
    let pattern = tank_pattern();
    assert!(pattern.find(&World::tank(low, high), low).is_some());

    let mut holed = World::tank(low, high);
    holed.set([0, 2, 0], AIR);
    assert!(
        pattern.find(&holed, [0, 0, 0]).is_none(),
        "an edge is missing"
    );

    let mut glass_edge = World::tank(low, high);
    glass_edge.set([0, 2, 0], GLASS);
    assert!(
        pattern.find(&glass_edge, low).is_none(),
        "an edge is glass, not casing"
    );

    let mut dirty = World::tank(low, high);
    dirty.set([2, 2, 0], DIRT);
    assert!(
        pattern.find(&dirty, low).is_none(),
        "a face block isn't in the tag"
    );

    let mut filled = World::tank(low, high);
    filled.set([2, 2, 2], DIRT);
    assert!(pattern.find(&filled, low).is_none(), "the inside isn't air");
}

#[test]
fn refuses_a_tank_outside_the_size_limits() {
    let small = World::tank([0, 0, 0], [2, 2, 2]);
    let at_least_four = CuboidPattern::new(
        [4, 4, 4],
        [18, 18, 18],
        CellMatcher::Block(CASING),
        CellMatcher::Tag(FACES_TAG.into()),
        CellMatcher::Air,
    )
    .expect("valid limits");
    assert!(at_least_four.find(&small, [0, 0, 0]).is_none());

    let long = World::tank([0, 0, 0], [6, 2, 2]);
    let at_most_five_wide = CuboidPattern::new(
        [3, 3, 3],
        [5, 18, 18],
        CellMatcher::Block(CASING),
        CellMatcher::Tag(FACES_TAG.into()),
        CellMatcher::Air,
    )
    .expect("valid limits");
    assert!(at_most_five_wide.find(&long, [0, 0, 0]).is_none());
    assert!(tank_pattern().find(&long, [0, 0, 0]).is_some());
}

#[test]
fn refuses_an_unreadable_cell_or_an_origin_off_the_shell() {
    let (low, high) = ([0, 0, 0], [3, 3, 3]);
    let pattern = tank_pattern();

    let mut unloaded = World::tank(low, high);
    unloaded.blocks.remove(&[1, 1, 1]);
    assert!(
        pattern.find(&unloaded, low).is_none(),
        "an inside cell can't be read"
    );

    let world = World::tank(low, high);
    assert!(
        pattern.find(&world, [1, 1, 1]).is_none(),
        "origin is inside"
    );
    assert!(
        pattern.find(&world, [-1, 0, 0]).is_none(),
        "origin is outside"
    );
    assert!(
        pattern.find(&world, [40, 0, 0]).is_none(),
        "origin isn't loaded"
    );

    let mut beside = World::tank(low, high);
    beside.blocks.remove(&[-1, 0, 0]);
    assert!(
        pattern.find(&beside, low).is_none(),
        "a block next to the frame can't be read, so the frame could go on there"
    );
}

/// An inside block that matches the frame or faces still isn't an origin, even when the
/// inside may hold anything.
#[test]
fn an_inside_block_is_no_origin_even_when_it_matches_the_shell() {
    let (low, high) = ([0, 0, 0], [2, 2, 2]);
    let mut world = World::tank(low, high);
    world.set([1, 1, 1], CASING);
    let pattern = CuboidPattern::new(
        [3, 3, 3],
        [18, 18, 18],
        CellMatcher::Block(CASING),
        CellMatcher::Tag(format!("#{FACES_TAG}")),
        CellMatcher::Any,
    )
    .expect("valid limits");
    assert!(pattern.find(&world, [1, 1, 1]).is_none());
    let found = pattern.find(&world, low).expect("found from a corner");
    assert!(found.is_interior([1, 1, 1]));
}

#[test]
fn a_frame_block_touching_from_outside_stretches_the_bounds() {
    let (low, high) = ([0, 0, 0], [3, 3, 3]);
    let mut world = World::tank(low, high);
    world.set([4, 0, 0], CASING).set([5, 0, 0], AIR);
    assert!(tank_pattern().find(&world, low).is_none());
}

#[test]
fn new_refuses_limits_it_cannot_search() {
    let build = |min, max| {
        CuboidPattern::new(
            min,
            max,
            CellMatcher::Any,
            CellMatcher::Any,
            CellMatcher::Air,
        )
    };
    assert_eq!(
        build([3, 2, 3], [9, 9, 9]),
        Err(CuboidError::TooSmall { axis: 1, side: 2 })
    );
    assert_eq!(
        build([3, 3, 3], [9, 9, CuboidPattern::MAX_SIDE + 1]),
        Err(CuboidError::TooLarge {
            axis: 2,
            side: CuboidPattern::MAX_SIDE + 1
        })
    );
    assert_eq!(
        build([10, 3, 3], [9, 9, 9]),
        Err(CuboidError::MinAboveMax {
            axis: 0,
            min: 10,
            max: 9
        })
    );
    let pattern = build([3, 4, 5], [6, 7, 8]).expect("valid limits");
    assert_eq!((pattern.min(), pattern.max()), ([3, 4, 5], [6, 7, 8]));
    assert!(
        CuboidError::TooSmall { axis: 1, side: 2 }
            .to_string()
            .contains("under 3")
    );
}

#[test]
fn find_level_returns_none_without_readable_blocks() {
    struct EmptyHost;
    impl Host for EmptyHost {}
    mod_api::impl_host_areas!(EmptyHost);

    let level = LevelRef::new(WorldEpoch(1), DimensionKey(0));
    assert!(
        tank_pattern()
            .find_level(level, &EmptyHost, [0, 64, 0])
            .is_none()
    );
}
