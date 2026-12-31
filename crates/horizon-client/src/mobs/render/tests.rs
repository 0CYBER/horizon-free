use super::*;

/// A mod's tint multiplies a cow's white body while its scope lasts, the see-through body of
/// an invisible teammate too, and leaves with the scope.
#[test]
fn a_mods_tint_multiplies_the_body_colour_while_it_is_held() {
    let cow = Mob::new(
        1,
        crate::mobs::sensor_scan_tests::kind(),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    assert_eq!(body_color(&cow, 0.0), 0xFFFF_FFFF);
    assert_eq!(translucent_body_color(&cow, 0.0), 0x26FF_FFFF);
    {
        // ARGB a 0x80, r 0xFF, g 0x40, b 0; packed ABGR as vertices carry it.
        let _tint = ModelTintScope::enter(0x80FF_4000);
        assert_eq!(body_color(&cow, 0.0), 0x8000_40FF);
        // 0x26 * 0x80 / 255 = 0x13.
        assert_eq!(translucent_body_color(&cow, 0.0), 0x1300_40FF);
    }
    assert_eq!(body_color(&cow, 0.0), 0xFFFF_FFFF);
}

#[test]
fn unknown_hidden_parts_report_once_per_kind_and_name() {
    let mut reports = HiddenPartReports::default();
    assert!(reports.first("minecraft:cow", "nose"));
    for _ in 0..10 {
        assert!(!reports.first("minecraft:cow", "nose"));
    }
    assert!(reports.first("minecraft:pig", "nose"));
    assert!(reports.first("minecraft:cow", "hat_rim"));
    assert!(!reports.first("minecraft:pig", "nose"));
    assert!(!reports.first("minecraft:cow", "hat_rim"));
    assert_eq!(reports.count, 3);

    for i in 3..HiddenPartReports::LIMIT {
        assert!(reports.first("minecraft:cow", &format!("part_{i}")));
    }
    assert!(!reports.first("minecraft:cow", "over_budget"));
    assert!(!reports.first("minecraft:sheep", "nose"));
    assert!(!reports.first("minecraft:cow", "nose"));
    assert_eq!(reports.count, HiddenPartReports::LIMIT);
    assert_eq!(reports.names.len(), 2);
}

#[test]
fn profession_texture_preserves_nested_namespaces() {
    assert_eq!(
        villager_client::profession_texture("entity/villager", "minecraft:farmer"),
        "entity/villager/profession/farmer"
    );
    assert_eq!(
        villager_client::profession_texture("entity/zombie_villager", "example:nested/engineer"),
        "example:entity/zombie_villager/profession/nested/engineer"
    );
}

#[test]
fn fallback_age_scale_keeps_sulfur_cubes_and_scales_always_baby_creepers() {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:sulfur_cube".into();
    kind.species = Species::SulfurCube;
    kind.baby_scale = 0.5;
    let mut natural = crate::mobs::Mob::new(
        1,
        std::sync::Arc::new(kind.clone()),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    natural.extra.age = -1;
    assert!(natural.is_baby());
    assert_eq!(builtin_age_scale(&natural), 1.0);
    kind.always_baby = true;
    let always = crate::mobs::Mob::new(
        2,
        std::sync::Arc::new(kind),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    assert!(always.is_baby());
    assert_eq!(builtin_age_scale(&always), 1.0);

    let mut creeper = (*crate::mobs::sensor_scan_tests::kind()).clone();
    creeper.id = "minecraft:creeper".into();
    creeper.species = Species::Creeper;
    creeper.baby_scale = 0.5;
    creeper.always_baby = true;
    let creeper = crate::mobs::Mob::new(
        3,
        std::sync::Arc::new(creeper),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    assert_eq!(builtin_age_scale(&creeper), 0.5);
}

/// A zombie whose model is a humanoid built here (head with its hat, body, arms, legs: one
/// face each), and empty mob data: what the posed-parts tests draw, without `.local`.
fn humanoid_zombie() -> (Mob, MobData) {
    let cube = |x: f32| serde_json::json!({ "pose": [x, 0.0, 0.0], "polygons": [[[x, 0.0, 0.0, 0.0, 0.0], [x + 1.0, 0.0, 0.0, 1.0, 0.0], [x + 1.0, 1.0, 0.0, 1.0, 1.0], [x, 1.0, 0.0, 0.0, 1.0]]] });
    let mut head = cube(0.0);
    head["children"] = serde_json::json!({ "hat": cube(0.0) });
    let model = serde_json::json!({ "children": {
        "head": head, "body": cube(0.0), "right_arm": cube(-5.0), "left_arm": cube(5.0),
        "right_leg": cube(-2.0), "left_leg": cube(2.0),
    }});
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.species = Species::Zombie;
    kind.anim = super::super::Anim::Zombie;
    kind.model = std::sync::Arc::new(Part::parse("root", &model));
    let mut mob = Mob::new(
        1,
        std::sync::Arc::new(kind),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    mob.age = 37;
    let data = empty_mob_data();
    (mob, data)
}

#[test]
fn cem_zombie_armor_follows_the_animated_body_unless_it_animates_itself() {
    use horizon_assets::resource_source::{Resource, ResourceSource};
    use std::sync::Arc;
    let (mut mob, data) = humanoid_zombie();
    let kind = Arc::make_mut(&mut mob.kind);
    for layer in ["main", "helmet", "chestplate", "leggings", "boots"] {
        kind.layers
            .insert(format!("zombie#{layer}"), kind.model.clone());
    }
    let source = ResourceSource::indexed([
        ("assets/minecraft/optifine/cem/zombie.jem".into(), Resource::bytes(br#"{"models":[
            {"part":"root","attach":true,"animations":[{"root.tx":"8","head.ty":"4",
            "body.rz":"1","left_arm.rx":"1","right_arm.sx":"2","right_leg.tx":"6","left_leg.tz":"3"}]}
        ]}"#.to_vec())),
        ("assets/minecraft/optifine/cem/zombie_boots.jem".into(), Resource::bytes(br#"{"models":[
            {"part":"root","attach":true,"animations":[{"root.tx":"-8"}]}
        ]}"#.to_vec())),
    ].into());
    let types = [("minecraft:zombie".into(), mob.kind.clone())].into();
    *data.cem.write().unwrap() = Arc::new(crate::mobs::cem::CemModels::load(&source, &types));
    let gold = [("entity/equipment/humanoid/gold".to_owned(), None)];
    let worn = WornArmor {
        armor: std::array::from_fn(|_| {
            Some(WornPiece {
                layers: &gold,
                trim: None,
            })
        }),
        body: None,
    };
    let mut out = Vec::new();
    render_with(
        &mob,
        0.5,
        glam::DVec3::ZERO,
        &|_| Some([0., 0., 1., 1.]),
        0xf0f0,
        &data,
        &worn,
        &[],
        &mut out,
    );
    // All five meshes start identical. Compare the vertices actually drawn.
    assert_eq!(out.len(), 5 * 7 * 4);
    let (meshes, _) = out.as_chunks::<{ 7 * 4 }>();
    let body = &meshes[0];
    for layer in &meshes[1..4] {
        for (vertex, armor) in body.iter().zip(layer) {
            // Vanilla's VIEW_OFFSET_Z_LAYERING moves equipment toward the camera.
            let expected = glam::Vec3::from_array(vertex.pos) * (4095.0 / 4096.0);
            assert!(glam::Vec3::from_array(armor.pos).abs_diff_eq(expected, 2e-6));
        }
    }
    // The boots' own root translation places the torso half a block left.
    assert!((meshes[4][0].pos[0] + 0.5 * (4095.0 / 4096.0)).abs() < 2e-6);
}

#[test]
fn cem_baby_leggings_keep_their_pivot_and_rotate_the_waist_with_the_body() {
    let model = |y| {
        Part::parse(
            "root",
            &serde_json::json!({"children": {
                "body": {"pose": [0, y, 0]}, "waist": {"pose": [0, 19, 0]}
            }}),
        )
    };
    // BabyZombieModel and HumanoidModel.createBabyArmorMesh.
    let body = model(17.5);
    let armor = model(18.0);
    let mut source = Poses::new(&body);
    *source.get("body") = [1., 18.5, 3., 0., 0., PI / 2., 1., 2., 1.];
    let mut target = Poses::new(&armor);
    pose_armor(&body, &source, &armor, &mut target);
    assert_eq!(target.get("body")[..3], [1., 19., 3.]);
    // One pixel down, doubled and turned a quarter turn, is two left.
    let waist = target.get("waist");
    assert!(glam::Vec3::from_slice(waist).abs_diff_eq(glam::vec3(-1., 19., 3.), 1e-5));
    assert_eq!(waist[3..], [0., 0., PI / 2., 1., 2., 1.]);
}

// The mods' post hooks' posed parts are kept from the body's own draw, on every entry the game draws
// a mob or player through (CPU, GPU, layers only), and keeping them changes nothing drawn
// (arismoko/horizon#2060, arismoko/horizon#2464).
include!("../render_pose_tests.rs");

/// A part `render_player_pre` hid leaves the body, after Skin Customization, while the armour
/// layered on it keeps the part (arismoko/horizon#2060, part 2).
#[test]
fn a_hidden_part_leaves_the_body_but_not_its_armour() {
    let (mob, data) = humanoid_zombie();
    let atlas = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);
    let armour = mob.kind.model.clone();
    let extra = [(&armour, [0.0, 0.0, 1.0, 1.0], 0xFFFF_FFFF, 0, false)];
    let hide = |parts: &[mod_api::HumanoidPart]| {
        let mut hidden = mod_api::HiddenParts::default();
        parts.iter().for_each(|part| hidden.hide(*part));
        hidden
    };
    let draw_parts =
        |hidden: mod_api::HiddenParts,
         extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)]| {
            let (mut out, mut parts) = (Vec::new(), None);
            render_with_hidden(
                &mob,
                0.5,
                glam::DVec3::ZERO,
                &atlas,
                0xf0f0,
                &data,
                &Default::default(),
                extra,
                hidden,
                Some(&mut parts),
                &mut out,
            );
            (out.len(), parts.expect("a humanoid"))
        };
    let draw = |hidden, extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)]| {
        draw_parts(hidden, extra).0
    };
    let whole = draw(hide(&[]), &[]);
    let one_face = 4;
    assert_eq!(
        draw(hide(&[mod_api::HumanoidPart::RightArm]), &[]),
        whole - one_face
    );
    assert_eq!(
        draw(hide(&[mod_api::HumanoidPart::Head]), &[]),
        whole - 2 * one_face,
        "the head's child, the hat, goes with it"
    );
    assert_eq!(
        draw(hide(&[]), &extra),
        2 * whole,
        "the armour layer copies every part"
    );
    assert_eq!(
        draw(hide(&[mod_api::HumanoidPart::RightArm]), &extra),
        2 * whole - one_face,
        "only the body loses the arm"
    );

    // `render_living_post` reads the parts as the body drew them: the hidden arm doesn't draw, and
    // nothing else changed (arismoko/horizon#2464).
    let (_, shown) = draw_parts(hide(&[]), &[]);
    let (_, armless) = draw_parts(hide(&[mod_api::HumanoidPart::RightArm]), &[]);
    for part in mod_api::HumanoidPart::ALL {
        let (a, b) = (shown.get(part), armless.get(part));
        if part == mod_api::HumanoidPart::RightArm {
            let (a, b) = (a.unwrap(), b.unwrap());
            assert!(a.visible && !b.visible, "the hidden arm doesn't draw");
            assert_eq!(a.pose, b.pose, "still posed where vanilla posed it");
        } else {
            assert_eq!(a, b, "{part:?}");
        }
    }
}

