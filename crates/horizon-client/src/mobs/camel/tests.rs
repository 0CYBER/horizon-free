use super::*;
use crate::mobs::{Anim, Brain, Damage, DamageKind, Flags, MobType, Part, Species};
use crate::mobs::{leash::Holder, world::with_test_world};
use serde_json::json;
use std::sync::Arc;

#[test]
fn idle_movement_shuffles_before_skipping_unavailable_choices() {
    // Java Random(1), successive groups of four nextFloat draws.
    let mut idle = IdleMovement::new(1);
    assert_eq!(idle.choose(|_, _| true), Idle::Stroll);
    assert_eq!(idle.choose(|_, _| true), Idle::Walk);
    assert_eq!(idle.choose(|action, _| action != Idle::Walk), Idle::Pause);
    assert_eq!(idle.choose(|action, _| action != Idle::Walk), Idle::Pose);
}

/// `Camel.getPassengerAttachmentPoint`: the second of two passengers sits
/// 0.7 behind the middle, 0.5 ahead for the driver, 0.2 more for an animal.
#[test]
#[ignore = "daily"]
fn the_second_passenger_sits_behind() {
    assert!(
        with_test_world(&[], |_, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:camel_husk"].clone());
            let m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            assert_eq!(passenger_attachment_at(&m, 0, 2, false)[2], 0.5);
            assert!((passenger_attachment_at(&m, 1, 2, false)[2] + 0.7).abs() < 1e-6);
            assert!((passenger_attachment_at(&m, 1, 2, true)[2] + 0.5).abs() < 1e-6);
            assert!((passenger_attachment_at(&m, 0, 2, true)[2] - 0.7).abs() < 1e-6);
            assert_eq!(passenger_attachment_at(&m, 0, 1, true)[2], 0.5);
        }),
        "vanilla data is missing"
    );
}

/// `CamelAi.RandomSitting.checkExtraStartConditions`: a camel sits down
/// only with no controlling passenger and no lead. A husk on its back
/// controls it (`Mob.getControllingPassenger`), a slime does not
/// (`#non_controlling_rider`), so a camel carrying a husk never sits
/// with it floating above (#3199).
#[test]
#[ignore = "daily"]
fn a_camel_with_a_husk_on_its_back_never_sits_down() {
    // Whether the goal starts in 64 tries (each passes 1 in 4).
    let sits = |rider: Option<&str>, leashed: bool| {
        let mut seen = Vec::new();
        let mut camel = None;
        assert!(
            with_test_world(&[], |_, types| {
                let mob = |id: u32, name: &str| {
                    let kind = std::sync::Arc::new(types.types[name].clone());
                    Mob::new(id, kind, Vec3::new(0.5, 64.0, 0.5), 0.0)
                };
                let mut m = mob(1, "minecraft:camel");
                if let Some(name) = rider {
                    let mut r = mob(2, name);
                    r.extra.mount = Some(m.id);
                    m.extra.rider = Some(r.id);
                    seen.push(r.seen(None, &crate::items::Items::empty()));
                }
                if leashed {
                    m.extra.leash = Some(Holder::Mob(3));
                }
                camel = Some(m);
            }),
            "vanilla data is missing"
        );
        let mut m = camel?;
        m.age = 1000;
        m.extra.egg_time = 0;
        m.on_ground = true;
        let mut started = false;
        assert!(
            with_test_world(&seen, |w, _| {
                let mut test_level = crate::health::TestLevel::new(0);
                let level = &mut test_level.level();
                let mut events = Vec::new();
                let mut cx = Cx {
                    w,
                    level,
                    events: &mut events,
                };
                started = RandomSitting.can_use(&mut m, &mut cx);
            }),
            "vanilla data is missing"
        );
        Some(started)
    };
    let Some(alone) = sits(None, false) else {
        return;
    };
    assert!(alone, "a camel with nothing on its back sits down");
    assert_eq!(sits(Some("minecraft:husk"), false), Some(false));
    assert_eq!(sits(Some("minecraft:slime"), false), Some(true));
    assert_eq!(sits(None, true), Some(false), "a leashed camel");
}

