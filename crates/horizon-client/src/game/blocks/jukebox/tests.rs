//! Jukeboxes against `JukeboxBlock`, `JukeboxBlockEntity` and `JukeboxPlayable`:
//! what a load brings back of a saved song, the `BLOCK_CHANGE` of an insert and
//! of an eject, and which click the `has_record` state allows.
use super::Game;
use horizon_client::{
    chunk::Chunk,
    containers::{BlockEntity, Jukebox},
    items::ItemStack,
    mobs::{Mob, Who},
};
use horizon_core::geometry::Vec3;
use horizon_world::registry::BlockStateId;
use std::sync::Arc;

/// The game events posted while `f` runs, as `(event, position, source)`.
fn record(f: impl FnOnce()) -> Vec<(&'static str, [f64; 3], Option<Who>)> {
    crate::game::sculk::TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = Some(Vec::new()));
    f();
    crate::game::sculk::TEST_POSTED_EVENTS.with(|e| e.borrow_mut().take().unwrap_or_default())
}

/// A windowless integrated-server game from the prepared resources with a
/// resident chunk; `None` without them.
fn with_game<R>(f: impl FnOnce(&mut Game<'_>) -> R) -> Option<R> {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES")?);
    let mut answer = None;
    crate::game::native_entity_refs::tests::with_game_at(root, |game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        answer = Some(f(game));
    });
    answer
}

fn click(game: &mut Game<'_>, pos: [i32; 3], held: Option<&ItemStack>) -> bool {
    use horizon_world::level::UseBranch;
    use mod_api::InteractionResult;
    let state = game.world.block(pos[0], pos[1], pos[2]);
    let result = game.use_jukebox(pos, state, held, UseBranch::ItemOn);
    if result == Some(InteractionResult::TryWithEmptyHand) {
        game.use_jukebox(pos, state, held, UseBranch::WithoutItem)
            == Some(InteractionResult::Success)
    } else {
        result == Some(InteractionResult::Success)
    }
}

const AT: [f64; 3] = [0.5, 64.5, 0.5];

