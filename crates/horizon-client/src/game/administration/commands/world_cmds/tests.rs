use super::{attribute_translation_key, look_at, spread_position_safe, take_new_reinforcements};

#[test]
fn attribute_translation_keys_drop_minecraft_and_dot_mod_namespaces() {
    assert_eq!(
        attribute_translation_key("minecraft:max_health"),
        "attribute.name.max_health"
    );
    assert_eq!(
        attribute_translation_key("mymod:spell_power"),
        "attribute.name.mymod.spell_power"
    );
}
use horizon_client::mobs::{DamageKind, MobEvent, NamedDamage, Who};
use horizon_gameplay::commands::sound::playsound_placement;

fn damage_catalog(
    types: &[&str],
    tags: serde_json::Value,
) -> horizon_world::damage_source::Catalog {
    let types: Vec<_> = types
        .iter()
        .map(|id| {
            serde_json::json!({
                "id": id, "message_id": "generic", "exhaustion": "00000000", "scaling": "never",
                "effects": "hurt", "death_message_type": "default",
            })
        })
        .collect();
    horizon_world::damage_source::Catalog::from_json(
        &serde_json::json!({ "data_version": horizon_world::DATA_VERSION, "types": types }),
        &tags,
    )
    .unwrap()
}

/// `DamageCommand` hands the source its own type: armor, Feather Falling
/// and knockback read that type's tags.
#[test]
fn damage_types_with_their_own_kind_keep_their_type() {
    let catalog = damage_catalog(&[], serde_json::json!({}));
    for ty in [
        "minecraft:fall",
        "minecraft:fly_into_wall",
        "minecraft:magic",
        "minecraft:indirect_magic",
        "minecraft:falling_block",
    ] {
        let kind = crate::game::Game::damage_kind(&catalog, ty);
        assert_eq!(horizon_client::health::damage_type(kind, false), ty);
    }
}

