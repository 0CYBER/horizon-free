use super::*;

#[test]
fn a_guests_view_keeps_who_hurt_them_and_who_they_hurt() {
    let mut v = view(0.0, false);
    v.hurt_by = Some((horizon_client::mobs::HurtWho::Mob(7), 90));
    v.last_hurt = Some((horizon_client::mobs::HurtWho::Mob(8), 95));
    let seen = guest_view(v, 5, [1.0, 0.0, 0.0], false);
    assert_eq!(
        seen.hurt_by,
        Some((horizon_client::mobs::HurtWho::Mob(7), 90))
    );
    assert_eq!(
        seen.last_hurt,
        Some((horizon_client::mobs::HurtWho::Mob(8), 95))
    );
    assert!(seen.remote);
    assert_eq!(seen.velocity, Vec3::new(1.0, 0.0, 0.0));
}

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
        vehicle: None,
    }
}

const MOB: Vec3 = Vec3::new(0.0, 64.0, 0.0);

#[test]
fn the_nearest_survival_player_is_seen() {
    let host = view(10.0, false);
    let guests = vec![(7, view(3.0, false)), (8, view(-5.0, false))];
    assert_eq!(
        choose(MOB, false, false, false, Some(&host), &guests, None).0,
        Some(7)
    );
    // A creative guest is passed over for the host further away.
    let guests = vec![(7, view(3.0, true))];
    assert_eq!(
        choose(MOB, false, false, false, Some(&host), &guests, None).0,
        None
    );
    // Nobody targetable: the nearest one is still seen.
    let host = view(10.0, true);
    assert_eq!(
        choose(MOB, false, false, false, Some(&host), &guests, None).0,
        Some(7)
    );
    assert_eq!(
        choose(MOB, false, false, false, None, &Vec::new(), None).0,
        None
    );
}

/// A goal's or sensor's choice of player holds for its next ticks, over a
/// nearer one; not once that player stops being in play.
#[test]
fn a_held_player_stays_the_tick_player() {
    let host = view(1.0, false);
    let guests = vec![(7, view(12.0, false))];
    assert_eq!(
        choose(MOB, false, false, true, Some(&host), &guests, Some(7)),
        (Some(7), false)
    );
    let mut gone = view(12.0, false);
    gone.spectator = true;
    assert_eq!(
        choose(
            MOB,
            false,
            false,
            true,
            Some(&host),
            &vec![(7, gone)],
            Some(7)
        )
        .0,
        None
    );
}

#[test]
fn a_targeted_guest_stays_the_target() {
    let host = view(1.0, false);
    let guests = vec![(7, view(12.0, false))];
    assert_eq!(
        choose(MOB, true, true, false, Some(&host), &guests, Some(7)).0,
        Some(7)
    );
    // Gone creative while only recently hurt by them: the mob looks again.
    let guests = vec![(7, view(12.0, true))];
    assert_eq!(
        choose(MOB, true, false, false, Some(&host), &guests, Some(7)).0,
        None
    );
    // Without a target the nearest player wins.
    let guests = vec![(7, view(12.0, false))];
    assert_eq!(
        choose(MOB, false, false, false, Some(&host), &guests, Some(7)).0,
        None
    );
}

/// A mob's target is one player: one that stops being a valid target is
/// dropped by the mob's goals, never handed to a farther player.
#[test]
fn a_target_that_stops_being_valid_is_not_passed_to_another_player() {
    let guests = vec![(7, view(18.0, false))];
    for (alive, creative, spectator) in [
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let mut host = view(2.0, creative);
        host.alive = alive;
        host.spectator = spectator;
        // The host it targets: kept, not swapped for the guest.
        assert_eq!(
            choose(MOB, true, true, false, Some(&host), &guests, None).0,
            None
        );
        // A targeted guest in the same state: kept too.
        let mut guest = host;
        guest.position = Vec3::new(18.0, 64.0, 0.0);
        let near = view(2.0, false);
        assert_eq!(
            choose(
                MOB,
                true,
                true,
                false,
                Some(&near),
                &vec![(7, guest)],
                Some(7)
            )
            .0,
            Some(7)
        );
    }
    // A targeted guest who left: the mob looks again.
    assert_eq!(
        choose(
            MOB,
            true,
            true,
            false,
            Some(&view(2.0, false)),
            &guests,
            Some(9)
        )
        .0,
        None
    );
}

