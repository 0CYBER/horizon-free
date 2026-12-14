//! The ender dragon's killing blow fires `living_death` (and `mob_died`) before
//! kill credit and `handleKillingBlow`, then `living_death_post` at the end.
//! Cancelling `living_death` skips kill credit, the dying flight and `living_death_post`.
use super::{FightWho, Phase, SpawnSite};
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::items::ItemStack;
use horizon_client::mobs::DamageKind;
use mod_api::{
    DragonPhase, Flow, Hooks, LivingDeathEvent, LivingDeathPostEvent, MobDiedEvent, ModEntry,
    ServerHost,
};
use mod_platform::testing::with_mods;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
struct State {
    order: Vec<&'static str>,
    death_entity: Option<u32>,
    death_kind: Option<String>,
    death_damage: Option<String>,
    death_causing: Option<i32>,
    death_direct: Option<i32>,
    death_weapon: Option<String>,
    death_phase: Option<DragonPhase>,
    died: Vec<(u32, String, u32, String, String)>,
    post: Vec<(u32, String, u32)>,
    post_phase: Option<DragonPhase>,
}

struct Observer {
    state: Arc<Mutex<State>>,
    cancel: Arc<AtomicBool>,
}

#[mod_api::__subscriptions]
impl Hooks for Observer {
    fn living_death(&self, host: &mut dyn ServerHost, event: &mut LivingDeathEvent<'_>) -> Flow {
        let phase = host
            .entity(event.entity)
            .and_then(|e| host.dragon(e))
            .and_then(|d| d.phase(host));
        let mut s = self.state.lock().unwrap();
        s.order.push("living_death");
        s.death_entity = Some(event.entity);
        s.death_kind = Some(event.kind.to_owned());
        s.death_damage = Some(event.source.damage_type.to_owned());
        s.death_causing = Some(event.source.causing);
        s.death_direct = Some(event.source.direct);
        s.death_weapon = event
            .weapon
            .and_then(|w| mod_api::__private::item_key_id(w.item()))
            .map(str::to_owned);
        s.death_phase = phase;
        if self.cancel.load(Ordering::SeqCst) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
    fn mob_died(&self, _: &mut dyn ServerHost, event: &mut MobDiedEvent<'_>) {
        let mut s = self.state.lock().unwrap();
        s.order.push("mob_died");
        s.died.push((
            event.entity,
            event.kind.to_owned(),
            event.killer,
            event.damage_type.to_owned(),
            event.weapon.to_owned(),
        ));
    }
    fn living_death_post(&self, host: &mut dyn ServerHost, event: &mut LivingDeathPostEvent<'_>) {
        let phase = host
            .entity(event.entity)
            .and_then(|e| host.dragon(e))
            .and_then(|d| d.phase(host));
        let mut s = self.state.lock().unwrap();
        s.order.push("living_death_post");
        s.post
            .push((event.entity, event.damage_type.to_owned(), event.attacker));
        s.post_phase = phase;
    }
}

#[test]
#[ignore = "daily"]
fn dragon_killing_blow_fires_living_death_hooks_in_vanilla_order() {
    let state = Arc::new(Mutex::new(State::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "dragon-death",
        Box::new(Observer {
            state: state.clone(),
            cancel: cancel.clone(),
        }),
    )]
    .into();
    with_mods(mods, || {
        with_game(|game| {
            let mut player = horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(0.0, 80.0, 0.0),
            )
            .unwrap();
            player.entity_id = 77;
            game.player = Some(player);
            game.dragon.discard();
            game.spawn_dragon_spawned([0.0, 80.0, 0.0], SpawnSite::Plain)
                .unwrap();
            let dragon_id = game.dragon.as_ref().unwrap().id;
            game.dragon.as_mut().unwrap().health = 5.0;
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:diamond_sword", 1));
            let player_id = game.fight_entity(FightWho::Host);
            assert_eq!(player_id, 77);
            let attack = game.attack_of(player_id);

            game.with_attack(attack, |g| {
                g.hurt_dragon(
                    0,
                    10.0,
                    true,
                    Some(FightWho::Host),
                    DamageKind::PlayerAttack,
                );
            });

            {
                let s = state.lock().unwrap();
                assert_eq!(s.order, ["living_death", "mob_died", "living_death_post"]);
                assert_eq!(s.death_entity, Some(dragon_id));
                assert_eq!(s.death_kind.as_deref(), Some("minecraft:ender_dragon"));
                assert_eq!(s.death_damage.as_deref(), Some("minecraft:player_attack"));
                assert_eq!(s.death_causing, Some(player_id));
                assert_eq!(s.death_direct, Some(player_id));
                assert_eq!(s.death_weapon.as_deref(), Some("minecraft:diamond_sword"));
                assert_ne!(
                    s.death_phase,
                    Some(DragonPhase::Dying),
                    "handleKillingBlow runs after living_death"
                );
                assert_eq!(
                    s.died,
                    [(
                        dragon_id,
                        "minecraft:ender_dragon".to_owned(),
                        player_id as u32,
                        "minecraft:player_attack".to_owned(),
                        "minecraft:diamond_sword".to_owned(),
                    )]
                );
                assert_eq!(
                    s.post,
                    [(
                        dragon_id,
                        "minecraft:player_attack".to_owned(),
                        player_id as u32,
                    )]
                );
                assert_eq!(
                    s.post_phase,
                    Some(DragonPhase::Dying),
                    "handleKillingBlow ran before living_death_post"
                );
            }
            let d = game.dragon.as_ref().unwrap();
            assert!(matches!(d.phase, Phase::Dying { .. }));
            assert_eq!(d.health, 1.0);
            assert_eq!(game.stats.get("killed", "minecraft:ender_dragon"), 1);

            // A hit on an already-dying dragon does not fire the death hooks again.
            game.dragon.as_mut().unwrap().invulnerable = 0;
            game.hurt_dragon(
                0,
                10.0,
                true,
                Some(FightWho::Host),
                DamageKind::PlayerAttack,
            );
            assert_eq!(state.lock().unwrap().order.len(), 3);

            // A sitting dragon also fires both hooks and stays at 0 health for tickDeath.
            *state.lock().unwrap() = State::default();
            game.dragon.discard();
            game.spawn_dragon_spawned([0.0, 80.0, 0.0], SpawnSite::Plain)
                .unwrap();
            let sitting_id = game.dragon.as_ref().unwrap().id;
            {
                let d = game.dragon.as_mut().unwrap();
                d.phase = Phase::Flaming { ticks: 0 };
                d.health = 5.0;
            }
            game.hurt_dragon(
                0,
                10.0,
                true,
                Some(FightWho::Host),
                DamageKind::PlayerAttack,
            );
            {
                let s = state.lock().unwrap();
                assert_eq!(s.order, ["living_death", "mob_died", "living_death_post"]);
                assert_eq!(s.death_entity, Some(sitting_id));
                assert_eq!(s.post_phase, Some(DragonPhase::SittingFlaming));
            }
            let d = game.dragon.as_ref().unwrap();
            assert_eq!(d.health, 0.0);
            assert!(!matches!(d.phase, Phase::Dying { .. }));
            assert_eq!(game.stats.get("killed", "minecraft:ender_dragon"), 2);
        });
    });
}

