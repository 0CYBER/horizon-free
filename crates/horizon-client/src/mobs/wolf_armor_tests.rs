//! A wolf's body armour: a hit the armour does not take still wears it
//! (`Wolf.hurtArmor`), and a piece that breaks goes out as the body slot's
//! break event, which each client answers with `LivingEntity.breakItem`.
use super::*;
use crate::mobs::sensor_scan_tests::kind;
use crate::mobs::{DamageKind, Who};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

fn wolf() -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:wolf".into();
    k.species = Species::Wolf;
    let mut m = Mob::new(7, kind, Vec3::ZERO, 0.0);
    m.extra.set_body(Some("minecraft:wolf_armor".into()));
    m
}

fn thorns() -> Damage {
    Damage {
        kind: DamageKind::Thorns,
        attacker: Some(Who::Player),
        from: None,
        attacker_species: None,
        direct: false,
        direct_on_fire: false,
    }
}

/// The wear `LivingEntity.doHurtEquipment` owes, before it divides it.
fn owed(m: &Mob) -> Option<f32> {
    m.outbox.iter().find_map(|e| match e {
        MobEvent::ArmorHurt { amount, .. } => Some(*amount),
        _ => None,
    })
}

/// `Wolf.actuallyHurt` takes a `#bypasses_wolf_armor` hit itself, but
/// `LivingEntity.actuallyHurt` still asks `getDamageAfterArmorAbsorb`, and
/// `Wolf.hurtArmor` hands `doHurtEquipment` the body slot: 24 thorns wear the
/// piece by `max(1, 24 / 4) = 6`, and the wolf keeps the hit on its health.
/// The wear is on the piece before the hit returns, as vanilla's
/// `doHurtEquipment` runs inside `actuallyHurt`.
/// A hit the armour does take skips that: `Wolf.actuallyHurt` wears it by
/// `ceil(damage)` itself.
#[test]
fn a_thorns_hit_wears_the_body_piece_it_does_not_absorb() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = wolf();
    let before = m.health;
    assert!(m.damage(level, 24.0, thorns()), "the hit landed");
    assert_eq!(m.extra.body_damage(), 6, "max(1, 24 / 4)");
    assert_eq!(
        owed(&m),
        None,
        "the host owes nothing at the end of the tick"
    );
    assert!(m.health < before, "the wolf took the hit: {}", m.health);

    let mut m = wolf();
    assert!(m.damage(level, 24.0, Damage::of(DamageKind::MobAttack)));
    assert_eq!(m.extra.body_damage(), 24, "ceil(24) on the armour itself");
    assert_eq!(
        owed(&m),
        None,
        "the armour took it, so hurtArmor is not asked"
    );
}

/// The wear a hit owes is on the piece before the next hit reads the slot:
/// 60 of 64 points and a thorns hit's six break it, so the bigger hit that
/// follows in the same tick — inside the hurt cooldown, it only adds the
/// difference — lands on the wolf instead of on armour that is gone.
#[test]
fn a_wear_that_breaks_the_piece_is_on_it_before_the_next_hit() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = wolf();
    m.health = 40.0;
    m.extra.set_body_damage(60);
    assert!(m.damage(level, 24.0, thorns()), "the thorns hit landed");
    assert_eq!(m.extra.body_id(), None, "60 + max(1, 24 / 4) breaks it");
    let before = m.health;
    assert!(
        m.damage(level, 40.0, Damage::of(DamageKind::MobAttack)),
        "the second hit of the tick landed"
    );
    assert!(
        m.health < before,
        "no armour is left to absorb it: {} -> {}",
        before,
        m.health
    );
}

