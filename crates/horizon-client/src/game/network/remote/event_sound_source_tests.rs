//! The sounds a client plays from a level event or an entity event name their
//! own `SoundSource`, whatever the event's name family is
//! (`LevelEventHandler.levelEvent`, `globalLevelEvent`,
//! `ClientPacketListener.handleEntityEvent`).
use super::super::native_client_session::tests::logged_client;
use super::super::native_entity_refs::tests::with_client_game;
use super::*;
use horizon_protocol::packets::play::{self, Clientbound as C};

/// The newest instance id in the sound engine, 0 for none: instances made
/// after this call have larger ids.
fn newest_instance(game: &Game<'_>) -> u64 {
    (0..=1000u64)
        .rev()
        .find(|id| game.audio.engine.instance(*id).is_some())
        .unwrap_or(0)
}

/// The source of the newest instance of `name` made after instance `after`.
fn newest_source(game: &Game<'_>, name: &str, after: u64) -> &'static str {
    let instance = (after + 1..=1000u64)
        .rev()
        .filter_map(|id| game.audio.engine.instance(id))
        .find(|i| i.identifier == name)
        .unwrap_or_else(|| panic!("{name} was played"));
    horizon_client::settings::SOUND_SOURCES[instance.source]
}

/// A logged-in client with a player, whose engine knows the four events
/// (the prepared resources may carry no `sounds.json`).
fn sounding_client(game: &mut Game<'_>) -> horizon_protocol::connection::Pipe {
    let server = logged_client(game);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    game.audio.engine.loaded = true;
    game.audio.engine.registry.add_file(
        "minecraft",
        br#"{
            "item.book.page_turn": {"sounds": ["page"]},
            "entity.dragon_fireball.explode": {"sounds": ["burst"]},
            "block.end_portal.spawn": {"sounds": ["portal"]},
            "item.totem.use": {"sounds": ["totem"]}
        }"#,
        &|_, _| true,
    );
    server
}

fn level_event(game: &mut Game<'_>, kind: i32, data: i32, global: bool) {
    game.handle_packet(C::LevelEvent(play::LevelEvent {
        kind,
        pos: [2, 64, 2],
        data,
        global,
    }))
    .unwrap();
}

/// 1043 (`playLocalSound(pos, BOOK_PAGE_TURN, BLOCKS, ...)`), 2006 with data
/// 1 (`DRAGON_FIREBALL_EXPLODE, HOSTILE`) and the global 1038
/// (`END_PORTAL_SPAWN, HOSTILE`): not Players, Friendly Creatures and Blocks,
/// as their names' families would have them.
#[test]
#[ignore = "daily"]
fn level_event_sounds_play_on_the_source_the_handler_names() {
    with_client_game(|game| {
        let _server = sounding_client(game);
        let before = newest_instance(game);
        level_event(game, 1043, 0, false);
        assert_eq!(
            newest_source(game, "minecraft:item.book.page_turn", before),
            "block"
        );
        let before = newest_instance(game);
        level_event(game, 2006, 1, false);
        assert_eq!(
            newest_source(game, "minecraft:entity.dragon_fireball.explode", before),
            "hostile"
        );
        let before = newest_instance(game);
        level_event(game, 1038, 0, true);
        assert_eq!(
            newest_source(game, "minecraft:block.end_portal.spawn", before),
            "hostile"
        );
    });
}

/// Entity event 35's `TOTEM_USE` plays on `entity.getSoundSource()`: Players
/// for this client's own player and for another player, Neutral for a fox,
/// Hostile for a zombie.
#[test]
#[ignore = "daily"]
fn a_totem_plays_on_its_holders_sound_source() {
    with_client_game(|game| {
        let _server = sounding_client(game);
        game.spawn_entity(40, 40, "minecraft:player", [3.0, 64.0, 3.0], [0.0; 3]);
        game.spawn_entity(41, 41, "minecraft:fox", [4.0, 64.0, 3.0], [0.0; 3]);
        game.spawn_entity(42, 42, "minecraft:zombie", [5.0, 64.0, 3.0], [0.0; 3]);
        for (id, source) in [
            (7, "player"),
            (40, "player"),
            (41, "neutral"),
            (42, "hostile"),
        ] {
            // Each event must make its own instance: an earlier entity's
            // totem doesn't answer for this one.
            let before = newest_instance(game);
            game.handle_packet(C::EntityEvent(play::EntityEvent {
                id,
                event: crate::game::totem::TOTEM_EVENT,
            }))
            .unwrap();
            assert_eq!(
                newest_source(game, "minecraft:item.totem.use", before),
                source,
                "entity {id}"
            );
        }
    });
}
