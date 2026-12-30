#[test]
#[ignore = "daily"]
fn a_fake_attacks_through_the_players_own_path() {
    with_game(|game| {
        let (player, fake_conn, _) = fake(game, None, 0);
        game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
            g.yaw = -90.0;
        });
        // A fist does 1 (the attack damage attribute's base), scaled by the attack strength
        // of a player that hasn't waited (`getAttackStrengthScale(0.5)`: 0.5 of a 5-tick
        // delay, 0.1, so 0.2 + 0.1² × 0.8 = 0.208), then by a zombie's 2 armour
        // (`CombatRules.getDamageAfterAbsorb`: 1 - (2 - 0.208 / 2) / 25).
        let near = zombie(game, 5000, [2.0, 64.0, 0.5]);
        let full = health(game, 5000);
        assert_eq!(
            game.player_perform_action(player, PlayerAction::Attack { target: near }),
            Ok(ActionOutcome::Consumed)
        );
        let dealt = 0.208f32 * (1.0 - (2.0 - 0.208 / 2.0) / 25.0);
        assert!((full - health(game, 5000) - dealt).abs() < 1e-4);
        // No mob takes the fake as the player to answer.
        let bound = game.lan.as_ref().unwrap().mob_players.get(&5000).copied();
        assert_ne!(bound, Some(fake_conn));
        assert_eq!(bound, None);
        // Ten blocks off is past the attack range; the fake itself isn't a target, nor is
        // an id no entity has.
        let far = zombie(game, 5001, [10.5, 64.0, 0.5]);
        assert_eq!(
            game.player_perform_action(player, PlayerAction::Attack { target: far }),
            Err(ActionRefused::OutOfReach)
        );
        assert_eq!(health(game, 5001), full);
        assert_eq!(
            game.player_perform_action(
                player,
                PlayerAction::Attack {
                    target: player.entity()
                }
            ),
            Err(ActionRefused::InvalidTarget)
        );
        let nobody = mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), 6000);
        assert_eq!(
            game.player_perform_action(player, PlayerAction::Attack { target: nobody }),
            Err(ActionRefused::InvalidTarget)
        );
    });
}

/// A listener on `attack_entity` records the target's health where the hook
/// runs; with `cancel` set it vetoes the blow.
struct AttackWatcher {
    seen: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[mod_api::__subscriptions]
impl mod_api::Hooks for AttackWatcher {
    fn attack_entity(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::AttackEntityEvent<'_>,
    ) -> mod_api::Flow {
        let health = u32::try_from(event.entity)
            .ok()
            .and_then(|id| host.entity(id))
            .and_then(|entity| host.living(entity))
            .and_then(|living| living.health(host))
            .expect("the watcher's target is a live zombie");
        self.seen.lock().unwrap().push(health);
        if self.cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return mod_api::Flow::Cancel;
        }
        mod_api::Flow::Continue
    }
}