/// A stalactite keeps the tags the world's data packs give it, `#damages_helmet` among them.
#[test]
fn a_commands_stalactite_has_its_registered_tags() {
    let stalactite = "minecraft:falling_stalactite";
    let tag = format!(r#"{{"values":["{stalactite}"]}}"#);
    let kind =
        |tags| crate::game::Game::damage_kind(&damage_catalog(&[stalactite], tags), stalactite);
    assert_eq!(
        kind(serde_json::json!({ "minecraft:damages_helmet": tag })),
        DamageKind::Named(NamedDamage::new(stalactite, NamedDamage::DAMAGES_HELMET))
    );
    assert_eq!(
        kind(serde_json::json!({ "minecraft:damages_helmet": tag, "minecraft:is_fire": tag })),
        DamageKind::Named(NamedDamage::new(
            stalactite,
            NamedDamage::DAMAGES_HELMET | NamedDamage::IS_FIRE
        ))
    );
}

#[test]
fn command_reinforcements_leave_prior_requests_and_other_events_queued() {
    let request = |mob| MobEvent::Reinforcements {
        mob,
        target: Who::Player,
    };
    let mut events = vec![request(1), MobEvent::Sound("before", [0.; 3], 1., 1.)];
    let queued = events.len();
    events.extend([
        request(2),
        MobEvent::Sound("after", [0.; 3], 1., 1.),
        request(3),
    ]);
    assert_eq!(
        take_new_reinforcements(&mut events, queued),
        [(2, Who::Player), (3, Who::Player)]
    );
    assert!(matches!(
        events.as_slice(),
        [
            MobEvent::Reinforcements { mob: 1, .. },
            MobEvent::Sound("before", ..),
            MobEvent::Sound("after", ..)
        ]
    ));
    assert!(take_new_reinforcements(&mut events, queued).is_empty());
    assert_eq!(events.len(), 3);
}

#[test]
fn command_reinforcements_tolerate_a_damage_handler_clearing_its_outbox() {
    let mut events = vec![MobEvent::Sound("after", [0.; 3], 1., 1.)];
    assert!(take_new_reinforcements(&mut events, 4).is_empty());
    assert_eq!(events.len(), 1);
}

fn assert_angle(got: f32, want: f32) {
    assert!((got - want).abs() < 1.0e-4, "{got} is not {want}");
}

/// `SpreadPlayersCommand.Position.isSafe` is `y < maxHeight && !liquid() &&
/// in entities_can_teleport_to`: even with a liquid in that tag (a data pack
/// can put one there; the shipped tag holds none of the three), water, lava
/// and a bubble column are unsafe ground, and a solid in the tag is safe.
#[test]
fn a_liquid_ground_is_unsafe_for_spreadplayers_even_in_the_teleport_tag() {
    assert!(!spread_position_safe("minecraft:water", 63, 64, true));
    assert!(!spread_position_safe("minecraft:lava", 63, 64, true));
    assert!(!spread_position_safe(
        "minecraft:bubble_column",
        63,
        64,
        true
    ));
    assert!(spread_position_safe("minecraft:stone", 63, 64, true));
    assert!(!spread_position_safe("minecraft:stone", 63, 64, false));
    assert!(!spread_position_safe("minecraft:stone", 64, 64, true));
}

/// `Entity.lookAt` wraps the yaw with `Mth.wrapDegrees`, so a target to
/// the north-west turns the entity to 135 degrees, not to -225, and a
/// target due north leaves -180 rather than 180.
#[test]
fn a_facing_target_wraps_the_yaw_to_180() {
    let at = [0.0, 64.0, 0.0];
    assert_angle(look_at(at, [-1.0, 64.0, -1.0])[0], 135.0);
    assert_angle(look_at(at, [0.0, 64.0, -1.0])[0], -180.0);
    assert_angle(look_at(at, [1.0, 64.0, 0.0])[0], -90.0);
    assert_angle(look_at(at, [0.0, 64.0, 1.0])[0], 0.0);
    assert_angle(look_at(at, [-1.0, 64.0, 0.0])[0], 90.0);
    // The pitch is the elevation, unchanged; its own wrap is a no-op.
    assert_angle(look_at(at, [0.0, 65.0, 1.0])[1], -45.0);
}

/// `PlaySoundCommand.playSound`: inside the range the point and volume are
/// the command's own, exactly on it still is, past it there is nothing
/// without a minimum volume, and with one the point is two blocks from the
/// target towards the sound and the volume is that minimum.
#[test]
fn a_target_past_the_range_hears_it_two_blocks_away() {
    let pos = [0.0, 64.0, 0.0];
    let near = [0.0, 64.0, 15.0];
    assert_eq!(
        playsound_placement(pos, near, 16.0, 3.0, 0.0),
        Some((pos, 3.0))
    );
    let on_the_edge = [16.0, 64.0, 0.0];
    assert_eq!(
        playsound_placement(pos, on_the_edge, 16.0, 3.0, 0.0),
        Some((pos, 3.0))
    );
    let far = [0.0, 64.0, 32.0];
    assert_eq!(playsound_placement(pos, far, 16.0, 3.0, 0.0), None);
    assert_eq!(
        playsound_placement(pos, far, 16.0, 3.0, 0.5),
        Some(([0.0, 64.0, 30.0], 0.5))
    );
}

/// The range is squared as a float, as `Mth.square(getRange(volume))` is:
/// a point between that square and the double one is past the range in
/// vanilla, so it gets the `minVolume` placement rather than full volume.
#[test]
fn the_range_square_rounds_as_a_float() {
    let volume = 1.1f32;
    let range = 16.0 * volume;
    let float_square = f64::from(range * range);
    let double_square = f64::from(range) * f64::from(range);
    assert!(float_square < double_square);
    let dist2 = (float_square + double_square) / 2.0;
    let pos = [0.0, 64.0, 0.0];
    let target = [dist2.sqrt(), 64.0, 0.0];
    assert_eq!(
        playsound_placement(pos, target, range, volume, 0.0),
        None,
        "past the float range"
    );
    let moved = playsound_placement(pos, target, range, volume, 0.7);
    let Some((point, heard)) = moved else {
        panic!("minVolume should place it");
    };
    assert_eq!(heard, 0.7);
    assert!((point[0] - (target[0] - 2.0)).abs() < 1e-9, "{point:?}");
    assert_eq!(point[1..], [64.0, 0.0]);
}
