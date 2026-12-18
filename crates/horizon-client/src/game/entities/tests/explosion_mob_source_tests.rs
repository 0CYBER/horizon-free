//! `Explosion.getIndirectSourceEntity` for a blast a mob caused: a mob-owned
//! primed TNT spares vehicles without `mobGriefing`, and a mob's own blast
//! hands its kind and UUID to the TNT it primes.
use super::*;
use crate::game::boats::Boat;
use crate::game::game_tests::tests::server_game;
use horizon_client::gamerules::Value;
use horizon_client::mobs::{Mob, MobEvent, Species};
use horizon_core::nbt::Tag;

/// Blasts a boat 7.7 blocks away with `owner` as the indirect source, and
/// returns what the boat took: its damage and its push.
fn blast_boat(
    game: &mut Game<'_>,
    owner: Option<(u32, Text)>,
    player: bool,
    mob_griefing: bool,
) -> (f32, Vec3) {
    game.boats.clear();
    game.boats
        .push(Boat::new(1, "oak".into(), Vec3::new(16.2, 64.0, 8.5), 0.0));
    assert!(game.ui.rules.set("mob_griefing", Value::Bool(mob_griefing)));
    game.combat.blast_owner = owner;
    game.combat.blast_owner_player = player;
    game.server_explode([8.5, 64.0, 8.5], 4.0, BlockInteraction::Destroy, false)
        .unwrap();
    assert_eq!(game.boats.len(), 1, "the boat survives the blast");
    let boat = &game.boats[0];
    (boat.damage, boat.velocity)
}

#[test]
#[ignore = "daily"]
fn a_mob_owned_blast_spares_vehicles_only_without_mob_griefing() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
    game.mobs
        .push(Mob::new(7, kind, Vec3::new(40.0, 64.0, 40.0), 0.0));
    let pig = || (7, Text::translate("entity.minecraft.pig", &[]));
    let steve = (1, Text::literal("Steve"));
    // VehicleEntity.ignoreExplosion: the indirect source is a mob and
    // mobGriefing is off, so the boat is neither hurt nor pushed.
    let (damage, velocity) = blast_boat(&mut game, Some(pig()), false, false);
    assert_eq!(damage, 0.0, "a mob's blast spares the boat");
    assert_eq!(velocity, Vec3::ZERO, "and does not push it");
    // The same blast with mobGriefing on still hits it.
    let (damage, velocity) = blast_boat(&mut game, Some(pig()), false, true);
    assert!(damage > 0.0, "mobGriefing on lets the boat be hurt");
    assert_ne!(velocity, Vec3::ZERO, "and pushed");
    // A player-owned TNT is not a mob: mobGriefing off does not spare it.
    let (damage, velocity) = blast_boat(&mut game, Some(steve), true, false);
    assert!(damage > 0.0, "a player's blast still hurts the boat");
    assert_ne!(velocity, Vec3::ZERO, "and pushes it");
    // PrimedTnt.getOwner no longer resolves a removed mob.
    game.mobs[0].removed = true;
    let (damage, _) = blast_boat(&mut game, Some(pig()), false, false);
    assert!(damage > 0.0, "a removed owner no longer spares the boat");
}

#[test]
#[ignore = "daily"]
fn a_creeper_blast_primes_tnt_with_the_creeper_as_its_owner() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    let creeper = 77;
    let kind = game
        .res
        .mob_types()
        .get("minecraft:creeper")
        .unwrap()
        .clone();
    game.mobs
        .push(Mob::new(creeper, kind, Vec3::new(8.5, 64.0, 8.5), 0.0));
    let uuid = game.uuid_for(creeper);
    let tnt = game
        .pack
        .assets
        .registry
        .default_state("minecraft:tnt")
        .unwrap();
    game.world.set(9, 64, 8, tnt).unwrap();
    let name = Text::translate("entity.minecraft.creeper", &[]);
    let bounds = game
        .mobs
        .iter()
        .find(|m| m.id == creeper)
        .map(|m| m.bounds())
        .expect("the creeper stands in the mob list");
    game.handle_mob_events(vec![
        MobEvent::ExplosionSource {
            mob: creeper,
            charged: false,
            name,
            in_water: false,
            kind: "minecraft:creeper".into(),
            bounds,
        },
        MobEvent::Explode([8.5, 64.0, 8.5], 3.0, Species::Creeper, false),
    ])
    .unwrap();
    assert_eq!(game.tnts.len(), 1, "the blast primed the TNT block");
    assert_eq!(
        game.tnts[0].owner,
        Some(Who::Mob(creeper)),
        "the chain TNT remembers the creeper"
    );
    // PrimedTnt.addAdditionalSaveData writes the owner's UUID.
    let saved = game.tnt_nbt(0);
    assert_eq!(saved.get("owner"), Some(&Tag::IntArray(uuid.to_vec())));
}