#[test]
#[ignore = "daily"]
fn cancelling_dragon_living_death_skips_credit_dying_flight_and_post() {
    let state = Arc::new(Mutex::new(State::default()));
    let cancel = Arc::new(AtomicBool::new(true));
    let mods: mod_api::Mods = vec![ModEntry::new(
        "dragon-death-cancel",
        Box::new(Observer {
            state: state.clone(),
            cancel: cancel.clone(),
        }),
    )]
    .into();
    with_mods(mods, || {
        with_game(|game| {
            game.dragon.discard();
            game.spawn_dragon_spawned([0.0, 80.0, 0.0], SpawnSite::Plain)
                .unwrap();
            let dragon_id = game.dragon.as_ref().unwrap().id;
            game.dragon.as_mut().unwrap().health = 5.0;

            game.hurt_dragon(
                0,
                10.0,
                true,
                Some(FightWho::Host),
                DamageKind::PlayerAttack,
            );

            {
                let s = state.lock().unwrap();
                assert_eq!(s.order, ["living_death"]);
                assert_eq!(s.death_entity, Some(dragon_id));
                assert!(s.died.is_empty(), "cancelled death must not fire mob_died");
                assert!(
                    s.post.is_empty(),
                    "cancelled death must not fire living_death_post"
                );
            }
            let d = game.dragon.as_ref().unwrap();
            assert!(
                !matches!(d.phase, Phase::Dying { .. }),
                "cancelled death must not enter the dying flight"
            );
            assert_eq!(d.health, 0.0);
            assert_eq!(
                game.stats.get("killed", "minecraft:ender_dragon"),
                0,
                "cancelled death must not award kill credit"
            );
        });
    });
}