fn camel() -> Mob {
    let model = Arc::new(Part::parse("root", &json!({"children": {"head": {}}})));
    let kind = Arc::new(MobType {
        shadow: None,
        id: "minecraft:camel".into(),
        species: Species::Camel,
        width: 1.7,
        height: 2.375,
        eye_height: 2.275,
        category: "creature".into(),
        max_health: 32.0,
        speed: 0.09,
        flying_speed: 0.4,
        attack_damage: 0.0,
        attack_knockback: 0.0,
        follow_range: 16.0,
        step_height: 1.5,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        spawn_reinforcements: 0.0,
        attributes: Arc::default(),
        item_stack_limits: Default::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.45,
        always_baby: false,
        experience_multiplier: 1.0,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 120,
        flags: Flags {
            animal: true,
            ..Default::default()
        },
        model,
        layers: Default::default(),
        texture: String::new(),
        brain: Brain::Passive,
        anim: Anim::Camel,
        sounds: [""; 3],
        sound_overrides: Default::default(),
        food: Arc::default(),
        tempt: Arc::default(),
        passenger_attachments: Vec::new(),
    });
    Mob::new(1, kind, horizon_core::geometry::Vec3::ZERO, 0.0)
}
fn types(m: &Mob) -> HashMap<String, Arc<super::super::MobType>> {
    HashMap::from([(m.kind.id.clone(), m.kind.clone())])
}

#[test]
fn a_fresh_camel_can_move_at_once() {
    // Camel.finalizeSpawn: resetLastPoseChangeTickToFullStand, also at
    // age 0, and with no game event of its own.
    let mut m = camel();
    register(&mut m);
    assert_eq!(m.age, 0);
    assert!(!sitting(&m));
    assert!(!refuse_to_move(&m));
    assert!(m.outbox.is_empty(), "a spawn is not an entity action");
    stand_up_instantly(&mut m, &mut Vec::new());
    assert!(!refuse_to_move(&m));
}

/// `Camel.tick`: the dash ends once the cooldown drops under 50 while
/// the camel is on the ground, in liquid (water or lava), or a passenger
/// of another vehicle; airborne and dry it runs on.
#[test]
fn the_dash_ends_in_liquid_or_as_a_passenger() {
    let mut m = camel();
    let dash = |m: &mut Mob| {
        m.extra.flag2 = true;
        m.extra.anim_ticks = 49;
        ai_step(m, &mut Vec::new());
        m.extra.flag2
    };
    assert!(dash(&mut m), "airborne and dry, the dash runs on");
    m.fluids.in_lava = true;
    assert!(!dash(&mut m), "in lava the dash ends");
    m.fluids.in_lava = false;
    m.fluids.in_water = true;
    assert!(!dash(&mut m), "in water the dash ends");
    m.fluids.in_water = false;
    m.extra.mount = Some(9);
    assert!(!dash(&mut m), "as a passenger the dash ends");
    m.extra.mount = None;
    m.extra.flag2 = true;
    m.extra.anim_ticks = 50;
    m.fluids.in_lava = true;
    ai_step(&mut m, &mut Vec::new());
    assert!(m.extra.flag2, "at 50 the dash has not run down yet");
}

/// `Camel.tick` with `refuseToMove`: the head is clamped to the body's
/// ±30 degrees (`Camel.getMaxHeadYRot`) while sitting, and a standing
/// camel's head is left alone.
#[test]
fn a_sitting_camels_head_stays_within_thirty_degrees_of_its_body() {
    let mut m = camel();
    m.extra.camel_sitting = true;
    m.body_yaw = 0.0;
    m.head_yaw = 80.0;
    ai_step(&mut m, &mut Vec::new());
    assert_eq!(m.head_yaw, 30.0);
    m.head_yaw = -80.0;
    ai_step(&mut m, &mut Vec::new());
    assert_eq!(m.head_yaw, -30.0);
    m.extra.camel_sitting = false;
    m.extra.egg_time = (i64::from(m.age) - 100) as i32;
    m.head_yaw = 80.0;
    ai_step(&mut m, &mut Vec::new());
    assert_eq!(m.head_yaw, 80.0, "standing, the head is free");
}

/// `Camel.tick` runs `setupAnimationStates` only on a client
/// (`level().isClientSide()`): the server copy resets the idle timer
/// without drawing its entity random, the client copy draws as vanilla.
#[test]
fn only_a_client_camel_draws_for_its_idle_animation() {
    let mut m = camel();
    m.extra.ints[0] = 0;
    let mut expected = m.random.clone();
    ai_step(&mut m, &mut Vec::new());
    assert_eq!(m.random.next_int(), expected.next_int(), "server: no draw");
    assert!((80..120).contains(&m.extra.ints[0]), "{}", m.extra.ints[0]);
    assert!(m.anim.states[3].started.is_some(), "the idle pose starts");

    m.extra.ints[0] = 0;
    let mut expected = m.random.clone();
    client_tick(&mut m, 1000);
    expected.next_int_bound(40).unwrap();
    assert_eq!(
        m.random.next_int(),
        expected.next_int(),
        "client: one nextInt(40) draw"
    );
    assert!((80..120).contains(&m.extra.ints[0]), "{}", m.extra.ints[0]);
}

