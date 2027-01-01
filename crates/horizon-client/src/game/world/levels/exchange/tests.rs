use super::*;
use crate::game::native_entity_refs::tests::{bind_local_player, with_game};
use horizon_client::{chunk::Chunk, containers::BlockEntity, items::ItemStack};
use horizon_core::{
    nbt::Tag,
    ticks::{ChunkTicks, LevelTicks, ScheduleResult, ScheduledTick, TickPriority, TickTypeId},
};
use horizon_world::fluid::FluidKind;
use mod_api::{Hooks, HostTransaction, ModEntry, ServerHost, ServerTickEvent};
use std::sync::{Arc, Mutex};

const A: [i32; 3] = [2, 80, 2];
const B: [i32; 3] = [8, 100, 8];
const SIZE: [i32; 3] = [5, 5, 5];

type Job = Box<dyn FnOnce(&mut dyn ServerHost) + Send>;

#[derive(Clone, Default)]
struct Driver(Arc<Mutex<Option<Job>>>);

#[mod_api::__subscriptions]
impl Hooks for Driver {
    fn server_tick(&self, host: &mut dyn ServerHost, _: &mut ServerTickEvent<'_>) {
        if let Some(job) = self.0.lock().unwrap().take() {
            job(host);
        }
    }
}

impl Driver {
    fn run<T: Send + 'static>(
        &self,
        game: &mut Game<'_>,
        job: impl FnOnce(&mut dyn ServerHost, LevelRef, LevelRef) -> T + Send + 'static,
    ) -> T {
        let reply = Arc::new(Mutex::new(None));
        let answer = reply.clone();
        *self.0.lock().unwrap() = Some(Box::new(move |host| {
            let a = host.level("minecraft:overworld").unwrap();
            let b = host.level("minecraft:the_nether").unwrap();
            *answer.lock().unwrap() = Some(job(host, a, b));
        }));
        game.native_lifecycle_server_tick_start(true);
        game.native_lifecycle_server_tick_end(false);
        reply.lock().unwrap().take().expect("server hook ran")
    }

    fn exchange(&self, game: &mut Game<'_>) -> Result<()> {
        self.run(game, |host, a, b| a.exchange_region(host, A, b, B, SIZE))
    }
    fn occupied(&self, game: &mut Game<'_>) -> (Result<bool>, Result<bool>) {
        self.run(game, |host, a, b| {
            (
                a.region_occupied(host, A, SIZE),
                b.region_occupied(host, B, SIZE),
            )
        })
    }
}

fn here(game: &mut Game<'_>, dim: Dim) {
    game.enter_level(dim).unwrap();
    assert_eq!(game.dim, dim);
}

fn load(game: &mut Game<'_>) {
    let mut chunk = Chunk::empty(0, 0);
    chunk.lit = true;
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
}

fn fixture(test: impl FnOnce(&mut Game<'_>, &Driver)) {
    let driver = Driver::default();
    let mods = vec![ModEntry::new("exchange", Box::new(driver.clone()))].into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            game.native_lifecycle.world_open_ready().unwrap();
            game.build_registries();
            game.set_allow_commands(true);
            game.world_root = game.save.root.clone();
            load(game);
            here(game, Dim::Nether);
            load(game);
            here(game, Dim::Overworld);
            test(game, &driver);
        })
    });
}

fn set(game: &mut Game<'_>, [x, y, z]: [i32; 3], name: &str) {
    let state = game.pack.assets.registry.default_state(name).unwrap();
    game.world
        .set_with_notification(x, y, z, state, false)
        .unwrap();
}

fn chest(game: &mut Game<'_>, at: [i32; 3], kind: &str, count: u32) {
    set(game, at, "minecraft:chest");
    let [x, y, z] = at;
    let mut slots = vec![None; 27];
    slots[4] = Some(ItemStack::new(kind, count));
    game.world
        .block_entities
        .insert((x, y, z), BlockEntity::Chest(slots));
    game.world
        .set_block_name((x, y, z), Some(Tag::String(kind.into())));
    game.world.with_chunk_extras((x, y, z), |saved| {
        saved.block_entity_sources.push((
            (x, y, z),
            Tag::compound([
                ("id", Tag::String("minecraft:chest".into())),
                ("x", Tag::Int(x)),
                ("y", Tag::Int(y)),
                ("z", Tag::Int(z)),
                ("unmodeled", Tag::Int(count as i32)),
            ]),
        ));
    });
}

