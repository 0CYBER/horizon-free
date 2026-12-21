use super::*;
use std::fs;
use std::path::Path;

fn plane(name: &str, children: Vec<Part>) -> Part {
    Part {
        name: name.into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: vec![Polygon {
            normal: [0.0, 0.0, -1.0],
            cull_back: false,
            vertices: [[0.0; 5]; 4],
        }],
        children,
    }
}
fn get<'a>(part: &'a Part, name: &str) -> &'a Part {
    fn walk<'a>(p: &'a Part, name: &str) -> Option<&'a Part> {
        (p.name == name)
            .then_some(p)
            .or_else(|| p.children.iter().find_map(|c| walk(c, name)))
    }
    walk(part, name).unwrap()
}

#[test]
fn model_rules_read_resolved_resources_and_enforce_the_byte_limit() {
    use horizon_assets::resource_source::Resource;
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([
        (
            "assets/minecraft/optifine/cem/cow.properties".into(),
            Resource::bytes(b"models.2=1\nblocks.2=grass_block\n".to_vec()),
        ),
        (
            "assets/minecraft/optifine/cem/large.properties".into(),
            Resource::bytes(vec![b' '; MAX_BYTES + 1]),
        ),
    ]));
    assert!(!load_rules(&source, "assets/minecraft/optifine/cem/cow.jem").is_empty());
    assert!(load_rules(&source, "assets/minecraft/optifine/cem/large.jem").is_empty());
    assert!(load_rules(&source, "assets/minecraft/optifine/cem/missing.jem").is_empty());
}

#[test]
fn layer_names() {
    for (name, key) in [
        ("zombie", "zombie#main"),
        ("zombie_baby", "zombie_baby#main"),
        ("sheep_wool", "sheep#wool"),
        ("sheep_baby_wool", "sheep_baby#wool"),
        ("drowned_baby_outer", "drowned_baby#outer"),
        ("cold_chicken", "cold_chicken#main"),
        ("puffer_fish_big", "pufferfish_big#main"),
        ("tropical_fish_pattern_b", "tropical_fish_large#pattern"),
        ("sheep_wool_undercoat", "sheep#wool_undercoat"),
        ("warden_heart", "warden#heart"),
        ("breeze_eyes", "breeze#eyes"),
        ("sulfur_cube_small_inner", "sulfur_cube_small#inner"),
    ] {
        assert_eq!(layer_key(name), key, "{name}");
    }
    assert_eq!(
        baby_names("sheep_wool").collect::<Vec<_>>(),
        ["sheep_baby_wool", "sheep_wool_baby"]
    );
    // An armour model reshapes the per-slot layers; the babies' have their own.
    assert_eq!(
        layer_keys("zombie_outer_armor"),
        ["zombie#helmet", "zombie#chestplate", "zombie#boots"]
    );
    assert_eq!(layer_keys("zombie_inner_armor"), ["zombie#leggings"]);
    assert_eq!(
        layer_keys("zombie_baby_outer_armor"),
        [
            "zombie_baby#helmet",
            "zombie_baby#chestplate",
            "zombie_baby#boots"
        ]
    );
    // A name that is not one of the two keeps a layer of its own.
    assert_eq!(layer_keys("zombie_outer"), ["zombie_outer#main"]);
    assert_eq!(
        layer_keys("zombie_horse_armor"),
        ["undead_horse_armor#main"]
    );
}

#[test]
fn part_names() {
    for (model, part, vanilla) in [
        ("zombie", "headwear", "hat"),
        ("zombie", "left_arm", "left_arm"),
        ("cow", "leg1", "right_hind_leg"),
        ("cow", "leg4", "left_front_leg"),
        ("spider", "leg5", "right_middle_front_leg"),
        ("spider", "neck", "body0"),
        ("ghast", "tentacle1", "tentacle0"),
        ("blaze", "stick12", "part11"),
        ("camel", "back_left_leg", "left_hind_leg"),
        ("villager", "headwear2", "hat_rim"),
        ("wither", "head2", "right_head"),
        ("strider", "hair_left_top", "left_top_bristle"),
        ("puffer_fish_big", "spikes_front_top", "top_front_fin"),
        ("squid", "tentacle0", "tentacle0"),
        ("puffer_fish_medium", "fin_left", "left_blue_fin"),
        ("puffer_fish_small", "fin_right", "right_fin"),
        ("rabbit", "left_foot", "left_haunch"),
        ("rabbit", "right_thigh", "right_hind_leg"),
        // Entity Model Features' `EMFModelMappings`.
        ("wolf", "mane", "upper_body"),
        ("wolf_armor", "mane", "upper_body"),
        ("wolf_collar", "mane", "upper_body"),
        ("guardian", "body", "head"),
        ("elder_guardian", "body", "head"),
        ("salmon", "fin_back_1", "top_front_fin"),
        ("salmon_large", "fin_back_2", "top_back_fin"),
        ("salmon_small", "tail", "back_fin"),
        ("puffer_fish_small", "eye_left", "left_eye"),
        ("puffer_fish_small", "eye_right", "right_eye"),
        ("puffer_fish_small", "tail", "back_fin"),
        ("tropical_fish_pattern_a", "fin_top", "top_fin"),
        ("tropical_fish_pattern_b", "fin_top", "top_fin"),
        ("breeze", "wind_middle", "wind_mid"),
        ("breeze_wind", "wind_middle", "wind_mid"),
        ("rabbit", "left_arm", "left_front_leg"),
        ("rabbit", "right_arm", "right_front_leg"),
        ("happy_ghast_harness", "body", "harness"),
    ] {
        assert_eq!(vanilla_part(model, part), vanilla, "{model} {part}");
    }
}

