//! The host calls that change what one viewer sees: camera, profile name, score text and block
//! entity of one player, and an entity shown as another type, against real LAN guests.
use super::native_guest_turn_tests::with_guests;
use horizon_client::lan::{Out, PlayerSender};
use horizon_client::text::Text;
use horizon_protocol::packets::play::{self, Clientbound as C};
use mod_api::{EntityDisguiseRefusal as Disguise, ViewerPresentationRefusal as View};
use std::sync::{Arc, atomic::AtomicUsize, mpsc::Receiver};

/// Guest 13's packets from here on.
fn listen(game: &mut super::Game<'_>) -> Receiver<Out> {
    let (tx, rx) = std::sync::mpsc::channel();
    game.lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(13, |g| {
            g.sender = PlayerSender::new(tx, Arc::new(AtomicUsize::new(0)));
        })
        .unwrap();
    rx
}

/// Everything the guest was sent since the last call.
fn sent(rx: &Receiver<Out>) -> Vec<C> {
    rx.try_iter()
        .filter_map(|out| match out {
            Out::Packet(body) => {
                let mut r = horizon_protocol::buf::Reader::new(&body);
                let id = r.varint().ok()?;
                C::decode(id, &body[r.position()..]).ok()
            }
            _ => None,
        })
        .collect()
}

/// The camera goes to the client alone, at the entity or back at the player; each refusal has
/// its own name and sends nothing.
#[test]
#[ignore = "daily"]
fn the_camera_is_pointed_at_an_entity_and_back() {
    with_guests(|game| {
        let (a, b) = (game.player(12).unwrap(), game.player(13).unwrap());
        let rx = listen(game);
        assert_eq!(game.player_set_camera_entity(b, Some(a.entity())), Ok(()));
        assert_eq!(game.player_set_camera_entity(b, None), Ok(()));
        let ids: Vec<i32> = sent(&rx)
            .into_iter()
            .filter_map(|p| match p {
                C::SetCamera(c) => Some(c.camera_id),
                _ => None,
            })
            .collect();
        assert_eq!(ids, [a.entity().id() as i32, b.entity().id() as i32]);
        let epoch = a.entity().epoch().get();
        let gone = mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(mod_api::WorldEpoch::new(epoch + 1), a.entity().id()),
            a.uuid(),
        );
        assert_eq!(
            game.player_set_camera_entity(b, Some(gone.entity())),
            Err(View::StaleEntity)
        );
        assert_eq!(game.player_set_camera_entity(gone, None), Err(View::Stale));
        assert!(sent(&rx).is_empty());
    });
}

/// A profile name is what the player list gives other clients once the player is sent again;
/// a name vanilla's codec would refuse is refused, and `None` takes it away.
#[test]
#[ignore = "daily"]
fn the_profile_name_is_checked_and_kept_for_the_player_list() {
    with_guests(|game| {
        let b = game.player(13).unwrap();
        let name = |game: &super::Game<'_>| {
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(13)
                .unwrap()
                .profile_name
                .clone()
        };
        assert_eq!(game.player_set_profile_name(b, Some("Steve_2")), Ok(()));
        assert_eq!(name(game).as_deref(), Some("Steve_2"));
        for bad in ["", "a b", "\u{e9}", "12345678901234567", "tab\t"] {
            assert_eq!(
                game.player_set_profile_name(b, Some(bad)),
                Err(View::InvalidName),
                "{bad:?}"
            );
        }
        assert_eq!(
            name(game).as_deref(),
            Some("Steve_2"),
            "refusals change nothing"
        );
        assert_eq!(
            game.player_set_profile_name(b, Some("1234567890123456")),
            Ok(())
        );
        assert_eq!(game.player_set_profile_name(b, None), Ok(()));
        assert_eq!(name(game), None);
    });
}

