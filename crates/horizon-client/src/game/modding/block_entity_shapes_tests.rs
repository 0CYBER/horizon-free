#![cfg(test)]
//! `BlockEntityRef::set_shapes`: a `shapes_from_block_entity` block's outline and collision,
//! published by its block entity, and every reader that takes them.
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game_at};
use horizon_client::chunk::Chunk;
use horizon_client::collisions::{SceneCollisions, no_collision_empty};
use horizon_client::containers::{BlockEntity, ModBlockEntity};
use horizon_core::geometry::{Aabb, Vec3};
use mod_api::{
    BlockEntityPart, BlockEntityRef, BlockEntityShapes, BlockEntityShapesError as E,
    BlockEntityTickEvent, BlockPart, Hooks, HostTransaction, ModEntry, Mods, Registrar, ServerHost,
};
use std::sync::{Arc, Mutex};

const PANEL: &str = "shape_test:panel";
/// Owned by the same block entity type, without the flag.
const PLAIN: &str = "shape_test:plain";
/// Flagged, on a template whose outline the random offset moves (a dandelion's).
const FLOWER: &str = "shape_test:flower";
/// Flagged, a full block declaring half-height collision.
const LOW: &str = "shape_test:low";

/// What the panel's own tick publishes, and what each publish answered.
static TICK_HANDLE: Mutex<Option<BlockEntityRef>> = Mutex::new(None);
static TICK_PLAN: Mutex<Vec<(Option<f64>, bool)>> = Mutex::new(Vec::new());
static TICK_ANSWERS: Mutex<Vec<Result<bool, E>>> = Mutex::new(Vec::new());

struct Ticker;
#[mod_api::horizon_part]
impl BlockPart for Ticker {}
#[mod_api::horizon_part]
impl BlockEntityPart for Ticker {
    /// Publishes each planned height (None: a clear) from the entity's own tick, through the
    /// handle it kept; `abort` publishes inside a transaction that aborts.
    fn block_entity_tick(&self, host: &mut dyn ServerHost, _: &mut BlockEntityTickEvent<'_>) {
        let Some(entity) = *TICK_HANDLE.lock().unwrap() else {
            return;
        };
        for (height, abort) in std::mem::take(&mut *TICK_PLAN.lock().unwrap()) {
            let mut answer = None;
            let _ = host.transaction(|host, _| {
                answer = Some(entity.set_shapes(host, height.map(slab)));
                if abort { Err(()) } else { Ok(()) }
            });
            TICK_ANSWERS.lock().unwrap().push(answer.unwrap());
        }
    }
}

struct Fixture;
#[mod_api::__subscriptions]
impl Hooks for Fixture {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let kind = r
            .block_entity_type("panel")
            .blocks(&[PANEL, PLAIN, FLOWER, LOW])
            .build();
        r.block_entity_part(&kind, Ticker).unwrap();
    }
    fn blocks(&self, _: &mod_api::RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
        let mut panel = mod_api::Block::new(PANEL, "minecraft:stone");
        panel.shapes_from_block_entity = true;
        event.blocks.push(panel);
        event
            .blocks
            .push(mod_api::Block::new(PLAIN, "minecraft:stone"));
        let mut flower = mod_api::Block::new(FLOWER, "minecraft:dandelion");
        flower.shapes_from_block_entity = true;
        event.blocks.push(flower);
        let mut low = mod_api::Block::new(LOW, "minecraft:stone");
        low.shapes_from_block_entity = true;
        low.collision_shapes = Some(mod_api::BlockShapes {
            properties: Vec::new(),
            values: Default::default(),
            default: Some(vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]),
        });
        event.blocks.push(low);
    }
}

/// A slab of `height` sixteenths, as both lists.
fn slab(height: f64) -> BlockEntityShapes {
    let b = [0.0, 0.0, 0.0, 1.0, height / 16.0, 1.0];
    BlockEntityShapes::new(vec![b], vec![b])
}

fn publish(
    host: &mut dyn ServerHost,
    entity: mod_api::BlockEntityRef,
    shapes: Option<BlockEntityShapes>,
) -> Result<bool, E> {
    let mut out = None;
    host.transaction(|host, _| {
        out = Some(entity.set_shapes(host, shapes));
        Ok::<_, ()>(())
    })
    .unwrap();
    out.unwrap()
}