#[test]
fn random_model_rules_feed_rule_index() {
    // Fresh Animations' cow: rule 2 grazes on grass, wheat or hay.
    let cow = parse_rules("models.2=1\nblocks.2=grass_block wheat hay_block");
    assert_eq!(
        matching_rule_index(&cow, Some("minecraft:grass_block"), false, false, false),
        2.0
    );
    assert_eq!(
        matching_rule_index(&cow, Some("stone"), false, false, false),
        0.0
    );
    assert_eq!(matching_rule_index(&cow, None, false, false, false), 0.0);
    // A bee on a flower without nectar; a sleeping villager; a sheared snow golem.
    let bee = parse_rules("models.2=1\nblocks.2=dandelion poppy\nnbt.2.HasNectar=0");
    assert_eq!(
        matching_rule_index(&bee, Some("poppy"), false, false, false),
        2.0
    );
    assert_eq!(
        matching_rule_index(&bee, Some("poppy"), false, true, false),
        0.0
    );
    let villager = parse_rules("models.1=1\nnbt.1.sleeping_pos=exists:true");
    assert_eq!(
        matching_rule_index(&villager, None, true, false, false),
        1.0
    );
    assert_eq!(
        matching_rule_index(&villager, None, false, false, false),
        0.0
    );
    let golem = parse_rules("models.1=1\nnbt.1.Pumpkin=raw:1b");
    assert_eq!(matching_rule_index(&golem, None, false, false, true), 1.0);
    assert_eq!(matching_rule_index(&golem, None, false, false, false), 0.0);
    // A rule without conditions is a plain variant, never a state.
    let plain = parse_rules("models.3=1");
    assert_eq!(
        matching_rule_index(&plain, Some("grass_block"), true, true, true),
        0.0
    );
}

#[test]
fn files_reshape_their_layers_and_babies_fall_back() {
    let root = std::env::temp_dir().join(format!("horizon-cem-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let cem = root.join("assets/minecraft/optifine/cem");
    fs::create_dir_all(cem.join("zombie")).unwrap();
    let box_ = r#""boxes": [{"coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0]}]"#;
    fs::write(
        cem.join("zombie/zombie.jem"),
        format!(
            r#"{{"texture": "textures/entity/zombie/green.png", "models": [
                    {{"part": "head", {box_}}},
                    {{"part": "headwear", "attach": true, "scale": 2, {box_}}},
                    {{"part": "tail", {box_}}}]}}"#
        ),
    )
    .unwrap();
    // Picked over optifine/cem's, though nothing reads EMF's here but its folder.
    fs::create_dir_all(root.join("assets/minecraft/emf/cem")).unwrap();
    fs::write(
        root.join("assets/minecraft/emf/cem/cow.jem"),
        format!(r#"{{"models": [{{"part": "leg1", {box_}}}]}}"#),
    )
    .unwrap();
    fs::write(cem.join("cow.jem"), "{").unwrap();
    let zombie = Arc::new(plane(
        "root",
        vec![plane("head", vec![plane("hat", vec![])])],
    ));
    let cow = Arc::new(plane("root", vec![plane("right_hind_leg", vec![])]));
    let vanilla: HashMap<&str, (&Arc<Part>, &str)> = [
        ("zombie#main", (&zombie, "minecraft:zombie")),
        ("zombie_baby#main", (&zombie, "minecraft:zombie")),
        ("cow#main", (&cow, "minecraft:cow")),
    ]
    .into_iter()
    .collect();
    let (models, _) = CemModels::from_files(
        &ResourceSource::directory(root.clone()),
        &jem_files(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_owned(),
        )),
        &vanilla,
    );
    fs::remove_dir_all(&root).unwrap();

    let adult = models.layer("zombie#main").unwrap();
    assert_eq!(adult.texture.as_deref(), Some("entity/zombie/green"));
    let head = get(&adult.model, "head");
    // Replaced: the head's own face goes, its hat stays, the custom box joins as a child.
    assert_eq!(head.polygons.len(), 0);
    assert_eq!(get(&adult.model, "cem#0").polygons.len(), 6);
    // Attached: the hat keeps its face beside the scaled custom box.
    let hat = get(&adult.model, "hat");
    assert_eq!(hat.polygons.len(), 1);
    assert_eq!(get(hat, "cem#1").pose[6..], [2.0, 2.0, 2.0]);
    // The baby has no file of its own: it takes the adult's.
    let baby = models.layer("zombie_baby#main").unwrap();
    assert_eq!(get(&baby.model, "head").polygons.len(), 0);
    let leg = get(&models.layer("cow#main").unwrap().model, "right_hind_leg");
    assert_eq!((leg.polygons.len(), leg.children.len()), (0, 1));
    assert!(models.layer("sheep#main").is_none());
}

#[test]
fn random_models_load_the_numbered_files_their_rules_name() {
    let root = std::env::temp_dir().join(format!("horizon-cem-variants-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let cem = root.join("assets/minecraft/optifine/cem");
    fs::create_dir_all(&cem).unwrap();
    let boxes = |n: usize| {
        let one = r#"{"coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0]}"#;
        vec![one; n].join(",")
    };
    let jem = |n: usize, texture: &str| {
        format!(
            r#"{{"texture": "{texture}", "models": [{{"part": "head", "boxes": [{}]}}]}}"#,
            boxes(n)
        )
    };
    fs::write(
        cem.join("creeper.jem"),
        jem(1, "textures/entity/creeper/a.png"),
    )
    .unwrap();
    fs::write(
        cem.join("creeper2.jem"),
        jem(2, "textures/entity/creeper/b.png"),
    )
    .unwrap();
    // Named by no rule: never loaded. Named but missing (4): the file's own draws.
    fs::write(
        cem.join("creeper3.jem"),
        jem(3, "textures/entity/creeper/c.png"),
    )
    .unwrap();
    fs::write(
        cem.join("creeper.properties"),
        "models.1=1 2 4\nbiomes.1=swamp\n",
    )
    .unwrap();
    let creeper = Arc::new(plane("root", vec![plane("head", vec![])]));
    let vanilla: HashMap<&str, (&Arc<Part>, &str)> =
        [("creeper#main", (&creeper, "minecraft:creeper"))]
            .into_iter()
            .collect();
    let source = ResourceSource::directory(root.clone());
    let (models, _) = CemModels::from_files(&source, &jem_files(&source), &vanilla);
    fs::remove_dir_all(&root).unwrap();

    assert!(models.has_variants());
    let rules = models.model_rules("creeper#main").expect("the rules");
    let swamp = horizon_optifine::random::Facts {
        biome: Some("minecraft:swamp"),
        ..Default::default()
    };
    assert_eq!(rules.select(&swamp, 1), 2, "1 % 3: the second of 1 2 4");
    let boxes_of = |pick| {
        let layer = models.layer_picked("creeper#main", pick).unwrap();
        let head = get(&layer.model, "head");
        (
            head.children
                .iter()
                .map(|c| c.polygons.len())
                .sum::<usize>(),
            layer.texture.clone(),
        )
    };
    assert_eq!(boxes_of(1), (6, Some("entity/creeper/a".into())));
    assert_eq!(boxes_of(2), (12, Some("entity/creeper/b".into())));
    assert_eq!(boxes_of(4), boxes_of(1));
    assert_eq!(boxes_of(3), boxes_of(1));
}

#[test]
fn a_pre_1_21_5_pig_paints_with_its_old_texture() {
    // Conquest's pig: the head replaced, the legs left vanilla.
    let pig = r#"{"textureSize": [64, 32], "models": [{"part": "head", "translate": [5, 9.7, -11],
            "boxes": [{"coordinates": [-11, -14, 3, 8, 8, 8], "uvNorth": [8, 8, 16, 16]}]}]}"#;
    let mut leg = plane("right_hind_leg", vec![]);
    leg.polygons[0].vertices[2][4] = 0.3125; // v 20 of the 64x64 texture
    let tree = plane("root", vec![plane("head", vec![]), leg]);
    let files = [("optifine/cem/pig.jem", pig)];
    let new = models("legacy-new", &files, &["pig#main"], &tree);
    assert_eq!(
        new.layer("pig#main")
            .unwrap()
            .texture_for("entity/pig/pig_temperate"),
        None
    );
    let files = [files[0], ("textures/entity/pig/pig.png", "")];
    let old = models("legacy-old", &files, &["pig#main"], &tree);
    let layer = old.layer("pig#main").unwrap();
    assert_eq!(
        layer.texture_for("entity/pig/pig_warm"),
        Some("entity/pig/pig")
    );
    // The leg's v 20 is 20 of the old texture's 32; the pack's own box keeps its UVs.
    let leg = get(&layer.model, "right_hind_leg");
    assert_eq!(leg.polygons[0].vertices[2][4], 0.625);
    assert_eq!(get(&layer.model, "cem#0").polygons[0].vertices[0][4], 0.25);
}

