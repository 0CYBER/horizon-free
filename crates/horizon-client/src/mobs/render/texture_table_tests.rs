use super::{VILLAGER_TYPES, body, layers};
use crate::mobs::{Mob, Part, Species};
use std::sync::Arc;

fn mob_of_species(species: Species) -> Mob {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.species = species;
    Mob::new(1, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0)
}

/// #21100: a server's pack variant draws with the textures and model its
/// synchronized entry names (`WolfRenderer`, `PigRenderer`, `CowRenderer`,
/// `ZombieNautilusRenderer`), as a vanilla client draws it.
#[test]
fn a_synced_pack_variant_draws_its_entrys_textures_and_model() {
    use horizon_core::json_nbt::json_to_tag;
    use serde_json::json;
    // The looks are process-global: keep a configuration finishing (which
    // reinstalls them) out of this test's assertions.
    let _looks = crate::mobs::pack_variants::looks_test_guard();
    let mut registries = horizon_protocol::registry::Dynamic::default();
    let mut sync = |registry: &str, name: &str, data: serde_json::Value| {
        registries
            .registries
            .entry(format!("minecraft:{registry}"))
            .or_default()
            .push((name.to_owned(), Some(json_to_tag(&data).unwrap())));
    };
    let wolf = |stem: &str| {
        json!({"wild": format!("looks:entity/wolf/{stem}"),
            "tame": format!("looks:entity/wolf/{stem}_tame"),
            "angry": format!("looks:entity/wolf/{stem}_angry")})
    };
    sync(
        "wolf_variant",
        "looks:ghost",
        json!({"assets": wolf("ghost"), "baby_assets": wolf("ghost_baby")}),
    );
    sync(
        "pig_variant",
        "looks:frost",
        json!({"asset_id": "looks:entity/pig/frost",
            "baby_asset_id": "looks:entity/pig/frost_baby", "model": "cold"}),
    );
    sync(
        "cow_variant",
        "looks:sand",
        json!({"asset_id": "minecraft:entity/cow/sand",
            "baby_asset_id": "minecraft:entity/cow/sand_baby", "model": "warm"}),
    );
    sync(
        "zombie_nautilus_variant",
        "looks:reef",
        json!({"asset_id": "looks:entity/nautilus/reef", "model": "warm"}),
    );
    sync(
        "cat_variant",
        "looks:void",
        json!({"asset_id": "looks:entity/cat/void",
            "baby_asset_id": "looks:entity/cat/void_baby"}),
    );
    sync(
        "chicken_variant",
        "looks:plump",
        json!({"asset_id": "looks:entity/chicken/plump",
            "baby_asset_id": "looks:entity/chicken/plump_baby", "model": "cold"}),
    );
    sync(
        "frog_variant",
        "looks:pond",
        json!({"asset_id": "looks:entity/frog/pond"}),
    );
    // The game's own pale wolf and black cat, synced like any entry: they
    // are the names an out-of-range index used to resolve to.
    sync(
        "wolf_variant",
        "minecraft:pale",
        json!({"assets": wolf("pale_synced"), "baby_assets": wolf("pale_synced_baby")}),
    );
    sync(
        "cat_variant",
        "minecraft:black",
        json!({"asset_id": "looks:entity/cat/black_synced",
            "baby_asset_id": "looks:entity/cat/black_synced_baby"}),
    );
    crate::mobs::pack_variants::install_synced_looks(&registries);
    let of = |species, name| {
        let mut m = mob_of_species(species);
        m.extra.variant = crate::mobs::finalize::add_variant(species, name);
        m
    };
    let mut wolf = of(Species::Wolf, "looks:ghost");
    assert_eq!(body(&wolf).1, "looks:entity/wolf/ghost");
    wolf.extra.anger = 1;
    assert_eq!(body(&wolf).1, "looks:entity/wolf/ghost_angry");
    wolf.extra.tame = true;
    assert_eq!(body(&wolf).1, "looks:entity/wolf/ghost_tame");
    wolf.extra.age = -24_000;
    assert_eq!(body(&wolf).1, "looks:entity/wolf/ghost_baby_tame");
    let mut pig = of(Species::Pig, "looks:frost");
    assert_eq!(
        body(&pig),
        ("cold_pig#main".into(), "looks:entity/pig/frost".into())
    );
    pig.extra.age = -24_000;
    assert_eq!(
        body(&pig),
        ("pig_baby#main".into(), "looks:entity/pig/frost_baby".into())
    );
    let mut cow = of(Species::Cow, "looks:sand");
    assert_eq!(
        body(&cow),
        ("warm_cow#main".into(), "entity/cow/sand".into())
    );
    cow.extra.age = -24_000;
    assert_eq!(
        body(&cow),
        ("warm_cow_baby#main".into(), "entity/cow/sand_baby".into())
    );
    let mut cat = of(Species::Cat, "looks:void");
    assert_eq!(body(&cat).1, "looks:entity/cat/void");
    cat.extra.age = -24_000;
    assert_eq!(body(&cat).1, "looks:entity/cat/void_baby");
    let reef = of(Species::ZombieNautilus, "looks:reef");
    assert_eq!(
        body(&reef),
        (
            "zombie_nautilus_coral#main".into(),
            "looks:entity/nautilus/reef".into()
        )
    );
    let mut chicken = of(Species::Chicken, "looks:plump");
    assert_eq!(
        body(&chicken),
        (
            "cold_chicken#main".into(),
            "looks:entity/chicken/plump".into()
        )
    );
    chicken.extra.age = -24_000;
    assert_eq!(
        body(&chicken),
        (
            "chicken_baby#main".into(),
            "looks:entity/chicken/plump_baby".into()
        )
    );
    let frog = of(Species::Frog, "looks:pond");
    assert_eq!(
        body(&frog),
        ("frog#main".into(), "looks:entity/frog/pond".into())
    );
    // A builtin index draws its synced entry, but an out-of-range index
    // names no entry: it must fall back to the tables' clamp (striped,
    // all_black), not draw the pale wolf / black cat a default name
    // would resolve to now that those entries are synced.
    let pale = of(Species::Wolf, "minecraft:pale");
    assert_eq!(body(&pale).1, "looks:entity/wolf/pale_synced");
    let mut stray_wolf = mob_of_species(Species::Wolf);
    stray_wolf.extra.variant = 255;
    assert_eq!(body(&stray_wolf).1, "entity/wolf/wolf_striped");
    let black = of(Species::Cat, "minecraft:black");
    assert_eq!(body(&black).1, "looks:entity/cat/black_synced");
    let mut stray_cat = mob_of_species(Species::Cat);
    stray_cat.extra.variant = 255;
    assert_eq!(body(&stray_cat).1, "entity/cat/cat_all_black");
    // Leave no synced looks behind for tests that draw the built-in
    // tables without taking the guard.
    crate::mobs::pack_variants::install_synced_looks(
        &horizon_protocol::registry::Dynamic::default(),
    );
    // A new configuration's looks replace the drawn ones at once: the pale
    // wolf is vanilla's own again (`wolf_variant/pale`'s wild asset).
    assert_eq!(body(&pale).1, "entity/wolf/wolf");
}

