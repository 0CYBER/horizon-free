use super::*;

#[test]
fn equip_displacement_uses_the_visible_items_scale() {
    use horizon_assets::item_model::{ClientItem, ItemModels, StackView};
    use serde_json::json;

    let mut models = ItemModels::default();
    for (item, scale) in [("minecraft:spear", 1.95), ("minecraft:sword", 1.0)] {
        models.definitions.insert(
            item.into(),
            ClientItem::decode(&json!({
                "model": { "type": "minecraft:empty" },
                "swap_animation_scale": scale,
            }))
            .unwrap(),
        );
        std::sync::Arc::make_mut(&mut models.prototypes)
            .insert(item.into(), json!({"minecraft:item_model": item}));
    }
    let spear = StackView::new("minecraft:spear", 1);
    let sword = StackView::new("minecraft:sword", 1);
    let height = 0.5;
    // The model of the visible stack determines each hand's displacement.
    assert_eq!(
        equip_displacement(height, models.swap_animation_scale(&spear)),
        0.975
    );
    assert_eq!(
        equip_displacement(height, models.swap_animation_scale(&sword)),
        0.5
    );
    assert_eq!(
        equip_displacement(1.0, models.swap_animation_scale(&spear)),
        0.0
    );

    // A component override (such as a resource-pack model) takes precedence.
    let mut overridden = spear;
    overridden.patch.insert(
        "minecraft:item_model".into(),
        Some(json!("minecraft:sword")),
    );
    assert_eq!(
        equip_displacement(height, models.swap_animation_scale(&overridden)),
        0.5
    );
}

/// #4583: while a boat turns the player steadily, the hands keep their
/// place on screen through every frame of a tick.
#[test]
fn the_hands_hold_still_on_screen_while_a_boat_turns() {
    const TURN: f32 = 10.0;
    let mut sway = HandSway::default();
    let mut yaw = 0.0;
    for _ in 0..30 {
        sway.tick(0.0, yaw);
        yaw += TURN;
    }
    let on_screen = |partial: f32| {
        let camera = crate::camera::Camera {
            y_rot: yaw - TURN * (1.0 - partial),
            ..Default::default()
        };
        crate::camera::view_matrix(camera.y_rot, 0.0) * sway.to_world(partial, &camera)
    };
    let first = on_screen(0.0);
    for partial in [0.25, 0.5, 0.75, 0.99] {
        let frame = on_screen(partial);
        assert!(frame.abs_diff_eq(first, 1.0e-3), "{partial}: {frame:?}");
    }
}
/// A world whose crosshair is on nothing and whose hands never swing
/// on their own: only the `Clicks` under test may move it.
struct StillWorld {
    swings: u32,
}
impl HandWorld for StillWorld {
    type Held = String;
    fn hit(&mut self) -> Hit {
        Hit::Miss
    }
    fn is_air(&mut self, _pos: [i32; 3]) -> bool {
        true
    }
    fn creative(&self) -> bool {
        false
    }
    fn spectator(&self) -> bool {
        false
    }
    fn instabuild(&self) -> bool {
        false
    }
    fn hands_busy(&self) -> bool {
        false
    }
    fn using_item(&self) -> bool {
        false
    }
    fn item_enabled(&mut self, _hand: Hand) -> bool {
        true
    }
    fn held_empty(&mut self, _hand: Hand) -> bool {
        true
    }
    fn held_count(&mut self, _hand: Hand) -> i32 {
        0
    }
    fn infinite_materials(&self) -> bool {
        false
    }
    fn cannot_attack(&mut self) -> bool {
        false
    }
    fn piercing_weapon(&mut self) -> bool {
        false
    }
    fn attack_animation(&mut self) -> SwingAnimation {
        SwingAnimation::DEFAULT
    }
    fn interact_animation(&mut self, _hand: Hand) -> SwingAnimation {
        SwingAnimation::DEFAULT
    }
    fn piercing_attack(&mut self, _animation: SwingAnimation) {}
    fn attack_entity(&mut self) -> bool {
        false
    }
    fn block_action_restricted(&mut self, _pos: [i32; 3]) -> bool {
        false
    }
    fn within_border(&mut self, _pos: [i32; 3]) -> bool {
        true
    }
    fn attack_block(&mut self, _pos: [i32; 3]) {}
    fn destroy_progress(&mut self, _pos: [i32; 3]) -> f32 {
        0.0
    }
    fn destroy_block(&mut self, _pos: [i32; 3]) -> bool {
        false
    }
    fn main_hand_key(&mut self) -> String {
        String::new()
    }
    fn destroy_stage(&mut self, _pos: [i32; 3], _stage: Option<i32>) {}
    fn swing(&mut self, _hand: Hand, _animation: SwingAnimation) {
        self.swings += 1;
    }
    fn reset_attack_strength(&mut self) {}
    fn entity_within_border(&mut self) -> bool {
        false
    }
    fn use_on_entity(&mut self, _hand: Hand) -> Option<UseResult> {
        None
    }
    fn use_on_block(&mut self, _hand: Hand) -> UseResult {
        UseResult::Pass
    }
    fn use_item(&mut self, _hand: Hand) -> UseResult {
        UseResult::Pass
    }
    fn item_used(&mut self, _hand: Hand) {}
    fn release_using(&mut self) {}
}