#[test]
fn a_pre_1_21_5_pig_keeps_its_random_models() {
    let pig = |boxes: usize| {
        let boxes = vec![r#"{"coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0]}"#; boxes];
        format!(
            r#"{{"textureSize": [64, 32], "models": [{{"part": "head", "boxes": [{}]}}]}}"#,
            boxes.join(",")
        )
    };
    let mut leg = plane("right_hind_leg", vec![]);
    leg.polygons[0].vertices[2][4] = 0.3125; // v 20 of the 64x64 texture
    let tree = plane("root", vec![plane("head", vec![]), leg]);
    let (one, two) = (pig(1), pig(2));
    let files = [
        ("optifine/cem/pig.jem", one.as_str()),
        ("optifine/cem/pig2.jem", two.as_str()),
        ("optifine/cem/pig.properties", "models.1=2\n"),
        ("textures/entity/pig/pig.png", ""),
    ];
    let keys = ["pig#main", "cold_pig#main"];
    let pigs = models("legacy-variants", &files, &keys, &tree);
    for key in keys {
        assert!(pigs.model_rules(key).is_some(), "{key}");
        let variant = pigs.layer_picked(key, 2).unwrap();
        assert_eq!(get(&variant.model, "cem#0").polygons.len(), 12, "{key}");
        assert_eq!(
            variant.texture_for("entity/pig/pig_cold"),
            Some("entity/pig/pig")
        );
        let leg = get(&variant.model, "right_hind_leg");
        assert_eq!(
            leg.polygons[0].vertices[2][4], 0.625,
            "{key}: the old layout"
        );
    }
}

#[test]
fn a_pre_1_21_5_pack_paints_variants_with_the_adults_old_texture() {
    // A pig without a `.jem`, its head with a face past the old texture's bottom.
    let mut head = plane("head", vec![]);
    let mut newer = head.polygons[0].clone();
    newer.vertices[2][4] = 0.578125; // v 37 of 64: past the old 32
    head.polygons.push(newer);
    let tree = plane("root", vec![head]);
    let keys = ["pig#main", "cold_pig#main"];
    let files = [("textures/entity/pig/pig.png", "")];
    let pigs = models("legacy-family", &files, &keys, &tree);
    let cold = pigs.layer("cold_pig#main").unwrap();
    assert_eq!(
        cold.texture_for("entity/pig/pig_cold"),
        Some("entity/pig/pig")
    );
    assert_eq!(get(&cold.model, "head").polygons.len(), 1);
    // A cold pig with a file of its own was made for its own texture.
    let file = format!(r#"{{"models": [{{"part": "head", {BOX}}}]}}"#);
    let files = [files[0], ("optifine/cem/cold_pig.jem", file.as_str())];
    let pigs = models("legacy-own-variant", &files, &keys, &tree);
    let cold = pigs.layer("cold_pig#main").unwrap();
    assert_eq!(cold.texture_for("entity/pig/pig_cold"), None);

    // Mooshrooms take each colour's old name.
    let files = [("textures/entity/cow/red_mooshroom.png", "")];
    let moosh = models("legacy-mooshroom", &files, &["mooshroom#main"], &tree);
    let layer = moosh.layer("mooshroom#main").unwrap();
    let red = layer.texture_for("entity/cow/mooshroom_red");
    assert_eq!(red, Some("entity/cow/red_mooshroom"));
    assert_eq!(layer.texture_for("entity/cow/mooshroom_brown"), None);
    // Without the old names nothing changes.
    let files = [("textures/entity/pig/pig_temperate.png", "")];
    assert!(
        models("legacy-modern", &files, &keys, &tree)
            .layer("pig#main")
            .is_none()
    );
}

const BOX: &str = r#""boxes": [{"coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0]}]"#;

/// A `.jem` with one entry on `part`, attached or replacing it.
fn jem(part: &str, attach: bool) -> String {
    format!(r#"{{"models": [{{"part": "{part}", "attach": {attach}, {BOX}}}]}}"#)
}

/// A fresh pack folder for the test `test` holding `files` (paths under `assets/minecraft/`).
fn pack(test: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("horizon-cem-{test}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    for (path, text) in files {
        let path = root.join("assets/minecraft").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    root
}

/// The models of the pack `files` over the `layers`, the same tree for each.
fn models(test: &str, files: &[(&str, &str)], layers: &[&str], tree: &Part) -> CemModels {
    let root = pack(test, files);
    let tree = Arc::new(tree.clone());
    let vanilla: HashMap<&str, (&Arc<Part>, &str)> = layers
        .iter()
        .map(|k| (*k, (&tree, "minecraft:test")))
        .collect();
    let (models, _) = CemModels::from_files(
        &ResourceSource::directory(root.clone()),
        &jem_files(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_owned(),
        )),
        &vanilla,
    );
    fs::remove_dir_all(&root).unwrap();
    models
}

/// Whether the layer `key`'s part `name` was replaced (lost its own face) or had a box
/// attached (kept it); None without the layer. Either way the box joins as a child.
fn attached(models: &CemModels, key: &str, name: &str) -> Option<bool> {
    let part = get(&models.layer(key)?.model, name);
    assert_eq!(part.children.len(), 1, "{key} {name}: one custom box");
    Some(part.polygons.len() == 1)
}

/// Entity Model Features names a layer that is not `main` `<model>_<layer>`
/// (`sheep_wool_undercoat.jem` for `sheep#wool_undercoat`), and its parts as the model's.
#[test]
fn layer_files_reshape_their_layer_with_the_models_part_names() {
    for (name, key, part, vanilla) in [
        (
            "sheep_wool_undercoat",
            "sheep#wool_undercoat",
            "leg1",
            "right_hind_leg",
        ),
        ("warden_heart", "warden#heart", "torso", "body"),
        ("warden_tendrils", "warden#tendrils", "body", "bone"),
        ("breeze_eyes", "breeze#eyes", "head", "head"),
        ("sulfur_cube_inner", "sulfur_cube#inner", "cube", "cube"),
    ] {
        let tree = plane("root", vec![plane(vanilla, vec![])]);
        let path = format!("optifine/cem/{name}.jem");
        let file = jem(part, false);
        let models = models(name, &[(path.as_str(), file.as_str())], &[key], &tree);
        assert_eq!(attached(&models, key, vanilla), Some(false), "{name}");
    }
}

#[test]
fn a_baby_with_its_own_file_takes_it_not_the_adults() {
    let (adult, baby) = (jem("head", false), jem("head", true));
    let files = [
        ("optifine/cem/zombie.jem", adult.as_str()),
        ("optifine/cem/zombie_baby.jem", baby.as_str()),
    ];
    let tree = plane("root", vec![plane("head", vec![])]);
    let models = models("baby", &files, &["zombie#main", "zombie_baby#main"], &tree);
    assert_eq!(attached(&models, "zombie#main", "head"), Some(false));
    assert_eq!(attached(&models, "zombie_baby#main", "head"), Some(true));
}

#[test]
fn an_armour_model_reshapes_every_layer_it_covers() {
    let (outer, inner) = (jem("head", false), jem("head", true));
    let files = [
        ("optifine/cem/zombie_outer_armor.jem", outer.as_str()),
        ("optifine/cem/zombie_inner_armor.jem", inner.as_str()),
    ];
    let tree = plane("root", vec![plane("head", vec![])]);
    let models = models(
        "armour",
        &files,
        &[
            "zombie#helmet",
            "zombie#chestplate",
            "zombie#boots",
            "zombie#leggings",
            "zombie_baby#helmet",
        ],
        &tree,
    );
    // One `.jem` for the outer armour reshapes the helmet, the chestplate and the boots,
    // the inner one the leggings only, and the baby takes the adult's outer armour.
    assert_eq!(attached(&models, "zombie#helmet", "head"), Some(false));
    assert_eq!(attached(&models, "zombie#chestplate", "head"), Some(false));
    assert_eq!(attached(&models, "zombie#boots", "head"), Some(false));
    assert_eq!(attached(&models, "zombie#leggings", "head"), Some(true));
    assert_eq!(attached(&models, "zombie_baby#helmet", "head"), Some(false));
}

#[test]
fn two_names_of_one_layer_give_it_the_first_by_name() {
    let (llama, trader) = (jem("body", false), jem("body", true));
    let files = [
        ("optifine/cem/trader_llama_decor.jem", trader.as_str()),
        ("optifine/cem/llama_decor.jem", llama.as_str()),
    ];
    let tree = plane("root", vec![plane("body", vec![])]);
    // Written trader first, `llama_decor` still shapes the layer, and the baby's (both
    // fall back to the adult files).
    let models = models("decor", &files, &["llama#decor", "llama_baby#decor"], &tree);
    assert_eq!(attached(&models, "llama#decor", "body"), Some(false));
    assert_eq!(attached(&models, "llama_baby#decor", "body"), Some(false));
}

#[test]
fn other_models_fall_back_but_the_baby_nautilus_does_not() {
    let (replace, attach) = (jem("body", false), jem("body", true));
    let cat = format!(
        r#"{{"texture": "textures/entity/cat/custom.png", "models": [
                {{"part": "body", {BOX}}}]}}"#
    );
    let files = [
        ("optifine/cem/salmon.jem", replace.as_str()),
        ("optifine/cem/salmon_large.jem", attach.as_str()),
        ("optifine/cem/nautilus.jem", replace.as_str()),
        ("optifine/cem/cat.jem", cat.as_str()),
    ];
    let tree = plane("root", vec![plane("body", vec![])]);
    let models = models(
        "fallbacks",
        &files,
        &[
            "salmon#main",
            "salmon_small#main",
            "salmon_large#main",
            "nautilus#main",
            "nautilus_baby#main",
            "cat#main",
            "cat#collar",
            "cat_baby#collar",
        ],
        &tree,
    );
    // The small salmon has no file: salmon.jem's. The large one has its own.
    assert_eq!(attached(&models, "salmon_small#main", "body"), Some(false));
    assert_eq!(attached(&models, "salmon_large#main", "body"), Some(true));
    assert_eq!(attached(&models, "nautilus#main", "body"), Some(false));
    assert!(models.layer("nautilus_baby#main").is_none());
    // The collar takes the cat's geometry, but its own collar texture stays.
    let texture = |key: &str| models.layer(key).unwrap().texture.clone();
    assert_eq!(texture("cat#main").as_deref(), Some("entity/cat/custom"));
    assert_eq!(attached(&models, "cat#collar", "body"), Some(false));
    assert_eq!(texture("cat#collar"), None);
    // So does the baby's, two fallbacks down: `cat_baby_collar`, `cat_collar`, `cat`.
    assert_eq!(attached(&models, "cat_baby#collar", "body"), Some(false));
    assert_eq!(texture("cat_baby#collar"), None);
}

