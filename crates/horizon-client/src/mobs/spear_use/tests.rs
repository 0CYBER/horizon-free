use super::{
    Mob, REACH, Who, candidates, charge_speed_modifier, count_use_tick, is_using_item, mob_reach,
    motion, seconds_to_disable_blocking, stab_attack, start_using_item,
};
use crate::mobs::MobEvent;
use crate::mobs::Species;
use crate::mobs::world::with_test_world;
use horizon_core::geometry::Vec3;
use std::sync::Arc;

fn spear_zombie() -> Mob {
    let mut m = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
    m.extra.set_slot_id(
        horizon_items::equipment::MAINHAND,
        Some("minecraft:iron_spear".into()),
    );
    m
}

/// The issue's repro (#20718): a zombie's stick given a `weapon` component
/// disables a shield for its seconds (the stack's component, not the
/// item's default), and the main hand's weapon disables nothing while the
/// off hand is in use.
#[test]
fn the_held_stacks_weapon_component_decides_a_shields_cooldown() {
    let items = crate::items::Items::empty();
    let mut m = spear_zombie();
    let mut stick = crate::items::ItemStack::new("minecraft:stick", 1);
    assert_eq!(seconds_to_disable_blocking(&m, &items), 0.0, "no weapon");
    let weapon =
        crate::item_data::command_components("[weapon={disable_blocking_for_seconds:5f}]").unwrap();
    (stick.damage, stick.extra) = crate::item_data::decode_components(Some(&weapon));
    m.extra.set_main_hand_stack(Some(stick));
    assert_eq!(seconds_to_disable_blocking(&m, &items), 5.0, "the stack's");

    m.extra.using_item = 1;
    m.extra.using_off_hand = true;
    assert_eq!(
        seconds_to_disable_blocking(&m, &items),
        0.0,
        "off hand in use"
    );
    m.extra.using_off_hand = false;
    assert_eq!(
        seconds_to_disable_blocking(&m, &items),
        5.0,
        "main hand in use"
    );
}

/// `LivingEntity.getKnockback` of a stab: the attacker's
/// `attack_knockback` attribute (the ravager's base 1.5) plus its
/// Knockback enchantment level (1), halved — a push of 1.25 after the
/// stab's own 0.4.
#[test]
#[ignore = "daily"]
fn a_stabs_knockback_counts_the_attack_knockback_attribute() {
    use crate::mobs::{Who, gear};
    let mut powers: Vec<f64> = Vec::new();
    let ran = with_test_world(&[], |w, types| {
        let mut m = Mob::new(
            1,
            Arc::new(types.types["minecraft:ravager"].clone()),
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        );
        m.extra
            .set_main_hand_stack(Some(crate::items::ItemStack::new(
                "minecraft:iron_spear",
                1,
            )));
        gear::upgrade(&mut m, gear::MAIN, "minecraft:knockback", 1);
        let mut events = Vec::new();
        assert!(stab_attack(
            &mut m,
            Who::Mob(2),
            5.0,
            (true, true, false),
            w,
            &mut events
        ));
        powers = events
            .iter()
            .filter_map(|e| match e {
                MobEvent::Knockback { power, .. } => Some(*power),
                _ => None,
            })
            .collect();
    });
    if !ran {
        return;
    }
    assert_eq!(powers, vec![f64::from(0.4_f32), 1.25]);
}

/// `ItemStack.getDamageSource` of a stab: the stack's `damage_type`
/// component replaces the spear type for a mob victim and for the
/// player, and a mob victim's hit is followed by its post-attack event.
#[test]
#[ignore = "daily"]
fn a_stab_reads_the_stacks_damage_type_component() {
    use crate::mobs::{DamageKind, Who};
    use horizon_core::nbt::Tag;
    let mut out: Vec<String> = Vec::new();
    let ran = with_test_world(&[], |w, types| {
        let mut spear = crate::items::ItemStack::new("minecraft:iron_spear", 1);
        spear.data_mut().set_other(
            "minecraft:damage_type",
            Some(Tag::String("minecraft:generic".into())),
        );
        let mut m = Mob::new(
            1,
            Arc::new(types.types["minecraft:zombie"].clone()),
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        );
        m.extra.set_main_hand_stack(Some(spear));
        let mut events = Vec::new();
        assert!(stab_attack(
            &mut m,
            Who::Mob(2),
            5.0,
            (true, false, false),
            w,
            &mut events
        ));
        for e in &events {
            match e {
                MobEvent::AttackMob { source, .. } => match source.kind {
                    DamageKind::Named(named) => out.push(named.name.to_owned()),
                    other => out.push(format!("{other:?}")),
                },
                MobEvent::StabPostAttack {
                    attacker,
                    target,
                    damage_type,
                } => {
                    out.push(format!("post {attacker}->{target} {damage_type}"));
                }
                _ => {}
            }
        }
        let mut events = Vec::new();
        assert!(stab_attack(
            &mut m,
            Who::Player,
            5.0,
            (true, false, false),
            w,
            &mut events
        ));
        for e in &events {
            if let MobEvent::DamagePlayer { kind, .. } = e {
                out.push((*kind).to_owned());
            }
        }
    });
    if !ran {
        return;
    }
    assert_eq!(
        out,
        vec![
            "minecraft:generic",
            "post 1->2 minecraft:generic",
            "minecraft:generic",
        ]
    );
}

