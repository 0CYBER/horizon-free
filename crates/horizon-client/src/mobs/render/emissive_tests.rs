use super::*;
use horizon_optifine::{blink::Blinks, emissive::Emissive, random_textures::RandomTextures};
use std::sync::{Arc, RwLock};

fn data(files: &[&str]) -> MobData {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let root = std::env::temp_dir().join(format!(
        "horizon-render-emissive-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    for file in files {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Rules files pick variant 2; images are only their names.
        let text = if file.ends_with(".properties") {
            "textures.1=2"
        } else {
            ""
        };
        std::fs::write(path, text).unwrap();
    }
    let random = RandomTextures::scan(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_owned(),
    ));
    let blinks = Blinks::scan(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_owned()),
        &random,
    );
    let mut emissive = Emissive::scan(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_owned()),
        &random,
    );
    emissive.pair_beside(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_owned()),
        blinks.files(),
    );
    let _ = std::fs::remove_dir_all(&root);
    MobData {
        random_textures: RwLock::new(random),
        emissive: RwLock::new(Arc::new(emissive)),
        blinks: RwLock::new(blinks),
        ..empty_mob_data()
    }
}

/// Every sprite the test atlas has, each at its own rect.
fn atlas(name: &str) -> Option<[f32; 4]> {
    match name {
        "entity/silverfish" => Some([0.0, 0.0, 0.5, 0.5]),
        "entity/silverfish_e" => Some([0.5, 0.5, 1.0, 1.0]),
        "entity/silverfish_blink" => Some([0.0, 0.5, 0.5, 1.0]),
        _ => None,
    }
}

#[test]
fn an_emissive_overlay_draws_the_body_again_at_full_brightness() {
    let lit = (3 * 16) | ((5 * 16) << 8);
    let m = silverfish();
    let draw = |data: &MobData| {
        let mut out = Vec::new();
        render_with(
            &m,
            0.0,
            glam::DVec3::ZERO,
            &atlas,
            lit,
            data,
            &Default::default(),
            &[],
            &mut out,
        );
        out
    };
    // No `_e` file: one quad, as vanilla.
    let plain = draw(&data(&["assets/minecraft/textures/entity/silverfish.png"]));
    assert_eq!(plain.len(), 4);
    assert!(plain.iter().all(|v| v.light == lit));
    let glowing = draw(&data(&[
        "assets/minecraft/textures/entity/silverfish.png",
        "assets/minecraft/textures/entity/silverfish_e.png",
    ]));
    assert_eq!(glowing.len(), 8);
    let (body, glow) = glowing.split_at(4);
    assert!(body.iter().all(|v| v.light == lit));
    assert!(glow.iter().all(|v| v.light == FULL_BRIGHT));
    // The overlay samples its own sprite, and keeps the body's shading normals.
    assert!(glow.iter().all(|v| v.uv[0] >= 0.5 && v.uv[1] >= 0.5));
    assert!(body.iter().all(|v| v.uv[0] <= 0.5 && v.uv[1] <= 0.5));
    assert_eq!(
        glow.iter().map(|v| v.normal).collect::<Vec<_>>(),
        body.iter().map(|v| v.normal).collect::<Vec<_>>()
    );
}

#[test]
fn retained_avatars_exclude_only_skins_with_sprite_variants() {
    let data = data(&[
        "assets/minecraft/textures/entity/player/wide/steve.png",
        "assets/minecraft/textures/entity/player/wide/steve_blink.png",
        "assets/minecraft/optifine/random/entity/player/slim/alex.properties",
        "assets/minecraft/optifine/random/entity/player/slim/alex2.png",
    ]);
    let packs = packs(&data);
    assert!(packs.has_sprite_variants("entity/player/wide/steve"));
    assert!(packs.has_sprite_variants("entity/player/slim/alex"));
    assert!(!packs.has_sprite_variants("entity/player/wide/kai"));
}