/// A mod's `render_worn_appearance`: inside its scope an armour slot is drawn from a copy
/// of the worn stack with the dye, trim or item replaced, slot by slot; the worn stack
/// is never written, and outside the scope it is drawn as it is.
#[test]
fn an_appearance_scope_replaces_what_an_armour_slot_is_drawn_from() {
    use mod_api::{EquipmentRenderSlot as Worn, TrimAppearance, WornAppearance};
    let mut worn = horizon_client::items::ItemStack::new("minecraft:leather_helmet", 1);
    worn.data_mut().dyed_color = Some(0x10_10_10);
    worn.enchant("minecraft:protection", 1);
    let before = worn.clone();
    assert!(matches!(
        drawn_armor(0, &worn),
        std::borrow::Cow::Borrowed(_)
    ));
    let mut appearance = WornAppearance::new();
    appearance.set_dye(Worn::Head, 0xF0_E0_D0).unwrap();
    appearance
        .set_trim(
            Worn::Head,
            TrimAppearance::new("minecraft:gold", "minecraft:coast"),
        )
        .unwrap();
    appearance
        .set_item(Worn::Chest, "minecraft:iron_chestplate")
        .unwrap();
    {
        let _scope = AppearanceScope::enter(appearance);
        let head = drawn_armor(0, &worn);
        let data = head.extra.as_ref().unwrap();
        assert_eq!(&*head.item, "minecraft:leather_helmet");
        assert_eq!(
            data.dyed_color,
            Some(0xF0_E0_D0),
            "replaced, not multiplied"
        );
        assert!(data.trim.is_some());
        let chest = drawn_armor(1, &worn);
        assert_eq!(&*chest.item, "minecraft:iron_chestplate");
        let data = chest.extra.as_ref().unwrap();
        assert_eq!(data.dyed_color, None, "the drawn item's own colour");
        assert!(
            !data.enchantments.is_empty(),
            "the worn stack's glint stays"
        );
        assert!(matches!(
            drawn_armor(2, &worn),
            std::borrow::Cow::Borrowed(_)
        ));
        let trims = take_appearance_trims();
        assert_eq!(trims.len(), 1);
        assert!(!trims[0].1, "not the leggings");
    }
    assert!(matches!(
        drawn_armor(0, &worn),
        std::borrow::Cow::Borrowed(_)
    ));
    assert!(worn == before, "the worn stack is never written");
}