#[test]
fn a_broken_file_gives_way_to_the_next() {
    let (replace, attach) = (jem("body", false), jem("body", true));
    let files = [
        // The first name of the layer is broken: the second shapes it.
        ("optifine/cem/llama_decor.jem", "{"),
        ("optifine/cem/trader_llama_decor.jem", attach.as_str()),
        // EMF's file is broken: OptiFine's stands.
        ("emf/cem/cow.jem", "{"),
        ("optifine/cem/cow.jem", replace.as_str()),
        // The baby's own file is broken: the adult's falls back onto it.
        ("optifine/cem/zombie_baby.jem", "{"),
        ("optifine/cem/zombie.jem", attach.as_str()),
    ];
    let tree = plane("root", vec![plane("body", vec![])]);
    let models = models(
        "broken",
        &files,
        &["llama#decor", "cow#main", "zombie_baby#main"],
        &tree,
    );
    assert_eq!(attached(&models, "llama#decor", "body"), Some(true));
    assert_eq!(attached(&models, "cow#main", "body"), Some(false));
    assert_eq!(attached(&models, "zombie_baby#main", "body"), Some(true));
}

#[test]
fn this_is_a_replacing_entrys_own_bone() {
    // Conquest's pig: the head replaced, posed through `this`.
    let pig = r#"{"models": [{"part": "head", "translate": [5, 9.7, -11],
            "boxes": [{"coordinates": [-11, -14, 3, 8, 8, 8], "uvNorth": [8, 8, 16, 16]}],
            "animations": [{"this.tx": "7"}]}]}"#;
    let tree = plane("root", vec![plane("head", vec![])]);
    let files = [("optifine/cem/pig.jem", pig)];
    let models = models("this-bone", &files, &["pig#main"], &tree);
    let layer = models.layer("pig#main").unwrap();
    let mut poses = super::super::anim::Poses::new(&layer.model);
    let animation = layer.animation.as_ref().unwrap();
    animation.run_with(1, 1, |_| {}, &mut poses);
    // `this.tx` writes the pack's bone; the vanilla head it replaces stays put.
    assert_eq!(poses.get("cem#0")[0], 7.0);
    assert_eq!(poses.get("head")[0], 0.0);
}

