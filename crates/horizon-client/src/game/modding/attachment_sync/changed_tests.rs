//! Read through both public views during the hook. A stale query index, an
//! early callback or a notification delivered to a second mod fails the test.
use super::{Game, Holder, Message, attachment_sync, transport_tests::VALUE};
use crate::game::native_entity_refs::tests::{with_client_game, with_game};
use horizon_core::nbt::Tag;
use horizon_mod_runtime::attachments::AttachmentSync;
use mod_api::{
    AttachmentChangedEvent, AttachmentError, AttachmentQueries, AttachmentType,
    EntityJoinLevelEvent, Flow, Hooks, Host, HostSide, ModEntry, ServerHost,
};
use std::sync::{Arc, Mutex};

type Observed = Arc<Mutex<Vec<(&'static str, Option<i32>)>>>;

struct Watch(Observed);
#[mod_api::__subscriptions]
impl Hooks for Watch {
    fn attachment_changed(&self, host: HostSide<'_>, event: &mut AttachmentChangedEvent<'_>) {
        assert_eq!(event.mod_id, "sync_route");
        assert_eq!(event.holder, Holder::Level);
        assert_eq!((event.namespace, event.name), ("sync_route", "value"));
        let (side, host): (_, &mut dyn Host) = match host {
            HostSide::Client(host) => ("client", host),
            HostSide::Server(host) => ("server", host),
        };
        let queried = host.query(&VALUE).unwrap();
        let value = VALUE.get_existing(host, event.holder).unwrap();
        assert_eq!(
            queried
                .iter()
                .map(|row| *row.unwrap().value)
                .collect::<Vec<_>>(),
            value.into_iter().collect::<Vec<_>>()
        );
        self.0.lock().unwrap().push((side, value));
        if side == "server" && value == Some(41) {
            VALUE.set(host, event.holder, 42).unwrap();
        }
    }
}

struct Other;
#[mod_api::__subscriptions]
impl Hooks for Other {
    fn attachment_changed(&self, _: HostSide<'_>, _: &mut AttachmentChangedEvent<'_>) {
        panic!("received another mod's attachment");
    }
}

fn observe(test: impl FnOnce(Observed)) {
    let seen = Observed::default();
    let mods = vec![
        ModEntry::new("other", Box::new(Other)),
        ModEntry::new("sync_route", Box::new(Watch(seen.clone()))),
    ];
    mod_platform::testing::with_mods(mods.into(), || test(seen));
}

#[test]
#[ignore = "daily"]
fn server_reports_committed_values_without_feedback() {
    observe(|seen| {
        with_game(|game| {
            game.native_level_opened(game.dim);
            let level = Holder::Level;
            let seal = game.transaction_open();
            VALUE.set(game, level, 31).unwrap();
            game.transaction_close(&seal, false);
            assert_eq!(VALUE.get_existing(game, level), Ok(None));
            assert_eq!(
                VALUE.set(game, Holder::Entity(0), 5),
                Err(AttachmentError::MissingHolder)
            );
            assert_eq!(VALUE.remove(game, level), Ok(None));
            game.flush_attachment_sync();
            assert!(seen.lock().unwrap().is_empty());

            assert_eq!(VALUE.get(game, level), Ok(0));
            game.flush_attachment_sync();
            let seal = game.transaction_open();
            VALUE.set(game, level, 40).unwrap();
            VALUE.set(game, level, 41).unwrap();
            game.transaction_close(&seal, true);
            game.flush_attachment_sync();
            assert_eq!(VALUE.get_existing(game, level), Ok(Some(42)));
            VALUE.sync_data(game, level).unwrap();
            let mismatched = AttachmentType {
                namespace: "sync_route",
                name: "value",
                default: || false,
                codec: None,
                copy_on_death: false,
                sync: false,
            };
            assert_eq!(
                mismatched.set(game, level, true),
                Err(AttachmentError::TypeMismatch)
            );
            game.flush_attachment_sync();
            assert_eq!(VALUE.remove(game, level), Ok(Some(42)));
            game.flush_attachment_sync();
            assert_eq!(
                *seen.lock().unwrap(),
                [("server", Some(0)), ("server", Some(41)), ("server", None)]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn nested_join_writes_sync_without_feeding_back() {
    fn summon_marker(host: &mut dyn ServerHost) {
        host.summon(
            "minecraft:overworld",
            "minecraft:marker",
            [1.5, 65.0, 1.5],
            Default::default(),
        )
        .unwrap();
    }

    struct React(Arc<Mutex<Vec<i32>>>);
    #[mod_api::__subscriptions]
    impl Hooks for React {
        fn attachment_changed(&self, host: HostSide<'_>, event: &mut AttachmentChangedEvent<'_>) {
            let HostSide::Server(host) = host else {
                unreachable!()
            };
            let n = VALUE.get_existing(host, event.holder).unwrap().unwrap();
            self.0.lock().unwrap().push(n);
            match n {
                10 => summon_marker(host),
                12 => panic!("listener failed"),
                _ => {}
            }
        }

        fn entity_join_level(
            &self,
            host: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            if event.kind == "minecraft:marker" {
                let n = VALUE.get_existing(host, Holder::Level).unwrap().unwrap();
                VALUE.set(host, Holder::Level, n + 1).unwrap();
            }
            Flow::Continue
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new("sync_route", Box::new(React(seen.clone())))];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            game.native_level_opened(game.dim);
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            VALUE.set(game, Holder::Level, 10).unwrap();
            game.flush_attachment_sync();
            assert_eq!(VALUE.get_existing(game, Holder::Level), Ok(Some(11)));
            assert_eq!(
                game.world.attachments.take_sync_changes(),
                [AttachmentSync {
                    namespace: "sync_route".into(),
                    name: "value".into(),
                    value: Some([("n".into(), Tag::Int(11))].into()),
                }]
            );
            game.flush_attachment_sync();
            assert_eq!(*seen.lock().unwrap(), [10]);

            // The very same join outside a reaction notifies, even after a listener unwinds.
            summon_marker(game);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                game.flush_attachment_sync();
            }));
            assert!(result.is_err());
            summon_marker(game);
            game.flush_attachment_sync();
            assert_eq!(*seen.lock().unwrap(), [10, 12, 13]);
        });
    });
}

fn sync(game: &mut Game<'_>, replace: bool, value: Option<Option<i32>>) {
    let changes = value
        .into_iter()
        .map(|value| AttachmentSync {
            namespace: "sync_route".into(),
            name: "value".into(),
            value: value.map(|n| [("n".into(), Tag::Int(n))].into()),
        })
        .collect();
    let bytes = attachment_sync::encode(&Message {
        holder: Holder::Level,
        replace,
        changes,
    })
    .unwrap();
    game.remote_attachment_sync(&bytes);
}

#[test]
#[ignore = "daily"]
fn client_reports_applied_changes_and_snapshot_removals() {
    observe(|seen| {
        with_client_game(|game| {
            let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(pipe, "ChangeMirror").unwrap();
            let spawn = horizon_protocol::packets::play::SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                game_type: 1,
                previous_game_type: None,
                flat: true,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            };
            game.enter_remote_dimension(
                &spawn,
                false,
                horizon_client::level_loading::Reason::Other,
            );
            game.remote.as_mut().unwrap().logged_in = true;
            VALUE.set(game, Holder::Level, 7).unwrap();
            game.remote_attachment_sync(&[5, 0, 0]);
            assert!(seen.lock().unwrap().is_empty());
            sync(game, true, Some(Some(19)));
            sync(game, false, Some(Some(23)));
            sync(game, false, Some(None));
            sync(game, false, Some(None));
            sync(game, true, Some(Some(29)));
            sync(game, true, None);
            assert_eq!(
                *seen.lock().unwrap(),
                [
                    ("client", Some(19)),
                    ("client", Some(23)),
                    ("client", None),
                    ("client", Some(29)),
                    ("client", None),
                ]
            );
        });
    });
}
