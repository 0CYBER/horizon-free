//! A mod block's item, fluid and energy faces follow its `facing` state (horizon-rust/horizon#22642): tables
//! written for the block facing north are turned for each state as vanilla turns the observer's north-facing
//! model (`assets/minecraft/blockstates/observer.json`: `east`/`south`/`west` by `y` 90/180/270, `up` by
//! `x` 270, `down` by `x` 90).
//!
//! Expected sides are read off those rotations, not from the code under test. The table puts the front on
//! north, the back on south, the top on up:
//!
//! | facing | front | back  | top   |
//! |--------|-------|-------|-------|
//! | north  | north | south | up    |
//! | east   | east  | west  | up    |
//! | south  | south | north | up    |
//! | west   | west  | east  | up    |
//! | up     | up    | down  | south |  (`x` 270: north to up, up to south)
//! | down   | down  | up    | north |  (`x` 90: north to down, up to north; vanilla's piston, authored
//!                                        facing up, is turned to north by `x` 90)
use super::{BlockEntity, Direction, ModContainer};
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game_at};
use horizon_client::chunk::Chunk;
use horizon_client::containers::{ModBlockEntity, ModBlockEntityFields};
use mod_api::{
    BlockStateProperty, BlockUpdateFlags, BlocksEvent, FLUIDS, FluidResource, FluidStack, Hooks,
    HostTransaction, ModEnergyBuffer, ModEntry, ModFluidTanks, Mods, Registrar,
    RegistrationContext,
};
use std::sync::Arc;

const MACHINE: &str = "faces_test:machine";
/// Turns with `facing` but has no such property: its tables stay, unturned.
const UNTURNABLE: &str = "faces_test:unturnable";
/// Has a `facing`, but only its item slots turn with it: energy and tanks stay fixed.
const SLOTS_ONLY: &str = "faces_test:slots_only";
const SIDES: [&str; 6] = ["down", "up", "north", "south", "west", "east"];

/// Front on north (slot/tank 0, energy in), back on south (1, energy out), top on up (2).
fn north_table<T: Default + Clone>(front: T, back: T, top: T) -> [T; 6] {
    let mut table: [T; 6] = Default::default();
    table[Direction::North as usize] = front;
    table[Direction::South as usize] = back;
    table[Direction::Up as usize] = top;
    table
}

/// A face table with these sides set.
fn table_of<T: Default + Clone>(sides: &[(Direction, T)]) -> [T; 6] {
    let mut table: [T; 6] = Default::default();
    for (side, value) in sides {
        table[*side as usize] = value.clone();
    }
    table
}

/// `block`'s state facing `facing`.
fn state_facing(
    registry: &horizon_world::registry::BlockRegistry,
    block: &str,
    facing: &str,
) -> u32 {
    (0..registry.len() as u32)
        .find(|&i| {
            registry
                .state(horizon_world::registry::BlockStateId(i))
                .is_some_and(|s| {
                    s.name == block
                        && s.properties.get("facing").map(String::as_str) == Some(facing)
                })
        })
        .unwrap_or_else(|| panic!("no {block} state facing {facing}"))
}

struct Machine;
#[mod_api::__subscriptions]
impl Hooks for Machine {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.block_entity_type("machine")
            .blocks(&[MACHINE, UNTURNABLE, SLOTS_ONLY])
            .build();
        for block in [MACHINE, UNTURNABLE, SLOTS_ONLY] {
            let key = r.block_key(block);
            r.block_container_facing(&key, "facing");
            if block != SLOTS_ONLY {
                r.block_energy_facing(&key, "facing");
            }
            r.block_container(
                &key,
                ModContainer {
                    slots: 3,
                    faces: north_table(vec![0], vec![1], vec![2]),
                    inputs: vec![0, 2],
                    outputs: vec![1],
                    menu: None,
                },
            );
            let mut tanks = ModFluidTanks::default();
            tanks.tanks = vec![1000, 1000, 1000];
            tanks.faces = north_table(vec![0], vec![1], vec![2]);
            tanks.inputs = vec![0, 1, 2];
            tanks.outputs = vec![0, 1, 2];
            tanks.facing = (block != SLOTS_ONLY).then(|| "facing".into());
            r.block_fluids(&key, tanks);
            r.block_energy(
                &key,
                ModEnergyBuffer {
                    capacity: 1000,
                    max_insert: 100,
                    max_extract: 100,
                    insert_faces: north_table(true, false, false),
                    extract_faces: north_table(false, true, false),
                },
            );
        }
    }
    fn blocks(&self, _: &RegistrationContext, event: &mut BlocksEvent<'_>) {
        for name in [MACHINE, SLOTS_ONLY] {
            let mut machine = mod_api::Block::new(name, "minecraft:stone");
            machine.state_properties.insert(
                "facing".into(),
                BlockStateProperty::Enum {
                    values: SIDES.map(String::from).to_vec(),
                },
            );
            machine
                .default_state
                .insert("facing".into(), "north".into());
            event.blocks.push(machine);
        }
        event
            .blocks
            .push(mod_api::Block::new(UNTURNABLE, "minecraft:stone"));
    }
}