/// A mod's `render_worn_equipment` (horizon-rust/horizon#11072): inside its scope a mob's
/// worn armour is left out, drawn without its glint or tinted, slot by slot, while the body
/// and the other slots draw as before; outside it everything draws again.
#[test]
fn an_equipment_scope_hides_unglints_and_tints_a_mobs_armour() {
    use horizon_items::equipment::{FEET, HEAD};
    use mod_api::{EquipmentRender, EquipmentRenderPart as Drawn, EquipmentRenderSlot as Worn};
    let (zombie, data) = humanoid_zombie();
    let mut kind = (*zombie.kind).clone();
    // The armour models: the body's own, one face a part.
    for layer in ["zombie#helmet", "zombie#boots"] {
        kind.layers.insert(layer.into(), kind.model.clone());
    }
    let mut mob = Mob::new(
        1,
        std::sync::Arc::new(kind),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    mob.age = 37;
    let atlas = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);
    // Iron's one equipment layer, as the game resolves it for each slot that wears it.
    let iron = [("entity/equipment/humanoid/iron".to_owned(), None)];
    let draw = |mob: &Mob| {
        let worn = WornArmor {
            armor: std::array::from_fn(|i| {
                mob.extra
                    .slot_stack(horizon_items::equipment::ARMOR[i])
                    .map(|_| WornPiece {
                        layers: &iron[..],
                        trim: None,
                    })
            }),
            body: None,
        };
        let mut out = Vec::new();
        render_with_hidden(
            mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            &worn,
            &[],
            Default::default(),
            None,
            &mut out,
        );
        out
    };
    let whole = draw(&mob).len();
    assert!(whole > 0);
    let armour = |name: &str| Some(horizon_client::items::ItemStack::new(name, 1));
    mob.extra
        .equipment
        .set(HEAD, armour("minecraft:iron_helmet"));
    mob.extra
        .equipment
        .set(FEET, armour("minecraft:iron_boots"));
    // An enchanted helmet: its layer has the glint.
    let protection = vec![("minecraft:protection".into(), 1)];
    crate::mobs::gear::set(&mut mob, crate::mobs::gear::HEAD, protection);
    let worn = draw(&mob);
    assert_eq!(worn.len(), 3 * whole, "the body, the helmet, the boots");
    let (helmet, boots) = (&worn[whole..2 * whole], &worn[2 * whole..]);
    assert!(
        helmet
            .iter()
            .all(|v| v.layer == ARMOR_GLINT && v.color == 0xFFFF_FFFF)
    );
    assert!(boots.iter().all(|v| v.layer == 0 && v.color == 0xFFFF_FFFF));
    let scoped = |shown: EquipmentRender| {
        let _scope = EquipmentScope::enter(shown);
        draw(&mob)
    };
    // The helmet hidden: the boots follow the body.
    let mut shown = EquipmentRender::new();
    shown.hide(Worn::Head, Drawn::Base);
    let hidden = scoped(shown);
    assert_eq!(hidden.len(), 2 * whole);
    assert!(hidden[whole..].iter().all(|v| v.layer == 0));
    // Its glint hidden: the helmet draws plain.
    let mut shown = EquipmentRender::new();
    shown.hide(Worn::Head, Drawn::Glint);
    let plain = scoped(shown);
    assert_eq!(plain.len(), 3 * whole);
    assert!(
        plain[whole..2 * whole]
            .iter()
            .all(|v| v.layer == 0 && v.glint_uv == [0.0, 0.0])
    );
    // The boots tinted red: their green and blue go, red and alpha stay; the rest is as it was.
    let mut shown = EquipmentRender::new();
    shown.tint(Worn::Feet, 0xFF_0000);
    let red = scoped(shown);
    assert_eq!(red.len(), 3 * whole);
    assert!(red[2 * whole..].iter().all(|v| v.color == 0xFF00_00FF));
    let colors = |v: &[Vertex]| v.iter().map(|v| v.color).collect::<Vec<_>>();
    assert_eq!(colors(&red[..2 * whole]), colors(&worn[..2 * whole]));
    // A slot it doesn't wear changes nothing, and outside the scope everything draws again.
    let mut shown = EquipmentRender::new();
    shown.hide(Worn::Chest, Drawn::Base);
    assert_eq!(scoped(shown).len(), 3 * whole);
    assert_eq!(shown_equipment(), EquipmentRender::new());
    assert_eq!(colors(&draw(&mob)), colors(&worn));
}

/// `EquipmentLayerRenderer.renderLayers`: the glint of an enchanted piece
/// goes on its first layer only when it has no trim, and on the trim
/// layer of a trimmed one; an unenchanted piece glints nowhere. The trim
/// may live on the kept stack or only in the gear store (spawned
/// equipment): both resolve through the same effective stack. A baby's
/// `humanoid_baby` layers carry no trim, so its base layer glints.
#[test]
fn an_enchanted_trimmed_piece_glints_only_on_its_trim() {
    use horizon_items::equipment::HEAD;
    // Iron's one equipment layer, as the game resolves it.
    let iron = [("entity/equipment/humanoid/iron".to_owned(), None)];
    let atlas = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);
    let draw = |enchanted: bool, stack_trim: bool, store_trim: bool, baby: bool| {
        let (mut mob, data) = humanoid_zombie();
        if baby {
            mob.extra.age = -1;
        }
        assert_eq!(mob.is_baby(), baby);
        let mut kind = (*mob.kind).clone();
        kind.layers
            .insert("zombie#helmet".into(), kind.model.clone());
        mob.kind = std::sync::Arc::new(kind);
        let mut helmet = crate::items::ItemStack::new("minecraft:iron_helmet", 1);
        if stack_trim {
            helmet.data_mut().trim = Some(("minecraft:gold".into(), "minecraft:coast".into()));
        }
        mob.extra.equipment.set(HEAD, Some(helmet));
        if enchanted {
            let protection = vec![("minecraft:protection".into(), 1)];
            crate::mobs::gear::set(&mut mob, crate::mobs::gear::HEAD, protection);
        }
        if store_trim {
            crate::mobs::gear::set_trim(
                &mut mob,
                crate::mobs::gear::HEAD,
                Some(("minecraft:gold".into(), "minecraft:coast".into())),
            );
        }
        // As `worn_equipment_layers` resolves it: a baby's piece has
        // no trim layer, whatever the stack or store carries.
        let trimmed = (stack_trim || store_trim) && !baby;
        let worn = WornArmor {
            armor: std::array::from_fn(|i| {
                (i == 0).then_some(WornPiece {
                    layers: &iron[..],
                    trim: trimmed.then(|| "horizon/trim/test".to_owned()),
                })
            }),
            body: None,
        };
        let mut out = Vec::new();
        render_with_hidden(
            &mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            &worn,
            &[],
            Default::default(),
            None,
            &mut out,
        );
        out
    };
    // The bare body: one draw of the helmet model per armour layer.
    let (bare_mob, bare_data) = humanoid_zombie();
    let mut bare = Vec::new();
    render_with_hidden(
        &bare_mob,
        0.5,
        glam::DVec3::ZERO,
        &atlas,
        0xf0f0,
        &bare_data,
        &Default::default(),
        &[],
        Default::default(),
        None,
        &mut bare,
    );
    let whole = bare.len();
    assert!(whole > 0);
    let glints = |v: &[Vertex]| v.iter().all(|v| v.layer == ARMOR_GLINT);
    let unglinted = |v: &[Vertex]| v.iter().all(|v| v.layer == 0);
    // Enchanted and trimmed, the trim on the stack or only in the gear
    // store: the base layer is plain, the trim glints.
    for (stack_trim, store_trim) in [(true, false), (false, true)] {
        let trimmed = draw(true, stack_trim, store_trim, false);
        assert_eq!(trimmed.len(), 3 * whole, "the body, the helmet, its trim");
        assert!(unglinted(&trimmed[whole..2 * whole]));
        assert!(glints(&trimmed[2 * whole..]));
    }
    // A baby in the same trimmed, enchanted gear: no trim layer is
    // drawn, and the base layer glints (`hasTrim` is false for
    // `humanoid_baby`).
    for (stack_trim, store_trim) in [(true, false), (false, true)] {
        let baby = draw(true, stack_trim, store_trim, true);
        assert_eq!(baby.len(), 2 * whole, "the body and the helmet");
        assert!(glints(&baby[whole..]));
    }
    // Enchanted and untrimmed: the base layer glints.
    let plain = draw(true, false, false, false);
    assert_eq!(plain.len(), 2 * whole, "the body and the helmet");
    assert!(glints(&plain[whole..]));
    // Unenchanted: neither layer glints, trimmed or not.
    let dull_trimmed = draw(false, false, true, false);
    assert_eq!(dull_trimmed.len(), 3 * whole);
    assert!(unglinted(&dull_trimmed[whole..]));
    let dull = draw(false, false, false, false);
    assert_eq!(dull.len(), 2 * whole);
    assert!(unglinted(&dull[whole..]));
}

