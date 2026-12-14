//! End dragon fight hooks (`dragon_fight_tick`, `dragon_respawn_stage`,
//! `end_crystal_destroyed`) and `LevelRef` dragon fight reads and writes.
use super::super::Dim;
use super::{Crystal, CrystalDamage, Respawn};
use horizon_core::geometry::Vec3;
use mod_api::{
    DragonFightTickEvent, DragonRespawnStage, DragonRespawnStageEvent, EndCrystalDestroyedEvent,
    Flow, Hooks, LevelRef, ServerHost, WorldEpoch,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Default)]
struct Recorded {
    cancel_ticks_left: AtomicUsize,
    ticks: Mutex<Vec<LevelRef>>,
    stages: Mutex<Vec<(LevelRef, DragonRespawnStage)>>,
    crystals: Mutex<Vec<(LevelRef, [f64; 3], bool)>>,
}

struct FightRecorder(Arc<Recorded>);

#[mod_api::__subscriptions]
impl Hooks for FightRecorder {
    fn dragon_fight_tick(&self, _: &mut dyn ServerHost, event: &mut DragonFightTickEvent) -> Flow {
        self.0.ticks.lock().unwrap().push(event.level);
        let left = self.0.cancel_ticks_left.load(Ordering::Relaxed);
        if left > 0 {
            self.0.cancel_ticks_left.store(left - 1, Ordering::Relaxed);
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn dragon_respawn_stage(&self, _: &mut dyn ServerHost, event: &mut DragonRespawnStageEvent) {
        self.0
            .stages
            .lock()
            .unwrap()
            .push((event.level, event.stage));
    }

    fn end_crystal_destroyed(&self, _: &mut dyn ServerHost, event: &mut EndCrystalDestroyedEvent) {
        self.0
            .crystals
            .lock()
            .unwrap()
            .push((event.level, event.pos, event.respawn_crystal));
    }
}

fn place_portal_crystals(game: &mut super::super::Game<'_>, origin: [i32; 3], base_id: u32) {
    for (idx, d) in [[0, -1], [0, 1], [-1, 0], [1, 0]].into_iter().enumerate() {
        let pos = Vec3::new(
            f64::from(origin[0] + d[0] * 3) + 0.5,
            f64::from(origin[1] + 1),
            f64::from(origin[2] + d[1] * 3) + 0.5,
        );
        game.crystals
            .push(Crystal::new(base_id + idx as u32, pos, true, 0));
    }
}

#[test]
#[ignore = "daily"]
fn end_fight_hooks_cancel_track_stages_crystals_and_level_reads() {
    let rec = Arc::new(Recorded::default());
    rec.cancel_ticks_left.store(20, Ordering::Relaxed);
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "fight-recorder",
        Box::new(FightRecorder(rec.clone())),
    )]
    .into();

    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.dim = Dim::End;
            game.reset_entity_residency();
            // Load and light the arena chunks `(-2..=1) x (-2..=1)` so `arena_loaded()` is true.
            for cz in -2..=1 {
                for cx in -2..=1 {
                    game.streaming.insert_remote(
                        &mut game.world,
                        horizon_client::chunk::Chunk::empty(cx, cz),
                    );
                }
            }
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.0, 70.0, 0.0))
                    .unwrap(),
            );
            let end_level = game.native_level_here().unwrap();
            let overworld_level = LevelRef::new(end_level.epoch(), Dim::Overworld.key());
            let stale_level =
                LevelRef::new(WorldEpoch::new(end_level.epoch().get() + 1), Dim::End.key());

            // Before the fight's first tick: `dragon_fight` is None.
            assert_eq!(end_level.dragon_fight(game), None);
            assert_eq!(overworld_level.dragon_fight(game), None);
            assert_eq!(stale_level.dragon_fight(game), None);
            assert!(!stale_level.dragon_fight_try_respawn(game));
            assert!(!stale_level.dragon_fight_reset_spike_crystals(game));

            // 20 canceled fight ticks make no dragon.
            for _ in 0..20 {
                game.tick_fight();
            }
            assert_eq!(rec.ticks.lock().unwrap().len(), 20);
            assert!(
                rec.ticks
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|&lvl| lvl == end_level)
            );
            assert!(
                game.dragon.is_none(),
                "canceled ticks must not spawn a dragon"
            );

            // Uncanceled ticks scan for players (every 20 ticks) and spawn the dragon.
            for _ in 0..20 {
                game.tick_fight();
            }
            let dragon_id = game.dragon.as_ref().expect("dragon spawned").id;
            let dragon_entity = game.entity(dragon_id).unwrap();
            let dragon_ref = game.dragon(dragon_entity).unwrap();

            // Place a spike crystal and recount so `alive_crystals` is non-zero.
            let spike = horizon_world::worldgen::end_spike::spikes_for_seed(game.level.seed)[0];
            let spike_pos = Vec3::new(
                f64::from(spike.center_x) + 0.5,
                f64::from(spike.height + 1),
                f64::from(spike.center_z) + 0.5,
            );
            let mut spike_crystal = Crystal::new(500, spike_pos, true, 0);
            spike_crystal.invulnerable = true;
            spike_crystal.beam = Some([0, 128, 0]);
            game.crystals.push(spike_crystal);
            game.count_crystals();

            // Level fight handle reads agree with dragon-handle reads.
            let state = end_level.dragon_fight(game).expect("fight loaded");
            assert!(!state.dragon_killed);
            assert_eq!(
                Some(state.previously_killed),
                dragon_ref.previously_killed(game)
            );
            assert_eq!(Some(state.alive_crystals), dragon_ref.alive_crystals(game));
            assert_eq!(state.alive_crystals, 1);
            assert_eq!(state.respawn_stage, None);

            // `dragon_fight_reset_spike_crystals` clears invulnerability and beam.
            assert!(end_level.dragon_fight_reset_spike_crystals(game));
            assert!(!game.crystals[0].invulnerable);
            assert_eq!(game.crystals[0].beam, None);

            // Destroying a non-respawn spike crystal fires `end_crystal_destroyed(..., false)`
            // after recounting spike crystals.
            game.destroy_crystal(0, None, CrystalDamage::Explosion);
            assert_eq!(end_level.dragon_fight(game).unwrap().alive_crystals, 0);
            assert_eq!(
                *rec.crystals.lock().unwrap(),
                vec![(end_level, [spike_pos.x, spike_pos.y, spike_pos.z], false)]
            );
            rec.crystals.lock().unwrap().clear();

            // Win the fight and verify `dragon_fight` reflects the won state.
            game.dragon.discard();
            game.dragon_killed();
            let won = end_level.dragon_fight(game).unwrap();
            assert!(won.dragon_killed);
            assert!(won.previously_killed);
            assert_eq!(won.respawn_stage, None);

            // Without four portal crystals, `try_respawn` fails and fires no stage.
            assert!(!end_level.dragon_fight_try_respawn(game));
            assert!(rec.stages.lock().unwrap().is_empty());

            // With four portal crystals, `try_respawn` succeeds once and fires `Start`.
            let origin = game.fight.exit_portal.unwrap();
            place_portal_crystals(game, origin, 600);
            assert!(end_level.dragon_fight_try_respawn(game));
            assert!(
                !end_level.dragon_fight_try_respawn(game),
                "second try_respawn while already respawning returns false"
            );
            assert_eq!(
                *rec.stages.lock().unwrap(),
                vec![(end_level, DragonRespawnStage::Start)]
            );
            assert_eq!(
                end_level.dragon_fight(game).unwrap().respawn_stage,
                Some(DragonRespawnStage::Start)
            );

            // One fight tick advances `Start` -> `PreparingToSummonPillars`.
            game.tick_fight();
            assert_eq!(
                *rec.stages.lock().unwrap(),
                vec![
                    (end_level, DragonRespawnStage::Start),
                    (end_level, DragonRespawnStage::PreparingToSummonPillars),
                ]
            );
            assert_eq!(
                end_level.dragon_fight(game).unwrap().respawn_stage,
                Some(DragonRespawnStage::PreparingToSummonPillars)
            );

            // Destroying a portal crystal aborts the respawn, fires no stage, and hears
            // `end_crystal_destroyed(..., true)`.
            let abort_pos = game.crystals[0].position;
            game.destroy_crystal(0, None, CrystalDamage::Explosion);
            assert_eq!(end_level.dragon_fight(game).unwrap().respawn_stage, None);
            assert_eq!(
                *rec.crystals.lock().unwrap(),
                vec![(end_level, [abort_pos.x, abort_pos.y, abort_pos.z], true)]
            );
            assert_eq!(
                rec.stages.lock().unwrap().len(),
                2,
                "aborted respawn fires no stage"
            );

            // Restart respawn and advance through all remaining stages to `End`.
            game.crystals.clear();
            rec.stages.lock().unwrap().clear();
            place_portal_crystals(game, origin, 700);
            assert!(end_level.dragon_fight_try_respawn(game));
            game.tick_fight(); // Start -> PreparingToSummonPillars
            game.fight.respawn = Some((Respawn::Preparing, 100));
            game.tick_fight(); // PreparingToSummonPillars -> SummoningPillars
            game.fight.respawn = Some((Respawn::Pillars, 400));
            game.tick_fight(); // SummoningPillars -> SummoningDragon
            game.fight.respawn = Some((Respawn::Summoning, 100));
            game.tick_fight(); // SummoningDragon -> End (new dragon flies)
            assert_eq!(
                *rec.stages.lock().unwrap(),
                vec![
                    (end_level, DragonRespawnStage::Start),
                    (end_level, DragonRespawnStage::PreparingToSummonPillars),
                    (end_level, DragonRespawnStage::SummoningPillars),
                    (end_level, DragonRespawnStage::SummoningDragon),
                    (end_level, DragonRespawnStage::End),
                ]
            );
            assert!(game.dragon.is_some());
            let after_respawn = end_level.dragon_fight(game).unwrap();
            assert!(!after_respawn.dragon_killed);
            assert!(after_respawn.previously_killed);
            assert_eq!(after_respawn.respawn_stage, None);

            // Park the End and switch to Overworld: reads still work, writes are refused,
            // and destroying a crystal in Overworld does not fire `end_crystal_destroyed`.
            rec.crystals.lock().unwrap().clear();
            assert!(game.enter_command_level(Dim::Overworld).is_some());
            assert_eq!(end_level.dragon_fight(game), Some(after_respawn));
            assert_eq!(overworld_level.dragon_fight(game), None);
            assert!(!end_level.dragon_fight_try_respawn(game));
            assert!(!end_level.dragon_fight_reset_spike_crystals(game));

            game.crystals.clear();
            game.crystals
                .push(Crystal::new(900, Vec3::new(0.5, 70.0, 0.5), true, 0));
            game.destroy_crystal(0, None, CrystalDamage::Explosion);
            assert!(
                rec.crystals.lock().unwrap().is_empty(),
                "Overworld crystal must not fire end_crystal_destroyed"
            );
        });
    });
}
