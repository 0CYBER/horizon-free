use super::*;
use horizon_client::{hud::HudBatch, mobs::Mob, pose::Pose};

#[test]
fn a_detached_first_person_camera_shows_the_player_body() {
    assert!(!body_visible_in_view(false, false));
    assert!(body_visible_in_view(true, false));
    assert!(body_visible_in_view(false, true));
}
#[test]
fn a_spectators_own_model_stays_out_of_a_shader_packs_shadow_pass() {
    // First person, a shader pack whose shadow pass draws the player: a spectator's head
    // isn't in Iris's map (#8464); the other game modes keep the model, as before.
    assert!(!shadow_pass_takes_own_model(true, true, true));
    assert!(shadow_pass_takes_own_model(true, true, false));
    // A native pack's shadow keeps the first-person model, a spectator's too.
    assert!(shadow_pass_takes_own_model(true, false, true));
    // No shadow pass that draws the player: nothing to take.
    assert!(!shadow_pass_takes_own_model(false, true, false));
}
#[test]
fn the_player_model_rises_with_the_camera_at_levitation_255() {
    // LivingEntity.travel at Levitation 255: 0.05 * 255 blocks a tick.
    let from = Vec3::new(0.5, 80.0, 0.5);
    let to = Vec3::new(0.5, 92.75, 0.5);
    // The camera lerps from the old position: so does the body.
    assert_eq!(
        player_model_positions(from, to, false, false),
        (from, to),
        "the body jumps instead of rising (#3616)"
    );
    // Any distance, crouching on both ends.
    let far = Vec3::new(40.5, 80.0, 0.5);
    assert_eq!(
        player_model_positions(from, far, true, true),
        (Vec3::new(0.5, 79.875, 0.5), Vec3::new(40.5, 79.875, 0.5)),
    );
    // A teleport resets the old position to the new one: no sweep.
    assert_eq!(player_model_positions(to, to, false, false), (to, to));
}
#[test]
fn flying_straight_up_does_not_walk_the_player_model() {
    let from = Vec3::new(0.5, 80.0, 0.5);
    // Creative flight straight up (#3302) and straight down.
    assert_eq!(player_walk_distance(from, Vec3::new(0.5, 80.375, 0.5)), 0.0);
    assert_eq!(player_walk_distance(from, Vec3::new(0.5, 78.5, 0.5)), 0.0);
    // Moving sideways while rising walks only the horizontal part.
    let d = player_walk_distance(from, Vec3::new(0.8, 81.0, 0.9));
    assert!((d - 0.5).abs() < 1e-6, "{d}");
}
/// #3844: `getXRot(partialTick)` after `Entity.turn`, as the model's
/// renderer lerps it, with turns before and after the tick.
#[test]
fn own_head_pitch_follows_the_mouse_between_ticks() {
    // (pitch, the model's previous head pitch, its head pitch), as
    // `turn_player` and `tick_player_model` move them.
    let turn = |(pitch, previous, _): (f32, f32, f32), degrees: f32| {
        let r = turn_rotation(0.0, pitch, Some(previous), 0.0, f64::from(degrees / 0.15));
        (r.x_rot, r.x_rot_o, r.x_rot)
    };
    let tick = |(pitch, _, head): (f32, f32, f32)| (pitch, head, pitch);
    let x_rot =
        |(_, previous, head): (f32, f32, f32), alpha: f32| previous + (head - previous) * alpha;
    let at = |state, pitch: f32| {
        for alpha in [0.0, 0.5, 1.0] {
            let x = x_rot(state, alpha);
            assert!((x - pitch).abs() < 1e-3, "partial tick {alpha}: {x}");
        }
    };
    // The arrow keys turn before the frame's ticks: the tick then copies
    // ends that are already in step.
    let still = (10.0, 10.0, 10.0);
    let state = tick(turn(still, 30.0));
    at(state, 40.0);
    // The mouse turns after the tick: the head is there at once.
    let state = turn(state, -30.0);
    at(state, 10.0);
    // The tick laid the head down from 30 to 0: the turn moves both
    // ends, and the tick's change still eases in.
    let state = turn((0.0, 30.0, 0.0), 10.0);
    assert!((x_rot(state, 0.5) - 25.0).abs() < 1e-3, "{state:?}");
    // xRotO is clamped as xRot is.
    let r = turn_rotation(0.0, 60.0, Some(80.0), 0.0, 200.0);
    assert_eq!((r.x_rot_o, r.x_rot), (90.0, 90.0));
    // Without a model the old pitch is the pitch.
    let r = turn_rotation(0.0, 10.0, None, 0.0, 100.0);
    assert_eq!(r.x_rot_o, r.x_rot);
}
/// #10276: the lead held in first person eases from `yRotO`/`xRotO`, which
/// `Entity.turn` moves with the view: a mouse turn leaves no gap for the
/// hand to lag by, while a boat's turn (not a `turn`) still eases in.
#[test]
fn the_held_leads_old_look_turns_with_the_mouse() {
    // A tick's snapshot, then a 30 degree mouse turn right and 15 down.
    let (yaw, pitch) = (40.0_f32, 10.0_f32);
    let old = (yaw, pitch);
    let r = turn_rotation(yaw, pitch, None, 200.0, 100.0);
    let old = rope_old_after_turn(old, yaw, pitch, 200.0, 100.0);
    assert_eq!(old, (r.y_rot, r.x_rot), "the old look moved by the turn");
    // The boat turned the view by 5 after the snapshot: that part eases.
    let old = rope_old_after_turn((yaw, pitch), yaw + 5.0, pitch, 200.0, 0.0);
    assert!((old.0 - (yaw + 30.0)).abs() < 1e-4, "{old:?}");
    // xRotO is clamped as xRot is.
    let old = rope_old_after_turn((0.0, 85.0), 0.0, 85.0, 0.0, 100.0);
    assert_eq!(old.1, 90.0);
}
#[test]
fn preview_keeps_crossing_faces_depth_and_clips_without_dropping_faces() {
    use horizon_client::{hud::Blend, mesher::Vertex};
    let face = |z: [f32; 4]| {
        [[-2.0, -1.0], [-2.0, 1.0], [2.0, 1.0], [2.0, -1.0]]
            .into_iter()
            .zip(z)
            .map(|([x, y], z)| Vertex {
                pos: [x, y, z],
                uv: [0.0; 2],
                layer: 0,
                color: u32::MAX,
                light: 0,
                normal: [0; 4],

                glint_uv: [0.0, 0.0],
            })
    };
    // A shield and arm can intersect: neither average depth orders both ends.
    let verts = face([1.0, 1.0, -1.0, -1.0]).chain(face([0.0; 4])).collect();
    let quads = player_preview_quads(verts, glam::Mat4::IDENTITY, None, &Default::default());
    assert_eq!(quads.len(), 2);
    let mut batch = HudBatch::scratch([320, 240]);
    for (_, p, uv, color, _) in quads {
        batch.quad_3d(p, uv, color);
    }
    // Its centre is outside this scissor; the visible part must still be drawn.
    batch.depth_since(0, [1.0, 0.0, 2.0, 1.0]);
    assert_eq!(batch.vertices.len(), 12);
    let shield = &batch.vertices[..6];
    let arm = &batch.vertices[6..];
    assert!(shield[0].depth < arm[0].depth);
    assert!(shield[2].depth > arm[2].depth);
    assert_eq!(batch.runs(), vec![(0..12, Blend::Depth([1, 0, 1, 1]))]);
}