#[test]
fn sitting_and_standing_up_take_their_transition_time() {
    let mut m = camel();
    register(&mut m);
    m.age = 100;
    let mut events = Vec::new();
    sit_down(&mut m, &mut events);
    assert!(sitting(&m) && refuse_to_move(&m));
    assert_eq!(pose_time(&m), 0);
    m.age += 40;
    assert!(sitting(&m) && refuse_to_move(&m));
    stand_up(&mut m, &mut events);
    assert!(!sitting(&m) && refuse_to_move(&m));
    m.age += 52;
    assert!(!refuse_to_move(&m));
}

/// `Camel.sitDown`, `standUp` and `standUpInstantly` each post
/// `GameEvent.ENTITY_ACTION` at the camel — for sculk sensors and wardens,
/// silent or not — and none of them posts one when the pose stays put.
#[test]
fn sitting_and_standing_post_entity_action() {
    let actions = |events: &[MobEvent]| -> Vec<[f64; 3]> {
        events
            .iter()
            .filter_map(|e| match e {
                MobEvent::GameEvent {
                    event, at, source, ..
                } if *event == "minecraft:entity_action" && *source == 1 => Some(*at),
                _ => None,
            })
            .collect()
    };
    let mut m = camel();
    register(&mut m);
    m.position = Vec3::new(1.5, 64.0, 2.5);
    m.age = 100;
    m.silent = true;
    let at = [1.5, 64.0, 2.5];
    let mut events = Vec::new();
    sit_down(&mut m, &mut events);
    assert_eq!(actions(&events), vec![at], "sitting down");
    events.clear();
    sit_down(&mut m, &mut events);
    assert!(actions(&events).is_empty(), "already sitting down");
    m.age += SIT_DOWN as u32;
    events.clear();
    stand_up(&mut m, &mut events);
    assert_eq!(actions(&events), vec![at], "standing up");
    events.clear();
    stand_up(&mut m, &mut events);
    assert!(actions(&events).is_empty(), "already standing");
    stand_up_instantly(&mut m, &mut events);
    assert_eq!(actions(&events), vec![at], "up at once");
}

/// `Entity.playSound` skips a silent entity: a `Silent` camel sits and
/// stands without `entity.camel.sit` or `entity.camel.stand`.
#[test]
fn a_silent_camel_sits_and_stands_without_a_sound() {
    let sounds = |events: &[MobEvent]| {
        events
            .iter()
            .filter(|e| matches!(e, MobEvent::Sound(..)))
            .count()
    };
    let mut m = camel();
    m.age = 100;
    let mut events = Vec::new();
    sit_down(&mut m, &mut events);
    assert_eq!(sounds(&events), 1, "a camel that is not silent sits aloud");
    m.age += SIT_DOWN as u32;
    stand_up(&mut m, &mut events);
    m.silent = true;
    m.age += 100;
    events.clear();
    sit_down(&mut m, &mut events);
    m.age += SIT_DOWN as u32;
    stand_up(&mut m, &mut events);
    assert_eq!(sounds(&events), 0, "{events:?}");
}

/// `Camel.actuallyHurt` stands the camel up before the damage, so no hit
/// leaves it kneeling and getting up for the next 52 ticks.
#[test]
fn a_hurt_camel_stands_up_at_once() {
    let mut m = camel();
    m.age = 600;
    let mut events = Vec::new();
    sit_down(&mut m, &mut events);
    m.age += SIT_DOWN as u32;
    assert!(sitting(&m), "sitting still");
    m.outbox.clear();
    assert!(m.damage(
        &mut crate::health::TestLevel::new(0).level(),
        1.0,
        Damage::of(DamageKind::Generic)
    ));
    assert!(!sitting(&m), "the hit stands it up");
    assert!(!refuse_to_move(&m), "at once, not over 52 ticks");
    assert!(
        m.outbox.iter().any(|e| matches!(e,
            MobEvent::GameEvent { event, source: 1, .. }
                if *event == "minecraft:entity_action")),
        "the stand posts entity_action: {:?}",
        m.outbox
    );
}

