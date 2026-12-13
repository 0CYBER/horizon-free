//! The `minecraft:attributes` effects of a mob's enchanted gear
//! (`EnchantmentHelper.forEachModifier`, through `collectEquipmentChanges`)
//! reach what reads the attributes: Respiration's `oxygen_bonus` in
//! `LivingEntity.decreaseAirSupply`, Depth Strider's
//! `water_movement_efficiency` in `LivingEntity.travelInWater`
//! (horizon-rust/horizon#20780).
use super::*;
use horizon_items::equipment::{FEET, HEAD};
use horizon_world::registry::BlockRegistry;
use std::sync::Arc;

/// Stone at y 63 and water from 64 to 66 over x and z -4..4.
fn pool(world: &mut crate::world::World, registry: &BlockRegistry) {
    let stone = registry.default_state("minecraft:stone").unwrap();
    let water = registry.default_state("minecraft:water").unwrap();
    for cx in -1..1 {
        for cz in -1..1 {
            world
                .chunks
                .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
        }
    }
    for x in -4..4 {
        for z in -4..4 {
            world.set(x, 63, z, stone).unwrap();
            for y in 64..67 {
                world.set(x, y, z, water).unwrap();
            }
        }
    }
}

/// A pillager (not undead, so it drowns) on the pool's floor, wearing `gear`
/// (slot, item, enchantment, level) if any as a loot table equips it (a plain
/// item, its enchantment in the gear store), its gear's modifiers collected as
/// the server's equipment pass does.
fn pillager(
    w: &MobWorld,
    types: &crate::mobs::MobTypes,
    gear: Option<(usize, &str, &str, u32)>,
) -> Mob {
    let kind = Arc::new(types.types["minecraft:pillager"].clone());
    let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    m.no_ai = true;
    m.random = horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(3));
    let vanilla = crate::test_fixtures::vanilla().expect("vanilla data");
    let defaults = horizon_world::item_defaults::read(&vanilla.root).unwrap();
    let enchantments = crate::enchant::Enchantments::load(&vanilla.root, &defaults).unwrap();
    if let Some((slot, item, enchantment, level)) = gear {
        crate::mobs::finalize::set_item(&mut m, slot, item);
        crate::mobs::finalize::set_slot_enchantments(
            &mut m,
            slot,
            vec![(Arc::from(enchantment), level)],
        );
    }
    let worn = crate::mobs::finalize::worn_equipment(&m);
    m.extra
        .live
        .collect_equipment_changes(
            w.attributes,
            &m.kind.id,
            worn.as_ref().unwrap_or(&m.extra.equipment),
            w.items.expect("the test world's items"),
            &enchantments,
            Vec::new,
        )
        .unwrap();
    m
}

/// `decreaseAirSupply`: under water an unenchanted pillager loses one air a
/// tick, and one in a Respiration III helmet (`oxygen_bonus` 3) keeps it on a
/// draw of at least 1/4, three ticks in four on average.
#[test]
#[ignore = "daily"]
fn a_respiration_helmet_spares_a_drowning_mobs_air() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let ran = crate::mobs::world::with_built_test_world(&[], pool, |w, types| {
        let air_after = |mut m: Mob, level: &mut crate::health::DamageLevel<'_>| {
            let mut events = Vec::new();
            for _ in 0..100 {
                base_tick(&mut m, w, level, &mut events);
            }
            assert!(m.fluids.eye_in_water, "the pillager is under water");
            m.air
        };
        let plain = pillager(w, types, None);
        assert_eq!(plain.max_air_supply(), 300);
        assert_eq!(air_after(plain, level), 200, "one air a tick");
        let helmet = pillager(
            w,
            types,
            Some((HEAD, "minecraft:iron_helmet", "minecraft:respiration", 3)),
        );
        assert_eq!(
            helmet.live_attribute(w.attributes, "minecraft:oxygen_bonus", 0.0),
            3.0
        );
        let air = air_after(helmet, level);
        // 100 draws kept with probability 3/4: about 25 air lost.
        assert!(
            (260..=290).contains(&air),
            "about 25 air lost, not {}",
            300 - air
        );
    });
    assert!(ran, "the vanilla test resources must be available");
}

