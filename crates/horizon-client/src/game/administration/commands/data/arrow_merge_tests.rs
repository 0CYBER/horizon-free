//! `/data merge` on an arrow re-reads every saved arrow field:
//! `EntityDataAccessor.setData` is `Entity.load` on the resident entity, so
//! `AbstractArrow.readAdditionalSaveData` (plus `Projectile`'s and
//! `Entity`'s reads) runs in full, while the entity's runtime identity and
//! unsaved state stay.
use super::saved_tag_tests::with_command_game;
use super::*;
use horizon_client::{
    arrows::Pickup,
    mobs::Who,
    projectiles::{Projectile, ProjectileKind},
};
use horizon_core::geometry::Vec3;

/// What a command says, and whether it succeeded.
fn say(game: &mut Game<'_>, command: &str) -> (bool, String) {
    game.chat_capture = Some(Vec::new());
    let ok = game.run_command(command);
    let said = game.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter().map(horizon_client::text::Text::plain).collect(),
    )
}

const ARROW: &str = "00001234-0000-0000-0000-000000000003";

/// The live arrow, as the entity the command targets.
fn arrow(game: &Game<'_>) -> Projectile {
    let Some(Target::Projectile(id)) = game.target_with_uuid([4660, 0, 0, 3]) else {
        panic!("the summoned arrow is a projectile");
    };
    game.creatures
        .projectiles
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .expect("the summoned arrow is live")
}

#[test]
#[ignore = "daily"]
fn a_merged_compound_reloads_every_saved_arrow_field() {
    with_command_game("arrow-merge-fields", |game| {
        assert!(game.run_command(
            "summon minecraft:arrow 4.5 200 4.5 {UUID:[I;4660,0,0,3],NoGravity:1b,Motion:[0d,0d,0d],life:3s}"
        ));
        let before = arrow(game);
        let id = before.id;
        let join = before.join;
        let index = game
            .creatures
            .projectiles
            .iter()
            .position(|p| p.id == id)
            .unwrap();
        // Runtime state `Entity.load` does not read: it must survive the merge,
        // with `previous` reset to the loaded position and rotation.
        game.creatures.projectiles.update(index, |p| {
            p.position = Vec3::new(5.5, 201.5, 5.5);
            p.previous = Vec3::new(5.0, 201.0, 5.0);
            p.yaw = 30.0;
            p.previous_yaw = 10.0;
            p.age = 42;
            let a = p.arrow.as_mut().unwrap();
            a.in_ground_time = 33;
            a.pierced = vec![Who::Player];
            a.first_tick = false;
        });
        assert!(game.run_command(&format!(
            "data merge entity {ARROW} {{life:1177,shake:5b,pickup:2b,damage:5.5d,crit:1b,PierceLevel:3b,inGround:1b,Fire:20s,Air:123,fall_distance:2.5d,HasBeenShot:1b,LeftOwner:1b,SoundEvent:\"minecraft:item.crossbow.hit\",weapon:{{id:\"minecraft:bow\",count:1}},PortalCooldown:17,UUID:[I;4660,0,0,99]}}"
        )));
        let p = arrow(game);
        let a = p.arrow.as_deref().expect("still an arrow");
        assert_eq!(a.life, 1177);
        assert_eq!(a.shake, 5);
        assert_eq!(a.pickup, Pickup::CreativeOnly);
        assert_eq!(a.pierce, 3);
        assert!(a.in_ground);
        assert!(p.stuck);
        assert_eq!(a.fire_ticks, 20);
        assert_eq!(p.air_supply, 123);
        assert_eq!(a.fall_distance, 2.5);
        assert!(a.has_been_shot);
        assert!(p.left_owner);
        assert!(a.crossbow_hit_sound);
        assert_eq!(
            a.fired_from_weapon.as_ref().map(|w| &*w.item),
            Some("minecraft:bow")
        );
        let ProjectileKind::Arrow {
            base_damage,
            critical,
            ..
        } = p.kind
        else {
            panic!("still an arrow kind");
        };
        assert_eq!(base_damage, 5.5);
        assert!(critical);
        // Identity and unsaved runtime state stay: same entity, same join,
        // same UUID (the accessor restores it over the merged one), same
        // tick counters and pierced list. The interpolation anchors reset
        // to the loaded position and rotation (`setOldPosAndRot`, below).
        assert_eq!(p.id, id);
        assert_eq!(p.join, join);
        assert!(matches!(
            game.target_with_uuid([4660, 0, 0, 3]),
            Some(Target::Projectile(found)) if found == id
        ));
        assert_eq!(p.age, 42);
        assert_eq!(a.in_ground_time, 33);
        assert_eq!(a.pierced, vec![Who::Player]);
        assert!(!a.first_tick);
        assert_eq!(p.position, Vec3::new(5.5, 201.5, 5.5));
        assert_eq!(p.previous, p.position);
        assert_eq!(p.yaw, 30.0);
        assert_eq!(p.previous_yaw, 30.0);
        let (_, said) = say(game, &format!("data get entity {ARROW} PortalCooldown"));
        assert!(said.ends_with(": 17"), "{said}");
    });
}

