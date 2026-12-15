//! `living_shield_block` and `living_use_totem` heard by a trait mod through the game's own
//! hooks and the hit's level host: when each fires in a hit, and what a mod may change.
use super::entity::damage_level_of;
use super::native_entity_refs::tests::{bind_local_player, with_game};
use horizon_client::command::args::GameMode;
use horizon_client::motion::PlayerMotion;
use horizon_client::mobs::{Damage, DamageKind, Mob};
use horizon_core::{geometry::Vec3, random::RandomSource};
use mod_api::{
    self, Hand, Hooks, LevelRandomHost, LivingDamagePostEvent, LivingDeathProtectionEvent,
    LivingShieldBlockEvent, LivingUseTotemEvent,
};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Heard {
    /// Each hook in the order the hit fired it.
    order: Vec<&'static str>,
    /// The shield hook's entity, damage and whether vanilla blocked.
    shield: Vec<(i32, f32, bool)>,
    totem: Vec<(i32, Hand, String)>,
    death_protection: Vec<(i32, String)>,
    /// What the shield hook sets: `blocked`, `blocked_damage`.
    set_block: Option<(bool, f32)>,
    cancel_totem: bool,
    supply_protection: Option<&'static str>,
    cancel_protection: bool,
    random_draw: bool,
}

struct Probe(Arc<Mutex<Heard>>);