#[test]
fn no_cull_faces_stay_in_the_preview_when_they_look_away() {
    use horizon_client_render::render_geometry::Vertex;
    // The wings' `armorCutoutNoCull`: a face turned from the viewer is
    // dropped by the preview's culling unless its vertices are no-cull.
    let face = |z: f32| {
        [[-1.0, -1.0], [-1.0, 1.0], [1.0, 1.0], [1.0, -1.0]].map(|[x, y]| Vertex {
            pos: [x, y, z],
            uv: [x, y],
            layer: 0,
            color: u32::MAX,
            light: 0,
            normal: [0; 4],
            glint_uv: [0.0, 0.0],
        })
    };
    // Wound one way a face looks at the viewer, the other way it looks away.
    let mut away = face(0.0);
    away.reverse();
    let verts: Vec<_> = face(0.0).into_iter().chain(away).collect();
    let sprites = Default::default();
    let gui = glam::Mat4::IDENTITY;
    let culled = player_preview_quads(verts.clone(), gui, None, &sprites);
    assert_eq!(culled.len(), 1);
    let kept =
        player_preview_quads_no_cull(verts, gui, None, &sprites, std::slice::from_ref(&(4..8)));
    assert_eq!(kept.len(), 2);
}

#[test]
fn dynamic_skin_preview_emits_depth_dynamic_texture_alongside_atlas_quads() {
    use horizon_client::hud::Blend;
    use horizon_client_render::render_geometry::Vertex;
    let face = |z: f32, layer: u32, handle: u32| {
        [[-1.0, -1.0], [-1.0, 1.0], [1.0, 1.0], [1.0, -1.0]].map(|[x, y]| Vertex {
            pos: [x, y, z],
            uv: [0.0, 0.0],
            layer,
            color: u32::MAX,
            light: 0,
            normal: [0; 4],
            glint_uv: if handle == 0 {
                [0.0, 0.0]
            } else {
                horizon_client::gfx::encode_dynamic_texture_handle(handle)
            },
        })
    };
    let verts: Vec<_> = face(0.0, horizon_client::gfx::DYNAMIC_TRANSLUCENT_OVERLAY, 42)
        .into_iter()
        .chain(face(1.0, 0, 0))
        .collect();
    let quads = player_preview_quads(verts, glam::Mat4::IDENTITY, None, &Default::default());
    assert_eq!(quads.len(), 2);
    let mut batch = HudBatch::scratch([320, 240]);
    emit_preview(&mut batch, quads, Vec::new(), [0.0, 0.0, 64.0, 64.0]);
    assert!(
        batch
            .blends
            .iter()
            .any(|(_, b)| matches!(b, Blend::DepthDynamicTexture(_, 42, Some(_))))
    );
    assert!(
        batch
            .blends
            .iter()
            .any(|(_, b)| matches!(b, Blend::DepthScene { .. }))
    );
}

