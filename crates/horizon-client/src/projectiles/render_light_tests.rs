use super::*;
use crate::items::ItemStack;

fn shot(kind: ProjectileKind) -> Projectile {
    Projectile::new(kind, Vec3::new(0.5, 64.0, 0.5), None)
}

/// `EntityRenderer.getBlockLightLevel` and the two overrides: a shulker
/// bullet and a fireball are 15 wherever they fly, anything on fire is 15
/// by the base class, and an ordinary arrow keeps the level's light.
#[test]
fn only_the_full_bright_projectiles_override_the_block_light() {
    let bullet = shot(UNTARGETED_BULLET);
    assert_eq!(bullet.block_light_override(), Some(15));
    assert_eq!(
        shot(ProjectileKind::SmallFireball).block_light_override(),
        Some(15)
    );
    assert_eq!(
        shot(ProjectileKind::WitherSkull { dangerous: false }).block_light_override(),
        Some(15)
    );
    let mut arrow = shot(ProjectileKind::Arrow {
        base_damage: 2.0,
        critical: false,
        effect: None,
    });
    assert_eq!(arrow.block_light_override(), None);
    // `Entity.isOnFire` on any projectile is 15, whatever its kind.
    arrow.ignite_for_ticks(100);
    assert_eq!(arrow.block_light_override(), Some(15));
    let mut snowball = shot(ProjectileKind::Snowball);
    assert_eq!(snowball.block_light_override(), None);
    snowball.ignite_for_ticks(1);
    assert_eq!(snowball.block_light_override(), Some(15));
}

/// `Entity.getLightProbePosition` is the eye position, so an arrow lying
/// in the top eighth of a block is lit by the block above it.
#[test]
fn a_projectile_is_lit_from_the_block_its_eye_is_in() {
    let mut arrow = shot(ProjectileKind::Arrow {
        base_damage: 2.0,
        critical: false,
        effect: None,
    });
    arrow.position = Vec3::new(0.5, 64.9, 0.5);
    assert_eq!(arrow.light_probe_y(1.0).floor(), 65.0);
    assert_eq!(arrow.position.y.floor(), 64.0);
    // A wind charge's entity type declares no eye height, so it keeps its feet.
    let mut wind = shot(ProjectileKind::WindCharge);
    wind.position = Vec3::new(0.5, 64.9, 0.5);
    assert_eq!(wind.light_probe_y(1.0), 64.9);
    // A snowball's box is a quarter block: the eye is 0.2125 up.
    let mut ball = shot(ProjectileKind::Snowball);
    ball.position = Vec3::new(0.5, 64.8, 0.5);
    assert!((ball.light_probe_y(1.0) - 64.8 - 0.85 * 0.25).abs() < 1e-6);
}

/// `getEyePosition(partialTick)` reads `getPosition(partialTick)`: an arrow
/// falling from 64 to 65 is probed at 64.63 for the first half of the frame
/// (the cell at 64) and only reaches the cell at 65 when the frame ends.
/// Horizon read the tick's own position, so the light popped a frame early.
#[test]
fn a_projectile_probe_follows_the_frame() {
    let mut arrow = shot(ProjectileKind::Arrow {
        base_damage: 2.0,
        critical: false,
        effect: None,
    });
    arrow.previous = Vec3::new(0.5, 64.0, 0.5);
    arrow.position = Vec3::new(0.5, 65.0, 0.5);
    assert!((arrow.light_probe_y(0.0) - 64.13).abs() < 1e-6);
    assert_eq!(arrow.light_probe_y(0.0).floor(), 64.0);
    assert_eq!(arrow.light_probe_y(0.5).floor(), 64.0);
    assert!((arrow.light_probe_y(0.5) - 64.63).abs() < 1e-6);
    assert_eq!(arrow.light_probe_y(1.0).floor(), 65.0);
    // The old probe, this tick's position, was 65.0 for every frame.
    assert_eq!((arrow.position.y + arrow.kind.eye_height()).floor(), 65.0);
}