/// Fresh Animations' horse armour reads `neck.ty` to tell rearing from standing: in the
/// armour's file, as in the horse's, `neck` is the vanilla `head_parts`, at its pose.
#[test]
fn horse_armour_and_saddle_files_name_the_neck_like_the_horse() {
    let file = r#"{"models": [{"part": "body", "attach": true,
            "animations": [{"body.ty": "neck.ty", "body.tz": "mouth.tz"}]}]}"#;
    let mut neck = plane("head_parts", vec![plane("upper_mouth", vec![])]);
    neck.pose[1] = 4.0;
    neck.children[0].pose[2] = -11.0;
    let tree = plane("root", vec![plane("body", vec![]), neck]);
    for (name, key) in [
        ("horse_armor", "horse_armor#main"),
        ("zombie_horse_armor", "undead_horse_armor#main"),
        ("skeleton_horse_armor", "undead_horse_armor#main"),
        ("horse_saddle", "horse#saddle"),
        ("donkey_saddle", "donkey#saddle"),
        ("zombie_horse_saddle", "zombie_horse#saddle"),
    ] {
        let path = format!("optifine/cem/{name}.jem");
        let models = models(name, &[(path.as_str(), file)], &[key], &tree);
        let layer = models.layer(key).unwrap();
        let mut poses = super::super::anim::Poses::new(&layer.model);
        layer
            .animation
            .as_ref()
            .unwrap()
            .run_with(1, 1, |_| {}, &mut poses);
        assert_eq!(poses.get("body")[1], 4.0, "{name} neck.ty");
        assert_eq!(poses.get("body")[2], -11.0, "{name} mouth.tz");
    }
}

