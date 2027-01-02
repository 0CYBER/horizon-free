use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::{
    command::args::GameMode,
    mobs::Who,
    motion::PlayerMotion,
    projectiles::{Projectile, ProjectileKind},
};
use horizon_core::geometry::Vec3;

#[test]
#[ignore = "daily"]
fn a_guest_pearl_landing_on_a_teammate_takes_only_its_thrower() {
    use mod_api::{EnderPearlTeleportEvent, Flow, Hooks, ModEntry, ServerHost};
    use std::sync::{Arc, Mutex};
    struct Impact(Arc<Mutex<(Option<u32>, i32)>>);
    #[mod_api::__subscriptions]
    impl Hooks for Impact {
        fn entity_invulnerability_check(
            &self,
            _: mod_api::LevelSide<'_>,
            event: &mut mod_api::EntityInvulnerabilityCheckEvent<'_>,
        ) {
            if event.source.damage_type == "minecraft:thrown" {
                self.0.lock().unwrap().1 = event.source.causing;
            }
        }

        fn ender_pearl_teleport(
            &self,
            _: &mut dyn ServerHost,
            event: &mut EnderPearlTeleportEvent<'_>,
        ) -> Flow {
            if event.pearl == 103 {
                return Flow::Cancel;
            }
            self.0.lock().unwrap().0 = event.hit_entity;
            Flow::Continue
        }
    }
    let struck = Arc::default();
    let mods: mod_api::Mods = vec![ModEntry::new(
        "impact",
        Box::new(Impact(Arc::clone(&struck))),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            let host = game.acting_player_name().to_owned();
            game.score.board.add_team("red").allow_friendly_fire = false;
            assert!(game.score.board.add_to_team(&host, "red"));
            assert!(game.score.board.add_to_team("guest12", "red"));
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.tickets.add_ender_pearl((0, 0));
            game.update_chunk_tickets();
            let start = Vec3::new(8.0, 64.0, 5.0);
            let mut body = PlayerMotion::new(game.motion, start).unwrap();
            body.entity_id = 99;
            game.player = Some(body);
            game.level.player_uuid = Some([0, 0, 0, 99]);
            game.set_game_mode(GameMode::Creative);
            game.set_game_mode(GameMode::Survival);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |g| {
                    g.loaded = true;
                    g.load_timeout = 0;
                })
                .unwrap();
            game.as_guest(12, |g| {
                g.set_game_mode(GameMode::Creative);
                g.set_game_mode(GameMode::Survival);
            })
            .unwrap();
            let at = Vec3::new(7.0, 65.0, 5.0);
            let mut wind = Projectile::new(ProjectileKind::WindCharge, at, Some(Who::Player));
            wind.guest = Some(12);
            wind.id = 98;
            wind.left_owner = true;
            wind.velocity = Vec3::new(1.5, 0.0, 0.0);
            game.creatures.projectiles.push(wind);
            game.tick_projectiles_now().unwrap();
            assert!(game.creatures.projectiles.is_empty());
            assert_eq!(game.player.as_ref().unwrap().health.health(), 20.0);
            use horizon_core::nbt::Tag;
            game.world.game_time = 100;
            game.creatures.shoulder_time.insert([0, 0, 0, 99], 0);
            let parrot = Tag::compound([("id", Tag::String("minecraft:parrot".into()))]);
            game.level.player_extra = Some(Tag::compound([("ShoulderEntityLeft", parrot.clone())]));
            let mut pearl = Projectile::new(ProjectileKind::EnderPearl, at, Some(Who::Player));
            pearl.guest = Some(12);
            pearl.id = 100;
            pearl.left_owner = true;
            pearl.velocity = Vec3::new(1.5, 0.0, 0.0);
            // The previous projectile hit a block and left its owner in place.
            game.combat.projectile_owner = Some(77);
            game.creatures.projectiles.push(pearl);
            game.tick_projectiles_now().unwrap();
            assert!(game.creatures.projectiles.is_empty());
            let host = game.player.as_ref().unwrap();
            assert_eq!(
                game.level
                    .player_extra
                    .as_ref()
                    .and_then(|e| e.get("ShoulderEntityLeft")),
                Some(&parrot)
            );
            assert_eq!(host.position, start);
            assert_eq!(host.health.health(), 20.0);
            let guest = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
            assert_eq!(guest.position, [at.x, at.y, at.z]);
            assert_eq!(guest.motion.as_ref().unwrap().health.health(), 15.0);
            assert_eq!(*struck.lock().unwrap(), (Some(99), 12));

            // Cancel the teleport so its fall damage cannot dislodge the parrot.
            let returning = |g: &mut crate::game::Game<'_>, who| {
                g.level.player_extra =
                    Some(Tag::compound([("ShoulderEntityLeft", parrot.clone())]));
                let mut shot = Projectile::new(ProjectileKind::EnderPearl, at, Some(Who::Player));
                shot.guest = g.lan_acting;
                shot.id = 103;
                assert!(g.native_acting_player().is_some());
                let health = g.player.as_ref().unwrap().health.health();
                g.projectile_hit(&shot, horizon_client::projectiles::Hit::Entity { who, at })
                    .unwrap();
                assert_eq!(g.player.as_ref().unwrap().health.health(), health);
                assert_eq!(
                    g.level
                        .player_extra
                        .as_ref()
                        .and_then(|e| e.get("ShoulderEntityLeft")),
                    Some(&parrot)
                );
            };
            crate::game::native_entity_refs::tests::bind_local_player(game, 99, 99);
            game.lan_acting_name = Some(game.acting_player_name().to_owned());
            game.lan_acting_permission = Some(4);
            returning(game, Who::Player);
            game.as_guest(12, |g| returning(g, Who::Mob(12))).unwrap();
        })
    });
}