#[test]
fn creeper_swelling_uses_local_fuse_and_keeps_java_zero_division() {
    let mut mob = Mob::new(
        1,
        crate::mobs::sensor_scan_tests::kind(),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    mob.previous_swell = 19;
    mob.swell = 20;
    assert_eq!(creeper_swelling(&mob, 0.5), 19.5 / 28.0);
    mob.max_swell = 40;
    assert_eq!(creeper_swelling(&mob, 0.5), 19.5 / 38.0);
    mob.max_swell = 2;
    assert!(creeper_swelling(&mob, 0.5).is_infinite());
    mob.previous_swell = 0;
    mob.swell = 0;
    assert!(creeper_swelling(&mob, 0.5).is_nan());
}

#[test]
fn offhand_does_not_inherit_mainhand_components() {
    use crate::items::ItemStack;
    let mut extra = super::super::Extra::default();
    let mut main = ItemStack::new("minecraft:crossbow", 1);
    main.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("Main hand".into()));
    extra.set_main_hand_stack(Some(main));
    extra.set_slot_id(
        horizon_items::equipment::OFFHAND,
        Some("minecraft:crossbow".into()),
    );
    assert_eq!(
        held_item_stack(&extra, false)
            .unwrap()
            .custom_name()
            .as_deref(),
        Some("Main hand")
    );
    assert!(
        held_item_stack(&extra, true)
            .unwrap()
            .custom_name()
            .is_none()
    );
    // An admiring piglin holds gold beside its crossbow. Both the item
    // id and the model components must come from the appropriate hand.
    extra.set_slot_id(
        horizon_items::equipment::OFFHAND,
        Some("minecraft:gold_ingot".into()),
    );
    assert_eq!(
        &*held_item_stack(&extra, true).unwrap().item,
        "minecraft:gold_ingot"
    );
    assert_eq!(
        &*held_item_stack(&extra, false).unwrap().item,
        "minecraft:crossbow"
    );
    extra.set_slot_id(horizon_items::equipment::OFFHAND, None);
    assert!(held_item_stack(&extra, true).is_none());
}

/// The elytra's flight yaw (`AvatarRenderer.extractFlightData`) lerps
/// the velocity of the previous tick towards this tick's, so the model
/// does not step once per tick while the view turns (#4104).
#[test]
fn the_elytra_flight_yaw_lerps_the_velocity_between_ticks() {
    use crate::mobs::{Anim, Brain, Flags, MobType, Part};
    use horizon_core::geometry::Vec3;
    use serde_json::json;
    use std::sync::Arc;

    let model = Arc::new(Part::parse("root", &json!({"children": {"head": {}}})));
    let kind = Arc::new(MobType {
        shadow: None,
        id: "minecraft:player".into(),
        species: Species::Zombie,
        width: 0.6,
        height: 1.8,
        eye_height: 1.62,
        category: "misc".into(),
        max_health: 20.0,
        speed: 0.1,
        flying_speed: 0.02,
        attack_damage: 1.0,
        attack_knockback: 0.0,
        follow_range: 0.0,
        step_height: 0.6,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        spawn_reinforcements: 0.0,
        attributes: Arc::default(),
        item_stack_limits: Default::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        always_baby: false,
        experience_multiplier: 1.0,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 80,
        flags: Flags::default(),
        model,
        layers: Default::default(),
        texture: String::new(),
        brain: Brain::Passive,
        anim: Anim::Camel,
        sounds: [""; 3],
        sound_overrides: Default::default(),
        food: Arc::default(),
        tempt: Arc::default(),
        passenger_attachments: Vec::new(),
    });
    let gliding = |previous: Vec3, current: Vec3| {
        let mut m = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
        m.extra.fall_flying = true;
        m.extra.fall_fly_ticks = 20;
        m.extra.previous_velocity = previous;
        m.velocity = current;
        m
    };
    let from = Vec3::new(0.4, 0.0, 0.4);
    let to = Vec3::new(0.0, 0.0, 0.5);
    let at = |m: &Mob, alpha: f32| base_transform_at(m, alpha, glam::Mat4::IDENTITY);
    let differs = |a: glam::Mat4, b: glam::Mat4| {
        a.to_cols_array()
            .iter()
            .zip(b.to_cols_array())
            .any(|(x, y)| (x - y).abs() > 1.0e-4)
    };
    let m = gliding(from, to);
    // The ends are the two ticks' velocities.
    assert!(!differs(at(&m, 0.0), at(&gliding(from, from), 0.0)));
    assert!(!differs(at(&m, 1.0), at(&gliding(to, to), 1.0)));
    // Between them the yaw is that of the lerped velocity, which is
    // neither end: the current tick's alone made it snap.
    let mid = Vec3::new(0.2, 0.0, 0.45);
    let half = at(&m, 0.5);
    assert!(!differs(half, at(&gliding(mid, mid), 0.5)));
    assert!(differs(half, at(&gliding(to, to), 0.5)));
    assert!(differs(half, at(&gliding(from, from), 0.5)));
}

/// Six faces whose corners span `min` to `max`.
fn cube(min: [f32; 3], max: [f32; 3]) -> Vec<super::super::Polygon> {
    let corner = |p: [f32; 3]| [p[0], p[1], p[2], 0.0, 0.0];
    (0..6)
        .map(|_| super::super::Polygon {
            normal: [0.0; 3],
            vertices: [corner(min), corner(max), corner(min), corner(max)],
            cull_back: false,
        })
        .collect()
}