#[test]
fn rabbit_texture_table_matches_every_variant_toast_and_age() {
    let mut m = mob_of_species(Species::Rabbit);
    for variant in [0u8, 1, 2, 3, 4, 5, 6, 99, 255] {
        m.extra.variant = variant;
        let name = match variant {
            1 => "white",
            2 => "black",
            3 => "white_splotched",
            4 => "gold",
            5 => "salt",
            99 => "caerbannog",
            _ => "brown",
        };
        for baby in [false, true] {
            m.extra.age = if baby { -24_000 } else { 0 };
            assert_eq!(m.is_baby(), baby);
            let suffix = if baby { "_baby" } else { "" };
            let expected = format!("entity/rabbit/rabbit_{name}{suffix}");
            assert_eq!(
                body(&m).1.as_ref(),
                expected.as_str(),
                "rabbit variant={variant} baby={baby}"
            );
        }
    }
    m.custom_name = Some("Toast".into());
    for variant in [0u8, 1, 99] {
        m.extra.variant = variant;
        for baby in [false, true] {
            m.extra.age = if baby { -24_000 } else { 0 };
            let suffix = if baby { "_baby" } else { "" };
            let expected = format!("entity/rabbit/rabbit_toast{suffix}");
            assert_eq!(
                body(&m).1.as_ref(),
                expected.as_str(),
                "toast rabbit variant={variant} baby={baby}"
            );
        }
    }
}

