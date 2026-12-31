/// Answers both spawn checks with one fixed result.
struct ChecksMod(SpawnCheck);
#[mod_api::__subscriptions]
impl mod_api::Hooks for ChecksMod {
    fn mob_spawn_placement_check(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::MobSpawnPlacementCheckEvent<'_>,
    ) {
        *event.result = self.0;
    }
    fn mob_spawn_position_check(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::MobSpawnPositionCheckEvent<'_>,
    ) {
        *event.result = self.0;
    }
}

/// The placement check runs after vanilla's predicate (`default_result` is its answer), so
/// its draws are vanilla's whatever a mod answers. The position check replaces vanilla's two
/// checks: no listener and `Default` draw exactly as vanilla, `Succeed` and `Fail` draw nothing.
#[test]
#[ignore = "daily"]
fn spawn_checks_pin_the_random_draws_of_both_halves() {
    with_game(|game| {
        let level = game.natural_level();
        let placement = |random: &mut LegacyRandom| {
            let ok = horizon_client::mobs::spawn_rules::check_spawn_rules(
                "minecraft:sulfur_cube",
                Species::SulfurCube,
                &level,
                Reason::Natural,
                random,
                [8, 64, 8],
            );
            (ok, random.next_int())
        };
        let position = |random: &mut LegacyRandom| {
            let ok = spawn_selection::position_ok(
                &level,
                "minecraft:sulfur_cube",
                Reason::Natural,
                [8.5, 64.0, 8.5],
                spawn_selection::Pending {
                    yaw: 0.0,
                    fresh: true,
                },
                || {
                    random.next_int();
                    false
                },
            );
            (ok, random.next_int())
        };
        let run = |answer: Option<SpawnCheck>| {
            let go = || {
                (
                    placement(&mut LegacyRandom::new(11)),
                    position(&mut LegacyRandom::new(11)),
                )
            };
            match answer {
                None => go(),
                Some(a) => mod_platform::testing::with_mods(
                    vec![mod_api::ModEntry::new(
                        "spawn-checks",
                        Box::new(ChecksMod(a)),
                    )]
                    .into(),
                    go,
                ),
            }
        };
        let mut seed = LegacyRandom::new(11);
        let first = seed.next_int();
        let second = seed.next_int();
        let none = run(None);
        assert!(none.0.0, "the sulfur cube's predicate has no conditions");
        assert_eq!(none.1, (false, second), "vanilla's closure drew once");
        assert_eq!(run(Some(SpawnCheck::Default)), none);
        let succeed = run(Some(SpawnCheck::Succeed));
        assert_eq!(
            succeed.0,
            (true, none.0.1),
            "placement draws stay vanilla's"
        );
        assert_eq!(
            succeed.1,
            (true, first),
            "Succeed skips the checks and their draws"
        );
        let fail = run(Some(SpawnCheck::Fail));
        assert_eq!(fail.0, (false, none.0.1));
        assert_eq!(fail.1, (false, first));
    });
}