#[test]
#[ignore = "daily"]
fn a_merged_tipped_item_recomputes_the_arrows_effect_like_a_fresh_load() {
    with_command_game("arrow-merge-tipped", |game| {
        assert!(game.run_command(
            "summon minecraft:arrow 4.5 200 4.5 {UUID:[I;4660,0,0,3],NoGravity:1b,Motion:[0d,0d,0d]}"
        ));
        let id = arrow(game).id;
        assert!(game.run_command(&format!(
            "data merge entity {ARROW} {{item:{{id:\"minecraft:tipped_arrow\",count:1,components:{{\"minecraft:potion_contents\":{{potion:\"minecraft:poison\"}}}}}}}}"
        )));
        let p = arrow(game);
        assert_eq!(p.id, id);
        let a = p.arrow.as_deref().expect("still an arrow");
        assert_eq!(&*a.pickup_item.item, "minecraft:tipped_arrow");
        // `Arrow.setPickupItemStack` -> `updateColor`, and the tipped effect
        // at an eighth of the poison potion's 900 ticks.
        assert_eq!(
            p.kind,
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: Some(("minecraft:poison", 112)),
            }
        );
        assert_ne!(p.arrow_effect_color(), -1);
        // The same recomputation a fresh load of the saved arrow performs.
        let saved = game.command_target_nbt(Target::Projectile(id)).unwrap();
        let (fresh, _) = entity_nbt::arrow_from_nbt(
            &saved,
            game.saved_player_uuid(),
            crate::game::dispenser::tipped_effect,
        )
        .unwrap();
        assert_eq!(p.kind, fresh.kind);
        assert_eq!(
            a.pickup_item.item,
            fresh.arrow.as_deref().unwrap().pickup_item.item
        );
    });
}