#[test]
fn fox_texture_table_matches_every_variant_sleep_and_age() {
    let mut m = mob_of_species(Species::Fox);
    for variant in [0u8, 1, 2, 255] {
        m.extra.variant = variant;
        let snow = if variant == 0 { "" } else { "_snow" };
        for sleeping in [false, true] {
            m.extra.ints[0] = if sleeping {
                crate::mobs::fox::SLEEPING
            } else {
                0
            };
            let sleep = if sleeping { "_sleep" } else { "" };
            for baby in [false, true] {
                m.extra.age = if baby { -24_000 } else { 0 };
                assert_eq!(m.is_baby(), baby);
                let suffix = if baby { "_baby" } else { "" };
                let expected = format!("entity/fox/fox{snow}{sleep}{suffix}");
                assert_eq!(
                    body(&m).1.as_ref(),
                    expected.as_str(),
                    "fox variant={variant} sleeping={sleeping} baby={baby}"
                );
            }
        }
    }
}

#[test]
fn pig_cow_and_chicken_texture_tables_match_every_variant_and_age() {
    for (species, stem) in [
        (Species::Pig, "pig"),
        (Species::Cow, "cow"),
        (Species::Chicken, "chicken"),
    ] {
        let mut m = mob_of_species(species);
        // Past the game's own entries only 255: the indices after them are the
        // entries packs add (`pack_variants`), which draw with their own textures.
        for variant in [0u8, 1, 2, 255] {
            m.extra.variant = variant;
            let climate = match variant {
                1 => "warm",
                2 => "cold",
                _ => "temperate",
            };
            for baby in [false, true] {
                m.extra.age = if baby { -24_000 } else { 0 };
                assert_eq!(m.is_baby(), baby);
                let suffix = if baby { "_baby" } else { "" };
                let expected = format!("entity/{stem}/{stem}_{climate}{suffix}");
                assert_eq!(
                    body(&m).1.as_ref(),
                    expected.as_str(),
                    "{stem} variant={variant} baby={baby}"
                );
            }
        }
    }
}

#[test]
fn axolotl_parrot_and_frog_texture_tables_match_every_variant_and_age() {
    const AXOLOTLS: [&str; 5] = ["lucy", "wild", "gold", "cyan", "blue"];
    let mut axolotl = mob_of_species(Species::Axolotl);
    for variant in (0u8..=6).chain([255]) {
        axolotl.extra.variant = variant;
        let name = AXOLOTLS[usize::from(variant).min(AXOLOTLS.len() - 1)];
        for baby in [false, true] {
            axolotl.extra.age = if baby { -24_000 } else { 0 };
            assert_eq!(axolotl.is_baby(), baby);
            let suffix = if baby { "_baby" } else { "" };
            let expected = format!("entity/axolotl/axolotl_{name}{suffix}");
            assert_eq!(
                body(&axolotl).1.as_ref(),
                expected.as_str(),
                "axolotl variant={variant} baby={baby}"
            );
        }
    }

    const PARROTS: [&str; 5] = ["red_blue", "blue", "green", "yellow_blue", "grey"];
    let mut parrot = mob_of_species(Species::Parrot);
    for variant in (0u8..=6).chain([255]) {
        parrot.extra.variant = variant;
        let name = PARROTS[usize::from(variant).min(PARROTS.len() - 1)];
        let expected = format!("entity/parrot/parrot_{name}");
        assert_eq!(
            body(&parrot).1.as_ref(),
            expected.as_str(),
            "parrot variant={variant}"
        );
    }

    let mut frog = mob_of_species(Species::Frog);
    // Past the game's own entries only 255: the indices after them are the
    // entries packs add (`pack_variants`), which draw with their own textures.
    for variant in [0u8, 1, 2, 255] {
        frog.extra.variant = variant;
        let name = match variant {
            1 => "warm",
            2 => "cold",
            _ => "temperate",
        };
        let expected = format!("entity/frog/frog_{name}");
        assert_eq!(
            body(&frog).1.as_ref(),
            expected.as_str(),
            "frog variant={variant}"
        );
    }
}