/// `decreaseAirSupply` reads `oxygen_bonus` through `getAttribute`
/// (`AttributeMap.getInstance`): the first tick an unenchanted pillager loses
/// air under water creates the instance at its base value, so the save gains a
/// `minecraft:oxygen_bonus` entry of 0.0 that a reload keeps, while a pillager
/// that has not lost air has no such entry.
#[test]
#[ignore = "daily"]
fn a_drowning_mob_gains_a_saved_oxygen_bonus_entry() {
    use horizon_client_core::nbt_value::{float, text};
    use horizon_core::nbt::Tag;
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let ran = crate::mobs::world::with_built_test_world(&[], pool, |w, types| {
        let saved_oxygen = |m: &Mob| {
            let mut list = Vec::new();
            m.extra.live.save_into(&mut list);
            list.into_iter()
                .find(|e| text(e.get("id")).as_deref() == Some("minecraft:oxygen_bonus"))
        };
        let dry = pillager(w, types, None);
        assert!(
            saved_oxygen(&dry).is_none(),
            "no air lost, no oxygen_bonus entry"
        );

        let mut mob = pillager(w, types, None);
        let mut events = Vec::new();
        for _ in 0..10 {
            base_tick(&mut mob, w, level, &mut events);
        }
        assert!(mob.fluids.eye_in_water, "the pillager is under water");
        assert!(mob.air < 300, "the pillager lost air: {}", mob.air);
        let entry = saved_oxygen(&mob).expect("losing air created the saved oxygen_bonus entry");
        assert_eq!(float(entry.get("base")), Some(0.0));

        // The entry survives a save and reload.
        let mut reloaded = crate::living_attributes::LivingAttributes::default();
        reloaded.load(Some(&Tag::List(vec![entry])), |_| true);
        assert_eq!(
            reloaded.read(
                w.attributes,
                &mob.kind.id,
                "minecraft:oxygen_bonus",
                horizon_world::attribute_map::ValueKind::Computed,
                Vec::new,
            ),
            Some(0.0),
        );
        let mut list = Vec::new();
        reloaded.save_into(&mut list);
        let entry = list
            .iter()
            .find(|e| text(e.get("id")).as_deref() == Some("minecraft:oxygen_bonus"))
            .expect("the reloaded entry is saved again");
        assert_eq!(float(entry.get("base")), Some(0.0));
    });
    assert!(ran, "the vanilla test resources must be available");
}

/// `travelInWater`: a pillager on the floor of a pool in Depth Strider III
/// boots (`water_movement_efficiency` 1) swims at its own speed with the
/// 0.546 slowdown, where an unenchanted one takes the water's 0.02 and its
/// type's 0.8.
#[test]
#[ignore = "daily"]
fn depth_strider_boots_speed_a_mob_through_water() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let ran = crate::mobs::world::with_built_test_world(&[], pool, |w, types| {
        let stride = |mut m: Mob, level: &mut crate::health::DamageLevel<'_>| {
            let mut events = Vec::new();
            m.update_fluids(w, &mut events);
            assert!(m.fluids.in_water, "the pillager is in the water");
            m.on_ground = true;
            m.ai.speed = 0.23;
            m.travel(w, level, Vec3::new(0.0, 0.0, 1.0), &mut events);
            m.velocity.z
        };
        let plain = stride(pillager(w, types, None), level);
        let expected = f64::from(0.02f32) * f64::from(0.8f32);
        assert!((plain - expected).abs() < 1e-6, "unenchanted: {plain}");
        let boots = pillager(
            w,
            types,
            Some((FEET, "minecraft:iron_boots", "minecraft:depth_strider", 3)),
        );
        assert_eq!(
            boots.live_attribute(w.attributes, "minecraft:water_movement_efficiency", 0.0),
            1.0
        );
        let strider = stride(boots, level);
        let expected = f64::from(0.23f32) * f64::from(0.546_000_06_f32);
        assert!(
            (strider - expected).abs() < 1e-6,
            "Depth Strider III: {strider}"
        );
    });
    assert!(ran, "the vanilla test resources must be available");
}
