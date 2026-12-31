#[test]
fn posed_parts_are_the_poses_the_draw_made_and_change_nothing() {
    use super::super::anim;
    let (mob, data) = humanoid_zombie();
    let atlas = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);
    let draw = |mob: &Mob, keep: bool| {
        let (mut out, mut parts) = (Vec::new(), None);
        render_with_hidden(
            mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            &Default::default(),
            &[],
            Default::default(),
            keep.then_some(&mut parts),
            &mut out,
        );
        (
            out.iter().map(|v| format!("{v:?}")).collect::<Vec<_>>(),
            parts,
        )
    };
    let (before, none) = draw(&mob, false);
    assert!(none.is_none(), "nothing kept unless asked");
    let (after, parts) = draw(&mob, true);
    assert_eq!(after, before, "keeping the poses changes nothing drawn");
    let parts = parts.expect("a head and a body: a humanoid");

    // Independently: the model's poses after the zombie's setupAnim for this frame.
    let mut poses = anim::Poses::new(&mob.kind.model);
    anim::setup(&mob, &anim::state(&mob, 0.5), &mut poses, &data.animations);
    for part in mod_api::HumanoidPart::ALL {
        let expected = poses.pose_of(part.model_name());
        let got = parts.get(part).map(|p| {
            let q = p.pose;
            [
                q.x, q.y, q.z, q.x_rot, q.y_rot, q.z_rot, q.x_scale, q.y_scale, q.z_scale,
            ]
        });
        assert_eq!(got, expected, "{part:?}");
    }
    let arm = parts.get(mod_api::HumanoidPart::RightArm).unwrap();
    assert!(
        arm.pose.x_rot != 0.0 && arm.visible,
        "a zombie holds its arms out"
    );
    assert!(
        parts.get(mod_api::HumanoidPart::RightSleeve).is_none(),
        "a zombie has no sleeves"
    );

    // The GPU path and the layers-only draw (an invisible player's armour) keep the same.
    let mut models = super::super::skin::SkinModels::default();
    let mut frame = crate::gfx::entity_skin::SkinFrame::default();
    let mut skin = super::super::skin::Skin::new(&mut models, &mut frame);
    let mut skinned = None;
    render_skinned(
        &mob,
        0.5,
        glam::DVec3::ZERO,
        &atlas,
        0xf0f0,
        &data,
        &Default::default(),
        &[],
        Default::default(),
        Some(&mut skinned),
        &mut Vec::new(),
        &mut skin,
    );
    assert_eq!(skinned, Some(parts), "the GPU path");
    let mut layered = None;
    render_layers(
        &mob,
        0.5,
        glam::DVec3::ZERO,
        &atlas,
        0xf0f0,
        &data,
        &Default::default(),
        &[],
        Some(&mut layered),
        &mut Vec::new(),
    );
    assert_eq!(layered, Some(parts), "the layers over an unseen body");

    // QuadrupedModel (a cow) has a head and a body too: its family, not its parts, says it
    // isn't humanoid.
    let cube = |x: f32| serde_json::json!({ "pose": [x, 0.0, 0.0], "polygons": [[[x, 0.0, 0.0, 0.0, 0.0], [x + 1.0, 0.0, 0.0, 1.0, 0.0], [x + 1.0, 1.0, 0.0, 1.0, 1.0], [x, 1.0, 0.0, 0.0, 1.0]]] });
    let quadruped = serde_json::json!({ "children": {
        "head": cube(0.0), "body": cube(0.0), "right_hind_leg": cube(-2.0),
        "left_hind_leg": cube(2.0), "right_front_leg": cube(-2.0), "left_front_leg": cube(2.0),
    }});
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.species = Species::Cow;
    kind.anim = super::super::Anim::Quadruped;
    kind.model = std::sync::Arc::new(Part::parse("root", &quadruped));
    let mut cow = Mob::new(
        2,
        std::sync::Arc::new(kind),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    cow.age = 37;
    let (cow_drawn, cow_parts) = draw(&cow, true);
    assert!(!cow_drawn.is_empty(), "the cow draws");
    assert!(cow_parts.is_none(), "a cow is no humanoid");

    // `render_living_pre` hides a part of any model by its name, on the CPU and on the GPU
    // (arismoko/horizon#2957): a leg's one face goes; an unknown name is refused.
    let mut leg = mod_api::HiddenParts::default();
    leg.hide_named("right_hind_leg").unwrap();
    let mut absent = mod_api::HiddenParts::default();
    absent.hide_named("nose").unwrap();
    let cpu = |mob: &Mob, hidden| {
        let mut out = Vec::new();
        render_with_hidden(
            mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            &Default::default(),
            &[],
            hidden,
            None,
            &mut out,
        );
        out.len()
    };
    let whole = cpu(&cow, Default::default());
    assert_eq!(
        cpu(&cow, leg),
        whole - 4,
        "the leg's face leaves the CPU draw"
    );
    let mut poses = Poses::pooled();
    let name = hide_parts(&mut poses, &absent, false).unwrap_err();
    assert_eq!(name, "nose");
    assert_eq!(cpu(&cow, absent), 0, "unknown names refuse the draw");
    let gpu = |mob: &Mob, hidden| {
        let mut models = super::super::skin::SkinModels::default();
        let mut frame = crate::gfx::entity_skin::SkinFrame::default();
        let mut skin = super::super::skin::Skin::new(&mut models, &mut frame);
        render_skinned(
            mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            &Default::default(),
            &[],
            hidden,
            None,
            &mut Vec::new(),
            &mut skin,
        );
        frame.jobs.iter().map(|job| job.count).sum::<u32>()
    };
    let whole = gpu(&cow, Default::default());
    assert!(whole > 0, "the cow takes the GPU path");
    assert_eq!(
        gpu(&cow, leg),
        whole - 4,
        "the leg's face leaves the GPU draw"
    );
    // Villager hat_rim is a child of hat; overlays and armour retain the full tree.
    let mut hat = cube(0.0);
    hat["children"] = serde_json::json!({"hat_rim": cube(0.0)});
    let mut head = cube(0.0);
    head["children"] = serde_json::json!({"hat": hat, "nose": cube(0.0)});
    let tree = serde_json::json!({"children": {"head": head, "body": cube(0.0)}});
    let mut kind = (*cow.kind).clone();
    kind.id = "minecraft:villager".into();
    kind.species = Species::Villager;
    kind.anim = super::super::Anim::Villager;
    kind.model = std::sync::Arc::new(Part::parse("root", &tree));
    let villager = Mob::new(
        3,
        std::sync::Arc::new(kind),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    let mut hidden = mod_api::HiddenParts::default();
    hidden.hide_named("hat_rim").unwrap();
    hidden.hide_named("nose").unwrap();
    assert_eq!(
        cpu(&villager, hidden),
        cpu(&villager, Default::default()) - 8
    );
    assert_eq!(
        gpu(&villager, hidden),
        gpu(&villager, Default::default()) - 8
    );
    let armour = [(&villager.kind.model, [0.0, 0.0, 1.0, 1.0], 0xf0f0, 0, false)];
    for gpu_path in [false, true] {
        let draw_armoured =
            |hidden, extra: &[(&std::sync::Arc<Part>, [f32; 4], u32, u32, bool)]| {
                let mut out = Vec::new();
                let mut models = super::super::skin::SkinModels::default();
                let mut frame = crate::gfx::entity_skin::SkinFrame::default();
                let mut skin = super::super::skin::Skin::new(&mut models, &mut frame);
                render_visible(
                    &villager,
                    0.5,
                    glam::Mat4::IDENTITY,
                    &atlas,
                    0xf0f0,
                    &data,
                    &Default::default(),
                    extra,
                    Some(body_color(&villager, 0.5)),
                    hidden,
                    None,
                    &mut out,
                    gpu_path.then_some(&mut skin),
                );
                out.len() as u32 + frame.jobs.iter().map(|job| job.count).sum::<u32>()
            };
        let bare = draw_armoured(Default::default(), &[]);
        let armoured = draw_armoured(Default::default(), &armour);
        assert!(armoured > bare);
        assert_eq!(
            draw_armoured(hidden, &armour),
            armoured - 8,
            "armour retains every part on CPU and GPU"
        );
    }
    let mut parent = mod_api::HiddenParts::default();
    parent.hide_named("hat").unwrap();
    assert_eq!(
        cpu(&villager, parent),
        cpu(&villager, Default::default()) - 8
    );
    assert_eq!(
        gpu(&villager, parent),
        gpu(&villager, Default::default()) - 8
    );
    // VillagerProfessionLayer draws the type, profession and level on `getParentModel()`:
    // a part hidden on the body leaves them too.
    let mut kind = (*villager.kind).clone();
    kind.layers
        .insert("villager#main".into(), kind.model.clone());
    let mut layered = Mob::new(
        4,
        std::sync::Arc::new(kind),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    let table = super::super::villager::ResolvedProfessions::vanilla();
    super::villager_client::install(&table, &Default::default());
    layered.extra.profession = super::super::villager::ProfessionState::Vanilla(5);
    assert_eq!(
        layers(&layered, 0.0, &Default::default()).len(),
        3,
        "type, profession and level"
    );
    let mut nose = mod_api::HiddenParts::default();
    nose.hide_named("nose").unwrap();
    assert_eq!(
        cpu(&layered, nose),
        cpu(&layered, Default::default()) - 16,
        "the nose leaves the body and every layer on it"
    );
    assert_eq!(gpu(&layered, nose), gpu(&layered, Default::default()) - 16,);
    // A full profession hat makes the type overlay use the no-hat poses.
    // Its head (including nose) is absent even before the mod hides the nose;
    // the body, profession and level each lose one four-vertex polygon.
    use horizon_assets::resource_source::{Resource, ResourceSource};
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([
        (
            "assets/minecraft/textures/entity/villager/profession/farmer.png".into(),
            Resource::bytes(vec![]),
        ),
        (
            "assets/minecraft/textures/entity/villager/profession/farmer.png.mcmeta".into(),
            Resource::bytes(br#"{"villager":{"hat":"full"}}"#.to_vec()),
        ),
    ]));
    super::villager_client::install(
        &table,
        &super::super::villager_hats::VillagerHats::load(&source),
    );
    assert!(!super::villager_client::type_hat_shown(
        &layered.extra.profession,
        false,
        layered.extra.variant
    ));
    assert_eq!(cpu(&layered, nose), cpu(&layered, Default::default()) - 12);
    assert_eq!(gpu(&layered, nose), gpu(&layered, Default::default()) - 12);
    super::villager_client::install(&table, &Default::default());
}

#[test]
fn a_player_s_hidden_cape_leaves_the_body_as_it_is() {
    let (mob, data) = humanoid_zombie();
    let atlas = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);
    let draw = |mob: &Mob, hidden| {
        let mut out = Vec::new();
        render_with_hidden(
            mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            &Default::default(),
            &[],
            hidden,
            None,
            &mut out,
        );
        out.len()
    };
    let mut cape = mod_api::HiddenParts::default();
    cape.hide_named(CAPE_PART).unwrap();
    // A model with no cape layer has no part of that name: refused, as any unknown name.
    assert_eq!(draw(&mob, cape), 0);
    assert!(!hides_cape(&mob, &cape));
    // With the cape layer (a player's), the body draws every part and the cape is left out.
    let mut kind = (*mob.kind).clone();
    let layer = serde_json::json!({ "children": { "body": { "children": { "cape": {} } } } });
    kind.layers.insert(
        "player#cape".into(),
        std::sync::Arc::new(Part::parse("root", &layer)),
    );
    let mut player = Mob::new(
        1,
        std::sync::Arc::new(kind),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    player.age = mob.age;
    let whole = draw(&player, Default::default());
    assert!(whole > 0);
    assert_eq!(draw(&player, cape), whole);
    assert!(hides_cape(&player, &cape));
    assert!(!hides_cape(&player, &Default::default()));
}

/// `setupRotations` translates `(boundingBoxHeight + 0.1F) / scale`
/// inside the already-scaled pose stack, so the flipped model's origin
/// lands at `scale * (lift - 1.501)` after the `-1.501` model pivot and
/// the 180-degree turn: the scaled box height plus 0.1, less the scaled
/// pivot. At scale 1 that is the familiar `height + 0.1 - 1.501`.
#[test]
fn a_scaled_upside_down_mob_flips_by_its_scaled_height() {
    use horizon_core::geometry::Vec3;
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:cow".into();
    kind.species = Species::Cow;
    (kind.width, kind.height, kind.eye_height) = (0.9, 1.4, 1.3);
    let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
    m.custom_name = Some("Dinnerbone".into());
    // (scale, expected origin height): 1.4 * scale + 0.1 - 1.501 * scale.
    for (scale, want) in [
        (1.0_f32, 1.4 + 0.1 - 1.501),
        (2.0, 2.8 + 0.1 - 3.002),
        (0.5, 0.7 + 0.1 - 0.7505),
    ] {
        m.extra.model_scale = scale;
        let origin =
            base_transform_at(&m, 0.5, glam::Mat4::IDENTITY).transform_point3(glam::Vec3::ZERO);
        assert!(
            (origin.y - want).abs() < 1.0e-4,
            "scale {scale}: flipped origin at {}, want {want}",
            origin.y
        );
    }
}

/// A player or mannequin lies down by `Pose.SLEEPING` alone: along its body
/// yaw with no bed (`ints[1]` 0, or 5 for a sleeping position that is no
/// bed), along the bed when there is one, and never by the bed without the
/// pose. The points are what the pinned client's own
/// `AvatarRenderer.submit` gives for the model's feet (0, 1.501, 0), the
/// point one above them and the one at their side, with the eyes at 1.62.
#[test]
fn an_avatar_lies_down_by_its_pose_as_vanilla_submits_it() {
    use crate::pose::Pose::{Sleeping, Standing};
    use horizon_core::geometry::Vec3;
    const ALIVE: (i32, bool) = (0, false);
    const DYING: (i32, bool) = (10, false);
    const SPINNING: (i32, bool) = (0, true);
    #[rustfmt::skip]
    let cases = [
        (Standing, 0, 30.0, ALIVE, [[0.0, 0.0, 0.0], [0.0, 0.9375, 0.0], [0.8119, 0.0, 0.4688]]),
        (Standing, 1, 30.0, ALIVE, [[0.0, 0.0, 0.0], [0.0, 0.9375, 0.0], [0.8119, 0.0, 0.4688]]),
        (Standing, 1, 30.0, DYING, [[0.0, 0.0, 0.0], [0.8008, 0.1548, 0.4623], [0.1340, -0.9246, 0.0774]]),
        (Sleeping, 0, 0.0, ALIVE, [[0.0, 0.0, 0.0], [-0.9375, 0.0, 0.0], [0.0, 0.0, -0.9375]]),
        (Sleeping, 0, 30.0, ALIVE, [[0.0, 0.0, 0.0], [-0.8119, 0.0, 0.4688], [-0.4688, 0.0, -0.8119]]),
        (Sleeping, 5, 200.0, ALIVE, [[0.0, 0.0, 0.0], [0.8810, 0.0, -0.3206], [0.3206, 0.0, 0.8810]]),
        (Sleeping, 1, 30.0, ALIVE, [[0.0, 0.0, 1.52], [0.0, 0.0, 0.5825], [0.9375, 0.0, 1.52]]),
        (Sleeping, 2, 30.0, ALIVE, [[0.0, 0.0, -1.52], [0.0, 0.0, -0.5825], [-0.9375, 0.0, -1.52]]),
        (Sleeping, 3, 30.0, ALIVE, [[1.52, 0.0, 0.0], [0.5825, 0.0, 0.0], [1.52, 0.0, -0.9375]]),
        (Sleeping, 4, 30.0, ALIVE, [[-1.52, 0.0, 0.0], [-0.5825, 0.0, 0.0], [-1.52, 0.0, 0.9375]]),
        (Sleeping, 0, 30.0, DYING, [[0.0, 0.0, 0.0], [-0.9246, 0.1548, 0.0], [-0.1548, -0.9246, 0.0]]),
        (Sleeping, 1, 30.0, DYING, [[0.0, 0.0, 1.52], [-0.9246, 0.1548, 1.52], [-0.1548, -0.9246, 1.52]]),
        (Sleeping, 0, 30.0, SPINNING, [[0.0, 0.0, 0.0], [0.0, 0.0, -0.9375], [0.2426, -0.9056, 0.0]]),
    ];
    for id in ["minecraft:player", "minecraft:mannequin"] {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.id = id.into();
        kind.eye_height = 1.62;
        let kind = std::sync::Arc::new(kind);
        for (pose, bed, body, (death_time, spin), want) in cases {
            let mut m = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
            (m.body_yaw, m.previous_body_yaw) = (body, body);
            m.extra.avatar_pose = pose;
            m.extra.ints[1] = bed;
            m.death_time = death_time;
            m.extra.auto_spin_attack = spin;
            m.age = 10;
            let drawn = base_transform_at(&m, 1.0, glam::Mat4::IDENTITY);
            for (point, want) in [[0.0, 1.501, 0.0], [0.0, 0.501, 0.0], [1.0, 1.501, 0.0]]
                .into_iter()
                .zip(want)
            {
                let got = drawn.transform_point3(point.into());
                assert!(
                    got.abs_diff_eq(want.into(), 2.0e-4),
                    "{id} {pose:?}, bed {bed}, body {body}, death {death_time}, spin {spin}: \
                     {point:?} at {got}, not {want:?}"
                );
            }
        }
    }
}

/// `setupRotations` checks `Pose.SLEEPING` ahead of `isUpsideDown`, so a
/// sleeping mob named Dinnerbone keeps its bed pose: it draws exactly as
/// the same sleeper unnamed, while an awake namesake still flips.
#[test]
fn a_sleeping_upside_down_mob_is_not_flipped() {
    use horizon_core::geometry::Vec3;
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:villager".into();
    kind.species = Species::Villager;
    (kind.width, kind.height, kind.eye_height) = (0.6, 1.95, 1.62);
    let mut m = Mob::new(1, std::sync::Arc::new(kind), Vec3::ZERO, 0.0);
    let same = |a: &glam::Mat4, b: &glam::Mat4| {
        a.to_cols_array()
            .iter()
            .zip(b.to_cols_array())
            .all(|(x, y)| (x - y).abs() < 1.0e-4)
    };
    let awake_unnamed = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
    m.custom_name = Some("Grumm".into());
    let awake_named = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
    assert!(!same(&awake_named, &awake_unnamed), "an awake Grumm flips");
    m.extra.ints[1] = 1;
    let sleeping_named = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
    m.custom_name = None;
    let sleeping_unnamed = base_transform_at(&m, 0.5, glam::Mat4::IDENTITY);
    assert!(
        same(&sleeping_named, &sleeping_unnamed),
        "a sleeping Grumm keeps its bed orientation"
    );
    assert!(
        !same(&sleeping_named, &awake_unnamed),
        "the sleeper is laid down, not standing"
    );
}

/// Armour covers the 3D skin layers' extruded outer layer as it covers the
/// flat one in vanilla (#30811): a part a worn piece is drawn over leaves the
/// extruded body but is drawn flat instead, from the flat model, so the
/// armour's depth and cutouts decide whether it shows. Boots alone already
/// draw both pants parts flat. The flat body (no `skin_3d`) keeps every
/// part under the same armour.
#[test]
fn armour_draws_the_covered_outer_layer_flat_instead_of_extruded() {
    let (zombie, data) = humanoid_zombie();
    let atlas = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);
    let cube = |x: f32| serde_json::json!({ "pose": [x, 0.0, 0.0], "polygons": [[[x, 0.0, 0.0, 0.0, 0.0], [x + 1.0, 0.0, 0.0, 1.0, 0.0], [x + 1.0, 1.0, 0.0, 1.0, 1.0], [x, 1.0, 0.0, 0.0, 1.0]]] });
    // An outer part with two faces, standing in for the extruded slabs: more
    // geometry than the one flat face it falls back to.
    let cube2 = |x: f32| {
        let mut part = cube(x);
        let face = part["polygons"][0].clone();
        part["polygons"].as_array_mut().unwrap().push(face);
        part
    };
    let with_child = |x: f32, child: &str, child_part: serde_json::Value| {
        let mut part = cube(x);
        part["children"] = serde_json::json!({ child: child_part });
        part
    };
    // A flat outer part: its face's vertices at a marker offset. The marker
    // lives in the vertices, not the pose: the flat draw reuses the extruded
    // body's poses (`flat_fallback_poses` copies them, keyed by part name),
    // exactly as in real data, where the flat model and its extrusion share
    // every part's pose and differ only in polygons (`skin_layers::extrude`
    // replaces polygons and keeps poses). A marker carried by the flat
    // part's own pose would be overwritten by the extruded part's pose, so
    // the drawn vertices land at the marker plus the parent's pose and the
    // shared outer part's pose (the sleeves' and pants' poses repeat their
    // parent's -5..5 / -2..2, the hat's and jacket's are 0), clear of every
    // base and extruded vertex.
    let flat_cube = |x: f32| serde_json::json!({ "pose": [0.0, 0.0, 0.0], "polygons": [[[x, 0.0, 0.0, 0.0, 0.0], [x + 1.0, 0.0, 0.0, 1.0, 0.0], [x + 1.0, 1.0, 0.0, 1.0, 1.0], [x, 1.0, 0.0, 0.0, 1.0]]] });
    // Every base part carrying its outer part. The flat model's outer parts
    // sit at marker offsets (100..600, clear of every base and extruded
    // part at -5..5), so a vertex drawn flat is told from an extruded one
    // by its position; the extruded model's outer parts carry two faces
    // each where the flat ones carry one.
    let model = serde_json::json!({ "children": {
        "head": with_child(0.0, "hat", flat_cube(100.0)), "body": with_child(0.0, "jacket", flat_cube(200.0)),
        "right_arm": with_child(-5.0, "right_sleeve", flat_cube(300.0)), "left_arm": with_child(5.0, "left_sleeve", flat_cube(400.0)),
        "right_leg": with_child(-2.0, "right_pants", flat_cube(500.0)), "left_leg": with_child(2.0, "left_pants", flat_cube(600.0)),
    }});
    let extruded = serde_json::json!({ "children": {
        "head": with_child(0.0, "hat", cube2(0.0)), "body": with_child(0.0, "jacket", cube2(0.0)),
        "right_arm": with_child(-5.0, "right_sleeve", cube2(-5.0)), "left_arm": with_child(5.0, "left_sleeve", cube2(5.0)),
        "right_leg": with_child(-2.0, "right_pants", cube2(-2.0)), "left_leg": with_child(2.0, "left_pants", cube2(2.0)),
    }});
    // The mob's own model is the flat one the extrusion was built from; its
    // `skin_3d` is the extruded body.
    let mut kind = (*zombie.kind).clone();
    kind.model = std::sync::Arc::new(Part::parse("root", &model));
    let mut mob = Mob::new(
        1,
        std::sync::Arc::new(kind),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    mob.age = zombie.age;
    mob.skin_3d = Some(std::sync::Arc::new(Part::parse("root", &extruded)));
    // A worn piece per slot (`equipment::ARMOR`'s order); the kind has no
    // armour models, so the armour itself draws nothing here and only the
    // body's change is measured. Each piece carries one non-dyeable layer:
    // a piece covers only through a base layer that would be drawn, and a
    // non-dyeable layer is never tinted away (`armor_tint(None, _)` is
    // white), so it always survives.
    let one_layer: &[(String, Option<u32>)] = &[("texture".to_string(), None)];
    // A fn, not a closure: the returned `WornArmor` borrows `layers`, and a
    // closure cannot name that lifetime tie.
    fn worn_with<'a>(layers: &'a [(String, Option<u32>)], slots: [bool; 4]) -> WornArmor<'a> {
        WornArmor {
            armor: std::array::from_fn(|i| slots[i].then_some(WornPiece { layers, trim: None })),
            body: None,
        }
    }
    let worn = |slots: [bool; 4]| worn_with(one_layer, slots);
    let draw_out = |mob: &Mob, worn: &WornArmor| {
        let mut out = Vec::new();
        render_with_hidden(
            mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            worn,
            &[],
            Default::default(),
            None,
            &mut out,
        );
        out
    };
    let draw = |mob: &Mob, worn: &WornArmor| draw_out(mob, worn).len();
    // The vertices a draw gave the flat outer parts in the marker window
    // `lo..=hi` (model units, either way round): flat geometry is the only
    // geometry out there.
    let flat_in = |mob: &Mob, worn: &WornArmor, lo: f32, hi: f32| {
        draw_out(mob, worn)
            .iter()
            .filter(|v| {
                let x = (v.pos[0] * 16.0).abs();
                (lo..=hi).contains(&x)
            })
            .count()
    };
    let flat_anywhere = |mob: &Mob, worn: &WornArmor| flat_in(mob, worn, 50.0, 700.0);
    // Which outer parts the mods' post hooks are told are visible: a
    // covered part is drawn (flat), so it still reports visible, exactly
    // like an uncovered one.
    let shown = |mob: &Mob, worn: &WornArmor| {
        let (mut out, mut parts) = (Vec::new(), None);
        render_with_hidden(
            mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            worn,
            &[],
            Default::default(),
            Some(&mut parts),
            &mut out,
        );
        let parts = parts.expect("a humanoid");
        use mod_api::HumanoidPart as P;
        [
            P::Hat,
            P::Jacket,
            P::LeftSleeve,
            P::RightSleeve,
            P::LeftPants,
            P::RightPants,
        ]
        .map(|part| parts.get(part).is_some_and(|p| p.visible))
    };
    let all_shown = [true; 6];
    assert_eq!(shown(&mob, &worn([false; 4])), all_shown);
    assert_eq!(
        shown(&mob, &worn([true, false, false, false])),
        all_shown,
        "the helmet's hat is drawn flat, so the snapshot still shows it"
    );
    assert_eq!(
        shown(&mob, &worn([true; 4])),
        all_shown,
        "a full set draws every outer part flat, so all stay shown"
    );
    // A piece whose only layer is dyeable with no fallback colour, on an
    // undyed stack (this mob wears no stack in the slot, so there is no dye
    // colour either), is skipped at draw time: it covers nothing.
    let dyeable_no_colour: &[(String, Option<u32>)] = &[("texture".to_string(), Some(0))];
    assert_eq!(
        shown(
            &mob,
            &worn_with(dyeable_no_colour, [true, false, false, false])
        ),
        all_shown,
        "a dyeable helmet layer with no colour when undyed covers nothing"
    );
    // A spectator draws no armour at all, so a worn helmet covers nothing
    // and the hat stays extruded.
    let mut spectator_kind = (*mob.kind).clone();
    spectator_kind.id = "minecraft:player".into();
    let mut spectator = Mob::new(
        1,
        std::sync::Arc::new(spectator_kind),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    spectator.age = mob.age;
    spectator.skin_3d = mob.skin_3d.clone();
    spectator.extra.spectator = true;
    // Compare the drawn geometry, not the hooks' visible parts: a covered
    // part is drawn flat, so it reports visible either way, and only the
    // vertices show whether the `layers_shown` check kept the spectator's
    // hat extruded.
    assert_eq!(
        draw(&spectator, &worn([true, false, false, false])),
        draw(&spectator, &worn([false; 4])),
        "a spectator's helmet covers nothing, so its hat stays extruded"
    );
    assert_eq!(
        flat_in(&spectator, &worn([true, false, false, false]), 90.0, 110.0),
        0,
        "no flat hat is drawn under a spectator's helmet"
    );
    assert_eq!(
        flat_anywhere(&spectator, &worn([true, false, false, false])),
        0,
        "a spectator draws nothing flat under its armour"
    );
    let face = 4;
    // Six base parts at one face, six outer parts extruded at two faces.
    let whole = draw(&mob, &worn([false; 4]));
    assert_eq!(
        whole,
        18 * face,
        "six base parts and six extruded outer parts"
    );
    assert_eq!(
        flat_anywhere(&mob, &worn([false; 4])),
        0,
        "nothing is flat without armour"
    );
    assert_eq!(
        draw(
            &mob,
            &worn_with(dyeable_no_colour, [true, false, false, false])
        ),
        whole,
        "the undyed dyeable helmet leaves the whole outer layer extruded"
    );
    assert_eq!(
        flat_anywhere(
            &mob,
            &worn_with(dyeable_no_colour, [true, false, false, false])
        ),
        0,
        "the undyed dyeable helmet draws nothing flat"
    );
    // A covered part swaps its two extruded faces for its one flat face.
    assert_eq!(
        draw(&mob, &worn([true, false, false, false])),
        whole - face,
        "the helmet draws the hat flat"
    );
    assert_eq!(
        flat_in(&mob, &worn([true, false, false, false]), 90.0, 110.0),
        face,
        "the flat face under the helmet is the hat's"
    );
    assert_eq!(
        flat_anywhere(&mob, &worn([true, false, false, false])),
        face,
        "the helmet draws only the hat flat"
    );
    assert_eq!(
        draw(&mob, &worn([false, true, false, false])),
        whole - 3 * face,
        "the chestplate draws the jacket and both sleeves flat"
    );
    assert_eq!(
        flat_anywhere(&mob, &worn([false, true, false, false])),
        3 * face,
        "the chestplate's flat parts are the jacket and both sleeves"
    );
    assert_eq!(
        draw(&mob, &worn([false, false, true, false])),
        whole - 2 * face,
        "the leggings draw both pants flat"
    );
    // Boots only: the extruded trousers poke past the boots, so both pants
    // parts draw flat and everything else stays extruded.
    assert_eq!(
        draw(&mob, &worn([false, false, false, true])),
        whole - 2 * face,
        "boots alone draw both pants flat"
    );
    assert_eq!(
        flat_in(&mob, &worn([false, false, false, true]), 490.0, 510.0)
            + flat_in(&mob, &worn([false, false, false, true]), 595.0, 615.0),
        2 * face,
        "the flat faces under the boots are both pants parts'"
    );
    assert_eq!(
        flat_anywhere(&mob, &worn([false, false, false, true])),
        2 * face,
        "boots draw only the pants flat"
    );
    assert_eq!(
        draw(&mob, &worn([true; 4])),
        whole - 6 * face,
        "a full set draws the whole outer layer flat over the base parts"
    );
    assert_eq!(
        flat_anywhere(&mob, &worn([true; 4])),
        6 * face,
        "a full set's flat draw is the whole outer layer, pants listed once"
    );

    // The flat body under the same armour: the layer sits under the armour
    // on its own, so nothing is swapped out.
    let mut flat = Mob::new(
        1,
        std::sync::Arc::new((*mob.kind).clone()),
        horizon_core::geometry::Vec3::ZERO,
        0.0,
    );
    flat.age = mob.age;
    assert_eq!(
        draw(&flat, &worn([false; 4])),
        12 * face,
        "the flat body's own draw"
    );
    assert_eq!(draw(&flat, &worn([true; 4])), 12 * face);
}

#[test]
fn living_model_posed_edits_and_resets_parts_refuses_bad_edits_and_skips_when_unlistened() {
    use std::sync::{Arc, Mutex};

    let (mut mob, data) = humanoid_zombie();
    // Give the zombie head rotation and an active swing so post-animation poses differ from bind.
    mob.head_yaw = 35.0;
    mob.previous_head_yaw = 35.0;
    mob.head_pitch = -20.0;
    mob.previous_head_pitch = -20.0;
    mob.swing();
    let atlas = |_: &str| Some([0.0, 0.0, 1.0, 1.0]);
    let ctx =
        crate::test_resources::loop_context(horizon_world::native_load_context::LoopSide::Client);

    let draw_cpu = |mob: &Mob, worn: &WornArmor<'_>| {
        let (mut out, mut parts) = (Vec::new(), None);
        render_with_hidden(
            mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            worn,
            &[],
            Default::default(),
            Some(&mut parts),
            &mut out,
        );
        (
            out.iter().map(|v| format!("{v:?}")).collect::<Vec<_>>(),
            parts.expect("humanoid zombie"),
        )
    };

    // Baseline without any listener or scope.
    let (baseline_verts, baseline_parts) = draw_cpu(&mob, &Default::default());
    assert!(
        baseline_parts
            .get(mod_api::HumanoidPart::RightArm)
            .unwrap()
            .pose
            .x_rot
            != 0.0,
        "zombie arms should be animated before the late hook"
    );

    // With no listener registered, entering the scope leaves the draw completely unchanged.
    mod_platform::testing::with_mods(Vec::new().into(), || {
        let _scope = ModelPosedScope::enter(ctx.clone(), None);
        let (verts, parts) = draw_cpu(&mob, &Default::default());
        assert_eq!(verts, baseline_verts);
        assert_eq!(parts, baseline_parts);
    });

    #[derive(Default)]
    struct Seen {
        layers: Vec<String>,
        entity_ids: Vec<u32>,
        saw_animated_arm_x_rot: Option<f32>,
        nan_refused: bool,
        unknown_refused: bool,
        oob_refused: bool,
    }

    struct PoseEditor {
        seen: Arc<Mutex<Seen>>,
        head_override: mod_api::PartPose,
    }

    impl mod_api::Hooks for PoseEditor {
        fn subscribed(&self) -> &'static [Option<mod_api::HookId>] {
            &[Some(mod_api::HookId::LivingModelPosed)]
        }
        fn living_model_posed(
            &self,
            _context: &dyn mod_api::LoopContext,
            event: &mut mod_api::LivingModelPosedEvent<'_>,
        ) {
            let mut seen = self.seen.lock().unwrap();
            seen.layers.push(event.layer.to_owned());
            seen.entity_ids.push(event.entity.id);
            if event.layer == "minecraft:zombie#main" {
                seen.saw_animated_arm_x_rot =
                    event.model.pose_by_name("right_arm").map(|pose| pose.x_rot);
                assert!(event.model.set_pose_by_name("head", self.head_override));
                assert!(event.model.reset_pose_by_name("right_arm"));
                seen.nan_refused = !event
                    .model
                    .set_pose_by_name("right_arm", mod_api::PartPose::rotation(f32::NAN, 0.0, 0.0));
                seen.unknown_refused = !event
                    .model
                    .set_pose_by_name("no_such_part", mod_api::PartPose::ZERO);
                seen.oob_refused = !event.model.set_pose(999, mod_api::PartPose::ZERO);
            }
        }
    }

    let seen = Arc::new(Mutex::new(Seen::default()));
    let head_override = mod_api::PartPose::offset_and_rotation(0.0, 2.0, 0.0, 0.75, -0.5, 0.25);
    let mods = vec![mod_api::ModEntry::new(
        "pose_editor",
        Box::new(PoseEditor {
            seen: seen.clone(),
            head_override,
        }),
    )];

    mod_platform::testing::with_mods(mods.into(), || {
        let _scope = ModelPosedScope::enter(ctx.clone(), None);
        let (edited_verts, edited_parts) = draw_cpu(&mob, &Default::default());
        assert_ne!(
            edited_verts, baseline_verts,
            "final pose edit must change the drawn CPU vertices"
        );
        assert_eq!(
            edited_parts.get(mod_api::HumanoidPart::Head).unwrap().pose,
            head_override
        );
        let arm_bind = mod_api::PartPose::from_array(
            mob.kind
                .model
                .children
                .iter()
                .find(|part| part.name == "right_arm")
                .unwrap()
                .pose,
        );
        assert_eq!(
            edited_parts
                .get(mod_api::HumanoidPart::RightArm)
                .unwrap()
                .pose,
            arm_bind,
            "reset_pose restores the bind pose and a refused NaN write does not overwrite it"
        );

        let base = base_transform(&mob, 0.5, glam::DVec3::ZERO);
        let expected_head = base
            * glam::Mat4::from_translation(glam::Vec3::Y * (2.0 / 16.0))
            * glam::Mat4::from_rotation_z(0.25)
            * glam::Mat4::from_rotation_y(-0.5)
            * glam::Mat4::from_rotation_x(0.75);
        let expected_arm = base * glam::Mat4::from_translation(glam::Vec3::X * (-5.0 / 16.0));
        let arm = part_transform(&mob, 0.5, glam::DVec3::ZERO, &data, "right_arm").unwrap();
        assert!(arm.abs_diff_eq(expected_arm, 1e-5));
        assert_eq!(
            seen.lock().unwrap().layers.len(),
            1,
            "attachments reuse the body edit"
        );

        // GPU skinning path receives the exact same final pose edits.
        let mut models = super::super::skin::SkinModels::default();
        let mut frame = crate::gfx::entity_skin::SkinFrame::default();
        let mut skin = super::super::skin::Skin::new(&mut models, &mut frame);
        let mut skinned_parts = None;
        render_skinned(
            &mob,
            0.5,
            glam::DVec3::ZERO,
            &atlas,
            0xf0f0,
            &data,
            &Default::default(),
            &[],
            Default::default(),
            Some(&mut skinned_parts),
            &mut Vec::new(),
            &mut skin,
        );
        assert_eq!(skinned_parts, Some(edited_parts));
        assert!(!frame.jobs.is_empty(), "the body must reach GPU submission");
        // SkinFrame records parts in model preorder, including the root and head's hat.
        fn count(part: &Part) -> usize {
            1 + part.children.iter().map(count).sum::<usize>()
        }
        let submitted = |name| {
            let index = 1 + mob
                .kind
                .model
                .children
                .iter()
                .take_while(|part| part.name != name)
                .map(count)
                .sum::<usize>();
            frame.parts[frame.jobs[0].part as usize + index].transform()
        };
        assert!(submitted("head").abs_diff_eq(expected_head, 1e-5));
        assert!(submitted("right_arm").abs_diff_eq(expected_arm, 1e-5));
    });

    let seen = seen.lock().unwrap();
    assert!(seen.layers.iter().all(|l| l == "minecraft:zombie#main"));
    assert!(seen.entity_ids.iter().all(|&id| id == mob.id));
    assert_eq!(
        seen.saw_animated_arm_x_rot,
        Some(
            baseline_parts
                .get(mod_api::HumanoidPart::RightArm)
                .unwrap()
                .pose
                .x_rot
        ),
        "listener sees the pose after base, swing, and species animation"
    );
    assert!(seen.nan_refused && seen.unknown_refused && seen.oob_refused);
}