/// `Camel.tickRidden`: forward input stands a sitting camel up only when
/// it is not in a pose transition (`isInPoseTransition`).
#[test]
fn forward_input_waits_out_the_sit_down_animation() {
    let mut m = camel();
    m.age = 100;
    m.rider = Some(crate::mobs::equine::Rider {
        forward: 1.0,
        ..Default::default()
    });
    let mut events = Vec::new();
    sit_down(&mut m, &mut events);
    assert!(sitting(&m) && in_transition(&m));
    m.outbox.clear();
    crate::mobs::equine::ridden_step(&mut m, crate::test_resources::server_loop_context(), None);
    assert!(sitting(&m), "the input does not stand it up mid-animation");
    assert!(m.outbox.is_empty(), "and plays no stand sound");
    // On its belly: the same input stands it up.
    m.age += SIT_DOWN as u32;
    assert!(!in_transition(&m));
    crate::mobs::equine::ridden_step(&mut m, crate::test_resources::server_loop_context(), None);
    assert!(!sitting(&m), "forward stands it up");
    assert!(in_transition(&m), "over the 52 ticks it takes to get up");
    assert!(!m.outbox.is_empty(), "the server plays the sound");
    // The rider's client copy stands up as well, and leaves the sound to the server.
    m.extra.camel_sitting = true;
    m.age += SIT_DOWN as u32;
    m.extra.egg_time = 0;
    m.extra.client_side = true;
    m.outbox.clear();
    crate::mobs::equine::ridden_step(&mut m, crate::test_resources::server_loop_context(), None);
    assert!(!sitting(&m), "the client copy stands up too");
    assert!(m.outbox.is_empty(), "no sound: {:?}", m.outbox);
}

fn with_look_world(run: impl FnOnce(&mut Cx)) -> bool {
    with_test_world(&[], |w, _| {
        let mut test_level = crate::health::TestLevel::new(7);
        let mut level = test_level.level();
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut level,
            events: &mut events,
        };
        run(&mut cx);
    })
}

fn tick_look_goals(goals: &mut crate::mobs::goals::GoalSelector, m: &mut Mob, cx: &mut Cx) {
    // Mob.serverAiStep's cadence: the selector runs every other
    // tick, the goals that want every tick run on both.
    let id_based = i64::from(m.age) + i64::from(m.id);
    if id_based % 2 != 0 && m.age > 1 {
        goals.tick_running(m, cx, false);
    } else {
        goals.tick(m, cx);
    }
}

/// `CamelAi`'s brain `RandomLookAround(UniformInt.of(150, 250), 30.0F,
/// 0.0F, 0.0F)`: a new look every 150 to 250 ticks, at most 30 degrees
/// off the body's yaw, held by `LookAtTargetSink` for 45 to 90 ticks.
#[test]
fn the_look_around_waits_150_to_250_ticks_and_stays_near_the_body() {
    let mut m = camel();
    m.yaw = 40.0;
    m.body_yaw = 40.0;
    m.head_yaw = 40.0;
    let mut looks: Vec<(i64, f32)> = Vec::new();
    let mut wanted = m.ai.look.wanted;
    let ran = with_look_world(|cx| {
        let mut goals = std::mem::take(&mut m.ai.goals);
        for tick in 0..1000 {
            m.age += 1;
            tick_look_goals(&mut goals, &mut m, cx);
            if m.ai.look.wanted != wanted {
                wanted = m.ai.look.wanted;
                let (dx, dz) = (wanted[0] - m.position.x, wanted[2] - m.position.z);
                let yaw = horizon_core::geometry::trig::atan2_degrees(dz, dx) - 90.0;
                looks.push((tick, crate::mobs::living::wrap(yaw - m.body_yaw)));
            }
        }
        m.ai.goals = goals;
    });
    if !ran {
        return;
    }
    assert!(looks.len() >= 4, "a look every 150 to 250 ticks: {looks:?}");
    for pair in looks.windows(2) {
        let gap = pair[1].0 - pair[0].0;
        assert!(
            (150..=252).contains(&gap),
            "looks {gap} ticks apart: {looks:?}"
        );
    }
    for (tick, off) in &looks {
        assert!(
            off.abs() <= 30.0,
            "the look at tick {tick} is {off} degrees off the body"
        );
    }
}

