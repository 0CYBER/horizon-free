//! A station's take sound goes out on `SoundSource.BLOCKS` (#20805):
//! `LoomMenu`, `StonecutterMenu` and `CartographyTableMenu` play their
//! `ui.*.take_result` with `level.playSound(null, pos, sound, BLOCKS, 1, 1)`.
use super::{GuestStation, StationKind};
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::menu::{Kind, Menu};

#[test]
#[ignore = "daily"]
fn station_take_sounds_play_on_the_blocks_source() {
    with_game(|game| {
        for (kind, station, sound) in [
            (
                Kind::Loom,
                StationKind::Loom,
                "minecraft:ui.loom.take_result",
            ),
            (
                Kind::Stonecutter,
                StationKind::Stonecutter,
                "minecraft:ui.stonecutter.take_result",
            ),
            (
                Kind::Cartography,
                StationKind::Cartography,
                "minecraft:ui.cartography_table.take_result",
            ),
        ] {
            let mut menu = Box::new(Menu::new(kind));
            menu.sounds.push(sound);
            let mut gs = GuestStation {
                window: 1,
                state: 0,
                kind: station,
                pos: [3, 64, -2],
                menu,
                sent: Vec::new(),
                sent_carried: None,
                sent_data: Vec::new(),
                last_sound: u64::MAX,
            };
            game.audio.capture = Some(Vec::new());
            game.lan_station_sounds(&mut gs);
            let played = game.audio.capture.take().unwrap();
            assert_eq!(played.len(), 1, "{sound}: {played:?}");
            assert_eq!(played[0].event, sound);
            assert_eq!(played[0].position, [3.5, 64.5, -1.5]);
            // SoundSource.BLOCKS is ordinal 4, not UI.
            assert_eq!(played[0].source, 4, "{sound}");
            assert_eq!((played[0].volume, played[0].pitch), (1.0, 1.0));
        }
    });
}
