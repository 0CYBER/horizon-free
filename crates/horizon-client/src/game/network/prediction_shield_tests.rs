//! A shield raised and let go, through the packet bench (prediction_packets_tests.rs): the server
//! has the player using it for as long as the client does. The client completes whatever it uses
//! when it hears that the server finished a meal, a shield it raised meanwhile too, and with the
//! key up by then it never says so: only the server's flags (LocalPlayer.onSyncedDataUpdated)
//! start the shield again there, to be let go. Without them the server had it raised, and the
//! replay slowed, until the next use.
use super::Game;
use super::prediction_packets_tests::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::first_person::Hand;
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::play::Clientbound as C;

/// Hotbar slots: bread to eat, nothing, and a shield for the main hand.
const BREAD: u8 = 0;
const EMPTY: u8 = 1;
const SHIELD: u8 = 2;

/// A player that runs in a circle on a stone floor, tick after tick.
struct Runner<'a, 'g> {
    game: &'a mut Game<'g>,
    bench: Bench,
    /// The client ticks the server hears together.
    burst: u64,
    lie: Option<Lie>,
    yaw: f32,
}

/// Runs `script` with a shield in the off hand, bread and another shield in the hotbar, and the
/// client hearing the server `lag` ticks late. The anticheat's log lines.
fn runner(lag: u64, script: impl FnOnce(&mut Runner<'_, '_>)) -> Vec<String> {
    let mut lines = Vec::new();
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            let mut floor = |put: &mut dyn FnMut(i32, i32, i32, &str)| {
                blocks(Terrain::Ice, &mut Rng::new(1), &mut |x, y, z, name| {
                    let ice = name.ends_with("ice");
                    put(x, y, z, if ice { "minecraft:stone" } else { name });
                });
            };
            let mut bench = Bench::new(game, &mut floor, Vec3::new(24.5, f64::from(FLOOR), 24.5));
            bench.give(game, Held::Food, Hand::Main);
            bench.give(game, Held::Shield, Hand::Off);
            bench.act(game, Some(Act::Put(SHIELD, Held::Shield)));
            bench.lag = lag;
            let mut runner = Runner {
                game,
                bench,
                burst: 1,
                lie: None,
                yaw: 0.0,
            };
            runner.run(20);
            script(&mut runner);
            lines = runner.bench.finish(runner.game);
            // The scripts click faster than a client can, which the packet check tells of.
            lines.retain(|line| !line.contains(" failed packets "));
        });
    });
    lines
}

impl Runner<'_, '_> {
    /// One client tick, which starts with `acts`.
    fn tick(&mut self, acts: &[Act]) {
        self.bench.handle(self.game);
        let (last, first) = acts
            .split_last()
            .map_or((None, acts), |(last, first)| (Some(*last), first));
        for act in first {
            self.bench.act(self.game, Some(*act));
        }
        self.yaw = (self.yaw + 183.0).rem_euclid(360.0) - 180.0;
        let (yaw, lie) = (self.yaw, self.lie);
        (self.bench).client_tick(self.game, FORWARD | SPRINT, yaw, 0.0, last, lie);
        // The server ticks on while a burst is on its way.
        if self.bench.ticks.is_multiple_of(self.burst) {
            (0..self.burst).for_each(|_| self.bench.server_tick(self.game));
        }
    }

    fn run(&mut self, ticks: usize) {
        (0..ticks).for_each(|_| self.tick(&[]));
    }

    /// Hungry, with bread for more meals.
    fn hungry(&mut self) {
        (self.game.lan.as_mut().unwrap().hub)
            .update_guest(CONN, |g| g.food = 10)
            .unwrap();
    }

    /// The slot the server has the player using, if any.
    fn server_uses(&self) -> Option<usize> {
        let play = &self.game.lan.as_ref().unwrap().play;
        play.get(&CONN)
            .and_then(|p| p.using())
            .map(|(slot, _)| slot)
    }

    /// Server ticks that raised the prediction's or the blatant check's level so far.
    fn counted(&self) -> usize {
        self.bench.prediction_ticks.len() + self.bench.blatant_ticks.len()
    }

