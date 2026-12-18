//! `draw.model_frame()` in an entity layer: the step from the layer's first pose (at the feet,
//! turned with the body) to the pose the engine draws the model in (`base_transform`). After it a
//! layer stands where `LivingEntityRenderer` puts the model's root, as a Java `RenderLayer` does:
//! standing, lying in a bed, at half the swim tilt, while an elytra opens, upside down and scaled.
use super::native_entity_layers::model_frame_step;
use super::native_mob_draw::mob_pose;
use glam::{DVec3, Mat4, Vec3};
use horizon_client::mobs::render::base_transform;
use horizon_client::mobs::{Anim, Brain, Mob, MobType, Part, Species};
use std::sync::Arc;

/// The body's turn of the test mobs, in degrees: not 0, so a missed turn shows.
const BODY: f32 = 30.0;
/// Where the camera is: the step must not depend on it.
const CAMERA: DVec3 = DVec3::new(3.0, 60.0, -2.0);
/// `AvatarRenderer.scale`.
const AVATAR: f32 = 0.9375;

/// A mob of type `id` (`minecraft:player` is drawn as an avatar), standing at y 64 with its body
/// turned by [`BODY`], built without the prepared resources a test machine may not have.
fn mob(id: &str, species: Species) -> Mob {
    let part = Part {
        name: "root".into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: Vec::new(),
        children: Vec::new(),
    };
    let kind = MobType {
        id: id.into(),
        species,
        width: 0.6,
        height: 1.8,
        eye_height: 1.62,
        category: "monster".into(),
        max_health: 20.0,
        speed: 0.1,
        flying_speed: 0.02,
        attack_damage: 1.0,
        attack_knockback: 0.0,
        follow_range: 16.0,
        step_height: 0.6,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        spawn_reinforcements: 0.0,
        attributes: Default::default(),
        item_stack_limits: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 80,
        flags: Default::default(),
        model: Arc::new(part),
        layers: Default::default(),
        texture: String::new(),
        brain: Brain::Passive,
        anim: Anim::Humanoid { zombie_arms: false },
        sounds: ["", "", ""],
        food: Default::default(),
        tempt: Default::default(),
        shadow: None,
        attribute_bounds: Default::default(),
        sound_overrides: Default::default(),
        passenger_attachments: Vec::new(),
    };
    let at = horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5);
    let mut m = Mob::new(7, Arc::new(kind), at, BODY);
    (m.previous_body_yaw, m.body_yaw) = (BODY, BODY);
    (m.previous_head_yaw, m.head_yaw) = (BODY, BODY);
    m
}

fn player() -> Mob {
    mob("minecraft:player", Species::Zombie)
}

/// The step a layer of `m` gets at `partial`, from `camera`, and checks that the layer's first
/// pose times it is the model's pose (`base_transform`).
fn step_at(m: &Mob, partial: f32, camera: DVec3) -> Mat4 {
    let feet = m.previous.lerp(m.position, f64::from(partial));
    let feet = DVec3::new(feet.x, feet.y, feet.z);
    let body = horizon_client::mobs::anim::body_rot(m, partial);
    let pose = mob_pose(feet - camera, body);
    let step = model_frame_step(m, partial, camera, pose);
    assert_close(
        pose * step,
        base_transform(m, partial, camera),
        "first pose * step",
    );
    step
}

fn step(m: &Mob) -> Mat4 {
    step_at(m, 0.5, CAMERA)
}

fn assert_close(got: Mat4, want: Mat4, what: &str) {
    let (g, w) = (got.to_cols_array(), want.to_cols_array());
    for i in 0..16 {
        assert!(
            (g[i] - w[i]).abs() < 1.0e-4,
            "{what}: element {i}: {} != {}\ngot:  {g:?}\nwant: {w:?}",
            g[i],
            w[i]
        );
    }
}

/// The model's way down (its +y), in the body's frame of the layer's first pose.
fn model_down(step: Mat4) -> Vec3 {
    step.transform_vector3(Vec3::Y).normalize()
}

/// The angle between `a` and `b`, in degrees.
fn degrees(a: Vec3, b: Vec3) -> f32 {
    a.angle_between(b).to_degrees()
}

/// The model's frame of a standing avatar: the flip into the model's axes, the avatar's 15/16 and
/// the `-1.501` offset, with no turn (the body's turn is in the layer's first pose already).
fn standing() -> Mat4 {
    Mat4::from_scale(Vec3::new(1.0, -1.0, -1.0))
        * Mat4::from_scale(Vec3::splat(AVATAR))
        * Mat4::from_translation(Vec3::new(0.0, -1.501, 0.0))
}