#[test]
#[ignore = "daily"]
fn a_published_shape_is_what_collision_the_outline_and_the_push_out_read() {
    const NAME: &str = "game::block_entity_shapes_tests::a_published_shape_is_what_collision_the_outline_and_the_push_out_read";
    if run_fresh_cases(
        NAME,
        "HORIZON_BLOCK_ENTITY_SHAPES_CHILD",
        &["shapes", "tick", "parked"],
    ) {
        return;
    }
    let mods: Mods = vec![ModEntry::new("shape_test", Box::new(Fixture))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        mod_api::__private::mark_game_thread();
        let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let root = crate::game::mods::content_root(&base, &Default::default())
            .unwrap()
            .prepared()
            .to_path_buf();
        with_game_at(root, |game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let (panel, plain, flower, low) = (
                registry.default_state(PANEL).unwrap(),
                registry.default_state(PLAIN).unwrap(),
                registry.default_state(FLOWER).unwrap(),
                registry.default_state(LOW).unwrap(),
            );
            // Half published at x 1; a panel that never publishes at x 3; the unflagged block at x 5.
            let (half, unpublished, unflagged) = ((1, 64, 1), (3, 64, 1), (5, 64, 1));
            for ((x, y, z), state) in [(half, panel), (unpublished, panel), (unflagged, plain)] {
                game.world.set(x, y, z, state).unwrap();
                game.world.block_entities.insert(
                    (x, y, z),
                    BlockEntity::Mod(Box::new(ModBlockEntity::new(
                        "shape_test:panel".into(),
                        Default::default(),
                    ))),
                );
            }
            let level = game.level("minecraft:overworld").unwrap();
            let handle = |game: &mut crate::game::Game<'_>, (x, y, z): (i32, i32, i32)| {
                game.block_entity(level, [x, y, z]).unwrap()
            };
            match std::env::var("HORIZON_BLOCK_ENTITY_SHAPES_CHILD").as_deref() {
                Ok("tick") => {
                    let entity = handle(game, half);
                    return tick_case(game, entity, half);
                }
                Ok("parked") => return parked_case(game, panel, half),
                _ => {}
            }

            // The checks: refused by name, never clamped, nothing stored.
            let entity = handle(game, half);
            let too_many = BlockEntityShapes::new(vec![[0.0; 6]; 65], vec![]);
            assert_eq!(
                publish(game, entity, Some(too_many)),
                Err(E::TooManyBoxes {
                    collision: false,
                    count: 65,
                    limit: 64
                })
            );
            let nan = BlockEntityShapes::new(vec![], vec![[0.0, f64::NAN, 0.0, 1.0, 1.0, 1.0]]);
            assert_eq!(
                publish(game, entity, Some(nan)),
                Err(E::NotFinite {
                    collision: true,
                    index: 0
                })
            );
            let inverted = BlockEntityShapes::new(vec![], vec![[0.0, 0.6, 0.0, 1.0, 0.5, 1.0]]);
            assert_eq!(
                publish(game, entity, Some(inverted)),
                Err(E::InvertedBox {
                    collision: true,
                    index: 0
                })
            );
            let other = handle(game, unflagged);
            assert_eq!(publish(game, other, Some(slab(8.0))), Err(E::NotDeclared));

            // Published, then the same again: nothing changed.
            assert_eq!(publish(game, entity, Some(slab(8.0))), Ok(true));
            assert_eq!(publish(game, entity, Some(slab(8.0))), Ok(false));

            assert!(!free(game, half, 0.1), "below 8/16 the half panel collides");
            assert!(
                free(game, half, 0.6),
                "above 8/16 it is open: what it published"
            );
            assert!(
                !free(game, unpublished, 0.6),
                "unpublished: its declared full cube"
            );

            // The outline the crosshair picks and the selection box draws.
            assert_eq!(top(game, half), 64.5, "the published outline");
            assert_eq!(top(game, unpublished), 65.0, "the declared outline");

            // Standing on the half panel is not standing in a wall (`moveTowardsClosestSpace`).
            let nudge = |game: &crate::game::Game<'_>, x: f64| {
                let body =
                    horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(x, 64.5, 1.5))
                        .unwrap();
                crate::game::closest_space_nudge(&body, &game.world, &suffocating(game), &[])
            };
            assert_eq!(nudge(game, 1.5), [None, None], "on the half panel, no push");
            assert_ne!(
                nudge(game, 3.5),
                [None, None],
                "in the unpublished panel, pushed out"
            );

            // Saved with the block entity and read back from the save.
            let BlockEntity::Mod(saved) = &game.world.block_entities.get(&half).unwrap() else {
                unreachable!()
            };
            let tag = horizon_client::save::block_entity_encode::encode(
                half,
                &BlockEntity::Mod(saved.clone()),
                PANEL,
            );
            let (_, loaded) = horizon_client::save::decode_block_entity(&tag).unwrap();
            let BlockEntity::Mod(loaded) = loaded else {
                unreachable!()
            };
            assert_eq!(loaded.shapes(), saved.shapes(), "saved and loaded");
            assert!(
                !loaded
                    .nbt
                    .contains_key(&horizon_client::containers::SHAPES_KEY.into()),
                "beside the mod's data, never in it"
            );

            // Shapes left on a block entity whose block no longer takes them (a later version of
            // the mod dropped the flag; the save kept them) decide nothing: the push-out reads the
            // declared full cube, as collision and the outline do.
            assert_ne!(
                nudge(game, 5.5),
                [None, None],
                "the unflagged block, pushed out"
            );
            game.world
                .block_entities
                .insert(unflagged, BlockEntity::Mod(loaded.clone()));
            assert!(
                loaded.shapes().is_some(),
                "the stale half-height shape is there"
            );
            assert_ne!(
                nudge(game, 5.5),
                [None, None],
                "a stale shape on an unflagged block: still pushed out"
            );
            assert!(
                !free(game, unflagged, 0.6),
                "and its declared full cube collides"
            );
            game.world.block_entities.insert(
                unflagged,
                BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    "shape_test:panel".into(),
                    Default::default(),
                ))),
            );

            // An aborted publish puts the old shapes back.
            game.transaction(|host, _| {
                assert_eq!(entity.set_shapes(host, Some(slab(2.0))), Ok(true));
                Err::<(), ()>(())
            })
            .unwrap_err();
            assert_eq!(top(game, half), 64.5, "the abort kept 8/16");

            // Writing its data leaves its shapes alone, and the same data again is no change.
            let mut data = horizon_core::nbt::Compound::new();
            data.insert("count".into(), horizon_core::nbt::Tag::Int(1));
            assert_eq!(entity.replace_data(game, data.clone()), Ok(true));
            assert_eq!(top(game, half), 64.5, "the replaced data kept 8/16");
            assert_eq!(entity.replace_data(game, data), Ok(false));
            assert_eq!(publish(game, entity, Some(slab(8.0))), Ok(false));

            // A box past the cell is found one block out, as vanilla's scan finds a fence's.
            let tall = BlockEntityShapes::new(vec![], vec![[0.0, 0.0, 0.0, 1.0, 1.5, 1.0]]);
            assert_eq!(publish(game, entity, Some(tall)), Ok(true));
            assert!(
                !free(game, (1, 65, 1), 0.2),
                "the box reaching into the cell above"
            );
            assert!(free(game, (1, 65, 1), 0.6), "and no higher");

            // A clear goes back to the declared shapes.
            assert_eq!(publish(game, entity, None), Ok(true));
            assert!(
                !free(game, half, 0.6),
                "cleared: the declared full cube again"
            );
            assert_eq!(publish(game, entity, None), Ok(false));
            // A data write before the update goes out doesn't lose the clear.
            let mut data = horizon_core::nbt::Compound::new();
            data.insert("count".into(), horizon_core::nbt::Tag::Int(2));
            assert_eq!(entity.replace_data(game, data), Ok(true));
            let Some(BlockEntity::Mod(cleared)) = game.world.block_entities.get(&half) else {
                unreachable!()
            };
            assert_eq!(
                cleared.shapes_tag(),
                Some(Default::default()),
                "the clear is still sent"
            );
            // Data saved from a block with shapes: one that has published its own, or cleared them,
            // doesn't take them. One that never has does, and then the same data is no change.
            let mut payload = horizon_core::nbt::Compound::new();
            payload.insert("count".into(), horizon_core::nbt::Tag::Int(2));
            payload.insert(
                horizon_client::containers::SHAPES_KEY.into(),
                tag.get(horizon_client::containers::SHAPES_KEY)
                    .unwrap()
                    .clone(),
            );
            assert_eq!(entity.replace_data(game, payload.clone()), Ok(false));
            assert_eq!(top(game, half), 65.0, "still cleared");
            let fresh = handle(game, unpublished);
            assert_eq!(fresh.replace_data(game, payload.clone()), Ok(true));
            assert_eq!(top(game, unpublished), 64.5, "the shapes it was given");
            assert_eq!(fresh.replace_data(game, payload), Ok(false));

            // A mod's own field under the key, on a block that publishes nothing, stays its own.
            let key = horizon_client::containers::SHAPES_KEY;
            if let Some(BlockEntity::Mod(m)) = game.world.block_entities.get_mut(&unflagged) {
                m.nbt.insert(key.into(), horizon_core::nbt::Tag::Int(7));
            }
            let tag = horizon_client::save::block_entity_encode::encode(
                unflagged,
                game.world.block_entities.get(&unflagged).unwrap(),
                PLAIN,
            );
            let (_, BlockEntity::Mod(loaded)) =
                horizon_client::save::decode_block_entity(&tag).unwrap()
            else {
                unreachable!()
            };
            assert_eq!(
                loaded.nbt.get(&key.into()),
                Some(&horizon_core::nbt::Tag::Int(7)),
                "the mod's field is kept"
            );
            assert_eq!(loaded.shapes(), None);

            // An outline box empty on an axis is no outline, for the crosshair as for the clip.
            let thin = BlockEntityShapes::new(vec![[0.5, 0.0, 0.0, 0.5, 1.0, 1.0]], vec![]);
            assert_eq!(publish(game, entity, Some(thin)), Ok(true));
            assert_eq!(game.outline_boxes([1, 64, 1]), Vec::<[f64; 6]>::new());
            assert!(
                game.clip_declared_outline(
                    panel,
                    [1, 64, 1],
                    [1.5, 64.5, 0.5],
                    [0.0, 0.0, 1.0],
                    2.0
                )
                .is_none(),
                "the crosshair passes the empty box"
            );

            // A published outline is where it was published: a template's random offset (a
            // dandelion's) moves only the declared one.
            let (fx, fz) = (0..16)
                .flat_map(|x| (9..16).map(move |z| (x, z)))
                .find(|&(x, z)| {
                    game.pack
                        .context
                        .tables
                        .offset(flower, x, z)
                        .is_some_and(|o| o[0].abs() > 0.03 && o[2].abs() > 0.03)
                })
                .expect("a column the offset moves");
            game.world.set(fx, 64, fz, flower).unwrap();
            game.world.block_entities.insert(
                (fx, 64, fz),
                BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    "shape_test:panel".into(),
                    Default::default(),
                ))),
            );
            let cube = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
            let on_flower = handle(game, (fx, 64, fz));
            let full = BlockEntityShapes::new(vec![cube], vec![cube]);
            assert_eq!(publish(game, on_flower, Some(full.clone())), Ok(true));
            let (x, z) = (f64::from(fx), f64::from(fz));
            assert_eq!(
                game.outline_boxes([fx, 64, fz]),
                vec![[x, 64.0, z, x + 1.0, 65.0, z + 1.0]],
                "the published cube, unmoved"
            );
            for (dx, dz) in [(0.01, 0.01), (0.99, 0.99), (0.01, 0.99), (0.99, 0.01)] {
                assert!(
                    game.clip_declared_outline(
                        flower,
                        [fx, 64, fz],
                        [x + dx, 66.0, z + dz],
                        [0.0, -1.0, 0.0],
                        3.0
                    )
                    .is_some(),
                    "the crosshair hits the unmoved cube at its corner {dx} {dz}"
                );
            }

            // A full collision cube published over a declared half pushes out of the wall.
            assert!(game.res.facts().get(low).solid_render);
            game.world.set(1, 64, 5, low).unwrap();
            game.world.block_entities.insert(
                (1, 64, 5),
                BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    "shape_test:panel".into(),
                    Default::default(),
                ))),
            );
            let inside = |game: &crate::game::Game<'_>| {
                let body = horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    Vec3::new(1.5, 64.2, 5.5),
                )
                .unwrap();
                crate::game::closest_space_nudge(&body, &game.world, &suffocating(game), &[])
            };
            assert_eq!(inside(game), [None, None], "declared half: no wall");
            let on_low = handle(game, (1, 64, 5));
            assert_eq!(publish(game, on_low, Some(full)), Ok(true));
            assert_ne!(inside(game), [None, None], "published full: pushed out");

            // A removed block entity's handle is stale.
            game.world.block_entities.remove(&half);
            assert_eq!(publish(game, entity, Some(slab(8.0))), Err(E::Stale));
        });
    });
}