#[test]
fn villager_layer_texture_tables_match_every_type_level_and_age() {
    const BIOMES: [&str; 7] = [
        "plains", "desert", "jungle", "savanna", "snow", "swamp", "taiga",
    ];
    const LEVELS: [&str; 5] = ["stone", "iron", "gold", "emerald", "diamond"];
    assert_eq!(VILLAGER_TYPES, BIOMES);
    for (species, dir) in [
        (Species::Villager, "villager"),
        (Species::ZombieVillager, "zombie_villager"),
    ] {
        let mut m = mob_of_species(species);
        for variant in 0u8..=14 {
            m.extra.variant = variant;
            let biome = BIOMES[usize::from(variant) % BIOMES.len()];
            for baby in [false, true] {
                m.extra.age = if baby { -24_000 } else { 0 };
                assert_eq!(m.is_baby(), baby);
                let sub = if baby { "baby" } else { "type" };
                let expected = format!("entity/{dir}/{sub}/{biome}");
                let out = layers(&m, 0.0, &Default::default());
                assert_eq!(
                    out[0].texture.as_ref(),
                    expected.as_str(),
                    "{dir} variant={variant} baby={baby}"
                );
            }
        }
        m.extra.age = 0;
        m.extra.variant = 2;
        m.extra.profession = crate::mobs::villager::ProfessionState::from_id("minecraft:librarian");
        for level in [-1i32, 0, 1, 2, 3, 4, 5, 6, 99] {
            m.extra.villager_level = level;
            let tier = LEVELS[(level.clamp(1, 5) - 1) as usize];
            let expected = format!("entity/{dir}/profession_level/{tier}");
            let out = layers(&m, 0.0, &Default::default());
            assert_eq!(out.len(), 3, "{dir} level={level}");
            assert_eq!(
                out[2].texture.as_ref(),
                expected.as_str(),
                "{dir} level={level}"
            );
        }
    }
}