fn with_sounding_client(test: impl FnOnce(&mut Game<'_>)) {
    use crate::game::native_client_session::tests::logged_client;
    use crate::game::native_entity_refs::tests::with_client_game;
    with_client_game(|game| {
        let _server = logged_client(game);
        // No output device or installed sounds.json needed. Let the real
        // engine resolve these three sound events and allocate their channels.
        game.audio.engine.loaded = true;
        game.audio.engine.registry.add_file(
            "minecraft",
            br#"{"music_disc.cat":{"sounds":["cat"]},"music_disc.13":{"sounds":["13"]}}"#,
            &|_, _| true,
        );
        game.audio.engine.registry.add_file(
            "pack",
            br#"{"sunset":{"sounds":["sunset"]}}"#,
            &|_, _| true,
        );
        test(game);
    });
}

fn send(game: &mut Game<'_>, kind: i32, data: i32) {
    use horizon_protocol::packets::play::{Clientbound, LevelEvent};
    game.handle_packet(Clientbound::LevelEvent(LevelEvent {
        kind,
        pos: [0, 64, 0],
        data,
        global: false,
    }))
    .unwrap();
}

/// Replace slot zero, just as a new configuration replaces its registry.
fn replace_song(game: &mut Game<'_>, name: &str, snbt: Option<&str>) {
    use horizon_protocol::packets::configuration::{RegistryData, RegistryEntry};

    let data = snbt.map(|s| {
        let (tag, used) = horizon_core::nbt::parse_snbt(s).unwrap();
        assert_eq!(used, s.len());
        tag
    });
    let mut registries = game.remote.as_ref().unwrap().registries.clone();
    Arc::make_mut(&mut registries)
        .try_add(RegistryData {
            registry: "minecraft:jukebox_song".into(),
            entries: vec![RegistryEntry {
                id: name.into(),
                data,
            }],
        })
        .unwrap();
    game.set_registries(registries).unwrap();
}

/// Replacing a registry changes the next 1010 but not the playing instance.
/// `tools/test_synced_jukebox_parity.py` also checks the codec, overlay and
/// first finished tick against the pinned client.
#[test]
#[ignore = "daily"]
fn a_client_plays_the_current_synced_song() {
    with_sounding_client(|game| {
        let pos = (0, 64, 0);
        replace_song(
            game,
            "pack:custom",
            Some(
                "{sound_event:'pack:sunset',description:'Dusk',length_in_seconds:1,comparator_output:5}",
            ),
        );
        send(game, 1010, 0);
        let id = game.jukebox_sounds[&pos].id;
        assert_eq!(
            game.audio.engine.instance(id).unwrap().identifier,
            "pack:sunset"
        );
        let overlay = game.titles.overlay.as_ref().unwrap().plain();
        assert!(overlay.contains("Dusk"));
        replace_song(game, "minecraft:cat", Some("{}"));
        send(game, 1010, 0);
        assert_eq!(game.jukebox_sounds[&pos].id, id, "no local substitution");
        replace_song(game, "minecraft:cat", None);
        for _ in 0..40 {
            game.tick_remote_songs();
        }
        assert!(!game.jukebox_sounds.contains_key(&pos));
        send(game, 1010, 0);
        let id = game.jukebox_sounds[&pos].id;
        assert_eq!(
            game.audio.engine.instance(id).unwrap().identifier,
            "minecraft:music_disc.cat"
        );
        send(game, 1011, 0);
        assert!(!game.jukebox_sounds.contains_key(&pos));

        // A server can define a song without providing the client sound.
        // No audio channel starts, but the start and stop notifications still
        // bracket the whole padded duration even without a 1011 packet.
        let parrot = game
            .res
            .mob_types()
            .get("minecraft:parrot")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(41, parrot, Vec3::new(0.5, 64.0, 1.5), 0.0));
        replace_song(
            game,
            "pack:quiet",
            Some(
                "{sound_event:{sound_id:'pack:unavailable'},description:'Quiet',length_in_seconds:1,comparator_output:2}",
            ),
        );
        send(game, 1010, 0);
        let id = game.jukebox_sounds[&pos].id;
        assert!(!game.audio.engine.is_active(id));
        assert_eq!(game.mobs[0].extra.party_jukebox, Some([0, 64, 0]));
        for _ in 0..39 {
            game.tick_remote_songs();
        }
        assert_eq!(game.mobs[0].extra.party_jukebox, Some([0, 64, 0]));
        game.tick_remote_songs();
        assert_eq!(game.mobs[0].extra.party_jukebox, None);
        assert!(!game.jukebox_sounds.contains_key(&pos));
        assert!(game.audio.engine.instance(id).is_none());

        let Some(reference) = std::env::var_os("HORIZON_JUKEBOX_REFERENCE") else {
            return;
        };
        let rows: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(reference).unwrap()).unwrap();
        for row in &rows {
            replace_song(game, row["name"].as_str().unwrap(), row["data"].as_str());
            game.titles.overlay = None;
            send(game, 1010, 0);
            let Some(sound) = row["sound"].as_str() else {
                assert!(!game.jukebox_sounds.contains_key(&pos), "{row}");
                assert!(game.titles.overlay.is_none(), "{row}");
                continue;
            };
            let id = game.jukebox_sounds[&pos].id;
            let instance = game.audio.engine.instance(id).unwrap();
            assert_eq!(instance.identifier, sound);
            assert_eq!(game.mobs[0].extra.party_jukebox, Some([0, 64, 0]));
            assert_eq!(instance.position, AT);
            assert_eq!(
                game.titles.overlay.as_ref().unwrap().plain(),
                row["overlay"]
            );
            let registries = &game.remote.as_ref().unwrap().registries;
            let song = super::synced::resolve(registries, &game.items().songs, 0).unwrap();
            assert_eq!(song.comparator, row["comparator"]);
            // Invalid ids must not silence an already playing song.
            send(game, 1010, -1);
            assert_eq!(game.jukebox_sounds[&pos].id, id);
            for _ in 1..row["end"].as_i64().unwrap() {
                game.tick_remote_songs();
            }
            assert_eq!(game.jukebox_sounds[&pos].id, id);
            game.tick_remote_songs();
            assert!(!game.jukebox_sounds.contains_key(&pos));
            assert_eq!(game.mobs[0].extra.party_jukebox, None);
            send(game, 1010, 0);
            assert!(game.jukebox_sounds.contains_key(&pos));
            assert_eq!(game.mobs[0].extra.party_jukebox, Some([0, 64, 0]));
            send(game, 1011, 0);
            assert!(!game.jukebox_sounds.contains_key(&pos));
            assert_eq!(game.mobs[0].extra.party_jukebox, None);
        }
        println!("Matched {} synced jukebox reference cases", rows.len());
    });
}

