//! Jukeboxes (`JukeboxBlock`, `JukeboxBlockEntity`, `JukeboxSongPlayer`):
//! inserting a `jukebox_playable` disc, ejecting it, the song with its
//! "Now Playing" overlay, note particles every second, the redstone
//! signal while playing, the comparator output, and saving.
use super::Game;
use horizon_client::{
    block_entity_item,
    containers::{BlockEntity, ENDER_CHEST, Jukebox},
    items::{ItemStack, Song},
    mobs::{Species, Who},
    particles::{ParticleOptions, ParticleType},
    text::Text,
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::level::{LevelEvent, flags as level_flags};

#[path = "jukebox/synced.rs"]
mod synced;

pub(super) struct PlayingSong {
    id: u64,
    ticks_left: i64,
}

/// The stack's `jukebox_playable` component (`JukeboxPlayable`), else the
/// item's default one: `None` when it has none (a removed component,
/// `!minecraft:jukebox_playable`, included), `Some(None)` for an inline song
/// definition, which has no id in the song registry.
fn jukebox_playable(
    record: &ItemStack,
    items: &horizon_client::items::Items,
) -> Option<Option<String>> {
    let data = record.data();
    if data
        .and_then(|d| d.other("!minecraft:jukebox_playable"))
        .is_some()
    {
        return None;
    }
    match data.and_then(|d| d.other("minecraft:jukebox_playable")) {
        Some(horizon_core::nbt::Tag::String(song)) => Some(Some(
            horizon_core::identifier::parse_or_keep(&song.to_string_lossy()),
        )),
        Some(_) => Some(None),
        None => Some(Some(items.get(&record.item)?.jukebox_song.clone()?)),
    }
}

/// `JukeboxSong.fromStack`: the song the disc names, by its id.
pub(in crate::game) fn song_of_record(
    record: &ItemStack,
    items: &horizon_client::items::Items,
) -> Option<String> {
    jukebox_playable(record, items).flatten()
}

/// Vanilla 26.4's `#jukebox_containers` block tag: the single chest-family
/// blocks directly above a jukebox whose music discs it plays in turn.
const PLAYLIST_CONTAINERS_TAG: &str = "minecraft:jukebox_containers";

/// Resolve the next playable record before touching either inventory. A held
/// record may loop in place, but cannot participate in a swap.
fn next_playlist_disc(
    chest: &[Option<ItemStack>],
    current: Option<&ItemStack>,
    after: Option<usize>,
    items: &horizon_client::items::Items,
    held: impl Fn(&ItemStack) -> bool,
) -> Option<(usize, String)> {
    if chest.is_empty() || current.is_some_and(&held) {
        return None;
    }
    // `findNextPlaylistPosition` clamps a position past the container to its size.
    let start = after.map_or(0, |slot| (slot.min(chest.len()) + 1) % chest.len());
    (0..chest.len()).find_map(|offset| {
        let slot = (start + offset) % chest.len();
        let stack = chest[slot].as_ref()?;
        let song = song_of_record(stack, items)?;
        if !items.songs.contains_key(&song) || held(stack) {
            return None;
        }
        Some((slot, song))
    })
}

/// `JukeboxBlockEntity.findNextPlaylistPosition`: the first music disc of `chest` after `position`,
/// which clamps to -1 (none) and the container's size, around to `position` itself.
fn next_playlist_position(
    chest: &[Option<ItemStack>],
    position: i32,
    items: &horizon_client::items::Items,
) -> Option<usize> {
    let size = chest.len() as i32;
    let start = position.clamp(-1, size);
    (1..=size)
        .map(|offset| ((start + offset) % size) as usize)
        .find(|&slot| {
            chest[slot]
                .as_ref()
                .is_some_and(|disc| jukebox_playable(disc, items).is_some())
        })
}

/// A ContentsChanged callback can replace the record or the whole block.
fn playlist_still_playing(jukebox: Option<&Jukebox>, slot: i32, disc: &ItemStack) -> bool {
    jukebox.is_some_and(|j| j.playing && j.playlist_slot == Some(slot) && j.record() == Some(disc))
}

impl Game<'_> {
    fn jukebox(&self, pos: [i32; 3]) -> Option<&Jukebox> {
        match self.world.block_entities.get(&(pos[0], pos[1], pos[2])) {
            Some(BlockEntity::Jukebox(j)) => Some(j),
            _ => None,
        }
    }
    /// Whether the block at `pos` is a chest (`ChestBlockEntity`) with a jukebox below: its menu is
    /// the jukebox's (`JukeboxBlockEntity.createMenu`).
    pub(in crate::game) fn chest_on_jukebox(&self, pos: (i32, i32, i32)) -> bool {
        self.res
            .behaviours()
            .is_chest_block(self.world.block(pos.0, pos.1, pos.2))
            && self.jukebox([pos.0, pos.1 - 1, pos.2]).is_some()
    }
    /// `JukeboxMenu.getPlayingNextPos`: the slot of the open jukebox menu whose disc plays next.
    pub(super) fn playing_next_slot(&self) -> Option<usize> {
        let position = self.remote_playlist_position()?;
        match self.container_kind()? {
            BlockEntity::Chest(chest) => next_playlist_position(chest, position, self.items()),
            _ => None,
        }
    }
    /// The single playlist container directly above the jukebox at `pos`
    /// (`#jukebox_containers`, not a double chest), if any.
    fn playlist_chest(&self, pos: [i32; 3]) -> Option<[i32; 3]> {
        let above = [pos[0], pos[1] + 1, pos[2]];
        let state = self.world.block(above[0], above[1], above[2]);
        let name = &*self.res.facts().get(state).name;
        if name == ENDER_CHEST || !self.items().block_in_tag(PLAYLIST_CONTAINERS_TAG, name) {
            return None;
        }
        let paired = self
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("type"))
            .is_some_and(|kind| kind != "single");
        if paired {
            return None;
        }
        match self
            .world
            .block_entities
            .get(&(above[0], above[1], above[2]))
        {
            Some(BlockEntity::Chest(items)) if !items.is_empty() => Some(above),
            _ => None,
        }
    }
    /// `sendBlockUpdated` of a block entity: the clients load its new update tag.
    fn jukebox_entity_updated(&mut self, key: (i32, i32, i32)) {
        self.world
            .path_type_block_updated(BlockPos::new(key.0, key.1, key.2));
        if let Some(log) = self.world.block_log.as_mut() {
            log.push(key);
        }
        self.world.mark_dirty((key.0 >> 4, key.2 >> 4));
    }
    fn set_has_record(&mut self, pos: [i32; 3], has: bool) -> bool {
        self.set_has_record_notify(pos, has, true)
    }
    /// The state change alone (`level.setBlock` with flag 2); `notify` adds
    /// `notifyItemChangedInJukebox`'s `block_change`, which
    /// `JukeboxBlock.setPlacedBy` does not post.
    fn set_has_record_notify(&mut self, pos: [i32; 3], has: bool, notify: bool) -> bool {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let registry = &self.pack.assets.registry;
        let Some(mut s) = registry.state(state).cloned() else {
            return false;
        };
        s.properties.insert(
            "has_record".into(),
            if has { "true" } else { "false" }.into(),
        );
        let Some(new) = registry.id(&s) else {
            return false;
        };
        let p = BlockPos::new(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| {
            b.set_block(level, ticks, p, new, level_flags::UPDATE_CLIENTS)
        });
        if notify {
            let state = self.world.block(pos[0], pos[1], pos[2]);
            self.post_block_game_event("minecraft:block_change", pos, None, Some(state));
        }
        true
    }
    /// `JukeboxBlock.HAS_RECORD`, the state both clicks are decided by.
    fn jukebox_has_record(&self, pos: [i32; 3]) -> bool {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        self.pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("has_record"))
            .is_some_and(|v| v == "true")
    }
    /// `JukeboxBlockEntity.notifyItemChangedInJukebox`: the block's
    /// `has_record`, then `BLOCK_CHANGE` with the state it now has.
    fn jukebox_record_changed(&mut self, pos: [i32; 3], has: bool) {
        self.set_has_record(pos, has);
    }
    /// `JukeboxBlock.setPlacedBy`: a jukebox placed from an item whose
    /// `block_entity_data` carries a `RecordItem` keeps that record, so
    /// `has_record` turns on: the model draws the disc and `useWithoutItem`
    /// pops it out. Vanilla reads the item's data, after
    /// `updateCustomBlockEntityTag` has filled the block entity.
    pub(super) fn jukebox_placed(&mut self, pos: [i32; 3], stack: &ItemStack) {
        if block_entity_item::carries_record(stack) {
            // #15320: no `block_change` here, only the `block_place` after it.
            self.set_has_record_notify(pos, true, false);
        }
    }
    /// `onSongChanged`: neighbours (the signal) and comparators.
    fn jukebox_changed(&mut self, pos: [i32; 3]) {
        let p = BlockPos::new(pos[0], pos[1], pos[2]);
        let state = self.world.block(pos[0], pos[1], pos[2]);
        self.with_level(|b, level, ticks| {
            let block = b.block(state);
            b.update_neighbors_at(level, ticks, p, block);
        });
        self.container_changed((pos[0], pos[1], pos[2]));
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
    }
    /// `JukeboxBlockEntity.setTheItem` from a container (a hopper or a dropper
    /// feeding the slot): a disc that lands in a jukebox that is not playing
    /// starts its song, as the player's own use does, with the block state,
    /// the song's level event and the neighbour and comparator updates.
    pub(super) fn jukebox_inserted(&mut self, pos: [i32; 3]) {
        let Some(song) = self
            .jukebox(pos)
            .filter(|j| !j.playing)
            .and_then(|j| j.record())
            .and_then(|record| song_of_record(record, self.items()))
        else {
            return;
        };
        if let Some(BlockEntity::Jukebox(j)) =
            self.world.block_entities.get_mut(&(pos[0], pos[1], pos[2]))
        {
            j.playing = true;
            j.song_clock_present = true;
            j.loaded_clock = false;
            j.ticks = 0;
        }
        self.jukebox_record_changed(pos, true);
        self.start_song(pos, &song);
        self.jukebox_changed(pos);
    }
    /// `JukeboxBlockEntity.setTheItem(EMPTY)` from a container (a hopper
    /// below taking the disc): the song stops, the block loses its record,
    /// and the neighbours and comparators hear it.
    pub(super) fn jukebox_taken(&mut self, pos: [i32; 3]) {
        if self.jukebox(pos).is_some_and(|j| j.record().is_some()) {
            return;
        }
        self.jukebox_stopped(pos);
    }
    /// The song of the jukebox at `pos` stops and the block loses its record, whatever its slot
    /// holds now: `jukebox_taken`, and a disc swapped for another in one transaction.
    pub(super) fn jukebox_stopped(&mut self, pos: [i32; 3]) {
        let mut was_playing = false;
        if let Some(BlockEntity::Jukebox(j)) =
            self.world.block_entities.get_mut(&(pos[0], pos[1], pos[2]))
        {
            was_playing = j.playing;
            j.playing = false;
            j.song_clock_present = false;
            j.loaded_clock = false;
            j.ticks = 0;
        }
        // `setTheItem(EMPTY)` first tells the block, then stops the song.
        self.jukebox_record_changed(pos, false);
        // `JukeboxSongPlayer.stop` posts only while a song plays.
        if was_playing {
            self.stop_song_heard(pos);
        } else {
            self.stop_song(pos);
        }
        self.jukebox_changed(pos);
    }
    pub(super) fn jukebox_set_item(&mut self, pos: [i32; 3], stack: Option<ItemStack>) {
        let song = stack.as_ref().and_then(|s| song_of_record(s, self.items()));
        let has_record = stack.is_some();
        let Some(BlockEntity::Jukebox(j)) =
            self.world.block_entities.get_mut(&(pos[0], pos[1], pos[2]))
        else {
            return;
        };
        let was_playing = j.playing;
        j.items[0] = stack;
        j.playing = song.is_some();
        j.song_clock_present = song.is_some();
        j.loaded_clock = false;
        j.ticks = 0;
        self.jukebox_record_changed(pos, has_record);
        match song {
            Some(song) => self.start_song(pos, &song),
            None if was_playing => self.stop_song_heard(pos),
            None => {}
        }
        self.jukebox_changed(pos);
    }
    /// The jukebox's item or empty-hand method, on the captured block state.
    pub(super) fn use_jukebox(
        &mut self,
        pos: [i32; 3],
        state: horizon_world::registry::BlockStateId,
        held: Option<&ItemStack>,
        branch: horizon_world::level::UseBranch,
    ) -> Option<mod_api::InteractionResult> {
        use mod_api::InteractionResult as Answer;
        if !self.is_jukebox(state) {
            return None;
        }
        let has_record = |state| {
            self.pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get("has_record"))
                .is_some_and(|v| v == "true")
        };
        if matches!(branch, horizon_world::level::UseBranch::WithoutItem) {
            if has_record(state) {
                // Quarantine keeps a held disc in the jukebox.
                if self.quarantine_holds_in_block(pos) {
                    return Some(Answer::Consume);
                }
                self.eject_record(pos);
                return Some(Answer::Success);
            }
            return Some(Answer::Pass);
        }
        if has_record(state) {
            return Some(Answer::TryWithEmptyHand);
        }
        let current = self.world.block(pos[0], pos[1], pos[2]);
        if !self.is_jukebox(current) || has_record(current) {
            return Some(Answer::TryWithEmptyHand);
        }
        let Some(stack) = held else {
            return Some(Answer::TryWithEmptyHand);
        };
        let Some(song) = jukebox_playable(stack, self.items()) else {
            return Some(Answer::TryWithEmptyHand);
        };
        let record = self.one_from_hand(stack);
        if !self.creative {
            self.consume_held_for_transfer();
        }
        // `JukeboxBlockEntity.setTheItem`: the slot takes the disc, the block
        // tells its listeners, and the song plays (`play`); a disc already in
        // the slot (under a state that lost its record) is replaced. The
        // playlist position stays.
        let playlist_slot = self.jukebox(pos).and_then(|j| j.playlist_slot);
        self.world.block_entities.insert(
            (pos[0], pos[1], pos[2]),
            BlockEntity::Jukebox(Jukebox {
                items: [Some(record)],
                ticks: 0,
                playing: true,
                song_clock_present: true,
                loaded_clock: false,
                playlist_slot,
            }),
        );
        self.jukebox_record_changed(pos, true);
        if let Some(song) = song {
            self.start_song(pos, &song);
        }
        self.jukebox_changed(pos);
        self.post_block_game_event(
            "minecraft:block_change",
            pos,
            Some(Who::Player),
            Some(state),
        );
        self.award_custom_stat("play_record", 1);
        Some(Answer::Success)
    }
    /// `JukeboxBlock.useItemOn` on this client's level for the main hand:
    /// whether the jukebox at `pos` takes the click (`has_record` pops the
    /// disc out, or a `jukebox_playable` item goes in). The server does the
    /// rest, see `use_jukebox`.
    pub(super) fn jukebox_takes(&self, pos: [i32; 3], held: Option<&ItemStack>) -> bool {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if !self.is_jukebox(state) {
            return false;
        }
        self.jukebox_has_record(pos)
            || held.is_some_and(|stack| jukebox_playable(stack, self.items()).is_some())
    }
    /// A jukebox, or a content block templated on it.
    fn is_jukebox(&self, state: horizon_world::registry::BlockStateId) -> bool {
        let name = &self.res.facts().get(state).name;
        horizon_client::block_entity_types::factory_acts_as(name) == "minecraft:jukebox"
    }
    /// Start a local record and send its registry name to guests.
    fn start_song(&mut self, pos: [i32; 3], song: &str) {
        let Some(s) = self.items().songs.get(song).cloned() else {
            self.stop_sound(pos);
            return;
        };
        self.play_song(pos, &s);
        if self.audio.capture.is_some() {
            self.hub_outbox.songs.push((pos, Some(song.to_owned())));
        }
    }

    /// `LevelEventHandler.playJukeboxSong`: replace the sound at this position
    /// and show the description from the very same song.
    fn play_song(&mut self, pos: [i32; 3], s: &Song) {
        self.stop_sound(pos);
        let id = self.audio.play_jukebox_song(&s.sound, pos);
        self.jukebox_sounds.insert(
            (pos[0], pos[1], pos[2]),
            PlayingSong {
                id,
                // JukeboxSong.hasFinished includes one second of padding.
                ticks_left: s.length_ticks.saturating_add(20),
            },
        );
        let description =
            horizon_client::component::to_text(&s.description, &mut |k| Text::literal(k));
        // Hud.setNowPlaying: the overlay, said at once.
        let message = Text::translate("record.nowPlaying", &[description]);
        self.say_system_now(&message);
        self.titles.set_overlay(message, true);
        self.update_song_volumes();
        self.notify_record_playing(pos, true);
    }
    /// `LevelEventHandler.levelEvent` 1010: resolve against the current
    /// registry, not the one the client joined with. Unknown ids do nothing.
    pub(super) fn jukebox_song_event(&mut self, pos: [i32; 3], data: i32) {
        if let Some(remote) = &self.remote
            && let Some(song) = synced::resolve(&remote.registries, &self.items().songs, data)
        {
            self.play_song(pos, &song);
        }
    }
    /// `LevelEventHandler` 1011: `stopJukeboxSongAndNotifyNearby`.
    pub(super) fn jukebox_stop_event(&mut self, pos: [i32; 3]) {
        self.stop_sound(pos);
        self.notify_record_playing(pos, false);
    }
    /// The jukebox positions among the block entities of `column`.
    fn jukeboxes_in(&self, column: (i32, i32)) -> Vec<[i32; 3]> {
        let block_entities = &self.world.block_entities;
        block_entities
            .in_chunk(column)
            .filter(|p| matches!(block_entities.get(p), Some(BlockEntity::Jukebox(_))))
            .map(|&(x, y, z)| [x, y, z])
            .collect()
    }
    /// `JukeboxBlockEntity.setRemoved` on a client's level, for the jukeboxes
    /// of `column` as `LevelChunk.clearAllBlockEntities` lets them go (the
    /// column unloads, or a chunk packet replaces it): level event 1011 on
    /// this client, so each song stops and the parrots by it stop dancing.
    /// Nothing starts the song again when the column comes back: only level
    /// event 1010 does.
    pub(in crate::game) fn client_jukeboxes_removed(&mut self, column: (i32, i32)) {
        for pos in self.jukeboxes_in(column) {
            self.jukebox_stop_event(pos);
        }
    }
    /// `JukeboxBlockEntity.setRemoved` on a server, for the jukeboxes of the
    /// chunks that unload (`ServerLevel.unload` -> `clearAllBlockEntities`):
    /// `JUKEBOX_STOP_PLAY` at each and level event 1011 to the players around
    /// it, whether it played or not. The chunks were saved first, so the
    /// song a save keeps is untouched.
    pub(in crate::game) fn server_jukeboxes_unloaded(
        &mut self,
        chunks: &[std::sync::Arc<horizon_client::chunk::Chunk>],
    ) {
        for chunk in chunks {
            for pos in self.jukeboxes_in((chunk.x, chunk.z)) {
                // The chunk has left the world's map: its blocks are read from it.
                let state = chunk.block(pos[0] & 15, pos[1], pos[2] & 15);
                let at = BlockPos::new(pos[0], pos[1], pos[2]);
                self.level_events.push(LevelEvent::GameEvent {
                    pos: at,
                    event: "minecraft:jukebox_stop_play",
                    state: Some(state),
                    sourceless: true,
                });
                self.level_events.push(LevelEvent::LevelEvent {
                    id: 1011,
                    pos: at,
                    data: 0,
                    source: None,
                });
            }
        }
    }
    fn stop_sound(&mut self, pos: [i32; 3]) {
        if let Some(song) = self.jukebox_sounds.remove(&(pos[0], pos[1], pos[2])) {
            self.audio.stop_and_release(song.id);
        }
    }
    /// Level event 1011: the song ends, here and for the guests.
    fn stop_song(&mut self, pos: [i32; 3]) {
        self.stop_sound(pos);
        self.notify_record_playing(pos, false);
        if self.audio.capture.is_some() {
            self.hub_outbox.songs.push((pos, None));
        }
    }
    /// `JukeboxSongPlayer.stop` of a jukebox whose record left it, taken out by
    /// hand, pulled by a hopper or finished: the song stops and the
    /// `JUKEBOX_STOP_PLAY` vibration goes to the listeners around it. A broken
    /// jukebox is not this path: its removal posts the same event from the
    /// world's spill, so it must not post it here as well.
    fn stop_song_heard(&mut self, pos: [i32; 3]) {
        self.stop_song(pos);
        let state = self.world.block(pos[0], pos[1], pos[2]);
        self.post_block_game_event("minecraft:jukebox_stop_play", pos, None, Some(state));
    }

    /// `LevelEventHandler.notifyNearbyEntities` (level events 1010 and 1011):
    /// parrots within three blocks of the jukebox start or stop dancing.
    pub(super) fn notify_record_playing(&mut self, pos: [i32; 3], playing: bool) {
        let min = Vec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2]));
        let area = Aabb::new(min, min.add_vector(Vec3::new(1.0, 1.0, 1.0)))
            .inflate(Vec3::new(3.0, 3.0, 3.0));
        for m in self
            .mobs
            .iter_mut()
            .filter(|m| m.species() == Species::Parrot && m.bounds().intersects(area))
        {
            m.extra.party_jukebox = playing.then_some(pos);
        }
    }
    /// `popOutTheItem`: the disc above the jukebox, and the song stops. An
    /// empty slot pops nothing out (`if (!itemBeforePoppingOut.isEmpty())`),
    /// whatever the state says.
    fn eject_record(&mut self, pos: [i32; 3]) {
        let key = (pos[0], pos[1], pos[2]);
        let (record, was_playing) = match self.world.block_entities.get_mut(&key) {
            Some(BlockEntity::Jukebox(j)) => {
                if j.items[0].is_none() {
                    return;
                }
                let was_playing = j.playing;
                j.playing = false;
                j.song_clock_present = false;
                j.loaded_clock = false;
                j.ticks = 0;
                (j.items[0].take(), was_playing)
            }
            _ => return,
        };
        // `removeTheItem` -> `setTheItem(EMPTY)`: the block loses its record,
        // then the song stops.
        self.jukebox_record_changed(pos, false);
        // `JukeboxSongPlayer.stop` posts only while a song plays: a disc
        // taken out after its song ended is silent.
        if was_playing {
            self.stop_song_heard(pos);
        } else {
            self.stop_song(pos);
        }
        if let Some(record) = record {
            // `new ItemEntity` moves it with its own random.
            let block = BlockPos::new(pos[0], pos[1], pos[2]);
            let playlist =
                self.with_level_alone(|b, level, _| b.jukebox_is_in_playlist_mode(level, block));
            let at = horizon_world::level::removal::jukebox_pop_position(
                &mut self.world.random,
                block,
                playlist,
            );
            self.spawn_item_own(record, at, 10);
        }
        // Ejection may have invoked callbacks that removed or refilled the jukebox.
        let empty = self
            .jukebox(pos)
            .is_some_and(|j| j.record().is_none() && !j.playing);
        if !(empty && self.advance_playlist(pos, false)) && self.jukebox(pos).is_some() {
            self.jukebox_changed(pos);
        }
    }
    /// A broken jukebox stops its song (its disc drops with the contents).
    pub(super) fn jukebox_removed(&mut self, pos: [i32; 3]) {
        self.stop_song(pos);
    }
    /// `JukeboxBlockEntity.tryToAdvancePlaylist`: the next disc of the
    /// container above trades places with the record, if there is one, and
    /// plays. When no transferable disc remains, `replay` starts the record
    /// again (`replayCurrentSong`). Whether a song started.
    fn advance_playlist(&mut self, pos: [i32; 3], replay: bool) -> bool {
        let Some(chest_pos) = self.playlist_chest(pos) else {
            return false;
        };
        let key = (pos[0], pos[1], pos[2]);
        let chest_key = (chest_pos[0], chest_pos[1], chest_pos[2]);
        let Some(j) = self.jukebox(pos) else {
            return false;
        };
        let Some(BlockEntity::Chest(chest)) = self.world.block_entities.get(&chest_key) else {
            return false;
        };
        // A position below the first slot starts at it.
        let after = j.playlist_slot.and_then(|slot| usize::try_from(slot).ok());
        let next = next_playlist_disc(chest, j.record(), after, self.items(), |s| {
            self.quarantine_holds(s)
        });
        let Some((slot, song)) = next else {
            let song = j
                .record()
                .filter(|_| replay)
                .and_then(|record| song_of_record(record, self.items()))
                .filter(|song| self.items().songs.contains_key(song));
            if song.is_none() && j.playlist_slot.is_none() {
                return false;
            }
            let Some(BlockEntity::Jukebox(j)) = self.world.block_entities.get_mut(&key) else {
                return false;
            };
            j.playlist_slot = None;
            let Some(song) = song else {
                // No replay will call jukebox_changed to save the cleared position.
                self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
                return false;
            };
            j.ticks = 0;
            j.playing = true;
            j.song_clock_present = true;
            j.loaded_clock = false;
            self.start_song(pos, &song);
            self.jukebox_changed(pos);
            return true;
        };

        // Both slots were checked above. No callbacks run until both writes finish.
        let generation = self.world.block_entities.generation(&key);
        let mut record = j.record().cloned();
        let Some(BlockEntity::Chest(chest)) = self.world.block_entities.get_mut(&chest_key) else {
            unreachable!()
        };
        std::mem::swap(&mut chest[slot], &mut record);
        let Some(BlockEntity::Jukebox(j)) = self.world.block_entities.get_mut(&key) else {
            unreachable!()
        };
        j.items[0] = record.clone();
        j.ticks = 0;
        j.playing = true;
        j.song_clock_present = true;
        j.loaded_clock = false;
        j.playlist_slot = Some(slot as i32);
        if !self.jukebox_has_record(pos) {
            self.jukebox_record_changed(pos, true);
        }
        self.container_changed(chest_key);
        self.jukebox_entity_updated(chest_key);
        if self.world.block_entities.generation(&key) != generation || self.jukebox(pos).is_none() {
            return true;
        }
        self.jukebox_changed(pos);
        // ContentsChanged and neighbour updates may remove, replace or stop the
        // jukebox. Never publish the old overlay, parrot or LAN start event.
        if self.world.block_entities.generation(&key) == generation
            && self.jukebox_has_record(pos)
            && let Some(disc) = record.as_ref()
            && playlist_still_playing(self.jukebox(pos), slot as i32, disc)
            && self.items().songs.contains_key(&song)
        {
            self.start_song(pos, &song);
        }
        true
    }
    /// `JukeboxSongPlayer.tick` of the jukebox at `key`, while it plays. A
    /// silent one under a playlist container starts its next disc:
    /// `JukeboxBlock.getTicker` runs `tickWithRecord` (a disc that is not
    /// playing, `shouldLoop`) or `tickWithoutRecord`, which replays nothing.
    pub(super) fn tick_jukebox(&mut self, key: (i32, i32, i32)) {
        let pos = [key.0, key.1, key.2];
        let Some(j) = self.jukebox(pos) else {
            return;
        };
        if !j.playing {
            if j.record()
                .is_none_or(|record| jukebox_playable(record, self.items()).is_some())
            {
                self.advance_playlist(pos, self.jukebox_has_record(pos));
            }
            return;
        }
        let playing = match self.world.block_entities.get(&key) {
            Some(BlockEntity::Jukebox(j)) if j.playing => j.record().and_then(|r| {
                let song = song_of_record(r, self.items())?;
                Some((song, j.ticks, j.loaded_clock))
            }),
            _ => None,
        };
        let Some((song, ticks, loaded)) = playing else {
            return;
        };
        let Some(s) = self.items().songs.get(&song).cloned() else {
            return;
        };
        if s.finished(ticks) {
            if loaded {
                // `setSongWithoutPlaying` never adopted a clock past its song's
                // end: loading such a jukebox is silent, while a song that ends
                // here stops out loud.
                if let Some(BlockEntity::Jukebox(j)) = self.world.block_entities.get_mut(&key) {
                    j.playing = false;
                    j.song_clock_present = false;
                    j.loaded_clock = false;
                    j.ticks = 0;
                }
                return;
            }
            if self.advance_playlist(pos, true) {
                return;
            }
            if let Some(BlockEntity::Jukebox(j)) = self.world.block_entities.get_mut(&key) {
                j.playing = false;
                j.song_clock_present = false;
                j.loaded_clock = false;
                j.ticks = 0;
            }
            self.stop_song_heard(pos);
            self.jukebox_changed(pos);
            return;
        }
        if loaded {
            // The song a save kept goes on without its sound: vanilla starts
            // one only from `play` (level event 1010).
            if let Some(BlockEntity::Jukebox(j)) = self.world.block_entities.get_mut(&key) {
                j.loaded_clock = false;
            }
        } else if !self.jukebox_sounds.contains_key(&key) && ticks == 0 {
            self.start_song(pos, &song);
        }
        if ticks % 20 == 0 {
            // `JukeboxSongPlayer.tick`: `gameEvent(JUKEBOX_PLAY, pos,
            // Context.of(state))` every twenty ticks while a song plays, for
            // the sculk listeners and the allays around it.
            let state = self.world.block(pos[0], pos[1], pos[2]);
            self.post_block_game_event("minecraft:jukebox_play", pos, None, Some(state));
            let color = f64::from(self.world.random.next_int_bound(4).unwrap_or(0)) / 24.0;
            let at = [
                f64::from(pos[0]) + 0.5,
                f64::from(pos[1]) + f64::from(1.2_f32), // add(0.0, 1.2F, 0.0)
                f64::from(pos[2]) + 0.5,
            ];
            self.particles.add(
                &ParticleOptions::simple(ParticleType::Note),
                at,
                [color, 0.0, 0.0],
            );
        }
        if let Some(BlockEntity::Jukebox(j)) = self.world.block_entities.get_mut(&key) {
            j.ticks += 1;
        }
    }
    /// The remote level has no ticking jukebox of its own. Event 1011 can
    /// stop a song earlier; a registry replacement must not retime it.
    pub(super) fn tick_remote_songs(&mut self) {
        let mut ended = Vec::new();
        for (&(x, y, z), song) in &mut self.jukebox_sounds {
            song.ticks_left -= 1;
            if song.ticks_left <= 0 {
                ended.push([x, y, z]);
            }
        }
        for pos in ended {
            self.jukebox_stop_event(pos);
        }
    }

    /// Let go of songs that ended or whose jukebox stopped.
    pub(super) fn update_song_volumes(&mut self) {
        let remote = self.remote.is_some();
        self.jukebox_sounds.retain(|k, song| {
            // A missing sound file or muted channel must not cancel the
            // remote countdown: its expiry also stops nearby parrots dancing.
            let active = if remote {
                song.ticks_left > 0
            } else {
                self.audio.engine.is_active(song.id)
            };
            let playing = !remote
                && matches!(self.world.block_entities.get(k), Some(BlockEntity::Jukebox(j)) if j.playing);
            let keep = keeps_song(active, remote, playing);
            if !keep {
                self.audio.stop_and_release(song.id);
            }
            keep
        });
    }
}
/// The song a level event 1010's data names in the server's `jukebox_song`
/// registry (`Registry.get(int)`). A known-pack entry uses this name to find
/// its omitted definition. Unknown ids never select a local song.
fn jukebox_song_name(
    registries: Option<&horizon_protocol::registry::Dynamic>,
    id: i32,
) -> Option<String> {
    registries?
        .name("minecraft:jukebox_song", id)
        .map(str::to_owned)
}