/// `LivingEntity.stabAttack` runs Fire Aspect only when the stab's
/// damage landed: stabbing the player queues `IgniteIfHit` after the
/// damage, never the unconditional `Ignite` that would burn a player
/// whose hit the hurt cooldown refused.
#[test]
#[ignore = "daily"]
fn a_stab_of_the_player_ignites_only_if_the_hit_lands() {
    use crate::mobs::{Who, gear};
    let mut ignites: Vec<String> = Vec::new();
    let ran = with_test_world(&[], |w, types| {
        let mut m = Mob::new(
            1,
            Arc::new(types.types["minecraft:zombie"].clone()),
            Vec3::new(0.5, 64.0, 0.5),
            0.0,
        );
        gear::upgrade(&mut m, gear::MAIN, "minecraft:fire_aspect", 1);
        let mut events = Vec::new();
        assert!(stab_attack(
            &mut m,
            Who::Player,
            5.0,
            (true, false, false),
            w,
            &mut events
        ));
        for e in &events {
            match e {
                MobEvent::IgniteIfHit(who, seconds) => {
                    ignites.push(format!("if-hit {who:?} {seconds}"));
                }
                MobEvent::Ignite(who, seconds) => {
                    ignites.push(format!("unconditional {who:?} {seconds}"));
                }
                _ => {}
            }
        }
    });
    if !ran {
        return;
    }
    assert_eq!(ignites, vec!["if-hit Player 4"]);
}