/// `StuckInBodyLayer.submit`: the copies drawn are the old loop's first
/// ones, in its random order, and no more than `MAX_STUCK_DRAWN` however
/// large the count a server sends.
#[test]
fn stuck_arrows_draw_the_first_copies_up_to_a_bound() {
    use horizon_core::random::{LegacyRandom, RandomSource};
    // Cubes per part of `BODY_PARTS`; the legs' second cube is a test's.
    let cubes = |part: usize| [1, 1, 1, 1, 2, 2][part];
    // The draws as the loop over the whole count made them.
    let unbounded = |id: i32, count: i32, on_surface: bool| {
        let mut random = LegacyRandom::new(i64::from(id));
        let mut out = Vec::new();
        for _ in 0..count {
            let part = random.next_int_bound(6).unwrap() as usize;
            let cube = random.next_int_bound(cubes(part) as i32).unwrap() as usize;
            let mut mid = [
                random.next_float(),
                random.next_float(),
                random.next_float(),
            ];
            if on_surface {
                let plane = random.next_int_bound(3).unwrap() as usize;
                mid[plane] = snap_to_face(mid[plane]);
            }
            out.push(StuckPlacement { part, cube, mid });
        }
        out
    };
    for (id, on_surface) in [(7, false), (7, true), (-123_456, false)] {
        for count in [0, 1, 5, 40, MAX_STUCK_DRAWN] {
            let drawn: Vec<_> = stuck_placements(id, count, on_surface, cubes).collect();
            assert_eq!(drawn, unbounded(id, count, on_surface), "{id} {count}");
        }
        let at_most = unbounded(id, MAX_STUCK_DRAWN, on_surface);
        for count in [MAX_STUCK_DRAWN + 1, i32::MAX] {
            let drawn: Vec<_> = stuck_placements(id, count, on_surface, cubes).collect();
            assert_eq!(drawn, at_most, "{id} {count}");
        }
    }
    // A part with no cube ends the copies there.
    let headless = stuck_placements(7, 40, false, |part| usize::from(part != 0)).count();
    let first_head = unbounded(7, 40, false).iter().position(|s| s.part == 0);
    assert_eq!(Some(headless), first_head);
}

/// `ModelPart.cubes`: the corners of each cube of a part, six faces apiece.
#[test]
fn cube_bounds_follow_the_faces_of_each_cube() {
    let mut polygons = cube([-4.0, -8.0, -2.0], [4.0, 0.0, 2.0]);
    polygons.extend(cube([0.0, 0.0, 0.0], [1.0, 2.0, 3.0]));
    let part = Part {
        name: "body".into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons,
        children: Vec::new(),
    };
    assert_eq!(
        cube_bounds(&part),
        vec![
            [-4.0, -8.0, -2.0, 4.0, 0.0, 2.0],
            [0.0, 0.0, 0.0, 1.0, 2.0, 3.0]
        ]
    );
}

/// `StuckInBodyLayer.snapToFace`.
#[test]
fn a_stuck_item_snaps_to_the_far_or_the_middle_face() {
    assert_eq!(snap_to_face(0.75), 1.0);
    assert_eq!(snap_to_face(0.5), 0.5);
    assert_eq!(snap_to_face(0.1), 0.5);
}

/// What sticks in a split limb or body on the side of its joint that turns, half way down
/// the cube, rides that half (`stuck_in_body`), so it follows a bent forearm, shin or chest;
/// on the other side, or in a part that does not split, it stays on the part it was drawn for.
#[test]
fn a_stuck_item_past_the_joint_rides_the_half_that_turns() {
    let arm = [-3.0, -2.0, -2.0, 1.0, 10.0, 2.0];
    assert_eq!(stuck_part("right_arm", arm, 3.0), "right_arm");
    assert_eq!(stuck_part("right_arm", arm, 5.0), "right_forearm");
    let leg = [-2.0, 0.0, -2.0, 2.0, 12.0, 2.0];
    assert_eq!(stuck_part("left_leg", leg, 11.0), "left_shin");
    assert_eq!(stuck_part("left_leg", leg, 1.0), "left_leg");
    // The body turns its upper half: what sticks in the chest bows with it.
    let body = [-4.0, 0.0, -2.0, 4.0, 12.0, 2.0];
    assert_eq!(stuck_part("body", body, 3.0), "chest");
    assert_eq!(stuck_part("body", body, 9.0), "body");
    assert_eq!(
        stuck_part("head", [-4.0, -8.0, -4.0, 4.0, 0.0, 4.0], -1.0),
        "head"
    );
}

