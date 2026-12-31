use super::{CAT_VARIANTS, Mob, Species, WOLF_VARIANTS, cat_texture, texture};
use crate::mobs::sensor_scan_tests::kind;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

#[test]
fn wolf_texture_table_matches_every_variant_mood_and_age() {
    // The built-in tables are the fallback when no variant registry has
    // been synced: keep a parallel test's installed looks (process-global)
    // out, and clear any a finished one left behind.
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    crate::mobs::pack_variants::install_synced_looks(
        &horizon_protocol::registry::Dynamic::default(),
    );
    const EXPECTED_BASES: [&str; 9] = [
        "wolf",
        "wolf_spotted",
        "wolf_snowy",
        "wolf_black",
        "wolf_ashen",
        "wolf_rusty",
        "wolf_woods",
        "wolf_chestnut",
        "wolf_striped",
    ];
    assert_eq!(WOLF_VARIANTS.map(|(_, tex)| tex), EXPECTED_BASES);
    let mut wolf = kind();
    Arc::make_mut(&mut wolf).species = Species::Wolf;
    let mut m = Mob::new(1, wolf, Vec3::ZERO, 0.0);
    // Past the game's own entries only 255: the indices after them are the
    // entries packs add (`pack_variants`), which draw with their own textures.
    for variant in (0u8..=8).chain([255]) {
        m.extra.variant = variant;
        let base = EXPECTED_BASES[usize::from(variant).min(EXPECTED_BASES.len() - 1)];
        for (tame, anger, mood) in [
            (false, 0, ""),
            (true, 0, "_tame"),
            (false, 10, "_angry"),
            (true, 10, "_tame"),
        ] {
            m.extra.tame = tame;
            m.extra.anger = anger;
            for baby in [false, true] {
                m.extra.age = if baby { -24_000 } else { 0 };
                assert_eq!(m.is_baby(), baby);
                let suffix = if baby { "_baby" } else { "" };
                let expected = format!("entity/wolf/{base}{mood}{suffix}");
                assert_eq!(
                    texture(&m),
                    expected.as_str(),
                    "wolf variant={variant} tame={tame} anger={anger} baby={baby}"
                );
            }
        }
    }
}

#[test]
fn cat_texture_table_matches_every_variant_and_age() {
    // As the wolf table above: no synced looks may stand.
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    crate::mobs::pack_variants::install_synced_looks(
        &horizon_protocol::registry::Dynamic::default(),
    );
    const EXPECTED_STEMS: [&str; 11] = [
        "tabby",
        "black",
        "red",
        "siamese",
        "british_shorthair",
        "calico",
        "persian",
        "ragdoll",
        "white",
        "jellie",
        "all_black",
    ];
    assert_eq!(CAT_VARIANTS, EXPECTED_STEMS);
    let mut cat = kind();
    Arc::make_mut(&mut cat).species = Species::Cat;
    let mut m = Mob::new(1, cat, Vec3::ZERO, 0.0);
    // Past the game's own entries only 255: the indices after them are the
    // entries packs add (`pack_variants`), which draw with their own textures.
    for variant in (0u8..=10).chain([255]) {
        m.extra.variant = variant;
        let stem = EXPECTED_STEMS[usize::from(variant).min(EXPECTED_STEMS.len() - 1)];
        for baby in [false, true] {
            m.extra.age = if baby { -24_000 } else { 0 };
            assert_eq!(m.is_baby(), baby);
            let suffix = if baby { "_baby" } else { "" };
            let expected = format!("entity/cat/cat_{stem}{suffix}");
            assert_eq!(
                cat_texture(&m),
                expected.as_str(),
                "cat variant={variant} baby={baby}"
            );
        }
    }
}
