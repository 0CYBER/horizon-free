//! Load a content mod's living types through the production resource root
//! and exercise their declared dimensions, age, experience and push rules.
use crate::mobs::{Mob, MobTypes, MobWorld};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_mod_package::{Package, content::Content, enabled::EnabledMods};
use mod_api::Side;
use std::{path::PathBuf, sync::Arc};

/// The fixture includes custom zombie types alongside a plain copy for comparison.
fn fixture(run: impl FnOnce(&MobWorld, &MobTypes)) {
    let base = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1")
        });
    if !base.join("entity-types.json").exists() {
        assert!(
            std::env::var_os("HORIZON_TEST_RESOURCES").is_none(),
            "missing requested resources"
        );
        crate::test_fixtures::report_missing();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bird.hmod");
    let manifest = "id = \"bird\"\nname = \"Bird\"\nversion = \"1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n";
    let files: &[(&str, &[u8])] = &[
        (
            "data/bird/horizon/entity_type/raider.json",
            br#"{"template": "minecraft:zombie", "width": 1.4, "height": 0.9}"#,
        ),
        (
            "data/bird/horizon/entity_type/walker.json",
            br#"{"template": "minecraft:zombie"}"#,
        ),
        (
            "data/bird/horizon/entity_type/statue.json",
            br#"{"template":"minecraft:zombie","is_pushable":false,"do_push":false}"#,
        ),
        (
            "data/bird/horizon/entity_type/anchor.json",
            br#"{"template":"minecraft:zombie","is_pushable":false}"#,
        ),
        (
            "data/bird/horizon/entity_type/drifter.json",
            br#"{"template":"minecraft:zombie","do_push":false}"#,
        ),
        (
            "data/bird/horizon/entity_type/slider.json",
            br#"{"template":"minecraft:zombie","is_pushable":true,"do_push":true}"#,
        ),
        (
            "data/bird/horizon/entity_type/baby_creeper.json",
            br#"{"template": "minecraft:creeper", "baby": true, "width": 0.3, "height": 0.85, "experience_multiplier": 2.5}"#,
        ),
    ];
    std::fs::write(&path, Package::write_files(manifest, files).unwrap()).unwrap();
    let package = Package::read(&path).unwrap();
    let mods = [crate::mod_content::ContentMod {
        id: "bird".into(),
        content: Content::read(&path, &package.manifest).unwrap(),
        jars: vec![],
    }];
    let inventory = EnabledMods::new([("bird".into(), Side::Both)]);
    let root = crate::mod_content::resource_root(&base, dir.path(), &mods, dir.path(), &inventory)
        .unwrap();
    assert!(crate::mobs::world::with_resource_test_world(
        &root,
        &[],
        true,
        true,
        |_, _| {},
        run
    ));
}

fn mob(types: &MobTypes, id: &str) -> Mob {
    Mob::new(
        1,
        Arc::new(types.types[id].clone()),
        Vec3::new(0.5, 64.0, 0.5),
        0.0,
    )
}

/// The declared box is the mob's: its type's width, height and eyes
/// (`0.85 * height`), and a mob's box and eye height from them.
#[test]
#[ignore = "daily"]
fn a_template_type_with_a_declared_box_is_that_size() {
    fixture(|_, types| {
        let raider = &types.types["bird:raider"];
        let eyes = 0.9f32 * 0.85f32;
        // the row holds `sized`'s floats; the game reads them back as written.
        assert_eq!((raider.width, raider.height), (1.4, 0.9));
        assert_eq!(raider.eye_height as f32, eyes);
        let m = mob(types, "bird:raider");
        let half = f64::from(1.4f32) / 2.0;
        assert_eq!(
            m.bounds(),
            Aabb::new(
                Vec3::new(0.5 - half, 64.0, 0.5 - half),
                Vec3::new(0.5 + half, 64.0 + f64::from(0.9f32), 0.5 + half)
            )
        );
        assert_eq!(m.eye_height(), f64::from(eyes));
    });
}