#[test]
#[ignore = "daily"]
fn pearls_and_wind_charges_collide_with_guests() {
    with_guests(|game| {
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.tickets.add_ender_pearl((0, 0));
        game.update_chunk_tickets();
        for (conn, x) in [(12, 1.0), (13, 8.0)] {
            let at = Vec3::new(x, 64.0, 5.0);
            let mut body = PlayerMotion::new(game.motion, at).unwrap();
            body.entity_id = conn as i32;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(conn, |g| {
                    g.position = [x, 64.0, 5.0];
                    g.motion = Some(Box::new(body));
                    g.loaded = true;
                    g.load_timeout = 0;
                })
                .unwrap();
            game.as_guest(conn, |g| {
                g.set_game_mode(GameMode::Creative);
                g.set_game_mode(GameMode::Survival);
            })
            .unwrap();
        }
        let at = Vec3::new(7.0, 65.0, 5.0);
        for (id, kind) in [
            (101, ProjectileKind::WindCharge),
            (102, ProjectileKind::EnderPearl),
        ] {
            let mut shot = Projectile::new(kind, at, Some(Who::Player));
            shot.guest = Some(12);
            shot.id = id;
            shot.left_owner = true;
            shot.velocity = Vec3::new(1.5, 0.0, 0.0);
            game.creatures.projectiles.push(shot);
            game.tick_projectiles_now().unwrap();
            assert!(
                game.creatures.projectiles.is_empty(),
                "projectile {id} missed"
            );
        }
        let hub = &game.lan.as_ref().unwrap().hub;
        assert_eq!(hub.guest(12).unwrap().position, [at.x, at.y, at.z]);
        let target = hub.guest(13).unwrap();
        assert_eq!(target.position, [8.0, 64.0, 5.0]);
        assert_eq!(target.motion.as_ref().unwrap().health.health(), 19.0);
    });
}