/// What a spawn-check listener heard: the hook, the kind, the level and the spawner, and on
/// the position check what the lent mob read (kind, position, whether its head slot is
/// empty).
#[derive(Clone, Debug, PartialEq)]
struct Heard {
    hook: &'static str,
    kind: String,
    level: mod_api::LevelRef,
    spawner: Option<mod_api::Spawner>,
    mob: Option<MobReads>,
}
type MobReads = (
    Result<mod_api::Identifier, mod_api::UnspawnedMobError>,
    Result<[f64; 3], mod_api::UnspawnedMobError>,
    Result<bool, mod_api::UnspawnedMobError>,
);
type Log = std::sync::Arc<std::sync::Mutex<Vec<Heard>>>;
/// Records both spawn checks and answers the position check with `answer`, reading the lent
/// mob and changing nothing else.
struct ContextMod {
    answer: SpawnCheck,
    log: Log,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for ContextMod {
    fn mob_spawn_placement_check(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::MobSpawnPlacementCheckEvent<'_>,
    ) {
        self.log.lock().unwrap().push(Heard {
            hook: "placement",
            kind: event.kind.to_owned(),
            level: event.level,
            spawner: event.spawner,
            mob: None,
        });
    }
    fn mob_spawn_position_check(
        &self,
        host: &dyn mod_api::Host,
        event: &mut mod_api::MobSpawnPositionCheckEvent<'_>,
    ) {
        let mob = event.mob;
        let reads = (
            mob.kind(host),
            mob.position(host),
            mob.equipment(host, mod_api::EquipmentSlot::Head)
                .map(|e| e.is_none()),
        );
        self.log.lock().unwrap().push(Heard {
            hook: "position",
            kind: event.kind.to_owned(),
            level: event.level,
            spawner: event.spawner,
            mob: Some(reads),
        });
        *event.result = self.answer;
    }
}
/// Gives every natural monster position one entry: the sulfur cube, whose spawn predicate
/// has no conditions, in packs of four.
struct SulfurCubesOnly;
#[mod_api::__subscriptions]
impl mod_api::Hooks for SulfurCubesOnly {
    fn potential_spawns(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::PotentialSpawnsEvent<'_>,
    ) -> mod_api::Flow {
        if event.category == "monster" {
            *event.entries = vec![SpawnEntry {
                entity: SULFUR_CUBE.into(),
                weight: 1,
                min: 4,
                max: 4,
                constant: true,
            }];
        }
        mod_api::Flow::Continue
    }
}
const SULFUR_CUBE: &str = "minecraft:sulfur_cube";
/// A spawned mob as the draw comparisons see it: id, kind, position, yaw, persistence and
/// the next draw of its own random (seeded from its id).
type Snap = (u32, String, [f64; 3], f32, bool, i32);
fn snap(m: &Mob) -> Snap {
    (
        m.id,
        m.kind.id.clone(),
        [m.position.x, m.position.y, m.position.z],
        m.yaw,
        m.persistent,
        m.random.clone().next_int(),
    )
}
/// Runs `go` with no mod (`None`), or with a position-check listener answering `answer`
/// beside `extra` mods, and what that listener heard.
fn with_checks<R>(
    answer: Option<SpawnCheck>,
    extra: impl Fn() -> Vec<mod_api::ModEntry>,
    go: impl FnOnce() -> R,
) -> (R, Vec<Heard>) {
    let log = Log::default();
    let mut mods = extra();
    if let Some(answer) = answer {
        mods.push(mod_api::ModEntry::new(
            "spawn-context",
            Box::new(ContextMod {
                answer,
                log: log.clone(),
            }),
        ));
    }
    let out = if mods.is_empty() {
        go()
    } else {
        mod_platform::testing::with_mods(mods.into(), go)
    };
    let heard = log.lock().unwrap().clone();
    (out, heard)
}
/// A survival player standing at `at`, and empty lit chunks around the origin.
fn spawn_check_world(game: &mut Game<'_>, at: Vec3) {
    game.player = Some(horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap());
    for cx in -2..=4 {
        for cz in -2..=4 {
            let mut chunk = Chunk::empty(cx, cz);
            chunk.lit = true;
            game.world.chunks.insert((cx, cz), Arc::new(chunk));
        }
    }
}
fn level_of(game: &Game<'_>) -> mod_api::LevelRef {
    game.level(game.dim.id()).unwrap()
}

/// Natural spawning (`spawnCategoryForPosition`): a listener hears both checks with the
/// level and no spawner, and reads the pending mob; answering `Default` it leaves every draw,
/// id and spawned mob as with no listener, so the mob it read is the one that spawned, not
/// created twice. A `Fail` drops each mob: none is added and no provisional id is used.
#[test]
#[ignore = "daily"]
fn natural_spawn_checks_lend_the_mob_and_keep_the_draws() {
    with_game(|game| {
        spawn_check_world(game, Vec3::new(0.5, 64.0, 0.5));
        let stone = game.pack.assets.registry.default_state("minecraft:stone");
        for x in 32..48 {
            for z in 32..48 {
                game.world.set(x, 63, z, stone.unwrap()).unwrap();
            }
        }
        let level = level_of(game);
        let attempt = |game: &mut Game<'_>| {
            let mut random = LegacyRandom::new(42);
            let natural = game.natural_level();
            let players = natural
                .players
                .iter()
                .map(|p| SpawnPlayer {
                    position: [p.position.x, p.position.y, p.position.z],
                    spectator: p.spectator,
                })
                .collect();
            let mut state = SpawnState::new(&natural, 289, players, &[], |_, _| true);
            let mut pending = Vec::new();
            let mut spawn = |l: &GameLevel, r: &SpawnRequest, rng: &mut LegacyRandom| {
                let spawned = l.finalize_spawned(r, &mut pending, rng);
                if let Some(s) = &spawned {
                    l.pending.borrow_mut().push(s.bounds);
                }
                spawned
            };
            spawn_selection::spawn_category_for_position(
                &natural,
                &mut random,
                &mut state,
                Category::Monster,
                (2, 2),
                [40, 64, 40],
                &mut spawn,
                &mut |_| {},
            );
            assert!(natural.checked.borrow().is_none(), "no created mob is left");
            let used = natural.provisional.get();
            drop(natural);
            assert!(game.lent_mobs.borrow().is_empty(), "every lend ended");
            (
                pending.iter().map(snap).collect::<Vec<_>>(),
                used,
                random.next_int(),
            )
        };
        let spawns = || {
            vec![mod_api::ModEntry::new(
                "sulfur-cubes",
                Box::new(SulfurCubesOnly),
            )]
        };
        let (unlistened, heard) = with_checks(None, spawns, || attempt(game));
        assert!(heard.is_empty());
        assert!(!unlistened.0.is_empty(), "the attempt spawns");
        assert_eq!(
            unlistened.1 as usize,
            unlistened.0.len(),
            "one provisional id per spawned mob"
        );
        let (listened, heard) = with_checks(Some(SpawnCheck::Default), spawns, || attempt(game));
        assert_eq!(listened, unlistened, "same draws, ids and mobs");
        let positions: Vec<_> = heard.iter().filter(|h| h.hook == "position").collect();
        assert!(positions.len() >= unlistened.0.len());
        for h in &heard {
            assert_eq!(
                (h.kind.as_str(), h.level, h.spawner),
                (SULFUR_CUBE, level, None)
            );
        }
        assert!(heard.iter().any(|h| h.hook == "placement"));
        // Each spawned mob was read at its own position, a full mob (its head slot answers).
        for m in &unlistened.0 {
            let reads = (
                Ok(mod_api::Identifier::parse(SULFUR_CUBE).unwrap()),
                Ok(m.2),
                Ok(true),
            );
            assert!(positions.iter().any(|h| h.mob.as_ref() == Some(&reads)));
        }
        let (refused, heard) = with_checks(Some(SpawnCheck::Fail), spawns, || attempt(game));
        assert!(refused.0.is_empty(), "a failed check adds nothing");
        assert_eq!(refused.1, 0, "and gives each provisional id back");
        assert!(heard.iter().any(|h| h.hook == "position"));
    });
}