/// The jukebox at (0, 64, 0) in the state `record` names; its state id.
fn place_jukebox(game: &mut Game<'_>, record: bool) -> BlockStateId {
    let registry = &game.pack.assets.registry;
    let mut state = registry
        .state(registry.default_state("minecraft:jukebox").unwrap())
        .unwrap()
        .clone();
    state.properties.insert(
        "has_record".into(),
        if record { "true" } else { "false" }.into(),
    );
    let id = registry.id(&state).unwrap();
    game.world.set(0, 64, 0, id).unwrap();
    id
}

/// A jukebox block entity as a save writes it, loaded back into the world at
/// (0, 64, 0): `RecordItem` and, with a `clock`, `ticks_since_song_started`.
fn load_saved(game: &mut Game<'_>, clock: Option<i64>) {
    let clock = clock.map_or(String::new(), |n| format!("ticks_since_song_started:{n}L,"));
    let (tag, _) = horizon_core::nbt::parse_snbt(&format!(
        "{{id:\"minecraft:jukebox\",x:0,y:64,z:0,\
         RecordItem:{{id:\"minecraft:music_disc_11\",count:1,}},{clock}}}"
    ))
    .unwrap();
    let (pos, model) = horizon_client::save::decode_block_entity(&tag).unwrap();
    game.world.block_entities.insert(pos, model);
}

/// `JukeboxBlockEntity.setTheItem` posts `BLOCK_CHANGE` with the state the
/// block now has, and `JukeboxPlayable.tryInsertIntoJukebox` then posts the
/// same change again with the player as its source (against the state the
/// click found). `popOutTheItem` -> `setTheItem(EMPTY)` posts one on the way
/// out, before the song's own `JUKEBOX_STOP_PLAY`. A sculk sensor beside a
/// jukebox heard neither insert nor eject: only the song's end.
#[test]
#[ignore = "daily"]
fn an_insert_posts_two_block_changes_and_an_eject_one() {
    let Some((inserted, popped)) = with_game(|game| {
        place_jukebox(game, false);
        let disc = ItemStack::new("minecraft:music_disc_cat", 1);
        let inserted = record(|| {
            assert!(click(game, [0, 64, 0], Some(&disc)), "the disc goes in");
        });
        let popped = record(|| {
            assert!(click(game, [0, 64, 0], None), "the empty hand pops it out");
        });
        (inserted, popped)
    }) else {
        return;
    };
    assert_eq!(
        inserted,
        vec![
            ("minecraft:block_change", AT, None),
            ("minecraft:block_change", AT, Some(Who::Player)),
        ],
        "the slot's change, then the player's"
    );
    assert_eq!(
        popped,
        vec![
            ("minecraft:block_change", AT, None),
            ("minecraft:jukebox_stop_play", AT, None),
        ],
        "the record leaves the block before its song stops"
    );
}