/// `RandomLookAround` starts only while `LOOK_TARGET` is absent: a
/// tempting player (`Tempt`, `LookAtPlayer`: a higher `LOOK` goal) keeps
/// the head on them, held look or not, while `GAZE_COOLDOWN_TICKS` still
/// runs out, so the next look comes as soon as they are gone.
#[test]
fn the_look_around_gives_way_to_a_higher_look() {
    use crate::mobs::goals::{BrainLookAround, GoalSelector, LOOK};
    use std::sync::atomic::{AtomicBool, Ordering};
    const PLAYER: [f64; 3] = [9.0, 66.0, 9.0];
    /// A tempting player: `LOOK` at priority 3, while `on`.
    #[derive(Clone, Debug)]
    struct Tempting(Arc<AtomicBool>);
    impl Goal for Tempting {
        goal_clone!();
        fn flags(&self) -> u8 {
            LOOK
        }
        fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
            self.0.load(Ordering::Relaxed)
        }
        fn every_tick(&self) -> bool {
            true
        }
        fn tick(&mut self, m: &mut Mob, _: &mut Cx) {
            m.look_at(PLAYER);
        }
    }
    let on = Arc::new(AtomicBool::new(false));
    let mut goals = GoalSelector::default();
    goals.add(3, Tempting(on.clone()));
    goals.add(7, BrainLookAround::new((150, 250), 30.0, 0.0, 0.0));
    let mut m = camel();
    let start = m.ai.look.wanted;
    // (tick, wanted) after each tick.
    let mut seen: Vec<(u32, [f64; 3])> = Vec::new();
    let ran = with_look_world(|cx| {
        for tick in 1..=400u32 {
            // The player turns up after the first look, and leaves once
            // its cooldown (at most 251 ticks) is long over.
            on.store((20..300).contains(&tick), Ordering::Relaxed);
            m.age = tick;
            tick_look_goals(&mut goals, &mut m, cx);
            seen.push((tick, m.ai.look.wanted));
        }
    });
    if !ran {
        return;
    }
    let first = seen
        .iter()
        .find(|(_, w)| *w != start)
        .expect("a first look");
    assert!(first.0 < 20, "the first look comes at once: {first:?}");
    for (tick, wanted) in &seen[21..299] {
        assert_eq!(*wanted, PLAYER, "tick {tick}: the head stays on the player");
    }
    let next = seen[299..]
        .iter()
        .find(|(_, w)| *w != PLAYER)
        .expect("a look after the player leaves");
    assert!(
        next.0 <= 301,
        "the cooldown ran out meanwhile: the next look at once, not at {}",
        next.0
    );
}

#[test]
fn last_pose_tick_is_a_time_not_a_sign() {
    let mut m = camel();
    register(&mut m);
    m.age = 30;
    // Stood up at game time 1000; now 1030.
    m.extra.egg_time = 0;
    assert_eq!(synced_pose_tick(&m, 1030), 1000);
    m.extra.camel_sitting = true;
    assert_eq!(synced_pose_tick(&m, 1030), -1000);
}

#[test]
fn a_loaded_camel_keeps_its_pose_time() {
    let mut m = camel();
    register(&mut m);
    let types = types(&m);
    let load = |tick: i64, now: i64| {
        let (tag, _) = horizon_core::nbt::parse_snbt(&format!(
            "{{id:\"minecraft:camel\",Pos:[0.0d,0.0d,0.0d],LastPoseTick:{tick}L}}"
        ))
        .unwrap();
        let mut m = crate::entity_nbt::mob_from_nbt(&tag, &types, 2, None).unwrap();
        finish_load(&mut m, now);
        m
    };
    // Standing for a long time: free to move at once.
    let m = load(1000, 5000);
    assert!(!sitting(&m) && !refuse_to_move(&m));
    // Stood up 5 ticks ago: still getting up.
    let m = load(1000, 1005);
    assert!(!sitting(&m) && refuse_to_move(&m));
    assert_eq!(pose_time(&m), 5);
    // Sat 5 ticks ago: pose time 5, not 401.
    let m = load(-1000, 1005);
    assert!(sitting(&m));
    assert_eq!(pose_time(&m), 5);
    // No tag: standing.
    let (tag, _) =
        horizon_core::nbt::parse_snbt("{id:\"minecraft:camel\",Pos:[0.0d,0.0d,0.0d]}").unwrap();
    let mut m = crate::entity_nbt::mob_from_nbt(&tag, &types, 2, None).unwrap();
    finish_load(&mut m, 5000);
    assert!(!refuse_to_move(&m));
}