#[test]
fn a_blink_frame_replaces_the_texture_for_a_few_ticks() {
    let data = data(&[
        "assets/minecraft/textures/entity/silverfish.png",
        "assets/minecraft/textures/entity/silverfish_blink.png",
    ]);
    let uvs = |age: u32| {
        let mut m = silverfish();
        m.age = age;
        let mut out = Vec::new();
        render_with(
            &m,
            0.0,
            glam::DVec3::ZERO,
            &atlas,
            0,
            &data,
            &Default::default(),
            &[],
            &mut out,
        );
        out.iter().map(|v| v.uv).collect::<Vec<_>>()
    };
    // Entity 1's phase is 0x9E3779B1 % 150 = 61: of every 150 ticks, it blinks for the
    // default 5 from age 89 (89 + 61 = 150).
    let shut = |uv: &Vec<[f32; 2]>| uv.iter().all(|uv| uv[0] <= 0.5 && uv[1] >= 0.5);
    let open = |uv: &Vec<[f32; 2]>| uv.iter().all(|uv| uv[0] <= 0.5 && uv[1] <= 0.5);
    assert!(open(&uvs(88)));
    assert!(shut(&uvs(89)));
    assert!(shut(&uvs(93)));
    assert!(open(&uvs(94)));
    assert!(shut(&uvs(89 + 150)));
}

#[test]
fn a_blink_shows_its_own_glow_or_none() {
    let atlas = |name: &str| {
        let u = match name {
            "entity/silverfish" => 0.0,
            "entity/silverfish_e" => 0.25,
            "entity/silverfish_blink" => 0.5,
            "entity/silverfish_blink_e" => 0.75,
            _ => return None,
        };
        Some([u, 0.0, u + 0.25, 1.0])
    };
    let base = [
        "assets/minecraft/textures/entity/silverfish.png",
        "assets/minecraft/textures/entity/silverfish_e.png",
        "assets/minecraft/textures/entity/silverfish_blink.png",
    ];
    let at = |data: &MobData, age: u32| {
        let mut m = silverfish();
        m.age = age;
        drawn(&m, data, &atlas)
    };
    // Age 89 is shut (see above), 0 open.
    let plain = data(&base);
    let open = at(&plain, 0);
    assert_eq!(open.len(), 8);
    assert!(inside(&open[4..], 0.25), "the texture's glow");
    let shut = at(&plain, 89);
    assert_eq!(shut.len(), 4, "no glowing open eyes over the shut ones");
    assert!(inside(&shut, 0.5));
    let mut own = base.to_vec();
    own.push("assets/minecraft/textures/entity/silverfish_blink_e.png");
    let shut = at(&data(&own), 89);
    assert_eq!(shut.len(), 8);
    assert!(inside(&shut[4..], 0.75), "the frame's own glow");
}

/// Draws `m` and returns each vertex's (uv, light).
fn drawn(m: &Mob, data: &MobData, atlas: Atlas) -> Vec<([f32; 2], u32)> {
    let mut out = Vec::new();
    render_with(
        m,
        0.0,
        glam::DVec3::ZERO,
        atlas,
        7,
        data,
        &Default::default(),
        &[],
        &mut out,
    );
    out.iter().map(|v| (v.uv, v.light)).collect()
}

/// Whether every vertex samples inside the rect starting at `at` (each rect is 0.25 wide).
fn inside(vertices: &[([f32; 2], u32)], at: f32) -> bool {
    vertices
        .iter()
        .all(|(uv, _)| (at..=at + 0.25).contains(&uv[0]))
}

#[test]
fn a_layer_glows_with_its_own_overlay() {
    let mut m = silverfish();
    let k = Arc::make_mut(&mut m.kind);
    k.species = Species::Sheep;
    k.layers.insert("sheep#wool".into(), k.model.clone());
    let data = data(&[
        "assets/minecraft/textures/entity/sheep/sheep.png",
        "assets/minecraft/textures/entity/sheep/sheep_wool.png",
        "assets/minecraft/textures/entity/sheep/sheep_wool_e.png",
    ]);
    let atlas = |name: &str| {
        let u = match name {
            "entity/sheep/sheep" => 0.0,
            "entity/sheep/sheep_wool" => 0.25,
            "entity/sheep/sheep_wool_e" => 0.5,
            _ => return None,
        };
        Some([u, 0.0, u + 0.25, 1.0])
    };
    let v = drawn(&m, &data, &atlas);
    assert_eq!(v.len(), 12, "body, wool, wool's glow");
    assert!(inside(&v[..4], 0.0) && inside(&v[4..8], 0.25) && inside(&v[8..], 0.5));
    assert!(v[..8].iter().all(|(_, light)| *light == 7));
    assert!(v[8..].iter().all(|(_, light)| *light == FULL_BRIGHT));
}