/// `LivingEntity.stabAttack` ends with `playAttackSound` when the stab
/// affected its target: an axolotl's stab sounds its attack, a silent
/// one's does not, and a zombie's has no override to play. A damaging
/// stab of a mob leaves the axolotl sound to `mob_hits_mob` (which
/// plays it when the hit lands), so the stab does not play it twice;
/// a damaging stab of the player still plays it once here.
#[test]
#[ignore = "daily"]
fn a_stab_plays_the_attackers_attack_sound() {
    use crate::mobs::Who;
    let mut heard: Vec<Vec<&'static str>> = Vec::new();
    let ran = with_test_world(&[], |w, types| {
        for (kind, silent, who, deals_damage) in [
            ("minecraft:axolotl", false, Who::Mob(2), false),
            ("minecraft:axolotl", true, Who::Mob(2), false),
            ("minecraft:zombie", false, Who::Mob(2), false),
            ("minecraft:axolotl", false, Who::Mob(2), true),
            ("minecraft:axolotl", false, Who::Player, true),
        ] {
            let mut m = Mob::new(
                1,
                Arc::new(types.types[kind].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            m.silent = silent;
            m.extra
                .set_main_hand_stack(Some(crate::items::ItemStack::new(
                    "minecraft:iron_spear",
                    1,
                )));
            let mut events = Vec::new();
            assert!(stab_attack(
                &mut m,
                who,
                5.0,
                (deals_damage, true, false),
                w,
                &mut events
            ));
            heard.push(
                events
                    .iter()
                    .filter_map(|e| match e {
                        MobEvent::Sound(sound, _, volume, pitch)
                            if *volume == 1.0 && *pitch == 1.0 =>
                        {
                            Some(*sound)
                        }
                        _ => None,
                    })
                    .collect(),
            );
        }
    });
    if !ran {
        return;
    }
    assert_eq!(
        heard,
        vec![
            vec!["entity.axolotl.attack"],
            Vec::<&'static str>::new(),
            Vec::<&'static str>::new(),
            Vec::<&'static str>::new(),
            vec!["entity.axolotl.attack"],
        ]
    );
}

fn candidate_ids(attacker: &Mob, world: &crate::mobs::MobWorld<'_>) -> Vec<Who> {
    candidates(attacker, world)
        .into_iter()
        .map(|c| c.who)
        .collect()
}

/// The spear reads of a rider come from its root vehicle, not the mount
/// it sits on: a zombie on a cow on a zombie horse charges at the horse's
/// 1.4 with the horse's motion, and no mob on its stack is a stab
/// candidate, while a bystander still is.
#[test]
#[ignore = "daily"]
fn a_riders_charge_motion_and_candidates_come_from_its_root_vehicle() {
    let items = crate::items::Items::empty();
    let at = |id: u32, species: Species, pos: Vec3| {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = species;
        Mob::new(id, Arc::new(kind), pos, 0.0)
    };
    let mut rider = at(1, Species::Zombie, Vec3::ZERO);
    rider.extra.mount = Some(2);
    let mut middle = at(2, Species::Cow, Vec3::ZERO);
    middle.extra.mount = Some(3);
    let mut horse = at(3, Species::ZombieHorse, Vec3::ZERO);
    horse.previous = Vec3::new(-0.5, 0.0, 0.0);
    let mut co_rider = at(5, Species::Cow, Vec3::ZERO);
    co_rider.extra.mount = Some(2);
    let bystander = at(4, Species::Cow, Vec3::new(1.0, 0.0, 0.0));
    let others = [middle, horse, co_rider, bystander]
        .iter()
        .map(|m| m.seen(None, &items))
        .collect::<Vec<_>>();
    assert!(crate::mobs::world::with_test_world(&others, |w, _types| {
        assert_eq!(
            charge_speed_modifier(&rider, w),
            1.4,
            "the root vehicle's chargeSpeedModifier, not the cow's"
        );
        assert_eq!(
            motion(&rider, w, Vec3::new(9.0, 0.0, 0.0)),
            Vec3::new(10.0, 0.0, 0.0),
            "the root vehicle's known speed per second"
        );
        let whos = candidate_ids(&rider, w);
        assert_eq!(
            whos,
            [Who::Mob(4)],
            "only the bystander is on the stack's outside"
        );
        // The player target obeys the same rule: a player riding the
        // attacker's cow shares its root vehicle and is skipped, one
        // riding the bystander (or unmounted) is a candidate.
        let mut p = crate::mobs::world::test_player(Vec3::ZERO);
        let mut on_stack = w.clone();
        p.passenger = true;
        p.riding_vehicle = Some(2);
        on_stack.player = Some(p.clone());
        let whos = candidate_ids(&rider, &on_stack);
        assert_eq!(whos, [Who::Mob(4)], "a co-rider player is skipped");
        let mut off_stack = w.clone();
        p.riding_vehicle = Some(4);
        off_stack.player = Some(p);
        let whos = candidate_ids(&rider, &off_stack);
        assert_eq!(
            whos,
            [Who::Player, Who::Mob(4)],
            "a player on another stack is a candidate"
        );
        // Unmounted, the player's own id is its root: a mob riding the
        // player cannot stab it, the rider on the cow still can.
        let mut unmounted_player = w.clone();
        let mut p = crate::mobs::world::test_player(Vec3::ZERO);
        p.passenger = false;
        unmounted_player.player = Some(p);
        unmounted_player.player_identity = Some(([0; 4], 99));
        let mut on_player = at(8, Species::Zombie, Vec3::ZERO);
        on_player.extra.mount = Some(99);
        let whos = candidate_ids(&on_player, &unmounted_player);
        assert!(
            !whos.contains(&Who::Player),
            "a mob on the player cannot stab it"
        );
        let whos = candidate_ids(&rider, &unmounted_player);
        assert!(
            whos.contains(&Who::Player),
            "an unmounted player is a candidate for other mobs"
        );
    }));
    let unmounted = at(1, Species::Zombie, Vec3::ZERO);
    assert!(crate::mobs::world::with_test_world(&others, |w, _types| {
        assert_eq!(charge_speed_modifier(&unmounted, w), 1.0);
    }));
}

/// `KineticWeapon.damageEntities` reaches with the held stack's
/// `attack_range` (`LivingEntity.getAttackRangeWith`): a patch replaces
/// the builtin spear reach (scaled by its `mob_factor`), and removing
/// the component falls back to `AttackRange.defaultFor`.
#[test]
fn a_mobs_stab_reach_follows_its_stacks_attack_range() {
    let spear = |components: &str| {
        let mut stack = crate::items::ItemStack::new("minecraft:iron_spear", 1);
        let decoded = crate::item_data::command_components(components).unwrap();
        (stack.damage, stack.extra) = crate::item_data::decode_components(Some(&decoded));
        stack
    };
    let reach = |stack: Option<crate::items::ItemStack>| {
        let mut m = spear_zombie();
        m.extra.set_main_hand_stack(stack);
        mob_reach(&m)
    };
    assert_eq!(
        reach(None),
        (
            REACH.min * REACH.mob_factor,
            REACH.max * REACH.mob_factor,
            REACH.hitbox_margin
        ),
        "no stack read: the builtin spear reach times mob_factor"
    );
    assert_eq!(
        reach(Some(spear(
            "[attack_range={min_reach:0.0,max_reach:6.5,hitbox_margin:0.125}]"
        ))),
        (0.0, 6.5, 0.125),
        "a patch to max_reach 6.5 (mob_factor defaults to 1)"
    );
    assert_eq!(
        reach(Some(spear(
            "[attack_range={min_reach:1.0,max_reach:6.5,hitbox_margin:0.25,mob_factor:0.5}]"
        ))),
        (0.5, 3.25, 0.25),
        "a patch scaled by its mob_factor"
    );
    assert_eq!(
        reach(Some(spear("[!minecraft:attack_range]"))),
        (0.0, 3.0, 0.0),
        "removed: AttackRange.defaultFor"
    );
}

/// `LivingEntity.stabAttack` on a passenger target: a type in
/// `#cannot_be_dismounted_by_item_usage` keeps its vehicle while the
/// damage and the pushes still land; a type outside it is dismounted.
#[test]
#[ignore = "daily"]
fn a_mobs_spear_stab_keeps_an_immune_passenger_mounted() {
    let items = crate::items::Items::empty();
    let target = |immune: bool| {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.flags.cannot_be_dismounted_by_item_usage = immune;
        let mut m = Mob::new(2, Arc::new(kind), Vec3::ZERO, 0.0);
        m.extra.mount = Some(99);
        m.seen(None, &items)
    };
    for immune in [true, false] {
        let others = [target(immune)];
        assert!(crate::mobs::world::with_test_world(&others, |w, _types| {
            let mut attacker = Mob::new(1, crate::mobs::sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
            let mut events = Vec::new();
            let affected = stab_attack(
                &mut attacker,
                Who::Mob(2),
                3.0,
                (true, true, true),
                w,
                &mut events,
            );
            assert!(affected, "immune={immune}");
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    MobEvent::AttackMob { target: 2, amount, .. } if *amount == 3.0
                )),
                "the damage lands, immune={immune}: {events:?}"
            );
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    MobEvent::Knockback {
                        target: Who::Mob(2),
                        ..
                    }
                )),
                "the knockback lands, immune={immune}: {events:?}"
            );
            let dismounted = events.iter().any(|e| {
                matches!(
                    e,
                    MobEvent::StabDismount {
                        target: Who::Mob(2)
                    }
                )
            });
            assert_eq!(dismounted, !immune, "immune={immune}: {events:?}");
        }));
    }
}