/// Whether a jukebox song keeps playing: until it ends, and, in a level that
/// plays its own jukeboxes, while that jukebox plays. A server's client
/// stops it at level event 1011 (`LevelEventHandler.playingJukeboxSongs`).
fn keeps_song(active: bool, server_client: bool, jukebox_playing: bool) -> bool {
    active && (server_client || jukebox_playing)
}
/// The jukebox's redstone signal (15 while a song plays) and comparator output.
pub(super) fn jukebox_signals(
    world: &horizon_client::world::World,
    items: &horizon_client::items::Items,
    pos: BlockPos,
) -> Option<(i32, i32)> {
    match world.block_entities.get(&(pos.x, pos.y, pos.z)) {
        Some(BlockEntity::Jukebox(j)) => {
            let song = j.record().and_then(|r| song_of_record(r, items));
            let comparator = song
                .as_deref()
                .and_then(|s| items.songs.get(s).map(|song| song.comparator))
                .unwrap_or(0);
            // `JukeboxSongPlayer.isPlaying`, less a clock a save brought back
            // past its song's end: the first tick drops that one.
            let stale = j.loaded_clock
                && song
                    .as_deref()
                    .and_then(|s| items.songs.get(s))
                    .is_some_and(|s| s.finished(j.ticks));
            Some((if j.playing && !stale { 15 } else { 0 }, comparator))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{keeps_song, synced};
    use horizon_client::items::Song;
    use horizon_protocol::registry::Dynamic;
    use std::collections::HashMap;

    #[test]
    fn a_server_clients_jukebox_song_comes_from_level_event_1010() {
        let local = HashMap::from([(
            "minecraft:cat".to_owned(),
            Song {
                sound: "minecraft:music_disc.cat".to_owned(),
                length_ticks: 3700,
                comparator: 2,
                description: serde_json::json!({"translate": "jukebox_song.minecraft.cat"}),
            },
        )]);
        let mut registries = Dynamic::default();
        registries.registries.insert(
            "minecraft:jukebox_song".into(),
            ["minecraft:11", "minecraft:13", "minecraft:cat"]
                .map(|n| (n.to_owned(), None))
                .to_vec(),
        );
        assert_eq!(super::jukebox_song_name(None, 2), None);
        assert_eq!(
            super::jukebox_song_name(Some(&registries), 2).as_deref(),
            Some("minecraft:cat")
        );
        let resolve = |id| synced::resolve(&registries, &local, id);
        assert_eq!(resolve(2).unwrap().sound, "minecraft:music_disc.cat");
        assert!(resolve(0).is_none());
        assert!(resolve(3).is_none());
        assert!(resolve(-1).is_none());
        assert!(synced::resolve(&Dynamic::default(), &local, 2).is_none());
        // A server's client: on until the song ends (or level event 1011).
        assert!(keeps_song(true, true, false));
        assert!(!keeps_song(false, true, false));
        // A level that plays its own jukebox: also until the jukebox stops.
        assert!(keeps_song(true, false, true));
        assert!(!keeps_song(true, false, false));
    }
}

#[cfg(test)]
mod jukebox_play_tests {
    use super::*;

    /// A windowless game from the prepared resources with a jukebox at
    /// (0, 64, 0), a disc in hand and its song started, ticked `ticks` times:
    /// the game events it posted, in order. `None` without the resources.
    fn recorded_ticks(ticks: i32, eject: bool) -> Option<Vec<String>> {
        use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES")?);
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        // `World::set` writes into a resident chunk only.
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        let jukebox = game
            .pack
            .assets
            .registry
            .default_state("minecraft:jukebox")
            .unwrap();
        game.world.set(0, 64, 0, jukebox).unwrap();
        let disc = ItemStack::new("minecraft:music_disc_cat", 1);
        crate::game::dispense_fixture::start_recording();
        assert_eq!(
            game.use_jukebox(
                [0, 64, 0],
                jukebox,
                Some(&disc),
                horizon_world::level::UseBranch::ItemOn,
            ),
            Some(mod_api::InteractionResult::Success),
            "the disc goes in"
        );
        let insertion = crate::game::dispense_fixture::stop_recording();
        assert!(
            insertion
                .iter()
                .any(|line| line == "G 0,64,0 minecraft:block_change"),
            "using the jukebox must publish the insertion event: {insertion:?}"
        );
        if eject {
            crate::game::dispense_fixture::start_recording();
            game.eject_record([0, 64, 0]);
            let stopped = crate::game::dispense_fixture::stop_recording();
            assert!(
                stopped
                    .iter()
                    .any(|line| line == "G 0,64,0 minecraft:jukebox_stop_play"),
                "{stopped:?}"
            );
        }
        // Only observe ticks after insertion or ejection.
        crate::game::dispense_fixture::start_recording();
        for _ in 0..ticks {
            game.tick_jukebox((0, 64, 0));
        }
        Some(crate::game::dispense_fixture::stop_recording())
    }

    /// `JukeboxSongPlayer.tick` posts `JUKEBOX_PLAY` at the jukebox every
    /// `PLAY_EVENT_INTERVAL_TICKS` (20) ticks of a song, next to the note
    /// particle it already drew. Horizon drew the particle and kept the
    /// listeners deaf: a sculk sensor beside a playing jukebox never clicked.
    #[test]
    #[ignore = "daily"]
    fn a_playing_jukebox_posts_jukebox_play_every_twenty_ticks() {
        let Some(lines) = recorded_ticks(41, false) else {
            return;
        };
        let plays: Vec<&String> = lines
            .iter()
            .filter(|l| l.ends_with("minecraft:jukebox_play"))
            .collect();
        assert_eq!(
            plays,
            vec![
                &"G 0,64,0 minecraft:jukebox_play".to_owned(),
                &"G 0,64,0 minecraft:jukebox_play".to_owned(),
                &"G 0,64,0 minecraft:jukebox_play".to_owned(),
            ],
            "{lines:?}"
        );
        // The song is still playing after 41 ticks.
        assert!(
            !lines
                .iter()
                .any(|l| l.ends_with("minecraft:jukebox_stop_play")),
            "{lines:?}"
        );
    }

    /// After ejection even the next two play intervals must be silent.
    #[test]
    #[ignore = "daily"]
    fn a_stopped_jukebox_posts_no_play_event() {
        let Some(lines) = recorded_ticks(41, true) else {
            return;
        };
        assert!(
            !lines.iter().any(|l| l.ends_with("minecraft:jukebox_play")),
            "{lines:?}"
        );
    }
}

#[cfg(test)]
mod saved_song_clock_tests {
    use crate::game::native_entity_refs::tests::with_game;

    #[test]
    #[ignore = "daily"]
    fn actual_start_tick_stop_and_loaded_record_use_the_modeled_clock() {
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.build_registries();
            game.set_allow_commands(true);
            assert!(game.run_command("forceload add 0 0 15 15"));
            assert!(game.world.loaded(4, 4));
            assert!(game.run_command("setblock 4 199 4 stone"));
            assert!(game.run_command("setblock 4 200 4 jukebox"));
            let clock = game.world.game_time;
            let mut failures = Vec::new();
            let mut check = |label: &str, tag: &horizon_core::nbt::Tag, want: Option<i64>| {
                let got = tag.get("ticks_since_song_started").cloned();
                let want = want.map(horizon_core::nbt::Tag::Long);
                if got != want {
                    failures.push(format!("{label}: {got:?}, expected {want:?}"));
                }
            };
            let pos = [4, 200, 4];
            check(
                "actual empty Game writer",
                &game.block_entity_nbt(pos).unwrap(),
                None,
            );
            assert!(game.run_command("item replace block 4 200 4 container.0 with music_disc_cat[minecraft:custom_data={h032:1}]"));
            let j = game.jukebox(pos).unwrap();
            assert!(j.playing);
            assert_eq!(j.ticks, 0);
            assert_eq!(j.record().unwrap().count, 1);
            check(
                "actual start keeps zero Long",
                &game.block_entity_nbt(pos).unwrap(),
                Some(0),
            );
            game.tick_jukebox((4, 200, 4));
            assert_eq!(game.jukebox(pos).unwrap().ticks, 1);
            check(
                "actual tick keeps sole counter",
                &game.block_entity_nbt(pos).unwrap(),
                Some(1),
            );
            let before = game
                .block_entity_nbt(pos)
                .unwrap()
                .get("RecordItem")
                .cloned();
            assert!(before.is_some());
            game.jukebox_set_item(pos, None);
            let j = game.jukebox(pos).unwrap();
            assert!(!j.playing);
            assert_eq!(j.ticks, 0);
            assert!(j.record().is_none());
            let saved = game.block_entity_nbt(pos).unwrap();
            assert!(saved.get("RecordItem").is_none());
            check("actual stop removes clock", &saved, None);
            assert!(game.run_command("setblock 8 199 4 stone"));
            assert!(game.run_command("setblock 8 200 4 jukebox[has_record=true]{RecordItem:{id:\"minecraft:music_disc_cat\",count:1,components:{\"minecraft:custom_data\":{h032:1}}}}"));
            let j = game.jukebox([8, 200, 4]).unwrap();
            assert!(!j.playing, "a record without a clock does not play on load");
            assert_eq!(j.ticks, 0);
            let saved = game.block_entity_nbt([8, 200, 4]).unwrap();
            assert_eq!(
                saved.get("RecordItem"),
                before.as_ref(),
                "actual record/components preserved"
            );
            check("actual loaded record without clock", &saved, None);
            assert_eq!(
                game.world.game_time, clock,
                "no scene ticks in this caller test; registered runtime progress is separately paired"
            );
            assert!(
                failures.is_empty(),
                "actual Game saved song-clock mismatches: {failures:?}"
            );
        });
    }
}