#[test]
fn hidden_guests_are_skipped_by_mob_player_selection() {
    let mut hidden_near = view(2.0, false);
    hidden_near.hidden = true;
    let visible_far = view(12.0, false);
    let creative_far = view(12.0, true);

    // Hidden survival guest closer than visible survival guest -> picks visible guest.
    let guests = vec![(7, hidden_near.clone()), (8, visible_far)];
    assert_eq!(
        choose(MOB, false, false, false, None, &guests, None).0,
        Some(8)
    );

    // Hidden survival guest closer than visible creative guest -> fallback picks creative, not hidden.
    let guests = vec![(7, hidden_near.clone()), (8, creative_far)];
    assert_eq!(
        choose(MOB, false, false, false, None, &guests, None).0,
        Some(8)
    );

    // Only hidden guest present on a server -> mob sees nobody.
    let guests = vec![(7, hidden_near.clone())];
    assert_eq!(
        choose(MOB, false, false, false, None, &guests, None).0,
        None
    );

    // Recently hurt by a guest who then vanished -> keeps bound to the hidden
    // attacker while revenge state remains so retaliation never transfers to a bystander.
    let host = view(10.0, false);
    assert_eq!(
        choose(MOB, true, false, false, Some(&host), &guests, Some(7)).0,
        Some(7)
    );

    // Actively aimed at a guest who then vanished -> keeps bound for the drop tick so the
    // mob's own target validation clears `Who::Player` instead of handing it to a bystander.
    assert_eq!(
        choose(MOB, true, true, false, Some(&host), &guests, Some(7)).0,
        Some(7)
    );
}

fn make_mob(species: Species, id: &str) -> Mob {
    let kind = std::sync::Arc::new(horizon_client::mobs::MobType {
        shadow: None,
        id: id.into(),
        species,
        width: 1.4,
        height: 2.7,
        eye_height: 2.2,
        category: "misc".into(),
        max_health: 100.0,
        speed: 0.25,
        flying_speed: 0.4,
        attack_damage: 15.0,
        attack_knockback: 1.0,
        follow_range: 16.0,
        step_height: 1.0,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 1.0,
        jump_strength: 0.42,
        spawn_reinforcements: 0.0,
        attributes: std::sync::Arc::default(),
        item_stack_limits: Default::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        always_baby: false,
        experience_multiplier: 1.0,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 120,
        flags: Default::default(),
        model: std::sync::Arc::new(horizon_client::mobs::Part {
            name: "root".into(),
            pose: [0.0; 9],
            polygons: Vec::new(),
            children: Vec::new(),
        }),
        layers: Default::default(),
        texture: String::new(),
        brain: horizon_client::mobs::Brain::Passive,
        anim: horizon_client::mobs::anim::Anim::Rabbit,
        sounds: [""; 3],
        sound_overrides: Default::default(),
        food: std::sync::Arc::default(),
        tempt: std::sync::Arc::default(),
        passenger_attachments: Vec::new(),
    });
    Mob::new(1, kind, MOB, 0.0)
}

#[test]
fn combat_follows_the_attacker_across_reconnects() {
    let mut attacker = view(12.0, false);
    attacker.uuid = [1, 2, 3, 4];
    let bystander = view(1.0, false);
    for species in [
        Species::IronGolem,
        Species::Wolf,
        Species::ZombifiedPiglin,
        Species::Piglin,
        Species::Zombie,
    ] {
        let mut m = make_mob(species, "minecraft:test");
        m.ai.guest_identity = Some((7, attacker.uuid));
        m.ai.hurt_by(Who::Player, 1);
        m.age = 2;
        let mut guests = vec![(8, bystander.clone())];
        assert_eq!(player_for(&m, None, &guests, Some(7)).0, Some(7));
        guests.push((9, attacker.clone()));
        assert_eq!(player_for(&m, None, &guests, Some(7)).0, Some(9));
        assert_eq!(player_for(&m, None, &guests, Some(8)).0, Some(8));
        m.age = 200;
        assert_eq!(player_for(&m, None, &guests, Some(7)).0, Some(8));
        if species == Species::Piglin {
            m.extra.piglin.angry_at = Some(Who::Player);
            m.extra.anger = 300;
        } else if species == Species::Zombie {
            m.ai.target = Some(Who::Player);
        } else {
            m.extra.angry_at = Some(Who::Player);
        }
        assert_eq!(player_for(&m, None, &guests, Some(7)).0, Some(9));
        guests[1].1.creative = true;
        assert_eq!(player_for(&m, None, &guests, Some(9)).0, Some(9));
    }
}