#[test]
fn an_unknown_part_is_skipped_and_the_rest_applies() {
    let file = format!(r#"{{"models": [{{"part": "wings", {BOX}}}, {{"part": "head", {BOX}}}]}}"#);
    let tree = plane("root", vec![plane("head", vec![])]);
    let models = models(
        "unknown",
        &[("optifine/cem/zombie.jem", file.as_str())],
        &["zombie#main"],
        &tree,
    );
    assert_eq!(attached(&models, "zombie#main", "head"), Some(false));
    fn custom(p: &Part) -> usize {
        usize::from(p.name.starts_with("cem#")) + p.children.iter().map(custom).sum::<usize>()
    }
    assert_eq!(custom(&models.layer("zombie#main").unwrap().model), 1);
}

/// A mob type `id` of `species` whose body and `layers` are all `tree`, with the vanilla
/// `texture`.
fn mob_kind(
    id: &str,
    species: super::super::Species,
    anim: super::super::Anim,
    texture: &str,
    layers: &[&str],
    tree: &Part,
) -> Arc<MobType> {
    let mut kind = (*super::super::sensor_scan_tests::kind()).clone();
    kind.id = id.into();
    kind.texture = texture.into();
    kind.species = species;
    kind.anim = anim;
    kind.model = Arc::new(tree.clone());
    kind.layers = layers
        .iter()
        .map(|k| ((*k).to_owned(), Arc::new(tree.clone())))
        .collect();
    Arc::new(kind)
}

/// How many vertices `render` draws of `mob` in each of `sprites`, laid far apart in the
/// atlas: the sprite a vertex's UV falls in says what it drew with. `sprites[0]`, the
/// `.jem`'s texture, is in the atlas only with `custom`.
fn sprite_counts(
    mob: &super::super::Mob,
    models: &Arc<CemModels>,
    sprites: &[&str],
    custom: bool,
) -> Vec<usize> {
    sprite_counts_worn(mob, models, sprites, custom, &Default::default())
}
/// [`sprite_counts`] for a mob wearing the equipment layers `worn`.
fn sprite_counts_worn(
    mob: &super::super::Mob,
    models: &Arc<CemModels>,
    sprites: &[&str],
    custom: bool,
    worn: &super::super::render::WornArmor,
) -> Vec<usize> {
    sprite_counts_with(
        mob,
        models,
        sprites,
        custom,
        worn,
        Default::default(),
        Default::default(),
    )
}
/// [`sprite_counts_worn`] with the packs' random textures `random`, after
/// `random_textures::choose` picks the mob's variants from them, and emissive overlays
/// `emissive`.
fn sprite_counts_with(
    mob: &super::super::Mob,
    models: &Arc<CemModels>,
    sprites: &[&str],
    custom: bool,
    worn: &super::super::render::WornArmor,
    random: horizon_optifine::random_textures::RandomTextures,
    emissive: horizon_optifine::emissive::Emissive,
) -> Vec<usize> {
    let data = super::super::MobData {
        states: Vec::new(),
        placements: Default::default(),
        heightmaps: Default::default(),
        animations: Default::default(),
        biome_tags: Default::default(),
        entity_tags: Default::default(),
        villager_hats: Default::default(),
        cem: std::sync::RwLock::new(models.clone()),
        random_textures: std::sync::RwLock::new(random),
        emissive: std::sync::RwLock::new(Arc::new(emissive)),
        blinks: Default::default(),
        pois: Default::default(),
        species_placements: Default::default(),
        mod_spawns: Default::default(),
        resolved: Default::default(),
    };
    // Sprite i spans u and v from 0.2 i to 0.2 i + 0.1.
    let atlas = |name: &str| -> Option<[f32; 4]> {
        let i = sprites.iter().position(|s| *s == name)?;
        let lo = i as f32 * 0.2;
        (custom || i != 0).then_some([lo, lo, lo + 0.1, lo + 0.1])
    };
    let mut mob = mob.clone();
    super::super::random_textures::choose(
        &mut mob,
        &data.random_textures.read().unwrap(),
        &data,
        worn,
        Some(super::super::random_textures::Seen {
            biome: Some("minecraft:plains".into()),
            y: 64,
            blocks: Vec::new(),
            moon_phase: 0,
            day_time: 1000,
            weather: horizon_optifine::random::Weather::Clear,
        }),
        0,
        &|_| None,
    );
    let mob = &mob;
    let mut vertices = Vec::new();
    super::super::render::render_with(
        mob,
        0.0,
        glam::DVec3::ZERO,
        &atlas,
        0xf0f0,
        &data,
        worn,
        &[],
        &mut vertices,
    );
    let mut counts = vec![0; sprites.len()];
    for v in &vertices {
        let u = v.uv[0];
        let i = ((u + 0.05) / 0.2).floor() as usize;
        assert!(
            i < sprites.len() && u - i as f32 * 0.2 <= 0.1 + 1e-4,
            "a UV between the sprites: {u}"
        );
        counts[i] += 1;
    }
    counts
}

/// A bone's own texture wears the mob's random variant of it, as ETF's texture overrides
/// do: Fresh Animations Details' wool on a red sheep is `sheep_wool.properties`' red skin.
/// The sheep is sheared, so no wool layer asks for the variant: only the bone does. The
/// variant's own emissive overlay glows over it.
#[test]
fn a_bone_texture_wears_the_mobs_random_variant() {
    use super::super::{Anim, Mob, Species};
    let tree = Part {
        name: "root".into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: Vec::new(),
        children: vec![plane("body", vec![])],
    };
    let file = format!(
        r#"{{"models": [{{"part": "body", "attach": true, "submodels": [
                {{"id": "wool", "texture": "textures/entity/sheep/sheep_wool.png", {BOX}}}]}}]}}"#
    );
    let cem = Arc::new(models(
        "part-texture-variant",
        &[("optifine/cem/sheep.jem", file.as_str())],
        &["sheep#main"],
        &tree,
    ));
    let root = pack(
        "part-texture-variant-random",
        &[
            (
                "optifine/random/entity/sheep/sheep_wool.properties",
                "skins.1=2\ncolors.1=red\n",
            ),
            ("optifine/random/entity/sheep/sheep_wool2.png", ""),
            ("optifine/random/entity/sheep/sheep_wool2_e.png", ""),
        ],
    );
    let source = ResourceSource::directory(root.clone());
    let random = horizon_optifine::random_textures::RandomTextures::scan(&source);
    let emissive = horizon_optifine::emissive::Emissive::scan(&source, &random);
    fs::remove_dir_all(&root).unwrap();
    let texture = "entity/sheep/sheep";
    let mut mob = Mob::new(
        1,
        mob_kind(
            "minecraft:sheep",
            Species::Sheep,
            Anim::Sheep,
            texture,
            &["sheep#main"],
            &tree,
        ),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    mob.extra.color = 14;
    mob.extra.sheared = true;
    let sprites = [
        "minecraft:optifine/random/entity/sheep/sheep_wool2",
        "entity/sheep/sheep_wool",
        texture,
        "minecraft:optifine/random/entity/sheep/sheep_wool2_e",
    ];
    let counts = sprite_counts_with(
        &mob,
        &cem,
        &sprites,
        true,
        &Default::default(),
        random,
        emissive,
    );
    // The wool box in the red variant and its glow; the vanilla body face in the sheep's
    // skin.
    assert_eq!(counts, [24, 0, 4, 24]);
}

