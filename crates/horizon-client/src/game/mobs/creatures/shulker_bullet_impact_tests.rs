//! `ShulkerBullet.onHitBlock`, `onHit` and `hurtServer`: what an impact sends to
//! the players and posts to the listeners.
use super::*;
use crate::game::sculk::TEST_POSTED_EVENTS;
use horizon_client::{chunk::Chunk, particles::ParticleType, projectiles::Projectile};
use std::sync::Arc;

type Posted = Vec<(&'static str, [f64; 3], Option<Who>)>;

fn bullet(at: Vec3) -> Projectile {
    Projectile::new(
        ProjectileKind::ShulkerBullet {
            target: None,
            dir: None,
            steps: 0,
            delta: [0.0; 3],
            seed: 0,
        },
        at,
        None,
    )
}

fn posted_by(f: impl FnOnce()) -> Posted {
    TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = Some(Vec::new()));
    f();
    TEST_POSTED_EVENTS.with(|e| e.borrow_mut().take().unwrap())
}

/// A bullet that falls on stone: `sendParticles(EXPLOSION, …, 2, 0.2, 0.2, 0.2, 0)`
/// goes to the players, and `destroy` posts `entity_damage` where the bullet
/// was, after `Projectile.onHit`'s `projectile_land`.
#[test]
#[ignore = "daily"]
fn a_bullet_hitting_a_block_sends_two_explosion_puffs_and_posts_entity_damage() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(0, 63, 0, stone).unwrap();
        let mut b = bullet(Vec3::new(0.5, 64.2, 0.5));
        b.velocity = Vec3::new(0.0, -0.5, 0.0);
        game.spawn_mob_projectile(b);
        let id = game.creatures.projectiles.last().unwrap().id;
        game.creatures.lan_particles.clear();

        let posted = posted_by(|| game.tick_projectiles_now().unwrap());

        assert!(
            !game.creatures.projectiles.iter().any(|p| p.id == id),
            "the bullet is gone"
        );
        let struck = |at: [f64; 3]| (0..3).all(|k| (at[k] - [0.5, 64.0, 0.5][k]).abs() < 1e-9);
        let puffs: Vec<_> = game
            .creatures
            .lan_particles
            .iter()
            .filter(|q| q.options.ty == ParticleType::Explosion)
            .collect();
        assert_eq!(puffs.len(), 1, "one request for the burst");
        let puff = puffs[0];
        assert!(struck(puff.at), "{:?}", puff.at);
        assert_eq!(
            (puff.spread, puff.speed, puff.count),
            ([0.2; 3], [0.0; 3], 2)
        );
        let events: Vec<_> = posted
            .iter()
            .filter(|(_, at, _)| struck(*at))
            .map(|(name, ..)| *name)
            .collect();
        assert_eq!(
            events,
            ["minecraft:projectile_land", "minecraft:entity_damage"]
        );
    });
}

/// A bullet a player's blow knocks down (`hurtServer`) is destroyed too:
/// `entity_damage` at the bullet.
#[test]
#[ignore = "daily"]
fn a_bullet_knocked_down_by_a_blow_posts_entity_damage() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let mut b = bullet(Vec3::new(4.5, 200.0, 4.5));
        b.id = game.take_entity_id();
        game.creatures.projectiles.push(b);

        let posted = posted_by(|| game.hit_shulker_bullet(0));

        assert!(game.creatures.projectiles.is_empty());
        assert!(
            posted
                .iter()
                .any(|(name, at, _)| *name == "minecraft:entity_damage" && *at == [4.5, 200.0, 4.5]),
            "{posted:?}"
        );
    });
}

/// `ShulkerBullet.tick` resolves its `EntityReference` at the top of the
/// tick, and a lookup that answers nothing latches: a bullet loaded while
/// its target is away keeps the `Target` UUID only until its first tick —
/// saved before that tick it still writes `Target`, after it the reference
/// is gone for good (loading the target later does not bring it back) and
/// the save writes none.
#[test]
#[ignore = "daily"]
fn a_loaded_bullet_whose_target_is_away_loses_it_on_its_first_tick() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let shulker = [9, 8, 7, 6];
        let mut b = bullet(Vec3::new(0.5, 66.5, 0.5));
        b.target_uuid = Some(shulker);
        game.spawn_mob_projectile(b);

        // Saved before its first tick, the bullet still writes its Target.
        let saved = horizon_client::entity_nbt::spit_or_bullet_to_nbt(
            &game.creatures.projectiles[0],
            [1; 4],
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            horizon_client::entity_nbt::bullet_target(&saved),
            Some(shulker),
            "not yet ticked, the Target survives the save"
        );

        game.tick_projectiles_now().unwrap();
        assert!(
            matches!(
                &game.creatures.projectiles[0].kind,
                ProjectileKind::ShulkerBullet { target: None, .. }
            ),
            "the target is not in the level"
        );
        assert_eq!(
            game.creatures.projectiles[0].target_uuid, None,
            "the failed lookup latches the reference away"
        );

        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            77,
            kind,
            Vec3::new(0.5, 64.0, 2.5),
            0.0,
        ));
        game.persist.uuids.insert(77, shulker);

        game.tick_projectiles_now().unwrap();
        assert!(
            matches!(
                &game.creatures.projectiles[0].kind,
                ProjectileKind::ShulkerBullet { target: None, .. }
            ),
            "the target loads too late: the latch already dropped it"
        );
        let saved = horizon_client::entity_nbt::spit_or_bullet_to_nbt(
            &game.creatures.projectiles[0],
            [1; 4],
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            horizon_client::entity_nbt::bullet_target(&saved),
            None,
            "and the save writes no Target"
        );
    });
}