fn check_chest(world: &World, [x, y, z]: [i32; 3], kind: &str, count: u32) {
    let at = (x, y, z);
    let Some(BlockEntity::Chest(items)) = world.block_entities.get(&at) else {
        panic!("no chest at {at:?}");
    };
    let item = items[4].as_ref().unwrap();
    assert_eq!((item.item.as_ref(), item.count), (kind, count));
    assert_eq!(items.iter().flatten().count(), 1);
    assert_eq!(world.block_name(at), Some(&Tag::String(kind.into())));
    let tag = world.block_entity_source(at).unwrap();
    assert_eq!(tag.get("unmodeled"), Some(&Tag::Int(count as i32)));
    assert_eq!(tag.get("x"), Some(&Tag::Int(x)));
    assert_eq!(tag.get("y"), Some(&Tag::Int(y)));
    assert_eq!(tag.get("z"), Some(&Tag::Int(z)));
}

fn tick(
    pos: [i32; 3],
    kind: TickTypeId,
    trigger_tick: i64,
    priority: TickPriority,
    sub_tick_order: i64,
) -> ScheduledTick {
    let [x, y, z] = pos;
    ScheduledTick {
        pos: BlockPos::new(x, y, z),
        kind,
        trigger_tick,
        priority,
        sub_tick_order,
    }
}

fn due(queue: &mut LevelTicks, now: i64) -> Vec<(BlockPos, TickTypeId, TickPriority)> {
    queue.begin_tick(now, 128, |_| true).unwrap();
    let mut result = Vec::new();
    while let Some(tick) = queue.next_tick().unwrap() {
        result.push((tick.pos, tick.kind, tick.priority));
    }
    queue.finish_tick().unwrap();
    result
}

#[test]
#[ignore = "daily"]
fn identical_chests_and_both_tick_queues_move_once_between_parked_levels() {
    fixture(|game, driver| {
        use TickPriority::{High, Low, Normal};
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:redstone_lamp")
            .unwrap();
        let lamp = TickTypeId(u32::from(game.res.behaviours().block(state).0));
        let water = TickTypeId(FluidKind::Water.tick_type_id());
        chest(game, A, "minecraft:diamond", 13);
        set(game, [4, 80, 3], "minecraft:gold_block");
        for (x, priority, order) in [
            (3, Normal, 21),
            (4, High, 23),
            (5, Normal, 20),
            (7, Low, 24),
        ] {
            set(game, [x, 80, 2], "minecraft:redstone_lamp");
            let scheduled = tick([x, 80, 2], lamp, 55, priority, order);
            assert_eq!(
                game.block_ticks.blocks.schedule(scheduled),
                ScheduleResult::Added
            );
        }
        let scheduled = tick([6, 80, 2], water, 60, Low, 17);
        assert_eq!(
            game.block_ticks.fluids.defer(scheduled),
            ScheduleResult::Added
        );
        game.world.modified.clear();
        here(game, Dim::Nether);
        chest(game, B, "minecraft:apple", 3);
        set(game, [10, 100, 9], "minecraft:stone");
        // Both boxes have a tick of the same kind at the same relative
        // position. Installing one before removing the other loses one.
        let reverse = tick([9, 100, 8], lamp, 75, Low, 3);
        assert_eq!(
            game.block_ticks.blocks.schedule(reverse),
            ScheduleResult::Added
        );
        let fluid = tick([12, 100, 8], water, 57, High, 4);
        assert_eq!(
            game.block_ticks.fluids.schedule(fluid),
            ScheduleResult::Added
        );
        game.world.modified.clear();
        here(game, Dim::End);
        assert_eq!(driver.occupied(game), (Ok(false), Ok(false)));
        assert_eq!(driver.exchange(game), Ok(()));
        assert_eq!(game.dim, Dim::End);
        here(game, Dim::Overworld);
        check_chest(&game.world, A, "minecraft:apple", 3);
        assert_eq!(
            game.world.block(4, 80, 3),
            game.pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
        );
        assert!(game.world.modified.contains(&(0, 0)));
        assert_eq!(
            due(&mut game.block_ticks.blocks, 55),
            [(BlockPos::new(7, 80, 2), lamp, Low)]
        );
        assert_eq!(
            due(&mut game.block_ticks.blocks, 75),
            [(BlockPos::new(3, 80, 2), lamp, Low)]
        );
        assert_eq!(
            due(&mut game.block_ticks.fluids, 57),
            [(BlockPos::new(6, 80, 2), water, High)]
        );
        game.block_ticks.fluids.wake_deferred();
        assert!(due(&mut game.block_ticks.fluids, 100).is_empty());
        here(game, Dim::Nether);
        check_chest(&game.world, B, "minecraft:diamond", 13);
        assert_eq!(
            game.world.block(10, 100, 9),
            game.pack
                .assets
                .registry
                .default_state("minecraft:gold_block")
                .unwrap()
        );
        assert!(game.world.modified.contains(&(0, 0)));
        assert!(due(&mut game.block_ticks.blocks, 54).is_empty());
        assert_eq!(
            due(&mut game.block_ticks.blocks, 55),
            [
                (BlockPos::new(10, 100, 8), lamp, High),
                (BlockPos::new(11, 100, 8), lamp, Normal),
                (BlockPos::new(9, 100, 8), lamp, Normal),
            ]
        );
        assert!(due(&mut game.block_ticks.blocks, 100).is_empty());
        assert!(due(&mut game.block_ticks.fluids, 100).is_empty());
        game.block_ticks.fluids.wake_deferred();
        assert_eq!(
            due(&mut game.block_ticks.fluids, 100),
            [(BlockPos::new(12, 100, 8), water, Low)]
        );
        assert!(due(&mut game.block_ticks.fluids, 100).is_empty());
    });
}