/// A tropical fish's [`Spawned::school`] is the `TropicalFish.isSchool` its
/// `finalizeSpawn` settled: the `nextFloat() < 0.9` else-branch clears it, and
/// `isMaxGroupSizeReached = !isSchool` ends the pack there. The draws are replayed
/// on a copy of the level's random, before the spawner draws from it.
#[test]
#[ignore = "daily"]
fn a_loner_tropical_fish_reports_its_group_is_full() {
    with_game(|game| {
        let level = game.natural_level();
        let (mut loners, mut schools) = (0u32, 0u32);
        for seed in 0..64u32 {
            let mut random = LegacyRandom::new(i64::from(seed));
            // `Mob.finalizeSpawn`: the follow range `random_spawn_bonus`
            // (`triangle(0.0, 0.11485000000000001)`, two `nextDouble`s) and
            // left-handedness; then `TropicalFish.finalizeSpawn`'s school roll.
            let mut replay = random.clone();
            let _bonus = replay.next_double() - replay.next_double();
            let _left_handed = replay.next_float() < 0.05;
            let school = f64::from(replay.next_float()) < 0.9;
            let request = SpawnRequest {
                entity: "minecraft:tropical_fish",
                species: Species::TropicalFish,
                position: [0.5, 64.0, 0.5],
                yaw: 0.0,
                group_index: 0,
                reason: Reason::Natural,
            };
            let mut pending = Vec::new();
            let spawned = level
                .finalize_spawned(&request, &mut pending, &mut random)
                .expect("a tropical fish finalizes");
            assert_eq!(spawned.school, school, "seed {seed}");
            assert_eq!(pending.len(), 1, "seed {seed}: one mob is added");
            if school {
                schools += 1;
            } else {
                loners += 1;
            }
        }
        assert!(
            loners > 0 && schools > 0,
            "{loners} loners, {schools} schools"
        );
    });
}