/// The game's suffocation rules with the fixture's stone-like blocks in
/// `#minecraft:causes_suffocation`, as a data pack adding them would put them: a block
/// suffocates by its own predicate (`BlockBehaviour.isSuffocating`), and its template's tags
/// are not its own.
fn suffocating(
    game: &crate::game::Game<'_>,
) -> horizon_world::suffocation::SuffocationRegistry<'static> {
    let mut tag = game.motion.causes_suffocation.clone();
    tag.extend([PANEL, PLAIN, LOW].map(str::to_owned));
    horizon_client::mobs::suffocation::bind(game.res.collision_shared(), &tag).unwrap()
}

fn free(game: &crate::game::Game<'_>, (x, y, z): (i32, i32, i32), low: f64) -> bool {
    let mut scene = SceneCollisions {
        world: &game.world,
        binding: game.res.collision(),
        subject: None,
    };
    let (x, y, z) = (f64::from(x), f64::from(y), f64::from(z));
    no_collision_empty(
        &mut scene,
        Aabb::new(
            Vec3::new(x + 0.25, y + low, z + 0.25),
            Vec3::new(x + 0.75, y + low + 0.2, z + 0.75),
        ),
    )
}

fn top(game: &crate::game::Game<'_>, (x, y, z): (i32, i32, i32)) -> f64 {
    game.outline_boxes([x, y, z])
        .iter()
        .map(|b| b[4])
        .fold(f64::MIN, f64::max)
}