/// #12666: enchanted armour glints on the inventory's player as in the
/// world: `armorCutoutNoCullGlint` layers and foil items get a glint face.
#[test]
fn the_preview_glints_its_enchanted_armour_and_items() {
    use horizon_client::{
        item_render::GlintFrame,
        mesher::Vertex,
        mobs::render::{ARMOR_GLINT, ARMOR_GLINT_ONLY},
    };
    let face = |layer: u32, glint_uv: [f32; 2]| {
        [[-1.0, -1.0], [-1.0, 1.0], [1.0, 1.0], [1.0, -1.0]].map(|[x, y]| Vertex {
            pos: [x, y, 0.0],
            uv: [0.5 + x / 4.0, 0.5 + y / 4.0],
            layer,
            color: u32::MAX,
            light: 0,
            normal: [0; 4],
            glint_uv,
        })
    };
    let mut away = face(ARMOR_GLINT, [0.25, 0.75]);
    away.reverse();
    let verts: Vec<_> = [
        face(0, [0.0; 2]),
        face(ARMOR_GLINT, [0.25, 0.75]),
        face(7, [3.0, 4.0]),
        // The upper bits carry the HDR tier, not the overlay.
        face(ARMOR_GLINT | 1 << 16, [0.25, 0.75]),
        away,
        // A hidden armour base leaves its standalone foil as a glint face.
        face(ARMOR_GLINT_ONLY, [0.25, 0.75]),
    ]
    .into_iter()
    .flatten()
    .collect();
    let frame = GlintFrame {
        millis: 1234.0,
        speed: 0.5,
        alpha: 0.75,
        sprite: true,
    };
    let gui = glam::Mat4::IDENTITY;
    let glints = preview_glint_quads(&verts, gui, &[], frame);
    // The plain face has none; the armour face looking away is culled.
    assert_eq!(glints.len(), 4);
    let armor = horizon_client::item_render::Glint {
        speed: 0.5,
        alpha: 0.75,
        millis: 1234.0,
        scale: 0.16,
    };
    let (pos, uv, glint_uv, is_armor) = glints[0];
    assert!(is_armor);
    assert_eq!(pos, std::array::from_fn(|i| verts[4 + i].pos));
    assert_eq!(uv[0], verts[4].uv);
    // ARMOR_ENTITY_GLINT_TEXTURING scrolls the model UV.
    assert_eq!(glint_uv[0], armor.uv([0.25, 0.75]));
    // The item's glint UV is already transformed.
    assert_eq!((glints[1].2[0], glints[1].3), ([3.0, 4.0], false));
    assert!(glints[2].3);
    // The standalone foil is an armour glint face, its UV scrolled as armour.
    assert!(glints[3].3);
    assert_eq!(glints[3].2[0], armor.uv([0.25, 0.75]));
    // A no-cull (wings) face that looks away keeps its glint, turned.
    let kept = preview_glint_quads(&verts, gui, std::slice::from_ref(&(16..20)), frame);
    assert_eq!(kept.len(), 5);
    assert_eq!(kept[3].0[0], verts[16 + 3].pos);
}