/// A spawner block: both checks hear `Spawner::Block` at the block; a `Default` listener on
/// the position check leaves the draws, the real ids and the mobs that join as with none
/// (the lent mob is the one that joins); a `Fail` adds no mob, uses no entity id and leaves
/// no tracking entry. Spawn data with entity data lends the kind and position only.
#[test]
#[ignore = "daily"]
fn spawner_checks_tell_the_block_and_keep_the_draws() {
    use horizon_client::chunk::block_entity::Next;
    use horizon_client::mobs::spawner::{SpawnData, SpawnDataExt};
    with_game(|game| {
        spawn_check_world(game, Vec3::new(0.5, 70.0, 0.5));
        let level = level_of(game);
        let key = (2, 70, 2);
        let block = mod_api::Spawner::Block {
            pos: mod_api::BlockPos::new(2, 70, 2),
        };
        let tick = |game: &mut Game<'_>, extra: Option<(&str, Tag)>| {
            let (mobs, entities, tracked) =
                (game.mobs.len(), game.next_entity, game.persist.uuids.len());
            game.world.random.set_seed(7);
            let mut entity = Compound::default();
            entity.insert("id".into(), Tag::String(SULFUR_CUBE.into()));
            if let Some((name, value)) = extra {
                entity.insert(name.into(), value);
            }
            let mut spawner = horizon_client::mobs::spawner::Spawner {
                spawn_delay: 0,
                next: Some(Next::Own(SpawnData::new(entity, None, None))),
                ..Default::default()
            };
            game.server_tick_spawner_of(key, &mut spawner, None)
                .unwrap();
            assert!(game.lent_mobs.borrow().is_empty(), "every lend ended");
            let added: Vec<Snap> = game.mobs[mobs..].iter().map(snap).collect();
            let out = (
                added,
                game.next_entity - entities,
                game.persist.uuids.len() - tracked,
                game.world.random.next_int(),
            );
            for m in game.mobs.drain(mobs..) {
                game.persist.uuids.remove(&m.id);
            }
            game.next_entity = entities;
            out
        };
        let (unlistened, _) = with_checks(None, Vec::new, || tick(game, None));
        assert!(!unlistened.0.is_empty(), "the spawner spawns");
        let (listened, heard) =
            with_checks(Some(SpawnCheck::Default), Vec::new, || tick(game, None));
        assert_eq!(listened, unlistened, "same draws, ids and mobs");
        assert!(heard.iter().any(|h| h.hook == "placement"));
        for h in &heard {
            assert_eq!(
                (h.kind.as_str(), h.level, h.spawner),
                (SULFUR_CUBE, level, Some(block))
            );
            if let Some(reads) = &h.mob {
                assert_eq!(reads.2, Ok(true), "a fresh spawn lends the whole mob");
            }
        }
        for m in &unlistened.0 {
            assert!(
                heard
                    .iter()
                    .any(|h| h.mob.as_ref().is_some_and(|r| r.1 == Ok(m.2)))
            );
        }
        let (refused, heard) = with_checks(Some(SpawnCheck::Fail), Vec::new, || tick(game, None));
        assert!(heard.iter().any(|h| h.hook == "position"));
        assert_eq!(
            (refused.0.len(), refused.1, refused.2),
            (0, 0, 0),
            "no mob, no entity id, no tracking entry"
        );
        // Entity data: the mob is loaded after the tick, so the lend is its kind and position.
        let health = || Some(("Health", Tag::Float(5.0f32.to_bits())));
        let (_, heard) = with_checks(Some(SpawnCheck::Default), Vec::new, || tick(game, health()));
        let lent: Vec<_> = heard.iter().filter_map(|h| h.mob.clone()).collect();
        assert!(!lent.is_empty());
        for (kind, position, head) in lent {
            assert_eq!(kind, Ok(mod_api::Identifier::parse(SULFUR_CUBE).unwrap()));
            assert!(position.is_ok());
            assert_eq!(head, Err(mod_api::UnspawnedMobError::Unsupported));
        }
    });
}

