// Included as fishing's child so fixtures can construct its private hook state.
use super::*;
use horizon_client::{mobs::Mob, motion::PlayerMotion};

/// `Projectile.canHitEntity`, as `FishingHook.checkCollision` applies it:
/// a hook cannot hit an entity sharing its owner's root vehicle
/// (`Entity.isPassengerOfSameVehicle`). A cow riding the same boat as the
/// angler is passed through, where the same cow on foot is hooked.
#[test]
#[ignore = "daily"]
fn a_flying_hook_skips_a_fellow_passenger_of_the_anglers_root_vehicle() {
    mod_platform::testing::with_mods(Default::default(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.offhand = Some(ItemStack::new("minecraft:fishing_rod", 1));
            // The angler rides boat 50; the cow shares that root vehicle.
            game.riding = Some(50);
            game.boats.push(super::super::boats::Boat::new(
                50,
                "oak".into(),
                Vec3::new(1.6, 64.0, 0.5),
                0.0,
            ));
            let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            let mut rider = Mob::new(60, cow, Vec3::new(1.6, 64.0, 0.5), 0.0);
            rider.extra.mount = Some(50);
            game.mobs.push(rider);
            game.hook.put_back(cast_hook());
            game.tick_fishing();
            let cast = |game: &mut Game<'_>| {
                let h = game.hook.as_mut().expect("the cast hook");
                h.position = Vec3::new(1.0, 65.0, 0.5);
                h.previous = h.position;
                h.velocity = Vec3::new(1.0, 0.0, 0.0);
                h.state = State::Flying;
                h.left_owner = false;
                h.tick_count = 0;
                h.on_ground = false;
            };
            assert_eq!(
                game.hook.as_ref().unwrap().hooked_in(),
                None,
                "a fellow passenger of the angler's boat is not hooked"
            );
            // The same cow, on foot, is in the hook's path and is hooked.
            game.mobs
                .iter_mut()
                .find(|m| m.id == 60)
                .unwrap()
                .extra
                .mount = None;
            cast(game);
            game.tick_fishing();
            assert_eq!(game.hook.as_ref().unwrap().hooked_in(), Some(60));
        });
    });
}

/// A cast in flight at the cow's height, heading east into it.
fn cast_hook() -> Hook {
    Hook {
        uuid: [0; 4],
        attachment_lifetime: Default::default(),
        join: horizon_client::join_seq::JoinSeq::UNJOINED,
        caster: None,
        caster_generation: horizon_client::join_seq::JoinSeq::UNJOINED,
        id: 999,
        position: Vec3::new(1.0, 65.0, 0.5),
        previous: Vec3::new(1.0, 65.0, 0.5),
        velocity: Vec3::new(1.0, 0.0, 0.0),
        state: State::Flying,
        left_owner: false,
        last_deflected_by: None,
        needs_sync: false,
        tick_count: 0,
        life: 0,
        on_ground: false,
        nibble: 0,
        time_until_lured: 0,
        time_until_hooked: 0,
        fish_angle: 0.0,
        out_of_water: 0,
        open_water: true,
        luck: 0,
        lure: 0,
        medium: None,
        lerp: HookLerp::default(),
        base: Default::default(),
        random: EntityRandom::own(LegacyRandom::new(42)),
    }
}

/// `FishingHook.canHitEntity` exempts a live `ItemEntity` from
/// `Projectile.canHitEntity`'s root-vehicle rule: a dropped item sharing
/// the angler's root vehicle — here expressed by the angler riding the
/// item's id — is hooked all the same.
#[test]
#[ignore = "daily"]
fn a_flying_hook_still_hits_a_dropped_item_sharing_the_anglers_root_vehicle() {
    mod_platform::testing::with_mods(Default::default(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.offhand = Some(ItemStack::new("minecraft:fishing_rod", 1));
            game.next_entity = 2000;
            let item = game
                .spawn_item(
                    ItemStack::new("minecraft:stone", 1),
                    [1.6, 64.9, 0.5],
                    [0.0, 0.0, 0.0],
                    0,
                )
                .expect("the dropped item");
            game.riding = Some(item);
            game.hook.put_back(cast_hook());
            game.tick_fishing();
            assert_eq!(
                game.hook.as_ref().unwrap().hooked_in(),
                Some(item),
                "an ItemEntity is exempt from the root-vehicle rule"
            );
        });
    });
}