#[test]
#[ignore = "daily"]
fn a_mod_blocks_faces_turn_with_its_facing_and_an_unturnable_one_keeps_them_fixed() {
    if run_fresh_cases(
        "game::machines::faces_follow_facing_tests::a_mod_blocks_faces_turn_with_its_facing_and_an_unturnable_one_keeps_them_fixed",
        "HORIZON_FACES_FACING_CHILD",
        &["faces"],
    ) {
        return;
    }
    let mods: Mods = vec![ModEntry::new("faces_test", Box::new(Machine))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let root = crate::game::mods::content_root(&base, &Default::default())
            .unwrap()
            .prepared()
            .to_path_buf();
        with_game_at(root, |game| {
            let containers = game.native_containers();
            let fluids = game.native_fluid_tables();
            let energy = game.native_energy_tables();
            let registry = &game.pack.assets.registry;
            // (facing, front, back, top), from the module table.
            use Direction::{Down, East, North, South, Up, West};
            let expected = [
                ("north", North, South, Up),
                ("east", East, West, Up),
                ("south", South, North, Up),
                ("west", West, East, Up),
                ("up", Up, Down, South),
                ("down", Down, Up, North),
            ];
            for (facing, front, back, top) in expected {
                let state = state_facing(registry, MACHINE, facing);
                let c = containers.get(&state).expect("the machine's slots");
                let f = fluids.get(&state).expect("the machine's tanks");
                let e = energy.get(&state).expect("the machine's energy");
                for side in Direction::ALL {
                    let (slots, inserts, extracts): (&[usize], bool, bool) = match side {
                        s if s == front => (&[0], true, false),
                        s if s == back => (&[1], false, true),
                        s if s == top => (&[2], false, false),
                        _ => (&[], false, false),
                    };
                    let at = format!("facing={facing}, side {side:?}");
                    assert_eq!(c.faces[side as usize], slots, "slots, {at}");
                    assert_eq!(f.faces[side as usize], slots, "tanks, {at}");
                    assert_eq!(e.insert_faces[side as usize], inserts, "energy in, {at}");
                    assert_eq!(e.extract_faces[side as usize], extracts, "energy out, {at}");
                }
            }
            // A block whose states have no `facing` keeps all three, with the faces as declared
            // (fixed to the world): its block entity's slots still scatter when it is broken.
            let unturnable = registry.default_state(UNTURNABLE).unwrap().0;
            let c = containers
                .get(&unturnable)
                .expect("the unturnable block's slots");
            let f = fluids
                .get(&unturnable)
                .expect("the unturnable block's tanks");
            let e = energy
                .get(&unturnable)
                .expect("the unturnable block's energy");
            for side in Direction::ALL {
                let (slots, inserts, extracts): (&[usize], bool, bool) = match side {
                    North => (&[0], true, false),
                    South => (&[1], false, true),
                    Up => (&[2], false, false),
                    _ => (&[], false, false),
                };
                let at = format!("unturnable, side {side:?}");
                assert_eq!(c.faces[side as usize], slots, "slots, {at}");
                assert_eq!(f.faces[side as usize], slots, "tanks, {at}");
                assert_eq!(e.insert_faces[side as usize], inserts, "energy in, {at}");
                assert_eq!(e.extract_faces[side as usize], extracts, "energy out, {at}");
            }

            // Only the slots turn: facing east, slot 0 is reached from the east, while energy still
            // goes in from the north and tank 0 is still there.
            let state = state_facing(registry, SLOTS_ONLY, "east");
            let c = containers
                .get(&state)
                .expect("the slots-only block's slots");
            let f = fluids.get(&state).expect("the slots-only block's tanks");
            let e = energy.get(&state).expect("the slots-only block's energy");
            assert_eq!(
                c.faces,
                table_of(&[(East, vec![0]), (West, vec![1]), (Up, vec![2])])
            );
            assert_eq!(
                f.faces,
                table_of(&[(North, vec![0]), (South, vec![1]), (Up, vec![2])])
            );
            assert_eq!(e.insert_faces, table_of(&[(North, true)]));
            assert_eq!(e.extract_faces, table_of(&[(South, true)]));

            // Through the game's FLUIDS capability: a machine facing east is filled at its front
            // from the east, into tank 0, and the back (west) reaches tank 1.
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.world.block_entities.set_mod_fluids(fluids);
            let level = game.level("minecraft:overworld").unwrap();
            let east =
                horizon_world::registry::BlockStateId(state_facing(registry, MACHINE, "east"));
            let pos = [0, 64, 0];
            assert_eq!(
                game.level_set_block(level, pos, east, BlockUpdateFlags::NEIGHBORS),
                Ok(true)
            );
            game.world.block_entities.insert(
                (0, 64, 0),
                BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    MACHINE.into(),
                    ModBlockEntityFields::default(),
                ))),
            );
            let water = FluidResource::of(&FluidStack::new(
                mod_api::__private::fluid_key("minecraft:water").unwrap(),
                1,
            ));
            let front = level
                .capability(game, &FLUIDS, pos, Some(mod_api::Direction::East))
                .unwrap();
            assert_eq!(
                game.transaction(|host, tx| Ok::<_, ()>(front.insert(host, tx, 0, &water, 300))),
                Ok(300)
            );
            // The whole block's view: tank 0 holds it, tank 1 (the back's) is still empty.
            let all = level.capability(game, &FLUIDS, pos, None).unwrap();
            assert_eq!(all.amount(game, 0), 300, "front: tank 0");
            assert_eq!(all.amount(game, 1), 0);
            let back = level
                .capability(game, &FLUIDS, pos, Some(mod_api::Direction::West))
                .unwrap();
            assert_eq!(back.size(game), 1);
            assert_eq!(back.amount(game, 0), 0, "the back reaches tank 1");
            let north = level
                .capability(game, &FLUIDS, pos, Some(mod_api::Direction::North))
                .unwrap();
            assert_eq!(
                north.size(game),
                0,
                "north is a side of an east-facing machine"
            );
        });
    });
}