#[test]
#[ignore = "daily"]
fn returning_pearl_contacts_its_thrower_and_orphan_wind_has_no_owner() {
    use horizon_client::projectiles::Hit;
    use mod_api::{
        EntityInvulnerabilityCheckEvent, ExplosionStartEvent, Flow, Hooks, LevelSide, ModEntry,
        ServerHost,
    };
    use std::sync::{Arc, Mutex};
    #[derive(Default)]
    struct Observed {
        contacts: Vec<i32>,
        owners: Vec<Option<u32>>,
    }
    struct Probe(Arc<Mutex<Observed>>);
    #[mod_api::__subscriptions]
    impl Hooks for Probe {
        fn entity_invulnerability_check(
            &self,
            _: LevelSide<'_>,
            event: &mut EntityInvulnerabilityCheckEvent<'_>,
        ) {
            if event.source.damage_type == "minecraft:thrown" {
                self.0.lock().unwrap().contacts.push(event.entity);
            }
        }
        fn explosion_start(
            &self,
            _: &mut dyn ServerHost,
            event: &mut ExplosionStartEvent<'_>,
        ) -> Flow {
            self.0.lock().unwrap().owners.push(event.explosion.owner);
            Flow::Continue
        }
    }
    let heard = Arc::new(Mutex::new(Observed::default()));
    let mods: mod_api::Mods = vec![ModEntry::new("contact", Box::new(Probe(heard.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        with_guests(|game| {
            game.options.dedicated = Some(Vec::new());
            let at = Vec3::new(7.0, 65.0, 5.0);
            let mut host = PlayerMotion::new(game.motion, at).unwrap();
            host.entity_id = 99;
            game.player = Some(host);
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let mut pearl = Projectile::new(ProjectileKind::EnderPearl, at, Some(Who::Player));
            pearl.guest = Some(12);
            pearl.id = 101;
            game.guest_projectile_hit(
                12,
                &mut pearl,
                Hit::Entity {
                    who: Who::Mob(12),
                    at,
                },
            )
            .unwrap();
            let mut wind = Projectile::new(ProjectileKind::WindCharge, at, Some(Who::Player));
            game.set_game_mode(GameMode::Creative);
            game.player.as_mut().unwrap().flying = true;
            wind.guest = Some(14);
            wind.id = 102;
            game.projectile_hits_player(
                &wind,
                Hit::Entity {
                    who: Who::Mob(13),
                    at,
                },
                super::Victim::Guest(13),
            )
            .unwrap();
            game.flush_wind_bursts().unwrap();
            assert_eq!(game.player.as_ref().unwrap().velocity, Vec3::ZERO);
            let observed = heard.lock().unwrap();
            assert_eq!(
                (&observed.contacts[..], &observed.owners[..]),
                (&[12][..], &[None][..])
            );
        })
    });
}

#[test]
#[ignore = "daily"]
fn the_host_remembers_a_wind_charge_target_even_when_damage_is_refused() {
    with_guests(|game| {
        let at = Vec3::new(7.0, 65.0, 5.0);
        let mut host = PlayerMotion::new(game.motion, at).unwrap();
        host.entity_id = 99;
        host.health.tick_count = 27;
        game.player = Some(host);
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let name = game.acting_player_name().to_owned();
        game.score.board.add_team("red").allow_friendly_fire = false;
        assert!(game.score.board.add_to_team(&name, "red"));
        assert!(game.score.board.add_to_team("guest13", "red"));
        game.as_guest(13, |g| {
            g.set_game_mode(GameMode::Creative);
            g.set_game_mode(GameMode::Survival);
        })
        .unwrap();
        game.combat.last_hurt_mob = Some((777, 2));
        let mut wind = Projectile::new(ProjectileKind::WindCharge, at, Some(Who::Player));
        wind.id = 102;
        game.projectile_hits_player(
            &wind,
            horizon_client::projectiles::Hit::Entity {
                who: Who::Mob(13),
                at,
            },
            super::Victim::Guest(13),
        )
        .unwrap();
        assert_eq!(game.combat.last_hurt_mob, Some((13, 27)));
        let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
        assert_eq!(guest.motion.as_ref().unwrap().health.health(), 20.0);
    });
}

/// Guest 13 in survival, feet at (8, 64, 5), in the host's level.
fn place_guest_victim(game: &mut crate::game::Game<'_>) {
    let mut body = PlayerMotion::new(game.motion, Vec3::new(8.0, 64.0, 5.0)).unwrap();
    body.entity_id = 13;
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(13, |g| {
            g.position = [8.0, 64.0, 5.0];
            g.motion = Some(Box::new(body));
            g.loaded = true;
            g.load_timeout = 0;
        })
        .unwrap();
    game.as_guest(13, |g| {
        g.set_game_mode(GameMode::Creative);
        g.set_game_mode(GameMode::Survival);
    })
    .unwrap();
}

/// The host in survival, feet at (8, 64, 5), a shield up in the off hand if `shield`.
fn place_host_victim(game: &mut crate::game::Game<'_>, shield: bool) {
    let mut body = PlayerMotion::new(game.motion, Vec3::new(8.0, 64.0, 5.0)).unwrap();
    body.entity_id = 99;
    game.player = Some(body);
    game.set_game_mode(GameMode::Creative);
    game.set_game_mode(GameMode::Survival);
    game.yaw = 0.0;
    if shield {
        game.offhand = Some(horizon_client::items::ItemStack::new("minecraft:shield", 1));
        game.using = Some((crate::game::shield::OFFHAND_SLOT, 20));
    }
}

/// `Player.hurtServer`: 0 damage is refused unless the weapon item is in
/// `#knocks_back_players_even_with_zero_damage`. Only `ThrowableBallProjectile` gives its
/// item as the weapon, so an egg still does nothing.
#[test]
#[ignore = "daily"]
fn a_snowball_hurts_a_guest_without_damage_and_an_egg_does_nothing() {
    for (kind, friendly_fire, lands) in [
        (ProjectileKind::Snowball, true, true),
        // `ServerPlayer.canHarmPlayer` comes first.
        (ProjectileKind::Snowball, false, false),
        (ProjectileKind::Egg, true, false),
    ] {
        with_guests(|game| {
            game.score.board.add_team("red").allow_friendly_fire = friendly_fire;
            assert!(game.score.board.add_to_team("guest12", "red"));
            assert!(game.score.board.add_to_team("guest13", "red"));
            place_guest_victim(game);
            let at = Vec3::new(7.5, 65.0, 5.0);
            let mut shot = Projectile::new(kind, at, Some(Who::Player));
            shot.guest = Some(12);
            shot.id = 101;
            shot.previous = Vec3::new(6.0, 65.0, 5.0);
            shot.velocity = Vec3::new(1.5, 0.0, 0.0);
            game.projectile_hits_player(
                &shot,
                horizon_client::projectiles::Hit::Entity {
                    who: Who::Mob(13),
                    at,
                },
                super::Victim::Guest(13),
            )
            .unwrap();
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            let body = guest.motion.as_ref().unwrap();
            assert_eq!(body.health.health(), 20.0);
            // `hurtServer`: hurtTime 10 and damageCooldownTime 20.
            let clocks = if lands { (10, 20) } else { (0, 0) };
            assert_eq!(
                (body.health.hurt.hurt_time, body.health.hurt.cooldown),
                clocks
            );
            let hit = body.hurt_log.last().unwrap();
            assert_eq!((hit.hurt, hit.taken), (lands, 0.0));
            assert_eq!(hit.knockback.is_some(), lands);
        });
    }
}

/// A mod that protects a guest from an arrow protects them from the push of a snowball too.
#[test]
#[ignore = "daily"]
fn a_mod_can_refuse_a_snowball_on_a_guest() {
    struct Protect;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Protect {
        fn attack_entity(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::AttackEntityEvent<'_>,
        ) -> mod_api::Flow {
            assert_eq!(event.entity, 13);
            mod_api::Flow::Cancel
        }
    }
    let mods = vec![mod_api::ModEntry::new("protect", Box::new(Protect))];
    mod_platform::testing::with_mods(mods.into(), || {
        with_guests(|game| {
            place_guest_victim(game);
            let at = Vec3::new(7.5, 65.0, 5.0);
            let mut shot = Projectile::new(ProjectileKind::Snowball, at, Some(Who::Player));
            shot.guest = Some(12);
            shot.id = 101;
            shot.velocity = Vec3::new(1.5, 0.0, 0.0);
            game.projectile_hits_player(
                &shot,
                horizon_client::projectiles::Hit::Entity {
                    who: Who::Mob(13),
                    at,
                },
                super::Victim::Guest(13),
            )
            .unwrap();
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            let body = guest.motion.as_ref().unwrap();
            assert_eq!(body.health.hurt.hurt_time, 0);
            assert!(body.hurt_log.iter().all(|hit| hit.knockback.is_none()));
        });
    });
}

/// `LivingEntity.applyItemBlocking`: a raised shield stops a snowball's push with its block
/// sound and no wear, as far as its arc reaches.
#[test]
#[ignore = "daily"]
fn a_shield_stops_a_snowball_from_the_front_only() {
    for (side, blocked) in [(1.0, true), (-1.0, false)] {
        with_guests(|game| {
            place_host_victim(game, true);
            let at = Vec3::new(8.0, 65.0, 5.0 + side * 0.5);
            let mut shot = Projectile::new(ProjectileKind::Snowball, at, None);
            shot.id = 101;
            shot.previous = Vec3::new(8.0, 65.0, 5.0 + side * 2.0);
            shot.velocity = Vec3::new(0.0, 0.0, side * -1.5);
            game.audio.heard.clear();
            game.projectile_hit(
                &shot,
                horizon_client::projectiles::Hit::Entity {
                    who: Who::Player,
                    at,
                },
            )
            .unwrap();
            let host = game.player.as_ref().unwrap();
            let hit = host.hurt_log.last().unwrap();
            assert_eq!((hit.hurt, hit.knockback.is_some()), (!blocked, !blocked));
            assert_eq!(host.health.health(), 20.0);
            assert_eq!(
                game.audio.heard.get("minecraft:item.shield.block"),
                blocked.then_some(&1)
            );
            assert_eq!(game.offhand.as_ref().unwrap().damage, 0);
            // ENTITY_HURT_PLAYER is told `damageBlocked.isPresent()`, 0 or not.
            let (view, _) = game.combat.criterion_views.last().unwrap();
            assert_eq!(view.blocked, blocked);
        });
    }
}

/// `LivingEntity.dealDefaultKnockback`: a projectile pushes the way it flies
/// (`Projectile.calculateHorizontalHurtKnockbackDirection`), not away from where it is, and
/// `indicateDamage` gets the same direction.
#[test]
#[ignore = "daily"]
fn a_projectile_pushes_a_player_along_its_flight() {
    let arrow = ProjectileKind::Arrow {
        base_damage: 2.0,
        critical: false,
        effect: None,
    };
    let strength = f64::from(0.4_f32);
    for kind in [
        arrow,
        ProjectileKind::Snowball,
        ProjectileKind::SmallFireball,
        ProjectileKind::LlamaSpit,
    ] {
        with_guests(|game| {
            // Flying +x past the middle of the box: its position alone would push to -z as well.
            let at = Vec3::new(7.5, 65.0, 5.3);
            let mut shot = Projectile::new(kind, at, Some(Who::Player));
            shot.guest = Some(12);
            shot.id = 101;
            shot.previous = Vec3::new(6.5, 65.0, 5.3);
            shot.velocity = Vec3::new(1.0, 0.0, 0.0);
            let on = |who| horizon_client::projectiles::Hit::Entity { who, at };
            let push = |body: &PlayerMotion| {
                let [x, _, z] = body.hurt_log.last().unwrap().knockback.unwrap();
                [x, z]
            };

            place_guest_victim(game);
            game.projectile_hits_player(&shot, on(Who::Mob(13)), super::Victim::Guest(13))
                .unwrap();
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert_eq!(push(guest.motion.as_ref().unwrap()), [strength, 0.0]);

            place_host_victim(game, false);
            game.projectile_hit(&shot, on(Who::Player)).unwrap();
            let host = game.player.as_ref().unwrap();
            assert_eq!(push(host), [strength, 0.0]);
            // `atan2(0, -1)` is 180 degrees, less the player's yaw of 0.
            let dir = host.health.indicated_dir.unwrap();
            assert!((dir.abs() - 180.0).abs() < 1.0e-3, "{dir}");
        });
    }
}

/// `LivingEntity.applyItemBlocking` takes the angle to `DamageSource.getSourcePosition`, where
/// the arrow hit (`AbstractArrow.stepMoveAndHit` moves it there first), not where its tick began.
#[test]
#[ignore = "daily"]
fn a_shield_blocks_by_where_the_arrow_hit() {
    // The player faces +z from z = 5: one arrow crosses to behind them, one to the front.
    for (start, end, health_lost) in [(5.5, 4.7, true), (4.5, 5.3, false)] {
        with_guests(|game| {
            place_host_victim(game, true);
            let at = Vec3::new(7.4, 65.0, end);
            let arrow = ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            };
            let mut shot = Projectile::new(arrow, at, None);
            shot.id = 101;
            shot.previous = Vec3::new(5.0, 65.0, start);
            shot.velocity = Vec3::new(2.4, 0.0, end - start);
            game.projectile_hit(
                &shot,
                horizon_client::projectiles::Hit::Entity {
                    who: Who::Player,
                    at,
                },
            )
            .unwrap();
            let host = game.player.as_ref().unwrap();
            assert_eq!(host.health.health() < 20.0, health_lost);
        });
    }
}
