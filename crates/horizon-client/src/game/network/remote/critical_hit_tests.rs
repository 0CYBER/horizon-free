//! The attacking client's prediction and the server's own `Player.attack`.
use super::*;
use horizon_client::{entities::ArmorStand, mobs::Mob};
use horizon_protocol::connection::{ConnReader, ConnWriter};
use horizon_protocol::packets::play::Serverbound as S;
use mod_api::LogicalSide::{Client, Server};

#[derive(Debug, PartialEq)]
enum Notice {
    Legacy,
    Critical(LogicalSide, bool, bool, f32),
    Sweep(LogicalSide, bool),
    Canceled,
}
use Notice::*;

type Log = Arc<Mutex<Vec<Notice>>>;

struct LegacyOnly(Log);

#[mod_api::__subscriptions]
impl Hooks for LegacyOnly {
    fn critical_hit(&self, _: &mut dyn ServerHost, event: &mut mod_api::CriticalHitEvent<'_>) {
        self.0.lock().unwrap().push(Legacy);
        event.critical = true;
        event.damage_multiplier = 2.0;
    }
}

struct Decide {
    log: Log,
    server_critical: bool,
}

fn decider(log: &Log, server_critical: bool) -> mod_api::ModEntry {
    mod_api::ModEntry::new(
        "decide",
        Box::new(Decide {
            log: log.clone(),
            server_critical,
        }),
    )
}

#[mod_api::__subscriptions]
impl Hooks for Decide {
    fn critical_hit(&self, _: &mut dyn ServerHost, _: &mut mod_api::CriticalHitEvent<'_>) {
        // The assertions on the complete event order catch any double delivery.
        self.log.lock().unwrap().push(Legacy);
    }

    fn critical_hit_v2(&self, host: HostSide<'_>, event: &mut mod_api::CriticalHitV2Event<'_>) {
        self.log.lock().unwrap().push(Critical(
            side(&host),
            event.vanilla_critical,
            event.critical,
            event.damage_multiplier,
        ));
        match host {
            HostSide::Client(_) => {
                event.critical = !event.vanilla_critical;
                event.damage_multiplier = 99.0;
            }
            HostSide::Server(_) => {
                event.critical = self.server_critical;
                event.damage_multiplier = 3.0;
            }
        }
    }

    fn sweep_attack(&self, host: HostSide<'_>, event: &mut mod_api::SweepAttackEvent<'_>) -> Flow {
        self.log
            .lock()
            .unwrap()
            .push(Sweep(side(&host), event.vanilla_sweep));
        Flow::Continue
    }
}

fn cow(game: &mut Game<'_>) {
    let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    game.mobs
        .push(Mob::new(42, kind, Vec3::new(0.5, 64.0, 5.5), 0.0));
}

fn charge_sword(game: &mut Game<'_>) {
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_sword", 1));
    game.hand_strength.ticker = 20;
    let p = game.player.as_mut().unwrap();
    p.ground.on_ground = true;
    p.speed = 0.1;
}

fn connect_attacker(game: &mut Game<'_>, external: bool) -> (ConnReader, ConnWriter) {
    // Complete configuration before attacking. A connection alone cannot send play packets.
    let peer = crate::game::remote::tests::connect_menu_test(game);
    if external {
        game.remote.as_mut().unwrap().external_server = true;
    }
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 3.5)).unwrap());
    game.set_mode_id(0);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    peer
}

/// Feed the actual packet from the window's connection to a fresh server Game.
/// The client sees a sword; the server has a bare hand (1 damage) and its own charge.
fn strike(external: bool, server_critical: bool, expected_health: f32) -> Vec<Notice> {
    let log = Log::default();
    let mods = vec![
        mod_api::ModEntry::new("legacy", Box::new(LegacyOnly(log.clone()))),
        decider(&log, server_critical),
    ];
    mod_platform::testing::with_mods(mods.into(), || {
        let mut attack = None;
        with_game(|game| {
            let (mut reader, _writer) = connect_attacker(game, external);
            cow(game);
            charge_sword(game);
            assert!(game.remote_attack_entity(42, 2.0));
            assert_eq!(
                game.mobs[0].health, 10.0,
                "prediction must not hurt the cow"
            );
            assert_eq!(game.hand_strength.ticker, 0);
            loop {
                let (id, body) = reader.recv().unwrap();
                let packet = S::decode(id, &body).unwrap();
                if let S::Attack(hit) = &packet {
                    assert_eq!(hit.id, 42);
                    attack = Some(packet);
                    break;
                }
            }
        });
        with_game(|game| {
            if external {
                game.options.execution_role = ExecutionRole::DedicatedServer;
            }
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let _guest = setup_interaction_guest(game);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |guest| guest.loaded = true)
                .unwrap();
            game.as_guest(12, |g| {
                g.inventory[g.selected] = None;
                g.attack_ticks = 20;
                g.player.as_mut().unwrap().ground.on_ground = true;
            })
            .unwrap();
            cow(game);
            game.lan_guest_packet(12, attack.unwrap());
            assert_eq!(game.mobs[0].health, expected_health);
        });
    });
    std::mem::take(&mut *log.lock().unwrap())
}