#[test]
fn a_standing_player_gets_the_flip_the_avatar_scale_and_the_offset() {
    assert_close(step(&player()), standing(), "standing");
    let root = step(&player()).transform_point3(Vec3::ZERO);
    assert!(
        (root.y - 1.501 * AVATAR).abs() < 1.0e-4,
        "the root, 24 texels up: {root}"
    );
}

#[test]
fn a_mob_has_its_own_renderer_scale() {
    let zombie = mob("minecraft:zombie", Species::Zombie);
    let want = Mat4::from_scale(Vec3::new(1.0, -1.0, -1.0))
        * Mat4::from_translation(Vec3::new(0.0, -1.501, 0.0));
    assert_close(step(&zombie), want, "a zombie: no 15/16");
}

#[test]
fn a_sleeping_player_lies_along_the_bed() {
    let mut m = player();
    // In a bed whose head is to the north.
    m.extra.ints[1] = 1;
    let down = model_down(step(&m));
    assert!(down.y.abs() < 1.0e-4, "the body lies flat: {down}");
}

#[test]
fn a_swimming_player_at_half_the_swim_amount_is_tipped_halfway() {
    let mut m = player();
    m.extra.swim.old = 0.5;
    m.extra.swim.amount = 0.5;
    // Out of water (a crawl): the full tilt is 90 degrees.
    m.extra.swim.in_water = false;
    let tilt = degrees(model_down(step(&m)), -Vec3::Y);
    assert!((tilt - 45.0).abs() < 1.0e-3, "half of 90 degrees: {tilt}");
    // Easing in: the old amount 0.4, the new 0.5, at the half tick.
    m.extra.swim.old = 0.4;
    let tilt = degrees(model_down(step(&m)), -Vec3::Y);
    assert!((tilt - 40.5).abs() < 1.0e-3, "0.45 of 90 degrees: {tilt}");
}

#[test]
fn an_opening_elytra_tips_the_frame_with_the_fall_flying_time() {
    let mut m = player();
    m.extra.fall_flying = true;
    // 4.5 ticks into the flight: (4.5 * 4.5 / 100) of the -90 degree tilt.
    m.extra.fall_fly_ticks = 4;
    let tilt = degrees(model_down(step(&m)), -Vec3::Y);
    let want = 4.5 * 4.5 / 100.0 * 90.0;
    assert!((tilt - want).abs() < 1.0e-2, "{want} degrees: {tilt}");
}

#[test]
fn an_upside_down_mob_has_its_model_turned_over() {
    let mut m = mob("minecraft:zombie", Species::Zombie);
    m.custom_name = Some("Dinnerbone".into());
    let step = step(&m);
    let down = model_down(step);
    assert!(
        (down - Vec3::Y).length() < 1.0e-4,
        "the model's down is up: {down}"
    );
    let root = step.transform_point3(Vec3::ZERO);
    let want = m.height() + 0.1 - 1.501;
    assert!(
        (root.y - want).abs() < 1.0e-4,
        "the root: {root}, not {want}"
    );
}

#[test]
fn a_scaled_player_scales_its_frame_once() {
    let mut m = player();
    m.extra.model_scale = 2.0;
    let step = step(&m);
    for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
        let length = step.transform_vector3(axis).length();
        assert!((length - 2.0 * AVATAR).abs() < 1.0e-5, "{axis}: {length}");
    }
}

/// A copy of a swimming mob drawn in a neutral pose (Knockout's whole-entity copy): with its
/// swim cleared, the copy's layers get the frame of a standing player.
#[test]
fn a_copy_with_its_swim_cleared_gets_the_standing_frame() {
    let mut swimming = player();
    swimming.extra.swim.old = 1.0;
    swimming.extra.swim.amount = 1.0;
    swimming.extra.swim.visually = true;
    assert!(degrees(model_down(step(&swimming)), -Vec3::Y) > 80.0);
    let mut copy = swimming.clone();
    copy.extra.swim = Default::default();
    assert_close(step(&copy), standing(), "the neutral copy");
}

/// A screen draws its entity from its own camera, around the entity's own place
/// (`gui_entity_geometry_at`); the world from the player's. The step is the same: it is relative
/// to the model, not to the camera.
#[test]
fn a_screens_draw_and_the_worlds_draw_give_the_same_frame() {
    let mut m = player();
    m.extra.swim.old = 0.3;
    m.extra.swim.amount = 0.4;
    let world = step_at(&m, 0.5, CAMERA);
    let p = m.position;
    let screen = step_at(&m, 0.5, DVec3::new(p.x, p.y, p.z));
    assert_close(screen, world, "screen and world");
}