/// A spider whose `.jem` replaces its body: the body draws with the `.jem`'s texture, the
/// eyes (an overlay on the body's model) with theirs on the new geometry, and a texture the
/// atlas lacks leaves the vanilla one. A sheep's wool, a layer with a model of its own,
/// takes its `.jem`'s texture.
#[test]
fn a_jem_texture_paints_its_layer_and_leaves_the_overlays() {
    use super::super::{Anim, Mob, Species};
    let tree = |part: &str| Part {
        name: "root".into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: Vec::new(),
        children: vec![plane(part, vec![])],
    };
    let textured = |texture: &str| {
        format!(
            r#"{{"texture": "textures/{texture}.png", "models": [
                    {{"part": "body", {BOX}}}]}}"#
        )
    };
    let spider = textured("entity/spider/custom");
    let cem = Arc::new(models(
        "render",
        &[("optifine/cem/spider.jem", spider.as_str())],
        &["spider#main"],
        &tree("body1"),
    ));
    let mob = Mob::new(
        1,
        mob_kind(
            "minecraft:spider",
            Species::Spider,
            Anim::Spider,
            "entity/spider/spider",
            &["spider#main"],
            &tree("body1"),
        ),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    let sprites = [
        "entity/spider/custom",
        "entity/spider/spider_eyes",
        "entity/spider/spider",
    ];
    // The custom box's six faces, four corners each, for the body and again for the eyes;
    // the replaced body part's own face is gone.
    assert_eq!(sprite_counts(&mob, &cem, &sprites, true), [24, 24, 0]);
    assert_eq!(sprite_counts(&mob, &cem, &sprites, false), [0, 24, 24]);

    let wool = textured("entity/sheep/custom_wool");
    let cem = Arc::new(models(
        "render-sheep",
        &[("optifine/cem/sheep_wool.jem", wool.as_str())],
        &["sheep#main", "sheep#wool"],
        &tree("body"),
    ));
    let mob = Mob::new(
        1,
        mob_kind(
            "minecraft:sheep",
            Species::Sheep,
            Anim::Sheep,
            "entity/sheep/sheep",
            &["sheep#main", "sheep#wool"],
            &tree("body"),
        ),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    let sprites = [
        "entity/sheep/custom_wool",
        "entity/sheep/sheep_wool",
        "entity/sheep/sheep",
    ];
    // The wool's custom box in the `.jem`'s texture; the vanilla body's one face.
    assert_eq!(sprite_counts(&mob, &cem, &sprites, true), [24, 0, 4]);
    assert_eq!(sprite_counts(&mob, &cem, &sprites, false), [0, 24, 4]);
}

/// Fresh Animations Details draws a sheep's wool inside `sheep.jem`: bones with a `texture`
/// of their own. Each such bone and the bones below it draw in that texture, the rest of the
/// body in the body's; a bone whose texture the atlas lacks draws in the body's, even below
/// a textured one. Spider eyes, an overlay on the body's model, leave the textured bones
/// out, and so does a tame cat's collar, which borrows `cat.jem` for its geometry.
#[test]
fn a_bone_with_its_own_texture_draws_in_it() {
    use super::super::{Anim, Mob, Species};
    let tree = || Part {
        name: "root".into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: Vec::new(),
        children: vec![plane("body", vec![])],
    };
    // The body's own box, the wool with a child that inherits its texture and one whose
    // texture the atlas lacks, and a horn whose texture the atlas lacks.
    let file = format!(
        r#"{{"models": [{{"part": "body", "attach": true, {BOX}, "submodels": [
                {{"id": "wool", "texture": "textures/entity/sheep/sheep_wool.png", {BOX},
                  "submodels": [{{"id": "fringe", {BOX}}},
                    {{"id": "tuft", "texture": "textures/entity/sheep/gone.png", {BOX}}}]}},
                {{"id": "horn", "texture": "textures/entity/sheep/missing.png", {BOX}}}]}}]}}"#
    );
    for (species, id, anim, texture, layers, file_name, overlay) in [
        (
            Species::Sheep,
            "minecraft:sheep",
            Anim::Sheep,
            "entity/sheep/sheep",
            &["sheep#main"][..],
            "sheep",
            "entity/spider/spider_eyes",
        ),
        (
            Species::Spider,
            "minecraft:spider",
            Anim::Spider,
            "entity/spider/spider",
            &["spider#main"][..],
            "spider",
            "entity/spider/spider_eyes",
        ),
        (
            Species::Cat,
            "minecraft:cat",
            Anim::Feline,
            "entity/cat/cat_tabby",
            &["cat#main", "cat#collar"][..],
            "cat",
            "entity/cat/cat_collar",
        ),
    ] {
        let path = format!("optifine/cem/{file_name}.jem");
        let cem = Arc::new(models(
            &format!("part-texture-{file_name}"),
            &[(path.as_str(), file.as_str())],
            layers,
            &tree(),
        ));
        let mut mob = Mob::new(
            1,
            mob_kind(id, species, anim, texture, layers, &tree()),
            horizon_core::geometry::Vec3::ZERO,
            0.0,
        );
        mob.extra.tame = true;
        let sprites = ["entity/sheep/sheep_wool", texture, overlay];
        let counts = sprite_counts(&mob, &cem, &sprites, true);
        // 24 corners a box. The vanilla body face is replaced by nothing: attached.
        match species {
            // Wool and fringe in the wool's texture; the body's box, the tuft, the horn
            // and the vanilla body face in the body's.
            Species::Sheep => assert_eq!(counts, [48, 24 * 3 + 4, 0]),
            // The same body; the eyes over its model without the wool and fringe.
            Species::Spider => assert_eq!(counts, [48, 24 * 3 + 4, 24 * 3 + 4]),
            // The collar, on `cat.jem`'s geometry, leaves them out too: nothing in the
            // wool's texture comes from it. (This bare cat draws its collar only.)
            _ => assert_eq!((counts[0], counts[2]), (0, 24 * 3 + 4)),
        }
    }
}

/// A wolf armour `.jem`'s texture paints the armour, the first layer on its model, and
/// not the cracks drawn over it on the same model.
#[test]
fn armour_cracks_keep_their_texture() {
    use super::super::{Anim, Mob, Species, WOLF_ARMOR_DURABILITY};
    let tree = Part {
        name: "root".into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: Vec::new(),
        children: vec![plane("body", vec![])],
    };
    let file = format!(
        r#"{{"texture": "textures/entity/wolf/custom_armor.png", "models": [
                {{"part": "body", {BOX}}}]}}"#
    );
    let layers = ["wolf#main", "wolf_armor#main"];
    let cem = Arc::new(models(
        "cracks",
        &[("optifine/cem/wolf_armor.jem", file.as_str())],
        &layers,
        &tree,
    ));
    let mut mob = Mob::new(
        1,
        mob_kind(
            "minecraft:wolf",
            Species::Wolf,
            Anim::Wolf,
            "entity/wolf/wolf",
            &layers,
            &tree,
        ),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    mob.extra.tame = true;
    mob.extra.set_body(Some("minecraft:wolf_armor".into()));
    // Worn through: the high cracks.
    mob.extra.set_body_damage(WOLF_ARMOR_DURABILITY);
    let sprites = [
        "entity/wolf/custom_armor",
        "entity/equipment/wolf_body/armadillo_scute",
        "entity/wolf/wolf_armor_crackiness_high",
        "entity/wolf/wolf_collar",
    ];
    // The armour's `wolf_body` layer, as the game resolves it from the stack's asset.
    let scute = [(
        "entity/equipment/wolf_body/armadillo_scute".to_owned(),
        None,
    )];
    let worn = super::super::render::WornArmor {
        body: Some(&scute),
        ..Default::default()
    };
    // The armour's custom box in the `.jem`'s texture, the cracks' over the same box in
    // theirs, and the collar on the vanilla body (whose own texture isn't in the atlas).
    assert_eq!(
        sprite_counts_worn(&mob, &cem, &sprites, true, &worn),
        [24, 0, 24, 4]
    );
    assert_eq!(
        sprite_counts_worn(&mob, &cem, &sprites, false, &worn),
        [0, 24, 24, 4]
    );
}