#[test]
fn companion_mob_texture_tables_match_expected_paths() {
    const DYE_COLORS: [&str; 16] = [
        "white",
        "orange",
        "magenta",
        "light_blue",
        "yellow",
        "lime",
        "pink",
        "gray",
        "light_gray",
        "cyan",
        "purple",
        "blue",
        "brown",
        "green",
        "red",
        "black",
    ];

    // Copper golem body & eyes.
    let mut golem = mob_of_species(Species::CopperGolem);
    for (variant, suffix) in [
        (0u8, ""),
        (1, "_exposed"),
        (2, "_weathered"),
        (3, "_oxidized"),
        (4, "_oxidized"),
        (255, "_oxidized"),
    ] {
        golem.extra.variant = variant;
        let expected_body = format!("entity/copper_golem/copper_golem{suffix}");
        let expected_eyes = format!("entity/copper_golem/copper_golem_eyes{suffix}");
        assert_eq!(
            crate::mobs::copper_golem::texture(&golem),
            expected_body.as_str()
        );
        assert_eq!(
            crate::mobs::copper_golem::eye_texture(&golem),
            expected_eyes.as_str()
        );
    }

    // Equine body & markings.
    const HORSE_COLORS: [&str; 7] = [
        "white",
        "creamy",
        "chestnut",
        "brown",
        "black",
        "gray",
        "darkbrown",
    ];
    const HORSE_MARKINGS: [&str; 5] = ["", "white", "whitefield", "whitedots", "blackdots"];
    assert_eq!(crate::mobs::equine::COLORS, HORSE_COLORS);
    assert_eq!(crate::mobs::equine::MARKINGS, HORSE_MARKINGS);
    let mut horse = mob_of_species(Species::Horse);
    for variant in (0u8..=8).chain([255]) {
        horse.extra.variant = variant;
        let color = HORSE_COLORS[usize::from(variant).min(HORSE_COLORS.len() - 1)];
        for baby in [false, true] {
            horse.extra.age = if baby { -24_000 } else { 0 };
            let suffix = if baby { "_baby" } else { "" };
            let expected = format!("entity/horse/horse_{color}{suffix}");
            assert_eq!(crate::mobs::equine::texture(&horse), expected.as_str());
        }
    }
    for variant2 in (0u8..=6).chain([255]) {
        horse.extra.variant2 = variant2;
        let mk = HORSE_MARKINGS[usize::from(variant2).min(HORSE_MARKINGS.len() - 1)];
        for baby in [false, true] {
            horse.extra.age = if baby { -24_000 } else { 0 };
            let suffix = if baby { "_baby" } else { "" };
            let expected =
                (!mk.is_empty()).then(|| format!("entity/horse/horse_markings_{mk}{suffix}"));
            assert_eq!(crate::mobs::equine::markings(&horse), expected.as_deref());
        }
    }
    for (species, stem) in [
        (Species::Donkey, "entity/horse/donkey"),
        (Species::Mule, "entity/horse/mule"),
        (Species::SkeletonHorse, "entity/horse/horse_skeleton"),
        (Species::Camel, "entity/camel/camel"),
        (Species::ZombieHorse, "entity/horse/horse_zombie"),
    ] {
        let mut m = mob_of_species(species);
        for baby in [false, true] {
            m.extra.age = if baby { -24_000 } else { 0 };
            assert_eq!(m.is_baby(), baby);
            let suffix = if baby { "_baby" } else { "" };
            let expected = format!("{stem}{suffix}");
            assert_eq!(crate::mobs::equine::texture(&m), expected.as_str());
        }
    }
    assert_eq!(
        crate::mobs::equine::texture(&mob_of_species(Species::CamelHusk)),
        "entity/camel/camel_husk"
    );

    // Llama coat & decor.
    const LLAMA_COATS: [&str; 4] = ["creamy", "white", "brown", "gray"];
    assert_eq!(crate::mobs::llama::VARIANTS, LLAMA_COATS);
    let mut llama = mob_of_species(Species::Llama);
    for variant in (0u8..=5).chain([255]) {
        llama.extra.variant = variant;
        let coat = LLAMA_COATS[usize::from(variant).min(LLAMA_COATS.len() - 1)];
        for baby in [false, true] {
            llama.extra.age = if baby { -24_000 } else { 0 };
            let suffix = if baby { "_baby" } else { "" };
            let expected = format!("entity/llama/llama_{coat}{suffix}");
            assert_eq!(crate::mobs::llama::texture(&llama), expected.as_str());
        }
    }
    llama.extra.age = 0;
    let carpet_layers = vec![("entity/equipment/llama_body/red".to_owned(), None)];
    let worn_carpet = super::WornArmor {
        body: Some(&carpet_layers),
        ..Default::default()
    };
    assert_eq!(
        super::layers(&llama, 0.0, &worn_carpet)
            .iter()
            .map(|l| (l.model.as_ref(), l.texture.as_ref()))
            .collect::<Vec<_>>(),
        [("llama#decor", "entity/equipment/llama_body/red")]
    );
    llama.extra.age = -24_000;
    assert!(super::layers(&llama, 0.0, &worn_carpet).is_empty());
    assert!(crate::mobs::llama::trader_decor(&llama).is_none());
    let mut trader = mob_of_species(Species::TraderLlama);
    for (baby, model, tex) in [
        (
            false,
            "llama#decor",
            "entity/equipment/llama_body/trader_llama",
        ),
        (
            true,
            "llama_baby#decor",
            "entity/equipment/llama_body/trader_llama_baby",
        ),
    ] {
        trader.extra.age = if baby { -24_000 } else { 0 };
        let decor = crate::mobs::llama::trader_decor(&trader).expect("trader decor");
        assert_eq!(decor.0, model);
        assert_eq!(decor.1, tex);
    }

    // Panda adult & baby genes.
    const PANDA_GENES: [&str; 7] = [
        "normal",
        "lazy",
        "worried",
        "playful",
        "brown",
        "weak",
        "aggressive",
    ];
    assert_eq!(crate::mobs::panda::GENES, PANDA_GENES);
    let mut panda = mob_of_species(Species::Panda);
    for gene in (0u8..=8).chain([255]) {
        panda.extra.variant = gene;
        panda.extra.variant2 = gene;
        let name = PANDA_GENES[usize::from(gene).min(PANDA_GENES.len() - 1)];
        for baby in [false, true] {
            panda.extra.age = if baby { -24_000 } else { 0 };
            assert_eq!(panda.is_baby(), baby);
            let expected = match (baby, name) {
                (false, "normal") => "entity/panda/panda".to_string(),
                (false, g) => format!("entity/panda/panda_{g}"),
                (true, "normal") => "entity/panda/panda_baby".to_string(),
                (true, g) => format!("entity/panda/{g}_panda_baby"),
            };
            assert_eq!(
                crate::mobs::panda::texture(&panda),
                expected.as_str(),
                "panda gene={gene} baby={baby}"
            );
        }
    }

    // Shulker shell colors (0..=15 dyed, 16..=127 undyed, negative i8 -> white).
    let mut shulker = mob_of_species(Species::Shulker);
    for (i, color) in DYE_COLORS.iter().enumerate() {
        shulker.extra.color = i as u8;
        let expected = format!("entity/shulker/shulker_{color}");
        assert_eq!(crate::mobs::shulker::texture(&shulker), expected.as_str());
    }
    for undyed in [16u8, 17, 127] {
        shulker.extra.color = undyed;
        assert_eq!(
            crate::mobs::shulker::texture(&shulker),
            "entity/shulker/shulker"
        );
    }
    for neg in [128u8, 255] {
        shulker.extra.color = neg;
        assert_eq!(
            crate::mobs::shulker::texture(&shulker),
            "entity/shulker/shulker_white"
        );
    }

    // Happy ghast harnesses.
    for color in DYE_COLORS.iter().copied().chain(["custom"]) {
        let item = format!("minecraft:{color}_harness");
        let tex = crate::mobs::happy_ghast::harness_texture(&item).expect("harness");
        let expected = format!("entity/equipment/happy_ghast_body/{color}_harness");
        assert_eq!(tex.as_ref(), expected.as_str());
    }
    assert!(crate::mobs::happy_ghast::harness_texture("minecraft:saddle").is_none());

    // Nautilus body & armour.
    let mut nautilus = mob_of_species(Species::Nautilus);
    for (baby, expected) in [
        (false, "entity/nautilus/nautilus"),
        (true, "entity/nautilus/nautilus_baby"),
    ] {
        nautilus.extra.age = if baby { -24_000 } else { 0 };
        assert_eq!(crate::mobs::nautilus::texture(&nautilus), expected);
    }
    let mut zombie_nautilus = mob_of_species(Species::ZombieNautilus);
    for (variant, expected) in [
        (0u8, "entity/nautilus/zombie_nautilus"),
        (1, "entity/nautilus/zombie_nautilus_coral"),
        (255, "entity/nautilus/zombie_nautilus"),
    ] {
        zombie_nautilus.extra.variant = variant;
        assert_eq!(crate::mobs::nautilus::texture(&zombie_nautilus), expected);
    }
    nautilus.extra.age = 0;
    let shell_layers = vec![("entity/equipment/nautilus_body/gold".to_owned(), None)];
    let worn_shell = super::WornArmor {
        body: Some(&shell_layers),
        ..Default::default()
    };
    assert_eq!(
        super::layers(&nautilus, 0.0, &worn_shell)
            .iter()
            .map(|l| (l.model.as_ref(), l.texture.as_ref()))
            .collect::<Vec<_>>(),
        [("nautilus_armor#main", "entity/equipment/nautilus_body/gold")]
    );
    assert!(super::layers(&nautilus, 0.0, &super::WornArmor::default()).is_empty());
}