#[test]
#[ignore = "daily"]
fn external_forced_critical_prevents_prediction_but_server_denial_keeps_base_damage() {
    assert_eq!(
        strike(true, false, 9.0),
        [
            Critical(Client, false, false, 1.0),
            Sweep(Client, false),
            Legacy,
            Critical(Server, false, true, 2.0),
            Sweep(Server, false),
        ]
    );
}

#[test]
#[ignore = "daily"]
fn integrated_hit_decides_once_per_mod_and_only_server_multiplier_scales_damage() {
    assert_eq!(
        strike(false, true, 7.0),
        [
            Sweep(Client, true),
            Legacy,
            Critical(Server, false, true, 2.0),
            Sweep(Server, false),
        ]
    );
}

#[test]
#[ignore = "daily"]
fn attacking_client_hears_criticals_without_a_sweep_listener() {
    struct OnlyCritical(Log);

    #[mod_api::__subscriptions]
    impl Hooks for OnlyCritical {
        fn critical_hit_v2(&self, host: HostSide<'_>, event: &mut mod_api::CriticalHitV2Event<'_>) {
            self.0.lock().unwrap().push(Critical(
                side(&host),
                event.vanilla_critical,
                event.critical,
                event.damage_multiplier,
            ));
        }
    }

    let log = Log::default();
    let mods = vec![mod_api::ModEntry::new(
        "only",
        Box::new(OnlyCritical(log.clone())),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            let _peer = connect_attacker(game, true);
            cow(game);
            charge_sword(game);
            assert!(game.remote_attack_entity(42, 2.0));
            assert_eq!(*log.lock().unwrap(), [Critical(Client, false, false, 1.0)]);
        });
    });
}

struct Veto(Log);

#[mod_api::__subscriptions]
impl Hooks for Veto {
    fn client_attack_target(
        &self,
        _: &mut dyn mod_api::ClientHost,
        _: &mut mod_api::ClientAttackTargetEvent<'_>,
    ) -> Flow {
        self.0.lock().unwrap().push(Canceled);
        Flow::Cancel
    }

    fn client_packet_send(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut mod_api::ClientPacketSendEvent<'_>,
    ) -> Flow {
        if event.packet.id.path() == "attack" {
            self.0.lock().unwrap().push(Canceled);
            return Flow::Cancel;
        }
        Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn canceled_attack_target_and_dropped_attack_packet_do_not_predict_criticals() {
    let log = Log::default();
    let mods = vec![
        mod_api::ModEntry::new("veto", Box::new(Veto(log.clone()))),
        decider(&log, false),
    ];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            let _peer = connect_attacker(game, true);
            cow(game);
            charge_sword(game);
            game.hand_input.clicks.miss_time = 0;
            game.remote_start_attack();
            assert_eq!(*log.lock().unwrap(), [Canceled]);
            // Dropping a packet still leaves ordinary local prediction intact.
            assert!(game.remote_attack_entity(42, 2.0));
            assert_eq!(
                *log.lock().unwrap(),
                [Canceled, Canceled, Sweep(Client, true)]
            );
        });
    });
}