    /// The client ticks until it hears that a meal is finished, if the server said so.
    fn meal_ends_in(&self) -> Option<u64> {
        let due = self.bench.waiting.iter().find_map(|(due, p)| match p {
            C::EntityEvent(e) if e.id == self.bench.client.entity_id && e.event == 9 => Some(*due),
            _ => None,
        })?;
        Some(due.saturating_sub(self.bench.ticks))
    }

    /// Eats, puts the bread away `before` ticks before the client hears that the meal is over, and
    /// raises the shield in its off hand in the same tick.
    fn raise_as_the_meal_ends(&mut self, before: u64) {
        self.hungry();
        self.tick(&[Act::Slot(BREAD)]);
        self.tick(&[Act::Use(Hand::Main)]);
        for _ in 0..60 {
            if self.meal_ends_in() == Some(before) {
                self.tick(&[Act::Slot(EMPTY), Act::Use(Hand::Off)]);
                return;
            }
            self.tick(&[]);
        }
        panic!("no meal ended");
    }

    /// An axe hits the player from where it looks, on the raised shield.
    fn axe(&mut self) {
        let vulnerable = |game: &mut Game<'_>, yes: bool| {
            (game.lan.as_mut().unwrap().hub)
                .update_guest(CONN, |g| g.abilities.invulnerable = !yes)
                .unwrap();
        };
        vulnerable(self.game, true);
        let at = self.bench.client.position;
        let (sin, cos) = f64::from(self.yaw).to_radians().sin_cos();
        let from = [at.x - 2.0 * sin, at.y, at.z + 2.0 * cos];
        self.game
            .as_guest(CONN, |g| {
                g.combat.player_attacker = Some((from, 5.0));
                g.mob_hits_player_from(1.0, from, "minecraft:player_attack", false);
                g.combat.player_attacker = None;
            })
            .unwrap();
        vulnerable(self.game, false);
    }

    /// Lets go of the first `n` answers the client keeps back, before its next tick.
    fn answer(&mut self, n: usize) {
        for (due, _) in self.bench.pongs.iter_mut().take(n) {
            *due = 0;
        }
    }

    fn teleport(&mut self) {
        let hub = &mut self.game.lan.as_mut().unwrap().hub;
        let i = hub.guests.iter().position(|g| g.conn == CONN).unwrap();
        hub.teleport(i, Some([24.5, f64::from(FLOOR), 24.5]));
    }

    fn landing(&mut self, landing: bool) {
        (self.game.lan.as_mut().unwrap().hub)
            .update_guest(CONN, |g| g.landing = landing)
            .unwrap();
    }
}

fn no_resources() -> bool {
    std::env::var_os("HORIZON_TEST_RESOURCES").is_none()
}