#[cfg(test)]
mod jukebox_component_tests {
    use super::*;
    use crate::game::game_tests::tests::server_game;
    use horizon_core::nbt::Tag;
    use horizon_core::position::BlockPos;

    fn comparator(game: &mut super::Game<'_>, stack: ItemStack) -> i32 {
        let key = (8, 64, 8);
        game.world.block_entities.insert(
            key,
            BlockEntity::Jukebox(Jukebox {
                items: [Some(stack)],
                ticks: 0,
                song_clock_present: true,
                playing: true,
                loaded_clock: false,
                playlist_slot: None,
            }),
        );
        jukebox_signals(
            &game.world,
            game.items(),
            BlockPos::new(key.0, key.1, key.2),
        )
        .unwrap()
        .1
    }

    #[test]
    #[ignore = "daily"]
    fn a_jukebox_reads_the_discs_own_jukebox_component() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let cat = game.items().songs.get("minecraft:cat").unwrap().comparator;
        assert_eq!(
            comparator(&mut game, ItemStack::new("minecraft:music_disc_cat", 1)),
            cat,
            "the item's default song"
        );

        let mut removed = ItemStack::new("minecraft:music_disc_cat", 1);
        removed.data_mut().set_other(
            "!minecraft:jukebox_playable",
            Some(Tag::Compound(Default::default())),
        );
        assert_eq!(
            comparator(&mut game, removed),
            0,
            "a removed playable component names no song"
        );