#[test]
fn a_random_variant_glows_with_its_own_overlay_only() {
    const RANDOM: &str = "assets/minecraft/optifine/random/entity";
    let atlas = |name: &str| {
        let u = match name {
            "entity/silverfish" => 0.0,
            "entity/silverfish_e" => 0.25,
            "minecraft:optifine/random/entity/silverfish2" => 0.5,
            "minecraft:optifine/random/entity/silverfish2_e" => 0.75,
            _ => return None,
        };
        Some([u, 0.0, u + 0.25, 1.0])
    };
    let seen = || crate::mobs::random_textures::Seen {
        biome: None,
        y: 64,
        blocks: Vec::new(),
        moon_phase: 0,
        day_time: 0,
        weather: horizon_optifine::random::Weather::Clear,
    };
    let props = format!("{RANDOM}/silverfish.properties");
    let variant = format!("{RANDOM}/silverfish2.png");
    let variant_e = format!("{RANDOM}/silverfish2_e.png");
    let base = [
        "assets/minecraft/textures/entity/silverfish.png",
        "assets/minecraft/textures/entity/silverfish_e.png",
    ];
    for own_overlay in [true, false] {
        let mut files = vec![base[0], base[1], props.as_str(), variant.as_str()];
        if own_overlay {
            files.push(variant_e.as_str());
        }
        let data = data(&files);
        let mut m = silverfish();
        {
            let textures = data.random_textures.read().unwrap();
            crate::mobs::random_textures::choose(
                &mut m,
                &textures,
                &data,
                &Default::default(),
                Some(seen()),
                0,
                &|_| None,
            );
        }
        let v = drawn(&m, &data, &atlas);
        assert!(inside(&v[..4], 0.5), "the variant");
        if own_overlay {
            assert_eq!(v.len(), 8);
            assert!(inside(&v[4..], 0.75), "its own overlay, not silverfish_e");
        } else {
            assert_eq!(v.len(), 4, "silverfish_e doesn't glow over silverfish2");
        }
    }
}

#[test]
fn worn_armour_glows_when_its_extra_layer_says_so() {
    let m = silverfish();
    let data = data(&[]);
    let atlas = |_: &str| Some([0.0, 0.0, 0.5, 0.5]);
    let part = m.kind.model.clone();
    let extra = [
        (&part, [0.5, 0.0, 1.0, 0.5], 0xFFFF_FFFF, 0, false),
        (&part, [0.5, 0.5, 1.0, 1.0], 0xFFFF_FFFF, 0, true),
    ];
    let mut out = Vec::new();
    render_with(
        &m,
        0.0,
        glam::DVec3::ZERO,
        &atlas,
        7,
        &data,
        &Default::default(),
        &extra,
        &mut out,
    );
    assert_eq!(out.len(), 12, "body, armour, armour's glow");
    assert!(out[..8].iter().all(|v| v.light == 7));
    assert!(out[8..].iter().all(|v| v.light == FULL_BRIGHT));
}

