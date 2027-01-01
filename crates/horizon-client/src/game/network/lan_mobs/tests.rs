use super::*;
use horizon_client::mobs::Mob;
use horizon_gameplay::lan::mobs::guest_view;

fn view(x: f64, creative: bool) -> PlayerView {
    PlayerView {
        position: Vec3::new(x, 64.0, 0.0),
        bounds: Aabb::new(Vec3::new(x, 64.0, 0.0), Vec3::new(x, 65.8, 0.0)),
        eye: [x, 65.62, 0.0],
        alive: true,
        health: 20.0,
        invulnerable: false,
        entity_invulnerable: false,
        creative,
        sneaking: false,
        swimming: false,
        look: [0.0; 3],
        main_hand: None,
        off_hand: None,
        head: None,
        chest: None,
        legs: None,
        feet: None,
        armor_cover: 0.0,
        mob_visibility: Vec::new(),
        invisible: false,
        spectator: false,
        hidden: false,
        on_climbable: false,
        gold_armor: false,
        hurt_by: None,
        last_hurt: None,
        team: None,
        velocity: Vec3::ZERO,
        yaw: 0.0,
        sprinting: false,
        riding: false,
        hero: false,
        knockback_resistance: 0.0,
        effects: Vec::new(),
        uuid: [0; 4],
        allies: Default::default(),
        remote: false,
        sleeping: false,
        sleep_timer: 0,
        passenger: false,
        riding_vehicle: None,
        vehicle_attachment: 0.6,
        vehicle: None,
    }
}

#[test]
#[ignore = "daily"]
fn refused_command_and_blast_keep_the_guest_who_hurt_the_warden() {
    use crate::game::{commands::Target, explosion::BlockInteraction};
    use horizon_client::{
        chunk::Chunk,
        mobs::{Damage, warden},
        projectiles::ProjectileKind,
    };
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.build_registries();
        game.world
            .chunks
            .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
        game.level.player_uuid = Some([77; 4]);
        let kind = game
            .res
            .mob_types()
            .get("minecraft:warden")
            .unwrap()
            .clone();
        let at = Vec3::new(9.5, 64.0, 8.5);
        let host = view(9.5, false);
        let guest = guest_view(view(28.0, false), 12, [0.0; 3], false);
        let guests = vec![
            (12, guest.clone()),
            (13, guest_view(view(8.0, false), 13, [0.0; 3], false)),
        ];
        for route in ["command", "blast", "melee", "arrow"] {
            game.mobs.clear();
            let mut m = Mob::new(42, kind.clone(), at, 0.0);
            warden::register(&mut m);
            m.age = 1;
            m.invulnerable = 20;
            m.last_hurt = 100.0;
            let health = m.health;
            game.mobs.push(m);
            game.as_guest(12, |game| match route {
                "blast" => {
                    let allay = game.res.mob_types().get("minecraft:allay").unwrap().clone();
                    for (id, liked) in [(43, guest.uuid), (44, [77; 4])] {
                        let mut a = Mob::new(id, allay.clone(), at, 0.0);
                        a.extra.tame = true;
                        a.extra.owner = Some(liked);
                        game.mobs.push(a);
                    }
                    game.attribute_native_blast(12, Target::Player);
                    game.server_explode([8.5, 64.0, 8.5], 2.0, BlockInteraction::Keep, false)
                        .unwrap();
                    assert_eq!(game.mobs[1].health, 20.0, "liked guest's blast is refused");
                    assert!(
                        game.mobs[2].health < 20.0,
                        "a different allay takes the blast"
                    );
                }
                "command" => {
                    assert!(!game.hurt_target(
                        Target::Mob(42),
                        1.0,
                        "minecraft:generic",
                        Some(Target::Player),
                        None,
                        None
                    ));
                }
                "melee" => {
                    assert!(!game.hurt_by_player(0, 1.0, Damage::player([8.5, 64.0, 8.5])));
                }
                "arrow" => {
                    let mut arrow = Projectile::new(
                        ProjectileKind::Arrow {
                            base_damage: 1.0,
                            critical: false,
                            effect: None,
                        },
                        Vec3::new(8.5, 65.0, 8.5),
                        Some(Who::Player),
                    );
                    arrow.id = 912;
                    arrow.guest = Some(12);
                    arrow.velocity = Vec3::new(1.0, 0.0, 0.0);
                    game.projectile_hit(
                        &arrow,
                        Hit::Entity {
                            who: Who::Mob(42),
                            at,
                        },
                    )
                    .unwrap();
                }
                _ => unreachable!(),
            })
            .unwrap();
            let mut m = game.mobs.remove(0);
            assert_eq!(m.health, health, "route={route}");
            assert_eq!(
                player_for(&m, Some(&host), &guests, None),
                (Some(12), true),
                "route={route}"
            );
            let mut w = game.mob_world_base(&[]);
            w.player = Some(guest.clone());
            let mut level = horizon_client::health::TestLevel::new(0);
            warden::server_ai_step(&mut m, &w, &mut level.level(), &mut Vec::new());
            assert_eq!(
                m.extra.warden.as_ref().unwrap().anger.anger_of(Who::Player),
                100,
                "route={route}"
            );
            assert_eq!(
                player_for(&m, Some(&host), &guests, None),
                (Some(12), true),
                "route={route}"
            );
        }
    });
}