/// `ItemStack.hurtAndBreak` at the piece's maximum calls
/// `LivingEntity.onEquippedItemBroken`, which reports
/// `entityEventForEquipmentBreak(BODY)` — 65 — with the stack that broke,
/// instead of a raw break sound: each client's `breakItem` plays it at 0.8
/// volume and 0.8–1.2 pitch, gated on silence, and throws five crumbs.
#[test]
fn a_broken_body_piece_sends_the_body_break_event() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = wolf();
    m.extra.set_body_damage(63);
    assert!(
        m.damage(level, 1.0, Damage::of(DamageKind::MobAttack)),
        "the hit landed"
    );
    assert_eq!(m.extra.body_id(), None, "the piece broke");
    assert_eq!(m.extra.body_damage(), 0);
    let events: Vec<_> = m
        .outbox
        .iter()
        .filter(|e| {
            matches!(
                e,
                MobEvent::EquipmentBroke {
                    mob: 7,
                    slot: horizon_core::equipment_slot::EquipmentSlot::Body,
                    stack,
                    at: [0.0, 0.0, 0.0],
                } if &*stack.item == "minecraft:wolf_armor"
            )
        })
        .collect();
    assert_eq!(
        events.len(),
        1,
        "the body slot's break event: {:?}",
        m.outbox
    );
    assert!(
        !m.outbox
            .iter()
            .any(|e| matches!(e, MobEvent::Sound("item.wolf_armor.break", ..))),
        "no raw break sound: {:?}",
        m.outbox
    );
}

/// `Wolf.hurtArmor` -> `doHurtEquipment` has no `Crackiness` check: a thorns
/// hit that wears the piece past the 95% step (4 of 64 points) plays no crack
/// sound, which only the absorbed branch of `Wolf.actuallyHurt` plays.
#[test]
fn a_hit_the_armour_does_not_take_cracks_it_silently() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = wolf();
    assert!(m.damage(level, 24.0, thorns()), "the hit landed");
    assert_eq!(m.extra.body_damage(), 6, "past the first crack step");
    assert!(
        !m.outbox.iter().any(|e| matches!(
            e,
            MobEvent::Sound("item.wolf_armor.crack", ..)
                | MobEvent::SourcedSound("item.wolf_armor.crack", ..)
        )),
        "no crack sound: {:?}",
        m.outbox
    );
}

/// `Wolf.actuallyHurt` compares the crackiness before `hurtAndBreak` with the
/// slot's after: a hit that breaks a piece already past a crack step drops it
/// to `NONE`, so the crack sound and twenty scutes still play, after the
/// break event `hurtAndBreak` reports.
#[test]
fn a_hit_that_breaks_a_cracked_piece_still_cracks() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = wolf();
    m.health = 40.0;
    m.extra.set_body_damage(10);
    assert!(
        m.damage(level, 60.0, Damage::of(DamageKind::MobAttack)),
        "the hit landed"
    );
    assert_eq!(m.extra.body_id(), None, "10 + 60 breaks it");
    let break_at = m
        .outbox
        .iter()
        .position(|e| matches!(e, MobEvent::EquipmentBroke { .. }))
        .expect("the body slot's break event");
    let crack_at = m
        .outbox
        .iter()
        .position(|e| {
            matches!(
                e,
                MobEvent::Sound("item.wolf_armor.crack", ..)
                    | MobEvent::SourcedSound("item.wolf_armor.crack", ..)
            )
        })
        .unwrap_or_else(|| panic!("crackiness fell from LOW to NONE: {:?}", m.outbox));
    assert!(
        break_at < crack_at,
        "hurtAndBreak reports the break before actuallyHurt reads the emptied slot"
    );
    assert!(
        m.outbox.iter().any(|e| matches!(
            e,
            MobEvent::ItemParticles {
                item: "minecraft:armadillo_scute",
                count: 20,
                ..
            }
        )),
        "twenty scutes: {:?}",
        m.outbox
    );
}

/// A pristine piece broken by one hit reads `NONE` before and after, so no
/// crackiness change plays: silent, and no scutes.
#[test]
fn a_hit_that_breaks_a_pristine_piece_does_not_crack() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = wolf();
    m.health = 40.0;
    assert!(
        m.damage(level, 64.0, Damage::of(DamageKind::MobAttack)),
        "the hit landed"
    );
    assert_eq!(m.extra.body_id(), None, "64 breaks a pristine piece");
    assert!(
        !m.outbox.iter().any(|e| matches!(
            e,
            MobEvent::Sound("item.wolf_armor.crack", ..)
                | MobEvent::SourcedSound("item.wolf_armor.crack", ..)
                | MobEvent::ItemParticles {
                    item: "minecraft:armadillo_scute",
                    ..
                }
        )),
        "no crackiness change: {:?}",
        m.outbox
    );
}