fn animal(game: &mut Game<'_>, id: u32, at: Vec3, mount: Option<u32>) {
    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
    let mut mob = Mob::new(id, kind, at, 0.0);
    mob.extra.mount = mount;
    game.mobs.push(mob);
    game.persist.uuids.insert(id, [7, 6, 5, id as i32]);
    game.next_entity = game.next_entity.max(id);
    game.native_joins_flush(false, 0);
}

#[test]
#[ignore = "daily"]
fn a_transferred_pig_cannot_resume_a_deferred_search_in_its_new_level() {
    use horizon_client::{join_seq::RestoreOrder, mobs::blocks_changed};

    fixture(|game, driver| {
        // Keep the old target reachable from the arrival spot so a stale
        // search would actually start the pig walking in the new level.
        for dim in [Dim::Nether, Dim::Overworld] {
            here(game, dim);
            for x in 1..=12 {
                for z in 2..=12 {
                    set(game, [x, 80, z], "minecraft:stone");
                }
            }
        }
        game.world.game_time = 10;
        animal(game, 21, Vec3::new(3.5, 81., 4.5), None);
        let mut mobs = game.mobs.lift();
        let pig = &mut mobs[0];
        let w = game.mob_world_base(&[]);
        pig.on_ground = true;
        assert!(pig.nav_move_to(&w, [10.5, 81., 4.5], 1.0));
        let near = [6, 81, 4];
        assert!(pig.should_recompute_path(near));
        // A collision change within the 20-tick cooldown defers the
        // search. A navigation tick at the same time leaves it pending.
        blocks_changed(pig, &w, &[(near, w.game_time)]);
        pig.nav_tick(&w);
        pig.move_control_tick(&w, &mut Vec::new());
        assert!(pig.ai.nav.is_in_progress());
        assert!(!pig.should_recompute_path(near));
        game.mobs.restore(mobs, RestoreOrder::SurvivorsFirst);

        assert_eq!(
            driver.run(game, |host, a, b| a.exchange_region(
                host,
                A,
                b,
                [8, 80, 8],
                SIZE
            )),
            Ok(())
        );
        here(game, Dim::Nether);
        game.world.game_time = 31;
        let mut mobs = game.mobs.lift();
        let pig = &mut mobs[0];
        let w = game.mob_world_base(&[]);
        pig.nav_tick(&w);
        assert!(pig.ai.nav.is_done());
        assert!(!pig.ai.mov.has_wanted());

        // A supplied route does not replace the last searched target.
        // Changes must be heard again, without reviving that old target.
        let route = [[9.5, 81., 10.5], [9.5, 81., 9.5], [9.5, 81., 8.5]];
        assert!(pig.nav_move_to_supplied(&w, &route, 1.0));
        let near = [9, 81, 9];
        assert!(pig.should_recompute_path(near));
        blocks_changed(pig, &w, &[(near, w.game_time)]);
        pig.nav_tick(&w);
        assert_eq!(pig.ai.nav.path.as_ref().unwrap().target, [9, 81, 8]);
        game.mobs.restore(mobs, RestoreOrder::SurvivorsFirst);
    });
}

