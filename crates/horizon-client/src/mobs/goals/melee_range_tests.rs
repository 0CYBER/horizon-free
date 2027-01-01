use super::*;

fn mob_holding(item: &str, components: Option<&str>) -> Mob {
    let kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    let mut m = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 64.0, 0.5), 0.0);
    let mut stack = crate::items::ItemStack::new(item, 1);
    if let Some(text) = components {
        let tag = horizon_core::nbt::parse_snbt(text).unwrap().0;
        (stack.damage, stack.extra) = crate::item_data::decode_components(Some(&tag));
    }
    m.extra.set_main_hand_stack(Some(stack));
    m
}
/// A one-block target whose near face is `gap` blocks east of the mob's box.
fn target(m: &Mob, gap: f64) -> Aabb {
    let x = m.bounds().max_position().x + gap;
    Aabb::new(Vec3::new(x, 64.0, 0.0), Vec3::new(x + 1.0, 65.0, 1.0))
}

/// `Mob.isWithinMeleeAttackRange` with `getActiveItem().get(ATTACK_RANGE)`:
/// no component reaches sqrt(2.04) - 0.6 (about 0.83); a spear 4.5 and 2.0
/// times its mob factor 0.5; a patched component with the codec's
/// defaults (`mob_factor` 1, `min_reach` 0); a removed one the default.
#[test]
fn the_active_items_attack_range_sets_the_reach() {
    let sword = mob_holding("minecraft:iron_sword", None);
    assert!(sword.melee_reaches_beside(None, target(&sword, 0.8)));
    assert!(!sword.melee_reaches_beside(None, target(&sword, 0.9)));

    let spear = mob_holding("minecraft:iron_spear", None);
    assert!(spear.melee_reaches_beside(None, target(&spear, 2.2)));
    assert!(!spear.melee_reaches_beside(None, target(&spear, 2.3)));
    assert!(
        !spear.melee_reaches_beside(None, target(&spear, 0.5)),
        "inside the minimum range"
    );
    assert!(spear.melee_reaches_beside(None, target(&spear, 1.1)));

    let long = mob_holding(
        "minecraft:iron_sword",
        Some(r#"{"minecraft:attack_range":{max_reach:6.0f}}"#),
    );
    assert!(long.melee_reaches_beside(None, target(&long, 5.9)));
    assert!(
        long.melee_reaches_beside(None, target(&long, 0.0)),
        "no minimum by default"
    );
    assert!(!long.melee_reaches_beside(None, target(&long, 6.1)));

    let blunt = mob_holding(
        "minecraft:iron_spear",
        Some(r#"{"!minecraft:attack_range":{}}"#),
    );
    assert!(blunt.melee_reaches_beside(None, target(&blunt, 0.5)));
    assert!(!blunt.melee_reaches_beside(None, target(&blunt, 2.0)));
}

/// `Mob.getAttackBoundingBox`: a rider's box widened on x and z to its
/// vehicle's (a 1.4 wide horse under a 0.6 wide zombie) before the reach
/// is added; `LivingEntity.getHitbox`: a rider is hit from its seat up.
#[test]
fn a_riders_attack_box_takes_its_vehicles_width() {
    let mut rider = mob_holding("minecraft:iron_sword", None);
    let at = rider.position;
    let horse = Aabb::new(
        Vec3::new(at.x - 0.7, at.y - 1.0, at.z - 0.7),
        Vec3::new(at.x + 0.7, at.y + 0.6, at.z + 0.7),
    );
    // Its near face 0.9 past the zombie's box: past the default reach of
    // the zombie alone (about 0.83), within it from the horse's side.
    let target = target(&rider, 0.9);
    assert!(!rider.melee_reaches_beside(None, target));
    rider.extra.mount = Some(9);
    rider.seated(9, 0.7, horse);
    assert!(rider.melee_reaches_beside(Some(horse), target));
    // Its own box keeps its height: the horse's lower box adds nothing.
    let below = Aabb::new(
        Vec3::new(at.x + 0.9, at.y - 1.0, at.z),
        Vec3::new(at.x + 1.1, at.y - 0.5, at.z + 1.0),
    );
    assert!(!rider.melee_reaches_beside(Some(horse), below));

    assert_eq!(rider.hitbox().min_position().y, at.y + 0.7);
    // A seat left from another vehicle is not this one's.
    rider.extra.mount = Some(10);
    assert_eq!(rider.hitbox().min_position().y, at.y);
    rider.extra.mount = None;
    assert_eq!(rider.hitbox().min_position().y, at.y);
}

/// `LivingEntity.getHitbox` of a player: its seat is its vehicle attachment above its feet, and
/// `EntityAttachments.scale` scales that with the player.
#[test]
#[ignore = "daily"]
fn a_riding_player_is_hit_from_its_seat_up_at_any_scale() {
    let ran = crate::mobs::world::with_test_world(&[], |w, _| {
        for (passenger, attachment, floor) in
            [(false, 1.8, 64.0), (true, 0.6, 64.6), (true, 1.8, 65.8)]
        {
            let mut player = crate::mobs::world::test_player(Vec3::new(0.5, 64.0, 0.5));
            player.passenger = passenger;
            player.vehicle_attachment = attachment;
            let world = MobWorld {
                player: Some(player),
                ..w.clone()
            };
            let hitbox = world.target_info(Who::Player).unwrap().hitbox;
            assert_eq!(hitbox.min_position().y, floor);
        }
    });
    assert!(ran, "vanilla data is missing");
}
