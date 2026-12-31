use super::Entity as _;
use crate::mobs::{Anim, Brain, Flags, Mob, MobType, Part, Species, shulker::PEEK};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// A shulker's type, without the resource tables a `Game` fixture needs.
fn shulker_kind() -> Arc<MobType> {
    Arc::new(MobType {
        shadow: None,
        id: "minecraft:shulker".into(),
        species: Species::Shulker,
        width: 1.0,
        height: 1.0,
        eye_height: 0.5,
        category: "creature".into(),
        max_health: 30.0,
        speed: 0.0,
        flying_speed: 0.0,
        attack_damage: 0.0,
        attack_knockback: 0.0,
        follow_range: 16.0,
        step_height: 0.5,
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
        max_head_y_rot: 180.0,
        ambient_interval: 120,
        flags: Flags::default(),
        model: Arc::new(Part {
            name: "root".into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: Vec::new(),
            children: Vec::new(),
        }),
        layers: Default::default(),
        texture: String::new(),
        brain: Brain::Passive,
        anim: Anim::Rabbit,
        sounds: [""; 3],
        sound_overrides: Default::default(),
        food: Arc::default(),
        tempt: Arc::default(),
        passenger_attachments: Vec::new(),
    })
}

/// F3+B and the portal sweep follow `Entity.getBoundingBox`: an open
/// shulker's lid box, not the fixed 1x1x1 its width and height describe.
#[test]
fn an_open_lid_is_in_the_debug_and_portal_box() {
    for face in 0..6u8 {
        let mut m = Mob::new(1, shulker_kind(), Vec3::new(0.5, 4.0, 0.5), 0.0);
        m.extra.variant3 = face;
        m.anim.v[PEEK] = 1.0;
        let bounds = m.bounds();
        let portal = m.portal_bounds(m.position).unwrap();
        assert_eq!(portal.min_position(), bounds.min_position(), "face {face}");
        assert_eq!(portal.max_position(), bounds.max_position(), "face {face}");
    }
}