#[test]
#[ignore = "daily"]
fn a_projectiles_owner_primes_tnt_and_a_gone_owner_does_not() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    let ghast = 91;
    let kind = game.res.mob_types().get("minecraft:ghast").unwrap().clone();
    game.mobs
        .push(Mob::new(ghast, kind, Vec3::new(40.0, 64.0, 40.0), 0.0));
    let uuid = game.uuid_for(ghast);
    let tnt = game
        .pack
        .assets
        .registry
        .default_state("minecraft:tnt")
        .unwrap();
    // `LargeFireball.onHit` and `WitherSkull.onHit` name the projectile's owner
    // as the blast's indirect source (`Explosion.getIndirectSourceEntity`).
    game.combat.explosion_owner = Some(ghast);
    game.world.set(9, 64, 8, tnt).unwrap();
    game.server_explode([8.5, 64.0, 8.5], 3.0, BlockInteraction::Destroy, false)
        .unwrap();
    assert_eq!(game.tnts.len(), 1, "the blast primed the TNT block");
    assert_eq!(
        game.tnts[0].owner,
        Some(Who::Mob(ghast)),
        "the chain TNT remembers the fireball's owner"
    );
    assert_eq!(
        game.tnt_nbt(0).get("owner"),
        Some(&Tag::IntArray(uuid.to_vec()))
    );
    // `Projectile.getOwner` is an `EntityReference`: a removed owner does not
    // resolve, so the TNT it primes is left without one.
    game.tnts.clear();
    game.mobs[0].removed = true;
    game.world.set(9, 64, 8, tnt).unwrap();
    game.server_explode([8.5, 64.0, 8.5], 3.0, BlockInteraction::Destroy, false)
        .unwrap();
    assert_eq!(game.tnts.len(), 1, "the blast primed the TNT block again");
    assert_eq!(game.tnts[0].owner, None, "a gone owner primes no one");
    game.combat.explosion_owner = None;
}

/// A blast given an explicit cause of none (a crystal or cart source with no
/// entity) credits no one with what it breaks, even while a primed TNT's owner
/// is known: the explicit source wins, `DamageSource.getEntity` is null.
#[test]
#[ignore = "daily"]
fn an_explicit_cause_of_none_credits_no_one() {
    use crate::game::commands::Target;
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.combat.blast_owner = Some((7, Text::literal("Steve")));
    game.combat.blast_owner_player = true;
    assert_eq!(
        game.explosion_kill_credit(),
        Some(Target::Player),
        "the TNT owner"
    );
    game.combat.explicit_explosion_cause = Some(None);
    assert_eq!(
        game.explosion_kill_credit(),
        None,
        "an explicit cause of none"
    );
}