/// `JukeboxBlock.useWithoutItem` only pops when the state says a record is
/// there, and `popOutTheItem` pops nothing from an empty slot; `useItemOn`
/// only inserts when it says there is none, and replacing the slot's item is
/// `setTheItem`'s own doing. Horizon decided both by the slot.
#[test]
#[ignore = "daily"]
fn the_has_record_state_decides_both_clicks() {
    let Some((ignored, replaced)) = with_game(|game| {
        // has_record with nothing in the slot: the click pops nothing and the
        // disc stays in hand, so the state stays as it is.
        let recorded = place_jukebox(game, true);
        game.world
            .block_entities
            .insert((0, 64, 0), BlockEntity::Jukebox(Jukebox::default()));
        let disc = ItemStack::new("minecraft:music_disc_cat", 1);
        let ignored = record(|| {
            assert!(
                click(game, [0, 64, 0], Some(&disc)),
                "the click is consumed"
            );
        });
        assert_eq!(game.world.block(0, 64, 0), recorded, "keeps its record");
        assert!(
            game.jukebox([0, 64, 0]).unwrap().record().is_none(),
            "the held disc is not inserted"
        );

        // No record in the state with a disc in the slot: the held one replaces
        // it (`JukeboxBlockEntity.setTheItem`), it does not eject the old one.
        place_jukebox(game, false);
        let old = ItemStack::new("minecraft:music_disc_13", 1);
        game.world.block_entities.insert(
            (0, 64, 0),
            BlockEntity::Jukebox(Jukebox {
                items: [Some(old)],
                ..Default::default()
            }),
        );
        let replaced = record(|| {
            assert!(click(game, [0, 64, 0], Some(&disc)), "the disc goes in");
        });
        let j = game.jukebox([0, 64, 0]).unwrap();
        assert_eq!(&*j.record().unwrap().item, "minecraft:music_disc_cat");
        assert!(j.playing, "the new disc plays");
        (ignored, replaced)
    }) else {
        return;
    };
    assert!(ignored.is_empty(), "nothing happened: {ignored:?}");
    assert_eq!(
        replaced,
        vec![
            ("minecraft:block_change", AT, None),
            ("minecraft:block_change", AT, Some(Who::Player)),
        ],
        "the old disc is replaced, not popped out"
    );
}

/// `JukeboxBlockEntity.loadAdditional` hands a saved clock to
/// `JukeboxSongPlayer.setSongWithoutPlaying`: a song under its length comes
/// back playing, without `play`'s level event 1010 and its "Now Playing", a
/// clock past the song's end is dropped without a `JUKEBOX_STOP_PLAY`, and a
/// record saved without a clock is no song at all.
#[test]
#[ignore = "daily"]
fn a_saved_song_comes_back_without_its_sound() {
    let Some(cases) = with_game(|game| {
        place_jukebox(game, true);
        let signal = |game: &Game<'_>| {
            let p = horizon_core::position::BlockPos::new(0, 64, 0);
            super::jukebox_signals(&game.world, game.items(), p)
                .unwrap()
                .0
        };
        let mut cases = Vec::new();
        for clock in [Some(41), Some(10_000), None, Some(0)] {
            load_saved(game, clock);
            let events = record(|| game.tick_jukebox((0, 64, 0)));
            let j = game.jukebox([0, 64, 0]).unwrap();
            cases.push((
                clock,
                (j.playing, j.ticks, j.song_clock_present),
                signal(game),
                game.titles.overlay.is_some(),
                events,
            ));
        }
        cases
    }) else {
        return;
    };
    let at = |clock: Option<i64>| cases.iter().find(|c| c.0 == clock).unwrap();
    // Mid-song and at its start: the clock goes on, at 15, quietly; only the
    // twenty-tick chatter of a song that is running.
    assert_eq!(at(Some(41)).1, (true, 42, true), "the clock goes on");
    assert_eq!(at(Some(41)).2, 15);
    assert!(!at(Some(41)).3, "nothing says \"Now Playing\" on a load");
    assert!(at(Some(41)).4.is_empty(), "{:?}", at(Some(41)).4);
    assert_eq!(at(Some(0)).1, (true, 1, true));
    assert!(!at(Some(0)).3, "a clock saved at its start stays quiet");
    assert_eq!(
        at(Some(0)).4,
        vec![("minecraft:jukebox_play", AT, None)],
        "the first tick's game event is vanilla's"
    );
    // Past the end: gone, and silent about going.
    assert_eq!(at(Some(10_000)).1, (false, 0, false));
    assert_eq!(at(Some(10_000)).2, 0, "a dropped song powers nothing");
    assert!(at(Some(10_000)).4.is_empty(), "{:?}", at(Some(10_000)).4);
    // A record saved without a clock: no song, no signal, no event.
    assert_eq!(at(None).1, (false, 0, false));
    assert_eq!(at(None).2, 0);
    assert!(!at(None).3, "a record alone starts no song");
    assert!(at(None).4.is_empty(), "{:?}", at(None).4);
}