#[test]
#[ignore = "daily"]
fn merging_id_cannot_change_an_arrows_class_and_removing_owner_clears_it() {
    with_command_game("arrow-merge-class-owner", |game| {
        assert!(game.run_command(
            "summon minecraft:arrow 4.5 200 4.5 {UUID:[I;4660,0,0,3],NoGravity:1b,Motion:[0d,0d,0d]}"
        ));
        let id = arrow(game).id;
        let index = game
            .creatures
            .projectiles
            .iter()
            .position(|p| p.id == id)
            .unwrap();
        // A live-shot arrow: a resolved owner with no kept UUID.
        game.creatures.projectiles.update(index, |p| {
            p.owner = Some(Who::Player);
        });
        // `Entity.load` cannot change the entity's class: a plain arrow
        // merged with a spectral `id` and `Duration` stays a plain arrow.
        assert!(game.run_command(&format!(
            "data merge entity {ARROW} {{id:\"minecraft:spectral_arrow\",Duration:600}}"
        )));
        let p = arrow(game);
        assert!(!p.is_spectral_arrow());
        assert!(!p.arrow.as_deref().unwrap().spectral);
        assert_eq!(p.arrow.as_deref().unwrap().spectral_duration, 200);
        assert_eq!(p.entity_type(), "minecraft:arrow");
        // Removing `Owner` clears the resolved owner (`setOwner(null)`),
        // even though this arrow never kept an owner UUID.
        assert!(game.run_command(&format!("data remove entity {ARROW} Owner")));
        let p = arrow(game);
        assert_eq!(p.owner, None);
        assert_eq!(p.owner_uuid, None);
        // The other direction: a bow-fired spectral arrow (recognized by
        // its pickup item, `spectral` flag unset) merged with a plain
        // `id` stays spectral, re-reads `Duration`, and a missing `item`
        // defaults back to the spectral pickup item.
        assert!(game.run_command(
            "summon minecraft:spectral_arrow 4.5 200 4.5 {UUID:[I;4660,0,0,4],NoGravity:1b,Motion:[0d,0d,0d],Duration:120}"
        ));
        let Some(Target::Projectile(sid)) = game.target_with_uuid([4660, 0, 0, 4]) else {
            panic!("the summoned spectral arrow is a projectile");
        };
        let sindex = game
            .creatures
            .projectiles
            .iter()
            .position(|p| p.id == sid)
            .unwrap();
        game.creatures.projectiles.update(sindex, |p| {
            p.arrow.as_mut().unwrap().spectral = false;
        });
        assert!(game.run_command(
            "data merge entity 00001234-0000-0000-0000-000000000004 {id:\"minecraft:arrow\",Duration:600}"
        ));
        let p = game
            .creatures
            .projectiles
            .iter()
            .find(|p| p.id == sid)
            .unwrap();
        assert!(p.is_spectral_arrow());
        assert!(p.arrow.as_deref().unwrap().spectral);
        assert_eq!(p.arrow.as_deref().unwrap().spectral_duration, 600);
        assert!(game.run_command(
            "data remove entity 00001234-0000-0000-0000-000000000004 item"
        ));
        let p = game
            .creatures
            .projectiles
            .iter()
            .find(|p| p.id == sid)
            .unwrap();
        assert!(p.is_spectral_arrow());
        assert_eq!(
            &*p.arrow.as_deref().unwrap().pickup_item.item,
            "minecraft:spectral_arrow"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_merged_compound_leaves_a_non_arrow_projectile_on_the_partial_read() {
    with_command_game("projectile-merge-plain", |game| {
        assert!(game.run_command(
            "summon minecraft:snowball 4.5 200 4.5 {UUID:[I;4660,0,0,3],Motion:[0d,0d,0d]}"
        ));
        let Some(Target::Projectile(id)) = game.target_with_uuid([4660, 0, 0, 3]) else {
            panic!("the summoned snowball is a projectile");
        };
        assert!(game.run_command(&format!(
            "data merge entity {ARROW} {{Motion:[1d,2d,3d],NoGravity:1b}}"
        )));
        let p = game
            .creatures
            .projectiles
            .iter()
            .find(|p| p.id == id)
            .unwrap();
        assert_eq!(p.id, id);
        assert!(matches!(p.kind, ProjectileKind::Snowball));
        assert!(p.arrow.is_none());
        assert_eq!(p.velocity, Vec3::new(1.0, 2.0, 3.0));
        assert!(p.no_gravity);
    });
}

/// `Projectile.readAdditionalSaveData` runs for every kind on `/data`
/// edits, not just arrows: merging a `can_break` into a snowball adopts
/// it as the live projectile's predicate (the save writes only that
/// field, never a stale raw key), and removing the key clears it.
#[test]
#[ignore = "daily"]
fn a_data_edit_adopts_can_break_on_a_non_arrow_projectile() {
    with_command_game("projectile-data-can-break", |game| {
        assert!(game.run_command(
            "summon minecraft:snowball 4.5 200 4.5 {UUID:[I;4660,0,0,5],Motion:[0d,0d,0d]}"
        ));
        let uuid = "00001234-0000-0000-0000-000000000005";
        let Some(Target::Projectile(id)) = game.target_with_uuid([4660, 0, 0, 5]) else {
            panic!("the summoned snowball is a projectile");
        };
        let live = |game: &Game<'_>| {
            game.creatures
                .projectiles
                .iter()
                .find(|p| p.id == id)
                .expect("the snowball is live")
                .clone()
        };
        assert_eq!(live(game).can_break, None);
        let predicate =
            horizon_core::nbt::parse_snbt("{blocks:\"minecraft:chorus_flower\"}").unwrap().0;
        assert!(game.run_command(&format!(
            "data merge entity {uuid} {{can_break:{{blocks:\"minecraft:chorus_flower\"}}}}"
        )));
        assert_eq!(live(game).can_break, Some(predicate.clone()));
        // The next save/query writes the adopted predicate, not a stale key.
        let saved = game.command_target_nbt(Target::Projectile(id)).unwrap();
        assert_eq!(saved.get("can_break"), Some(&predicate));
        // `data modify ... set value` adopts it the same way.
        assert!(game.run_command(&format!(
            "data modify entity {uuid} can_break set value {{blocks:\"minecraft:stone\"}}"
        )));
        let stone = horizon_core::nbt::parse_snbt("{blocks:\"minecraft:stone\"}").unwrap().0;
        assert_eq!(live(game).can_break, Some(stone));
        // Removing the key clears the predicate (`orElse(null)`), and the
        // save no longer writes one back.
        assert!(game.run_command(&format!("data remove entity {uuid} can_break")));
        assert_eq!(live(game).can_break, None);
        let saved = game.command_target_nbt(Target::Projectile(id)).unwrap();
        assert!(saved.get("can_break").is_none());
    });
}
