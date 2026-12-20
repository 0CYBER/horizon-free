//! A content mod's living type that declares its box (`width` and `height` in
//! `data/<id>/horizon/entity_type/<name>.json`) through the real content root
//! build, as the game reads it: the mob type and a mob of it (#20595).
use crate::mobs::{Mob, MobTypes};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_mod_package::{Package, content::Content, enabled::EnabledMods};
use mod_api::Side;
use std::{path::PathBuf, sync::Arc};

/// `bird:raider` (a zombie declaring a 1.4 by 0.9 box) and `bird:walker` (a
/// zombie declaring none), built into a content root over the prepared
/// resources; `run` sees the root's mob types.
fn fixture(run: impl FnOnce(&MobTypes)) {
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
        |_, types| run(types)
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
    fixture(|types| {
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
    fixture(|types| {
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