#[test]
fn hidden_attacker_retaliation_does_not_transfer_to_bystander() {
    let mut hidden_attacker = view(8.0, false);
    hidden_attacker.hidden = true;
    let visible_bystander = view(2.0, false);
    let guests = vec![(7, hidden_attacker.clone()), (8, visible_bystander.clone())];

    // Idle iron golem hit by guest 7 who then vanishes before the golem's next AI pass:
    // `target` is still None, only `last_hurt_by` is set. Must stay bound to guest 7 so
    // `HurtByTarget` rejects the hidden attacker instead of retaliating against guest 8.
    let mut golem = make_mob(Species::IronGolem, "minecraft:iron_golem");
    golem.age = 50;
    golem.ai.last_hurt_by = Some(Who::Player);
    golem.ai.last_hurt_by_time = 50;
    golem.ai.target = None;
    assert_eq!(player_for(&golem, None, &guests, Some(7)).0, Some(7));

    // Same if the host was the attacker (`bound = None`) and vanished: must not rebind to guest 8.
    assert_eq!(
        player_for(
            &golem,
            Some(&hidden_attacker),
            &vec![(8, visible_bystander.clone())],
            None
        )
        .0,
        None
    );

    // Once the 100-tick revenge window expires while anger still holds, keep the hidden attacker
    // until anger clears, then resume nearest-visible-player selection.
    golem.age = 200;
    golem.extra.angry_at = Some(Who::Player);
    assert_eq!(player_for(&golem, None, &guests, Some(7)).0, Some(7));
    golem.extra.angry_at = None;
    assert_eq!(player_for(&golem, None, &guests, Some(7)).0, Some(8));

    // Same protection for a wolf whose anger outlasts `last_hurt_by`.
    let mut wolf = make_mob(Species::Wolf, "minecraft:wolf");
    wolf.age = 200;
    wolf.extra.angry_at = Some(Who::Player);
    assert_eq!(player_for(&wolf, None, &guests, Some(7)).0, Some(7));
    wolf.extra.angry_at = None;
    assert_eq!(player_for(&wolf, None, &guests, Some(7)).0, Some(8));
}