/// The same rule over the non-mob targets and intermediates: an armor stand
/// riding the angler's boat, a boat, minecart or primed TNT slot-linked
/// under it (`link_loaded_passenger`), and a mob riding the stand are all
/// skipped while linked and hooked once unlinked.
#[test]
#[ignore = "daily"]
fn a_flying_hook_skips_non_mob_passengers_of_the_anglers_root_vehicle() {
    mod_platform::testing::with_mods(Default::default(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.offhand = Some(ItemStack::new("minecraft:fishing_rod", 1));
            game.riding = Some(50);
            game.boats.push(super::super::boats::Boat::new(
                50,
                "oak".into(),
                Vec3::new(1.6, 64.0, 0.5),
                0.0,
            ));
            let cast = |game: &mut Game<'_>| {
                let h = game.hook.as_mut().expect("the cast hook");
                h.position = Vec3::new(1.0, 65.0, 0.5);
                h.previous = h.position;
                h.velocity = Vec3::new(1.0, 0.0, 0.0);
                h.state = State::Flying;
                h.left_owner = false;
                h.tick_count = 0;
                h.on_ground = false;
            };
            let hooked = |game: &Game<'_>| game.hook.as_ref().unwrap().hooked_in();
            game.hook.put_back(cast_hook());
            // An armor stand riding the angler's boat.
            game.armor_stands
                .push(horizon_client::entities::ArmorStand::new(
                    70,
                    Vec3::new(1.6, 64.0, 0.5),
                    0.0,
                ));
            game.link_loaded_passenger(70, 50);
            cast(game);
            game.tick_fishing();
            assert_eq!(
                hooked(game),
                None,
                "a stand on the angler's boat is skipped"
            );
            game.unlink_passenger(70);
            cast(game);
            game.tick_fishing();
            assert_eq!(
                hooked(game),
                Some(70),
                "the same stand, unlinked, is hooked"
            );
            game.armor_stands.retain(|a| a.id != 70);
            // A second boat slot-linked under the angler's boat.
            game.boats.push(super::super::boats::Boat::new(
                51,
                "oak".into(),
                Vec3::new(2.2, 64.6, 0.5),
                0.0,
            ));
            game.link_loaded_passenger(51, 50);
            cast(game);
            game.tick_fishing();
            assert_eq!(
                hooked(game),
                None,
                "a boat under the angler's boat is skipped"
            );
            game.unlink_passenger(51);
            cast(game);
            game.tick_fishing();
            assert_eq!(hooked(game), Some(51), "the same boat, unlinked, is hooked");
            game.boats.retain(|b| b.id != 51);
            // A minecart slot-linked under the angler's boat.
            game.carts.push(super::super::minecarts::Minecart::new(
                80,
                super::super::minecarts::CartKind::Rideable,
                Vec3::new(1.6, 64.6, 0.5),
            ));
            game.link_loaded_passenger(80, 50);
            cast(game);
            game.tick_fishing();
            assert_eq!(
                hooked(game),
                None,
                "a cart under the angler's boat is skipped"
            );
            game.unlink_passenger(80);
            cast(game);
            game.tick_fishing();
            assert_eq!(hooked(game), Some(80), "the same cart, unlinked, is hooked");
            game.carts.retain(|c| c.id != 80);
            // Primed TNT slot-linked under the angler's boat.
            let tnt_at = Vec3::new(1.6, 64.6, 0.5);
            game.tnts.push(super::super::tnt::PrimedTnt {
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                join: Default::default(),
                id: 90,
                position: tnt_at,
                previous: tnt_at,
                velocity: Vec3::ZERO,
                ticks: 0,
                fuse: 80,
                on_ground: false,
                support: Default::default(),
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                in_water: false,
                owner: None,
                primer: None,
                guest: None,
                no_gravity: false,
                power: 4.0,
                used_portal: false,
                block_state: None,
                size_answer: None,
            });
            game.link_loaded_passenger(90, 50);
            cast(game);
            game.tick_fishing();
            assert_eq!(hooked(game), None, "TNT under the angler's boat is skipped");
            game.unlink_passenger(90);
            cast(game);
            game.tick_fishing();
            assert_eq!(hooked(game), Some(90), "the same TNT, unlinked, is hooked");
            game.tnts.retain(|t| t.id != 90);
            // A mob riding a stand riding the angler's boat: the walk goes
            // through the stand instead of stopping at it.
            game.armor_stands
                .push(horizon_client::entities::ArmorStand::new(
                    70,
                    Vec3::new(1.6, 64.0, 0.5),
                    0.0,
                ));
            game.link_loaded_passenger(70, 50);
            let cow = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs
                .push(Mob::new(60, cow, Vec3::new(1.6, 64.0, 0.5), 0.0));
            game.link_loaded_passenger(60, 70);
            cast(game);
            game.tick_fishing();
            assert_eq!(
                hooked(game),
                None,
                "a mob on a stand on the angler's boat is skipped"
            );
            game.unlink_passenger(70);
            cast(game);
            game.tick_fishing();
            assert_eq!(hooked(game), Some(60), "the cow, off the boat, is hooked");
        });
    });
}
