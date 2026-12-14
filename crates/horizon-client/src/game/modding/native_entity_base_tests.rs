//! Unit tests for unified vanilla `Entity` base-state reads and writes across
//! every entity kind (`native_entity_base.rs`).
#![cfg(test)]

use super::boats::Boat;
use super::commands::OtherEntity;
use super::dragon::Crystal;
use super::execution_role::ExecutionRole;
use super::fishing::Hook;
use super::leads::Knot;
use super::minecarts::{CartKind, Minecart};
use super::native_entity_refs::tests::with_game;
use horizon_client::entities::{ArmorStand, ItemEntity};
use horizon_client::items::ItemStack;
use horizon_client::motion::PlayerMotion;
use horizon_client::projectiles::{Projectile, ProjectileKind};
use horizon_core::geometry::Vec3;
use horizon_core::position::BlockPos;
use horizon_protocol::connection::Pipe;
use mod_api::{EntityRef, WorldEpoch};

fn round_trip_base_state(game: &mut super::Game<'_>, entity: EntityRef, label: &str) {
    assert_eq!(
        entity.fire_ticks(game),
        Some(0),
        "{label} initial fire_ticks"
    );
    assert_eq!(
        entity.is_on_fire(game),
        Some(false),
        "{label} initial is_on_fire"
    );
    assert_eq!(
        entity.fire_immune(game),
        Some(false),
        "{label} initial fire_immune"
    );
    assert_eq!(
        entity.is_silent(game),
        Some(false),
        "{label} initial is_silent"
    );
    assert_eq!(entity.glowing(game), Some(false), "{label} initial glowing");
    assert_eq!(
        entity.no_gravity(game),
        Some(false),
        "{label} initial no_gravity"
    );
    assert_eq!(
        entity.permanently_invulnerable(game),
        Some(false),
        "{label} initial invulnerable"
    );

    assert!(
        entity.set_remaining_fire_ticks(game, 45),
        "{label} set fire"
    );
    assert_eq!(entity.fire_ticks(game), Some(45), "{label} read fire");
    assert_eq!(entity.is_on_fire(game), Some(true), "{label} burning");
    assert!(entity.clear_fire(game), "{label} clear fire");
    assert_eq!(entity.fire_ticks(game), Some(0), "{label} cleared fire");
    assert_eq!(entity.is_on_fire(game), Some(false), "{label} not burning");
    assert!(
        entity.set_remaining_fire_ticks(game, -10),
        "{label} negative fire"
    );
    assert!(entity.clear_fire(game), "{label} clear keeps negative");
    assert_eq!(entity.fire_ticks(game), Some(-10), "{label} kept negative");
    assert!(entity.set_remaining_fire_ticks(game, 30), "{label} relight");
    assert!(entity.extinguish_fire(game), "{label} extinguish");
    assert_eq!(entity.fire_ticks(game), Some(0), "{label} extinguished");

    assert!(entity.set_silent(game, true), "{label} set silent");
    assert_eq!(entity.is_silent(game), Some(true), "{label} read silent");
    assert!(entity.set_silent(game, false), "{label} unset silent");
    assert_eq!(
        entity.is_silent(game),
        Some(false),
        "{label} read silent false"
    );

    assert!(entity.set_glowing(game, true), "{label} set glowing");
    assert_eq!(entity.glowing(game), Some(true), "{label} read glowing");
    assert!(entity.set_glowing(game, false), "{label} unset glowing");
    assert_eq!(
        entity.glowing(game),
        Some(false),
        "{label} read glowing false"
    );

    assert!(entity.set_no_gravity(game, true), "{label} set no_gravity");
    assert_eq!(
        entity.no_gravity(game),
        Some(true),
        "{label} read no_gravity"
    );
    assert!(
        entity.set_no_gravity(game, false),
        "{label} unset no_gravity"
    );
    assert_eq!(
        entity.no_gravity(game),
        Some(false),
        "{label} read no_gravity false"
    );

    assert!(
        entity.set_invulnerable(game, true),
        "{label} set invulnerable"
    );
    assert_eq!(
        entity.permanently_invulnerable(game),
        Some(true),
        "{label} read invulnerable"
    );
    assert!(
        entity.set_invulnerable(game, false),
        "{label} unset invulnerable"
    );
    assert_eq!(
        entity.permanently_invulnerable(game),
        Some(false),
        "{label} read invulnerable false"
    );
}