/// `#bypasses_wolf_armor` leaves freeze and dry-out to the wolf's health,
/// while the untyped `generic` is in no bypass tag and a `MobAttack` alike is
/// taken by the armour whole. The wear a bypassed hit leaves follows
/// `LivingEntity.hurtArmor`'s own gate: freeze is in `#bypasses_armor`, so
/// `getDamageAfterArmorAbsorb` never asks and the piece keeps whole; dry-out
/// is not, so it wears `max(1, 8 / 4)`.
#[test]
fn freeze_and_dry_out_bypass_the_armour_but_generic_does_not() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    for (kind, worn) in [(DamageKind::Freeze, 0), (DamageKind::DryOut, 2)] {
        let mut m = wolf();
        m.health = 20.0;
        assert!(m.damage(level, 8.0, Damage::of(kind)), "the hit landed");
        assert!(m.health < 20.0, "{kind:?} reached the health: {}", m.health);
        assert_eq!(m.extra.body_damage(), worn, "{kind:?} wear");
    }
    let mut m = wolf();
    m.health = 20.0;
    assert!(
        m.damage(level, 8.0, Damage::of(DamageKind::Generic)),
        "the hit landed"
    );
    assert_eq!(m.health, 20.0, "the armour took the generic hit whole");
    assert_eq!(m.extra.body_damage(), 8, "ceil(8) on the armour itself");
    // The invulnerability bypasses and a named type in the wolf-armor tag are
    // never absorbed either.
    for kind in [
        DamageKind::OutOfWorld,
        DamageKind::GenericKill,
        DamageKind::Named(crate::mobs::NamedDamage::new(
            "example:acid",
            crate::mobs::NamedDamage::BYPASSES_WOLF_ARMOR,
        )),
    ] {
        assert!(
            !super::armor_absorbs(&wolf(), &Damage::of(kind)),
            "{kind:?} bypasses the armour"
        );
    }
    assert!(
        super::armor_absorbs(&wolf(), &Damage::of(DamageKind::MobAttack)),
        "an ordinary hit is absorbed"
    );
}

/// A `generic` hit past the `i32` cap is absorbed now that it bypasses
/// nothing, so its `ceil` saturates at `i32::MAX`: already-worn armour must
/// break on it, not overflow `before + amount` (a debug panic).
#[test]
fn a_huge_absorbed_hit_breaks_the_armour_instead_of_overflowing() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = wolf();
    m.health = 20.0;
    m.extra.set_body_damage(1);
    assert!(
        m.damage(level, 2147483648.0, Damage::of(DamageKind::Generic)),
        "the hit landed"
    );
    assert_eq!(m.extra.body_id(), None, "the piece breaks");
    assert_eq!(m.health, 20.0, "the armour took the hit whole");
}

/// `Wolf.getHurtSound` is `WOLF_ARMOR_DAMAGE` while the armour takes the hit,
/// and `makeSound` plays it on the wolf's own `getSoundSource()`: NEUTRAL,
/// though the `item.` name alone would put it on PLAYERS.
#[test]
fn the_armour_damage_sound_plays_on_the_wolfs_own_source() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut m = wolf();
    assert!(m.damage(level, 2.0, Damage::of(DamageKind::MobAttack)));
    let damage: Vec<_> = m
        .outbox
        .iter()
        .filter_map(|e| match e {
            MobEvent::SourcedSound("item.wolf_armor.damage", source, ..) => Some(*source),
            _ => None,
        })
        .collect();
    assert_eq!(
        damage,
        [mod_api::SoundSource::Neutral],
        "the hurt sound: {:?}",
        m.outbox
    );
}