#[test]
#[ignore = "daily"]
fn passenger_groups_move_together_with_stable_identity_and_items_travel_back() {
    fixture(|game, driver| {
        animal(game, 21, Vec3::new(3.25, 81., 4.5), None);
        animal(game, 22, Vec3::new(3.25, 82., 4.5), Some(21));
        // A rider's body is entirely outside this smaller box. The vehicle
        // alone cannot be exchanged even though its whole body would fit.
        assert_eq!(
            driver.run(game, |host, a, b| a.exchange_region(
                host,
                A,
                b,
                B,
                [5, 2, 5]
            )),
            Err(Error::Occupied)
        );
        assert_eq!(driver.occupied(game), (Ok(true), Ok(false)));
        here(game, Dim::Nether);
        assert!(game.run_command(
            r#"summon item 11.25 101 10.5 {Item:{id:"minecraft:emerald",count:4},NoGravity:1b}"#
        ));
        let item = game.dropped[0].id;
        game.native_joins_flush(false, 0);
        here(game, Dim::Overworld);
        assert_eq!(driver.occupied(game), (Ok(true), Ok(true)));
        assert_eq!(driver.exchange(game), Ok(()));
        game.native_joins_flush(false, 0);
        assert!(game.mobs.is_empty());
        assert_eq!(game.dropped.len(), 1);
        assert_eq!(game.dropped[0].id, item);
        assert_eq!(game.dropped[0].stack.count, 4);
        assert_eq!(game.dropped[0].position, Vec3::new(5.25, 81., 4.5));
        assert!(game.entity(21).is_none());
        here(game, Dim::Nether);
        game.native_joins_flush(false, 0);
        assert!(game.dropped.is_empty());
        assert_eq!(game.mobs.len(), 2);
        let rider = game.mobs.iter().find(|m| m.id == 22).unwrap();
        assert_eq!(rider.extra.mount, Some(21));
        assert_eq!(rider.position, Vec3::new(9.25, 102., 10.5));
        assert_eq!(game.persist.uuids.get(&22), Some(&[7, 6, 5, 22]));
        assert!(game.entity(21).is_some());
        assert_eq!(driver.exchange(game), Ok(()));
        assert!(game.mobs.is_empty());
        assert_eq!(game.dropped.len(), 1);
        here(game, Dim::Overworld);
        assert!(game.dropped.is_empty());
        assert_eq!(game.mobs.len(), 2);
        assert_eq!(
            game.mobs.iter().find(|m| m.id == 21).unwrap().position,
            Vec3::new(3.25, 81., 4.5)
        );
        assert_eq!(
            game.mobs.iter().find(|m| m.id == 22).unwrap().extra.mount,
            Some(21)
        );
    });
}