/// `ModPose::root` moves the model by its offset in pixels, and turns and scales it about the
/// middle of the body, 0.75 blocks above the feet (at y = 0 of this frame, the body's middle
/// at y = -0.75).
#[test]
fn a_mod_root_moves_in_pixels_and_turns_and_scales_about_the_middle() {
    let rest = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let at = |r: [f32; 9], p: [f32; 3]| mod_root(r).transform_point3(glam::Vec3::from(p));
    let near = |got: glam::Vec3, want: [f32; 3]| {
        assert!(
            got.abs_diff_eq(glam::Vec3::from(want), 1e-5),
            "{got} != {want:?}"
        );
    };
    // At rest nothing moves.
    assert!(mod_root(rest).abs_diff_eq(glam::Mat4::IDENTITY, 1e-6));
    // 16 pixels along x: a block.
    let mut moved = rest;
    moved[0] = 16.0;
    near(at(moved, [0.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
    near(at(moved, [0.5, -1.0, 2.0]), [1.5, -1.0, 2.0]);
    // A quarter turn about z: the middle stays, the feet, 0.75 below it along +y of this
    // frame, swing out to -x.
    let mut turned = rest;
    turned[5] = std::f32::consts::FRAC_PI_2;
    near(at(turned, [0.0, -0.75, 0.0]), [0.0, -0.75, 0.0]);
    near(at(turned, [0.0, 0.0, 0.0]), [-0.75, -0.75, 0.0]);
    near(at(turned, [0.0, -1.75, 0.0]), [1.0, -0.75, 0.0]);
    // Scaled per axis about the middle.
    let mut scaled = rest;
    scaled[6..9].copy_from_slice(&[2.0, 3.0, 4.0]);
    near(at(scaled, [0.0, -0.75, 0.0]), [0.0, -0.75, 0.0]);
    near(at(scaled, [1.0, 0.0, 1.0]), [2.0, 1.5, 4.0]);
    // Turned, then moved: the offset is not turned with the model.
    let mut both = turned;
    both[0] = 16.0;
    near(at(both, [0.0, 0.0, 0.0]), [0.25, -0.75, 0.0]);
}

/// A bent forearm (`set_player_pose`) turns the held item about the arm's joint; on an arm
/// scaled to nothing there is no joint to turn about (the arm's matrix has no inverse) and
/// the hand keeps the arm's own matrix, finite, instead of NaN.
#[test]
fn a_bent_forearm_on_an_arm_scaled_to_nothing_keeps_the_hand_finite() {
    let rest = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let part = |name: &str, pose: [f32; 9], children: Vec<Part>| Part {
        name: name.to_owned(),
        pose,
        polygons: Vec::new(),
        children,
    };
    let arm = [-5.0, 2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let forearm = part("right_forearm", rest, Vec::new());
    let model = part("root", rest, vec![part("right_arm", arm, vec![forearm])]);
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:player".into();
    let mob = Mob::new(
        1,
        std::sync::Arc::new(kind),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    let hand = |poses: &Poses| {
        hand_base(&mob, &model, glam::Mat4::IDENTITY, poses, &[], false, None).unwrap()
    };
    let mut poses = Poses::new(&model);
    let straight = hand(&poses);
    // The elbow bent: the forearm leaves its rest pose.
    *poses.get("right_forearm") = [0.0, 4.0, 0.0, -1.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let bent = hand(&poses);
    assert!(bent.is_finite());
    assert!(
        !bent.abs_diff_eq(straight, 1e-4),
        "the item turns with the forearm"
    );
    poses.get("right_arm")[6] = 0.0;
    let flat = hand(&poses);
    assert!(flat.is_finite(), "{flat}");
    *poses.get("right_forearm") = rest;
    assert_eq!(flat, hand(&poses), "the item stays where the arm has it");
}

#[test]
fn legacy_crouch_moves_the_shoulder_parrot_to_minus_one_point_five_blocks() {
    let legacy = anim::legacy_crouch_attachment_y_for(true);
    assert_eq!(legacy, -3.2);
    assert_eq!(shoulder_parrot_y(true, legacy), -1.5);
    assert_eq!(shoulder_parrot_y(true, 0.0), -1.3);
    assert_eq!(shoulder_parrot_y(false, legacy), -1.5);
}

#[test]
fn shoulder_parrot_textures_follow_the_variant() {
    assert_eq!(shoulder_parrot_texture(0), "entity/parrot/parrot_red_blue");
    assert_eq!(shoulder_parrot_texture(4), "entity/parrot/parrot_grey");
    // Parrot.Variant.byId clamps an id out of range.
    assert_eq!(shoulder_parrot_texture(5), "entity/parrot/parrot_grey");
    assert_eq!(shoulder_parrot_texture(-1), "entity/parrot/parrot_red_blue");
}

/// VillagerProfessionLayer's textures (type, or baby for a baby;
/// profession; level) of every villager and zombie villager are in the
/// prepared resources: a missing one draws nothing.
#[test]
fn villager_layers_name_textures_that_exist() {
    let Some((root, types)) = super::test_models() else {
        return;
    };
    for kind in ["minecraft:villager", "minecraft:zombie_villager"] {
        let kind = std::sync::Arc::new(types.types[kind].clone());
        for baby in [false, true] {
            for t in 0..VILLAGER_TYPES.len() {
                for p in 0..crate::mobs::villager::profession_table().entries().len() {
                    let mut m = Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
                    m.extra.age = if baby { -24000 } else { 0 };
                    (m.extra.variant, m.extra.villager_level) = (t as u8, 5);
                    m.extra.profession =
                        super::super::villager::ProfessionState::from_index(p as u8);
                    let layers = layers(&m, m.age as f32, &Default::default());
                    let group = if baby { "/baby/" } else { "/type/" };
                    assert!(
                        layers.iter().any(|l| l.texture.contains(group)),
                        "{kind:?} baby={baby}: no {group} layer"
                    );
                    for layer in layers {
                        let png =
                            root.join(format!("assets/minecraft/textures/{}.png", layer.texture));
                        assert!(png.is_file(), "missing {}", png.display());
                    }
                }
            }
        }
    }
}

#[test]
fn sulfur_cube_opaque_core_is_submitted_before_its_translucent_shell() {
    let Some((_, mut types)) = super::test_models() else {
        return;
    };
    let kind = std::sync::Arc::new(types.types.remove("minecraft:sulfur_cube").unwrap());
    let data = empty_mob_data();
    let atlas = |name: &str| {
        Some(if name.contains("_inner") {
            [0.0, 0.0, 0.25, 0.25]
        } else {
            [0.5, 0.5, 0.75, 0.75]
        })
    };
    for baby in [false, true] {
        let mut mob = Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
        mob.extra.age = if baby { -24000 } else { 0 };
        super::super::sulfur_cube::finalize(&mut mob);
        assert_eq!(mob.is_baby(), baby);
        for posed in [false, true] {
            let mut vertices = Vec::new();
            if posed {
                render_posed(
                    &mob,
                    0.5,
                    glam::Mat4::IDENTITY,
                    &atlas,
                    0xf0f0,
                    &data,
                    &Default::default(),
                    &mut vertices,
                );
            } else {
                render(
                    &mob,
                    0.5,
                    glam::DVec3::ZERO,
                    &atlas,
                    0xf0f0,
                    &data,
                    &mut vertices,
                );
            }
            assert_eq!(
                vertices.len(),
                48,
                "both real six-face models must be drawn"
            );
            assert!(
                vertices[..24].iter().all(|v| v.uv[0] <= 0.25),
                "opaque core must precede shell"
            );
            assert!(vertices[24..].iter().all(|v| v.uv[0] >= 0.5));
        }
        mob.extra.set_body(Some("minecraft:stone".into()));
        let mut vertices = Vec::new();
        render(
            &mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            &mut vertices,
        );
        assert_eq!(
            vertices.len(),
            24,
            "a swallowed block still hides the default core"
        );
        assert!(vertices.iter().all(|v| v.uv[0] >= 0.5));
    }
}
/// CopperGolemRenderer: the emissive eye layer draws the eye texture on
/// the body's model, every polygon of it, at each oxidation level. The
/// prepared `copper_golem#eyes` model has no polygons, so the eyes
/// showed the body texture's black sockets.
#[test]
fn copper_golem_eyes_are_drawn_on_the_body_model() {
    let Some((_, types)) = super::test_models() else {
        return;
    };
    let kind = std::sync::Arc::new(types.types["minecraft:copper_golem"].clone());
    let data = empty_mob_data();
    let atlas = |name: &str| {
        Some(if name.contains("copper_golem_eyes") {
            [0.5, 0.5, 0.75, 0.75]
        } else {
            [0.0, 0.0, 0.25, 0.25]
        })
    };
    for variant in 0..4 {
        let mut mob = Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
        mob.extra.variant = variant;
        let mut vertices = Vec::new();
        render(
            &mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            &mut vertices,
        );
        let body = vertices.iter().filter(|v| v.uv[0] <= 0.25).count();
        let eyes = vertices.iter().filter(|v| v.uv[0] >= 0.5).count();
        assert!(body > 0, "variant {variant}: no body drawn");
        assert_eq!(
            eyes, body,
            "variant {variant}: the eye layer covers the body"
        );
    }
}
/// `VexModel.translateToHand`: the held item is drawn at 0.55 scale and
/// moved by the vex's own offset, so the vex's sword is the tiny one
/// vanilla shows. It was drawn at the full size, like a zombie's.
#[test]
fn the_vex_holds_its_item_at_the_small_scale() {
    let Some((_, types)) = super::test_models() else {
        return;
    };
    let kind = std::sync::Arc::new(types.types["minecraft:vex"].clone());
    let mob = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
    let data = empty_mob_data();
    for left in [false, true] {
        let t = held_item_transform(&mob, 0.5, glam::DVec3::ZERO, &data, left).unwrap();
        // The model's own part scale is 1, so the item's scale is the
        // renderer's: `poseStack.scale(0.55F, 0.55F, 0.55F)`.
        for axis in [t.x_axis, t.y_axis, t.z_axis] {
            let scale = axis.truncate().length();
            assert!(
                (scale - 0.55).abs() < 1.0e-5,
                "the vex's item is drawn at 0.55 scale, got {scale}"
            );
        }
    }
}

/// `CrossedArmsItemLayer`: a villager and a wandering trader show their
/// main hand's item over the folded arms, and nothing in the off hand.
#[test]
fn villagers_and_traders_hold_items_in_crossed_arms() {
    let Some((root, types)) = super::test_models() else {
        return;
    };
    let assets = crate::assets::Assets::load(&root).unwrap();
    let facts = crate::blocks::BlockFacts::load(&root, &assets.registry).unwrap();
    let data = MobData::load(
        &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        &facts,
    );
    for id in ["minecraft:villager", "minecraft:wandering_trader"] {
        let kind = std::sync::Arc::new(types.types[id].clone());
        let mut mob = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
        let main = mob.main_arm_left();
        assert!(held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, main).is_none());
        mob.extra.set_main_hand(Some("minecraft:emerald".into()));
        assert!(held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, main).is_some());
        assert!(held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, !main).is_none());
    }
}

#[test]
fn held_transforms_match_the_standalone_layer_for_both_arms() {
    let (mut mob, data) = humanoid_zombie();
    let camera = glam::DVec3::new(0.25, 1.625, -3.75);
    let mut models = super::super::skin::SkinModels::default();
    let mut frame = crate::gfx::entity_skin::SkinFrame::default();
    let packs = packs(&data);
    mob.extra.set_main_hand(Some("minecraft:iron_sword".into()));
    mob.anim.attack_anim = 0.6;
    mob.body_yaw = 42.0;
    let player = super::super::Anim::Humanoid { zombie_arms: false };
    let mob_id = mob.kind.id.clone();
    for (id, species, anim, slim) in [
        (None, Species::Zombie, super::super::Anim::Zombie, false),
        (None, Species::Frostbite, super::super::Anim::Zombie, false),
        (
            None,
            Species::WitherSkeleton,
            super::super::Anim::Skeleton,
            false,
        ),
        (None, Species::Piglin, super::super::Anim::Piglin, false),
        (Some("minecraft:player"), Species::Mannequin, player, false),
        (Some("minecraft:player"), Species::Mannequin, player, true),
        (
            Some("minecraft:mannequin"),
            Species::Mannequin,
            player,
            true,
        ),
    ] {
        mob.slim = slim;
        let kind = std::sync::Arc::make_mut(&mut mob.kind);
        kind.id = id.map_or_else(|| mob_id.clone(), Into::into);
        kind.species = species;
        kind.anim = anim;
        for left_main in [true, false] {
            mob.extra.left_handed = left_main;
            for both in [false, true] {
                mob.extra.set_slot_id(
                    horizon_items::equipment::OFFHAND,
                    both.then(|| "minecraft:torch".into()),
                );
                let mut hands = HeldTransforms::default();
                let mut skin = super::super::skin::Skin::new(&mut models, &mut frame);
                render_skinned_with_packs(
                    &mob,
                    0.375,
                    camera,
                    &|_| Some([0.0, 0.0, 1.0, 1.0]),
                    0xf0f0,
                    &data,
                    &packs,
                    &Default::default(),
                    &[],
                    Default::default(),
                    None,
                    &mut Vec::new(),
                    &mut skin,
                    Some(&mut hands),
                );
                for left in [false, true] {
                    let expected = (both || left == left_main)
                        .then(|| held_item_transform(&mob, 0.375, camera, &data, left).unwrap());
                    assert_eq!(
                        hands.get(left).map(|t| t.to_cols_array().map(f32::to_bits)),
                        expected.map(|t| t.to_cols_array().map(f32::to_bits))
                    );
                }
            }
        }
    }
}

/// Mobs without an `ItemInHandLayer` in vanilla (endermen, iron golems,
/// snow golems, wardens, creakings) never draw a held item (#20924).
#[test]
fn mobs_without_item_in_hand_layer_never_draw_held_items() {
    let (mut mob, data) = humanoid_zombie();
    mob.extra.set_slot_id(
        horizon_items::equipment::MAINHAND,
        Some("minecraft:diamond_sword".into()),
    );
    mob.extra.set_slot_id(
        horizon_items::equipment::OFFHAND,
        Some("minecraft:shield".into()),
    );
    // Humanoids with ItemInHandLayer draw held items.
    assert!(held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, false).is_some());
    assert!(held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, true).is_some());

    for species in [
        Species::Enderman,
        Species::IronGolem,
        Species::SnowGolem,
        Species::Warden,
        Species::Creaking,
    ] {
        let mut kind = (*mob.kind).clone();
        kind.species = species;
        mob.kind = std::sync::Arc::new(kind);
        assert!(
            held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, false).is_none(),
            "{species:?} main hand has no ItemInHandLayer"
        );
        assert!(
            held_item_transform(&mob, 1.0, glam::DVec3::ZERO, &data, true).is_none(),
            "{species:?} off hand has no ItemInHandLayer"
        );
    }
}
/// `FrostbiteRenderer` adds a `FrostbiteOuterLayer`: the body's model a
/// quarter pixel larger (`ModelLayers.FROSTBITE_OUTER_LAYER`) under
/// `frostbite_outer_layer.png`, for an adult only (`if (!state.isBaby)`)
/// and not for an invisible one (`coloredCutoutModelCopyLayerRender`).
/// `ModelLayers` registers no shell for a baby.
#[test]
fn an_adult_frostbite_draws_its_frost_shell_a_baby_or_an_invisible_one_none() {
    let (mut mob, _) = humanoid_zombie();
    let mut kind = (*mob.kind).clone();
    kind.species = Species::Frostbite;
    mob.kind = std::sync::Arc::new(kind);
    let shell = |m: &Mob| {
        layers(m, 0.0, &Default::default())
            .into_iter()
            .find(|l| l.model == "frostbite#outer")
    };
    let layer = shell(&mob).expect("an adult frostbite draws its frost shell");
    assert_eq!(layer.texture, "entity/zombie/frostbite_outer_layer");
    assert_eq!(layer.color, 0xFFFF_FFFF);
    assert!(!layer.full_bright);
    mob.extra.age = -1;
    assert!(mob.is_baby(), "a negative age makes a frostbite a baby");
    assert!(shell(&mob).is_none(), "a baby frostbite draws no shell");
    mob.extra.age = 0;
    mob.invisible = true;
    assert!(
        shell(&mob).is_none(),
        "an invisible frostbite's shell is not drawn"
    );
}