/// A trial spawner: the position check (obstruction only) and the placement check hear
/// `Spawner::Trial` at the block; a `Default` listener leaves the draws, ids and mob as with
/// none; a `Fail` adds no mob and no tracking entry.
#[test]
#[ignore = "daily"]
fn trial_spawner_checks_tell_the_block_and_keep_the_draws() {
    use horizon_client::mobs::spawner::{SpawnData, SpawnDataExt};
    use horizon_client::mobs::trial_spawner::{TrialSpawner, TrialState};
    with_game(|game| {
        spawn_check_world(game, Vec3::new(0.5, 70.0, 0.5));
        let level = level_of(game);
        let key = (2, 70, 2);
        let trial = mod_api::Spawner::Trial {
            pos: mod_api::BlockPos::new(2, 70, 2),
        };
        let tick = |game: &mut Game<'_>| {
            let (mobs, entities, tracked) =
                (game.mobs.len(), game.next_entity, game.persist.uuids.len());
            game.world.random.set_seed(9);
            let mut entity = Compound::default();
            entity.insert("id".into(), Tag::String(SULFUR_CUBE.into()));
            let mut spawner = TrialSpawner {
                next_spawn_data: Some(SpawnData::new(entity, None, None)),
                ..Default::default()
            };
            game.server_tick_trial_spawner(key, &mut spawner, TrialState::Active, false)
                .unwrap();
            assert!(game.lent_mobs.borrow().is_empty(), "every lend ended");
            let added: Vec<Snap> = game.mobs[mobs..].iter().map(snap).collect();
            let out = (
                added,
                game.next_entity - entities,
                game.persist.uuids.len() - tracked,
                game.world.random.next_int(),
            );
            for m in game.mobs.drain(mobs..) {
                game.persist.uuids.remove(&m.id);
            }
            game.next_entity = entities;
            out
        };
        let (unlistened, _) = with_checks(None, Vec::new, || tick(game));
        assert_eq!(unlistened.0.len(), 1, "the trial spawner spawns one mob");
        assert!(unlistened.0[0].4, "a trial spawner's mob is persistent");
        let (listened, heard) = with_checks(Some(SpawnCheck::Default), Vec::new, || tick(game));
        assert_eq!(listened, unlistened, "same draws, ids and mob");
        let lent = (
            Ok(mod_api::Identifier::parse(SULFUR_CUBE).unwrap()),
            Ok(unlistened.0[0].2),
            Ok(true),
        );
        assert!(heard.iter().any(|h| h.mob.as_ref() == Some(&lent)));
        assert!(heard.iter().any(|h| h.hook == "placement"));
        for h in &heard {
            assert_eq!(
                (h.kind.as_str(), h.level, h.spawner),
                (SULFUR_CUBE, level, Some(trial))
            );
        }
        let (refused, heard) = with_checks(Some(SpawnCheck::Fail), Vec::new, || tick(game));
        assert!(heard.iter().any(|h| h.hook == "position"));
        assert_eq!(
            (refused.0.len(), refused.1, refused.2),
            (0, 0, 0),
            "no mob, no entity id, no tracking entry"
        );
    });
}

/// Answers `finalize_spawn` the way a test asks.
#[derive(Clone, Copy)]
enum FinalizeAnswer {
    Pass,
    SkipFinalize,
    StopSpawn,
}
struct FinalizeMod(FinalizeAnswer);
#[mod_api::__subscriptions]
impl mod_api::Hooks for FinalizeMod {
    fn finalize_spawn(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::FinalizeSpawnEvent<'_>,
    ) -> mod_api::Flow {
        match self.0 {
            FinalizeAnswer::Pass => {}
            FinalizeAnswer::SkipFinalize => return mod_api::Flow::Cancel,
            FinalizeAnswer::StopSpawn => event.spawn_cancelled = true,
        }
        mod_api::Flow::Continue
    }
}

/// No listener and a listener that changes nothing finalize and draw as vanilla; a cancel
/// skips finalization and its draws, the mob still spawning; `spawn_cancelled` adds no mob.
#[test]
#[ignore = "daily"]
fn finalize_spawn_cancels_pin_the_draws_and_the_outcome() {
    with_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .cloned()
            .unwrap();
        let run = |game: &mut Game<'_>, answer: Option<FinalizeAnswer>| {
            game.world.random.set_seed(5);
            let mut mob = Mob::new(1, kind.clone(), Vec3::new(8.5, 64.0, 8.5), 0.0);
            let go =
                |game: &mut Game<'_>, mob: &mut Mob| game.finalize_with(mob, Reason::Natural, None);
            let outcome = match answer {
                None => go(game, &mut mob),
                Some(a) => mod_platform::testing::with_mods(
                    vec![mod_api::ModEntry::new("finalize", Box::new(FinalizeMod(a)))].into(),
                    || go(game, &mut mob),
                ),
            };
            let tag = match outcome {
                Finalized::Done => "done",
                Finalized::Skipped => "skipped",
                Finalized::Cancelled => "cancelled",
            };
            (
                tag,
                game.world.random.next_int(),
                mob.random.clone().next_int(),
            )
        };
        let none = run(game, None);
        assert_eq!(none.0, "done");
        assert_eq!(run(game, Some(FinalizeAnswer::Pass)), none, "pass-through");
        let fresh = LegacyRandom::new(5).next_int();
        let skipped = run(game, Some(FinalizeAnswer::SkipFinalize));
        assert_eq!(skipped.0, "skipped");
        assert_eq!(skipped.1, fresh, "a skipped finalization draws nothing");
        let stopped = run(game, Some(FinalizeAnswer::StopSpawn));
        assert_eq!(stopped.0, "cancelled");
        assert_eq!(stopped.1, fresh, "a stopped spawn draws nothing");
    });
}