/// Armour with its base hidden and its foil shown keeps the whole figure on the CPU: the GPU
/// path's draws all go to the ordinary entity pass, which would draw the hidden piece.
#[test]
fn armour_with_only_its_foil_shown_stays_off_the_gpu() {
    use crate::mobs::stock_layer_mask::{StockLayerMask, StockLayerScope};
    use mod_api::{ArmorLayerPass, ArmorLayerSlot, StockLayer};
    let data = data(&[]);
    let atlas = |_: &str| Some([0.0, 0.0, 0.5, 0.5]);
    // How many draws the GPU takes, and the overlays of what stays on the CPU.
    let draw = |m: &Mob, worn: &WornArmor, extra: &[_]| {
        let mut models = crate::mobs::skin::SkinModels::default();
        models.tagged = true;
        let mut frame = crate::gfx::entity_skin::SkinFrame::default();
        let mut skin = crate::mobs::skin::Skin::new(&mut models, &mut frame);
        let mut out = Vec::new();
        render_skinned(
            m,
            0.0,
            glam::DVec3::ZERO,
            &atlas,
            7,
            &data,
            worn,
            extra,
            Default::default(),
            None,
            &mut out,
            &mut skin,
        );
        let overlays: Vec<u32> = out.chunks(4).map(|q| q[0].layer & 0xffff).collect();
        (frame.jobs.len(), overlays)
    };

    let mut player = silverfish();
    let kind = Arc::make_mut(&mut player.kind);
    kind.id = "minecraft:player".into();
    kind.species = Species::Zombie;
    let part = kind.model.clone();
    let chest = |overlay| [(&part, [0.5, 0.0, 1.0, 0.5], 0xFFFF_FFFF, overlay, false)];
    let none = WornArmor::default();
    assert_eq!(draw(&player, &none, &chest(ARMOR_GLINT)), (2, vec![]));
    assert_eq!(
        draw(&player, &none, &chest(ARMOR_GLINT_ONLY)),
        (0, vec![0, ARMOR_GLINT_ONLY])
    );

    let mut zombie = silverfish();
    let kind = Arc::make_mut(&mut zombie.kind);
    kind.id = "minecraft:zombie".into();
    kind.species = Species::Zombie;
    kind.layers.insert("zombie#chestplate".into(), part.clone());
    let mut gear = crate::mobs::gear::Gear::default();
    gear.slots[crate::mobs::gear::CHEST].push(("minecraft:protection".into(), 1));
    zombie.extra.gear = Some(gear.into());
    let layers = [(String::from("entity/equipment/humanoid/iron"), None)];
    let piece = WornPiece {
        layers: &layers,
        trim: None,
    };
    let worn = WornArmor {
        armor: [None, Some(piece), None, None],
        body: None,
    };
    assert_eq!(draw(&zombie, &worn, &[]), (2, vec![]));
    let base = StockLayer::Armor(ArmorLayerSlot::Chest, ArmorLayerPass::Base);
    let _hidden = StockLayerScope::enter(StockLayerMask::EMPTY.with(base));
    assert_eq!(draw(&zombie, &worn, &[]), (0, vec![0, ARMOR_GLINT_ONLY]));
}

/// A pack's `fox_item` anchor stands in for `FoxHeldItemLayer`'s head translate and head
/// turns (EMF's `Mixin_Fox_BlockOffset`): the item sits at the anchor, then the mouth
/// offset and the upright turn, wherever the head part is.
#[test]
fn a_fox_item_anchor_replaces_the_head_and_keeps_the_mouth_offset() {
    use glam::{Mat4, Vec3};
    let mut m = silverfish();
    let k = Arc::make_mut(&mut m.kind);
    k.species = Species::Fox;
    k.id = "minecraft:fox".into();
    let part = |name: &str| Part {
        name: name.into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: Vec::new(),
        children: Vec::new(),
    };
    let mut tree = part("root");
    tree.children = vec![part("body"), part("head")];
    k.layers.insert("fox#main".into(), Arc::new(tree));
    let root = std::env::temp_dir().join(format!("horizon-fox-item-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let cem_dir = root.join("assets/minecraft/optifine/cem");
    std::fs::create_dir_all(&cem_dir).unwrap();
    // The head far from the anchor, every part held still over whatever vanilla posed,
    // and the anchor 2, 3 and 4 px from the body's origin (read back as the baked layer
    // holds it: parsing the file's frame is not what this tests).
    std::fs::write(
        cem_dir.join("fox.jem"),
        r#"{"models": [{"part": "body", "id": "mouth_bone", "attach": true,
            "attachments": {"fox_item": [2, 3, 4]},
            "animations": [{
                "body.tx": "0", "body.ty": "0", "body.tz": "0",
                "body.rx": "0", "body.ry": "0", "body.rz": "0",
                "root.tx": "0", "root.ty": "0", "root.tz": "0",
                "root.rx": "0", "root.ry": "0", "root.rz": "0",
                "head.tx": "5", "head.ty": "16.5", "head.tz": "-3",
                "mouth_bone.tx": "0", "mouth_bone.ty": "0", "mouth_bone.tz": "0"
            }]}]}"#,
    )
    .unwrap();
    let source = horizon_assets::resource_source::ResourceSource::directory(root.clone());
    let types = [("minecraft:fox".into(), m.kind.clone())].into();
    let cem = crate::mobs::cem::CemModels::load(&source, &types);
    std::fs::remove_dir_all(&root).unwrap();
    let data = data(&[]);
    *data.cem.write().unwrap() = Arc::new(cem);
    let anchors = data
        .cem
        .read()
        .unwrap()
        .layer("fox#main")
        .unwrap()
        .anchors
        .clone();
    let [x, y, z] = anchors
        .iter()
        .find(|(_, kind, _)| kind == "fox_item")
        .expect("the file's fox_item anchor")
        .2;

    let t = held_item_transform(&m, 1.0, glam::DVec3::ZERO, &data, false).unwrap();
    let expected = base_transform(&m, 1.0, glam::DVec3::ZERO)
        * Mat4::from_translation(Vec3::new(x, y, z) / 16.0)
        * Mat4::from_translation(Vec3::new(0.06, 0.27, -0.5))
        * Mat4::from_rotation_x(90.0f32.to_radians());
    assert!(
        t.abs_diff_eq(expected, 1.0e-5),
        "the item at the anchor and the mouth offset, not the head: {t} vs {expected}"
    );
}