/// Publishing from the entity's own server tick, through the handle it kept: the entity is out of
/// the world for the call, and what it published lands on it when the tick puts it back.
fn tick_case(game: &mut crate::game::Game<'_>, entity: BlockEntityRef, half: (i32, i32, i32)) {
    *TICK_HANDLE.lock().unwrap() = Some(entity);
    let tick = |game: &mut crate::game::Game<'_>, plan: Vec<(Option<f64>, bool)>| {
        *TICK_PLAN.lock().unwrap() = plan;
        game.tick_mod_block_entity(half);
        std::mem::take(&mut *TICK_ANSWERS.lock().unwrap())
    };
    assert_eq!(
        tick(game, vec![(Some(4.0), false), (Some(4.0), false)]),
        vec![Ok(true), Ok(false)],
        "published from its tick; the same again in it changes nothing"
    );
    assert_eq!(top(game, half), 64.25, "landed when the tick put it back");
    assert!(free(game, half, 0.3), "and collision reads it");
    assert_eq!(tick(game, vec![]), vec![]);
    assert_eq!(
        top(game, half),
        64.25,
        "kept through a tick publishing nothing"
    );
    assert_eq!(
        tick(game, vec![(Some(4.0), false)]),
        vec![Ok(false)],
        "the same in a later tick: nothing changed"
    );
    assert_eq!(tick(game, vec![(Some(12.0), true)]), vec![Ok(true)]);
    assert_eq!(
        top(game, half),
        64.25,
        "the tick's aborted publish is undone"
    );
    assert_eq!(tick(game, vec![(None, false)]), vec![Ok(true)]);
    assert_eq!(
        top(game, half),
        65.0,
        "a clear from the tick: the declared cube"
    );
}