/// Counts the `finalize_spawn` events it hears.
struct CountFinalize(std::sync::Arc<std::sync::atomic::AtomicUsize>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for CountFinalize {
    fn finalize_spawn(
        &self,
        _: &dyn mod_api::Host,
        _: &mut mod_api::FinalizeSpawnEvent<'_>,
    ) -> mod_api::Flow {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        mod_api::Flow::Continue
    }
}

/// A site vanilla makes without `finalizeSpawn` (an infested block's silverfish) is not
/// told; one it finalizes is.
#[test]
#[ignore = "daily"]
fn finalize_spawn_is_told_only_where_vanilla_finalizes() {
    use super::super::creatures::SpawnSite;
    let heard = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mods = vec![mod_api::ModEntry::new(
        "count-finalize",
        Box::new(CountFinalize(heard.clone())),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            let at = [8.5, 64.0, 8.5];
            let count = || heard.load(std::sync::atomic::Ordering::Relaxed);
            assert!(
                game.spawn_mob("minecraft:silverfish", at, false, SpawnSite::Plain)
                    .is_some()
            );
            assert_eq!(count(), 0, "a plain site is not told");
            assert!(
                game.spawn_mob(
                    "minecraft:silverfish",
                    at,
                    false,
                    SpawnSite::Finalizing(Reason::Spawner)
                )
                .is_some()
            );
            assert_eq!(count(), 1, "a finalizing site is told once");
        });
    });
}

/// Records the kind and reason of every `finalize_spawn` event.
struct RecordFinalize(std::sync::Arc<std::sync::Mutex<Vec<(String, mod_api::SpawnReason)>>>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for RecordFinalize {
    fn finalize_spawn(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::FinalizeSpawnEvent<'_>,
    ) -> mod_api::Flow {
        self.0
            .lock()
            .unwrap()
            .push((event.kind.to_owned(), event.reason));
        mod_api::Flow::Continue
    }
}

/// `ZombieHorse.finalizeSpawn` finalizes its rider with the horse's own
/// `spawnReason`, a baby zombie's chicken with `JOCKEY`.
#[test]
#[ignore = "daily"]
fn jockeys_finalize_with_the_parents_reason() {
    use super::super::creatures::SpawnSite;
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mods = vec![mod_api::ModEntry::new(
        "record-finalize",
        Box::new(RecordFinalize(heard.clone())),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            game.ui.difficulty = 2;
            let at = [8.5, 64.0, 8.5];
            game.spawn_mob(
                "minecraft:zombie_horse",
                at,
                false,
                SpawnSite::Finalizing(Reason::Natural),
            )
            .unwrap();
            let heard = heard.lock().unwrap();
            let natural = Reason::Natural;
            assert_eq!(
                *heard,
                [
                    ("minecraft:zombie_horse".to_owned(), natural),
                    ("minecraft:zombie".to_owned(), natural)
                ]
            );
        });
    });
}

/// Answers every `mob_despawn` event with the value in its cell and counts them.
struct Despawns(
    std::sync::Arc<std::sync::Mutex<mod_api::Despawn>>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Despawns {
    fn mob_despawn(&self, _: &dyn mod_api::Host, event: &mut mod_api::MobDespawnEvent<'_>) {
        self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *event.result = *self.0.lock().unwrap();
    }
}

/// `MobDespawnEvent` wraps the whole of `Mob.checkDespawn`: `Default` and no
/// listener leave vanilla's checks and their `nextInt(800)` draw as they
/// are, `Deny` keeps a peaceful-mode zombie and draws nothing, `Allow`
/// discards it in normal and draws nothing. The mob's own random is the
/// real draw source (a `LegacyRandom`), compared with an untouched copy.
/// A mob in an unloaded chunk is never asked.
#[test]
#[ignore = "daily"]
fn mob_despawn_answers_override_vanilla_and_default_passes_through() {
    use mod_api::Despawn::{Allow, Default as Vanilla, Deny};
    use std::sync::atomic::Ordering::Relaxed;
    let answer = Arc::new(std::sync::Mutex::new(Vanilla));
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mods = vec![mod_api::ModEntry::new(
        "despawns",
        Box::new(Despawns(answer.clone(), asked.clone())),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            let id = game
                .spawn_mob(
                    "minecraft:zombie",
                    [8.5, 64.0, 8.5],
                    false,
                    super::super::creatures::SpawnSite::Plain,
                )
                .unwrap();
            // Asks the hook, then runs `despawn_check` for an idle zombie 40
            // blocks from the player. Returns whether it stayed and whether
            // its random is where an untouched copy of it is.
            let ask = |game: &mut super::Game<'_>, said, peaceful: bool| {
                *answer.lock().unwrap() = said;
                let mut mob = game.mobs.iter().find(|m| m.id == id).unwrap().clone();
                mob.ai.no_action_time = 601;
                let mut untouched = mob.random.clone();
                let handle = mod_api::MobRef::new(mod_api::EntityRef::new(
                    game.native_lifecycle.epoch().unwrap(),
                    id,
                ));
                let pos = [mob.position.x, mob.position.y, mob.position.z];
                crate::game::native_hooks::NativeHookHost { host: game }.native_mob_despawn(
                    "minecraft:overworld",
                    handle,
                    &mob.kind.id,
                    pos,
                    &mut mob.despawn,
                );
                let mut world = game.mob_world_base(&[]);
                world.difficulty.effective = if peaceful { 0.0 } else { 2.0 };
                let mut player = mob.position;
                player.x += 40.0;
                world.nearest_player = Some(player);
                let kept = horizon_client::mobs::ai::despawn_check(
                    &mut mob,
                    &world,
                    world.nearest_player,
                    world.difficulty.effective == 0.0,
                );
                let untouched_random =
                    mob.random.next_int_bound(1 << 30) == untouched.next_int_bound(1 << 30);
                (kept, untouched_random)
            };
            assert!(!ask(game, Vanilla, true).0, "Default: peaceful discards it");
            assert_eq!(
                ask(game, Deny, true),
                (true, true),
                "Deny keeps it, no draw"
            );
            assert_eq!(
                ask(game, Allow, false),
                (false, true),
                "Allow discards it, no draw"
            );
            assert!(
                !ask(game, Vanilla, false).1,
                "Default rolls vanilla's nextInt(800)"
            );
            assert_eq!(asked.load(Relaxed), 4);
            // No chunk is loaded here, so the mob loop skips the mob before
            // the hook: an unloaded mob is never asked.
            *answer.lock().unwrap() = Deny;
            game.tick_creatures().unwrap();
            assert_eq!(asked.load(Relaxed), 4, "an unloaded mob is not asked");
        });
    });
}