/// The text replaces the number of one holder's score in the objective the slot shows, for that
/// client alone; `None` sends it with the objective's own format.
#[test]
#[ignore = "daily"]
fn a_scores_text_is_sent_for_the_objective_in_the_slot() {
    with_guests(|game| {
        let b = game.player(13).unwrap();
        let rx = listen(game);
        game.load_scoreboard();
        assert_eq!(
            game.player_set_display_score_text(b, "list", "Bob", 3, None),
            Err(View::NoObjective),
            "nothing is shown in the slot"
        );
        assert_eq!(
            game.player_set_display_score_text(b, "nowhere", "Bob", 3, None),
            Err(View::NoObjective)
        );
        assert!(game.score.board.add_objective(
            "ping",
            "dummy",
            serde_json::json!("ping"),
            horizon_client::scoreboard::RenderType::Integer,
            false,
            None,
        ));
        game.score.board.set_display_objective("list", Some("ping"));
        assert_eq!(
            game.player_set_display_score_text(b, "list", "", 3, None),
            Err(View::EmptyTarget)
        );
        assert_eq!(
            game.player_set_display_score_text(b, "list", &"x".repeat(32768), 3, None),
            Err(View::TooLarge),
            "over the string codec's 32767 UTF-16 units nothing is sent"
        );
        let text = Text::literal("42 ms");
        assert_eq!(
            game.player_set_display_score_text(b, "list", "Bob", 3, Some(text.clone())),
            Ok(())
        );
        assert_eq!(
            game.player_set_display_score_text(b, "list", "Bob", 3, None),
            Ok(())
        );
        let scores: Vec<_> = sent(&rx)
            .into_iter()
            .filter_map(|p| match p {
                C::SetScore(s) => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(scores.len(), 2);
        assert_eq!(
            (&*scores[0].owner, &*scores[0].objective, scores[0].score),
            ("Bob", "ping", 3)
        );
        assert!(matches!(
            scores[0].number_format,
            Some(play::NumberFormat::Fixed(_))
        ));
        assert!(scores[1].number_format.is_none());
        assert!(
            game.score.board.score("Bob", "ping").is_none(),
            "the board is untouched"
        );
    });
}

/// A state and its block entity data go to one client; a state with no block entity, a state the
/// world lacks and a position past the packet are refused, sending nothing.
#[test]
#[ignore = "daily"]
fn a_block_entity_is_shown_to_one_player() {
    with_guests(|game| {
        let b = game.player(13).unwrap();
        let rx = listen(game);
        let state = |game: &super::Game<'_>, name: &str| {
            game.pack.assets.registry.default_state(name).unwrap()
        };
        let sign = state(game, "minecraft:oak_sign");
        let stone = state(game, "minecraft:stone");
        let before = game.world.block(1, 70, 1);
        let mut nbt = horizon_core::nbt::Compound::new();
        nbt.insert("is_waxed".into(), horizon_core::nbt::Tag::Byte(1));
        assert_eq!(
            game.player_show_block_entity(b, [1, 70, 1], sign, nbt.clone()),
            Ok(())
        );
        assert_eq!(game.world.block(1, 70, 1), before, "the world is untouched");
        let shown = sent(&rx);
        assert!(
            matches!(
                &shown[..],
                [C::BlockUpdate(u), C::BlockEntityData(d)]
                    if u.pos == [1, 70, 1] && u.state == sign.0 as i32 && d.pos == [1, 70, 1]
            ),
            "{shown:?}"
        );
        assert_eq!(
            game.player_show_block_entity(b, [1, 70, 1], stone, nbt.clone()),
            Err(View::NoBlockEntity)
        );
        assert_eq!(
            game.player_show_block_entity(b, [1, 2048, 1], sign, nbt.clone()),
            Err(View::PositionNotSendable { pos: [1, 2048, 1] })
        );
        assert_eq!(
            game.player_show_block_entity(
                b,
                [1, 70, 1],
                horizon_world::registry::BlockStateId(u32::MAX),
                nbt
            ),
            Err(View::UnknownState)
        );
        assert!(sent(&rx).is_empty());
    });
}

/// An entity shown as another type is kept by the hub until cleared; a player type and a stale
/// handle are refused.
#[test]
#[ignore = "daily"]
fn an_entity_is_disguised_and_the_disguise_is_cleared() {
    with_guests(|game| {
        let a = game.player(12).unwrap();
        let pig = mod_api::__private::resolved_entity_type_key("minecraft:pig").unwrap();
        let player = mod_api::__private::resolved_entity_type_key("minecraft:player").unwrap();
        let shown = |game: &super::Game<'_>| {
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .disguise_of(a.uuid())
                .map(str::to_owned)
        };
        assert_eq!(game.entity_set_disguise(a.entity(), Some(pig)), Ok(()));
        assert_eq!(shown(game).as_deref(), Some("minecraft:pig"));
        assert_eq!(
            game.entity_set_disguise(a.entity(), Some(player)),
            Err(Disguise::Unsupported)
        );
        assert_eq!(shown(game).as_deref(), Some("minecraft:pig"));
        assert_eq!(game.entity_set_disguise(a.entity(), None), Ok(()));
        assert_eq!(shown(game), None);
        let gone = mod_api::EntityRef::new(
            mod_api::WorldEpoch::new(a.entity().epoch().get() + 1),
            a.entity().id(),
        );
        assert_eq!(
            game.entity_set_disguise(gone, Some(pig)),
            Err(Disguise::StaleEntity)
        );
    });
}
