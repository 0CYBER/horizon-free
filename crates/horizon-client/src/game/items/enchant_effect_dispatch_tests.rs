//! End-to-end `Hooks::enchant_effect_v2` dispatch across every melee pairing:
//! player -> mob, player -> player (direct and sweep), armed mob -> mob, and
//! armed mob -> player (melee and spear stab).
use super::creatures::SpawnSite;
use super::native_entity_refs::tests::with_game;
use super::native_guest_turn_tests::with_guests;
use horizon_client::{
    command::args::GameMode,
    items::ItemStack,
    mobs::{Damage, MobEvent},
    motion::PlayerMotion,
};
use horizon_core::geometry::Vec3;
use mod_api::{EnchantEffectEvent, EnchantEffectV2Event, Hooks, ModEntry, ServerHost};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Recorded {
    enchantment: String,
    kind: String,
    level: u32,
    attacker: u32,
    victim: u32,
    weapon: String,
    attacker_resolved: bool,
    victim_resolved: bool,
}

#[derive(Clone, Default)]
struct Listener(Arc<Mutex<Vec<Recorded>>>, Arc<Mutex<Vec<String>>>);

#[mod_api::__subscriptions]
impl Hooks for Listener {
    fn enchant_effect(&self, _host: &mut dyn ServerHost, event: &mut EnchantEffectEvent<'_>) {
        self.1.lock().unwrap().push(event.kind.to_owned());
    }

    fn enchant_effect_v2(&self, host: &mut dyn ServerHost, event: &mut EnchantEffectV2Event<'_>) {
        let weapon = mod_api::__private::item_key_id(event.weapon.item())
            .unwrap_or("")
            .to_owned();
        self.0.lock().unwrap().push(Recorded {
            enchantment: event.enchantment.to_owned(),
            kind: event.kind.to_owned(),
            level: event.level,
            attacker: event.attacker.id(),
            victim: event.victim.id(),
            weapon,
            attacker_resolved: host.living(event.attacker).is_some(),
            victim_resolved: host.living(event.victim).is_some(),
        });
    }
}

fn with_listener(listener: &Listener, test: impl FnOnce()) {
    let mods: mod_api::Mods = vec![ModEntry::new(
        "enchant_effect_probe",
        Box::new(listener.clone()),
    )]
    .into();
    mod_platform::testing::with_mods(mods, test);
}

/// Installs two test enchantments into the world's active tables:
/// - `example:blade` (mainhand): unconditional `example:mark` + `#minecraft:is_player_attack`-gated `example:player_only`
/// - `example:helm` (head-only): `example:helm_only`, which must never fire on a weapon
fn install_test_enchantments(game: &mut super::Game<'_>) {
    let features = game.level.enabled_features.clone();
    let packs = game.open_world_datapacks(&features).unwrap();
    let resources = game.options.resources.clone();
    game.world_tables = game
        .stage_world_tables(&packs, false, &resources)
        .unwrap()
        .0;
    if game.lan.is_none() {
        let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap();
        player.entity_id = 77;
        player.ground.on_ground = true;
        game.player = Some(player);
        // Admitted as a joined player is, so the local player's handle resolves.
        game.bind_local_player_residency();
    } else {
        prepare_survival_guest(game, 12, Vec3::new(3.0, 64.0, 4.0));
    }
    let blade = serde_json::json!({
        "description": "Blade",
        "supported_items": "minecraft:iron_sword",
        "weight": 1,
        "max_level": 2,
        "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0},
        "anvil_cost": 1,
        "slots": ["mainhand"],
        "effects": {
            "minecraft:post_attack": [
                {
                    "enchanted": "attacker",
                    "affected": "victim",
                    "effect": {"type": "example:mark", "amount": 1}
                },
                {
                    "enchanted": "attacker",
                    "affected": "victim",
                    "effect": {"type": "example:player_only"},
                    "requirements": {
                        "condition": "minecraft:damage_source_properties",
                        "predicate": {
                            "tags": [{"id": "minecraft:is_player_attack", "expected": true}]
                        }
                    }
                }
            ]
        }
    });
    let helm = serde_json::json!({
        "description": "Helm",
        "supported_items": "minecraft:iron_helmet",
        "weight": 1,
        "max_level": 1,
        "min_cost": {"base": 1, "per_level_above_first": 0},
        "max_cost": {"base": 1, "per_level_above_first": 0},
        "anvil_cost": 1,
        "slots": ["head"],
        "effects": {
            "minecraft:post_attack": [
                {
                    "enchanted": "attacker",
                    "affected": "victim",
                    "effect": {"type": "example:helm_only"}
                }
            ]
        }
    });
    let base = game.stations().enchantments.clone();
    let updated = Arc::new(
        base.with_entries([("example:blade", &blade), ("example:helm", &helm)])
            .unwrap()
            .unwrap(),
    );
    let tables = Arc::get_mut(game.world_tables.as_mut().unwrap()).unwrap();
    Arc::make_mut(&mut tables.stations).enchantments = updated.clone();
    Arc::make_mut(&mut tables.items).enchantments = updated;
}