#[test]
fn charged_creeper_energy_swirl_uses_selected_cem_model_variant() {
    let mut m = silverfish();
    let k = Arc::make_mut(&mut m.kind);
    k.species = Species::Creeper;
    k.id = "minecraft:creeper".into();
    k.texture = "entity/creeper/creeper".into();
    k.layers.insert(
        "creeper#armor".into(),
        Arc::new(Part {
            name: "root".into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: Vec::new(),
            children: vec![Part {
                name: "head".into(),
                pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                polygons: Vec::new(),
                children: Vec::new(),
            }],
        }),
    );
    m.extra.charged = true;

    let root = std::env::temp_dir().join(format!("horizon-swirl-cem-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let cem_dir = root.join("assets/minecraft/optifine/cem");
    std::fs::create_dir_all(&cem_dir).unwrap();
    std::fs::write(cem_dir.join("creeper_charge.jem"), r#"{"models": []}"#).unwrap();
    std::fs::write(cem_dir.join("creeper_charge.properties"), "models.1=2\n").unwrap();
    std::fs::write(
        cem_dir.join("creeper_charge2.jem"),
        r#"{
            "texture": "creeper_charge2.png",
            "models": [{
                "part": "head",
                "boxes": [
                    {"coordinates": [0, 0, 0, 1, 1, 1], "textureOffset": [0, 0]},
                    {"coordinates": [2, 0, 0, 1, 1, 1], "textureOffset": [0, 0]}
                ],
                "animations": [{"this.tx": "16"}]
            }]
        }"#,
    )
    .unwrap();
    std::fs::write(cem_dir.join("creeper_charge2.png"), b"").unwrap();

    let source = horizon_assets::resource_source::ResourceSource::directory(root.clone());
    let types = [("minecraft:creeper".into(), m.kind.clone())].into();
    let cem = crate::mobs::cem::CemModels::load(&source, &types);
    std::fs::remove_dir_all(&root).unwrap();

    let mob_data = data(&[]);
    *mob_data.cem.write().unwrap() = Arc::new(cem);
    let seen = crate::mobs::random_textures::Seen {
        biome: None,
        y: 64,
        blocks: Vec::new(),
        moon_phase: 0,
        day_time: 0,
        weather: horizon_optifine::random::Weather::Clear,
    };
    {
        let textures = mob_data.random_textures.read().unwrap();
        crate::mobs::random_textures::choose(
            &mut m,
            &textures,
            &mob_data,
            &Default::default(),
            Some(seen),
            0,
            &|_| None,
        );
    }

    assert!(
        drawn_textures(&m, &mob_data, &Default::default())
            .contains(&"minecraft:optifine/cem/creeper_charge2".to_owned())
    );

    let atlas = |name: &str| match name {
        "entity/creeper/creeper" => Some([0.0, 0.0, 0.5, 0.5]),
        "entity/creeper/creeper_armor" => Some([0.0, 0.5, 0.5, 1.0]),
        "minecraft:optifine/cem/creeper_charge2" => Some([0.5, 0.5, 1.0, 1.0]),
        _ => None,
    };
    let mut out = Vec::new();
    render_with(
        &m,
        0.0,
        glam::DVec3::ZERO,
        &atlas,
        0,
        &mob_data,
        &Default::default(),
        &[],
        &mut out,
    );
    let swirl: Vec<&Vertex> = out
        .iter()
        .filter(|v| v.layer == crate::gfx::ENERGY_SWIRL_OVERLAY)
        .collect();
    assert_eq!(swirl.len(), 48);
    assert!(swirl.iter().all(|v| {
        v.light == crate::breaking::stage_light([0.5, 0.5])
            && v.color == crate::breaking::stage_light([0.5, 0.5])
            && v.pos[0].abs() > 0.5
    }));
}