/// The same three cases on the load path itself, which needs no resources: only
/// a saved clock brings a song back, and it comes back unstarted.
#[test]
fn only_a_saved_clock_brings_a_song_back() {
    let load = |clock: Option<i64>| {
        let clock = clock.map_or(String::new(), |n| format!("ticks_since_song_started:{n}L,"));
        let (tag, _) = horizon_core::nbt::parse_snbt(&format!(
            "{{id:\"minecraft:jukebox\",x:0,y:64,z:0,\
             RecordItem:{{id:\"minecraft:music_disc_11\",count:1,}},{clock}}}"
        ))
        .unwrap();
        match horizon_client::save::decode_block_entity(&tag).unwrap().1 {
            BlockEntity::Jukebox(j) => j,
            other => panic!("not a jukebox: {other:?}"),
        }
    };
    let mid = load(Some(41));
    assert_eq!(mid.ticks, 41);
    assert!(
        mid.playing && mid.song_clock_present,
        "a saved clock brings the song back"
    );
    let unclocked = load(None);
    assert_eq!(
        unclocked.record().map(|r| &*r.item),
        Some("minecraft:music_disc_11")
    );
    assert_eq!(unclocked.ticks, 0);
    assert!(
        !unclocked.playing && !unclocked.song_clock_present,
        "a record alone is no song"
    );
}

/// `ClientLevel.unload` -> `LevelChunk.clearAllBlockEntities` ->
/// `JukeboxBlockEntity.setRemoved`: a client that lets a column go runs level
/// event 1011 for its jukebox, so the song stops (#20698). A server's client
/// kept the song until it ended, fading with distance and loud again on return.
#[test]
#[ignore = "daily"]
fn a_client_stops_a_jukebox_song_when_its_column_unloads() {
    with_sounding_client(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        place_jukebox(game, true);
        game.world
            .block_entities
            .insert((0, 64, 0), BlockEntity::Jukebox(Jukebox::default()));
        replace_song(game, "minecraft:cat", None);
        send(game, 1010, 0);
        assert!(game.jukebox_sounds.contains_key(&(0, 64, 0)));
        game.client_chunk_unload(0, 0, true);
        assert!(!game.jukebox_sounds.contains_key(&(0, 64, 0)));
    });
}

/// `ServerLevel.unload` -> `clearAllBlockEntities` -> `JukeboxBlockEntity.setRemoved`
/// on a server: `JUKEBOX_STOP_PLAY` at the jukebox, then level event 1011 to the
/// players around it, whether a song played or not.
#[test]
#[ignore = "daily"]
fn a_server_chunk_unload_stops_its_jukeboxes_for_the_players_around() {
    use horizon_core::position::BlockPos;
    use horizon_world::level::LevelEvent;
    let Some((state, events)) = with_game(|game| {
        let state = place_jukebox(game, false);
        game.world
            .block_entities
            .insert((0, 64, 0), BlockEntity::Jukebox(Jukebox::default()));
        let chunk = game.world.chunks.get(&(0, 0)).cloned().unwrap();
        game.level_events.clear();
        game.server_jukeboxes_unloaded(&[chunk]);
        (state, std::mem::take(&mut game.level_events))
    }) else {
        return;
    };
    let at = BlockPos::new(0, 64, 0);
    assert_eq!(
        events,
        vec![
            LevelEvent::GameEvent {
                pos: at,
                event: "minecraft:jukebox_stop_play",
                state: Some(state),
                sourceless: true,
            },
            LevelEvent::LevelEvent {
                id: 1011,
                pos: at,
                data: 0,
                source: None,
            },
        ]
    );
}

fn playlist_items() -> horizon_client::items::Items {
    let mut items = horizon_client::items::Items::empty();
    for song in ["minecraft:13", "minecraft:cat", "minecraft:pigstep"] {
        items.songs.insert(
            song.to_owned(),
            horizon_client::items::Song {
                sound: song.to_owned(),
                length_ticks: 10,
                comparator: 1,
                description: Default::default(),
            },
        );
    }
    items
}

fn disc(song: &str) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack.data_mut().set_other(
        "minecraft:jukebox_playable",
        Some(horizon_core::nbt::Tag::String(song.into())),
    );
    stack
}