fn enchanted_weapon(item: &str) -> ItemStack {
    let mut stack = ItemStack::new(item, 1);
    stack.set_crafting_enchantments(vec![
        (Arc::from("example:blade"), 2),
        (Arc::from("example:helm"), 1),
    ]);
    stack
}

fn prepare_survival_guest(game: &mut super::Game<'_>, conn: u32, pos: Vec3) {
    let mut motion = PlayerMotion::new(game.motion, pos).unwrap();
    motion.entity_id = conn as i32;
    // Standing on the ground, as a placed guest is: a charged sword hit
    // only sweeps from the ground (`Player.isSweepAttack`).
    motion.ground.on_ground = true;
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(conn, |g| {
            g.motion = Some(Box::new(motion));
            g.position = [pos.x, pos.y, pos.z];
            // The turn reads the record's ground flag, not the body's.
            g.on_ground = true;
            g.load_timeout = 0;
            g.loaded = true;
        })
        .unwrap();
    game.as_guest(conn, |g| {
        g.set_game_mode(GameMode::Creative);
        g.set_game_mode(GameMode::Survival);
    })
    .unwrap();
}

#[test]
#[ignore = "daily"]
fn a_players_hit_on_a_mob_tells_the_player_the_mob_and_the_sword() {
    let listener = Listener::default();
    with_listener(&listener, || {
        with_game(|game| {
            install_test_enchantments(game);
            game.set_game_mode(GameMode::Survival);
            game.selected = 0;
            game.inventory[0] = Some(enchanted_weapon("minecraft:iron_sword"));
            game.attack_ticks = 40;
            let player_id = game.own_entity_id() as u32;
            let p = game.player.as_ref().unwrap().position;
            let zombie = game
                .spawn_mob(
                    "minecraft:zombie",
                    [p.x + 1.5, p.y, p.z],
                    true,
                    SpawnSite::Raw,
                )
                .unwrap();
            let index = game.mobs.iter().position(|m| m.id == zombie).unwrap();
            game.attack_mob(index);

            let heard = listener.0.lock().unwrap();
            let kinds: Vec<&str> = heard.iter().map(|r| r.kind.as_str()).collect();
            assert_eq!(kinds, ["example:mark", "example:player_only"]);
            for r in heard.iter() {
                assert_eq!(r.enchantment, "example:blade");
                assert_eq!(r.level, 2);
                assert_eq!(r.attacker, player_id);
                assert_eq!(r.victim, zombie);
                assert_eq!(r.weapon, "minecraft:iron_sword");
                assert!(r.attacker_resolved);
                assert!(r.victim_resolved);
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_guests_hit_on_a_guest_tells_both_through_the_server() {
    let listener = Listener::default();
    with_listener(&listener, || {
        with_guests(|game| {
            install_test_enchantments(game);
            prepare_survival_guest(game, 13, Vec3::new(3.0, 64.0, 5.0));
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |guest| {
                    guest.inventory[guest.selected] =
                        Some(enchanted_weapon("minecraft:iron_sword"));
                })
                .unwrap();
            game.as_guest(12, |g| g.attack_ticks = 40).unwrap();
            let gi = game.guest_index(12).unwrap();
            assert!(game.guest_attack(12, gi, 13).unwrap());

            let heard = listener.0.lock().unwrap();
            let kinds: Vec<&str> = heard.iter().map(|r| r.kind.as_str()).collect();
            assert_eq!(kinds, ["example:mark", "example:player_only"]);
            for r in heard.iter() {
                assert_eq!(r.enchantment, "example:blade");
                assert_eq!(r.level, 2);
                assert_eq!(r.attacker, 12);
                assert_eq!(r.victim, 13);
                assert_eq!(r.weapon, "minecraft:iron_sword");
                assert!(r.attacker_resolved, "attacker handle must resolve");
                assert!(r.victim_resolved, "victim handle must resolve");
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_queued_stab_keeps_the_spear_after_a_hand_swap() {
    let listener = Listener::default();
    with_listener(&listener, || {
        with_guests(|game| {
            install_test_enchantments(game);
            prepare_survival_guest(game, 13, Vec3::new(3.0, 64.0, 6.0));
            let targets = game.stab_players_for(12);
            game.as_guest(12, |g| {
                g.stab_players = targets;
                g.attack_ticks = 40;
                *g.held_mut() = Some(enchanted_weapon("minecraft:iron_spear"));
                let stab = g.queue_player_stab(
                    0,
                    4.0,
                    true,
                    false,
                    false,
                    horizon_client::first_person::Hand::Main,
                ).unwrap();
                let kinetic = horizon_client::spear::Kinetic::of("minecraft:iron_spear").unwrap();
                g.keep_player_stabs(kinetic, false, true, vec![stab]);
                *g.held_mut() = Some(ItemStack::new("minecraft:stick", 1));
            })
            .unwrap();
            game.land_player_stabs();
            let heard = listener.0.lock().unwrap();
            let hit = heard.iter().find(|r| r.kind == "example:mark").unwrap();
            assert_eq!((hit.attacker, hit.victim), (12, 13));
            assert_eq!(hit.weapon, "minecraft:iron_spear");
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_guests_sweep_tells_each_swept_guest() {
    let listener = Listener::default();
    with_listener(&listener, || {
        with_guests(|game| {
            install_test_enchantments(game);
            // Place guest 13 beside the zombie so guest 12's sword sweep reaches guest 13.
            prepare_survival_guest(game, 13, Vec3::new(3.5, 64.0, 6.2));
            let zombie = game
                .spawn_mob("minecraft:zombie", [3.0, 64.0, 6.0], true, SpawnSite::Raw)
                .unwrap();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |guest| {
                    guest.inventory[guest.selected] =
                        Some(enchanted_weapon("minecraft:iron_sword"));
                })
                .unwrap();
            game.as_guest(12, |g| g.attack_ticks = 40).unwrap();
            let gi = game.guest_index(12).unwrap();
            assert!(game.guest_attack(12, gi, zombie as i32).unwrap());
            game.flush_sweeps();

            let heard = listener.0.lock().unwrap();
            let mob_hits: Vec<&Recorded> = heard.iter().filter(|r| r.victim == zombie).collect();
            let swept_hits: Vec<&Recorded> = heard.iter().filter(|r| r.victim == 13).collect();
            assert_eq!(
                mob_hits.len(),
                2,
                "expected mark + player_only on mob: {heard:?}"
            );
            assert_eq!(
                swept_hits.len(),
                2,
                "expected mark + player_only on swept guest: {heard:?}"
            );
            for r in swept_hits {
                assert_eq!(r.attacker, 12);
                assert_eq!(r.victim, 13);
                assert_eq!(r.weapon, "minecraft:iron_sword");
                assert!(r.attacker_resolved);
                assert!(r.victim_resolved);
            }
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_armed_mobs_hit_on_a_mob_tells_the_wielder() {
    let listener = Listener::default();
    with_listener(&listener, || {
        with_game(|game| {
            install_test_enchantments(game);
            let attacker = game
                .spawn_mob("minecraft:zombie", [2.0, 64.0, 2.0], true, SpawnSite::Raw)
                .unwrap();
            let victim = game
                .spawn_mob("minecraft:skeleton", [3.0, 64.0, 2.0], true, SpawnSite::Raw)
                .unwrap();
            game.mobs
                .iter_mut()
                .find(|m| m.id == attacker)
                .unwrap()
                .extra
                .set_main_hand_stack(Some(enchanted_weapon("minecraft:iron_sword")));
            let source = Damage::mob(attacker, [2.0, 64.0, 2.0]);
            game.handle_mob_events(vec![MobEvent::AttackMob {
                target: victim,
                amount: 3.0,
                source,
            }])
            .unwrap();

            let heard = listener.0.lock().unwrap();
            // mob_attack does NOT match #minecraft:is_player_attack, so only example:mark fires.
            let kinds: Vec<&str> = heard.iter().map(|r| r.kind.as_str()).collect();
            assert_eq!(kinds, ["example:mark"]);
            let r = &heard[0];
            assert_eq!(r.enchantment, "example:blade");
            assert_eq!(r.level, 2);
            assert_eq!(r.attacker, attacker);
            assert_eq!(r.victim, victim);
            assert_eq!(r.weapon, "minecraft:iron_sword");
            assert!(r.attacker_resolved);
            assert!(r.victim_resolved);
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_armed_mobs_hit_on_a_player_tells_the_wielder_and_the_player() {
    let listener = Listener::default();
    with_listener(&listener, || {
        with_game(|game| {
            install_test_enchantments(game);
            game.set_game_mode(GameMode::Survival);
            let player_id = game.own_entity_id() as u32;
            let p = game.player.as_ref().unwrap().position;
            let at = [p.x + 1.0, p.y, p.z];
            let zombie = game
                .spawn_mob("minecraft:zombie", at, true, SpawnSite::Raw)
                .unwrap();
            game.mobs
                .iter_mut()
                .find(|m| m.id == zombie)
                .unwrap()
                .extra
                .set_main_hand_stack(Some(enchanted_weapon("minecraft:iron_sword")));
            game.handle_mob_events(vec![MobEvent::AttackPlayer(3.0, at, zombie)])
                .unwrap();

            let heard = listener.0.lock().unwrap();
            let kinds: Vec<&str> = heard.iter().map(|r| r.kind.as_str()).collect();
            assert_eq!(kinds, ["example:mark"]);
            let r = &heard[0];
            assert_eq!(r.attacker, zombie);
            assert_eq!(r.victim, player_id);
            assert_eq!(r.weapon, "minecraft:iron_sword");
            assert!(r.attacker_resolved);
            assert!(r.victim_resolved);
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_armed_mobs_stab_on_a_player_tells_the_wielder_only_when_it_lands() {
    let listener = Listener::default();
    with_listener(&listener, || {
        with_game(|game| {
            install_test_enchantments(game);
            game.set_game_mode(GameMode::Survival);
            let player_id = game.own_entity_id() as u32;
            let p = game.player.as_ref().unwrap().position;
            let at = [p.x + 1.0, p.y, p.z];
            let zombie = game
                .spawn_mob("minecraft:zombie", at, true, SpawnSite::Raw)
                .unwrap();
            game.mobs
                .iter_mut()
                .find(|m| m.id == zombie)
                .unwrap()
                .extra
                .set_main_hand_stack(Some(enchanted_weapon("minecraft:iron_spear")));

            let stab = || MobEvent::DamagePlayer {
                amount: 3.0,
                from: at,
                kind: "minecraft:spear",
                attack: true,
                wielder: Some(zombie),
            };
            game.handle_mob_events(vec![stab()]).unwrap();
            // `minecraft:spear` is in `#minecraft:is_player_attack`, so the
            // gated entry fires alongside the unconditional one.
            assert_eq!(listener.0.lock().unwrap().len(), 2);
            {
                let heard = listener.0.lock().unwrap();
                let kinds: Vec<&str> = heard.iter().map(|r| r.kind.as_str()).collect();
                assert_eq!(kinds, ["example:mark", "example:player_only"]);
                for r in heard.iter() {
                    assert_eq!(r.attacker, zombie);
                    assert_eq!(r.victim, player_id);
                    assert_eq!(r.weapon, "minecraft:iron_spear");
                    assert!(r.attacker_resolved);
                    assert!(r.victim_resolved);
                }
            }

            // Immediate second stab of equal damage is refused by the hurt cooldown: must stay silent.
            game.handle_mob_events(vec![stab()]).unwrap();
            assert_eq!(
                listener.0.lock().unwrap().len(),
                2,
                "cooldown-refused stab must not dispatch enchant_effect"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_armed_mobs_spear_stab_on_a_mob_runs_custom_post_attack_once() {
    use horizon_client::mobs::{DamageKind, Species, Who};
    let listener = Listener::default();
    with_listener(&listener, || {
        with_game(|game| {
            install_test_enchantments(game);
            let attacker = game
                .spawn_mob("minecraft:zombie", [2.0, 64.0, 2.0], true, SpawnSite::Raw)
                .unwrap();
            let victim = game
                .spawn_mob("minecraft:skeleton", [3.0, 64.0, 2.0], true, SpawnSite::Raw)
                .unwrap();
            let mut spear = enchanted_weapon("minecraft:iron_spear");
            spear
                .data_mut()
                .enchantments
                .push(("minecraft:fire_aspect".into(), 1));
            game.mobs
                .iter_mut()
                .find(|m| m.id == attacker)
                .unwrap()
                .extra
                .set_main_hand_stack(Some(spear));

            let source = Damage {
                kind: DamageKind::Spear,
                attacker: Some(Who::Mob(attacker)),
                from: Some([2.0, 64.0, 2.0]),
                attacker_species: Some(Species::Zombie),
                direct: true,
                direct_on_fire: false,
            };
            game.handle_mob_events(vec![
                MobEvent::AttackMob {
                    target: victim,
                    amount: 3.0,
                    source,
                },
                MobEvent::StabPostAttack {
                    attacker,
                    target: victim,
                    damage_type: "minecraft:spear",
                },
            ])
            .unwrap();

            let heard = listener.0.lock().unwrap();
            let kinds: Vec<&str> = heard.iter().map(|r| r.kind.as_str()).collect();
            assert_eq!(kinds, ["example:mark", "example:player_only"]);
            assert!(
                listener.1.lock().unwrap().is_empty(),
                "mob spear stab must not double-evaluate custom effects via legacy enchant_effect"
            );
            let victim_mob = game.mobs.iter().find(|m| m.id == victim).unwrap();
            assert_eq!(
                victim_mob.fire_ticks,
                4 * 20,
                "built-in Fire Aspect from StabPostAttack must still ignite"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_sweep_keeps_the_captured_weapon_when_hand_clears_mid_sweep() {
    use mod_api::EquipmentSlot;
    struct DisarmAfterFirst {
        listener: Listener,
        first_victim: Arc<Mutex<Option<u32>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for DisarmAfterFirst {
        fn enchant_effect_v2(
            &self,
            host: &mut dyn ServerHost,
            event: &mut EnchantEffectV2Event<'_>,
        ) {
            self.listener.enchant_effect_v2(host, event);
            if Some(event.victim.id()) == *self.first_victim.lock().unwrap()
                && let Some(living) = host.living(event.attacker)
            {
                let _ = living.set_equipment(host, EquipmentSlot::MainHand, None);
            }
        }
    }

    let listener = Listener::default();
    let first_victim = Arc::new(Mutex::new(None));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "enchant_effect_probe",
        Box::new(DisarmAfterFirst {
            listener: listener.clone(),
            first_victim: Arc::clone(&first_victim),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            install_test_enchantments(game);
            game.set_game_mode(GameMode::Survival);

            let slot = game.selected;
            game.inventory[slot] = Some(enchanted_weapon("minecraft:iron_sword"));

            let p = game.player.as_ref().unwrap().position;
            let first = game
                .spawn_mob(
                    "minecraft:zombie",
                    [p.x + 1.0, p.y, p.z],
                    true,
                    SpawnSite::Raw,
                )
                .unwrap();
            let second = game
                .spawn_mob(
                    "minecraft:zombie",
                    [p.x + 1.4, p.y, p.z],
                    true,
                    SpawnSite::Raw,
                )
                .unwrap();
            *first_victim.lock().unwrap() = Some(first);

            let area = game.mobs.iter().find(|m| m.id == first).unwrap().bounds();
            game.sweep_damage(area, super::mace::Spared::Nothing, 1.0);

            assert!(
                game.held().is_none(),
                "mid-sweep hook should have cleared the player's main hand after the first victim"
            );
            let heard = listener.0.lock().unwrap();
            let first_kinds: Vec<&str> = heard
                .iter()
                .filter(|r| r.victim == first)
                .map(|r| r.kind.as_str())
                .collect();
            let second_kinds: Vec<&str> = heard
                .iter()
                .filter(|r| r.victim == second)
                .map(|r| r.kind.as_str())
                .collect();
            assert_eq!(first_kinds, ["example:mark", "example:player_only"]);
            assert_eq!(second_kinds, ["example:mark", "example:player_only"]);
            assert!(heard.iter().all(|r| r.weapon == "minecraft:iron_sword"));
        });
    });
}