        let mut other = ItemStack::new("minecraft:stone", 1);
        other.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::String("minecraft:cat".into())),
        );
        assert_eq!(
            comparator(&mut game, other),
            cat,
            "the stack's own component names the song"
        );
    }

    /// `JukeboxBlock.useItemOn` asks the stack for `JUKEBOX_PLAYABLE`: a disc
    /// whose component was removed is not taken, any item given one is.
    #[test]
    #[ignore = "daily"]
    fn a_jukebox_takes_what_the_stacks_component_makes_playable() {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:jukebox")
            .unwrap();
        game.world.set(8, 64, 8, state).unwrap();
        let takes =
            |game: &super::Game<'_>, stack: ItemStack| game.jukebox_takes([8, 64, 8], Some(&stack));
        assert!(takes(&game, ItemStack::new("minecraft:music_disc_cat", 1)));
        assert!(!takes(&game, ItemStack::new("minecraft:stone", 1)));
        let mut removed = ItemStack::new("minecraft:music_disc_cat", 1);
        removed.data_mut().set_other(
            "!minecraft:jukebox_playable",
            Some(Tag::Compound(Default::default())),
        );
        assert!(
            !takes(&game, removed),
            "a removed component is not playable"
        );
        let mut stone = ItemStack::new("minecraft:stone", 1);
        stone.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::String("minecraft:cat".into())),
        );
        assert!(
            takes(&game, stone),
            "the stack's own component makes it playable"
        );
    }
}