/// The same lookup succeeding at the first tick leaves the reference alone:
/// a bullet whose target is in the level when it ticks homes on it and
/// keeps its UUID.
#[test]
#[ignore = "daily"]
fn a_loaded_bullet_whose_target_is_here_keeps_homing_on_it() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let shulker = [9, 8, 7, 6];
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            77,
            kind,
            Vec3::new(0.5, 64.0, 2.5),
            0.0,
        ));
        game.persist.uuids.insert(77, shulker);
        let mut b = bullet(Vec3::new(0.5, 66.5, 0.5));
        b.target_uuid = Some(shulker);
        game.spawn_mob_projectile(b);

        game.tick_projectiles_now().unwrap();
        assert!(
            matches!(
                &game.creatures.projectiles[0].kind,
                ProjectileKind::ShulkerBullet {
                    target: Some(Who::Mob(77)),
                    ..
                }
            ),
            "the target resolves on the first tick"
        );
        assert_eq!(
            game.creatures.projectiles[0].target_uuid,
            Some(shulker),
            "and the UUID is kept"
        );
    });
}

/// A guest is no mob, so `who_by_uuid` cannot name it (and an admitted
/// guest's UUID never enters `persist.uuids`): a bullet whose retained
/// `Target` UUID is a present guest's resolves to that guest by UUID and
/// keeps homing and saving its `Target`; once the guest is in another
/// dimension — or disconnects — the lookup answers nothing (the guest is
/// not in this level for `EntityReference.getEntity`) and latches like
/// any other miss.
#[test]
#[ignore = "daily"]
fn a_bullet_targeting_a_guest_keeps_homing_on_them_until_they_leave() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        // Guest 12 (uuid 12, entity 12), placed at (3, 64, 5) by the fixture.
        let guest_uuid = horizon_client::lan::playerdata::uuid_ints(12);
        let mut b = bullet(Vec3::new(3.5, 66.5, 5.5));
        b.target_uuid = Some(guest_uuid);
        game.spawn_mob_projectile(b);

        game.tick_projectiles_now().unwrap();
        assert!(
            matches!(
                &game.creatures.projectiles[0].kind,
                ProjectileKind::ShulkerBullet {
                    target: Some(Who::Mob(12)),
                    ..
                }
            ),
            "the guest resolves by UUID on the first tick"
        );
        assert_eq!(
            game.creatures.projectiles[0].target_uuid,
            Some(guest_uuid),
            "and the UUID is kept"
        );
        let saved = horizon_client::entity_nbt::spit_or_bullet_to_nbt(
            &game.creatures.projectiles[0],
            [1; 4],
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            horizon_client::entity_nbt::bullet_target(&saved),
            Some(guest_uuid),
            "and the save persists the guest Target"
        );

        // The guest leaves for another dimension: placed elsewhere, it is
        // not in this level, so the same lookup answers nothing.
        game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
            if g.conn == 12 {
                g.dimension = "minecraft:the_nether".into();
            }
        });
        game.tick_projectiles_now().unwrap();
        assert!(
            matches!(
                &game.creatures.projectiles[0].kind,
                ProjectileKind::ShulkerBullet { target: None, .. }
            ),
            "the guest in another dimension answers nothing"
        );
        assert_eq!(
            game.creatures.projectiles[0].target_uuid, None,
            "and the reference latches away"
        );

        // Back in this level a fresh bullet homes again, until the guest
        // disconnects altogether.
        game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
            if g.conn == 12 {
                g.dimension = "minecraft:overworld".into();
            }
        });
        let mut b = bullet(Vec3::new(3.5, 66.5, 5.5));
        b.target_uuid = Some(guest_uuid);
        game.spawn_mob_projectile(b);
        game.tick_projectiles_now().unwrap();
        assert!(
            matches!(
                &game.creatures.projectiles.last().unwrap().kind,
                ProjectileKind::ShulkerBullet {
                    target: Some(Who::Mob(12)),
                    ..
                }
            ),
            "the guest back in the level resolves again"
        );

        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .retain(|g| g.conn != 12);
        game.tick_projectiles_now().unwrap();
        assert!(
            matches!(
                &game.creatures.projectiles.last().unwrap().kind,
                ProjectileKind::ShulkerBullet { target: None, .. }
            ),
            "the disconnected guest answers nothing"
        );
        assert_eq!(
            game.creatures.projectiles.last().unwrap().target_uuid,
            None,
            "and the reference latches away"
        );
    });
}

/// A bullet loaded with `Fire:300` burns up on its first tick:
/// `Entity.baseTick`'s on-fire damage reaches `ShulkerBullet.hurtServer`
/// (the hurt sound, then `destroy`'s `entity_damage`) before it moves.
#[test]
#[ignore = "daily"]
fn a_burning_bullet_burns_up_before_it_moves() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let mut b = bullet(Vec3::new(4.5, 200.0, 4.5));
        b.fire_ticks = 300;
        game.spawn_mob_projectile(b);
        let id = game.creatures.projectiles.last().unwrap().id;
        game.audio.capture = Some(Vec::new());

        let posted = posted_by(|| game.tick_projectiles_now().unwrap());

        assert!(
            !game.creatures.projectiles.iter().any(|p| p.id == id),
            "the burning bullet is gone"
        );
        assert!(
            posted
                .iter()
                .any(|(name, at, _)| *name == "minecraft:entity_damage" && *at == [4.5, 200.0, 4.5]),
            "{posted:?}"
        );
        let heard = game.audio.capture.take().unwrap_or_default();
        assert!(
            heard.iter().any(|s| s.event.contains("shulker_bullet.hurt")),
            "{heard:?}"
        );
    });
}