/// arismoko/horizon#3806 cases 1 to 3: a mob's player target, host or guest, is kept tick
/// after tick while it stays valid, however near the other players are,
/// and the guests' order or a guest joining changes nothing. Each tick
/// feeds the binding back in, as the mob loop does.
#[test]
fn a_valid_player_target_is_kept_across_ticks_and_guest_changes() {
    let ticks = |host: &PlayerView, rounds: &[GuestViews], start: Option<u32>| {
        let mut bound = start;
        for guests in rounds {
            bound = choose(MOB, true, true, false, Some(host), guests, bound).0;
            let order: Vec<u32> = guests.iter().map(|g| g.0).collect();
            assert_eq!(bound, start, "with guests {order:?}");
        }
    };
    let rounds = |a: f64, b: f64| {
        vec![
            vec![(7, view(a, false)), (8, view(b, false))],
            // The same guests in the other order.
            vec![(8, view(b, false)), (7, view(a, false))],
            // A third guest joins, nearer than anyone.
            vec![
                (7, view(a, false)),
                (9, view(0.5, false)),
                (8, view(b, false)),
            ],
        ]
    };
    // 1. The host it targets, farther than both guests.
    ticks(&view(20.0, false), &rounds(2.0, 3.0), None);
    // 2. A guest it targets, farther than the host and the other guest.
    ticks(&view(2.0, false), &rounds(20.0, 3.0), Some(7));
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

#[test]
fn a_leashed_mob_sees_its_holder_even_when_another_player_is_closer() {
    let Some(mut cow) = mob_of("minecraft:cow") else {
        return;
    };
    let mut holder = view(10.0, true);
    holder.uuid = [1, 2, 3, 4];
    let mut nearby = view(1.0, false);
    nearby.uuid = [5, 6, 7, 8];
    cow.extra.leash = Some(horizon_client::mobs::leash::Holder::Player);
    cow.extra.leash_player = Some(holder.uuid);
    let guests = vec![(7, holder.clone()), (8, nearby.clone())];
    assert_eq!(player_for(&cow, None, &guests, None).0, Some(7));
    assert_eq!(
        player_for(&cow, Some(&holder), &vec![(8, nearby)], None).0,
        None
    );
}

/// A warden with a guest's vibration travelling to it sees that guest,
/// not the nearer bystander: the anger the vibration raises on arrival
/// is read against the player the tick sees, so seeing the nearest would
/// put it on the wrong guest.
#[test]
fn a_warden_sees_the_guest_its_vibration_came_from_not_the_nearest() {
    let Some(mut warden) = mob_of("minecraft:warden") else {
        return;
    };
    horizon_client::mobs::warden::register(&mut warden);
    let mut driver = view(20.0, false);
    driver.uuid = [1, 2, 3, 4];
    let mut nearby = view(2.0, false);
    nearby.uuid = [5, 6, 7, 8];
    let mut host = view(3.0, false);
    host.uuid = [9, 10, 11, 12];
    let guests = vec![(7, nearby.clone()), (8, driver.clone())];
    // No vibration on its way: the nearest player is seen.
    assert_eq!(player_for(&warden, Some(&host), &guests, None).0, Some(7));
    // The driver's splash is travelling to the warden.
    let info = horizon_client::sculk::Info {
        event: "minecraft:splash",
        distance: 4.0,
        pos: [20.0, 64.0, 0.0],
        source: Some(Who::Player.into()),
        owner: None,
        source_uuid: Some(driver.uuid),
        owner_uuid: None,
    };
    warden.extra.warden.as_mut().unwrap().vibration.current = Some(info);
    assert_eq!(player_for(&warden, Some(&host), &guests, None).0, Some(8));
    // From the host: the host is seen.
    let mut info = info;
    info.source_uuid = Some(host.uuid);
    warden.extra.warden.as_mut().unwrap().vibration.current = Some(info);
    assert_eq!(player_for(&warden, Some(&host), &guests, None).0, None);
    // The host's own splash names no UUID (only a guest's context
    // carries one): the host is still seen, not the nearer guest.
    info.source_uuid = None;
    warden.extra.warden.as_mut().unwrap().vibration.current = Some(info);
    assert_eq!(player_for(&warden, Some(&host), &guests, None).0, None);
    // A guest's landed arrow: the source is the projectile, the player
    // it names is the projectile's owner.
    let shot = horizon_client::sculk::Info {
        event: "minecraft:projectile_land",
        distance: 4.0,
        pos: [20.0, 64.0, 0.0],
        source: Some(Who::Mob(42).into()),
        owner: Some(Who::Player),
        source_uuid: None,
        owner_uuid: Some(driver.uuid),
    };
    warden.extra.warden.as_mut().unwrap().vibration.current = Some(shot);
    assert_eq!(player_for(&warden, Some(&host), &guests, None).0, Some(8));
    // The host shot it: the host is seen.
    let mut shot = shot;
    shot.owner_uuid = Some(host.uuid);
    warden.extra.warden.as_mut().unwrap().vibration.current = Some(shot);
    assert_eq!(player_for(&warden, Some(&host), &guests, None).0, None);
    // Saved and reloaded while travelling (`Info` from NBT): no live
    // source or owner survives, only the shooter's UUID, and it still
    // binds the warden to that guest, not the nearer bystander.
    let mut loaded = shot;
    loaded.source = None;
    loaded.owner = None;
    loaded.owner_uuid = Some(driver.uuid);
    warden.extra.warden.as_mut().unwrap().vibration.current = Some(loaded);
    assert_eq!(player_for(&warden, Some(&host), &guests, None).0, Some(8));
}

/// The mob of the prepared resources' type `kind` (None without them).
fn mob_of(kind: &str) -> Option<Mob> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    let types = horizon_client::mobs::MobTypes::load(&root).ok()?;
    let t = std::sync::Arc::new(types.types.get(kind)?.clone());
    Some(Mob::new(1, t, MOB, 0.0))
}

