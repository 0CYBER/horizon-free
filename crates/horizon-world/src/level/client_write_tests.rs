use super::tests::{TestLevel, World, fixture};
use super::*;
use std::cell::RefCell;

#[derive(Debug, PartialEq)]
enum Notice {
    Remove { side_effects: bool },
    AfterRemoval,
    Notify,
    Neighbor(BlockPos),
    Output(BlockPos),
}

struct Observer {
    inner: TestLevel,
    notices: RefCell<Vec<Notice>>,
}

impl BlockEntityNeighbors for Observer {
    fn observe_block_entity_neighbor(&self, pos: BlockPos, _: BlockStateId, _: BlockPos) {
        self.notices.borrow_mut().push(Notice::Output(pos));
    }
}

impl LevelAccess for Observer {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.inner.block_state(pos)
    }
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
        self.inner.set_raw(pos, state)
    }
    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.inner.is_loaded(pos)
    }
    fn random(&mut self) -> &mut LegacyRandom {
        self.inner.random()
    }
    fn game_time(&self) -> i64 {
        self.inner.game_time()
    }
    fn is_client_side(&self) -> bool {
        self.inner.client_side
    }
    fn remove_block_entity(&mut self, _: BlockPos, _: BlockStateId, side_effects: bool) -> u8 {
        self.notices.get_mut().push(Notice::Remove { side_effects });
        0
    }
    fn affect_neighbors_after_removal(
        &self,
        _: BlockPos,
        _: BlockStateId,
        _: bool,
        _: &mut Vec<NeighbourUpdate>,
    ) {
        self.notices.borrow_mut().push(Notice::AfterRemoval);
    }
    fn neighbor_notify(&self, _: BlockPos, _: Option<Direction>) -> bool {
        self.notices.borrow_mut().push(Notice::Notify);
        false
    }
    fn observe_neighbor_changed(
        &mut self,
        _: &mut Ticks,
        pos: BlockPos,
        _: BlockStateId,
        _: BlockId,
        _: bool,
    ) -> bool {
        self.notices.borrow_mut().push(Notice::Neighbor(pos));
        false
    }
}

#[test]
#[ignore = "daily"]
fn replacement_keeps_client_shapes_but_only_notifies_on_the_server() {
    use Notice::*;
    let f = fixture();
    let b = &f.behaviours;
    let [comparator, stone, fence] = [
        "minecraft:comparator",
        "minecraft:stone",
        "minecraft:oak_fence",
    ]
    .map(|name| f.registry.default_state(name).unwrap());
    let pos = BlockPos::new(0, 1, 0);
    let west = pos.offset(-1, 0, 0);
    for client in [true, false] {
        let mut level = Observer {
            inner: TestLevel::new(b),
            notices: RefCell::default(),
        };
        level.inner.client_side = client;
        let mut ticks = Ticks::new(0);
        level.set_raw(west, fence);
        level.set_raw(pos, comparator);
        ticks.comparator_outputs.insert(pos, 9);
        // A piston move suppresses the diode's extra front updates, not the normal report.
        let flags = flags::UPDATE_ALL | flags::UPDATE_MOVE_BY_PISTON;
        assert!(b.set_block(&mut level, &mut ticks, pos, stone, flags));
        assert_eq!(level.block_state(pos), stone);
        assert!(b.table.bool(level.block_state(west), b.props.east));
        assert_eq!(
            ticks.comparator_outputs.get(&pos).copied(),
            client.then_some(9)
        );
        let notices = level.notices.take();
        if client {
            assert_eq!(
                notices,
                [Remove {
                    side_effects: false
                }]
            );
        } else {
            assert_eq!(
                notices,
                [
                    Remove { side_effects: true },
                    AfterRemoval,
                    Notify,
                    Neighbor(west),
                    Neighbor(pos.offset(1, 0, 0)),
                    Neighbor(pos.offset(0, -1, 0)),
                    Neighbor(pos.offset(0, 1, 0)),
                    Neighbor(pos.offset(0, 0, -1)),
                    Neighbor(pos.offset(0, 0, 1)),
                ]
            );
        }

        // Piston replay and block entities also ask for updates outside setBlock.
        let block = b.block(stone);
        let mut sim = b.sim(&mut level, &mut ticks);
        sim.update_neighbors_at(pos, block);
        sim.update_neighbors_at_oriented(pos, block, None);
        sim.update_neighbors_at_except(pos, block, Direction::Down);
        sim.update_neighbors_at_except_oriented(pos, block, Direction::Down, None);
        sim.neighbor_changed_at(pos, block);
        sim.neighbor_changed_full(stone, pos, block, false);
        sim.update_neighbour_for_output_signal(pos, block);
        let notices = level.notices.take();
        if client {
            assert!(notices.is_empty(), "{notices:?}");
        } else {
            assert!(notices.contains(&Notify));
            assert!(notices.contains(&Neighbor(pos)));
            assert!(notices.contains(&Output(west)));
        }
    }
}

#[test]
#[ignore = "daily"]
fn repeater_keeps_the_server_lock_but_still_checks_support() {
    let pos = BlockPos::new(0, 1, 0);
    let west = pos.offset(-1, 0, 0);
    for client in [true, false] {
        let mut w = World::new(fixture());
        w.level.client_side = client;
        w.floor(0, 1, "stone");
        w.put(pos, w.id("repeater", &[("locked", "true")]));
        w.put(
            west,
            w.id("repeater", &[("facing", "west"), ("powered", "true")]),
        );
        let b = w.b();
        assert!(w.set(west, b.air()));
        assert_eq!(b.table.bool(w.get(pos), b.props.locked), client);
        let state = w.get(pos);
        let unsupported = b.update_shape(
            &mut w.level,
            &mut w.ticks,
            state,
            pos,
            Direction::Down,
            pos.offset(0, -1, 0),
            b.air(),
        );
        assert!(b.is_air(unsupported));
    }
}

#[test]
#[ignore = "daily"]
fn wet_scaffolding_only_schedules_water_on_the_client() {
    let pos = BlockPos::new(0, 1, 0);
    for client in [true, false] {
        let mut w = World::new(fixture());
        w.level.client_side = client;
        let wet = w.id("scaffolding", &[("waterlogged", "true")]);
        w.put(pos, wet);
        let west = pos.offset(-1, 0, 0);
        w.put(west, w.id("stone", &[]));
        assert!(w.set(west, w.b().air()));
        assert_eq!(w.get(pos), wet);
        assert_eq!(w.ticks.has_block_tick(pos, w.b().block(wet)), !client);
        assert_eq!(w.ticks.fluids.count(), 1);
    }
}