/// Every layer of [`LAYERS`] and [`FALLBACKS`] is in Horizon's own models, every baby layer
/// there is one a baby model name maps to, and so are the parts a sample of part names is
/// renamed to.
#[test]
#[ignore = "daily"]
fn names_reach_horizons_models() {
    let root = std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES");
    let types: HashMap<String, Arc<MobType>> = super::super::MobTypes::load(Path::new(&root))
        .unwrap()
        .types
        .into_iter()
        .map(|(k, v)| (k, Arc::new(v)))
        .collect();
    let vanilla = vanilla_layers(&types);
    let mut missing = Vec::new();
    for (name, key) in LAYERS {
        if !vanilla.contains_key(key) {
            missing.push(format!("{name}: no layer {key}"));
        }
    }
    for name in FALLBACKS.iter().flat_map(|(name, takes)| [*name, *takes]) {
        let key = layer_key(name);
        if !vanilla.contains_key(key.as_str()) {
            missing.push(format!("{name}: no layer {key}"));
        }
    }
    // `sheep_baby#wool` is `sheep_baby_wool`'s: the baby name of a name of `sheep#wool`.
    for key in vanilla.keys() {
        let Some((model, layer)) = key.split_once('#') else {
            continue;
        };
        // Humanoid equipment slots are internal render layers, not CEM models.
        if matches!(layer, "helmet" | "chestplate" | "leggings" | "boots") {
            continue;
        }
        let Some(adult) = model.strip_suffix("_baby") else {
            continue;
        };
        let adult_key = format!("{adult}#{layer}");
        let armour = [
            format!("{adult}_outer_armor"),
            format!("{adult}_inner_armor"),
        ];
        let reached = LAYERS
            .iter()
            .map(|(name, _)| *name)
            .chain([adult])
            .chain(armour.iter().map(String::as_str))
            .chain(FALLBACKS.iter().map(|(name, _)| *name))
            .filter(|name| layer_keys(name).iter().any(|k| k == &adult_key))
            .flat_map(baby_names)
            .any(|baby| layer_keys(&baby).iter().any(|k| k.as_str() == *key));
        if !reached {
            missing.push(format!("{key}: no baby model name maps to it"));
        }
    }
    // A sample of the renamed parts.
    for (model, part) in [
        ("zombie", "headwear"),
        ("cow", "leg1"),
        ("cow", "leg4"),
        ("camel", "back_left_leg"),
        ("camel", "front_right_leg"),
        ("spider", "leg1"),
        ("spider", "leg8"),
        ("spider", "neck"),
        ("spider", "body"),
        ("villager", "headwear2"),
        ("villager", "bodywear"),
        ("witch", "headwear2"),
        ("witch", "bodywear"),
        ("chicken", "bill"),
        ("chicken", "chin"),
        ("llama", "chest_right"),
        ("llama", "chest_left"),
        ("turtle", "body2"),
        ("ravager", "jaw"),
        ("bee", "body"),
        ("bee", "torso"),
        ("warden", "body"),
        ("warden", "torso"),
        ("snow_golem", "body"),
        ("snow_golem", "body_bottom"),
        ("snow_golem", "right_hand"),
        ("snow_golem", "left_hand"),
        ("slime", "body"),
        ("magma_cube", "core"),
        ("magma_cube", "segment1"),
        ("blaze", "stick1"),
        ("ghast", "tentacle1"),
        ("squid", "tentacle1"),
        ("silverfish", "body1"),
        ("silverfish", "wing1"),
        ("endermite", "body1"),
        ("guardian", "spine1"),
        ("guardian", "tail1"),
        ("wither", "body1"),
        ("wither", "head1"),
        ("phantom", "left_wing"),
        ("phantom", "tail2"),
        ("cat", "tail"),
        ("ocelot", "tail"),
        ("bat", "outer_right_wing"),
        ("cod", "fin_back"),
        ("cod", "fin_right"),
        ("cod", "tail"),
        ("tropical_fish_b", "fin_top"),
        ("tropical_fish_b", "fin_bottom"),
        ("puffer_fish_big", "fin_right"),
        ("puffer_fish_medium", "fin_left"),
        ("puffer_fish_small", "fin_right"),
        ("puffer_fish_big", "spikes_front_top"),
        ("rabbit", "left_foot"),
        ("rabbit", "right_foot"),
        ("sniffer", "middle_left_leg"),
        ("strider", "hair_left_top"),
        ("horse", "neck"),
        ("horse", "mouth"),
        ("horse_armor", "neck"),
        ("horse_armor", "mouth"),
        ("zombie_horse_armor", "neck"),
        ("skeleton_horse_armor", "mouth"),
        ("wolf", "mane"),
        ("wolf_armor", "mane"),
        ("guardian", "body"),
        ("elder_guardian", "body"),
        ("salmon", "fin_back_1"),
        ("salmon_large", "fin_back_2"),
        ("salmon_small", "tail"),
        ("puffer_fish_small", "eye_left"),
        ("puffer_fish_small", "tail"),
        ("tropical_fish_pattern_a", "fin_top"),
        ("tropical_fish_pattern_b", "fin_top"),
        ("breeze", "wind_middle"),
        ("breeze_wind", "wind_middle"),
        ("rabbit", "left_arm"),
        ("happy_ghast_harness", "body"),
    ] {
        let key = layer_key(model);
        let target = vanilla_part(model, part);
        let found = vanilla
            .get(key.as_str())
            .is_some_and(|(tree, _)| super::super::render::find_part(tree, &target).is_some());
        if !found {
            missing.push(format!("{model} {part}: no part {target} in {key}"));
        }
    }
    assert!(missing.is_empty(), "{missing:#?}");
}