/// `MobTypes::load` reads every layer whose name shares the type's model
/// prefix, so the shell the layer list names is one the renderer can draw.
#[test]
fn the_frostbite_type_loads_its_shell_model() {
    let Some((_, types)) = super::test_models() else {
        return;
    };
    let frostbite = &types.types["minecraft:frostbite"];
    assert!(
        frostbite.layer("frostbite#main").is_some(),
        "the body model"
    );
    assert!(
        frostbite.layer("frostbite#outer").is_some(),
        "the frost shell model, `ModelLayers.FROSTBITE_OUTER_LAYER`"
    );
}

/// PhantomRenderer.scale moves the model down into its 0.5-high box:
/// the model's origin ends 1.501 - 1.3125 blocks above the feet (times
/// the size's scale), not 1.501 like other mobs (#3008).
#[test]
fn the_phantom_model_sits_in_its_box() {
    let Some((_, types)) = super::test_models() else {
        return;
    };
    let kind = std::sync::Arc::new(types.types["minecraft:phantom"].clone());
    let mut mob = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
    for (size, scale) in [(0, 1.0f32), (5, 1.75)] {
        mob.extra.size = size;
        let origin =
            base_transform(&mob, 1.0, glam::DVec3::ZERO).transform_point3(glam::Vec3::ZERO);
        let y = (1.501 - 1.3125) * scale;
        assert!(
            (origin.y - y).abs() < 1.0e-4,
            "size {size}: origin {origin}"
        );
        assert!(
            (origin.z.abs() - 0.1875 * scale).abs() < 1.0e-4,
            "size {size}: origin {origin}"
        );
    }
}
/// `EquipmentLayerRenderer.renderLayers`: the extra armour layers (a
/// player's) take their own overlay, `NO_OVERLAY` or the armour glint,
/// never the hurt tint of the body, and the glint samples the model UV.
#[test]
fn extra_armour_layers_carry_their_glint_not_the_hurt_tint() {
    // The batch gives these overlays their own materials (13, the water
    // mask, draws depth only): the glint must not be one of them.
    use crate::gfx::{
        ENERGY_SWIRL_OVERLAY, SHADOW_OVERLAY, TEXT_POLYGON_OFFSET_OVERLAY,
        TRANSLUCENT_GLINT_ITEM_OVERLAY, TRANSLUCENT_ITEM_OVERLAY, TRANSLUCENT_PARTICLE_OVERLAY,
        WATER_MASK_OVERLAY,
    };
    assert!(
        ![
            WATER_MASK_OVERLAY,
            SHADOW_OVERLAY,
            TRANSLUCENT_PARTICLE_OVERLAY,
            TRANSLUCENT_ITEM_OVERLAY,
            TRANSLUCENT_GLINT_ITEM_OVERLAY,
            ENERGY_SWIRL_OVERLAY,
            TEXT_POLYGON_OFFSET_OVERLAY,
        ]
        .contains(&ARMOR_GLINT)
    );
    let Some((_, types)) = super::test_models() else {
        return;
    };
    let kind = std::sync::Arc::new(types.types["minecraft:zombie"].clone());
    let mut mob = Mob::new(1, kind.clone(), horizon_core::geometry::Vec3::ZERO, 0.0);
    mob.hurt_time = 5;
    let data = empty_mob_data();
    let atlas = |_: &str| Some([0.0, 0.0, 0.25, 0.25]);
    let part = &kind.model;
    for overlay in [ARMOR_GLINT, 0] {
        let mut vertices = Vec::new();
        render_with(
            &mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            &Default::default(),
            &[(part, [0.5, 0.5, 0.75, 0.75], 0xFFFF_FFFF, overlay, false)],
            &mut vertices,
        );
        let (armour, body): (Vec<&Vertex>, Vec<&Vertex>) =
            vertices.iter().partition(|v| v.uv[0] >= 0.5);
        assert!(!armour.is_empty() && !body.is_empty());
        // The hurt body keeps its red overlay.
        let hurt = body_overlay(&mob, 0.5);
        assert_ne!(hurt, 0);
        assert!(body.iter().all(|v| v.layer == hurt));
        assert!(armour.iter().all(|v| v.layer == overlay));
        // The glint scrolls the layer's model UV (0..1 over the texture).
        for v in &armour {
            if overlay == ARMOR_GLINT {
                assert!((v.glint_uv[0] - (v.uv[0] - 0.5) * 4.0).abs() < 1e-4);
                assert!((v.glint_uv[1] - (v.uv[1] - 0.5) * 4.0).abs() < 1e-4);
            } else {
                // The source rect's tag for the resource-pack model pass.
                assert_eq!(v.glint_uv, [0.5, -0.5]);
            }
        }
    }
}
#[test]
fn a_dyed_leather_armour_keeps_its_colour() {
    // EquipmentLayerRenderer.getColorForLayer: a dyeable layer takes
    // the stack's dye colour, the colour it has when undyed otherwise.
    let mut stack = crate::items::ItemStack::new("minecraft:leather_helmet", 1);
    // Undyed leather: the colour the leather layer has when undyed.
    assert_eq!(armor_tint(Some(0xA06540), Some(&stack)), abgr(0xA06540));
    // Dyed: the stack's own colour.
    stack.data_mut().dyed_color = Some(0x0000FF);
    assert_eq!(armor_tint(Some(0xA06540), Some(&stack)), abgr(0x0000FF));
    // A layer that is not dyeable is not tinted.
    assert_eq!(armor_tint(None, Some(&stack)), 0xFFFF_FFFF);
}