#[test]
#[ignore = "daily"]
fn base_state_round_trips_for_non_mob_entity_families() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());

        // Boat
        game.boats
            .push(Boat::new(100, "oak".into(), Vec3::ZERO, 0.0));
        let boat = game.entity(100).unwrap();
        round_trip_base_state(game, boat, "boat");

        // Minecart
        game.carts
            .push(Minecart::new(101, CartKind::Rideable, Vec3::ZERO));
        let cart = game.entity(101).unwrap();
        round_trip_base_state(game, cart, "minecart");

        // Projectile (snowball)
        game.add_projectile(Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None));
        let snowball_id = game.creatures.projectiles.last().unwrap().id;
        let snowball = game.entity(snowball_id).unwrap();
        round_trip_base_state(game, snowball, "snowball");

        // Marker (OtherEntity kept as saved data)
        game.others.push(OtherEntity {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 102,
            kind: "minecraft:marker".into(),
            position: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            item_transformation: None,
            interaction: None,
            knot_check: None,
            eye: None,
        });
        let marker = game.entity(102).unwrap();
        round_trip_base_state(game, marker, "marker");

        // Dropped item and armor stand
        game.dropped.push(ItemEntity::new(
            103,
            ItemStack::new("minecraft:stone", 1),
            Vec3::ZERO,
            Vec3::ZERO,
            0.0,
        ));
        let item = game.entity(103).unwrap();
        round_trip_base_state(game, item, "item");

        game.armor_stands
            .push(ArmorStand::new(104, Vec3::ZERO, 0.0));
        let stand = game.entity(104).unwrap();
        round_trip_base_state(game, stand, "armor_stand");

        // Fishing bobber (Hook)
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);
        let hook = Hook::remote(105, Vec3::ZERO, [1, 2, 3, 4]);
        game.hook.put_back(hook);
        let bobber = game.entity(105).unwrap();
        round_trip_base_state(game, bobber, "fishing_bobber");

        // Natural leash knot (Knot)
        game.resident_entities.knots.push(Knot {
            attachment_lifetime: Default::default(),
            id: 106,
            join: Default::default(),
            fence: [0, 64, 0],
            base: Default::default(),
        });
        game.persist.uuids.insert(106, [5, 6, 7, 8]);
        let knot = game.entity(106).unwrap();
        round_trip_base_state(game, knot, "leash_knot");

        // Verify /data get reflects knot base state
        assert!(knot.set_remaining_fire_ticks(game, 17));
        assert!(knot.set_silent(game, true));
        assert!(knot.set_glowing(game, true));
        assert!(knot.set_no_gravity(game, true));
        assert!(knot.set_invulnerable(game, true));
        let nbt = horizon_core::nbt::Tag::Compound(game.entity_nbt(knot).unwrap());
        assert_eq!(horizon_client::save::number(nbt.get("Fire")), Some(17));
        assert!(horizon_client::entity_nbt::flag(&nbt, "Silent"));
        assert!(horizon_client::entity_nbt::flag(&nbt, "Glowing"));
        assert!(horizon_client::entity_nbt::flag(&nbt, "NoGravity"));
        assert!(horizon_client::entity_nbt::flag(&nbt, "Invulnerable"));
    });
}

