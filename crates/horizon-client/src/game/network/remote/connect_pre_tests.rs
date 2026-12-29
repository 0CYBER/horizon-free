//! Exercise the real join paths before an external connector can start.
use super::{Event, Received};
use crate::game::{event_loop::NoEventLoop, native_entity_refs::tests::with_client_game};
use horizon_client::{multiplayer::Screen, title::Mode};
use horizon_protocol::{connection::Pipe, servers::ServerEntry};
use mod_api::{ClientConnectPreEvent, ClientHost, Flow, Hooks, ModEntry};
use std::sync::{Arc, Mutex};
use std::time::Instant;

type Attempts = Vec<(String, Option<String>)>;

struct Guard(Arc<Mutex<Attempts>>);
#[mod_api::__subscriptions]
impl Hooks for Guard {
    fn client_connect_pre(
        &self,
        _: &dyn ClientHost,
        event: &mut ClientConnectPreEvent<'_>,
    ) -> Flow {
        self.0
            .lock()
            .unwrap()
            .push((event.address.to_owned(), event.name.map(str::to_owned)));
        if event.address == "127.0.0.1:65536" {
            // Allow an invalid address. It will fail before login without making a network request.
            Flow::Continue
        } else {
            Flow::Cancel
        }
    }
}

// Rebinding the borrowed fields must neither redirect a join nor fool the next listener.
struct Rebind;
#[mod_api::__subscriptions]
impl Hooks for Rebind {
    fn client_connect_pre(
        &self,
        _: &dyn ClientHost,
        event: &mut ClientConnectPreEvent<'_>,
    ) -> Flow {
        event.address = "127.0.0.1:25578";
        event.name = Some("Other server");
        Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn a_veto_keeps_the_join_page_and_a_retry_uses_the_real_destination() {
    let attempts = Arc::new(Mutex::new(Attempts::default()));
    let mods = vec![
        ModEntry::new("rebind", Box::new(Rebind)),
        ModEntry::new("guard", Box::new(Guard(attempts.clone()))),
    ];
    mod_platform::testing::with_mods(mods.into(), || {
        with_client_game(|game| {
            let saves = game.save.root.join("saves");
            let mut title = game.new_title(saves.clone());
            let mut list = Screen::list(&saves);
            let Screen::List {
                servers, selected, ..
            } = &mut list
            else {
                unreachable!()
            };
            servers.push(ServerEntry::new("Local café", "127.0.0.1:25570"));
            *selected = Some(0);
            title.mode = Mode::Multiplayer(list);
            let join = title.confirm_key();
            game.title = Some(title);
            game.title_action(&NoEventLoop, join).unwrap();
            assert!(game.remote.is_none() && game.last_server.address().is_none());
            let title = game.title.as_mut().unwrap();
            assert!(matches!(
                title.mode,
                Mode::Multiplayer(Screen::List {
                    selected: Some(0),
                    ..
                })
            ));

            title.mode = Mode::Multiplayer(Screen::Direct {
                address: "[::1]:25571".into(),
            });
            let direct = title.confirm_key();
            game.title_action(&NoEventLoop, direct).unwrap();
            assert!(game.remote.is_none() && game.last_server.address().is_none());
            assert!(matches!(&game.title.as_ref().unwrap().mode,
                Mode::Multiplayer(Screen::Direct { address }) if address == "[::1]:25571"));

            game.title = None;
            game.connect_quick_play("127.0.0.1:25572", "PrivatePlayer")
                .unwrap();
            assert!(game.remote.is_none() && game.last_server.address().is_none());
            assert!(matches!(game.title.as_ref().unwrap().mode, Mode::Main));

            game.connect_server_with_options(
                "friend:private-invite",
                "PrivatePlayer",
                None,
                false,
                false,
                Some("private-invite"),
            )
            .unwrap();
            assert!(game.remote.is_none());
            game.connect_server("127.0.0.1:65536", "PrivatePlayer")
                .unwrap();
            assert_eq!(game.last_server.address(), Some("127.0.0.1:65536"));
            assert_eq!(
                game.remote.as_ref().unwrap().session.address,
                "127.0.0.1:65536"
            );
            assert_eq!(
                *attempts.lock().unwrap(),
                [
                    ("127.0.0.1:25570".into(), Some("Local café".into())),
                    ("[::1]:25571".into(), None),
                    ("127.0.0.1:25572".into(), None),
                    ("Friend's world".into(), None),
                    ("127.0.0.1:65536".into(), None),
                ]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn local_play_skips_the_hook_and_a_vetoed_transfer_finishes_disconnecting() {
    let attempts = Arc::new(Mutex::new(Attempts::default()));
    let mods = vec![ModEntry::new("guard", Box::new(Guard(attempts.clone())))];
    mod_platform::testing::with_mods(mods.into(), || {
        with_client_game(|game| {
            let (client, _server) = Pipe::pair();
            game.connect_local(client, "Player").unwrap();
            assert!(attempts.lock().unwrap().is_empty());
            // Use an in-memory peer for an external server's transfer and disconnect packets.
            let remote = game.remote.as_mut().unwrap();
            remote.session.address = "127.0.0.1:25575".into();
            for event in [
                Event::Transfer {
                    host: "127.0.0.1".into(),
                    port: 25576,
                },
                Event::Disconnected {
                    reason: "transfer".into(),
                    key: None,
                    component: None,
                    from_server: true,
                    exception: None,
                },
            ] {
                remote
                    .backlog
                    .push_back((Received::Event(event, None), Instant::now()));
            }
            game.poll_remote().unwrap();
            assert_eq!(
                *attempts.lock().unwrap(),
                [("127.0.0.1:25576".into(), None)]
            );
            assert!(game.remote.is_none() && game.last_server.address().is_none());
            assert!(matches!(
                game.title.as_ref().unwrap().mode,
                Mode::Multiplayer(Screen::List { .. })
            ));
        });
    });
}