/// The game can still be ticking an old level when the connection has already
/// acknowledged StartConfiguration. There is no attack for a mod to predict.
#[test]
#[ignore = "daily"]
fn reconfiguring_and_disconnected_sessions_do_not_predict_criticals() {
    use horizon_protocol::packets::{Empty, configuration as cfg, play};

    let log = Log::default();
    let mods = vec![decider(&log, false)];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            let (mut reader, mut writer) = connect_attacker(game, true);
            cow(game);
            let attack = |game: &mut Game<'_>| {
                charge_sword(game);
                assert!(game.remote_attack_entity(42, 2.0));
                assert_eq!(game.hand_strength.ticker, 0);
                std::mem::take(&mut *log.lock().unwrap())
            };

            writer
                .send(&play::Clientbound::StartConfiguration(Empty).encode())
                .unwrap();
            let (id, body) = reader.recv().unwrap();
            assert_eq!(
                S::decode(id, &body).unwrap(),
                S::ConfigurationAcknowledged(Empty)
            );
            assert_eq!(attack(game), [Sweep(Client, true)]);

            writer
                .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
                .unwrap();
            let (id, body) = reader.recv().unwrap();
            assert_eq!(
                cfg::Serverbound::decode(id, &body).unwrap(),
                cfg::Serverbound::FinishConfiguration(Empty)
            );
            // Play has resumed on the wire, but the game still has the old level.
            assert_eq!(attack(game), [Sweep(Client, true)]);

            // The game acknowledges the first reconfiguration, then loses the writer.
            game.remote
                .as_ref()
                .unwrap()
                .session
                .set_client_play_epoch(1);
            assert_eq!(
                attack(game),
                [Critical(Client, false, false, 1.0), Sweep(Client, false)]
            );
            game.remote.as_mut().unwrap().session.disconnect();
            assert_eq!(attack(game), [Sweep(Client, true)]);
        });
    });
}

struct Deny;

#[mod_api::__subscriptions]
impl Hooks for Deny {
    fn critical_hit_v2(&self, _: HostSide<'_>, event: &mut mod_api::CriticalHitV2Event<'_>) {
        // Observe the previous listener's denial on a falling hit; undo its
        // forced critical on a grounded hit, restoring the sword sweep.
        assert_eq!(event.target_kind, "minecraft:armor_stand");
        assert_eq!(event.critical, !event.vanilla_critical);
        event.critical = false;
    }
}

#[test]
#[ignore = "daily"]
fn remote_denial_precedes_sweep_and_requires_a_damaging_living_hit() {
    let log = Log::default();
    let mods = vec![
        decider(&log, false),
        mod_api::ModEntry::new("deny", Box::new(Deny)),
    ];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            let _peer = connect_attacker(game, true);
            game.armor_stands
                .push(ArmorStand::new(43, Vec3::new(0.5, 64.0, 5.5), 0.0));
            charge_sword(game);
            assert!(game.remote_attack_entity(43, 2.0));
            charge_sword(game);
            let p = game.player.as_mut().unwrap();
            p.ground.on_ground = false;
            p.fall_distance = 1.0;
            assert!(game.remote_attack_entity(43, 2.0));
            assert_eq!(
                *log.lock().unwrap(),
                [
                    Critical(Client, false, false, 1.0),
                    Sweep(Client, true),
                    Critical(Client, true, true, 1.5),
                    Sweep(Client, false),
                ]
            );
            log.lock().unwrap().clear();
            game.add_primed_tnt(
                horizon_core::position::BlockPos::new(0, 65, 5),
                0.0,
                80,
                None,
                None,
            );
            charge_sword(game);
            assert!(game.remote_attack_entity(game.tnts[0].id as i32, 2.0));
            assert_eq!(*log.lock().unwrap(), [Sweep(Client, true)]);
            log.lock().unwrap().clear();
            cow(game);
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:iron_spear", 1));
            assert!(!game.remote_attack_entity(42, 100.0));
            assert!(!game.remote_attack_entity(43, 100.0));
            charge_sword(game);
            // A client cannot add a server-only Sharpness bonus to admit a zero-damage hit.
            game.inventory[game.selected]
                .as_mut()
                .unwrap()
                .enchant("minecraft:sharpness", 1);
            let attrs = &mut game.player.as_mut().unwrap().attributes;
            let key = attrs.key("minecraft:attack_damage").unwrap();
            let handle = attrs.get_instance(Some(key)).unwrap().unwrap();
            attrs
                .edit(&handle, |v, observer| v.set_base_value(0.0, observer))
                .unwrap();
            assert!(game.remote_attack_entity(42, 2.0));
            assert!(log.lock().unwrap().is_empty());
        });
    });
}