/// A loaded camel that has not ticked yet saves the game time it was
/// loaded with, however much game time passes (`Camel.addAdditionalSaveData`
/// writes the synced value unchanged).
#[test]
fn a_camel_that_does_not_tick_saves_its_loaded_pose_tick() {
    let mut m = camel();
    register(&mut m);
    let types = types(&m);
    for tick in [200, -200, 0] {
        let (tag, _) = horizon_core::nbt::parse_snbt(&format!(
            "{{id:\"minecraft:camel\",Pos:[0.0d,0.0d,0.0d],LastPoseTick:{tick}L}}"
        ))
        .unwrap();
        let mut m = crate::entity_nbt::mob_from_nbt(&tag, &types, 2, None).unwrap();
        finish_load(&mut m, 5000);
        for now in [5000, 5007, 6000] {
            assert_eq!(synced_pose_tick(&m, now), tick, "{tick} at {now}");
        }
        // Ticking keeps it: age and game time advance together.
        tick_age(&mut m, 5001);
        assert_eq!(synced_pose_tick(&m, 5001), tick);
    }
}

/// `Camel.canMate`: both sides answer `AbstractHorse.canParent` — not a
/// vehicle or a passenger and at full health (a camel's `isTamed` is
/// always true, so only those two can fail). A hurt or ridden camel must
/// not start breeding even while it is in love.
#[test]
#[ignore = "daily"]
fn a_wounded_or_ridden_camel_does_not_breed() {
    let mut pair = None;
    let ran = with_test_world(&[], |_, types| {
        let kind = Arc::new(types.types["minecraft:camel"].clone());
        let make = |id: u32, x: f64| {
            let mut m = Mob::new(id, kind.clone(), Vec3::new(x, 64.0, 0.5), 0.0);
            register(&mut m);
            m.extra.in_love = 600;
            m.on_ground = true;
            m
        };
        pair = Some((make(1, 0.5), make(2, 2.5)));
    });
    assert!(ran, "vanilla data is missing");
    let Some((mut a, b)) = pair else {
        return;
    };
    let partner = b.seen(None, &crate::items::Items::empty());
    let mut events = Vec::new();
    let mut fixture = crate::health::TestLevel::new(0);
    let ran = with_test_world(&[partner], |w, _| {
        let mut cx = Cx {
            w,
            level: &mut fixture.level(),
            events: &mut events,
        };
        let mut breed = Breed::new(1.0);
        assert!(
            breed.can_use(&mut a, &mut cx),
            "two healthy camels should breed"
        );
        let max = a.attrs.max_health;
        a.health = max - 1.0;
        assert!(
            !breed.can_use(&mut a, &mut cx),
            "a wounded camel should not breed"
        );
        a.health = max;
        a.extra.rider = Some(3);
        assert!(
            !breed.can_use(&mut a, &mut cx),
            "a ridden camel should not breed"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `SetWalkTargetFromLookTarget.create(2.0, 3)` under
/// `triggerIf(!refuseToMove, …)`: a standing camel walks toward the
/// player it looks at (within 6) while farther than 3 away, a sitting
/// one never starts, and sitting down mid-approach stops it.
#[test]
#[ignore = "daily"]
fn a_camel_walks_toward_the_player_it_looks_at_when_not_sitting() {
    fn build(world: &mut crate::world::World, registry: &horizon_world::registry::BlockRegistry) {
        let stone = registry.default_state("minecraft:stone").unwrap();
        for cx in -4..4 {
            for cz in -4..4 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -16..16 {
            for z in -16..16 {
                world.set(x, -1, z, stone).unwrap();
            }
        }
    }
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, _| {
        let mut test_level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let scenario = |player_x: f64| {
            let mut w = w.clone();
            w.player = Some(crate::mobs::world::test_player(Vec3::new(
                player_x, 0.0, 0.5,
            )));
            w
        };
        let camel_at = |sitting: bool| {
            let mut m = camel();
            m.position = Vec3::new(0.5, 0.0, 0.5);
            m.on_ground = true;
            m.extra.camel_sitting = sitting;
            m
        };
        // Standing camel, player 5 blocks away: the walk starts at 2.0,
        // and sitting down mid-approach stops it.
        let w = scenario(5.5);
        let mut m = camel_at(false);
        let mut cx = Cx {
            w: &w,
            level: &mut test_level.level(),
            events: &mut events,
        };
        m.ai.look.wanted = [5.5, 1.62, 0.5];
        m.ai.look.cooldown = 2;
        let mut goal = WalkToLookTarget { target_block: None };
        assert!(goal.can_use(&mut m, &mut cx), "a player 5 blocks away");
        goal.start(&mut m, &mut cx);
        assert_eq!(m.ai.nav.speed_modifier, 2.0, "walks at 2.0");
        m.extra.camel_sitting = true;
        assert!(
            !goal.can_continue(&mut m, &mut cx),
            "sitting down stops the approach"
        );
        m.extra.camel_sitting = false;
        assert!(
            goal.can_continue(&mut m, &mut cx),
            "still approaching from 5"
        );
        // The player sidesteps: the walk re-targets to its new block
        // instead of finishing the route to the old one.
        let mut w2 = w.clone();
        w2.player = Some(crate::mobs::world::test_player(Vec3::new(0.5, 0.0, 5.5)));
        m.ai.look.wanted = [0.5, 1.62, 5.5];
        m.ai.look.cooldown = 2;
        let mut cx = Cx {
            w: &w2,
            level: &mut test_level.level(),
            events: &mut events,
        };
        goal.tick(&mut m, &mut cx);
        assert_eq!(
            m.ai.nav.path.as_ref().map(|path| path.target),
            Some([0, 0, 5]),
            "the walk follows the player to its new block"
        );
        // Looking at a random point instead: no walk starts, though the
        // player is visible 5 blocks away.
        let mut m = camel_at(false);
        m.ai.look.wanted = [1.5, 1.62, 0.5];
        m.ai.look.cooldown = 2;
        let mut goal = WalkToLookTarget { target_block: None };
        assert!(
            !goal.can_use(&mut m, &mut cx),
            "the look target is a random point, not the player"
        );
        // An expired look (coordinates left behind, cooldown run out)
        // does not count either.
        let mut m = camel_at(false);
        m.ai.look.wanted = [0.5, 1.62, 5.5];
        m.ai.look.cooldown = 0;
        let mut goal = WalkToLookTarget { target_block: None };
        assert!(
            !goal.can_use(&mut m, &mut cx),
            "the look at the player has expired"
        );
        // Sitting camel, player within 3, or past the look range: no walk.
        let mut sitting_camel = camel_at(true);
        let mut goal = WalkToLookTarget { target_block: None };
        assert!(
            !goal.can_use(&mut sitting_camel, &mut cx),
            "a sitting camel refuses to move"
        );
        for player_x in [2.5, 3.6, 20.5] {
            let w = scenario(player_x);
            let mut m = camel_at(false);
            m.ai.look.wanted = [player_x, 1.62, 0.5];
            m.ai.look.cooldown = 2;
            let mut cx = Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            let mut goal = WalkToLookTarget { target_block: None };
            assert!(!goal.can_use(&mut m, &mut cx), "player at {player_x}");
        }
        // Through the selector, with no manual look point: LookAtPlayer
        // acquires the player on its own, the walk starts, and a gradual
        // sidestep re-targets instead of stopping the walk.
        let mut w = scenario(5.5);
        let mut m = camel_at(false);
        let mut goals = crate::mobs::goals::GoalSelector::default();
        goals.add(5, WalkToLookTarget { target_block: None });
        goals.add(6, LookAtPlayer::new(6.0));
        m.ai.goals = goals;
        let mut goals = std::mem::take(&mut m.ai.goals);
        for _ in 0..400 {
            let mut cx = Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            goals.tick(&mut m, &mut cx);
            if goals.is_running("WalkToLookTarget") {
                break;
            }
        }
        assert!(
            goals.is_running("WalkToLookTarget"),
            "the look goal acquired the player"
        );
        for i in 1..=20 {
            w.player = Some(crate::mobs::world::test_player(Vec3::new(
                5.5 - 0.1 * f64::from(i),
                0.0,
                0.5 + 0.1 * f64::from(i),
            )));
            let mut cx = Cx {
                w: &w,
                level: &mut test_level.level(),
                events: &mut events,
            };
            goals.tick(&mut m, &mut cx);
        }
        assert!(
            goals.is_running("WalkToLookTarget"),
            "the walk survives the sidestep"
        );
        assert_eq!(
            m.ai.nav.path.as_ref().map(|path| path.target),
            Some([3, 0, 2]),
            "the walk re-targeted to the player's new block"
        );
    });
    assert!(ran, "vanilla data is missing");
}

/// `CamelAi.RandomSitting.checkExtraStartConditions` ends with
/// `body.canCamelChangePose()`. `Camel.canCamelChangePose` is
/// `wouldNotSuffocateAtTargetPose(STANDING)` while it sits: the standing
/// box is 2.375 tall against the sitting pose's 0.945, so a sitting camel
/// under a two-block ceiling has no room to stand and must not try.
#[test]
#[ignore = "daily"]
fn a_camel_changes_pose_only_when_the_other_pose_fits() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            for x in -1..=1 {
                for z in -1..=1 {
                    world.chunks.insert(
                        (x, z),
                        std::sync::Arc::new(crate::chunk::Chunk::empty(x, z)),
                    );
                }
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in -2..=2 {
                for z in -2..=2 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
            // In the standing camel's box (y 64..66.375) but above the
            // sitting one (y 64..64.945): blocks standing only.
            world.set(0, 65, 0, stone).unwrap();
        },
        |w, types| {
            let kind = std::sync::Arc::new(types.types["minecraft:camel"].clone());
            let sitting_camel = |id: u32, x: f64| {
                let mut m = Mob::new(id, kind.clone(), Vec3::new(x, 64.0, 0.5), 0.0);
                register(&mut m);
                m.extra.camel_sitting = true;
                // 20 seconds in the pose (`getPoseTime() >= 20 * 20`).
                m.extra.egg_time = (i64::from(m.age) - 401) as i32;
                m.on_ground = true;
                m.random.set_seed(1234 + i64::from(id));
                m
            };
            // Under the ceiling, and out in the open.
            let mut blocked = sitting_camel(1, 0.5);
            let mut open = sitting_camel(2, 5.5);
            let mut events = Vec::new();
            let mut fixture = crate::health::TestLevel::new(0);
            let mut cx = Cx {
                w,
                level: &mut fixture.level(),
                events: &mut events,
            };
            let mut goal = RandomSitting;
            assert!(
                !goal.can_use(&mut blocked, &mut cx),
                "a sitting camel stood up into the ceiling"
            );
            assert!(
                goal.can_use(&mut open, &mut cx),
                "with room to stand the goal should fire"
            );
        },
    );
    assert!(ran, "vanilla data is missing");
}

/// A mod's `ridden_travel` changes what a ridden mount travels on and the way it faces.
#[test]
fn a_ridden_mount_travels_on_what_a_mod_answers() {
    crate::native_client_hooks::test_hooks::install();
    let settings = std::env::temp_dir().join(format!("horizon-ridden-{}", std::process::id()));
    std::fs::create_dir_all(settings.join("rules_mod")).unwrap();
    std::fs::write(settings.join("rules_mod").join("ridden"), "on").unwrap();
    let inputs = std::sync::Arc::new(horizon_world::native_load_context::LoadInputs::new(
        Default::default(),
        settings,
    ));
    let context = horizon_world::native_load_context::LoadContext::new(
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
        inputs,
        [],
    )
    .loop_context(
        horizon_world::native_load_context::LoopSide::Server,
        ["rules_mod"],
    );
    let mut m = camel();
    m.age = 100;
    m.rider = Some(crate::mobs::equine::Rider {
        forward: 1.0,
        entity: 7,
        ..Default::default()
    });
    crate::mobs::equine::ridden_step(&mut m, &context, None);
    assert_eq!((m.ai.xxa, m.ai.zza), (7.0, -1.0));
    assert_eq!((m.yaw, m.body_yaw, m.head_yaw), (90.0, 90.0, 90.0));
}

/// Both sides ask a mod with the same input, whatever the rider's client scaled its keys by, and
/// the turn a client's move made is read once.
#[test]
fn a_mod_reads_the_same_ridden_input_on_both_sides() {
    use crate::mobs::equine::{Rider, full_strength};
    let at = |key: f32| {
        let rider = Rider {
            strafe: key,
            forward: -key,
            ..Default::default()
        };
        let input = [rider.strafe * 0.5, 0.0, rider.forward * 0.25];
        full_strength(input, rider, crate::mobs::Species::Camel)
    };
    assert_eq!(at(0.98), at(1.0));
    assert_eq!(at(1.0), [0.5, 0.0, -0.25]);
    let inputs = std::sync::Arc::new(horizon_world::native_load_context::LoadInputs::new(
        Default::default(),
        std::env::temp_dir(),
    ));
    let context = horizon_world::native_load_context::LoadContext::new(
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
        inputs,
        [],
    )
    .loop_context(horizon_world::native_load_context::LoopSide::Server, []);
    let mut m = camel();
    m.age = 100;
    m.rider = Some(Rider::default());
    m.extra.turned_from = Some([45.0, 0.0]);
    crate::mobs::equine::ridden_step(&mut m, &context, None);
    assert_eq!(m.extra.turned_from, None);
}