/// Bread eaten, then the shield tapped just before the client hears that
/// the server finished the meal. The server lets go of the shield, and full speed after it counts
/// nothing.
#[test]
#[ignore = "daily"]
fn a_shield_tapped_as_a_meal_ends_is_let_go() {
    if no_resources() {
        return;
    }
    let mut failed = Vec::new();
    for lag in [1, 2, 3, 5, 8] {
        for before in 1..=lag.min(3) {
            // Let go while the end of the meal is on its way, as it comes, and after.
            for held in 1..=4 {
                let mut stuck = None;
                let lines = runner(lag, |r| {
                    r.raise_as_the_meal_ends(before);
                    r.run(held - 1);
                    r.tick(&[Act::Release]);
                    r.run(2 * lag as usize + 4);
                    stuck = r.server_uses();
                    r.run(60);
                });
                if stuck.is_some() || !lines.is_empty() {
                    failed.push(format!(
                        "lag {lag}, raised {before} before, held {held}: server uses {stuck:?}, {} lines {:?}",
                        lines.len(),
                        lines.first()
                    ));
                }
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{}:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

/// The shield lost as the meal ended, and a click of the main hand that starts no use (here a
/// trident one use from breaking, as a pearl would) before the server's word starts the shield
/// again: the player walks at full speed until then, and nothing is counted.
#[test]
#[ignore = "daily"]
fn a_click_that_starts_nothing_leaves_a_lost_shield_lost() {
    if no_resources() {
        return;
    }
    let mut failed = Vec::new();
    for after in 0..3 {
        let lines = runner(6, |r| {
            r.bench.act(r.game, Some(Act::Put(EMPTY, Held::Worn(3))));
            r.raise_as_the_meal_ends(1);
            r.run(after);
            r.tick(&[Act::Use(Hand::Main)]);
            r.run(20);
            r.tick(&[Act::Release]);
            r.run(20);
        });
        if let Some(line) = lines.first() {
            failed.push(format!("{after} after: {} lines, {line}", lines.len()));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// The shield let go and raised again within a long ping, for the better part of a minute: the
/// client loses each use to the end of the last one and walks unslowed until the server's word
/// starts it again, as long as the pause was. Nothing is counted.
#[test]
#[ignore = "daily"]
fn an_honest_client_that_taps_within_a_long_ping_is_never_flagged() {
    if no_resources() {
        return;
    }
    let mut failed = Vec::new();
    for (lag, down, up) in [(6, 5, 7), (8, 7, 10), (10, 9, 11), (12, 11, 12)] {
        let lines = runner(lag, |r| {
            for _ in 0..50 {
                r.tick(&[Act::Use(Hand::Off)]);
                r.run(up - 1);
                r.tick(&[Act::Release]);
                r.run(down - 1);
            }
        });
        if let Some(line) = lines.first() {
            let n = lines.len();
            failed.push(format!(
                "lag {lag}, down {down}, up {up}: {n} lines, {line}"
            ));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// A use the server finishes and starts again in one tick, with the same hand, leaves the flags as
/// they were: the client, which the finish stopped, is told of them all the same.
#[test]
#[ignore = "daily"]
fn a_use_finished_and_started_again_in_a_tick_is_told_again() {
    if no_resources() {
        return;
    }
    runner(2, |r| {
        r.tick(&[Act::Use(Hand::Off)]);
        r.run(10);
        let using = r.bench.using.expect("the shield is raised");
        r.game
            .as_guest(CONN, |g| g.send_use_item_complete())
            .unwrap();
        r.run(6);
        let again = r.bench.using.expect("raised again");
        assert!(again < using, "{again} ticks, {using} before the finish");
    });
}

/// Every way to raise a shield and lose it again, with either hand, at several pings and with the
/// client's ticks heard one by one or four together: once the key is up the server has nothing in
/// use, and an honest client counts nothing.
#[test]
#[ignore = "daily"]
fn a_shield_lost_in_any_way_is_let_go() {
    if no_resources() {
        return;
    }
    type Script = fn(&mut Runner<'_, '_>, Hand);
    let ways: [(&str, Script); 11] = [
        ("tapped for a tick", |r, hand| {
            r.tick(&[Act::Use(hand)]);
            r.tick(&[Act::Release]);
        }),
        ("tapped twice", |r, hand| {
            for _ in 0..2 {
                r.tick(&[Act::Use(hand)]);
                r.tick(&[Act::Release]);
            }
        }),
        ("let go and raised in one tick", |r, hand| {
            r.tick(&[Act::Use(hand)]);
            r.run(6);
            r.tick(&[Act::Release, Act::Use(hand)]);
            r.run(6);
            r.tick(&[Act::Release]);
        }),
        ("held", |r, hand| {
            r.tick(&[Act::Use(hand)]);
            r.run(20);
            r.tick(&[Act::Release]);
        }),
        ("teleported as it is raised", |r, hand| {
            r.teleport();
            r.tick(&[Act::Use(hand)]);
            r.tick(&[Act::Release]);
            r.run(12);
            r.tick(&[Act::Use(hand)]);
            r.teleport();
            r.run(12);
            r.tick(&[Act::Release]);
        }),
        ("raised while landing", |r, hand| {
            r.landing(true);
            r.tick(&[Act::Use(hand)]);
            r.run(3);
            r.landing(false);
            r.run(12);
            r.tick(&[Act::Release]);
        }),
        ("disabled by an axe, key held on", |r, hand| {
            r.tick(&[Act::Use(hand)]);
            r.run(20);
            r.axe();
            assert_eq!(r.server_uses(), None, "the axe disabled it");
            r.run(20);
            r.tick(&[Act::Release]);
        }),
        ("raised again on cooldown", |r, hand| {
            r.tick(&[Act::Use(hand)]);
            r.run(20);
            r.axe();
            for _ in 0..3 {
                r.tick(&[Act::Release]);
                r.run(2);
                r.tick(&[Act::Use(hand)]);
                r.run(2);
            }
            r.tick(&[Act::Release]);
        }),
        ("another slot in the tick it is raised", |r, hand| {
            r.tick(&[Act::Use(hand), Act::Slot(EMPTY)]);
            r.run(3);
            r.tick(&[Act::Release]);
            r.tick(&[Act::Slot(EMPTY), Act::Use(Hand::Off)]);
            r.run(3);
            r.tick(&[Act::Release]);
        }),
        ("the hands swapped in the tick it is raised", |r, _| {
            r.tick(&[Act::Slot(BREAD)]);
            r.tick(&[Act::Use(Hand::Off), Act::Swap]);
            r.run(12);
            r.tick(&[Act::Release]);
        }),
        ("let go with the hands swapped", |r, _| {
            r.tick(&[Act::Slot(BREAD)]);
            r.tick(&[Act::Use(Hand::Off)]);
            r.run(8);
            r.tick(&[Act::Swap, Act::Release]);
        }),
    ];
    let mut failed = Vec::new();
    for (name, script) in ways {
        for lag in [0, 2, 7] {
            for hand in [Hand::Off, Hand::Main] {
                for burst in [1, 4] {
                    let mut stuck = None;
                    let lines = runner(lag, |r| {
                        r.burst = burst;
                        r.tick(&[Act::Slot(SHIELD)]);
                        script(r, hand);
                        r.run(2 * lag as usize + 8);
                        stuck = r.server_uses();
                        r.run(60);
                    });
                    if stuck.is_some() || !lines.is_empty() {
                        failed.push(format!(
                            "{name}, {hand:?}, lag {lag}, burst {burst}: server uses {stuck:?}, {} lines {:?}",
                            lines.len(),
                            lines.first()
                        ));
                    }
                }
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{}:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

/// Meals, shields, slots, swaps, hits and teleports in any order, the key held on or tapped, at a
/// ping that changes: an honest client counts nothing, and with the key up neither side uses
/// anything.
#[test]
#[ignore = "daily"]
fn an_honest_client_with_a_shield_is_never_flagged() {
    if no_resources() {
        return;
    }
    let ticks = steps(3000);
    let mut failed = Vec::new();
    let (mut raised, mut meals) = (0, 0);
    for seed in seeds(6) {
        let mut acts = std::collections::VecDeque::new();
        let mut stuck = None;
        let lines = runner(2, |r| {
            let mut rng = Rng::new(seed);
            let (mut counted, mut left, mut up) = (r.counted(), 0, true);
            for i in 0..ticks {
                if rng.chance(0.02) {
                    r.bench.lag = rng.below(8);
                    r.bench.repeats = rng.chance(0.5);
                }
                if rng.chance(0.1) {
                    r.hungry();
                }
                // Raised as the end of a meal is on its way, as often as it gets the chance.
                let ending = r.meal_ends_in().is_some_and(|n| n > 0) && rng.chance(0.5);
                left = u32::saturating_sub(left, 1);
                let act = if ending {
                    raised += 1;
                    (left, up) = (1 + rng.below(6) as u32, false);
                    vec![Act::Release, Act::Slot(EMPTY), Act::Use(Hand::Off)]
                } else if !up && left == 0 {
                    up = true;
                    vec![Act::Release]
                } else if up && rng.chance(0.06) {
                    up = false;
                    if rng.chance(0.5) {
                        meals += 1;
                        left = 30 + rng.below(20) as u32;
                        vec![Act::Slot(BREAD), Act::Use(Hand::Main)]
                    } else {
                        left = 1 + rng.below(20) as u32;
                        let hand = [Hand::Off, Hand::Main][rng.below(2) as usize];
                        vec![Act::Slot(SHIELD), Act::Use(hand)]
                    }
                } else if rng.chance(0.01) {
                    vec![Act::Slot(rng.below(3) as u8)]
                } else {
                    Vec::new()
                };
                if rng.chance(0.004) {
                    r.teleport();
                }
                if rng.chance(0.004) {
                    r.axe();
                }
                if acts.len() == 50 {
                    acts.pop_front();
                }
                acts.push_back(format!(
                    "{i}: {act:?} lag {} client uses {:?} server {:?}",
                    r.bench.lag,
                    r.bench.using,
                    r.server_uses()
                ));
                r.tick(&act);
                let now = r.counted();
                if now > counted {
                    counted = now;
                    failed.push(format!("seed {seed}, tick {i}"));
                    if failed.len() == 1 {
                        failed.extend(acts.iter().cloned());
                    }
                }
            }
            r.tick(&[Act::Release]);
            r.run(30);
            stuck = r.server_uses().or(r.bench.using.map(|_| usize::MAX));
        });
        if let Some(slot) = stuck {
            failed.push(format!("seed {seed}: still using {slot}"));
        }
        if let Some(line) = lines.first() {
            failed.push(line.clone());
        }
    }
    println!("{raised} shields raised as a meal ended, {meals} meals");
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    assert!(raised >= 10, "{raised} shields as a meal ended");
}

/// A client that runs at full speed behind its raised shield is counted, at any ping, with either
/// hand, raised as a meal ends too, and raised time and again with late answers.
#[test]
#[ignore = "daily"]
fn a_shield_that_slows_nobody_is_counted() {
    if no_resources() {
        return;
    }
    let mut counts = Vec::new();
    for lag in [0, 3, 8] {
        for hand in [Hand::Off, Hand::Main] {
            runner(lag, |r| {
                r.lie = Some(Lie::NoSlow);
                r.tick(&[Act::Slot(SHIELD)]);
                r.tick(&[Act::Use(hand)]);
                r.run(60);
                counts.push((format!("held, {hand:?}, lag {lag}"), r.counted(), 55));
            });
        }
        if lag > 0 {
            runner(lag, |r| {
                r.raise_as_the_meal_ends(1);
                r.lie = Some(Lie::NoSlow);
                r.run(60);
                counts.push((format!("as a meal ends, lag {lag}"), r.counted(), 45));
            });
        }
    }
    // Late answers excuse no more than the ping's own window at each use.
    runner(0, |r| {
        r.lie = Some(Lie::NoSlow);
        r.bench.pong_lag = 1;
        r.tick(&[Act::Slot(SHIELD), Act::Use(Hand::Off)]);
        r.run(5);
        let before = r.counted();
        for _ in 0..6 {
            r.bench.pong_lag = 1;
            r.tick(&[Act::Release]);
            r.tick(&[Act::Use(Hand::Off)]);
            r.bench.pong_lag = 40;
            r.run(58);
        }
        counts.push(("late answers".to_owned(), r.counted() - before, 130));
    });
    // The same with more uses, close together.
    runner(0, |r| {
        r.lie = Some(Lie::NoSlow);
        r.bench.pong_lag = 1000;
        r.tick(&[Act::Slot(SHIELD), Act::Use(Hand::Off)]);
        r.run(5);
        let before = r.counted();
        for _ in 0..40 {
            r.answer(usize::MAX);
            r.tick(&[Act::Release]);
            r.tick(&[Act::Use(Hand::Off)]);
            r.answer(2);
            r.run(11);
        }
        counts.push((
            "late answers, many uses".to_owned(),
            r.counted() - before,
            300,
        ));
    });
    // The same with long uses, far apart.
    runner(0, |r| {
        r.lie = Some(Lie::NoSlow);
        r.bench.pong_lag = 1000;
        r.tick(&[Act::Slot(SHIELD), Act::Use(Hand::Off)]);
        r.run(5);
        let before = r.counted();
        for _ in 0..8 {
            r.answer(usize::MAX);
            r.tick(&[Act::Release]);
            r.run(31);
            r.tick(&[Act::Use(Hand::Off)]);
            r.answer(2);
            r.run(31);
        }
        counts.push((
            "late answers, long uses".to_owned(),
            r.counted() - before,
            80,
        ));
    });
    println!("{counts:?}");
    for (name, counted, least) in counts {
        assert!(counted >= least, "{name}: {counted} counted, not {least}");
    }
}