#[test]
#[ignore = "daily"]
fn refused_exchanges_preserve_occupied_and_unavailable_regions() {
    fixture(|game, driver| {
        let current = game.level("minecraft:overworld").unwrap();
        assert_eq!(
            current.region_occupied(game, A, SIZE),
            Err(Error::Unavailable)
        );
        chest(game, A, "minecraft:diamond", 9);
        let scheduled = tick(
            [4, 80, 2],
            TickTypeId(FluidKind::Water.tick_type_id()),
            99,
            TickPriority::Normal,
            3,
        );
        assert_eq!(
            game.block_ticks.fluids.schedule(scheduled),
            ScheduleResult::Added
        );
        here(game, Dim::Nether);
        chest(game, B, "minecraft:apple", 2);
        here(game, Dim::Overworld);
        driver.run(game, |host, a, b| {
            let stale = LevelRef::with_generation(a.epoch(), b.dimension(), 5);
            assert_eq!(stale.region_occupied(host, B, SIZE), Err(Error::Stale));
            assert_eq!(
                a.exchange_region(host, A, a, B, SIZE),
                Err(Error::SameLevel)
            );
            assert_eq!(
                a.exchange_region(host, A, b, B, [0, 1, 1]),
                Err(Error::InvalidBounds)
            );
            assert_eq!(
                b.region_occupied(host, [i32::MAX, 0, 0], SIZE),
                Err(Error::InvalidBounds)
            );
            assert_eq!(
                b.region_occupied(host, [8, -1, 8], SIZE),
                Err(Error::InvalidBounds)
            );
            assert_eq!(
                a.exchange_region(host, A, b, B, [64, 64, 64]),
                Err(Error::BudgetExceeded)
            );
            assert_eq!(
                b.region_occupied(host, [16, 100, 8], SIZE),
                Err(Error::NotLoaded)
            );
            assert_eq!(
                a.exchange_region(host, A, b, [16, 100, 8], SIZE),
                Err(Error::NotLoaded)
            );
            let result: Result<()> =
                host.transaction(|host, _| a.exchange_region(host, A, b, B, SIZE));
            assert_eq!(result, Err(Error::Busy));
        });
        game.levels.request_save(Dim::Nether);
        assert_eq!(driver.exchange(game), Err(Error::Busy));
        assert!(game.levels.save_pending(Dim::Nether));
        game.levels.cancel_requested_save(Dim::Nether);
        // The second box's saved fluid list contains a repeated key. Both
        // entries must survive a refusal, including before lazy unpack.
        let key = ChunkPos::new(0, 0);
        let parked = game.levels.parked_mut(Dim::Nether).unwrap();
        let original = parked.block_ticks.fluids.remove_chunk(key).unwrap();
        let repeated = tick([10, 100, 8], scheduled.kind, 82, TickPriority::High, 7).saved(2);
        parked
            .block_ticks
            .fluids
            .add_chunk(key, ChunkTicks::from_saved(vec![repeated; 2]))
            .unwrap();
        assert_eq!(driver.exchange(game), Err(Error::NotLoaded));
        game.levels
            .parked_mut(Dim::Nether)
            .unwrap()
            .block_ticks
            .fluids
            .unpack_chunk(key, 2);
        assert_eq!(driver.exchange(game), Err(Error::Unsupported));
        let parked = game.levels.parked_mut(Dim::Nether).unwrap();
        assert_eq!(
            parked.block_ticks.fluids.remove_chunk(key).unwrap().pack(2),
            [repeated; 2]
        );
        parked.block_ticks.fluids.add_chunk(key, original).unwrap();
        // State of a ringing bell lives outside the movable holder.
        here(game, Dim::Nether);
        set(game, [10, 100, 8], "minecraft:bell");
        game.world
            .block_entities
            .insert((10, 100, 8), BlockEntity::Bell);
        here(game, Dim::Overworld);
        assert_eq!(driver.exchange(game), Err(Error::Unsupported));
        check_chest(&game.world, A, "minecraft:diamond", 9);
        here(game, Dim::Nether);
        game.world.block_entities.remove(&(10, 100, 8));
        set(game, [10, 100, 8], "minecraft:air");
        here(game, Dim::Overworld);
        bind_local_player(game, 5, 5);
        let player = game.player.as_mut().unwrap();
        player.position = Vec3::new(2., 81., 4.);
        player.spectator = true;
        assert_eq!(driver.occupied(game), (Ok(true), Ok(false)));
        assert_eq!(driver.exchange(game), Err(Error::Occupied));
        game.player.as_mut().unwrap().position = Vec3::ZERO;
        let parked = game.levels.parked_mut(Dim::Nether).unwrap();
        parked.block_activity.lid_openers.insert((8, 100, 8), 1);
        assert_eq!(driver.exchange(game), Err(Error::Busy));
        let parked = game.levels.parked_mut(Dim::Nether).unwrap();
        parked.block_activity.lid_openers.clear();
        parked
            .block_ticks
            .blocks
            .begin_tick(0, 1, |_| true)
            .unwrap();
        assert_eq!(driver.exchange(game), Err(Error::Busy));
        let parked = game.levels.parked_mut(Dim::Nether).unwrap();
        parked.block_ticks.blocks.finish_tick().unwrap();
        parked.world.entities_pending.insert((0, 0));
        assert_eq!(driver.occupied(game), (Ok(false), Err(Error::NotLoaded)));
        assert_eq!(driver.exchange(game), Err(Error::NotLoaded));
        game.levels
            .parked_mut(Dim::Nether)
            .unwrap()
            .world
            .entities_pending
            .remove(&(0, 0));
        animal(game, 21, Vec3::new(3.25, 81., 4.5), None);
        game.persist.unsaved.insert(21);
        assert_eq!(driver.exchange(game), Err(Error::Busy));
        game.persist.unsaved.remove(&21);
        here(game, Dim::Nether);
        // The second level holds the traveller's identity outside either box.
        animal(game, 32, Vec3::new(14., 100., 14.), None);
        game.persist.uuids.insert(32, [7, 6, 5, 21]);
        assert_eq!(driver.exchange(game), Err(Error::IdentityConflict));
        game.persist.uuids.insert(32, [7, 6, 5, 32]);
        assert!(game.run_command("summon armor_stand 9.5 101 9.5"));
        here(game, Dim::Overworld);
        assert_eq!(driver.occupied(game), (Ok(true), Ok(true)));
        assert_eq!(driver.exchange(game), Err(Error::Occupied));
        let parked = &game.levels.parked[&Dim::Nether];
        assert_eq!(parked.armor_stands.len(), 1);
        assert_eq!(parked.mobs.len(), 1);
        assert_eq!(game.mobs[0].id, 21);
        check_chest(&game.world, A, "minecraft:diamond", 9);
        check_chest(&parked.world, B, "minecraft:apple", 2);
        assert_eq!(
            due(&mut game.block_ticks.fluids, 99),
            [(scheduled.pos, scheduled.kind, TickPriority::Normal)]
        );
    });
}