#[test]
fn a_playlist_plays_chest_discs_in_slot_order_and_loops() {
    let items = playlist_items();
    let gold = ItemStack::new("minecraft:gold_ingot", 1);
    let mut chest = [
        Some(disc("13")),
        Some(disc("cat")),
        Some(gold.clone()),
        Some(disc("pigstep")),
        None,
    ];
    let mut record = None;
    let mut cursor = None;
    for (expected_slot, expected_song) in [
        (0, "minecraft:13"),
        (1, "minecraft:cat"),
        (3, "minecraft:pigstep"),
        (1, "minecraft:13"),
    ] {
        let (slot, song) =
            super::next_playlist_disc(&chest, record.as_ref(), cursor, &items, |_| false).unwrap();
        assert_eq!((slot, song.as_str()), (expected_slot, expected_song));
        std::mem::swap(&mut chest[slot], &mut record);
        cursor = Some(slot);
    }
    assert_eq!(chest[2], Some(gold));
    assert!(
        super::next_playlist_disc(&chest[2..3], record.as_ref(), cursor, &items, |_| false)
            .is_none()
    );
}

#[test]
fn playlist_skips_missing_and_held_songs_and_never_moves_a_held_record() {
    let items = playlist_items();
    let held = disc("13");
    let chest = [Some(disc("missing")), Some(held.clone()), Some(disc("cat"))];
    let pick = |current: Option<&ItemStack>| {
        super::next_playlist_disc(&chest, current, None, &items, |s| s == &held)
    };
    assert_eq!(pick(None), Some((2, "minecraft:cat".to_owned())));
    assert_eq!(
        pick(Some(&disc("pigstep"))),
        Some((2, "minecraft:cat".to_owned()))
    );
    assert_eq!(pick(Some(&held)), None);
}

#[test]
fn playlist_start_requires_the_same_playing_disc_after_notifications() {
    let cat = disc("cat");
    let mut j = Jukebox {
        items: [Some(cat.clone())],
        playing: true,
        playlist_slot: Some(2),
        ..Jukebox::default()
    };
    assert!(super::playlist_still_playing(Some(&j), 2, &cat));
    assert!(!super::playlist_still_playing(None, 2, &cat));
    j.playing = false;
    assert!(!super::playlist_still_playing(Some(&j), 2, &cat));
    j.playing = true;
    j.items[0] = Some(disc("13"));
    assert!(!super::playlist_still_playing(Some(&j), 2, &cat));
}

/// `findNextPlaylistPosition` clamps the saved position to the container's
/// size, so one far past the end goes on at the second slot.
#[test]
fn a_playlist_position_past_the_container_is_clamped() {
    let items = playlist_items();
    let chest = [Some(disc("13")), Some(disc("cat")), Some(disc("pigstep"))];
    let next = |after| super::next_playlist_disc(&chest, None, after, &items, |_| false);
    assert_eq!(next(Some(2)), Some((0, "minecraft:13".to_owned())));
    assert_eq!(next(Some(99)), Some((1, "minecraft:cat".to_owned())));
}

/// The jukebox at (0, 64, 0) holding a silent cat disc, its state's
/// `has_record`, and a single chest of `discs` (slot, item) above it.
fn place_playlist(game: &mut Game<'_>, has_record: bool, discs: &[(usize, &str)]) {
    place_jukebox(game, has_record);
    game.world.block_entities.insert(
        (0, 64, 0),
        BlockEntity::Jukebox(Jukebox {
            items: [Some(ItemStack::new("minecraft:music_disc_cat", 1))],
            ..Default::default()
        }),
    );
    let chest = game
        .pack
        .assets
        .registry
        .default_state("minecraft:chest")
        .unwrap();
    game.world.set(0, 65, 0, chest).unwrap();
    let mut slots = vec![None; 27];
    for &(slot, item) in discs {
        slots[slot] = Some(ItemStack::new(item, 1));
    }
    game.world
        .block_entities
        .insert((0, 65, 0), BlockEntity::Chest(slots));
}