/// `ColorLerper.getLerpedColor(Type.SHEEP, ageInTicks)`: the points the
/// 26.3 jar gave — 0, half a step, one whole step, a step boundary, the
/// last step back into white, and the 400-tick (16-step) wrap.
#[test]
fn jeb_wool_lerps_through_the_sixteen_dye_colours() {
    assert_eq!(jeb_wool_rgb(0.0), 0xE6E6E6);
    assert_eq!(jeb_wool_rgb(12.5), 0xD0A37D);
    assert_eq!(jeb_wool_rgb(25.0), 0xBA6015);
    assert_eq!(jeb_wool_rgb(25.0), sheep_wool_rgb(1));
    assert_eq!(jeb_wool_rgb(50.0), 0x953A8D);
    assert_eq!(jeb_wool_rgb(399.0), 0xDDDDDD);
    assert_eq!(jeb_wool_rgb(400.0), 0xE6E6E6);
}

fn sheep_layer(m: &Mob, model: &str, age: f32) -> Option<Layer> {
    layers(m, age, &Default::default())
        .into_iter()
        .find(|l| l.model == model)
}

/// SheepRenderer.extractRenderState's `jeb_` magic name: the wool layer
/// takes the lerped colour and cycles with the age, a white `jeb_` sheep
/// keeps its undercoat (SheepWoolUndercoatLayer draws for it too), and
/// the dye colour, the baby model and the shears still win.
#[test]
fn a_jeb_sheep_cycles_its_wool_colour_and_keeps_the_undercoat() {
    let Some((_, types)) = super::test_models() else {
        return;
    };
    let kind = std::sync::Arc::new(types.types["minecraft:sheep"].clone());
    let mut mob = Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
    mob.custom_name = Some("jeb_".into());
    let young = sheep_layer(&mob, "sheep#wool", 0.0)
        .expect("an unsheared sheep draws its wool")
        .color;
    assert_eq!(young, abgr(0xE6E6E6));
    let older = sheep_layer(&mob, "sheep#wool", 100.0)
        .expect("an unsheared sheep draws its wool")
        .color;
    assert_ne!(young, older, "the colour cycles with the age");
    let undercoat =
        sheep_layer(&mob, "sheep#wool_undercoat", 0.0).expect("a jeb_ sheep keeps its undercoat");
    assert_eq!(undercoat.color, abgr(0xE6E6E6));
    // A name that is not exactly "jeb_" leaves a dyed sheep's colour, and
    // a non-white sheep has its undercoat too.
    mob.custom_name = Some("jeb".into());
    mob.extra.color = 14;
    let dyed = abgr(sheep_wool_rgb(14));
    assert_eq!(
        sheep_layer(&mob, "sheep#wool", 0.0)
            .expect("an unsheared sheep draws its wool")
            .color,
        dyed
    );
    assert_eq!(
        sheep_layer(&mob, "sheep#wool_undercoat", 0.0)
            .expect("a dyed sheep keeps its undercoat")
            .color,
        dyed
    );
    // A baby `jeb_` sheep gets the lerped colour on the baby wool and
    // never an undercoat.
    mob.custom_name = Some("jeb_".into());
    mob.extra.color = 0;
    mob.extra.age = -24000;
    assert!(mob.is_baby());
    assert_eq!(
        sheep_layer(&mob, "sheep_baby#wool", 50.0)
            .expect("a baby sheep draws its wool")
            .color,
        abgr(0x953A8D)
    );
    assert!(sheep_layer(&mob, "sheep#wool_undercoat", 50.0).is_none());
    // Sheared: no wool layer at all.
    mob.extra.age = 0;
    mob.extra.sheared = true;
    assert!(sheep_layer(&mob, "sheep#wool", 0.0).is_none());
}