/// horizon-rust/horizon#29147: the horse armour's body is the horse's own box, so it has to
/// draw nearer to the camera than the markings (`VIEW_OFFSET_Z_LAYERING`), which blend in
/// after it with improved transparency on. A screen's preview draws in layer order and has
/// no camera to move toward.
#[test]
fn horse_armour_draws_in_front_of_the_markings() {
    let face = serde_json::json!({"children": {"body": {"polygons": [
        [[-5.0, 3.0, -17.0, 0.0, 0.0], [5.0, 3.0, -17.0, 1.0, 0.0],
         [5.0, 13.0, -17.0, 1.0, 1.0], [-5.0, 13.0, -17.0, 0.0, 1.0]]]}}});
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:horse".into();
    kind.species = Species::Horse;
    kind.model = Arc::new(Part::parse("root", &face));
    for layer in ["horse#main", "horse#saddle", "horse_armor#main"] {
        kind.layers.insert(layer.into(), kind.model.clone());
    }
    let mut horse = Mob::new(
        1,
        Arc::new(kind),
        horizon_core::geometry::Vec3::new(3.0, 64.0, -5.0),
        30.0,
    );
    // White dots, a saddle and leather armour: a dyed base and its overlay.
    horse.extra.variant2 = 3;
    horse.extra.set_saddled(true);
    let leather = [
        (
            "entity/equipment/horse_body/leather".to_owned(),
            Some(0x00FF_FFFF),
        ),
        (
            "entity/equipment/horse_body/leather_overlay".to_owned(),
            None,
        ),
    ];
    let worn = super::WornArmor {
        body: Some(&leather[..]),
        ..Default::default()
    };
    let data = super::empty_mob_data();
    let draw = || {
        let mut out = Vec::new();
        super::render_with(
            &horse,
            1.0,
            glam::DVec3::new(0.0, 65.6, 0.0),
            &|_| Some([0.0, 0.0, 1.0, 1.0]),
            0xF0_00F0,
            &data,
            &worn,
            &[],
            &mut out,
        );
        // The body, the markings, the saddle and the armour's two layers.
        assert_eq!(out.len(), 5 * 4);
        out.chunks(4)
            .map(|quad| std::array::from_fn::<_, 4, _>(|i| glam::Vec3::from_array(quad[i].pos)))
            .collect::<Vec<_>>()
    };
    let world = draw();
    assert_eq!(world[0], world[1], "the markings lie on the body");
    for layer in &world[2..] {
        for (equipment, marking) in layer.iter().zip(&world[1]) {
            let expected = *marking * (4095.0 / 4096.0);
            assert!(
                equipment.abs_diff_eq(expected, 2e-6),
                "{equipment} is not {marking} moved toward the camera"
            );
            assert!(equipment.length() < marking.length());
        }
    }
    let preview = crate::mobs::cem_anim::in_gui(draw);
    assert!(preview.iter().all(|layer| *layer == world[0]));
}

