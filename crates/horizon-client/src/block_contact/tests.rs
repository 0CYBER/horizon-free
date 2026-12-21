use super::*;
#[test]
fn truncate_pending_discards_only_later_writes() {
    let _ = take_pending();
    let earlier = BlockPos::new(1, 64, 2);
    let later = BlockPos::new(3, 64, 4);
    landed(
        BlockStateId(10),
        earlier,
        vec![LandingWrite::DestroyBlock { drop: true }],
    );
    let mark = pending_len();
    landed(
        BlockStateId(20),
        later,
        vec![LandingWrite::DestroyBlock { drop: false }],
    );
    truncate_pending(mark);
    let kept = take_pending();
    assert_eq!(
        kept,
        vec![Pending::Landed(Landed {
            state: BlockStateId(10),
            position: earlier,
            writes: vec![LandingWrite::DestroyBlock { drop: true }],
        })]
    );
}

/// `checkInsideBlocks`' `isPrecise`: a long move, or the box at the target
/// touching the block.
#[test]
fn precision_follows_the_move_length_and_the_box() {
    use horizon_core::geometry::{Aabb, Vec3};
    let at = Aabb::new(Vec3::new(2.25, 2.0, 3.25), Vec3::new(2.75, 2.5, 3.75));
    let block = BlockPos::new(2, 2, 3);
    let from = Vec3::new(2.5, 2.0, 3.5);
    assert!(is_precise(from, from, at, block));
    assert!(!is_precise(from, from, at, BlockPos::new(1, 2, 3)));
    assert!(is_precise(
        Vec3::new(0.5, 2.0, 3.5),
        from,
        at,
        BlockPos::new(1, 2, 3)
    ));
}

/// `getEntityInsideCollisionShape`: powder snow is the whole block until
/// the entity falls faster than 2.5, then the 0.9-high falling shape; the
/// cauldrons' content top follows their level; tripwire and end portal
/// keep their thin shapes; everything else is the whole block.
#[test]
fn inside_shapes_follow_the_block_overrides() {
    use horizon_world::block_state_properties::BlockProperties;
    let at = BlockPos::new(3, 64, -2);
    let empty = BlockProperties::default();
    assert_eq!(
        entity_inside_shape("minecraft:powder_snow", &empty, 2.5, at),
        InsideShape::Full
    );
    let falling = entity_inside_shape("minecraft:powder_snow", &empty, 2.6, at);
    let InsideShape::Boxes(boxes) = &falling else {
        panic!("falling powder snow keeps its shape");
    };
    assert_eq!(boxes.len(), 1);
    assert_eq!(boxes[0].min_position().y, 64.0);
    assert_eq!(boxes[0].max_position().y, 64.0 + f64::from(0.9_f32));
    assert_eq!(boxes[0].min_position().x, 3.0);
    assert_eq!(boxes[0].max_position().z, -1.0);

    let mut level3 = BlockProperties::new();
    level3.insert("level".into(), "3".into());
    let InsideShape::Boxes(water) =
        entity_inside_shape("minecraft:water_cauldron", &level3, 0.0, at)
    else {
        panic!("a layered cauldron keeps its shape");
    };
    // Content top at level 3: (6 + 3*3) / 16 above the block's base.
    assert!(water.iter().any(
        |b| b.max_position().y == 64.0 + 15.0 / 16.0 && b.min_position().x == 3.0 + 2.0 / 16.0
    ));

    let mut attached = BlockProperties::new();
    attached.insert("attached".into(), "true".into());
    let InsideShape::Boxes(wire) = entity_inside_shape("minecraft:tripwire", &attached, 0.0, at)
    else {
        panic!("a tripwire keeps its shape");
    };
    assert_eq!(
        wire[0].max_position().y - wire[0].min_position().y,
        1.5 / 16.0
    );
    let InsideShape::Boxes(loose) = entity_inside_shape("minecraft:tripwire", &empty, 0.0, at)
    else {
        panic!("a loose tripwire keeps its shape");
    };
    assert_eq!(
        loose[0].max_position().y - loose[0].min_position().y,
        8.0 / 16.0
    );

    assert_eq!(
        entity_inside_shape("minecraft:stone", &empty, 9.0, at),
        InsideShape::Full
    );
}