/// With no mod listening, `Mob.despawn` stays `Default` and vanilla's checks
/// and draws run as before.
#[test]
#[ignore = "daily"]
fn mob_despawn_with_no_listener_draws_as_vanilla() {
    with_game(|game| {
        let id = game
            .spawn_mob(
                "minecraft:zombie",
                [8.5, 64.0, 8.5],
                false,
                super::super::creatures::SpawnSite::Plain,
            )
            .unwrap();
        let mut mob = game.mobs.iter().find(|m| m.id == id).unwrap().clone();
        mob.ai.no_action_time = 601;
        let mut untouched = mob.random.clone();
        let mut world = game.mob_world_base(&[]);
        world.difficulty.effective = 2.0;
        let mut player = mob.position;
        player.x += 40.0;
        world.nearest_player = Some(player);
        horizon_client::mobs::ai::despawn_check(
            &mut mob,
            &world,
            world.nearest_player,
            world.difficulty.effective == 0.0,
        );
        assert_eq!(mob.despawn, mod_api::Despawn::Default);
        assert_ne!(
            mob.random.next_int_bound(1 << 30),
            untouched.next_int_bound(1 << 30),
            "vanilla's nextInt(800) is drawn"
        );
    });
}

/// Answers the group size limit of a type, reading the mob it is lent.
struct ZombieClusters;
#[mod_api::horizon_part]
impl mod_api::EntityPart for ZombieClusters {
    fn spawn_cluster_size(
        &self,
        host: &dyn mod_api::Host,
        mob: mod_api::UnspawnedMobRef,
        reason: mod_api::SpawnReason,
        _: Option<mod_api::SpawnSource>,
        vanilla: u32,
    ) -> Option<u32> {
        assert_eq!(mob.kind(host).unwrap().to_string(), "minecraft:zombie");
        Some(if reason == mod_api::SpawnReason::Natural {
            vanilla * 2
        } else {
            1
        })
    }
}
/// A second part on the same type: asked only when the first does not answer.
struct LaterClusters;
#[mod_api::horizon_part]
impl mod_api::EntityPart for LaterClusters {
    fn spawn_cluster_size(
        &self,
        _: &dyn mod_api::Host,
        _: mod_api::UnspawnedMobRef,
        _: mod_api::SpawnReason,
        _: Option<mod_api::SpawnSource>,
        _: u32,
    ) -> Option<u32> {
        Some(9)
    }
}
/// A part that leaves the limit to vanilla.
struct SilentClusters;
#[mod_api::horizon_part]
impl mod_api::EntityPart for SilentClusters {}
struct ClusterMod;
#[mod_api::__subscriptions]
impl mod_api::Hooks for ClusterMod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.entity_part("minecraft:zombie", ZombieClusters);
        r.entity_part("minecraft:zombie", LaterClusters);
        r.entity_part("minecraft:skeleton", SilentClusters);
    }
}