#[test]
fn a_player_cape_uses_the_cem_model_and_animation() {
    let root = std::env::temp_dir().join(format!("horizon-cape-cem-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let cem_dir = root.join("assets/minecraft/optifine/cem");
    std::fs::create_dir_all(&cem_dir).unwrap();
    std::fs::write(
        cem_dir.join("player_cape.jem"),
        r#"{"models": [{"part": "cape", "id": "cape", "translate": [0, 0, 0],
            "boxes": [{"coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0]}],
            "animations": [{"cape.tx": "16"}]}]}"#,
    )
    .unwrap();
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:player".into();
    kind.species = Species::Mannequin;
    kind.anim = crate::mobs::Anim::Humanoid { zombie_arms: false };
    kind.model = Arc::new(Part::parse(
        "root",
        &serde_json::json!({"children": {"body": {}}}),
    ));
    let cape = serde_json::json!({"children": {"cape": {"pose": [0.0, 0.0, 0.0], "polygons": [
        [[0.0, 0.0, 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0, 0.0],
         [1.0, 0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.0, 0.0, 1.0]]]}}});
    kind.layers
        .insert("player#cape".into(), Arc::new(Part::parse("root", &cape)));
    let kind = Arc::new(kind);
    let m = Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
    let source = horizon_assets::resource_source::ResourceSource::directory(root.clone());
    let types = [(kind.id.clone(), kind)].into_iter().collect();
    let cem = crate::mobs::cem::CemModels::load(&source, &types);
    std::fs::remove_dir_all(&root).unwrap();
    let data = super::empty_mob_data();
    *data.cem.write().unwrap() = Arc::new(cem);
    let mut out = Vec::new();
    super::cape(
        &m,
        0.0,
        glam::Mat4::IDENTITY,
        [0.0, 0.0, 1.0, 1.0],
        0xF0_00F0,
        &data,
        &|_| None,
        &mut out,
    );
    assert_eq!(out.len(), 24, "the jem's box replaces the vanilla quad");
    let max_x = out.iter().map(|v| v.pos[0]).fold(f32::MIN, f32::max);
    assert!(
        max_x > 0.9,
        "the cape animation moved the box: max x {max_x}"
    );
}