/// `MouseHandler.grabMouse`'s `missTime = 10000`: `startAttack` is
/// blocked while it stands, and `continueAttack` clears it on release.
#[test]
fn a_grabs_miss_time_blocks_start_attack_until_the_release_clears_it() {
    let mut clicks = Clicks::<String> {
        miss_time: 10000,
        ..Default::default()
    };
    let mut world = StillWorld { swings: 0 };
    assert!(!clicks.start_attack(&mut world));
    assert_eq!(world.swings, 0);
    assert_eq!(clicks.miss_time, 10000);
    clicks.continue_attack(&mut world, false);
    assert_eq!(clicks.miss_time, 0);
}

#[test]
fn drawing_a_bow_or_holding_a_charged_crossbow_hides_a_hand() {
    let (bow, apple) = (
        Some(("minecraft:bow", false)),
        Some(("minecraft:apple", false)),
    );
    let charged = Some(("minecraft:crossbow", true));
    assert_eq!(hands_to_render([apple, apple], None), [true, true]);
    assert_eq!(hands_to_render([bow, apple], None), [true, true]);
    assert_eq!(hands_to_render([charged, apple], None), [true, false]);
    assert_eq!(hands_to_render([apple, charged], None), [true, true]);
    let drawing = |hand| Some((hand, "minecraft:bow"));
    assert_eq!(
        hands_to_render([bow, apple], drawing(Hand::Main)),
        [true, false]
    );
    assert_eq!(
        hands_to_render([apple, bow], drawing(Hand::Off)),
        [false, true]
    );
    let eating = |hand| Some((hand, "minecraft:apple"));
    assert_eq!(
        hands_to_render([apple, charged], eating(Hand::Main)),
        [true, false]
    );
    assert_eq!(
        hands_to_render([charged, apple], eating(Hand::Off)),
        [true, true]
    );
}
#[test]
fn a_swing_lasts_its_duration_and_restarts_after_half() {
    let mut s = SwingState::default();
    assert!(s.start_if_able(Hand::Main, SwingAnimation::DEFAULT, 6));
    let mut seen = Vec::new();
    for _ in 0..9 {
        s.tick();
        seen.push(s.animation);
    }
    assert_eq!(
        seen,
        [
            0.0,
            1.0 / 6.0,
            2.0 / 6.0,
            0.5,
            4.0 / 6.0,
            5.0 / 6.0,
            1.0,
            0.0,
            0.0
        ]
    );
    assert!(!s.swinging());
    s.start_if_able(Hand::Main, SwingAnimation::DEFAULT, 6);
    s.tick();
    s.tick();
    assert!(!s.start_if_able(Hand::Main, SwingAnimation::DEFAULT, 6));
    s.tick();
    s.tick();
    assert!(s.start_if_able(Hand::Main, SwingAnimation::DEFAULT, 6));
    s.tick();
    // Restarting the same swing wraps forward rather than snapping back.
    assert_eq!(
        s.animation(0.5),
        (s.old_animation + s.animation + 1.0) / 2.0
    );
}
#[test]
fn haste_shortens_and_fatigue_lengthens_swings() {
    let d = SwingAnimation::DEFAULT;
    assert_eq!(swing_duration(d, None, None), 6);
    assert_eq!(swing_duration(d, Some(1), Some(0)), 4);
    assert_eq!(swing_duration(d, None, Some(2)), 12);
}

#[test]
fn legacy_hand_puts_a_flat_item_where_1_8_9_drew_it() {
    use glam::{Mat4, Vec3};
    // At rest, the item's centre (model (0.5, 0.5, 0.5)) ends where 1.8.9's chain puts it:
    // translate(0.56, -0.52, -0.72) . rotY(45) . scale(0.4) . translate((0, 4, 2) / 16)
    // . ... . scale(0.5) . translate(-0.5): the centre is (0, 0.25, 0.125) scaled by 0.4,
    // turned 45 degrees about Y.
    let pose = legacy_item_pose(false, 0.0, 0.0, ItemPose::Swing, false).unwrap();
    let layer = modern_flat_display(false) * Mat4::from_translation(Vec3::splat(-0.5));
    let centre = (pose * layer).transform_point3(Vec3::splat(0.5));
    let c45 = std::f32::consts::FRAC_1_SQRT_2;
    let expected = Vec3::new(0.56 + 0.05 * c45, -0.52 + 0.1, -0.72 + 0.05 * c45);
    assert!(centre.abs_diff_eq(expected, 1e-4), "{centre} vs {expected}");
    // The left arm mirrors it.
    let left = legacy_item_pose(true, 0.0, 0.0, ItemPose::Swing, false).unwrap();
    let left_layer = modern_flat_display(true) * Mat4::from_translation(Vec3::splat(-0.5));
    let l = (left * left_layer).transform_point3(Vec3::splat(0.5));
    assert!(l.abs_diff_eq(Vec3::new(-expected.x, expected.y, expected.z), 1e-4));
    // Lowered by the equip height: 0.6 of it, straight down.
    let low = legacy_item_pose(false, 0.5, 0.0, ItemPose::Swing, false).unwrap();
    let c = (low * layer).transform_point3(Vec3::splat(0.5));
    assert!(c.abs_diff_eq(expected - Vec3::new(0.0, 0.3, 0.0), 1e-4));
    // A blocking sword sits elsewhere, and poses 1.8.9 lacked stay modern.
    let block = legacy_item_pose(false, 0.0, 0.0, ItemPose::Using, true).unwrap();
    assert!(
        !(block * layer)
            .transform_point3(Vec3::splat(0.5))
            .abs_diff_eq(expected, 0.01)
    );
    let trident = ItemPose::Trident { ticks_used: 3.0 };
    assert!(legacy_item_pose(false, 0.0, 0.0, trident, false).is_none());
}