#[test]
fn the_inventory_preview_is_lit_as_entity_in_ui() {
    // A face looking at the viewer, up, down, to the right and to the left.
    let shade = |x, y, z| entity_in_ui_shade(glam::Vec3::new(x, y, z));
    assert!((shade(0.0, 0.0, 1.0) - 0.8195).abs() < 1e-3);
    assert_eq!(shade(0.0, -1.0, 0.0), 1.0);
    assert!((shade(0.0, 1.0, 0.0) - 0.4).abs() < 1e-6);
    assert!((shade(1.0, 0.0, 0.0) - 0.4839).abs() < 1e-3);
    assert!((shade(-1.0, 0.0, 0.0) - 0.5176).abs() < 1e-3);
    // Away from the viewer: only the ambient light.
    assert!((shade(0.0, 0.0, -1.0) - 0.4).abs() < 1e-6);
}

#[test]
fn an_invisible_player_hides_its_own_body() {
    use horizon_client::{effects::EffectInstance, scoreboard::Scoreboard};
    // The effect as a server's UpdateMobEffect or a drunk potion adds it.
    let id = horizon_client::brewing::effect("minecraft:invisibility")
        .unwrap()
        .id;
    let mut effects = horizon_client::effects::PlayerEffects::default();
    assert!(body_visible(own_invisible(&effects, false), None));
    effects.add(EffectInstance::new(id, 3600, 0));
    let invisible = own_invisible(&effects, false);
    assert!(
        !body_visible(invisible, None),
        "no team: the body is hidden"
    );
    // Entity.isInvisibleTo: a team that sees friendly invisibles sees it.
    let mut board = Scoreboard::default();
    let team = board.add_team("blue");
    assert!(body_visible(invisible, Some(team)));
    team.see_friendly_invisibles = false;
    assert!(!body_visible(invisible, Some(team)));
}

/// #3788: a pose plugin's `Player.setInvisible(true)` sets only the
/// shared flag (no effect); `Entity.isInvisible` reads that flag, so the
/// real body under the pose is not drawn.
#[test]
fn the_servers_invisible_flag_hides_the_own_body_without_the_effect() {
    let effects = horizon_client::effects::PlayerEffects::default();
    assert!(own_invisible(&effects, true));
    assert!(!body_visible(own_invisible(&effects, true), None));
    let mut board = horizon_client::scoreboard::Scoreboard::default();
    let team = board.add_team("blue");
    assert!(body_visible(own_invisible(&effects, true), Some(team)));
}

/// #18838: `/data merge entity @s {Glowing:1b}` or a plugin's `setGlowing(true)` sets
/// only the server's shared flag 6, which outlines the own body as the effect does.
#[test]
fn the_servers_glowing_flag_outlines_the_own_body_without_the_effect() {
    use horizon_client::effects::EffectInstance;
    let mut effects = horizon_client::effects::PlayerEffects::default();
    assert!(!own_glowing(&effects, false));
    assert!(own_glowing(&effects, true));
    let id = horizon_client::brewing::effect("minecraft:glowing")
        .unwrap()
        .id;
    effects.add(EffectInstance::new(id, 3600, 0));
    assert!(own_glowing(&effects, false));
}

/// LivingEntityRenderer.submit: an invisible body is not drawn, its
/// HumanoidArmorLayer is.
#[test]
fn an_invisible_body_keeps_its_armour() {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1");
    let Some(kind) = player_type(&root) else {
        return;
    };
    let mut m = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
    let armour = [(&*kind.model, [0.5, 0.5, 0.75, 0.75], u32::MAX, 0, false)];
    let atlas = |_: &str| Some([0.0, 0.0, 0.25, 0.25]);
    let data = horizon_client::mobs::MobData {
        states: Vec::new(),
        placements: Default::default(),
        heightmaps: Default::default(),
        animations: Default::default(),
        biome_tags: Default::default(),
        entity_tags: Default::default(),
        villager_hats: Default::default(),
        cem: Default::default(),
        random_textures: Default::default(),
        emissive: Default::default(),
        blinks: Default::default(),
        pois: Default::default(),
        species_placements: Default::default(),
        mod_spawns: Default::default(),
        resolved: Default::default(),
    };
    let draw = |body: bool| {
        let mut out = Vec::new();
        let at = glam::DVec3::ZERO;
        if body {
            horizon_client::mobs::render::render_with(
                &m,
                1.0,
                at,
                &atlas,
                0xF0F0,
                &data,
                &Default::default(),
                &armour,
                &mut out,
            );
        } else {
            horizon_client::mobs::render::render_layers(
                &m,
                1.0,
                at,
                &atlas,
                0xF0F0,
                &data,
                &Default::default(),
                &armour,
                None,
                &mut out,
            );
        }
        out
    };
    let (shown, hidden) = (draw(true), draw(false));
    assert!(shown.iter().any(|v| v.uv[0] <= 0.25), "the body draws");
    assert!(!hidden.is_empty(), "the armour still draws");
    assert!(hidden.iter().all(|v| v.uv[0] >= 0.5), "only the armour");
    assert_eq!(hidden.len() * 2, shown.len());
    // AvatarRenderer.shouldRenderLayers: a spectator has no armour layer.
    m.extra.spectator = true;
    assert!(!horizon_client::mobs::render::layers_shown(&m));
    let mut with_armour = Vec::new();
    let mut without = Vec::new();
    for (armour, out) in [(&armour[..], &mut with_armour), (&[][..], &mut without)] {
        horizon_client::mobs::render::render_layers(
            &m,
            1.0,
            glam::DVec3::ZERO,
            &atlas,
            0xF0F0,
            &data,
            &Default::default(),
            armour,
            None,
            out,
        );
    }
    assert!(without.is_empty() && with_armour.is_empty(), "no armour");
}