/// The counters a mod's `living_set_item_use_remaining` leaves a 72000
/// tick use at (remaining `i32::MIN`, `i32::MAX`, 0 and -5): the next
/// ticks count on without overflowing, and the use keeps running.
#[test]
fn a_use_counter_at_any_value_a_mod_sets_survives_the_next_ticks() {
    for counter in [i32::MAX, 1, 72_001, 72_006, i32::MAX - 1] {
        let mut m = spear_zombie();
        assert!(start_using_item(&mut m, false));
        m.extra.using_item = counter;
        for tick in 1..=3 {
            count_use_tick(&mut m);
            assert!(is_using_item(&m), "{counter} tick {tick}");
            assert_eq!(
                m.extra.using_item,
                counter.saturating_add(tick),
                "{counter} tick {tick}"
            );
        }
    }
}

/// `PiercingWeapon.canHitEntity`: a mob's stab candidates exclude a mob
/// invulnerable to a piercing weapon and a player it covers, entirely.
#[test]
#[ignore = "daily"]
fn stab_candidates_skip_invulnerable_targets() {
    let items = crate::items::Items::empty();
    let kind = crate::mobs::sensor_scan_tests::kind;
    let mut invulnerable = Mob::new(2, kind(), Vec3::new(1.0, 0.0, 0.0), 0.0);
    invulnerable.invulnerable_flag = true;
    let bystander = Mob::new(3, kind(), Vec3::new(-1.0, 0.0, 0.0), 0.0);
    let others = vec![
        invulnerable.seen(None, &items),
        bystander.seen(None, &items),
    ];
    let attacker = spear_zombie();
    let whos = |w: &crate::mobs::MobWorld<'_>| candidate_ids(&attacker, w);
    assert!(crate::mobs::world::with_test_world(&others, |w, _types| {
        assert_eq!(whos(w), [Who::Mob(3)], "the flagged mob is no candidate");
        let mut player = crate::mobs::world::test_player(Vec3::ZERO);
        player.entity_invulnerable = true;
        let mut covered = w.clone();
        covered.player = Some(player);
        assert_eq!(
            whos(&covered),
            [Who::Mob(3)],
            "a covered player is no candidate"
        );
        let mut covered = w.clone();
        covered.player = Some(crate::mobs::world::test_player(Vec3::ZERO));
        assert_eq!(
            whos(&covered),
            [Who::Player, Who::Mob(3)],
            "an uncovered player is a candidate"
        );
    }));
}