#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn living_shield_block(
        &self,
        level: &mut dyn LevelRandomHost,
        event: &mut LivingShieldBlockEvent<'_>,
    ) {
        let mut heard = self.0.lock().unwrap();
        heard.order.push("shield");
        heard
            .shield
            .push((event.entity, event.damage, event.original_blocked));
        if let Some((blocked, damage)) = heard.set_block {
            event.block.blocked = blocked;
            event.block.blocked_damage = damage;
        }
        if heard.random_draw {
            level.with_random(|random| random.next_int());
        }
    }
    fn living_damage_post(&self, _: &mut dyn LevelRandomHost, _: &mut LivingDamagePostEvent<'_>) {
        self.0.lock().unwrap().order.push("post");
    }
    fn living_use_totem(
        &self,
        _: &mut dyn LevelRandomHost,
        event: &mut LivingUseTotemEvent<'_>,
    ) -> mod_api::Flow {
        let mut heard = self.0.lock().unwrap();
        heard.order.push("totem");
        heard
            .totem
            .push((event.entity, event.hand, event.item.to_string()));
        if heard.cancel_totem {
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }
    fn living_death_protection(
        &self,
        _: &mut dyn LevelRandomHost,
        event: &mut LivingDeathProtectionEvent<'_>,
    ) -> mod_api::Flow {
        let mut heard = self.0.lock().unwrap();
        heard.order.push("death_protection");
        heard
            .death_protection
            .push((event.entity, event.kind.to_string()));
        if let Some(item) = heard.supply_protection {
            let key = mod_api::__private::item_key(item).expect("registered item key");
            *event.stack = Some(mod_api::ItemStack::new(key, 1).expect("valid stack"));
        }
        if heard.cancel_protection {
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }
}

fn heard(setup: Heard, test: impl FnOnce(&mut super::Game<'_>)) -> Heard {
    let log = Arc::new(Mutex::new(setup));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "probe",
        Box::new(Probe(log.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || with_game(test));
    std::mem::take(&mut *log.lock().unwrap())
}

fn zombie(game: &super::Game<'_>, id: u32) -> Mob {
    mob_of(game, id, "minecraft:zombie")
}

fn mob_of(game: &super::Game<'_>, id: u32, name: &str) -> Mob {
    let kind = game.res.mob_types().get(name).unwrap().clone();
    Mob::new(id, kind, Vec3::ZERO, 0.0)
}

/// The fixture game has no player until one is made (as in
/// `native_hit_attempt_tests`): a survival player bound as the local one.
fn fresh_player(game: &mut super::Game<'_>) {
    game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
    bind_local_player(game, 7, 7);
    // A replacement player starts with survival abilities even when Game was
    // already creative; force the mode transition to apply them to the new body.
    game.set_game_mode(GameMode::Survival);
    game.set_game_mode(GameMode::Survival);
}

#[test]
#[ignore = "daily"]
fn the_shield_hook_sees_the_hit_before_armor_and_enchantment_reductions() {
    let heard = heard(Heard::default(), |game| {
        let mut hit = zombie(game, 226001);
        // A mob's attack: its armor takes a share of the 10 later, in `actuallyHurt`.
        assert!(hit.damage(
            damage_level_of!(game),
            10.0,
            Damage::mob(226002, [2.0, 0.0, 2.0])
        ));
        assert!(hit.health < 20.0);
    });
    assert_eq!(heard.shield, [(226001, 10.0, false)]);
}

#[test]
#[ignore = "daily"]
fn a_blocked_damage_above_the_hit_is_clamped_to_it() {
    let setup = Heard {
        set_block: Some((true, 100.0)),
        ..Heard::default()
    };
    let heard = heard(setup, |game| {
        let mut hit = zombie(game, 226003);
        let before = hit.health;
        hit.damage(damage_level_of!(game), 6.0, Damage::of(DamageKind::Generic));
        // All 6 are stopped, no more: the zombie lost nothing.
        assert_eq!(hit.health, before);
    });
    assert_eq!(heard.shield, [(226003, 6.0, false)]);
}

#[test]
#[ignore = "daily"]
fn setting_blocked_false_blocks_nothing() {
    let setup = Heard {
        set_block: Some((false, 6.0)),
        ..Heard::default()
    };
    let heard = heard(setup, |game| {
        let mut hit = zombie(game, 226004);
        let before = hit.health;
        hit.damage(damage_level_of!(game), 6.0, Damage::of(DamageKind::Generic));
        assert!(hit.health < before);
    });
    assert_eq!(heard.shield.len(), 1);
}

#[test]
#[ignore = "daily"]
fn the_totem_hook_fires_after_the_health_is_gone_and_a_cancel_lets_the_mob_die() {
    let setup = Heard {
        cancel_totem: true,
        ..Heard::default()
    };
    let heard = heard(setup, |game| {
        let mut hit = zombie(game, 226005);
        hit.extra
            .set_main_hand(Some("minecraft:totem_of_undying".into()));
        hit.damage(
            damage_level_of!(game),
            1000.0,
            Damage::of(DamageKind::Generic),
        );
        assert_eq!(hit.health, 0.0);
    });
    assert_eq!(
        heard.totem,
        [(226005, Hand::Main, "minecraft:totem_of_undying".to_string())]
    );
    // The totem is asked first, and Post closes `hurtServer`.
    assert_eq!(heard.order, ["shield", "totem", "post"]);
}

#[test]
#[ignore = "daily"]
fn an_uncanceled_totem_saves_the_mob() {
    let heard = heard(Heard::default(), |game| {
        let mut hit = zombie(game, 226006);
        hit.extra
            .set_main_hand(Some("minecraft:totem_of_undying".into()));
        hit.damage(
            damage_level_of!(game),
            1000.0,
            Damage::of(DamageKind::Generic),
        );
        assert_eq!(hit.health, 1.0);
        assert!(hit.extra.main_hand_stack().is_none());
    });
    assert_eq!(heard.totem.len(), 1);
}

/// The hit's level is the one the hit draws from: a mod's draw moves the world's random on by
/// exactly one place.
#[test]
#[ignore = "daily"]
fn the_shield_hook_draws_from_the_hits_random() {
    let after = |random_draw| {
        let next = Mutex::new(0);
        heard(
            Heard {
                random_draw,
                ..Heard::default()
            },
            |game| {
                *game.world.random = horizon_core::random::LegacyRandom::new(5);
                let mut hit = zombie(game, 226007);
                hit.damage(damage_level_of!(game), 1.0, Damage::of(DamageKind::Generic));
                *next.lock().unwrap() = game.world.random.next_int();
            },
        );
        next.into_inner().unwrap()
    };
    // The world's random is one stream: the mod's draw puts the value after the hit one
    // place further on than it is without the mod.
    let without = after(false);
    let mut stream = horizon_core::random::LegacyRandom::new(5);
    let place = (0..64).find(|_| stream.next_int() == without).unwrap();
    assert_eq!(after(true), stream.next_int(), "after {place} draws");
}

#[test]
#[ignore = "daily"]
fn death_protection_fallback_saves_mob_with_empty_hands_and_applies_effects() {
    let setup = Heard {
        supply_protection: Some("minecraft:totem_of_undying"),
        ..Heard::default()
    };
    let heard = heard(setup, |game| {
        // A fox, not the zombie the other tests use: zombies are undead and
        // refuse regeneration, so they cannot show all three effects.
        let mut hit = mob_of(game, 226008, "minecraft:fox");
        hit.damage(
            damage_level_of!(game),
            1000.0,
            Damage::of(DamageKind::Generic),
        );
        assert_eq!(hit.health, 1.0);
        assert!(hit.has_effect("minecraft:regeneration"));
        assert!(hit.has_effect("minecraft:absorption"));
        assert!(hit.has_effect("minecraft:fire_resistance"));
        assert!(hit.extra.main_hand_stack().is_none());
        assert!(hit.extra.off_hand_id().is_none());
    });
    assert!(heard.totem.is_empty());
    assert_eq!(
        heard.death_protection,
        [(226008, "minecraft:fox".to_string())]
    );
    assert_eq!(heard.order, ["shield", "death_protection", "post"]);
}

#[test]
#[ignore = "daily"]
fn death_protection_fallback_none_or_cancel_still_kills_mob() {
    // No supplied stack -> mob dies.
    let no_answer = heard(Heard::default(), |game| {
        let mut hit = zombie(game, 226009);
        hit.damage(
            damage_level_of!(game),
            1000.0,
            Damage::of(DamageKind::Generic),
        );
        assert_eq!(hit.health, 0.0);
    });
    assert_eq!(no_answer.death_protection.len(), 1);

    // Supplied stack + cancel -> mob still dies.
    let canceled = heard(
        Heard {
            supply_protection: Some("minecraft:totem_of_undying"),
            cancel_protection: true,
            ..Heard::default()
        },
        |game| {
            let mut hit = zombie(game, 226010);
            hit.damage(
                damage_level_of!(game),
                1000.0,
                Damage::of(DamageKind::Generic),
            );
            assert_eq!(hit.health, 0.0);
        },
    );
    assert_eq!(canceled.death_protection.len(), 1);

    // Source bypassing invulnerability never calls the fallback hook.
    let bypass = heard(
        Heard {
            supply_protection: Some("minecraft:totem_of_undying"),
            ..Heard::default()
        },
        |game| {
            let mut hit = zombie(game, 226011);
            hit.damage(
                damage_level_of!(game),
                1000.0,
                Damage::of(DamageKind::OutOfWorld),
            );
            assert_eq!(hit.health, 0.0);
        },
    );
    assert!(bypass.death_protection.is_empty());
}

#[test]
#[ignore = "daily"]
fn death_protection_fallback_saves_player_and_uses_supplied_protector_in_apply_totem() {
    let setup = Heard {
        supply_protection: Some("minecraft:totem_of_undying"),
        ..Heard::default()
    };
    let heard = heard(setup, |game| {
        fresh_player(game);
        game.inventory[game.selected] = None;
        game.offhand = None;
        game.update_totem_ready();
        game.hurt_player_by("minecraft:generic", 1000.0);
        assert!(game.player.as_ref().unwrap().health.totem_used);
        assert!(game.player.as_ref().unwrap().health.totem_item.is_some());
        let body = game.apply_totem().expect("supplied protector applies");
        assert_eq!(
            body.protector.as_ref().map(|s| &*s.item),
            Some("minecraft:totem_of_undying")
        );
        let p = game.player.as_ref().unwrap();
        assert_eq!(p.health.health(), 1.0);
        assert!(!p.health.totem_used);
        assert!(p.health.totem_item.is_none());
        assert!(game.inventory[game.selected].is_none());
        assert!(game.offhand.is_none());
        assert!(game.potions.effects.get("regeneration").is_some());
        assert!(game.potions.effects.get("absorption").is_some());
        assert!(game.potions.effects.get("fire_resistance").is_some());
    });
    assert!(heard.totem.is_empty());
    assert_eq!(heard.death_protection.len(), 1);
    assert_eq!(heard.death_protection[0].1, "minecraft:player");
}

/// A lethal starvation hurt reads the same hand-protection state as any
/// other hit: empty hands reach the fallback and its supplied protector is
/// handed back to the player for `apply_totem`; a hand-held protector fires
/// `living_use_totem` instead and the fallback is not called.
#[test]
#[ignore = "daily"]
fn death_protection_starvation_uses_hand_state_and_transfers_supplied_protector() {
    fn starving_player(game: &mut super::Game<'_>) -> crate::motion::PlayerMotion {
        let mut player = game.player.take().unwrap();
        player.set_health(1.0, false).unwrap();
        player.health.food.food = 0;
        player.health.food.saturation = 0.0;
        player.health.food.exhaustion = 0.0;
        // The empty bar's next tick is the 80th, which starves.
        player.health.food.timer = 79;
        player.health.hurt.cooldown = 0;
        player
    }
    fn starve(game: &mut super::Game<'_>, mut player: crate::motion::PlayerMotion) {
        game.world.health_rules.difficulty = horizon_world::food::Difficulty::Hard;
        let rules = game.world.health_rules;
        player
            .food_tick(
                &game.loop_context,
                damage_level_of!(game),
                &game.health_resources,
                rules,
            )
            .unwrap();
        game.player = Some(player);
    }

    let empty_hands = heard(
        Heard {
            supply_protection: Some("minecraft:totem_of_undying"),
            ..Heard::default()
        },
        |game| {
            fresh_player(game);
            game.inventory[game.selected] = None;
            game.offhand = None;
            game.update_totem_ready();
            let player = starving_player(game);
            assert!(!player.health.totem_ready);
            starve(game, player);
            let p = game.player.as_ref().unwrap();
            assert!(p.health.totem_used);
            assert!(p.health.totem_item.is_some());
            let body = game.apply_totem().expect("supplied protector applies");
            assert_eq!(
                body.protector.as_ref().map(|s| &*s.item),
                Some("minecraft:totem_of_undying")
            );
            assert_eq!(game.player.as_ref().unwrap().health.health(), 1.0);
        },
    );
    assert!(empty_hands.totem.is_empty());
    assert_eq!(empty_hands.death_protection.len(), 1);
    assert_eq!(empty_hands.death_protection[0].1, "minecraft:player");

    let hand_totem = heard(
        Heard {
            supply_protection: Some("minecraft:totem_of_undying"),
            ..Heard::default()
        },
        |game| {
            fresh_player(game);
            game.inventory[game.selected] =
                Some(horizon_client::items::ItemStack::new(
                    "minecraft:totem_of_undying",
                    1,
                ));
            game.offhand = None;
            game.update_totem_ready();
            let player = starving_player(game);
            assert!(player.health.totem_ready);
            starve(game, player);
            let p = game.player.as_ref().unwrap();
            assert!(p.health.totem_used);
            assert!(p.health.totem_item.is_none());
            let body = game.apply_totem().expect("hand protector applies");
            assert_eq!(
                body.protector.as_ref().map(|s| &*s.item),
                Some("minecraft:totem_of_undying")
            );
            assert!(game.inventory[game.selected].is_none());
        },
    );
    assert_eq!(hand_totem.totem.len(), 1);
    assert_eq!(hand_totem.totem[0].2, "minecraft:totem_of_undying");
    assert!(hand_totem.death_protection.is_empty());
}