#[test]
fn burning_inventory_preview_keeps_visible_fullbright_flames() {
    let rect = |u0| horizon_client::hud::Rect {
        u0,
        v0: 0.0,
        u1: u0 + 0.1,
        v1: 0.1,
        w: 16,
        h: 16,
    };
    let sprites = std::collections::HashMap::from([
        ("block/fire_0".into(), rect(0.0)),
        ("block/fire_1".into(), rect(0.5)),
    ]);
    for pitch in [-30.0f32, 0.0, 30.0] {
        let gui = glam::Mat4::from_scale(glam::Vec3::new(30.0, 30.0, -30.0))
            * glam::Mat4::from_rotation_z(std::f32::consts::PI)
            * glam::Mat4::from_rotation_x(pitch.to_radians());
        assert!(player_preview_quads(Vec::new(), gui, None, &sprites).is_empty());
        let quads = player_preview_quads(Vec::new(), gui, Some((0.6, 1.8)), &sprites);
        assert!(
            !quads.is_empty(),
            "inventory projection must not cull all flames"
        );
        assert!(quads.iter().all(|q| q.3 == 0xffff_ffff));
        assert!(quads.iter().any(|q| q.2[0][0] <= 0.1));
        assert!(quads.iter().any(|q| q.2[0][0] >= 0.5));
        assert!(quads.windows(2).all(|q| q[0].0 <= q[1].0));
    }
}

#[test]
fn sleeping_player_light_probe_stays_below_a_two_block_ceiling() {
    // In a 2-block-high room (bed at y = 64, air at 65, solid ceiling at 66),
    // setPosToBed places the sleeper at y = 64 + 0.5625 + 0.125 = 64.6875.
    let in_bed = Vec3::new(10.5, 64.0 + 0.5625 + 0.125, -4.5);
    let sleeping_eye = f64::from(Pose::Sleeping.dimensions(1.0).eye_height);
    assert_eq!(
        entity_light_block(in_bed, false, sleeping_eye),
        [10, 64, -5]
    );
    // Using the standing eye height (1.62) while in bed probed y = 66,
    // inside the ceiling block where light is 0 (#5121).
    let standing_eye = f64::from(Pose::Standing.dimensions(1.0).eye_height);
    assert_eq!(
        entity_light_block(in_bed, false, standing_eye),
        [10, 66, -5]
    );
    // A crouching player on a 7-layer snow block (feet y = 65.75, model y
    // dropped by 0.125, crouch eye 1.27) still probes at real y + eye = 67.02.
    let (_, crouch_model) = player_model_positions(
        Vec3::new(10.5, 65.75, -4.5),
        Vec3::new(10.5, 65.75, -4.5),
        true,
        true,
    );
    let crouch_eye = f64::from(Pose::Crouching.dimensions(1.0).eye_height);
    assert_eq!(
        entity_light_block(crouch_model, true, crouch_eye),
        [10, 67, -5]
    );
}

/// `LivingEntityRenderer.solveBodyRot` worked by hand: the head turns at
/// most 85 degrees from the vehicle's body, and past 50 the body follows a
/// fifth of the turn.
#[test]
fn a_living_vehicles_rider_faces_its_body_within_85_degrees() {
    let body = |head, vehicle| {
        (horizon_client::mobs::riders::solve_body_rot(head, vehicle) * 1000.0).round() / 1000.0
    };
    assert_eq!(body(60.0, 40.0), 40.0);
    assert_eq!(body(100.0, 40.0), 52.0);
    assert_eq!(body(140.0, 40.0), 72.0);
    assert_eq!(body(-60.0, 40.0), 8.0);
    // Across the wrap: head at 170, vehicle at -170 (20 degrees apart).
    assert_eq!(body(170.0, -170.0), 190.0);
}