/// The parts of the new mob's type answer the group size limit: a part's answer replaces
/// vanilla's for its type and reason (the first part to answer wins), a part that does not
/// answer, and a type with no part, leave it to vanilla.
#[test]
#[ignore = "daily"]
fn entity_parts_answer_the_spawn_cluster_size() {
    use super::super::native_entity_refs::tests::run_fresh_cases;
    if run_fresh_cases(
        "game::natural_spawning::tests::entity_parts_answer_the_spawn_cluster_size",
        "HORIZON_SPAWN_CLUSTER_CHILD",
        &["valid"],
    ) {
        return;
    }
    let entries = vec![mod_api::ModEntry::new("clusters", Box::new(ClusterMod))];
    mod_platform::__private::install(entries.into());
    crate::game::api_values::install_parts(&[mod_api::ModEntry::new(
        "clusters",
        Box::new(ClusterMod),
    )])
    .unwrap();
    with_game(|game| {
        game.resolve_parts().unwrap();
        let mob = |id: &str| {
            let kind = game.res.mob_types().get(id).unwrap().clone();
            Mob::new(1, kind, Vec3::ZERO, 0.0)
        };
        let ask = |id: &str, reason| game.spawn_cluster_size(&mut mob(id), reason, None, 4);
        assert_eq!(
            ask("minecraft:zombie", mod_api::SpawnReason::Natural),
            Some(8)
        );
        assert_eq!(
            ask("minecraft:zombie", mod_api::SpawnReason::Spawner),
            Some(1)
        );
        assert_eq!(
            ask("minecraft:skeleton", mod_api::SpawnReason::Natural),
            None
        );
        assert_eq!(ask("minecraft:cow", mod_api::SpawnReason::Natural), None);
    });
}

/// `ServerLevel.tick` ticks the raids before the chunk source spawns
/// (`raids.tick`, then `getChunkSource().tick`): a wave that lands in a
/// tick joins before that tick's natural and custom spawns, with the
/// lower entity ids. The phases name themselves in the spans they run in.
#[test]
#[ignore = "daily"]
fn raids_tick_before_natural_and_custom_spawning() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    horizon_client::spans::record_here(true);
    let _ = horizon_client::spans::take_raw();
    game.tick_spawners();
    let raw = horizon_client::spans::take_raw();
    horizon_client::spans::record_here(false);
    let phases: Vec<&str> = raw
        .iter()
        .map(|s| s.name)
        .filter(|name| name.starts_with("spawn_"))
        .collect();
    assert_eq!(
        phases,
        ["spawn_raids", "spawn_natural", "spawn_custom"],
        "ServerLevel.tick ticks the raids before the chunk source's spawns"
    );
}

/// `NaturalLevel::spawn_hooks` only gates `potential_spawns`: loading a mod with unrelated
/// hooks or other spawn hooks keeps the zero-allocation `mobs_at` fast path enabled.
#[test]
fn spawn_hooks_only_enables_potential_spawns_listeners() {
    struct UnrelatedMod;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for UnrelatedMod {
        fn entity_join_level(
            &self,
            _: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::EntityJoinLevelEvent<'_>,
        ) -> mod_api::Flow {
            mod_api::Flow::Continue
        }
    }
    struct PlacementOnly;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for PlacementOnly {
        fn mob_spawn_placement_check(
            &self,
            _: &dyn mod_api::Host,
            _: &mut mod_api::MobSpawnPlacementCheckEvent<'_>,
        ) {
        }
    }
    struct PositionOnly;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for PositionOnly {
        fn mob_spawn_position_check(
            &self,
            _: &dyn mod_api::Host,
            _: &mut mod_api::MobSpawnPositionCheckEvent<'_>,
        ) {
        }
    }

    assert!(!potential_spawns_hooked());
    assert!(!NoGame.spawn_hooks());

    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("unrelated", Box::new(UnrelatedMod))].into(),
        || assert!(!potential_spawns_hooked()),
    );
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("placement", Box::new(PlacementOnly))].into(),
        || assert!(!potential_spawns_hooked()),
    );
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("position", Box::new(PositionOnly))].into(),
        || assert!(!potential_spawns_hooked()),
    );
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "finalize",
            Box::new(FinalizeMod(FinalizeAnswer::Pass)),
        )]
        .into(),
        || assert!(!potential_spawns_hooked()),
    );
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new(
            "potential",
            Box::new(SulfurCubesOnly),
        )]
        .into(),
        || {
            assert!(potential_spawns_hooked());
            assert!(!NoGame.spawn_hooks());
        },
    );
}