/// A parked level's outline is read from that level's own block entity.
fn parked_case(
    game: &mut crate::game::Game<'_>,
    panel: horizon_world::registry::BlockStateId,
    half: (i32, i32, i32),
) {
    use horizon_gameplay::dim::Dim;
    let scratch = tempfile::tempdir().unwrap();
    game.world_root = scratch.path().to_owned();
    game.enter_level(Dim::Nether).unwrap();
    game.enter_level(Dim::Overworld).unwrap();
    let place = |world: &mut horizon_client::world::World| {
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        world.set(half.0, half.1, half.2, panel).unwrap();
        world.block_entities.insert(
            half,
            BlockEntity::Mod(Box::new(ModBlockEntity::new(
                "shape_test:panel".into(),
                Default::default(),
            ))),
        );
    };
    place(&mut game.world);
    let nether_world = &mut game.levels.parked.get_mut(&Dim::Nether).unwrap().world;
    place(nether_world);
    if let Some(BlockEntity::Mod(m)) = nether_world.block_entities.get_mut(&half) {
        let quarter = [0.0, 0.0, 0.0, 1.0, 0.25, 1.0];
        let shapes =
            horizon_client::containers::PublishedShapes::new(vec![quarter], vec![quarter]).unwrap();
        m.set_shapes(Some(Arc::new(shapes)));
    }
    let overworld = game.level("minecraft:overworld").unwrap();
    let here = game
        .block_entity(overworld, [half.0, half.1, half.2])
        .unwrap();
    assert_eq!(publish(game, here, Some(slab(8.0))), Ok(true));
    let nether = game.level("minecraft:the_nether").unwrap();
    let height = |game: &crate::game::Game<'_>, level, kind| {
        game.level_block_shape(level, panel, [half.0, half.1, half.2], kind)
            .unwrap()
            .iter()
            .map(|b| b[4])
            .fold(f64::MIN, f64::max)
    };
    use mod_api::BlockShapeKind::{Collision, Outline};
    assert_eq!(height(game, overworld, Outline), 0.5, "the active level's");
    assert_eq!(
        height(game, nether, Outline),
        0.25,
        "the parked level's own outline"
    );
    assert_eq!(height(game, nether, Collision), 0.25, "as its collision");
}