/// A fall answer is clamped at zero and a non-finite one ignored; a bounce answer is
/// used unless one component is non-finite.
#[test]
fn landing_answers_are_checked() {
    use horizon_core::geometry::Vec3;
    assert_eq!(accepted_damage(-2.0, 3.0), 0.0);
    assert_eq!(accepted_damage(5.0, 3.0), 5.0);
    assert_eq!(accepted_damage(f32::NAN, 3.0), 3.0);
    let kept = Vec3::new(0.0, 0.8, 0.0);
    assert_eq!(
        accepted_movement(Vec3::new(0.0, 0.4, 0.0), kept),
        Vec3::new(0.0, 0.4, 0.0)
    );
    assert_eq!(
        accepted_movement(Vec3::new(0.0, f64::INFINITY, 0.0), kept),
        kept
    );
}

/// A walk over a named grid: what it visited, in the walk's order, block moments
/// and fluid moments apart.
#[derive(Default)]
struct Grid {
    blocks: std::collections::HashMap<[i32; 3], (BlockStateId, InsideShape, bool)>,
    fluid: std::collections::HashSet<[i32; 3]>,
    alive: bool,
    visits: Vec<(i32, [i32; 3], &'static str)>,
    /// How many blocks were written: the grid's `world_stamp`.
    writes: u64,
}
const STONE: BlockStateId = BlockStateId(1);
impl Grid {
    fn cell(&mut self, at: [i32; 3], shape: InsideShape, fluid: bool) -> &mut Self {
        self.writes += 1;
        self.blocks.insert(at, (STONE, shape, fluid));
        if fluid {
            self.fluid.insert(at);
        }
        self
    }
}
impl super::InsideWalk for Grid {
    type Error = ();
    fn bounds_at(&self, at: horizon_core::geometry::Vec3) -> horizon_core::geometry::Aabb {
        horizon_core::geometry::Aabb::new(
            at.subtract(horizon_core::geometry::Vec3::new(0.3, 0.0, 0.3)),
            at.add_vector(horizon_core::geometry::Vec3::new(0.3, 1.8, 0.3)),
        )
    }
    fn is_alive(&self) -> bool {
        self.alive
    }
    fn world_stamp(&self) -> Option<(usize, (u64, u64))> {
        Some((1, (7, self.writes)))
    }
    fn block(&self, at: BlockPos) -> BlockStateId {
        self.blocks
            .get(&[at.x, at.y, at.z])
            .map_or(BlockStateId(0), |(state, _, _)| *state)
    }
    fn is_air(&self, state: BlockStateId) -> bool {
        state == BlockStateId(0)
    }
    fn inside_shape(&mut self, state: BlockStateId, at: BlockPos) -> InsideShape {
        match self.blocks.get(&[at.x, at.y, at.z]) {
            Some((block, shape, _)) if *block == state => shape.clone(),
            _ => InsideShape::Full,
        }
    }
    fn collided_with_fluid(
        &self,
        at: BlockPos,
        _: horizon_core::geometry::Vec3,
        _: horizon_core::geometry::Vec3,
    ) -> bool {
        self.fluid.contains(&[at.x, at.y, at.z])
    }
    fn entity_inside(
        &mut self,
        at: BlockPos,
        _: BlockStateId,
        step: i32,
        precise: bool,
        _: &mut mod_api::InsideEffects,
    ) -> Result<(), ()> {
        self.visits.push((
            step,
            [at.x, at.y, at.z],
            if precise { "precise" } else { "rough" },
        ));
        Ok(())
    }
    fn fluid_inside(
        &mut self,
        at: BlockPos,
        step: i32,
        _: &mut mod_api::InsideEffects,
    ) -> Result<(), ()> {
        self.visits.push((step, [at.x, at.y, at.z], "fluid"));
        Ok(())
    }
}

fn records(from_to: [([f64; 3], [f64; 3]); 2]) -> [horizon_world::entity_move::MovementRecord; 2] {
    from_to.map(|(from, to)| horizon_world::entity_move::MovementRecord {
        from: horizon_core::geometry::Vec3::new(from[0], from[1], from[2]),
        to: horizon_core::geometry::Vec3::new(to[0], to[1], to[2]),
        original: None,
    })
}

fn walk(grid: &mut Grid, movements: &[horizon_world::entity_move::MovementRecord]) {
    let mut visited = crate::fast_hash::FxHashSet::default();
    super::sweep_movements(grid, movements, &mut visited, &mut Default::default()).unwrap();
}

/// The walk visits a straight move's blocks in move order, one step each, `precise`
/// when the box at the target touches the block.
#[test]
fn a_straight_move_visits_in_order() {
    let mut grid = Grid {
        alive: true,
        ..Grid::default()
    };
    for x in 1..=3 {
        grid.cell([x, 64, 1], InsideShape::Full, false);
    }
    walk(
        &mut grid,
        &records([
            ([0.5, 64.0, 1.5], [3.5, 64.0, 1.5]),
            ([0.5, 64.0, 1.5], [3.5, 64.0, 1.5]),
        ]),
    );
    // The move crosses three blocks, so it is `movedFar`: every block is precise.
    assert_eq!(
        grid.visits,
        vec![
            (1, [1, 64, 1], "precise"),
            (2, [2, 64, 1], "precise"),
            (3, [3, 64, 1], "precise"),
        ]
    );
}

/// A recorded original walks its axes in `axisStepOrder`: y first, then the longer
/// horizontal axis, with a fresh step per axis.
#[test]
fn an_axis_original_walks_y_first_then_the_longer_axis() {
    let mut grid = Grid {
        alive: true,
        ..Grid::default()
    };
    grid.cell([1, 64, 1], InsideShape::Full, false);
    grid.cell([1, 65, 1], InsideShape::Full, false);
    grid.cell([1, 66, 2], InsideShape::Full, false);
    let record = horizon_world::entity_move::MovementRecord {
        from: horizon_core::geometry::Vec3::new(1.5, 64.5, 1.5),
        to: horizon_core::geometry::Vec3::new(1.5, 66.5, 2.5),
        original: Some(horizon_core::geometry::Vec3::new(0.0, 2.0, 1.0)),
    };
    let mut visited = crate::fast_hash::FxHashSet::default();
    super::sweep_movements(&mut grid, &[record], &mut visited, &mut Default::default()).unwrap();
    assert_eq!(
        grid.visits,
        vec![
            (0, [1, 64, 1], "precise"),
            (0, [1, 65, 1], "precise"),
            (1, [1, 66, 2], "precise")
        ]
    );
}

/// Air is passed over, an empty shape is never inside, boxes sweep the move, and
/// one visited set covers every movement of the tick.
#[test]
fn shapes_decide_inside_and_visited_is_shared() {
    let mut grid = Grid {
        alive: true,
        ..Grid::default()
    };
    grid.cell([1, 64, 1], InsideShape::Empty, false);
    // A one-high top slab shape the standing box only reaches at the end.
    grid.cell(
        [2, 64, 1],
        InsideShape::Boxes(vec![horizon_core::geometry::Aabb::new(
            horizon_core::geometry::Vec3::new(2.0, 64.9, 1.0),
            horizon_core::geometry::Vec3::new(3.0, 65.0, 2.0),
        )]),
        false,
    );
    grid.cell([3, 64, 1], InsideShape::Full, false);
    // The way back crosses both again over the same visited set: nothing new.
    walk(
        &mut grid,
        &records([
            ([0.5, 64.0, 1.5], [3.5, 64.0, 1.5]),
            ([3.5, 64.0, 1.5], [0.5, 64.0, 1.5]),
        ]),
    );
    assert_eq!(
        grid.visits,
        vec![(2, [2, 64, 1], "precise"), (3, [3, 64, 1], "precise")]
    );
}

/// The block's moment and the fluid's each get their own step advance, block first,
/// and a dead entity stops the walk.
#[test]
fn fluid_advances_after_the_block_and_death_stops_the_walk() {
    let mut grid = Grid {
        alive: true,
        ..Grid::default()
    };
    grid.cell([1, 64, 1], InsideShape::Full, true);
    grid.cell([2, 64, 1], InsideShape::Full, false);
    walk(
        &mut grid,
        &records([
            ([0.5, 64.0, 1.5], [2.5, 64.0, 1.5]),
            ([0.5, 64.0, 1.5], [2.5, 64.0, 1.5]),
        ]),
    );
    assert_eq!(
        grid.visits,
        vec![
            (1, [1, 64, 1], "precise"),
            (1, [1, 64, 1], "fluid"),
            (2, [2, 64, 1], "precise"),
        ]
    );
    grid.alive = false;
    grid.visits.clear();
    walk(
        &mut grid,
        &records([
            ([0.5, 64.0, 1.5], [2.5, 64.0, 1.5]),
            ([0.5, 64.0, 1.5], [2.5, 64.0, 1.5]),
        ]),
    );
    assert!(grid.visits.is_empty(), "a dead entity is not walked");
}

/// A move over the 16-iteration budget ends with the target checked alone.
#[test]
fn an_exhausted_budget_checks_the_target_alone() {
    let mut grid = Grid {
        alive: true,
        ..Grid::default()
    };
    for x in 1..=20 {
        grid.cell([x, 64, 1], InsideShape::Full, false);
    }
    walk(
        &mut grid,
        &records([
            ([0.5, 64.0, 1.5], [20.5, 64.0, 1.5]),
            ([0.5, 64.0, 1.5], [20.5, 64.0, 1.5]),
        ]),
    );
    // The budget ran out mid-move: fifteen cells on the way, then the target
    // alone, and nothing between them.
    assert_eq!(grid.visits.len(), 16);
    assert_eq!(grid.visits[0], (1, [1, 64, 1], "precise"));
    assert_eq!(grid.visits[14], (15, [15, 64, 1], "precise"));
    assert_eq!(grid.visits[15], (0, [20, 64, 1], "precise"));
    assert!(
        !grid
            .visits
            .iter()
            .any(|&(_, p, _)| (16..20).contains(&p[0])),
        "nothing between the budget and the target is visited"
    );
}

fn walk_shared(
    grid: &mut Grid,
    movements: &[horizon_world::entity_move::MovementRecord],
    share: &mut super::Share<'_>,
) {
    let mut visited = crate::fast_hash::FxHashSet::default();
    super::sweep_movements_shared(
        grid,
        movements,
        &mut visited,
        &mut Default::default(),
        share,
    )
    .unwrap();
}

/// A grid with stone, a slab-like shape, a fluid and a column of blocks the walk crosses on a straight move, and
/// the moves over it: an axis original and a plain one.
fn shared_fixture() -> (Grid, Vec<horizon_world::entity_move::MovementRecord>) {
    let mut grid = Grid {
        alive: true,
        ..Grid::default()
    };
    for x in 1..=3 {
        grid.cell([x, 64, 1], InsideShape::Full, false);
    }
    grid.cell([2, 65, 1], InsideShape::Full, true);
    grid.cell([1, 66, 2], InsideShape::Empty, false);
    let moves = vec![
        horizon_world::entity_move::MovementRecord {
            from: horizon_core::geometry::Vec3::new(1.5, 64.5, 1.5),
            to: horizon_core::geometry::Vec3::new(1.5, 66.5, 2.5),
            original: Some(horizon_core::geometry::Vec3::new(0.0, 2.0, 1.0)),
        },
        horizon_world::entity_move::MovementRecord {
            from: horizon_core::geometry::Vec3::new(0.5, 64.0, 1.5),
            to: horizon_core::geometry::Vec3::new(3.5, 64.0, 1.5),
            original: None,
        },
    ];
    (grid, moves)
}

/// A sweep that takes the cells an earlier sweep of the same moves kept visits
/// exactly what a new sweep visits, in the same order with the same steps.
#[test]
fn a_replayed_sweep_visits_what_a_new_one_visits() {
    let (mut plain, moves) = shared_fixture();
    walk(&mut plain, &moves);
    assert!(!plain.visits.is_empty());
    let (mut shared, moves) = shared_fixture();
    let mut kept = Vec::new();
    walk_shared(&mut shared, &moves, &mut super::Share::Record(&mut kept));
    assert_eq!(shared.visits, plain.visits, "recording changes nothing");
    assert_eq!(
        kept.len(),
        3,
        "one kept call for each of the two axis steps and for the plain move"
    );
    shared.visits.clear();
    walk_shared(
        &mut shared,
        &moves,
        &mut super::Share::Replay {
            kept: &mut kept,
            next: 0,
        },
    );
    assert_eq!(shared.visits, plain.visits, "replaying visits the same");
}

/// Whatever the replayed cells were worked out from changing means they are not
/// taken: a block written between the sweeps, moves that are not the kept ones, an entity that died.
#[test]
fn a_replay_works_the_cells_out_again_when_what_they_came_from_changed() {
    // A block written (the grid's stamp moved): the new block is visited.
    let (mut grid, moves) = shared_fixture();
    let mut kept = Vec::new();
    walk_shared(&mut grid, &moves, &mut super::Share::Record(&mut kept));
    grid.cell([3, 65, 1], InsideShape::Full, false);
    grid.visits.clear();
    walk_shared(
        &mut grid,
        &moves,
        &mut super::Share::Replay {
            kept: &mut kept,
            next: 0,
        },
    );
    let (mut reference, _) = shared_fixture();
    reference.cell([3, 65, 1], InsideShape::Full, false);
    walk(&mut reference, &moves);
    assert_eq!(grid.visits, reference.visits, "a write is seen");
    // Other moves than the kept ones.
    let (mut grid, moves) = shared_fixture();
    let mut kept = Vec::new();
    walk_shared(&mut grid, &moves, &mut super::Share::Record(&mut kept));
    let other = &moves[1..];
    grid.visits.clear();
    walk_shared(
        &mut grid,
        other,
        &mut super::Share::Replay {
            kept: &mut kept,
            next: 0,
        },
    );
    let (mut reference, _) = shared_fixture();
    walk(&mut reference, other);
    assert_eq!(grid.visits, reference.visits, "other moves are swept anew");
    // Alive when kept, dead at the replay: nothing is visited, as a new sweep finds.
    let (mut grid, moves) = shared_fixture();
    let mut kept = Vec::new();
    walk_shared(&mut grid, &moves, &mut super::Share::Record(&mut kept));
    grid.alive = false;
    grid.visits.clear();
    walk_shared(
        &mut grid,
        &moves,
        &mut super::Share::Replay {
            kept: &mut kept,
            next: 0,
        },
    );
    assert!(grid.visits.is_empty(), "a dead entity is not walked");
    // Dead when kept, alive at the replay: the cells are worked out (nothing was kept as found).
    let (mut grid, moves) = shared_fixture();
    grid.alive = false;
    let mut kept = Vec::new();
    walk_shared(&mut grid, &moves, &mut super::Share::Record(&mut kept));
    grid.alive = true;
    walk_shared(
        &mut grid,
        &moves,
        &mut super::Share::Replay {
            kept: &mut kept,
            next: 0,
        },
    );
    let (mut reference, moves) = shared_fixture();
    walk(&mut reference, &moves);
    assert_eq!(grid.visits, reference.visits);
}

/// `finds_nothing` says "nothing" exactly where a sweep visits nothing: an empty
/// grid, a dead entity, and not where the fixture's blocks are.
#[test]
fn finds_nothing_agrees_with_a_sweep_that_visits() {
    let (mut grid, moves) = shared_fixture();
    assert!(!super::finds_nothing(&grid, &moves));
    walk(&mut grid, &moves);
    assert!(!grid.visits.is_empty());
    let empty = Grid {
        alive: true,
        ..Grid::default()
    };
    assert!(super::finds_nothing(&empty, &moves));
    let (mut dead, moves) = shared_fixture();
    dead.alive = false;
    assert!(super::finds_nothing(&dead, &moves));
    dead.visits.clear();
    walk(&mut dead, &moves);
    assert!(dead.visits.is_empty());
}

/// A quiet box holds for its own box and key while no block of the cells around it
/// may have changed (a write elsewhere, in another section of its column, leaves it), and not after a write in
/// them, for another box, key or block table.
#[test]
fn a_quiet_box_holds_until_a_block_around_it_is_written() {
    use crate::world::World;
    use horizon_core::geometry::{Aabb, Vec3};
    use std::sync::Arc;
    let mut w = World::new(BlockStateId(0), 0);
    for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        w.chunks
            .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
    }
    let bounds = Aabb::new(Vec3::new(5.7, 64.0, 5.7), Vec3::new(6.3, 65.8, 6.3));
    let (key, facts) = ([1, 2, 3], (9, 0));
    let mut quiet = super::QuietBox::learn(&w, bounds, key, facts).unwrap();
    assert!(quiet.holds(&w, bounds, key, facts));
    w.set(20, 64, 20, BlockStateId(1)).unwrap();
    assert!(
        quiet.holds(&w, bounds, key, facts),
        "a write in another chunk"
    );
    w.set(15, 120, 15, BlockStateId(1)).unwrap();
    assert!(
        quiet.holds(&w, bounds, key, facts),
        "a write in another section of its column"
    );
    let other = Aabb::new(Vec3::new(5.7, 64.0, 5.7), Vec3::new(6.3, 65.6, 6.3));
    assert!(!quiet.holds(&w, other, key, facts), "another box");
    assert!(
        !quiet.holds(&w, bounds, [1, 2, 4], facts),
        "another position"
    );
    assert!(
        !quiet.holds(&w, bounds, key, (10, 0)),
        "another block table"
    );
    // A block one cell beside the box, in the cells kept: the answer is gone.
    w.set(7, 65, 6, BlockStateId(1)).unwrap();
    assert!(
        !quiet.holds(&w, bounds, key, facts),
        "a write around the box"
    );
    // A box that is not a number is never kept.
    let nan = Aabb::new(Vec3::new(f64::NAN, 64.0, 5.7), Vec3::new(6.3, 65.8, 6.3));
    assert!(super::QuietBox::learn(&w, nan, key, facts).is_none());
}