#[cfg(test)]
#[path = "jukebox/tests.rs"]
mod jukebox_tests;

#[cfg(test)]
mod block_change_tests {
    use super::*;
    use crate::game::{Audio, Options, Progress, Settings, load_resources};
    use horizon_client::chunk::Chunk;
    use std::sync::Arc;

    /// `JukeboxBlockEntity.notifyItemChangedInJukebox`: the disc coming or
    /// going posts `block_change` at the box, so sculk sensors hear it.
    #[test]
    #[ignore = "daily"]
    fn a_disc_change_posts_block_change() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let jukebox = game
            .pack
            .assets
            .registry
            .default_state("minecraft:jukebox")
            .unwrap();
        game.world.set(2, 4, 3, jukebox).unwrap();
        super::super::sculk::TEST_POSTED_EVENTS
            .with(|events| *events.borrow_mut() = Some(Vec::new()));
        game.set_has_record([2, 4, 3], true);
        super::super::sculk::TEST_POSTED_EVENTS.with(|events| {
            assert!(
                events.borrow().as_ref().unwrap().contains(&(
                    "minecraft:block_change",
                    [2.5, 4.5, 3.5],
                    None
                )),
                "{:?}",
                events.borrow()
            );
        });
        // #15320: `JukeboxBlock.setPlacedBy` sets the state alone; the
        // placement's `block_place` is the only event.
        game.world.set(2, 4, 5, jukebox).unwrap();
        super::super::sculk::TEST_POSTED_EVENTS
            .with(|events| *events.borrow_mut() = Some(Vec::new()));
        game.set_has_record_notify([2, 4, 5], true, false);
        let with_record = game.world.block(2, 4, 5);
        assert_ne!(with_record, jukebox, "the state still turns has_record on");
        super::super::sculk::TEST_POSTED_EVENTS.with(|events| {
            assert_eq!(events.borrow().as_ref().unwrap(), &[], "nothing posted");
        });
    }
}
