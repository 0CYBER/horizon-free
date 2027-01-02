use super::*;
use crate::mobs::sensor_scan_tests::kind;
use crate::mobs::world::level_random;
use horizon_core::geometry::Vec3;
use horizon_world::loot::PackOverlay;
use std::sync::Arc;

fn mob(id: &str, species: Species) -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = id.into();
    k.species = species;
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}

/// A wolf's armor is the body slot, with the durability it lost; a
/// helmet beside it reads from the head slot.
#[test]
fn a_wolfs_slots_read_apart() {
    let mut wolf = mob("minecraft:wolf", Species::Wolf);
    wolf.extra.set_body(Some("minecraft:wolf_armor".into()));
    wolf.extra.set_body_damage(9);
    wolf.extra.set_slot_id(
        horizon_items::equipment::HEAD,
        Some("minecraft:iron_helmet".into()),
    );
    let body = slot_item(&wolf, "body").unwrap();
    let head = slot_item(&wolf, "head").unwrap();
    assert_eq!(
        (body.item.as_str(), body.damage),
        ("minecraft:wolf_armor", 9)
    );
    assert_eq!(head.item, "minecraft:iron_helmet");
    // The armor was put on by `Equippable`, so it always drops.
    assert_eq!(drop_chance(&wolf, "body"), 2.0);
}

/// A body item nothing equipped (a `/item replace ... armor.body` on a
/// zombie) drops by the default chance, as vanilla's unequipped slot.
#[test]
fn a_zombies_body_item_drops_by_the_default_chance() {
    let mut zombie = mob("minecraft:zombie", Species::Zombie);
    zombie.extra.set_body(Some("minecraft:iron_helmet".into()));
    assert_eq!(drop_chance(&zombie, "body"), DEFAULT_DROP_CHANCE);
    let body = slot_item(&zombie, "body").unwrap();
    assert_eq!(body.item, "minecraft:iron_helmet");
    assert!(slot_item(&zombie, "head").is_none());
}

/// `LivingEntity.dropExperience` and `Mob.dropCustomDeathLoot`: the
/// memory timer (`playerKilled`) awards experience and equipment even
/// when `LAST_DAMAGE_PLAYER` is gone (the player left).
#[test]
fn experience_and_equipment_follow_the_hurt_memory_not_the_player_entity() {
    let root = std::env::temp_dir().join(format!("horizon-guest-left-xp-{}", std::process::id()));
    std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let loot = LootData::load(&root, &PackOverlay::default(), &defaults).unwrap();
    let death = |player_killed| Death {
        loot: &loot,
        damage: None,
        player: None,
        player_killed,
        luck: 0.0,
        vehicle: None,
        mob_drops: true,
        world_seed: 0,
        raid_at: false,
        custom_data: None,
        scores: Default::default(),
        nbt: None,
    };
    let zombie = |helmet: bool| {
        let mut m = mob("minecraft:zombie", Species::Zombie);
        if helmet {
            m.extra.set_slot_id(
                horizon_items::equipment::HEAD,
                Some("minecraft:iron_helmet".into()),
            );
            m.extra.drop_chances = Some(Box::new([1.0; 8]));
        }
        m
    };
    let orbs = |out: &[Drop]| {
        out.iter()
            .filter(|d| matches!(d, Drop::Experience(_)))
            .count()
    };
    let helmet = |out: &[Drop]| {
        out.iter().any(|d| match d {
            Drop::Item(s) => s.item == "minecraft:iron_helmet",
            Drop::Stack(s) => &*s.item == "minecraft:iron_helmet",
            _ => false,
        })
    };

    let mut m = zombie(false);
    let (out, _) = die(
        &mut m,
        &death(true),
        &mut RandomSequences::default(),
        &mut level_random(7),
    );
    assert!(orbs(&out) > 0, "memory timer awards experience: {out:?}");

    let mut m = zombie(false);
    let (out, _) = die(
        &mut m,
        &death(false),
        &mut RandomSequences::default(),
        &mut level_random(7),
    );
    assert_eq!(orbs(&out), 0, "no timer, no experience: {out:?}");

    let mut m = zombie(true);
    let (out, _) = die(
        &mut m,
        &death(true),
        &mut RandomSequences::default(),
        &mut level_random(7),
    );
    assert!(helmet(&out), "memory timer drops equipment: {out:?}");

    let mut m = zombie(true);
    let (out, _) = die(
        &mut m,
        &death(false),
        &mut RandomSequences::default(),
        &mut level_random(7),
    );
    assert!(!helmet(&out), "no timer, no equipment: {out:?}");
}

/// The first chance a wolf stores (a helmet's guaranteed drop) keeps the 2.0 its worn body
/// armour had from `Equippable`, and leaves an empty slot at the default.
#[test]
fn storing_one_chance_keeps_the_worn_body_armours_guaranteed_drop() {
    let mut wolf = mob("minecraft:wolf", Species::Wolf);
    wolf.extra.set_body(Some("minecraft:wolf_armor".into()));
    crate::mobs::finalize::set_drop_chance(&mut wolf, horizon_items::equipment::HEAD, 2.0);
    assert_eq!(drop_chance(&wolf, "head"), 2.0);
    assert_eq!(drop_chance(&wolf, "body"), 2.0);
    assert_eq!(drop_chance(&wolf, "saddle"), DEFAULT_DROP_CHANCE);
}

/// A horse a dispenser saddled stores its chances, its empty body at the default; armour
/// a player puts on afterwards (`setItemSlotAndDropWhenKilled`) is still a guaranteed drop.
#[test]
fn armour_put_on_after_a_dispensed_saddle_stays_a_guaranteed_drop() {
    use horizon_items::equipment::{BODY, SADDLE};
    let mut horse = mob("minecraft:horse", Species::Horse);
    crate::mobs::finalize::set_drop_chance(&mut horse, SADDLE, 2.0);
    assert_eq!(drop_chance(&horse, "body"), DEFAULT_DROP_CHANCE);
    horse
        .extra
        .set_body(Some("minecraft:iron_horse_armor".into()));
    crate::mobs::finalize::guarantee_equipped_drop(&mut horse, BODY);
    assert_eq!(drop_chance(&horse, "body"), 2.0);
    assert_eq!(drop_chance(&horse, "saddle"), 2.0);
}

#[test]
fn preserved_equipment_drops_when_chance_exceeds_one() {
    let mut m = mob("minecraft:zombie", Species::Zombie);
    m.extra.set_slot_stack(
        horizon_items::equipment::HEAD,
        Some(crate::items::ItemStack::new("minecraft:iron_helmet", 1)),
    );
    m.extra.drop_chances = Some(Box::new([2.0; 8]));
    let drops = drop_preserved_equipment(&mut m);
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].item.as_ref(), "minecraft:iron_helmet");
    assert_eq!(m.extra.slot_stack(horizon_items::equipment::HEAD), None);
}

#[test]
fn a_huge_experience_multiplier_is_capped() {
    let mut creeper = mob("minecraft:creeper", Species::Creeper);
    Arc::make_mut(&mut creeper.kind).experience_multiplier = f64::MAX;
    assert_eq!(base_experience(&mut creeper), MAX_EXPERIENCE_REWARD);
    let mut normal = mob("minecraft:creeper", Species::Creeper);
    Arc::make_mut(&mut normal.kind).experience_multiplier = 2.5;
    assert_eq!(base_experience(&mut normal), 12);
}
