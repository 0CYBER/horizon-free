//! `register_entity_renderers` on the client (arismoko/horizon#860's acceptance): a content mod's thrown type with
//! a renderer draws that renderer's geometry in place of its flying item, one without keeps its
//! item, a vanilla boat is unchanged, the later registration for a type wins, an unknown type is
//! refused by name, and a resource reload keeps the registered renderer in use.
use super::Game;
use super::native_entity_renderers::EntityRendererTable;
use horizon_client::{mesher::Vertex, projectiles::ThrownType};
use mod_api::{BlockEntityDrawContext, EntityRenderState, EntityRenderer};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

/// Draws one stone quad a block wide, `height` blocks above the entity; `drew` says whether it was
/// asked and the sprite was there.
struct Raised {
    height: f32,
    drew: AtomicBool,
    age: AtomicU32,
}
impl Raised {
    fn new(height: f32) -> Arc<Self> {
        Arc::new(Self {
            height,
            drew: AtomicBool::new(false),
            age: AtomicU32::new(0),
        })
    }
    fn drew(&self) -> bool {
        self.drew.load(Ordering::Relaxed)
    }
}
impl EntityRenderer for Raised {
    fn submit(
        &self,
        state: &EntityRenderState,
        draw: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String> {
        self.age.store(state.age.to_bits(), Ordering::Relaxed);
        let drew = raised_quad(draw, self.height);
        self.drew.store(drew, Ordering::Relaxed);
        Ok(())
    }
}

/// Refuses its first call with an `Err`, then draws one stone quad 400 blocks above the entity;
/// `calls` counts the calls.
#[derive(Default)]
struct Flaky {
    calls: AtomicU32,
}
impl Flaky {
    fn calls(&self) -> u32 {
        self.calls.load(Ordering::Relaxed)
    }
}
impl EntityRenderer for Flaky {
    fn submit(
        &self,
        _: &EntityRenderState,
        draw: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String> {
        let first = self.calls.fetch_add(1, Ordering::Relaxed) == 0;
        raised_quad(draw, 400.0);
        if first {
            return Err("refused its first frame".into());
        }
        Ok(())
    }
}

/// One stone quad a block wide, `height` blocks above the entity; whether the sprite was there.
fn raised_quad(draw: &mut dyn BlockEntityDrawContext, height: f32) -> bool {
    let (low, high) = (height, height + 1.0);
    let corners = [
        [0.0, high, 0.0],
        [0.0, low, 0.0],
        [1.0, low, 0.0],
        [1.0, high, 0.0],
    ];
    draw.quad("block/stone", corners, [0.0, 0.0, 16.0, 16.0], 0xFF_FFFF)
}

static TYPES: [ThrownType; 2] = [
    ThrownType {
        id: "ruby:bolt",
        item: "minecraft:snowball",
        damage: 0.0,
        slot: 0,
    },
    ThrownType {
        id: "ruby:dart",
        item: "minecraft:snowball",
        damage: 0.0,
        slot: 1,
    },
];

/// Resolves `ids`, each with a renderer of its own, against [`TYPES`] and the entity types
/// `minecraft:oak_boat`, `ruby:bolt` and `ruby:dart`.
fn resolve(ids: &[&str]) -> (EntityRendererTable, Vec<String>) {
    let registered: BTreeMap<String, Arc<dyn EntityRenderer>> = ids
        .iter()
        .map(|id| {
            (
                (*id).to_owned(),
                Raised::new(1.0) as Arc<dyn EntityRenderer>,
            )
        })
        .collect();
    let empty_general = super::general::GeneralTypeCatalog::freeze(&[]).unwrap();
    EntityRendererTable::resolve(
        &registered,
        &TYPES,
        &Default::default(),
        &empty_general,
        |id| ["minecraft:oak_boat", "ruby:bolt", "ruby:dart"].contains(&id),
    )
}

#[test]
fn a_registered_thrown_type_resolves_to_its_slot_and_an_unregistered_one_to_none() {
    let (table, _) = resolve(&["ruby:bolt"]);
    assert!(table.thrown(&TYPES[0]).is_some());
    assert!(table.thrown(&TYPES[1]).is_none());
}

#[test]
fn a_registration_for_an_unknown_entity_type_is_refused_by_name() {
    let (table, unknown) = resolve(&["nope:ghost", "ruby:bolt"]);
    assert_eq!(unknown, ["nope:ghost"]);
    assert!(
        table.thrown(&TYPES[0]).is_some(),
        "the known one still resolves"
    );
}

#[test]
fn a_registration_for_a_vanilla_type_is_kept_silently() {
    let (_, unknown) = resolve(&["minecraft:oak_boat"]);
    assert_eq!(unknown, Vec::<String>::new());
}

#[test]
fn item_frame_and_glow_item_frame_resolve_to_their_own_slots() {
    let (empty, unknown) = resolve(&[]);
    assert!(unknown.is_empty());
    assert!(empty.item_frame(false).is_none());
    assert!(empty.item_frame(true).is_none());

    let (plain_only, unknown) = resolve(&["minecraft:item_frame"]);
    assert!(unknown.is_empty());
    assert!(plain_only.item_frame(false).is_some());
    assert!(plain_only.item_frame(true).is_none());

    let (glow_only, unknown) = resolve(&["minecraft:glow_item_frame"]);
    assert!(unknown.is_empty());
    assert!(glow_only.item_frame(false).is_none());
    assert!(glow_only.item_frame(true).is_some());

    let plain_renderer = Raised::new(10.0) as Arc<dyn EntityRenderer>;
    let glow_renderer = Raised::new(20.0) as Arc<dyn EntityRenderer>;
    let registered = BTreeMap::from([
        ("minecraft:item_frame".to_owned(), plain_renderer.clone()),
        (
            "minecraft:glow_item_frame".to_owned(),
            glow_renderer.clone(),
        ),
    ]);
    let empty_general = super::general::GeneralTypeCatalog::freeze(&[]).unwrap();
    let (both, unknown) = EntityRendererTable::resolve(
        &registered,
        &TYPES,
        &Default::default(),
        &empty_general,
        |_| false,
    );
    assert!(unknown.is_empty());
    assert!(Arc::ptr_eq(
        &both.item_frame(false).unwrap().inner,
        &plain_renderer
    ));
    assert!(Arc::ptr_eq(
        &both.item_frame(true).unwrap().inner,
        &glow_renderer
    ));
}

#[test]
fn declared_general_entity_types_resolve_to_their_catalog_slots() {
    let carriage_decl = mod_api::__private::GeneralEntityTypeDeclaration {
        mod_id: "create".to_owned(),
        id: "create:carriage_contraption".to_owned(),
        ..Default::default()
    };
    let seat_decl = mod_api::__private::GeneralEntityTypeDeclaration {
        mod_id: "create".to_owned(),
        id: "create:seat".to_owned(),
        ..Default::default()
    };
    let catalog = super::general::GeneralTypeCatalog::freeze(&[carriage_decl, seat_decl]).unwrap();
    let carriage_slot = catalog.slot("create:carriage_contraption").unwrap();
    let seat_slot = catalog.slot("create:seat").unwrap();
    let carriage_renderer = Raised::new(12.0) as Arc<dyn EntityRenderer>;
    let registered = BTreeMap::from([(
        "create:carriage_contraption".to_owned(),
        carriage_renderer.clone(),
    )]);
    let (table, unknown) =
        EntityRendererTable::resolve(&registered, &TYPES, &Default::default(), &catalog, |_| {
            false
        });
    assert!(unknown.is_empty());
    assert!(Arc::ptr_eq(
        &table.general(carriage_slot).unwrap().inner,
        &carriage_renderer
    ));
    assert!(table.general(seat_slot).is_none());
}

#[test]
fn tnt_and_experience_orb_resolve_to_their_own_slots() {
    let (empty, unknown) = resolve(&[]);
    assert!(unknown.is_empty());
    assert!(empty.tnt().is_none());
    assert!(empty.experience_orb().is_none());

    let (tnt_only, unknown) = resolve(&["minecraft:tnt"]);
    assert!(unknown.is_empty());
    assert!(tnt_only.tnt().is_some());
    assert!(tnt_only.experience_orb().is_none());

    let (orb_only, unknown) = resolve(&["minecraft:experience_orb"]);
    assert!(unknown.is_empty());
    assert!(orb_only.tnt().is_none());
    assert!(orb_only.experience_orb().is_some());

    let tnt_renderer = Raised::new(10.0) as Arc<dyn EntityRenderer>;
    let orb_renderer = Raised::new(20.0) as Arc<dyn EntityRenderer>;
    let registered = BTreeMap::from([
        ("minecraft:tnt".to_owned(), tnt_renderer.clone()),
        ("minecraft:experience_orb".to_owned(), orb_renderer.clone()),
    ]);
    let empty_general = super::general::GeneralTypeCatalog::freeze(&[]).unwrap();
    let (both, unknown) = EntityRendererTable::resolve(
        &registered,
        &TYPES,
        &Default::default(),
        &empty_general,
        |_| false,
    );
    assert!(unknown.is_empty());
    assert!(Arc::ptr_eq(&both.tnt().unwrap().inner, &tnt_renderer));
    assert!(Arc::ptr_eq(
        &both.experience_orb().unwrap().inner,
        &orb_renderer
    ));
}

/// The renderers the scene's mod registers: `ruby:bolt` twice (`first` 100 blocks up, then
/// `second` 200 up), `minecraft:oak_boat` (`boat`, 300 up), `ruby:spike` (`spike`, failing its
/// first call), `minecraft:tnt` (`tnt`, 500 up) and `minecraft:experience_orb` (`experience_orb`,
/// 600 up). `ruby:dart` has none.
struct Scene {
    first: Arc<Raised>,
    second: Arc<Raised>,
    boat: Arc<Raised>,
    spike: Arc<Flaky>,
    tnt: Arc<Raised>,
    experience_orb: Arc<Raised>,
}

/// The camera, south of the entities and looking at them.
const CAMERA: glam::DVec3 = glam::DVec3::new(0.5, 64.0, -4.5);
/// Where the scene's entities stand.
const FEET: [f64; 3] = [0.5, 64.0, 0.5];

/// How high above the scene's entities a vertex is, in blocks.
fn above(v: &Vertex) -> f32 {
    v.pos[1] - (FEET[1] - CAMERA.y) as f32
}

fn feet() -> horizon_core::geometry::Vec3 {
    horizon_core::geometry::Vec3::new(FEET[0], FEET[1], FEET[2])
}

/// The vertices one frame of mobs and projectiles draws with these thrown types in flight.
fn thrown_frame(game: &mut Game<'_>, kinds: &[&str]) -> Vec<Vertex> {
    use horizon_client::projectiles::{Projectile, ProjectileKind, thrown_type};
    game.creatures.projectiles.clear();
    for (i, kind) in kinds.iter().enumerate() {
        let t = thrown_type(kind).unwrap();
        let mut p = Projectile::new(ProjectileKind::Thrown(t), feet(), None);
        p.id = 90 + i as u32;
        game.creatures.projectiles.push(p);
    }
    let mut out = Vec::new();
    game.mob_geometry(CAMERA, 1.0, &mut out);
    out
}

/// Runs `check` on a client game with prepared resources, the thrown types `ruby:bolt`,
/// `ruby:dart` and `ruby:spike` and the [`Scene`]'s registrations, resolved as the first load does. In a child
/// process running only `test`: the thrown types and the registrations are kept once per process.
fn in_scene(test: &str, check: impl FnOnce(&mut Game<'_>, &Scene)) {
    if std::env::var_os("HORIZON_ENTITY_RENDERERS_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("game::native_entity_renderers_tests::{test}"),
                "--include-ignored",
                "--nocapture",
            ])
            .env("HORIZON_ENTITY_RENDERERS_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    use mod_api::{Hooks, RegisterEntityRenderersEvent, RegistrationContext};
    assert!(horizon_client::projectiles::register_thrown_types([
        ("ruby:bolt".into(), "minecraft:snowball".into(), 0.0),
        ("ruby:dart".into(), "minecraft:snowball".into(), 0.0),
        ("ruby:spike".into(), "minecraft:snowball".into(), 0.0),
    ]));
    let scene = Scene {
        first: Raised::new(100.0),
        second: Raised::new(200.0),
        boat: Raised::new(300.0),
        spike: Arc::default(),
        tnt: Raised::new(500.0),
        experience_orb: Raised::new(600.0),
    };
    struct Renderers(
        Arc<Raised>,
        Arc<Raised>,
        Arc<Raised>,
        Arc<Flaky>,
        Arc<Raised>,
        Arc<Raised>,
    );
    #[mod_api::__subscriptions]
    impl Hooks for Renderers {
        fn register_entity_renderers(
            &self,
            _: &RegistrationContext,
            event: &mut RegisterEntityRenderersEvent<'_>,
        ) {
            event.renderers.register("ruby:bolt".into(), self.0.clone());
            event.renderers.register("ruby:bolt".into(), self.1.clone());
            event
                .renderers
                .register("minecraft:oak_boat".into(), self.2.clone());
            event
                .renderers
                .register("ruby:spike".into(), self.3.clone());
            event
                .renderers
                .register("minecraft:tnt".into(), self.4.clone());
            event
                .renderers
                .register("minecraft:experience_orb".into(), self.5.clone());
        }
    }
    let renderers = Renderers(
        scene.first.clone(),
        scene.second.clone(),
        scene.boat.clone(),
        scene.spike.clone(),
        scene.tnt.clone(),
        scene.experience_orb.clone(),
    );
    let mods = vec![mod_api::ModEntry::new("ruby", Box::new(renderers))].into();
    mod_platform::testing::with_mods(mods, || {
        super::mods::register_entity_renderers(super::execution_role::ExecutionRole::Client);
        super::native_entity_refs::tests::with_client_game(|game| {
            game.resolve_entity_renderers();
            check(game, &scene);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_registered_thrown_type_draws_the_later_renderer_and_no_item() {
    in_scene(
        "a_registered_thrown_type_draws_the_later_renderer_and_no_item",
        |game, scene| {
            let bolt = thrown_frame(game, &["ruby:bolt"]);
            assert_eq!(bolt.len(), 4, "one quad and no item: {bolt:?}");
            assert!(bolt.iter().all(|v| (200.0..=201.0).contains(&above(v))));
            assert!(scene.second.drew());
            assert!(!scene.first.drew(), "the replaced registration never draws");
        },
    );
}

#[test]
#[ignore = "daily"]
fn primed_tnt_and_experience_orbs_draw_their_registered_renderers() {
    in_scene(
        "primed_tnt_and_experience_orbs_draw_their_registered_renderers",
        |game, scene| {
            game.tnts.clear();
            game.add_primed_tnt(
                horizon_core::position::BlockPos::new(0, 64, 0),
                0.0,
                20,
                None,
                None,
            );
            let mut tnt = Vec::new();
            game.tnt_geometry(CAMERA, 0.5, &mut tnt);
            assert_eq!(scene.tnt.age.load(Ordering::Relaxed), 0.5_f32.to_bits());
            assert_eq!(tnt.len(), 4, "one quad and no built-in TNT cube: {tnt:?}");
            assert!(tnt.iter().all(|v| (500.0..=501.0).contains(&above(v))));
            assert!(scene.tnt.drew());

            game.orbs.clear();
            game.orbs.push(horizon_client::entities::ExperienceOrb::new(
                101,
                feet(),
                horizon_core::geometry::Vec3::ZERO,
                5,
            ));
            let mut orb_out = Vec::new();
            let live = game.orbs.iter().map(|o| (o, FEET, 1.0));
            game.orb_geometry(CAMERA, live, None, &mut orb_out);
            assert_eq!(
                orb_out.len(),
                4,
                "one quad and no built-in orb billboard: {orb_out:?}"
            );
            assert!(orb_out.iter().all(|v| (600.0..=601.0).contains(&above(v))));
            assert!(scene.experience_orb.drew());
        },
    );
}

#[test]
#[ignore = "daily"]
fn an_unregistered_thrown_type_still_draws_its_item() {
    in_scene(
        "an_unregistered_thrown_type_still_draws_its_item",
        |game, _| {
            let dart = thrown_frame(game, &["ruby:dart"]);
            assert!(!dart.is_empty(), "its snowball item");
            assert!(
                dart.iter().all(|v| above(v) < 2.0),
                "near the entity: {dart:?}"
            );
            let both = thrown_frame(game, &["ruby:bolt", "ruby:dart"]);
            assert_eq!(both.len(), 4 + dart.len());
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_vanilla_boat_is_unchanged_by_a_registration_for_its_type() {
    in_scene(
        "a_vanilla_boat_is_unchanged_by_a_registration_for_its_type",
        |game, scene| {
            game.boats
                .push(super::boats::Boat::new(100, "oak".into(), feet(), 0.0));
            let mut boat = Vec::new();
            game.boat_geometry(CAMERA, 1.0, &mut boat);
            assert!(!boat.is_empty(), "its vanilla model");
            assert!(
                boat.iter().all(|v| above(v) < 2.0),
                "near the boat: {boat:?}"
            );
            assert!(
                !scene.boat.drew(),
                "the boat route does not read the table yet"
            );
        },
    );
}

/// A failing renderer falls back to the item and is asked no more; only a reload's fresh table asks
/// it again, so this also fails when a reload does not rebuild the table (or does not finish).
#[test]
#[ignore = "daily"]
fn a_failed_renderer_draws_the_item_until_a_resource_reload_resolves_it_again() {
    in_scene(
        "a_failed_renderer_draws_the_item_until_a_resource_reload_resolves_it_again",
        |game, scene| {
            for frame in ["the failing frame", "the next frame"] {
                let spike = thrown_frame(game, &["ruby:spike"]);
                assert!(!spike.is_empty(), "{frame}: its snowball item");
                assert!(
                    spike.iter().all(|v| above(v) < 2.0),
                    "{frame}: no quad kept: {spike:?}"
                );
                assert_eq!(scene.spike.calls(), 1, "{frame}: asked once, then no more");
            }
            super::model_baking_completed_tests::reload(game);
            let spike = thrown_frame(game, &["ruby:spike"]);
            assert_eq!(scene.spike.calls(), 2, "the reload resolved it again");
            assert_eq!(spike.len(), 4, "one quad and no item: {spike:?}");
            assert!(spike.iter().all(|v| (400.0..=401.0).contains(&above(v))));
        },
    );
}