/// A type that declares no box keeps its template's: the zombie's size and
/// eyes, read from the same root.
#[test]
#[ignore = "daily"]
fn a_template_type_without_a_box_keeps_its_templates() {
    fixture(|_, types| {
        let (walker, zombie) = (
            &types.types["bird:walker"],
            &types.types["minecraft:zombie"],
        );
        assert_eq!(
            (walker.width, walker.height, walker.eye_height),
            (zombie.width, zombie.height, zombie.eye_height)
        );
        assert_eq!(
            (zombie.width, zombie.height, zombie.eye_height),
            (0.6, 1.95, 1.74)
        );
    });
}

/// A hostile template with `baby: true` is always a baby at any age, uses its
/// declared half-size box, gets the baby built-in model scale and truncates
/// its experience reward by `experience_multiplier` (5 * 2.5 = 12).
#[test]
#[ignore = "daily"]
fn a_hostile_template_type_can_be_always_a_baby_with_multiplied_experience() {
    fixture(|_, types| {
        let kind = &types.types["bird:baby_creeper"];
        assert_eq!(kind.species, crate::mobs::Species::Creeper);
        assert!(kind.always_baby);
        assert_eq!(kind.experience_multiplier, 2.5);
        let mut baby = mob(types, "bird:baby_creeper");
        assert!(baby.is_baby());
        baby.extra.age = 24_000;
        assert!(baby.is_baby(), "stays a baby at a positive age");
        assert_eq!(
            baby.dims(),
            (
                f64::from(0.3_f32),
                f64::from(0.85_f32),
                f64::from(0.85_f32 * 0.85_f32)
            )
        );
        assert_eq!(crate::mobs::drops::base_experience(&mut baby), 12);
        let scale = |m: &Mob| {
            let t = crate::mobs::render::base_transform_at(m, 0.0, glam::Mat4::IDENTITY);
            glam::Vec3::new(t.x_axis.x, t.x_axis.y, t.x_axis.z).length()
        };
        assert!((scale(&baby) - 0.5).abs() < 1e-5, "{}", scale(&baby));
        let adult = mob(types, "minecraft:creeper");
        assert!(!adult.is_baby());
        assert!((scale(&adult) - 1.0).abs() < 1e-5);
    });
}

/// Each turn calls the other entity's push and can move both of them.
/// The content type's own turn is independent of appearing in a neighbour's query.
#[test]
#[ignore = "daily"]
fn content_push_rules_control_each_turn_and_recoil_independently() {
    use crate::mobs::{MobEvent, Who, ai::push_entities};
    fixture(|base, types| {
        let other = Mob::new(
            2,
            Arc::new(types.types["minecraft:zombie"].clone()),
            Vec3::new(0.75, 64.0, 0.5),
            0.0,
        );
        let turn = |mut pusher: Mob, target: &Mob| {
            let seen = [target.seen(None, &crate::items::Items::empty())];
            let world = MobWorld {
                others: &seen,
                ..base.clone()
            };
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            push_entities(&mut pusher, &world, &mut level.level(), &mut events);
            let pushed = events.iter().any(|e| matches!(
                e, MobEvent::Push { target: Who::Mob(id), velocity } if *id == target.id && velocity[0] != 0.0
            ));
            (pushed, pusher.velocity.x != 0.0)
        };
        // (id, gives a shove, recoils on its own turn, selected on the other turn).
        for (id, gives, recoils, selected) in [
            ("bird:walker", true, true, true),
            ("bird:anchor", true, false, false),
            ("bird:drifter", false, false, true),
            ("bird:statue", false, false, false),
            ("bird:slider", true, true, true),
        ] {
            let custom = mob(types, id);
            assert_eq!(turn(custom.clone(), &other), (gives, recoils), "{id}");
            assert_eq!(turn(other.clone(), &custom), (selected, selected), "{id}");
        }
        // A constant true bypasses both LivingEntity gates, like Parrot.isPushable.
        for (id, selected) in [("bird:walker", false), ("bird:slider", true)] {
            let mut target = mob(types, id);
            target.on_climbable = true;
            assert_eq!(
                turn(other.clone(), &target),
                (selected, selected),
                "climbing {id}"
            );
            target.on_climbable = false;
            target.entity_ticking = false;
            assert_eq!(
                turn(other.clone(), &target),
                (selected, selected),
                "outside ticking chunks {id}"
            );
        }
    });
}