#[test]
#[ignore = "daily"]
fn items_needing_a_third_record_wait_and_persist_only_at_the_destination() {
    fn on_disk(game: &mut Game<'_>, x: i32) -> Vec<Tag> {
        game.save_entities(true).unwrap();
        game.save.flush_durable().unwrap();
        SaveDir::new(game.save.root.clone(), game.world.shape)
            .try_load_entities(x, 0)
            .unwrap()
    }

    fixture(|game, driver| {
        game.world
            .chunks
            .insert((1, 0), Arc::new(Chunk::empty(1, 0)));
        assert!(game.run_command(
            r#"summon item 19.25 81 4.5 {Item:{id:"minecraft:emerald",count:4},NoGravity:1b}"#
        ));
        game.native_joins_flush(false, 0);
        let before = on_disk(game, 1);
        assert_eq!(before.len(), 1);
        let uuid = horizon_client::entity_nbt::uuid(&before[0]).unwrap();

        // The entity now fits in A, but the only saved copy is in a
        // third column which the exchange will not rewrite.
        game.dropped[0].position.x = 3.25;
        assert_eq!(driver.exchange(game), Err(Error::Busy));
        assert_eq!(game.dropped[0].stack.count, 4);
        assert!(on_disk(game, 1).is_empty());
        assert_eq!(driver.exchange(game), Ok(()));
        assert!(on_disk(game, 0).is_empty());
        here(game, Dim::Nether);
        let after = on_disk(game, 0);
        assert_eq!(after.len(), 1);
        assert_eq!(horizon_client::entity_nbt::uuid(&after[0]), Some(uuid));
        let stack = after[0].get("Item").unwrap();
        assert_eq!(
            stack.get("id"),
            Some(&Tag::String("minecraft:emerald".into()))
        );
        assert_eq!(stack.get("count"), Some(&Tag::Int(4)));
    });
}