/// `attack_entity` runs at `Player.attack`'s start, before the blow and the
/// swing's attack-strength reset (vanilla's `getAttackStrengthScale(0.5)`
/// is read there too, and `onAttack` resets the ticker after it). The hook
/// sees the target untouched, the blow uses the charge that was there when
/// the hook ran, and a veto leaves both the target and the charge alone.
/// The charge itself is read through the damage it deals: the read a mod
/// gets in the hook is `PlayerRef::attack_strength_scale` (part of the same
/// issue, landed separately).
#[test]
#[ignore = "daily"]
fn attack_entity_runs_before_the_blow_resets_the_attack_charge() {
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    };

    let seen = Arc::new(Mutex::new(Vec::new()));
    let cancel = Arc::new(AtomicBool::new(false));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "attack-watcher",
        Box::new(AttackWatcher {
            seen: seen.clone(),
            cancel: cancel.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        // Half a fist's cooldown (delay 5 ticks): the charge is (2 + 0.5) / 5 = 0.5.
        with_game(|game| {
            let (player, fake_conn, _) = fake(game, None, 0);
            // A placed fake participates in actions, not online-player tracking.
            // The packet attack gate must still reach the hook and damage below.
            let host = game.lan.as_ref().unwrap();
            let guest = host.hub.guest(fake_conn).unwrap();
            assert!(guest.is_fake());
            assert!(guest.placed);
            assert_eq!(guest.dimension, host.hub.config.dimension);
            assert!(!guest.participates_online());
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_all(|g| g.yaw = -90.0);
            let near = zombie(game, 5000, [2.0, 64.0, 0.5]);
            let full = health(game, 5000);
            game.as_guest(fake_conn, |g| g.attack_ticks = 2).unwrap();
            assert_eq!(
                game.player_perform_action(player, PlayerAction::Attack { target: near }),
                Ok(ActionOutcome::Consumed)
            );
            assert_eq!(
                *seen.lock().unwrap(),
                vec![full],
                "the hook runs before the blow lands"
            );
            // The hit then uses the charge that was there for the hook: 0.5 scales a fist's
            // 1 to 0.4, and a zombie's 2 armour takes `getDamageAfterAbsorb`'s share.
            let dealt = 0.4f32 * (1.0 - (2.0 - 0.4 / 2.0) / 25.0);
            assert!(
                (full - health(game, 5000) - dealt).abs() < 1e-4,
                "the blow uses the pre-reset charge"
            );
            assert_eq!(
                game.as_guest(fake_conn, |g| g.attack_ticks).unwrap(),
                0,
                "the swing resets the charge after the hit"
            );
        });
        // A veto at the hook leaves the target unhurt and the charge where it was: neither
        // the hit nor the reset has run yet.
        with_game(|game| {
            let (player, fake_conn, _) = fake(game, None, 0);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_all(|g| g.yaw = -90.0);
            let near = zombie(game, 5001, [2.0, 64.0, 0.5]);
            let full = health(game, 5001);
            seen.lock().unwrap().clear();
            cancel.store(true, Ordering::Relaxed);
            game.as_guest(fake_conn, |g| g.attack_ticks = 2).unwrap();
            assert_eq!(
                game.player_perform_action(player, PlayerAction::Attack { target: near }),
                Ok(ActionOutcome::Passed)
            );
            assert_eq!(*seen.lock().unwrap(), vec![full]);
            assert_eq!(health(game, 5001), full, "a veto stops the blow");
            assert_eq!(
                game.as_guest(fake_conn, |g| g.attack_ticks).unwrap(),
                2,
                "and the swing that would reset the charge never starts"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn attack_strength_rejects_non_finite_partial_without_restricting_finite_ticks() {
    with_game(|game| {
        let (player, conn, _) = fake(game, None, 0);
        game.as_guest(conn, |g| g.attack_ticks = 2).unwrap();
        for partial in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(game.player_attack_strength_scale(player, partial), None);
            game.as_guest(conn, |g| {
                assert_eq!(g.attack_strength_scale_at(partial), None);
                assert_eq!(g.player_attack_strength_scale(player, partial), None);
            })
            .unwrap();
        }
        for (partial, expected) in [(-1.0, 0.2), (0.5, 0.5), (2.0, 0.8)] {
            assert_eq!(
                game.player_attack_strength_scale(player, partial),
                Some(expected)
            );
            game.as_guest(conn, |g| {
                assert_eq!(g.attack_strength_scale_at(partial), Some(expected));
                assert_eq!(
                    g.player_attack_strength_scale(player, partial),
                    Some(expected)
                );
            })
            .unwrap();
        }
    });
}

/// A listener on `attack_entity` reads the attacking player's attack
/// strength where the hook runs.
struct ChargeWatcher(std::sync::Arc<std::sync::Mutex<Vec<Option<f32>>>>);

#[mod_api::__subscriptions]
impl mod_api::Hooks for ChargeWatcher {
    fn attack_entity(
        &self,
        host: &mut dyn mod_api::ServerHost,
        _event: &mut mod_api::AttackEntityEvent<'_>,
    ) -> mod_api::Flow {
        let player = host.players().acting_player().expect("an attacking player");
        let scale = player.attack_strength_scale(host, 0.5);
        self.0.lock().unwrap().push(scale);
        mod_api::Flow::Continue
    }
}

/// `PlayerRef::attack_strength_scale` inside `attack_entity` reads the
/// charge the blow uses: `Player.attack` reads `getAttackStrengthScale`
/// itself at its start, and the hook runs before that read and before the
/// swing resets the ticker. After the blow the same read sees 0. A
/// resting player reads its saved ticker and body too.
#[test]
#[ignore = "daily"]
fn attack_strength_scale_reads_the_charge_at_the_hook_and_not_after_the_swing() {
    use std::sync::Mutex;

    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "charge-watcher",
        Box::new(ChargeWatcher(seen.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            let (player, fake_conn, _) = fake(game, None, 0);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update_all(|g| g.yaw = -90.0);
            let near = zombie(game, 5000, [2.0, 64.0, 0.5]);
            let full = health(game, 5000);
            // A fist's cooldown is 5 ticks: a full ticker reads 1.0, and half of one
            // ((2 + 0.5) / 5) reads 0.5.
            game.as_guest(fake_conn, |g| g.attack_ticks = 5).unwrap();
            assert_eq!(
                player.attack_strength_scale(game, 0.5),
                Some(1.0),
                "a full ticker is a fully charged blow"
            );
            game.as_guest(fake_conn, |g| g.attack_ticks = 2).unwrap();
            assert_eq!(
                player.attack_strength_scale(game, 0.5),
                Some(0.5),
                "a resting fake reads its saved ticker and body"
            );
            assert_eq!(
                game.player_perform_action(player, PlayerAction::Attack { target: near }),
                Ok(ActionOutcome::Consumed)
            );
            assert_eq!(*seen.lock().unwrap(), vec![Some(0.5)]);
            // The blow uses the charge the hook read: 0.5 scales a fist's 1 to 0.4, and a
            // zombie's 2 armour takes `getDamageAfterAbsorb`'s share.
            let dealt = 0.4f32 * (1.0 - (2.0 - 0.4 / 2.0) / 25.0);
            assert!((full - health(game, 5000) - dealt).abs() < 1e-4);
            assert_eq!(
                player.attack_strength_scale(game, 0.5),
                Some(0.1),
                "the swing reset the ticker to 0 after the blow: (0 + 0.5) / 5"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_fake_breaks_blocks_at_once_by_the_game_modes_rules() {
    let level_block = |game: &mut Game<'_>, pos| {
        let level = game.level(game.dim.id()).unwrap();
        game.level_block(level, pos)
    };
    // Survival, bare-handed: stone breaks at once, with no digging time.
    with_game(|game| {
        let (player, ..) = fake(game, None, 0);
        let pos = [1, 63, 0];
        assert_eq!(
            game.player_perform_action(player, PlayerAction::BreakBlock { pos }),
            Ok(ActionOutcome::Consumed)
        );
        assert_eq!(
            level_block(game, pos).and_then(mod_api::__private::block_key_id),
            Some("minecraft:air")
        );
        // Air breaks nothing; bedrock, which no digging breaks (destroy time -1), stays;
        // ten blocks off is out of reach.
        assert_eq!(
            game.player_perform_action(player, PlayerAction::BreakBlock { pos }),
            Ok(ActionOutcome::Passed)
        );
        place(game, [-1, 63, 0], "minecraft:bedrock");
        assert_eq!(
            game.player_perform_action(player, PlayerAction::BreakBlock { pos: [-1, 63, 0] }),
            Ok(ActionOutcome::Passed)
        );
        assert_eq!(
            level_block(game, [-1, 63, 0]).and_then(mod_api::__private::block_key_id),
            Some("minecraft:bedrock")
        );
        place(game, [3, 64, 3], "minecraft:stone");
        game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
            g.position = [-6.5, 64.0, -6.5];
        });
        assert_eq!(
            game.player_perform_action(player, PlayerAction::BreakBlock { pos: [3, 64, 3] }),
            Err(ActionRefused::OutOfReach)
        );
    });
    // Creative breaks what survival can't dig.
    with_game(|game| {
        let (player, ..) = fake(game, None, 1);
        place(game, [1, 63, 0], "minecraft:bedrock");
        assert_eq!(
            game.player_perform_action(player, PlayerAction::BreakBlock { pos: [1, 63, 0] }),
            Ok(ActionOutcome::Consumed)
        );
        assert_eq!(
            level_block(game, [1, 63, 0]).and_then(mod_api::__private::block_key_id),
            Some("minecraft:air")
        );
    });
    // Adventure mode can't break a block (blockActionRestricted), and a sword in creative
    // breaks nothing (canDestroyBlock).
    for (mode, item) in [(2, None), (1, Some("minecraft:iron_sword"))] {
        with_game(|game| {
            let (player, ..) = fake(game, item, mode);
            let pos = [1, 63, 0];
            assert_eq!(
                game.player_perform_action(player, PlayerAction::BreakBlock { pos }),
                Ok(ActionOutcome::Passed),
                "game mode {mode}, holding {item:?}"
            );
            assert_eq!(
                level_block(game, pos).and_then(mod_api::__private::block_key_id),
                Some("minecraft:stone")
            );
        });
    }
}

/// `as_guest_at` starts a turn only for the guest it names: another `conn` at that place,
/// a place past the list's end, and a guest already in a turn are refused, not a panic.
#[test]
#[ignore = "daily"]
fn a_turn_at_a_place_is_refused_for_another_guest() {
    use super::super::lan_actions::TurnRefused;
    with_game(|game| {
        let (_, fake_conn, real_conn) = fake(game, None, 0);
        let gi = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .position(|g| g.conn == fake_conn)
            .unwrap();
        assert_eq!(
            game.as_guest_at(gi, real_conn, |_| ()),
            Err(TurnRefused::Gone)
        );
        assert_eq!(
            game.as_guest_at(999, fake_conn, |_| ()),
            Err(TurnRefused::Gone)
        );
        let nested = game.as_guest_at(gi, fake_conn, |g| g.as_guest_at(gi, fake_conn, |_| ()));
        assert_eq!(nested, Ok(Err(TurnRefused::Nested)));
        assert_eq!(game.as_guest_at(gi, fake_conn, |_| 7), Ok(7));
    });
}

#[test]
#[ignore = "daily"]
fn a_fakes_effects_are_stopped_where_they_start() {
    // A chest's menu (Game::open_menu).
    with_game(|game| {
        let (player, ..) = fake(game, None, 0);
        place(game, [1, 64, 0], "minecraft:chest");
        assert_eq!(
            game.player_perform_action(player, on_top([1, 64, 0])),
            Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
        );
    });
    // A bed (Game::try_sleep).
    with_game(|game| {
        let (player, ..) = fake(game, None, 0);
        place(
            game,
            [1, 64, 0],
            "minecraft:red_bed[facing=north,part=foot]",
        );
        place(
            game,
            [1, 64, -1],
            "minecraft:red_bed[facing=north,part=head]",
        );
        assert_eq!(
            game.player_perform_action(player, on_top([1, 64, 0])),
            Ok(ActionOutcome::EffectBlocked(FakeEffect::Sleep))
        );
    });
    // A spectator's chest, the menu that bypasses Game::open_menu (spectator_open_menu).
    with_game(|game| {
        let (player, ..) = fake(game, None, 3);
        place(game, [1, 64, 0], "minecraft:chest");
        assert_eq!(
            game.player_perform_action(player, on_top([1, 64, 0])),
            Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
        );
    });
    // A sign placed opens no editor (open_sign_editor), but the sign is placed.
    with_game(|game| {
        let (player, ..) = fake(game, Some("minecraft:oak_sign"), 0);
        assert_eq!(
            game.player_perform_action(player, on_top([1, 63, 0])),
            Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
        );
        let level = game.level(game.dim.id()).unwrap();
        assert_eq!(
            game.level_block(level, [1, 64, 0])
                .and_then(mod_api::__private::block_key_id),
            Some("minecraft:oak_sign")
        );
    });
    // Boarding (native_may_board, every boarding path's gate): refused for the fake only.
    with_game(|game| {
        let (_, fake_conn, real_conn) = fake(game, None, 0);
        assert_eq!(
            game.as_guest(fake_conn, |g| g.native_may_board(99)),
            Some(false)
        );
        assert_eq!(
            game.as_guest(real_conn, |g| g.native_may_board(99)),
            Some(true)
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_fakes_action_is_refused_before_anything_runs() {
    with_game(|game| {
        let (player, ..) = fake(game, Some("minecraft:water_bucket"), 0);
        // Out of reach: nothing used, the bucket still full.
        let far = PlayerAction::UseOn {
            hand: Hand::Main,
            pos: [40, 63, 0],
            hit: BlockHit::new([40.5, 64.0, 0.5], [0, 1, 0], false),
        };
        assert_eq!(
            game.player_perform_action(player, far),
            Err(ActionRefused::OutOfReach)
        );
        assert_eq!(
            held(game, 2).map(|s| s.item.to_string()).as_deref(),
            Some("minecraft:water_bucket")
        );
        // A real player's handle.
        let real = game.player(1).unwrap();
        assert_eq!(
            game.player_perform_action(real, on_top([1, 63, 0])),
            Err(ActionRefused::NotFake)
        );
        // Inside another action, as a hook running during it would ask.
        let acting = Acting::start(&game.fake_action);
        assert_eq!(
            game.player_perform_action(player, on_top([1, 63, 0])),
            Err(ActionRefused::Busy)
        );
        assert_eq!(
            game.player_set_fake_presence(player, Default::default()),
            Err(ActionRefused::Busy)
        );
        drop(acting);
        assert!(!game.fake_action.acting());
    });
}

/// 1, 64 and 256 fakes each clicking the stone floor with an empty hand every tick, the full
/// admission and use path (vanilla passes). Run with `-- --ignored --nocapture`, in release.
#[test]
#[ignore = "timing"]
fn fakes_acting_each_tick_cost() {
    #[derive(Clone, Copy, Debug)]
    enum Kind {
        UseOn,
        Attack,
        BreakBlock,
    }
    for kind in [Kind::UseOn, Kind::Attack, Kind::BreakBlock] {
        for count in [1u128, 64, 256] {
            with_game(|game| {
                let (first, ..) = fake(game, None, 0);
                let level = game.level(game.dim.id()).unwrap();
                let mut players = vec![first];
                for i in 1..count {
                    players.push(
                        game.fake_player(level, 100 + i, &format!("fake{i}"))
                            .unwrap(),
                    );
                }
                game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
                    g.position = [0.5, 64.0, 0.5];
                    g.yaw = -90.0;
                });
                let target = zombie(game, 5000, [2.0, 64.0, 0.5]);
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                let (action, expected) = match kind {
                    Kind::UseOn => (on_top([1, 63, 0]), ActionOutcome::Passed),
                    Kind::Attack => (PlayerAction::Attack { target }, ActionOutcome::Consumed),
                    Kind::BreakBlock => (
                        PlayerAction::BreakBlock { pos: [1, 63, 0] },
                        ActionOutcome::Consumed,
                    ),
                };
                let ticks = 200;
                let start = std::time::Instant::now();
                for _ in 0..ticks {
                    // The zombie never dies, and each break has a stone to break.
                    game.mobs[0].health = 20.0;
                    for &player in &players {
                        if let Kind::BreakBlock = kind {
                            game.world.set(1, 63, 0, stone).unwrap();
                        }
                        let outcome = game.player_perform_action(player, action);
                        assert_eq!(outcome, Ok(expected));
                    }
                }
                let elapsed = start.elapsed();
                let per_tick = elapsed / ticks;
                let per_action = elapsed / (ticks * players.len() as u32);
                eprintln!(
                    "fake_action kind={kind:?} players={count} ns_per_action={}",
                    per_action.as_nanos()
                );
                println!("{kind:?}, {count} fakes: {per_tick:?} a tick, {per_action:?} an action");
            });
        }
    }
}

#[test]
fn the_acting_mark_clears_on_a_panic_and_each_action_starts_unblocked() {
    let action = Arc::new(super::FakeAction::default());
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _acting = Acting::start(&action);
        panic!("a mod's hook panics");
    }));
    assert!(unwound.is_err());
    assert!(!action.acting());
    {
        let acting = Acting::start(&action);
        action.block(FakeEffect::Sleep);
        action.block(FakeEffect::Menu);
        // The first effect stopped is the answer.
        assert_eq!(acting.blocked(), Some(FakeEffect::Sleep));
    }
    assert_eq!(Acting::start(&action).blocked(), None);
}

#[test]
#[ignore = "daily"]
fn a_fakes_action_leaves_the_per_action_state_as_it_was() {
    with_game(|game| {
        let (player, ..) = fake(game, Some("minecraft:oak_log"), 0);
        let before = super::super::Hit {
            pos: [7, 7, 7],
            face: [1, 0, 0],
            point: [7.0, 7.5, 7.5],
            inside: true,
        };
        game.forced_hit = Some(before);
        assert_eq!(
            game.player_perform_action(player, on_top([1, 63, 0])),
            Ok(ActionOutcome::Consumed)
        );
        let after = game.forced_hit.expect("the forced hit is put back");
        assert_eq!(
            (after.pos, after.face, after.point, after.inside),
            (before.pos, before.face, before.point, before.inside)
        );
        assert!(game.guest_use.is_none());
    });
}

#[test]
#[ignore = "daily"]
fn a_real_player_is_unaffected_at_every_effect_site() {
    with_game(|game| {
        let (_, _, real_conn) = fake(game, None, 0);
        for effect in [
            FakeEffect::Menu,
            FakeEffect::Sleep,
            FakeEffect::Ride,
            FakeEffect::ChangeDimension,
        ] {
            assert_eq!(
                game.as_guest(real_conn, |g| g.fake_blocks(effect)),
                Some(false)
            );
        }
        // A real guest's click on a chest is the vanilla click, nothing stopped.
        place(game, [1, 64, 0], "minecraft:chest");
        let gi = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .position(|g| g.conn == real_conn)
            .unwrap();
        let hit = super::super::Hit {
            pos: [1, 64, 0],
            face: [0, 1, 0],
            point: [1.5, 65.0, 0.5],
            inside: false,
        };
        assert_eq!(
            game.guest_use_item_on(real_conn, gi, hit, Hand::Main),
            Ok(true)
        );
        assert_eq!(
            game.as_guest(real_conn, |g| g.native_may_board(99)),
            Some(true)
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_mods_interaction_range_lets_a_player_act_on_a_far_block() {
    use horizon_core::position::BlockPos;

    struct RemoteReach;

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for RemoteReach {
        fn block_interaction_range(
            &self,
            _: &dyn mod_api::LoopContext,
            event: &mut mod_api::BlockInteractionRangeEvent,
        ) {
            if event.pos == BlockPos::new(10, 63, 0) {
                event.within = true;
            } else if event.pos == BlockPos::new(2, 63, 0) {
                event.within = false;
            }
        }
    }

    crate::entry::install_client_hooks();
    with_game(|game| {
        let (player, fake_conn, _) = fake(game, Some("minecraft:oak_log"), 0);
        let far = [10, 63, 0];
        let beside = [10, 63, 1];
        let near = [2, 63, 0];
        place(game, far, "minecraft:stone");
        place(game, beside, "minecraft:stone");
        place(game, near, "minecraft:stone");

        // Without a mod, the far block is out of reach for both actions and menus.
        assert_eq!(
            game.player_perform_action(player, on_top(far)),
            Err(ActionRefused::OutOfReach)
        );
        {
            let host = game.lan.as_ref().unwrap();
            let guest = host.hub.guest(fake_conn).unwrap();
            assert!(!guest.within_interaction_range(&host.hub.loop_context, far, 4.0));
            assert!(guest.within_interaction_range(&host.hub.loop_context, near, 4.0));
        }

        // With a mod extending reach to `far` and refusing `near`:
        let mods = vec![mod_api::ModEntry::new(
            "remote_reach",
            Box::new(RemoteReach),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            {
                let host = game.lan.as_ref().unwrap();
                let guest = host.hub.guest(fake_conn).unwrap();
                assert!(guest.within_interaction_range(&host.hub.loop_context, far, 4.0));
                assert!(!guest.within_interaction_range(&host.hub.loop_context, beside, 4.0));
                assert!(!guest.within_interaction_range(&host.hub.loop_context, near, 4.0));
            }
            assert_eq!(
                game.player_perform_action(player, on_top(far)),
                Ok(ActionOutcome::Consumed),
                "mod allows using the far block"
            );
            let level = game.level(game.dim.id()).unwrap();
            assert_eq!(
                game.level_block(level, [10, 64, 0])
                    .and_then(mod_api::__private::block_key_id),
                Some("minecraft:oak_log")
            );
            assert_eq!(
                game.player_perform_action(player, on_top(near)),
                Err(ActionRefused::OutOfReach),
                "mod refuses using the near block"
            );
            assert_eq!(
                game.player_perform_action(player, PlayerAction::BreakBlock { pos: near }),
                Err(ActionRefused::OutOfReach),
                "mod refuses breaking the near block"
            );
            assert_eq!(
                game.player_perform_action(player, PlayerAction::BreakBlock { pos: far }),
                Ok(ActionOutcome::Consumed),
                "mod allows breaking the far block"
            );
            assert_eq!(
                game.level_block(level, far)
                    .and_then(mod_api::__private::block_key_id),
                Some("minecraft:air")
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn fake_player_creation_continues_past_i32_max() {
    with_game(|game| {
        super::super::bossbars::audience_tests::add_real_and_fake(game);
        let level = game.level(game.dim.id()).unwrap();
        game.next_entity = i32::MAX as u32;

        let expected_id = (i32::MAX as u32) + 1;
        let player = game
            .fake_player(level, 3, "past_signed")
            .expect("fake player creation must succeed past i32::MAX");
        assert_eq!(player.entity().id(), expected_id);
        assert_eq!(game.next_entity, expected_id);

        let guest = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .find(|g| g.uuid == 3)
            .expect("fake guest must be stored");
        assert_eq!(guest.entity_id, expected_id as i32);
        assert_eq!(game.fake_player(level, 3, "past_signed"), Some(player));
        assert!(game.player_remove_fake(player));

        game.next_entity = u32::MAX;
        assert_eq!(game.fake_player(level, 4, "overflow"), None);
    });
}