/// #6781: a golem a guest hit stays angry for 400+ ticks but remembers
/// its last attacker for 100. After that it must still see the guest it
/// is angry at, not the bystander standing nearer.
#[test]
fn an_angry_golem_keeps_the_player_who_hit_it() {
    let Some(mut golem) = mob_of("minecraft:iron_golem") else {
        return;
    };
    golem.age = 500;
    golem.ai.last_hurt_by = Some(Who::Player);
    golem.ai.last_hurt_by_time = 100;
    golem.ai.target = None;
    golem.extra.anger = 300;
    golem.extra.angry_at = Some(Who::Player);
    // The attacker (conn 7) ran off; a bystander (conn 8) is nearer.
    let guests = vec![(7, view(30.0, false)), (8, view(3.0, false))];
    assert_eq!(player_for(&golem, None, &guests, Some(7)).0, Some(7));
    // Calm again (`stopBeingAngry`): the nearest player is seen.
    golem.extra.anger = 0;
    golem.extra.angry_at = None;
    assert_eq!(player_for(&golem, None, &guests, Some(7)).0, Some(8));
}

#[test]
fn dead_lan_guests_remain_block_triggers_until_body_removal() {
    use horizon_client::lan::{
        Joined, PlayerSender,
        guest::{Guest, SPECTATOR},
        guest_list::GuestList,
    };
    use horizon_protocol::packets::configuration::ClientInformation;
    use std::sync::{Arc, atomic::AtomicI32, mpsc};

    let make_guest = |conn: u32, x: f64| {
        let (tx, _rx) = mpsc::channel();
        let mut guest = Guest::new(
            Joined {
                conn,
                uuid: conn as u128,
                name: format!("Guest{conn}"),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            conn as i32,
            [x, 64.0, 0.5],
            0,
        );
        guest.placed = true;
        guest.loaded = true;
        guest
    };

    let mut guests = GuestList::default();
    // Alive non-spectator guest.
    guests.push(make_guest(1, 1.5));
    // Dead non-spectator guest at death tick 0 (body still present).
    let mut dying_start = make_guest(2, 10.5);
    dying_start.health = 0.0;
    dying_start.dead = true;
    dying_start.death_time = 0;
    guests.push(dying_start);
    // Dead non-spectator guest at death tick 19 (last tick before removal).
    let mut dying_last = make_guest(3, 20.5);
    dying_last.health = 0.0;
    dying_last.dead = true;
    dying_last.death_time = 19;
    guests.push(dying_last);
    // Dead non-spectator guest at death tick 20 (body removed).
    let mut removed = make_guest(4, 30.5);
    removed.health = 0.0;
    removed.dead = true;
    removed.death_time = 20;
    guests.push(removed);
    // Dead spectator guest at death tick 0 (spectators ignore block triggers).
    let mut dead_spectator = make_guest(5, 40.5);
    dead_spectator.health = 0.0;
    dead_spectator.dead = true;
    dead_spectator.death_time = 0;
    dead_spectator.game_mode = SPECTATOR;
    guests.push(dead_spectator);
    // Alive spectator guest.
    let mut alive_spectator = make_guest(6, 50.5);
    alive_spectator.game_mode = SPECTATOR;
    guests.push(alive_spectator);

    let boxes = guest_block_trigger_boxes(&guests, "minecraft:overworld", |_| false);
    let centers: Vec<i32> = boxes
        .iter()
        .map(|(lo, hi)| ((lo[0] + hi[0]) * 0.5).floor() as i32)
        .collect();
    assert_eq!(centers, vec![1, 10, 20]);
}