/// `ServerExplosion.hurtEntities`: a projectile whose type is in
/// `#minecraft:redirectable_projectile` becomes
/// `damageSource.getEntity()`'s — the *causing* entity (a fireball's
/// shooter, a primed TNT's igniter, an exploding mob itself), not the
/// exploding entity — pushed or not; the rest keep their owner. A blast
/// whose causing entity is null clears the owner.
#[test]
#[ignore = "daily"]
fn a_blast_hands_redirectable_projectiles_to_its_causing_entity() {
    use horizon_client::projectiles::{Projectile, ProjectileKind};
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.build_registries();
    let ghast = 91;
    let kind = game.res.mob_types().get("minecraft:ghast").unwrap().clone();
    game.mobs
        .push(Mob::new(ghast, kind, Vec3::new(40.0, 64.0, 40.0), 0.0));
    let ghast_uuid = game.uuid_for(ghast);
    let at = Vec3::new(10.5, 64.0, 8.5);
    let shot = |id: u32, kind: ProjectileKind, velocity: Vec3| {
        let mut p = Projectile::new(kind, at, Some(Who::Player));
        p.id = id;
        p.velocity = velocity;
        p.owner_uuid = Some([7; 4]);
        p
    };
    game.creatures.projectiles.push(shot(
        201,
        ProjectileKind::WindCharge,
        Vec3::new(0.0, 1.5, 0.0),
    ));
    game.creatures.projectiles.push(shot(
        202,
        ProjectileKind::LargeFireball { power: 1 },
        Vec3::new(1.0, 0.0, 0.0),
    ));
    game.creatures.projectiles.push(shot(
        203,
        ProjectileKind::SmallFireball,
        Vec3::new(1.0, 0.0, 0.0),
    ));
    game.creatures.projectiles.push(shot(
        204,
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        Vec3::new(1.0, 0.0, 0.0),
    ));
    let center = [8.5, 64.0, 8.5];
    // Every phase starts from the same baseline: the player's projectiles.
    let reset = |game: &mut Game<'_>| {
        game.combat.explosion_direct = None;
        game.combat.explosion_source = None;
        game.combat.explosion_owner = None;
        game.combat.blast_owner = None;
        game.combat.blast_owner_player = false;
        game.combat.explicit_explosion_cause = None;
        for i in 0..game.creatures.projectiles.len() {
            game.creatures.projectiles.update(i, |p| {
                p.owner = Some(Who::Player);
                p.owner_uuid = Some([7; 4]);
                p.guest = None;
            });
        }
        game.creatures.projectiles.update(0, |p| {
            p.velocity = Vec3::new(0.0, 1.5, 0.0);
        });
        game.creatures.projectiles.update(1, |p| {
            p.velocity = Vec3::new(1.0, 0.0, 0.0);
        });
    };
    // A ghast's fireball going off (`LargeFireball.onHit`): the fireball
    // is the direct entity, the ghast the causing one.
    reset(&mut game);
    game.combat.explosion_direct = Some(299);
    game.combat.explosion_owner = Some(ghast);
    game.server_explode(center, 4.0, BlockInteraction::Destroy, false)
        .unwrap();
    let (wind, fireball, small, arrow) = (
        &game.creatures.projectiles[0],
        &game.creatures.projectiles[1],
        &game.creatures.projectiles[2],
        &game.creatures.projectiles[3],
    );
    assert_eq!(
        wind.owner,
        Some(Who::Mob(ghast)),
        "the wind charge takes the shooter's ownership, not the fireball's"
    );
    assert_eq!(wind.owner_uuid, Some(ghast_uuid));
    assert_eq!(
        wind.velocity,
        Vec3::new(0.0, 1.5, 0.0),
        "a wind charge takes no push, only the new owner"
    );
    assert_eq!(fireball.owner, Some(Who::Mob(ghast)));
    assert_eq!(fireball.owner_uuid, Some(ghast_uuid));
    assert!(fireball.velocity.x > 1.0, "the fireball was pushed");
    assert_eq!(small.owner, Some(Who::Player), "not redirectable");
    assert_eq!(small.owner_uuid, Some([7; 4]), "untouched");
    assert_eq!(arrow.owner, Some(Who::Player), "an arrow keeps its owner");
    assert_eq!(arrow.owner_uuid, Some([7; 4]), "untouched");
    // The mob's own blast: the mob is its own causing entity.
    reset(&mut game);
    game.combat.explosion_source = Some(ghast);
    game.server_explode(center, 4.0, BlockInteraction::Destroy, false)
        .unwrap();
    assert_eq!(
        game.creatures.projectiles[0].owner,
        Some(Who::Mob(ghast)),
        "a mob's own blast"
    );
    assert_eq!(game.creatures.projectiles[0].owner_uuid, Some(ghast_uuid));
    // A primed TNT its igniter lit: the igniter is the causing entity —
    // here the player, with the UUID every later hit reads from here on.
    // Pin the host UUID so the assertion cannot pass vacuously on none.
    let host_uuid = [9, 9, 9, 9];
    game.level.player_uuid = Some(host_uuid);
    reset(&mut game);
    game.combat.explosion_direct = Some(297);
    game.combat.blast_owner = Some((1, Text::literal("Steve")));
    game.combat.blast_owner_player = true;
    game.server_explode(center, 4.0, BlockInteraction::Destroy, false)
        .unwrap();
    let wind = &game.creatures.projectiles[0];
    assert_eq!(wind.owner, Some(Who::Player), "the TNT's igniter");
    assert_eq!(wind.owner_uuid, Some(host_uuid), "the host player's UUID");
    // The same TNT unowned: no causing entity, so the owner clears, as
    // `EntityReference.of(null)` does.
    reset(&mut game);
    game.combat.explosion_direct = Some(297);
    game.server_explode(center, 4.0, BlockInteraction::Destroy, false)
        .unwrap();
    let (wind, fireball) = (
        &game.creatures.projectiles[0],
        &game.creatures.projectiles[1],
    );
    assert_eq!(wind.owner, None, "an unowned TNT clears the owner");
    assert_eq!(wind.owner_uuid, None);
    assert_eq!(fireball.owner, None);
    assert_eq!(fireball.owner_uuid, None);
    // An ownerless crystal/cart source (`Some(None)` explicit cause):
    // cleared even though a player's blast is otherwise noted.
    reset(&mut game);
    game.combat.explosion_direct = Some(298);
    game.combat.blast_owner = Some((1, Text::literal("Steve")));
    game.combat.blast_owner_player = true;
    game.combat.explicit_explosion_cause = Some(None);
    game.server_explode(center, 4.0, BlockInteraction::Destroy, false)
        .unwrap();
    let wind = &game.creatures.projectiles[0];
    assert_eq!(wind.owner, None, "the explicit cause of none wins");
    assert_eq!(wind.owner_uuid, None);
    reset(&mut game);
}