/// `JukeboxBlockEntity.tickWithRecord`: a disc that is not playing goes to
/// the container above for the next one, or plays again when there is none
/// (`replayCurrentSong`); `tickWithoutRecord` replays nothing. Without a
/// container it stays silent (`shouldLoop`). Only `tryToAdvancePlaylist`
/// moves the playlist position: taking the disc out keeps it.
#[test]
#[ignore = "daily"]
fn a_silent_disc_joins_the_playlist_above_it() {
    fn tick(game: &mut Game<'_>) -> (Option<String>, bool, Option<i32>) {
        game.tick_jukebox((0, 64, 0));
        let j = game.jukebox([0, 64, 0]).unwrap();
        let record = j.record().map(|r| r.item.to_string());
        (record, j.playing, j.playlist_slot)
    }
    let cat = || Some("minecraft:music_disc_cat".to_owned());
    with_game(|game| {
        place_playlist(
            game,
            true,
            &[
                (0, "minecraft:music_disc_13"),
                (2, "minecraft:music_disc_blocks"),
            ],
        );
        assert_eq!(
            tick(game),
            (Some("minecraft:music_disc_13".to_owned()), true, Some(0)),
            "the chest's first disc takes over"
        );
        let Some(BlockEntity::Chest(chest)) = game.world.block_entities.get(&(0, 65, 0)) else {
            panic!("the chest is gone");
        };
        assert_eq!(chest[0].as_ref().map(|s| s.item.to_string()), cat());

        game.jukebox_set_item([0, 64, 0], None);
        assert_eq!(
            tick(game),
            (
                Some("minecraft:music_disc_blocks".to_owned()),
                true,
                Some(2)
            ),
            "the playlist goes on after the disc taken out, not from its start"
        );

        // The last cursor was saved, then the remaining discs were removed.
        game.jukebox_set_item([0, 64, 0], None);
        let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get_mut(&(0, 65, 0)) else {
            panic!("the chest is gone");
        };
        slots.fill(None);
        game.world.modified.clear();
        assert_eq!(tick(game), (None, false, None));
        assert!(
            game.world.modified.contains(&(0, 0)),
            "save the cleared cursor"
        );

        place_playlist(game, true, &[]);
        assert_eq!(tick(game), (cat(), true, None), "it plays again");
        place_playlist(game, false, &[]);
        assert_eq!(tick(game), (cat(), false, None), "no record in the state");

        place_playlist(game, true, &[]);
        let air = game
            .pack
            .assets
            .registry
            .default_state("minecraft:air")
            .unwrap();
        game.world.set(0, 65, 0, air).unwrap();
        game.world.block_entities.remove(&(0, 65, 0));
        assert_eq!(tick(game), (cat(), false, None), "no container, no loop");
    });
}

/// `JukeboxBlockEntity.popOutTheItem` in playlist mode: the disc comes out
/// above the chest, not inside it, by hand and when the jukebox breaks.
#[test]
#[ignore = "daily"]
fn a_disc_pops_out_over_the_playlist_chest() {
    use horizon_core::position::BlockPos;
    let over = Vec3::new(0.5, 66.200_000_047_683_72, 0.5);
    with_game(|game| {
        place_playlist(game, true, &[]);
        assert!(click(game, [0, 64, 0], None), "the empty hand pops it out");
        assert_eq!(game.dropped.len(), 1);
        assert_eq!(game.dropped[0].position, over, "by hand");
        game.dropped.clear();

        place_playlist(game, true, &[]);
        let air = game
            .pack
            .assets
            .registry
            .default_state("minecraft:air")
            .unwrap();
        game.with_level(|b, level, ticks| {
            b.set_block(
                level,
                ticks,
                BlockPos::new(0, 64, 0),
                air,
                horizon_world::level::flags::UPDATE_ALL,
            )
        });
        assert_eq!(game.dropped.len(), 1);
        assert_eq!(game.dropped[0].position, over, "broken");
        game.dropped.clear();

        // A tagged block can have a container other than a chest. Its slots
        // need not support playlist transfers to put the drop above it.
        place_playlist(game, true, &[]);
        game.world
            .block_entities
            .insert((0, 65, 0), BlockEntity::Jukebox(Jukebox::default()));
        assert!(click(game, [0, 64, 0], None));
        assert_eq!(game.dropped[0].position, over, "other container");
    });
}