#[test]
fn projectile_entity_type_parity() {
    let arrow = shot(ProjectileKind::Arrow {
        base_damage: 2.0,
        critical: false,
        effect: None,
    });
    assert_eq!(arrow.entity_type(), "minecraft:arrow");
    let spectral = shot(ProjectileKind::Arrow {
        base_damage: 2.0,
        critical: false,
        effect: Some(("minecraft:glowing", 200)),
    });
    assert_eq!(spectral.entity_type(), "minecraft:spectral_arrow");
    assert_eq!(
        shot(ProjectileKind::SmallFireball).entity_type(),
        "minecraft:small_fireball"
    );
}
/// `ThrownEgg.onHit`: the hatchlings take the variant of the item's
/// `CHICKEN_VARIANT` component (egg temperate, blue cold, brown warm).
#[test]
fn thrown_egg_carries_its_chickens_variant() {
    let variant = |item: &str| {
        let mut egg = Projectile::new(ProjectileKind::Egg, Vec3::ZERO, None);
        egg.set_thrown_stack(&ItemStack::new(item, 1));
        egg.egg_variant
    };
    assert_eq!(variant("minecraft:egg"), Some(0));
    assert_eq!(variant("minecraft:brown_egg"), Some(1));
    assert_eq!(variant("minecraft:blue_egg"), Some(2));
    let mut snowball = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None);
    snowball.set_thrown_stack(&ItemStack::new("minecraft:blue_egg", 1));
    assert_eq!(snowball.egg_variant, None);
}
/// `Snowball`/`ThrownEgg.handleEntityEvent(3)` break into crumbs of
/// `getItem()`, the stack `ThrowableItemProjectile.setItem` kept when it
/// was thrown (one of it), not their kind's plain item.
#[test]
fn thrown_snowball_and_egg_keep_the_stack_they_were_thrown_as() {
    let thrown = |kind: ProjectileKind, item: &str| {
        let mut p = Projectile::new(kind, Vec3::ZERO, None);
        p.set_thrown_stack(&ItemStack::new(item, 16));
        p.thrown_stack().map(|s| (s.item.to_string(), s.count))
    };
    assert_eq!(
        thrown(ProjectileKind::Egg, "minecraft:brown_egg"),
        Some(("minecraft:brown_egg".into(), 1))
    );
    assert_eq!(
        thrown(ProjectileKind::Snowball, "minecraft:stick"),
        Some(("minecraft:stick".into(), 1))
    );
    assert_eq!(
        thrown(ProjectileKind::EnderPearl, "minecraft:diamond"),
        Some(("minecraft:diamond".into(), 1))
    );
    // Until it is given one, `getItem` is the kind's default item.
    let pearl = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
    assert_eq!(
        pearl.thrown_stack().map(|s| (s.item.to_string(), s.count)),
        Some(("minecraft:ender_pearl".into(), 1))
    );
}

/// `ThrownItemRenderer.extractRenderState` draws `getItem()`: a pearl
/// carrying a replaced stack is drawn as that stack (and a server
/// syncs it, it not being the default), while a plain pearl keeps its
/// kind's sprite.
#[test]
fn a_thrown_pearl_draws_and_syncs_the_stack_it_carries() {
    let plain = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
    assert_eq!(plain.drawn_item(), None);
    assert_eq!(plain.item_sprite(), Some("item/ender_pearl"));
    assert!(!plain.thrown_stack_differs_from_default());

    let mut pearl = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
    pearl.set_thrown_stack(&ItemStack::new("minecraft:diamond", 16));
    assert_eq!(
        pearl.drawn_item().map(|s| (s.item.to_string(), s.count)),
        Some(("minecraft:diamond".into(), 1))
    );
    assert!(pearl.thrown_stack_differs_from_default());

    // Carried but plain: the client's default, so nothing is synced.
    let mut plain_carried = Projectile::new(ProjectileKind::EnderPearl, Vec3::ZERO, None);
    plain_carried.set_thrown_stack(&ItemStack::new("minecraft:ender_pearl", 1));
    assert!(!plain_carried.thrown_stack_differs_from_default());
}

/// The same `getItem` drawing and sync for the other throwable kinds
/// that keep no sprite fallback here: an experience bottle and a mod's
/// thrown type fly as their kind's item until they carry another.
#[test]
fn a_thrown_bottle_and_mod_type_draw_the_stack_they_carry() {
    static BOLT: ThrownType = ThrownType {
        id: "ruby:bolt",
        item: "ruby:gem",
        damage: 2.0,
        slot: 0,
    };
    let drawn = |kind: ProjectileKind, carried: Option<&str>| {
        let mut p = Projectile::new(kind, Vec3::ZERO, None);
        if let Some(item) = carried {
            p.set_thrown_stack(&ItemStack::new(item, 1));
        }
        (
            p.drawn_item().map(|s| s.item.to_string()),
            p.thrown_stack_differs_from_default(),
        )
    };
    assert_eq!(
        drawn(ProjectileKind::ExperienceBottle, None),
        (Some("minecraft:experience_bottle".into()), false)
    );
    assert_eq!(
        drawn(ProjectileKind::ExperienceBottle, Some("minecraft:diamond")),
        (Some("minecraft:diamond".into()), true)
    );
    assert_eq!(
        drawn(ProjectileKind::Thrown(&BOLT), None),
        (Some("ruby:gem".into()), false)
    );
    assert_eq!(
        drawn(ProjectileKind::Thrown(&BOLT), Some("ruby:gem")),
        (Some("ruby:gem".into()), false)
    );
    assert_eq!(
        drawn(ProjectileKind::Thrown(&BOLT), Some("minecraft:diamond")),
        (Some("minecraft:diamond".into()), true)
    );
}