/// A sword really in use with the BLOCK animation (a server made it block) is held up as
/// 1.8.9 held a blocking sword, mid-swing too: the same pose as the sword Legacy holds up
/// while use is held.
#[test]
fn legacy_hand_holds_up_a_sword_that_really_blocks() {
    use glam::Vec3;
    // 1.8.9 at rest: transformFirstPersonItem(0, 0) = translate(0.56, -0.52, -0.72) .
    // rotY(45) . scale(0.4), then doBlockTransformations = translate(-0.5, 0.2, 0) .
    // rotY(30) . rotX(-80) . rotY(60). Its origin lands at
    // (0.56 + 0.4 * -0.5 * cos45, -0.52 + 0.4 * 0.2, -0.72 - 0.4 * -0.5 * -sin45)...
    let c45 = std::f32::consts::FRAC_1_SQRT_2;
    let origin = Vec3::new(0.56 - 0.2 * c45, -0.44, -0.72 + 0.2 * c45);
    // ...and its up axis: rotY(60) leaves it, rotX(-80) tips it to (0, cos80, -sin80),
    // rotY(30) turns that to (-sin80 sin30, cos80, -sin80 cos30); then scale(0.4) and
    // rotY(45), (x, z) -> (c45 (x + z), c45 (z - x)).
    let (s80, c80) = (80f32.to_radians().sin(), 80f32.to_radians().cos());
    let (s30, c30) = (0.5f32, 3f32.sqrt() / 2.0);
    let (x, y, z) = (-s80 * s30 * 0.4, c80 * 0.4, -s80 * c30 * 0.4);
    let up = Vec3::new(c45 * (x + z), y, c45 * (z - x));
    // The pose ends with 26.3's display undone (`modern_flat_display`), so the block
    // transform itself is the pose with 1.8.9's display and 26.3's taken back off.
    let legacy_display = glam::Mat4::from_translation(Vec3::new(0.0, 4.0, 2.0) / 16.0)
        * glam::Mat4::from_rotation_y((-135f32).to_radians())
        * glam::Mat4::from_rotation_z(25f32.to_radians())
        * glam::Mat4::from_scale(Vec3::splat(0.85));
    let blocking = legacy_item_pose(false, 0.0, 0.0, ItemPose::Block, false).unwrap()
        * modern_flat_display(false)
        * legacy_display.inverse();
    let got = blocking.transform_point3(Vec3::ZERO);
    assert!(got.abs_diff_eq(origin, 1e-4), "{got} vs {origin}");
    let got = blocking.transform_vector3(Vec3::Y);
    assert!(got.abs_diff_eq(up, 1e-4), "{got} vs {up}");
    // The plain held pose (1.8.9's use of an item with no block) is elsewhere.
    let plain = legacy_item_pose(false, 0.0, 0.0, ItemPose::Using, false).unwrap()
        * modern_flat_display(false)
        * legacy_display.inverse();
    assert!(!plain.transform_point3(Vec3::ZERO).abs_diff_eq(origin, 1e-2));
}

#[test]
fn legacy_hand_does_not_dip_after_a_hit() {
    // Just after a hit the attack strength is 0: 26.3 lowers the main hand to 0,
    // 1.8.9 keeps it up (it only lowers on an item change).
    let mut modern = HandHeights {
        main: 1.0,
        old_main: 1.0,
        off: 1.0,
        old_off: 1.0,
    };
    let mut legacy = modern;
    modern.tick_with(false, 0.0, [false; 2], false);
    legacy.tick_with(false, 0.0, [false; 2], true);
    assert!((modern.main - 0.6).abs() < 1e-6, "falls 0.4 a tick");
    assert_eq!(legacy.main, 1.0);
    // An item change still lowers it.
    legacy.tick_with(false, 1.0, [true, false], true);
    assert!((legacy.main - 0.6).abs() < 1e-6);
}

#[test]
fn the_flat_display_check_knows_vanillas_matrix() {
    let m = modern_flat_display(false) * glam::Mat4::from_translation(glam::Vec3::splat(-0.5));
    assert!(is_modern_flat_display(&m, false));
    assert!(!is_modern_flat_display(&m, true));
    assert!(!is_modern_flat_display(&glam::Mat4::IDENTITY, false));
}