/// `JukeboxBlockEntity.findNextPlaylistPosition`: from the slot after the
/// position, around the container to the position itself.
#[test]
fn the_disc_after_the_playlist_position_plays_next() {
    let items = playlist_items();
    let next = |chest: &[Option<ItemStack>], at| super::next_playlist_position(chest, at, &items);
    let chest = [Some(disc("13")), None, Some(disc("missing")), None];
    assert_eq!(next(&chest, -1), Some(0), "nothing played yet");
    assert_eq!(next(&chest, 0), Some(2), "any music disc counts");
    assert_eq!(next(&chest, 2), Some(0));
    assert_eq!(next(&chest, 99), Some(2), "clamped to the size, 4");
    let last = [
        None,
        Some(ItemStack::new("minecraft:stick", 1)),
        Some(disc("13")),
    ];
    assert_eq!(next(&last, 2), Some(2), "the only disc is next again");
    assert_eq!(next(&last[..2], 0), None);
}

/// `ChestBlockEntity.createMenu`: over a jukebox a chest opens the jukebox's
/// menu, whose data slot is the playlist position; the jukebox's break keeps
/// the last one.
#[test]
#[ignore = "daily"]
fn a_chest_on_a_jukebox_opens_the_jukebox_menu() {
    crate::game::native_guest_turn_tests::with_guests(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        place_playlist(game, true, &[(3, "minecraft:music_disc_13")]);
        let sent = |game: &mut Game<'_>| {
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.sync_containers(&game.world);
            let menu = hub.guest(12).unwrap().menu.as_ref().unwrap();
            (menu.registry_id.to_string(), menu.sent_data.clone())
        };
        let position = |game: &mut Game<'_>, at| {
            let Some(BlockEntity::Jukebox(j)) = game.world.block_entities.get_mut(&(0, 64, 0))
            else {
                panic!("the jukebox");
            };
            j.playlist_slot = at;
        };
        let jukebox = |at| ("minecraft:jukebox".to_owned(), vec![Some(at)]);
        assert!(game.lan_open_container(12, (0, 65, 0)));
        assert_eq!(sent(game), jukebox(-1));
        position(game, Some(3));
        assert_eq!(sent(game), jukebox(3));
        game.world.block_entities.remove(&(0, 64, 0));
        assert_eq!(sent(game), jukebox(3));
        assert!(game.lan_open_container(12, (0, 65, 0)));
        assert_eq!(sent(game).0, "minecraft:generic_9x3");
    });
}

/// `MenuScreens`' `JUKEBOX`: a server's jukebox menu opens as a chest, and its
/// data slot says which disc plays next (`JukeboxMenu.getPlayingNextPos`).
#[test]
#[ignore = "daily"]
fn a_servers_jukebox_menu_opens_and_knows_the_next_disc() {
    use crate::game::remote::tests::{connect_menu_test, spawn_menu_test};
    use horizon_protocol::packets::play::{self, Clientbound as C};
    with_game(|game| {
        let _server = connect_menu_test(game);
        spawn_menu_test(game);
        let menus = game.remote.as_ref().unwrap().builtin.get("minecraft:menu");
        let menu = menus.unwrap().id("minecraft:jukebox").unwrap();
        game.handle_packet(C::OpenScreen(play::OpenScreen {
            container: 5,
            menu,
            title: horizon_core::nbt::Tag::String("Chest".into()),
        }))
        .unwrap();
        assert_eq!(game.chest_rows(), Some(3));
        assert_eq!(game.playing_next_slot(), None, "an empty chest");
        for slot in [0, 4] {
            let item = game.to_network(&Some(ItemStack::new("minecraft:music_disc_cat", 1)));
            game.handle_packet(C::ContainerSetSlot(play::ContainerSetSlot {
                container: 5,
                state: 0,
                slot,
                item,
            }))
            .unwrap();
        }
        for (value, next) in [(-1, 0), (0, 4), (4, 0)] {
            game.handle_packet(C::ContainerSetData(play::ContainerSetData {
                container: 5,
                id: 0,
                value,
            }))
            .unwrap();
            assert_eq!(game.playing_next_slot(), Some(next), "after {value}");
        }
    });
}