#[test]
#[ignore = "daily"]
fn fire_immunity_and_never_burns_match_vanilla_types() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());

        // WitherSkull and ShulkerBullet: not fire immune, yet never burn.
        game.add_projectile(Projectile::new(
            ProjectileKind::WitherSkull { dangerous: false },
            Vec3::ZERO,
            None,
        ));
        let skull = game.entity(game.creatures.projectiles[0].id).unwrap();
        assert_eq!(skull.fire_immune(game), Some(false));
        assert!(skull.set_remaining_fire_ticks(game, 50));
        assert_eq!(skull.fire_ticks(game), Some(50));
        assert_eq!(skull.is_on_fire(game), Some(false));

        game.add_projectile(Projectile::new(
            ProjectileKind::ShulkerBullet {
                target: None,
                dir: Some(1),
                steps: 0,
                delta: [0.0; 3],
                seed: 0,
            },
            Vec3::ZERO,
            None,
        ));
        let bullet = game.entity(game.creatures.projectiles[1].id).unwrap();
        assert_eq!(bullet.fire_immune(game), Some(false));
        assert!(bullet.set_remaining_fire_ticks(game, 50));
        assert_eq!(bullet.fire_ticks(game), Some(50));
        assert_eq!(bullet.is_on_fire(game), Some(false));

        // EndCrystal: fire immune, preserves i32 fire_ticks in memory, clamps to Short on save.
        game.crystals.push(Crystal::new(110, Vec3::ZERO, true, 0));
        let crystal = game.entity(110).unwrap();
        assert_eq!(crystal.fire_immune(game), Some(true));
        assert!(crystal.set_remaining_fire_ticks(game, 40_000));
        assert_eq!(crystal.fire_ticks(game), Some(40_000));
        assert_eq!(crystal.is_on_fire(game), Some(false));
        let crystal_nbt = game.crystals[0].to_nbt([1, 2, 3, 4], None);
        assert_eq!(
            horizon_client::save::number(crystal_nbt.get("Fire")),
            Some(i64::from(i16::MAX))
        );

        // Primed TNT: fire immune.
        game.add_primed_tnt(BlockPos::new(0, 64, 0), 0.0, 80, None, None);
        let tnt = game.entity(game.tnts[0].id).unwrap();
        assert_eq!(tnt.fire_immune(game), Some(true));
        assert!(tnt.set_remaining_fire_ticks(game, 40));
        assert_eq!(tnt.is_on_fire(game), Some(false));

        // Netherite item: fire immune.
        game.dropped.push(ItemEntity::new(
            111,
            ItemStack::new("minecraft:netherite_ingot", 1),
            Vec3::ZERO,
            Vec3::ZERO,
            0.0,
        ));
        let netherite = game.entity(111).unwrap();
        assert_eq!(netherite.fire_immune(game), Some(true));
        assert!(netherite.set_remaining_fire_ticks(game, 40));
        assert_eq!(netherite.is_on_fire(game), Some(false));

        // EnderDragon and EnderDragonPart: dragon owns state, parts read defaults and refuse writes.
        let mut dragon = super::dragon::Dragon::new(Vec3::new(0.0, 80.0, 0.0), 0.0, 0);
        dragon.id = 200;
        game.dragon.replace(dragon);
        let dragon_ref = game.entity(200).unwrap();
        assert_eq!(dragon_ref.fire_immune(game), Some(true));
        assert!(dragon_ref.set_glowing(game, true));
        assert_eq!(dragon_ref.glowing(game), Some(true));

        let part_ref = game.entity(201).unwrap();
        assert_eq!(part_ref.fire_immune(game), Some(true));
        assert_eq!(part_ref.is_on_fire(game), Some(false));
        assert_eq!(part_ref.fire_ticks(game), Some(0));
        assert_eq!(part_ref.is_silent(game), Some(false));
        assert_eq!(part_ref.glowing(game), Some(false));
        assert_eq!(part_ref.no_gravity(game), Some(false));
        assert_eq!(part_ref.permanently_invulnerable(game), Some(false));
        assert!(!part_ref.set_remaining_fire_ticks(game, 10));
        assert!(!part_ref.set_silent(game, true));
        assert!(!part_ref.set_glowing(game, true));
        assert!(!part_ref.set_no_gravity(game, true));
        assert!(!part_ref.set_invulnerable(game, true));
        assert!(!part_ref.clear_fire(game));
        assert!(!part_ref.extinguish_fire(game));
    });
}

#[test]
#[ignore = "daily"]
fn stale_handles_and_client_side_refuse_server_base_state() {
    with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.boats
            .push(Boat::new(120, "oak".into(), Vec3::ZERO, 0.0));
        let boat = game.entity(120).unwrap();
        let stale = EntityRef::new(WorldEpoch::new(boat.epoch().get() + 1), boat.id());

        assert_eq!(stale.fire_ticks(game), None);
        assert_eq!(stale.is_on_fire(game), None);
        assert_eq!(stale.fire_immune(game), None);
        assert_eq!(stale.is_silent(game), None);
        assert_eq!(stale.glowing(game), None);
        assert_eq!(stale.no_gravity(game), None);
        assert_eq!(stale.permanently_invulnerable(game), None);
        assert!(!stale.set_remaining_fire_ticks(game, 10));
        assert!(!stale.clear_fire(game));
        assert!(!stale.extinguish_fire(game));
        assert!(!stale.set_silent(game, true));
        assert!(!stale.set_glowing(game, true));
        assert!(!stale.set_no_gravity(game, true));
        assert!(!stale.set_invulnerable(game, true));

        // Client side: server-only reads return None, writes return false.
        game.options.execution_role = ExecutionRole::Client;
        game.options.dedicated = None;
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "BaseStateClient").unwrap();
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.entity_id = 7;
        remote.profile = 42;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.spawn_entity(15, 15, "minecraft:pig", [2.0, 0.0, 0.0], [0.0; 3]);

        let local = game.entity(7).unwrap();
        let pig = game.entity(15).unwrap();

        assert_eq!(local.is_on_fire(game), Some(false));
        game.remote.as_mut().unwrap().own_on_fire = true;
        assert_eq!(local.is_on_fire(game), Some(true));
        assert_eq!(pig.is_on_fire(game), None);

        for entity in [local, pig] {
            assert_eq!(entity.fire_ticks(game), None);
            assert_eq!(entity.fire_immune(game), None);
            assert_eq!(entity.is_silent(game), None);
            assert_eq!(entity.glowing(game), None);
            assert_eq!(entity.no_gravity(game), None);
            assert_eq!(entity.permanently_invulnerable(game), None);
            assert!(!entity.set_remaining_fire_ticks(game, 10));
            assert!(!entity.set_silent(game, true));
            assert!(!entity.set_glowing(game, true));
            assert!(!entity.set_no_gravity(game, true));
            assert!(!entity.set_invulnerable(game, true));
        }
    });
}
