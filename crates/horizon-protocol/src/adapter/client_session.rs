//! One connection from a client of an older release to a Horizon server: [`super::Session`] run the other
//! way. What the client sends is renumbered to the pinned ids before the server
//! reads it; what the server sends is renumbered to the client's, registry ids included, with a stand-in
//! ([`ids::Substitutes`]) for a block, item, entity, particle or sound the client's version lacks.
//!
//! This layer maps ids; the world packets whose layout changed between 26.2 and the pinned release are
//! written in 26.2's layout by [`world`]. Serverbound, 26.2's `accept_teleportation`, `player_action` and
//! `swing` are read as 26.3's (the mirror of `translate`'s writers); other packets whose layout changed
//! still pass in the pinned layout.
//!
//! The states change where vanilla's server-side `Connection` switches its codecs, after the handshake the
//! server read itself: `login_acknowledged` and `login_finished` move each direction to configuration,
//! `finish_configuration` to play, and `configuration_acknowledged` / `start_configuration` back.
use std::{
    cell::Cell,
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI32, AtomicU8, Ordering},
    },
};

mod env_attributes;
mod layouts;
mod step_1_20_6;
mod step_1_21_1;
mod step_1_21_10;
mod step_1_21_11;
mod step_1_21_3;
mod step_1_21_4;
mod step_1_21_5;
mod step_1_21_6;
mod step_1_21_8;
mod step_26_1;
mod step_26_3;
mod sync_registries;
mod synced;
mod texts;
pub(super) use synced::{CAT_VARIANTS_1_20_5, FROG_VARIANTS_1_20_5};
pub(crate) mod text_down;
mod world;

use super::{
    ServerVersion,
    ids::{self, Ids, Way, down_or_substitute},
    layout_26_2,
    pinned_ids::entity_type::EXPERIENCE_ORB,
    stand_in,
    translate::{packet_ids_entity::FALLING_BLOCK, swing_id},
};
use crate::{
    Result, State,
    buf::{Codec, Reader, Writer},
    entity_data::{Value, serializer},
    ids as packet_ids,
    packets::{configuration, play},
};
use layouts::{layout_then_ids, sign_update_up};

fn to_u8(state: State) -> u8 {
    match state {
        State::Handshake => 0,
        State::Status => 1,
        State::Login => 2,
        State::Configuration => 3,
        State::Play => 4,
    }
}
fn from_u8(v: u8) -> State {
    match v {
        1 => State::Status,
        2 => State::Login,
        3 => State::Configuration,
        4 => State::Play,
        _ => State::Handshake,
    }
}

/// Shared by a connection's reader and writer.
pub struct ClientSession {
    pub version: ServerVersion,
    /// What the client sends.
    reading: AtomicU8,
    /// What the server sends.
    writing: AtomicU8,
    /// Where the client last said or was told it is, for the place 26.3's `accept_teleportation` states and
    /// 26.2's leaves out.
    place: Mutex<Place>,
    /// Teleports (`player_position`) sent and not yet accepted, oldest first.
    teleports: Mutex<VecDeque<Teleport>>,
    /// The entities the client was sent, by network id: their pinned type and UUID, for the older
    /// releases' entity data and 26.1's spectating by UUID.
    entities: Mutex<HashMap<i32, (i32, u128)>>,
    /// Up to 1.21.4, per horse-like entity: its flags byte without the saddle bit, and whether it is saddled (26.3
    /// sends the saddle as an equipment slot, those clients read a bit of the flags).
    horse_saddles: Mutex<HashMap<i32, (i8, bool)>>,
    /// The hotbar slot the client holds (0..=8), for the swap a 1.21.3 client's `pick_item` becomes.
    held: AtomicU8,
    /// Pinned ids -> the client's of the synchronised registries that lost entries its release lacks
    /// (synced.rs).
    synced: Mutex<Arc<synced::IdMaps>>,
    /// The client's global biome palette width (`Mth.ceillog2` of the biomes its registry data held), for the
    /// per-quart containers `step_26_3` cuts 26.4's back to.
    biome_bits: AtomicU8,
    /// Where the client said it is in its last `accept_teleportation`, until its next move: an older
    /// client follows the accept with a `move_player_pos_rot` to the same place, which 26.3's accept
    /// (it carries the place) made redundant, and which counts as the tick's move on the server. Other
    /// packets (a keep-alive answer, a swing) may come between them.
    accepted: Mutex<Option<(Place, i32)>>,
    /// A client through 1.21.4 is told an experience orb's value by its own packet (`add_experience_orb`): the
    /// orb's add waits here for the entity data that carries the value (the one state a packet leaves for the
    /// next).
    orb: Mutex<Option<play::AddEntity>>,
    /// The player's own push, held for the `explode` that follows it: clients through 26.3 have no
    /// `add_entity_motion` and take that push from the explosion itself. Any other packet sends it on
    /// first ([`Self::clientbound_with_push`]).
    push: Mutex<Option<[f64; 3]>>,
    /// The player's entity id, from `login`.
    player: AtomicI32,
    /// Other entities' data packets passed while the orb waits ([`ORB_LOOKAHEAD`]).
    orb_passed: AtomicU8,
    /// A packet to pass on after the one just translated ([`Self::next_serverbound`]).
    pending: Mutex<Option<(i32, Vec<u8>)>>,
    /// The item tags that hold no item the client has, as of the last `update_tags`.
    empty_item_tags: Mutex<HashSet<String>>,
    /// The container id of the open brewing stand menu, or -1: 26.3's menu has four data slots (brew time,
    /// fuel, total brew time, total fuel), every older release's two; the client fails on the other two.
    brewing: AtomicI32,
    /// The container id of the open enchanting table menu, or -1: its data slots 4 to 6 hold enchantment ids.
    enchanting: AtomicI32,
    /// The container id of the open jukebox menu, or -1: a client before 26.4 has it as a chest, which takes
    /// no data slot.
    jukebox: AtomicI32,
}

/// The other entities' data packets an orb waits past for its own; the next shows it with the value 0.
const ORB_LOOKAHEAD: u8 = 8;

/// `minecraft:brewing_stand` in the pinned `minecraft:menu` registry.
const BREWING_STAND_MENU: i32 = 12;
/// `minecraft:generic_9x3` in the pinned `minecraft:menu` registry.
const CHEST_MENU: i32 = 2;
/// `minecraft:jukebox` in the pinned `minecraft:menu` registry, new in 26.4.
const JUKEBOX_MENU: i32 = 8;
/// `minecraft:enchantment` in the pinned `minecraft:menu` registry.
const ENCHANTMENT_MENU: i32 = 14;

/// A position, yaw and pitch.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Place {
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
}

/// Teleports kept waiting for an accept; older ones are folded into the place.
const MAX_PENDING_TELEPORTS: usize = 64;

/// A `player_position` the server sent.
#[derive(Clone, Copy, Debug)]
struct Teleport {
    id: i32,
    to: Place,
    relatives: i32,
    /// A 1.21.2/1.21.3 client's echo of it was dropped ([`ClientSession::echo_before_accept`]).
    echoed: Option<(f32, f32)>,
}

impl Teleport {
    /// Where a client at `from` is once it took this teleport, as `LocalPlayer` applies
    /// `ClientboundPlayerPositionPacket`'s relative flags.
    fn applied(&self, from: Place) -> Place {
        use play::relative as rel;
        let pick = |bit: i32, base: f64, v: f64| {
            if self.relatives & bit != 0 {
                base + v
            } else {
                v
            }
        };
        let angle = |bit: i32, base: f32, v: f32| {
            if self.relatives & bit != 0 {
                base + v
            } else {
                v
            }
        };
        // A dropped echo was the last word on the client's look.
        let (yaw, pitch) = self.echoed.unwrap_or_else(|| {
            (
                angle(rel::Y_ROT, from.yaw, self.to.yaw),
                angle(rel::X_ROT, from.pitch, self.to.pitch).clamp(-90.0, 90.0),
            )
        });
        Place {
            position: [
                pick(rel::X, from.position[0], self.to.position[0]),
                pick(rel::Y, from.position[1], self.to.position[1]),
                pick(rel::Z, from.position[2], self.to.position[2]),
            ],
            yaw,
            pitch,
        }
    }
}

thread_local! {
    /// The client's ids while [`ClientSession::older_layout_down`] runs: its steps re-read payloads already in them.
    static CLIENT_IDS: Cell<Option<&'static Ids>> = const { Cell::new(None) };
}

/// Restores the previous client ids when dropped.
struct ClientIds(Option<&'static Ids>);
impl Drop for ClientIds {
    fn drop(&mut self) {
        CLIENT_IDS.set(self.0);
    }
}

/// Runs `read` on a payload the renumbering already wrote in the client's ids, reading them as the pinned ones
/// (a particle's data, say, is chosen by its pinned id).
pub(super) fn read_in_client_ids<T>(read: impl FnOnce() -> Result<T>) -> Result<T> {
    let _guard = CLIENT_IDS.get().map(|ids| ids::renumbering(ids, Way::Up));
    // Its synchronised registry ids too, which [`write_in_client_ids`] renumbers again.
    let _synced = ids::synced_writing().map(ids::synced_reading);
    read()
}

/// Runs `write`, writing pinned ids as the client's again (the other half of [`read_in_client_ids`]).
pub(super) fn write_in_client_ids(write: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let _guard = CLIENT_IDS.get().map(|ids| ids::renumbering(ids, Way::Down));
    let mut w = Writer::new();
    write(&mut w);
    w.data
}

impl ClientSession {
    /// A session already in play both ways, as a play connection's is, for tests.
    #[cfg(test)]
    pub(crate) fn in_play(version: ServerVersion) -> Self {
        let session = Self::new(version);
        session.reading.store(to_u8(State::Play), Ordering::Release);
        session.writing.store(to_u8(State::Play), Ordering::Release);
        session
    }

    /// A client whose login handshake stated `version`'s protocol: both directions are in login.
    pub fn new(version: ServerVersion) -> Self {
        Self {
            version,
            reading: AtomicU8::new(to_u8(State::Login)),
            writing: AtomicU8::new(to_u8(State::Login)),
            place: Mutex::new(Place::default()),
            teleports: Mutex::new(VecDeque::new()),
            entities: Mutex::new(HashMap::new()),
            horse_saddles: Mutex::new(HashMap::new()),
            held: AtomicU8::new(0),
            synced: Mutex::new(Arc::default()),
            biome_bits: AtomicU8::new(1),
            accepted: Mutex::new(None),
            orb: Mutex::new(None),
            push: Mutex::new(None),
            player: AtomicI32::new(-1),
            orb_passed: AtomicU8::new(0),
            pending: Mutex::new(None),
            empty_item_tags: Mutex::new(HashSet::new()),
            brewing: AtomicI32::new(-1),
            enchanting: AtomicI32::new(-1),
            jukebox: AtomicI32::new(-1),
        }
    }

    /// Notes the item tags the client's release leaves empty (`update_tags`, pinned ids).
    fn note_item_tags(&self, state: State, id: i32, payload: &[u8]) -> Result<()> {
        use packet_ids::{configuration::clientbound as cfg, play::clientbound as cb};
        let Some(ids) = self.version.ids() else {
            return Ok(());
        };
        let registries = match (state, id) {
            (State::Configuration, cfg::UPDATE_TAGS) => {
                match configuration::Clientbound::decode(id, payload)? {
                    configuration::Clientbound::UpdateTags(t) => t.registries,
                    _ => return Ok(()),
                }
            }
            (State::Play, cb::UPDATE_TAGS) => match play::Clientbound::decode(id, payload)? {
                play::Clientbound::UpdateTags(t) => t.registries,
                _ => return Ok(()),
            },
            _ => return Ok(()),
        };
        let remap = ids.by_registry("minecraft:item");
        *self
            .empty_item_tags
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = registries
            .iter()
            .filter(|r| r.registry == "minecraft:item")
            .flat_map(|r| &r.tags)
            .filter(|t| !t.ids.iter().any(|&i| remap.down(i).is_some()))
            .map(|t| t.name.clone())
            .collect();
        Ok(())
    }

    /// A recipe book packet without the entries whose craftable-filter ingredient is a tag the client has
    /// nothing in (1.21.2 and 1.21.3 crash on an empty ingredient): `Some(None)` when nothing is left to send,
    /// `None` when the packet goes as it is.
    fn book_without_empty_tags(
        &self,
        state: State,
        id: i32,
        payload: &[u8],
    ) -> Result<Option<Option<Vec<u8>>>> {
        use crate::packets::recipes::HolderSet;
        if state != State::Play || id != packet_ids::play::clientbound::RECIPE_BOOK_ADD {
            return Ok(None);
        }
        let empty = self
            .empty_item_tags
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if empty.is_empty() {
            return Ok(None);
        }
        let mut p = play::Clientbound::decode(id, payload)?;
        let play::Clientbound::RecipeBookAdd(a) = &mut p else {
            return Ok(None);
        };
        let before = a.entries.len();
        a.entries.retain(|e| {
            !e.requirements
                .iter()
                .flatten()
                .any(|s| matches!(s, HolderSet::Tag(name) if empty.contains(name)))
        });
        if a.entries.len() == before {
            return Ok(None);
        }
        Ok(Some(
            (a.replace || !a.entries.is_empty()).then(|| strip_id(p.encode())),
        ))
    }

    /// Follows the open menu and leaves out the brewing stand's data slots 2 and 3 (its totals, new in 26.3):
    /// an older client's `BrewingStandMenu` has two (`SimpleContainerData(2)`) and drops the connection on a
    /// third. The jukebox menu's one is left out too ([`Self::jukebox`]). `false` when the packet is not sent.
    fn menu_data_fits(&self, id: i32, payload: &[u8]) -> Result<bool> {
        use packet_ids::play::clientbound as cb;
        match id {
            cb::OPEN_SCREEN => {
                let mut r = Reader::new(payload);
                let container = r.varint()?;
                let menu = r.varint()?;
                let open = if menu == BREWING_STAND_MENU {
                    container
                } else {
                    -1
                };
                self.brewing.store(open, Ordering::Release);
                self.jukebox.store(
                    if menu == JUKEBOX_MENU { container } else { -1 },
                    Ordering::Release,
                );
                self.enchanting.store(
                    if menu == ENCHANTMENT_MENU {
                        container
                    } else {
                        -1
                    },
                    Ordering::Release,
                );
            }
            cb::CONTAINER_SET_DATA => {
                let mut r = Reader::new(payload);
                let container = r.varint()?;
                let slot = r.i16()?;
                if container == self.brewing.load(Ordering::Acquire)
                    && slot >= 2
                    && self.version.at_most(ServerVersion::V26_2)
                {
                    return Ok(false);
                }
                if container == self.jukebox.load(Ordering::Acquire) {
                    return Ok(false);
                }
            }
            _ => {}
        }
        Ok(true)
    }

    /// A client before 1.21.2 has no `client_tick_end`; it sends at most one movement per tick, so the end of
    /// its tick follows each movement (the server allows one movement per client tick).
    fn tick_ended(&self) {
        if self.version.at_most(ServerVersion::V1_21_1) {
            *self.pending.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((packet_ids::play::serverbound::CLIENT_TICK_END, Vec::new()));
        }
    }

    /// A packet the translation of the last one added after it: the server reads it next.
    pub fn next_serverbound(&self) -> Option<(i32, Vec<u8>)> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }
    fn hold(&self, slot: i32) {
        if let Ok(slot @ 0..=8) = u8::try_from(slot) {
            self.held.store(slot, Ordering::Release);
        }
    }

    /// A 1.21.3 (or older) client's `pick_item`: it found the picked block's item at `slot` of its inventory and
    /// asks for it in its hand. 26.3 has no such packet (its client names the block or entity instead), so it
    /// becomes the swap of that slot with the held hotbar slot, a `container_click` on the inventory. Its state id
    /// is 0: the server applies the click and sends the inventory's full state back.
    fn pick_item(&self, payload: &[u8]) -> Result<Option<(i32, Vec<u8>)>> {
        let slot = Reader::new(payload).varint()?;
        // Inventory index to the inventory menu's slot: the hotbar (0..=8) is 36..=44, the rest 9..=35 alike.
        let slot = match slot {
            0..=8 => slot + 36,
            9..=35 => slot,
            _ => return Ok(None),
        };
        let held = self.held.load(Ordering::Acquire);
        if slot == 36 + i32::from(held) {
            return Ok(None);
        }
        let click = play::Serverbound::ContainerClick(play::ContainerClick {
            container: 0,
            state: 0,
            slot: slot as i16,
            button: held as i8,
            input: 2,
            changed: Vec::new(),
            carried: None,
        });
        Ok(Some((
            packet_ids::play::serverbound::CONTAINER_CLICK,
            strip_id(click.encode()),
        )))
    }

    pub fn reading(&self) -> State {
        from_u8(self.reading.load(Ordering::Acquire))
    }
    pub fn writing(&self) -> State {
        from_u8(self.writing.load(Ordering::Acquire))
    }

    /// Map an incoming id and advance the read state on the client's acknowledgement.
    fn serverbound_id(&self, state: State, id: i32) -> Option<i32> {
        use packet_ids::{configuration::serverbound as cfg, login::serverbound as login};
        let pinned = self.version.serverbound_id_up(state, id)?;
        let next = match (state, pinned) {
            (State::Login, login::LOGIN_ACKNOWLEDGED) => State::Configuration,
            (State::Configuration, cfg::FINISH_CONFIGURATION) => State::Play,
            (State::Play, packet_ids::play::serverbound::CONFIGURATION_ACKNOWLEDGED) => {
                State::Configuration
            }
            _ => state,
        };
        self.reading.store(to_u8(next), Ordering::Release);
        Some(pinned)
    }

    /// A packet the client sent, with the id the pinned version knows it by. `None` drops it: the pinned
    /// version has no such packet.
    pub fn serverbound(&self, id: i32, payload: Vec<u8>) -> Result<Option<(i32, Vec<u8>)>> {
        let state = self.reading();
        if self.version == ServerVersion::V26_4 {
            return self.serverbound_26_4(state, id, payload);
        }
        // 26.3's punch took over the older swing of the main hand; an off-hand swing has no packet there.
        // 26.3 itself has its spectator_action at 26.2's swing id.
        if state == State::Play
            && self.version.at_most(ServerVersion::V26_2)
            && id == swing_id(self.version)
        {
            let hand = Reader::new(&payload).varint()?;
            return Ok((hand == 0).then_some((packet_ids::play::serverbound::PUNCH, Vec::new())));
        }
        if state == State::Play && Some(id) == old_pick_item_id(self.version) {
            return self.pick_item(&payload);
        }
        let Some(pinned) = self.serverbound_id(state, id) else {
            return Ok(None);
        };
        // The stacks it names carry its own synchronised registry ids (enchantments, trims, banner patterns,
        // painting variants): read as the pinned ones.
        let maps = self
            .synced
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let _synced = (!maps.is_empty()).then(|| ids::synced_reading(maps));
        let Some((pinned, payload)) = self.older_layout_up(state, pinned, payload)? else {
            return Ok(None);
        };
        use packet_ids::play::serverbound as sb;
        if (state, pinned) == (State::Play, sb::MOVE_PLAYER_POS_ROT)
            && self.version == ServerVersion::V1_21_3
            && self.echo_before_accept(&payload)
        {
            return Ok(None);
        }
        // The first move after an accept is its echo or shows that none is coming (the client sends the echo
        // before its next tick's move): either way the accepted place is done with.
        if state == State::Play
            && matches!(
                pinned,
                sb::MOVE_PLAYER_POS | sb::MOVE_PLAYER_POS_ROT | sb::MOVE_PLAYER_ROT
            )
        {
            let accepted = self
                .accepted
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if pinned == sb::MOVE_PLAYER_POS_ROT
                && accepted.is_some_and(|(at, relatives)| is_echo(&payload, at, relatives))
            {
                return Ok(None);
            }
        }
        let payload = match (state, pinned) {
            (State::Configuration, packet_ids::configuration::serverbound::SELECT_KNOWN_PACKS)
                if synced::own_core_pack(self.version) =>
            {
                synced::core_pack_up(self.version, &payload)?
            }
            // From 26.3 the accept already includes the position and rotation, with no move echo.
            (State::Play, sb::ACCEPT_TELEPORTATION)
                if self.version.at_most(ServerVersion::V26_2) =>
            {
                let (accept, relatives) = self.accept_teleport(&payload)?;
                // 1.21.2/1.21.3 sent the echo before the accept (echo_before_accept).
                if self.version != ServerVersion::V1_21_3 {
                    *self.accepted.lock().unwrap_or_else(|e| e.into_inner()) = Some((
                        *self.place.lock().unwrap_or_else(|e| e.into_inner()),
                        relatives,
                    ));
                }
                accept
            }
            // 26.3 inserted CHANGE_DESTROY_DIRECTION at 1 (26.2's actions past 0 are one up), and 26.4
            // inserted CANCEL_USE_ITEM at 7 (26.3's SWAP_ITEM_WITH_OFFHAND and STAB are one up).
            (State::Play, sb::PLAYER_ACTION) => {
                let mut r = Reader::new(&payload);
                let mut action = r.varint()?;
                if self.version.at_most(ServerVersion::V26_2) && action != 0 {
                    action = action.wrapping_add(1);
                }
                if action >= 7 {
                    action = action.wrapping_add(1);
                }
                let mut w = Writer::new();
                w.varint(action);
                w.bytes(r.rest());
                w.data
            }
            // 26.4.1 named a game rule by registry id; the client names it by identifier.
            (State::Play, sb::SET_GAME_RULE) => super::translate::game_rule_up(&payload)?,
            (State::Play, sb::SET_CARRIED_ITEM) => {
                self.hold(i32::from(Reader::new(&payload).i16()?));
                payload
            }
            (State::Play, sb::MOVE_PLAYER_POS | sb::MOVE_PLAYER_POS_ROT | sb::MOVE_PLAYER_ROT) => {
                self.moved(pinned, &payload)?;
                self.tick_ended();
                payload
            }
            (State::Play, sb::MOVE_PLAYER_STATUS_ONLY) => {
                self.tick_ended();
                payload
            }
            // A 26.3 client already sends the side after the lines.
            (State::Play, sb::SIGN_UPDATE) if self.version.at_most(ServerVersion::V26_2) => {
                sign_update_up(&payload)?
            }
            _ => payload,
        };
        let Some(ids) = self.version.ids() else {
            return Ok(Some((pinned, payload)));
        };
        let payload = match (state, pinned) {
            // The stacks a client names carry its item and component ids.
            (State::Play, sb::SET_CREATIVE_MODE_SLOT | sb::CONTAINER_CLICK) => {
                let p = {
                    let _up = ids::renumbering(ids, Way::Up);
                    // A creative client hands stacks back whole: its stand-ins become the real items.
                    let _restoring =
                        (pinned == sb::SET_CREATIVE_MODE_SLOT).then(stand_in::Restoring::start);
                    play::Serverbound::decode(pinned, &payload)?
                };
                strip_id(p.encode())
            }
            _ => payload,
        };
        Ok(Some((pinned, payload)))
    }

    /// A 26.4 client's packet: the pinned layout, but for the game rule and the core pack it names.
    fn serverbound_26_4(
        &self,
        state: State,
        id: i32,
        payload: Vec<u8>,
    ) -> Result<Option<(i32, Vec<u8>)>> {
        use packet_ids::configuration::serverbound as cfg;
        let Some(pinned) = self.serverbound_id(state, id) else {
            return Ok(None);
        };
        let payload = match (state, pinned) {
            (State::Configuration, cfg::SELECT_KNOWN_PACKS) => {
                synced::core_pack_up(self.version, &payload)?
            }
            (State::Play, packet_ids::play::serverbound::SET_GAME_RULE) => {
                super::translate::game_rule_up(&payload)?
            }
            _ => payload,
        };
        Ok(Some((pinned, payload)))
    }

    /// A packet for a 26.4 client: the pinned layout, but for the core pack the server names.
    fn clientbound_26_4(&self, state: State, id: i32, payload: &[u8]) -> Result<Option<Vec<u8>>> {
        let Some(mapped) = self.version.clientbound_id_down(state, id) else {
            return Ok(None);
        };
        let payload = match (state, id) {
            (State::Configuration, packet_ids::configuration::clientbound::SELECT_KNOWN_PACKS) => {
                synced::core_pack_down(self.version, payload)?
            }
            _ => payload.to_vec(),
        };
        let mut w = Writer::new();
        w.varint(mapped);
        w.bytes(&payload);
        Ok(Some(w.data))
    }

    /// A packet body (VarInt id + payload) the server sends, as the client numbers it. `None`: the client
    /// has no such packet, or nothing it could show for what the packet names, so nothing is sent. A packet
    /// that becomes several (a wooden boat, 1.21.1 and older) gives only the first here: the connection uses
    /// [`Self::clientbound_all`].
    pub fn clientbound(&self, body: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(self.translate(body)?.0)
    }

    /// Every body a packet becomes for the client, in the order to send them: empty when [`Self::clientbound`]
    /// would give `None` and nothing came with it, the one body for most packets, and for a packet that brings
    /// another (a boat's wood in entity data) the other after it.
    pub fn clientbound_all(&self, body: &[u8]) -> Result<Vec<Vec<u8>>> {
        let (first, rest) = self.translate(body)?;
        Ok(first.into_iter().chain(rest).collect())
    }

    fn translate(&self, body: &[u8]) -> Result<(Option<Vec<u8>>, Vec<Vec<u8>>)> {
        let state = self.writing();
        self.clientbound_with_push(state, body).map_err(|e| {
            let id = Reader::new(body).varint().unwrap_or(-1);
            crate::Error::new(format!(
                "{e} (packet {id} in {state:?} for a {} client)",
                self.version.name()
            ))
        })
    }

    /// [`Self::clientbound_with_extras`] after the push of an explosion. A client through 26.3 takes the
    /// player's own push from the `explode` right behind it, so it waits for that packet. If another
    /// one comes, or the explosion is not sent to this client, the push goes ahead of it as the motion
    /// packet those releases have, `set_entity_motion`.
    fn clientbound_with_push(
        &self,
        state: State,
        body: &[u8],
    ) -> Result<(Option<Vec<u8>>, Vec<Vec<u8>>)> {
        use packet_ids::play::clientbound as cb;
        if state != State::Play || !self.version.at_most(ServerVersion::V26_3) {
            return self.clientbound_with_extras(state, body);
        }
        let mut r = Reader::new(body);
        let id = r.varint()?;
        let take = || self.push.lock().unwrap_or_else(|e| e.into_inner()).take();
        let motion = |push: [f64; 3]| {
            let packet = play::Clientbound::SetEntityMotion(play::SetEntityMotion {
                id: self.player.load(Ordering::Acquire),
                velocity: push,
            });
            self.clientbound_with_extras(state, &packet.encode())
        };
        let mut sent = Vec::new();
        let mut add = |(first, rest): (Option<Vec<u8>>, Vec<Vec<u8>>)| {
            sent.extend(first);
            sent.extend(rest);
        };
        if id == cb::ADD_ENTITY_MOTION {
            let p = play::AddEntityMotion::read(&mut Reader::new(r.rest()))?;
            if let Some(old) = take() {
                add(motion(old)?);
            }
            if p.id == self.player.load(Ordering::Acquire) {
                *self.push.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.impulse);
            } else {
                let other = play::Clientbound::SetEntityMotion(play::SetEntityMotion {
                    id: p.id,
                    velocity: p.impulse,
                });
                add(self.clientbound_with_extras(state, &other.encode())?);
            }
        } else {
            // A new player entity: the push was for the old one.
            if matches!(id, cb::LOGIN | cb::RESPAWN | cb::START_CONFIGURATION) {
                take();
            }
            if id == cb::LOGIN {
                self.player.store(r.i32()?, Ordering::Release);
            }
            if id != cb::EXPLODE
                && let Some(push) = take()
            {
                add(motion(push)?);
            }
            let next = self.clientbound_with_extras(state, body)?;
            // Still held: the explosion did not take it.
            if let Some(push) = take() {
                add(motion(push)?);
            }
            add(next);
        }
        let mut sent = sent.into_iter();
        Ok((sent.next(), sent.collect()))
    }

    /// [`Self::clientbound_in`], for the packets that become several or wait for another: a wooden boat (1.21.1
    /// and older) and an experience orb (1.21.4 and older). The second part is what goes after the first.
    fn clientbound_with_extras(
        &self,
        state: State,
        body: &[u8],
    ) -> Result<(Option<Vec<u8>>, Vec<Vec<u8>>)> {
        use packet_ids::play::clientbound as cb;
        if state != State::Play || self.version == ServerVersion::V26_4 {
            return Ok((self.clientbound_in(state, body)?, Vec::new()));
        }
        let mut r = Reader::new(body);
        let id = r.varint()?;
        let payload = r.rest();
        if self.version.at_most(ServerVersion::V1_21_4) {
            let waiting = self.orb.lock().unwrap_or_else(|e| e.into_inner()).take();
            let orb = |add: &play::AddEntity, value: i32| {
                self.entities
                    .lock()
                    .unwrap()
                    .insert(add.id, (add.kind, add.uuid));
                let mut w = Writer::new();
                // add_experience_orb has been id 2 in every release through 1.21.4 (the id tables name no such
                // packet)
                w.varint(2);
                w.varint(add.id);
                add.position.iter().for_each(|v| w.f64(*v));
                w.i16(value.clamp(0, i32::from(i16::MAX)) as i16);
                w.data
            };
            if let Some(add) = waiting {
                if id == cb::SET_ENTITY_DATA {
                    let mut d = play::SetEntityData::read(&mut Reader::new(payload))?;
                    if d.id == add.id {
                        let value = d.values.iter().find_map(|(index, _, v)| match v {
                            Value::Int(v) if *index == 8 => Some(*v),
                            _ => None,
                        });
                        d.values.retain(|(index, _, _)| *index != 8);
                        let mut after = Vec::new();
                        if !d.values.is_empty()
                            && let Some(rest) = self.clientbound_in(
                                state,
                                &play::Clientbound::SetEntityData(d).encode(),
                            )?
                        {
                            after.push(rest);
                        }
                        return Ok((Some(orb(&add, value.unwrap_or(0))), after));
                    }
                }
                // The data of another entity does not decide it: the orb keeps waiting for its own, for a while.
                if id == cb::SET_ENTITY_DATA
                    && self.orb_passed.fetch_add(1, Ordering::AcqRel) < ORB_LOOKAHEAD
                {
                    *self.orb.lock().unwrap_or_else(|e| e.into_inner()) = Some(add);
                    return Ok((self.clientbound_in(state, body)?, Vec::new()));
                }
                // Anything else shows the orb with no value first.
                let first = orb(&add, 0);
                let (next, rest) = self.clientbound_with_extras(state, body)?;
                return Ok((Some(first), next.into_iter().chain(rest).collect()));
            }
            if id == cb::ADD_ENTITY {
                let e = play::AddEntity::read(&mut Reader::new(payload))?;
                if e.kind == EXPERIENCE_ORB {
                    self.orb_passed.store(0, Ordering::Release);
                    *self.orb.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                    return Ok((None, Vec::new()));
                }
            }
        }
        // 1.21.2 gave every wood its own boat type; 1.21.1 has the plain one and the wood in entity data.
        if id == cb::ADD_ENTITY && self.version.at_most(ServerVersion::V1_21_1) {
            let e = play::AddEntity::read(&mut Reader::new(payload))?;
            if let Some((plain, wood)) = step_1_21_1::boat(e.kind) {
                let entity = e.id;
                let sent = self.clientbound_in(
                    state,
                    &play::Clientbound::AddEntity(play::AddEntity { kind: plain, ..e }).encode(),
                )?;
                let mut extra = Vec::new();
                if let Some(ids) = self.version.ids()
                    && let Some(mapped) =
                        self.version.clientbound_id_down(state, cb::SET_ENTITY_DATA)
                {
                    let data = play::Clientbound::SetEntityData(play::SetEntityData {
                        id: entity,
                        values: vec![(11, serializer::INT, Value::Int(wood))],
                    });
                    let mut w = Writer::new();
                    w.varint(mapped);
                    w.bytes(&encode_down(ids, &data));
                    extra.push(w.data);
                }
                return Ok((sent, extra));
            }
        }
        // Up to 1.21.4 a saddle is not a slot. A pig's or strider's is a boolean of its entity data (step_1_21_4::saddle_data);
        // a horse's, donkey's, mule's and camel's is a bit of its flags byte. Either follows the set_equipment, whose
        // saddle slot those clients never read.
        if id == cb::SET_EQUIPMENT
            && self.version.at_most(ServerVersion::V1_21_4)
            && let Some(ids) = self.version.ids()
            && let Ok(entity) = Reader::new(payload).varint()
            && let Some(mapped) = self.version.clientbound_id_down(state, cb::SET_ENTITY_DATA)
        {
            let kind = self
                .entities
                .lock()
                .unwrap()
                .get(&entity)
                .map(|&(kind, _)| kind);
            if let Some(data) = step_1_21_4::saddle_data(ids, kind, payload) {
                let mut w = Writer::new();
                w.varint(mapped);
                w.bytes(&data);
                return Ok((self.clientbound_in(state, body)?, vec![w.data]));
            }
            if step_1_21_4::is_saddled_by_flags(kind)
                && let Some((horse, saddled)) = step_1_21_4::saddle_slot(payload)
            {
                let flags = {
                    let mut horses = self.horse_saddles.lock().unwrap();
                    let entry = horses.entry(horse).or_insert((0, false));
                    entry.1 = saddled;
                    entry.0
                        | if saddled {
                            step_1_21_4::HORSE_SADDLED_BIT
                        } else {
                            0
                        }
                };
                let mut w = Writer::new();
                w.varint(mapped);
                w.bytes(&step_1_21_4::horse_flags_data(ids, horse, flags));
                return Ok((self.clientbound_in(state, body)?, vec![w.data]));
            }
        }
        Ok((self.clientbound_in(state, body)?, Vec::new()))
    }

    /// The enchanting table's data slots 4 to 6 (`EnchantmentMenu.enchantClue`, the registry id of the enchantment
    /// each offer shows, -1 for none) in the client's numbering: `Some` when it changed.
    fn enchant_clue(&self, state: State, id: i32, payload: &[u8]) -> Result<Option<Vec<u8>>> {
        if state != State::Play || id != packet_ids::play::clientbound::CONTAINER_SET_DATA {
            return Ok(None);
        }
        let maps = self
            .synced
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(map) = maps.get(synced::ENCHANTMENT) else {
            return Ok(None);
        };
        let mut r = Reader::new(payload);
        let container = r.varint()?;
        let slot = r.i16()?;
        let value = r.i16()?;
        if container != self.enchanting.load(Ordering::Acquire)
            || !(4..=6).contains(&slot)
            || value < 0
        {
            return Ok(None);
        }
        let own = map.down(i32::from(value)).map_or(-1, |own| own as i16);
        let mut w = Writer::new();
        w.varint(container);
        w.i16(slot);
        w.i16(own);
        Ok(Some(w.data))
    }

    fn clientbound_in(&self, state: State, body: &[u8]) -> Result<Option<Vec<u8>>> {
        let mut r = Reader::new(body);
        let id = r.varint()?;
        let payload = r.rest();
        use packet_ids::{configuration::clientbound as cfg, login::clientbound as login};
        let next = match (state, id) {
            (State::Login, login::LOGIN_FINISHED) => State::Configuration,
            (State::Configuration, cfg::FINISH_CONFIGURATION) => State::Play,
            (State::Play, packet_ids::play::clientbound::START_CONFIGURATION) => {
                State::Configuration
            }
            _ => state,
        };
        self.writing.store(to_u8(next), Ordering::Release);
        if self.version == ServerVersion::V26_4 {
            return self.clientbound_26_4(state, id, payload);
        }
        // First, while the packet is as the server wrote it. One it can't read goes on as it is.
        let readied = self
            .version
            .ids()
            .and_then(|ids| texts::down(ids, state, id, payload).ok().flatten());
        let payload = readied.as_deref().unwrap_or(payload);
        if state == State::Play
            && self.version != ServerVersion::Current
            && !self.menu_data_fits(id, payload)?
        {
            return Ok(None);
        }
        let rebiomed;
        // Items and entity data written below take the client's synchronised registry ids.
        let maps: Arc<synced::IdMaps> = self
            .synced
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let _synced = (!maps.is_empty()).then(|| ids::synced(maps));
        let payload = match self.synced_down(state, id, payload)? {
            // A registry the client's release doesn't synchronise is not sent.
            Some(p) if p.is_empty() => return Ok(None),
            Some(p) => {
                rebiomed = p;
                &rebiomed[..]
            }
            None => payload,
        };
        let clued;
        let payload = match self.enchant_clue(state, id, payload)? {
            Some(p) => {
                clued = p;
                &clued[..]
            }
            None => payload,
        };
        if (state, id)
            == (
                State::Configuration,
                packet_ids::configuration::clientbound::REGISTRY_DATA,
            )
        {
            self.note_biomes(payload);
        }
        // 1.21.1 has no entity_position_sync: the teleport it stands in for is sent under teleport_entity's id.
        // It has no set_cursor_item or set_player_inventory either: its container_set_slot (window -1 and -2) did
        // that.
        let synced = if self.version.at_most(ServerVersion::V1_21_1) {
            match step_1_21_1::entity_position_sync(state, id, payload)? {
                Some(p) => Some((packet_ids::play::clientbound::TELEPORT_ENTITY, p)),
                None => step_1_21_1::slot_sync(state, id, payload)?
                    .map(|p| (packet_ids::play::clientbound::CONTAINER_SET_SLOT, p)),
            }
        } else {
            None
        };
        let (id, payload) = match &synced {
            Some((id, p)) => (*id, &p[..]),
            None => (id, payload),
        };
        // 26.2 has no swing_animation: its hands swing through animate (world.rs). 26.3 added it.
        if state == State::Play
            && id == packet_ids::play::clientbound::SWING_ANIMATION
            && self.version.at_most(ServerVersion::V26_2)
        {
            let animate = packet_ids::play::clientbound::ANIMATE;
            let Some(mapped) = self.version.clientbound_id_down(state, animate) else {
                return Ok(None);
            };
            let mut w = Writer::new();
            w.varint(mapped);
            w.bytes(&world::swing(payload)?);
            return Ok(Some(w.data));
        }
        if (state, id) == (State::Play, packet_ids::play::clientbound::PLAYER_POSITION)
            && self.version.at_most(ServerVersion::V26_2)
        {
            self.teleporting(payload)?;
        }
        if (state, id) == (State::Play, packet_ids::play::clientbound::SET_HELD_SLOT) {
            self.hold(Reader::new(payload).varint()?);
        }
        let tracked;
        let payload = match self.track_entities(state, id, payload)? {
            Some(p) => {
                tracked = p;
                &tracked[..]
            }
            None => payload,
        };
        // Only a note for the recipe book below: a packet it can't read is no reason to drop the connection.
        let _ = self.note_item_tags(state, id, payload);
        let booked;
        let payload = match self.book_without_empty_tags(state, id, payload)? {
            Some(Some(p)) => {
                booked = p;
                &booked[..]
            }
            Some(None) => return Ok(None),
            None => payload,
        };
        let Some(mapped) = self.version.clientbound_id_down(state, id) else {
            return Ok(None);
        };
        // A packet the renumbering can't read goes as it is, rather than the connection dropping here.
        let rewritten = match self.version.ids().map(|ids| {
            layout_then_ids(
                self.version,
                ids,
                state,
                id,
                payload,
                self.biome_bits.load(Ordering::Acquire),
            )
        }) {
            None | Some(Ok(Sent::AsIs)) => None,
            Some(Ok(Sent::Rewritten(payload))) => Some(payload),
            Some(Ok(Sent::Dropped)) => return Ok(None),
            Some(Err(e)) => {
                log::warn!(
                    "Horizon: could not renumber packet {id} ({state:?}) for a {} client: {e}",
                    self.version.name()
                );
                None
            }
        };
        let out = rewritten.unwrap_or_else(|| payload.to_vec());
        let Some(out) = self.older_layout_down(state, id, out)? else {
            return Ok(None);
        };
        let mut w = Writer::new();
        w.varint(mapped);
        w.bytes(&out);
        Ok(Some(w.data))
    }

    /// Keeps the entities the client is sent (`add_entity`, `remove_entities`), and writes a pinned
    /// `set_entity_data` in 26.3's, 1.21.11's or 1.21.10's entity data (still in pinned ids, which
    /// [`down`] renumbers): `Some` when it changed.
    fn track_entities(&self, state: State, id: i32, payload: &[u8]) -> Result<Option<Vec<u8>>> {
        use packet_ids::play::clientbound as cb;
        if state != State::Play
            || !matches!(
                id,
                cb::ADD_ENTITY | cb::REMOVE_ENTITIES | cb::SET_ENTITY_DATA | cb::LOGIN
            )
        {
            return Ok(None);
        }
        let mut p = play::Clientbound::decode(id, payload)?;
        let mut entities = self.entities.lock().unwrap();
        match &mut p {
            play::Clientbound::AddEntity(e) => {
                entities.insert(e.id, (e.kind, e.uuid));
                // A new entity lifetime (a level change sends the entities again with no remove): no saddle yet.
                if self.version.at_most(ServerVersion::V1_21_4) {
                    self.horse_saddles.lock().unwrap().remove(&e.id);
                }
            }
            play::Clientbound::RemoveEntities(r) => {
                for id in &r.ids {
                    entities.remove(id);
                }
                if self.version.at_most(ServerVersion::V1_21_4) {
                    let mut horses = self.horse_saddles.lock().unwrap();
                    for id in &r.ids {
                        horses.remove(id);
                    }
                }
            }
            // The local player is never sent an add_entity: its entity data still needs the player's step.
            play::Clientbound::Login(l) => {
                entities.insert(
                    l.player_id,
                    (crate::adapter::pinned_ids::entity_type::PLAYER, 0),
                );
            }
            play::Clientbound::SetEntityData(d) if self.version.at_most(ServerVersion::V26_3) => {
                let kind = entities.get(&d.id).map(|&(kind, _)| kind);
                // 26.4 moved ZombieVillager's entries one index up; every older
                // client reads 26.3's layout, which the later steps expect.
                step_26_3::entity_data(kind, d);
                if self.version.at_most(ServerVersion::V1_21_11) {
                    step_1_21_11::entity_data(kind, d);
                    if self.version.at_most(ServerVersion::V1_21_10) {
                        step_1_21_10::entity_data(kind, d);
                    }
                    if self.version.at_most(ServerVersion::V1_21_8) {
                        step_1_21_8::entity_data(kind, d);
                    }
                    if self.version.at_most(ServerVersion::V1_21_5) {
                        step_1_21_5::entity_data(kind, d);
                    }
                    // 1.21.5's indexes go back to 1.21.4's last.
                    if self.version.at_most(ServerVersion::V1_21_4) {
                        step_1_21_4::entity_data(kind, d, self.version.ids());
                    }
                    // A horse's saddle is a bit of its flags: keep the other bits and set that one while it is saddled.
                    if self.version.at_most(ServerVersion::V1_21_4)
                        && step_1_21_4::is_saddled_by_flags(kind)
                    {
                        let mut horses = self.horse_saddles.lock().unwrap();
                        let entry = horses.entry(d.id).or_insert((0, false));
                        for (index, _, value) in &mut d.values {
                            if let (17, Value::Byte(flags)) = (*index, &mut *value) {
                                entry.0 = *flags & !step_1_21_4::HORSE_SADDLED_BIT;
                                if entry.1 {
                                    *flags |= step_1_21_4::HORSE_SADDLED_BIT;
                                }
                            }
                        }
                    }
                    if self.version.at_most(ServerVersion::V1_21_3) {
                        step_1_21_3::entity_data(kind, d);
                    }
                    if self.version.at_most(ServerVersion::V1_21_1) {
                        step_1_21_1::boat_data(kind, d);
                        step_1_21_1::entity_data(kind, d);
                    }
                }
                return Ok(Some(strip_id(p.encode())));
            }
            _ => {}
        }
        Ok(None)
    }

    /// Keeps the client's global biome width from its biome registry data (the client's entries, synced
    /// already).
    /// A payload that doesn't parse passes on unread, as before.
    fn note_biomes(&self, payload: &[u8]) {
        let mut r = Reader::new(payload);
        if r.string(32767).ok().as_deref() != Some(synced::BIOMES) {
            return;
        }
        let Ok(p) = crate::packets::configuration::RegistryData::read(&mut Reader::new(payload))
        else {
            return;
        };
        let n = p.entries.len().max(1) as u32;
        let bits = (u32::BITS - (n - 1).leading_zeros()).max(1) as u8;
        self.biome_bits.store(bits, Ordering::Release);
    }

    /// A `player_position` on its way: the client accepts it later by its id alone.
    fn teleporting(&self, payload: &[u8]) -> Result<()> {
        let mut r = Reader::new(payload);
        let id = r.varint()?;
        let position = [r.f64()?, r.f64()?, r.f64()?];
        let _delta = [r.f64()?, r.f64()?, r.f64()?];
        let to = Place {
            position,
            yaw: r.f32()?,
            pitch: r.f32()?,
        };
        let relatives = r.i32()?;
        let mut place = self.place.lock().unwrap_or_else(|e| e.into_inner());
        let mut teleports = self.teleports.lock().unwrap_or_else(|e| e.into_inner());
        // A client that never accepts would grow the queue with every resend: past the cap, the oldest is
        // taken as applied (an accept of any later one applies it first anyway), so a later relative
        // teleport still starts from the place it left.
        while teleports.len() >= MAX_PENDING_TELEPORTS {
            if let Some(t) = teleports.pop_front() {
                *place = t.applied(*place);
            }
        }
        teleports.push_back(Teleport {
            id,
            to,
            relatives,
            echoed: None,
        });
        Ok(())
    }

    /// Whether a 1.21.2/1.21.3 client's `move_player_pos_rot` is the echo of a teleport: its
    /// `ClientPacketListener.handleMovePlayer` sends the move to the teleport's place before the
    /// `accept_teleportation` (the other releases after it). The echo names where the first teleport not yet
    /// accepted puts the client; one is dropped per teleport, and the accept that follows states the same place.
    fn echo_before_accept(&self, payload: &[u8]) -> bool {
        let place = *self.place.lock().unwrap_or_else(|e| e.into_inner());
        let mut teleports = self.teleports.lock().unwrap_or_else(|e| e.into_inner());
        match teleports.front_mut() {
            Some(t) if t.echoed.is_none() && is_echo(payload, t.applied(place), t.relatives) => {
                t.echoed = echo_look(payload);
                true
            }
            _ => false,
        }
    }

    /// A move the client reports (`move_player_pos`, `_pos_rot`, `_rot`): where it now is.
    fn moved(&self, pinned: i32, payload: &[u8]) -> Result<()> {
        use packet_ids::play::serverbound as sb;
        let mut r = Reader::new(payload);
        let mut place = self.place.lock().unwrap();
        if pinned != sb::MOVE_PLAYER_ROT {
            place.position = [r.f64()?, r.f64()?, r.f64()?];
        }
        if pinned != sb::MOVE_PLAYER_POS {
            place.yaw = r.f32()?;
            place.pitch = r.f32()?;
        }
        Ok(())
    }

    /// 26.2's `accept_teleportation` (the teleport's id) as 26.3's, which also states where the client
    /// now is: the teleport it accepts, and any sent before it, applied in order to where it was. Also the
    /// relative flags of the teleport it answers.
    fn accept_teleport(&self, payload: &[u8]) -> Result<(Vec<u8>, i32)> {
        let id = Reader::new(payload).varint()?;
        let mut place = self.place.lock().unwrap();
        let mut teleports = self.teleports.lock().unwrap();
        let mut relatives = 0;
        if let Some(i) = teleports.iter().position(|t| t.id == id) {
            relatives = teleports[i].relatives;
            for t in teleports.drain(..=i) {
                *place = t.applied(*place);
            }
        }
        let mut w = Writer::new();
        w.varint(id);
        for v in place.position {
            w.f64(v);
        }
        w.f32(place.yaw);
        w.f32(place.pitch);
        Ok((w.data, relatives))
    }
}

/// Whether a `move_player_pos_rot` payload names `at` (the place an accepted teleport put the client).
/// A look the teleport left relative is the client's own, which may have turned since it was last reported:
/// it is not compared.
fn is_echo(payload: &[u8], at: Place, relatives: i32) -> bool {
    let mut r = Reader::new(payload);
    let (Ok(x), Ok(y), Ok(z), Ok(yaw), Ok(pitch)) = (r.f64(), r.f64(), r.f64(), r.f32(), r.f32())
    else {
        return false;
    };
    let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
    close(x, at.position[0])
        && close(y, at.position[1])
        && close(z, at.position[2])
        && (relatives & play::relative::Y_ROT != 0 || (yaw - at.yaw).abs() < 1e-3)
        && (relatives & play::relative::X_ROT != 0 || (pitch - at.pitch).abs() < 1e-3)
}

/// The yaw and pitch of a `move_player_pos_rot` payload, after its three coordinates.
fn echo_look(payload: &[u8]) -> Option<(f32, f32)> {
    let mut r = Reader::new(payload.get(24..)?);
    Some((r.f32().ok()?, r.f32().ok()?))
}

/// What becomes of a clientbound payload on its way to an older client.
enum Sent {
    AsIs,
    Rewritten(Vec<u8>),
    /// It names something the client has nothing to show for.
    Dropped,
}

/// The id of `pick_item` (1.21.3 and older) for a client of `version`, from each release's packets report.
fn old_pick_item_id(version: ServerVersion) -> Option<i32> {
    if version.at_most(ServerVersion::V1_21_1) {
        Some(32)
    } else if version.at_most(ServerVersion::V1_21_3) {
        Some(34)
    } else {
        None
    }
}

fn strip_id(body: Vec<u8>) -> Vec<u8> {
    let mut r = Reader::new(&body);
    match r.varint() {
        Ok(_) => r.rest().to_vec(),
        Err(_) => body,
    }
}

/// A block state as the older client numbers it, or its stand-in's; air when it has neither.
fn state_down(ids: &Ids, id: i32) -> i32 {
    down_or_substitute(ids.block_state, ids.substitutes.block_state, id).unwrap_or(0)
}

/// A pinned play packet encoded for the older client: items and components in its numbering.
fn encode_down(ids: &'static Ids, p: &play::Clientbound) -> Vec<u8> {
    let _down = ids::renumbering(ids, Way::Down);
    strip_id(p.encode())
}

/// An explode packet's particle and sound in the older client's ids: the
/// particle through `world::particle_down` (its stand-ins included), the
/// sound through its substitutes. `None` when the client has nothing to
/// show for one of them. `world::explode` handles EXPLODE in `down()`
/// before `renumber()` is reached; the step rewrites use this directly.
pub(super) fn explode_renumber(
    ids: &Ids,
    particle: &mut crate::entity_data::Particle,
    sound: &mut (i32, Option<(String, Option<f32>)>),
) -> Option<()> {
    *particle = world::particle_down(ids, particle)?;
    if sound.1.is_none() {
        sound.0 = down_or_substitute(ids.sound_event, ids.substitutes.sound_event, sound.0)?;
    }
    Some(())
}

/// The `SoundSource` the client has: `ui` (10) came with 1.21.6, so `FriendlyByteBuf.readEnum(SoundSource.class)`
/// of an older client indexes past its last constant (`voice`, 9) and drops the connection. It hears `master`.
fn sound_source_down(ids: &Ids, source: i32) -> i32 {
    if ids.quirks.components_before_1_21_6 && source == SOUND_SOURCE_UI {
        0
    } else {
        source
    }
}
const SOUND_SOURCE_UI: i32 = 10;
const JUKEBOX_SONG_EVENT: i32 = 1010;

/// One entity data value renumbered for the older client: false drops it (a particle it lacks).
fn entity_value(ids: &Ids, kind: i32, value: &mut Value) -> bool {
    let particle = |p: &mut crate::entity_data::Particle| match world::particle_down(ids, p) {
        Some(down) => {
            *p = down;
            true
        }
        None => false,
    };
    match value {
        Value::Id(id)
            if matches!(
                kind,
                serializer::BLOCK_STATE | serializer::OPTIONAL_BLOCK_STATE
            ) =>
        {
            *id = state_down(ids, *id);
            true
        }
        // A painting variant the client lacks is its stand-in (a holder: the id plus one). 1.20.5/1.20.6
        // write the registry id itself (`ByteBufCodecs.holderRegistry`), 1.21 on a holder.
        Value::Id(holder) if kind == serializer::PAINTING_VARIANT && *holder >= 1 => {
            let id = ids::synced_down_or_first(synced::PAINTING_VARIANT, *holder - 1);
            *holder = if ids.quirks.components_before_1_21 {
                id
            } else {
                id + 1
            };
            true
        }
        // 1.21 to 1.21.4 read a wolf variant as a holder (the id plus one, 0 for an inline one); 1.21.5 made it the id.
        Value::Id(id) if kind == serializer::WOLF_VARIANT && ids.quirks.wolf_variant_holder => {
            *id += 1;
            true
        }
        // A cat or frog variant is numbered by the client's built-in registry until 1.21.4 (the session holds
        // the map only for a registry it was not sent).
        Value::Id(id) if kind == serializer::CAT_VARIANT => {
            *id = ids::synced_down_or_first(synced::CAT_VARIANT, *id);
            true
        }
        Value::Id(id) if kind == serializer::FROG_VARIANT => {
            *id = ids::synced_down_or_first(synced::FROG_VARIANT, *id);
            true
        }
        // The other variant registries (cow, pig, chicken, zombie nautilus and the sound variants) are
        // numbered by the server's sent order today, so this is the identity until a release adds an
        // entry to one of them and a map is built; route them the same way so that day is not silent.
        Value::Id(id)
            if matches!(
                kind,
                serializer::CAT_SOUND_VARIANT
                    | serializer::COW_VARIANT
                    | serializer::COW_SOUND_VARIANT
                    | serializer::WOLF_SOUND_VARIANT
                    | serializer::PIG_VARIANT
                    | serializer::PIG_SOUND_VARIANT
                    | serializer::CHICKEN_VARIANT
                    | serializer::CHICKEN_SOUND_VARIANT
                    | serializer::ZOMBIE_NAUTILUS_VARIANT
            ) =>
        {
            let registry = match kind {
                serializer::CAT_SOUND_VARIANT => "minecraft:cat_sound_variant",
                serializer::COW_VARIANT => "minecraft:cow_variant",
                serializer::COW_SOUND_VARIANT => "minecraft:cow_sound_variant",
                serializer::WOLF_SOUND_VARIANT => "minecraft:wolf_sound_variant",
                serializer::PIG_VARIANT => "minecraft:pig_variant",
                serializer::PIG_SOUND_VARIANT => "minecraft:pig_sound_variant",
                serializer::CHICKEN_VARIANT => "minecraft:chicken_variant",
                serializer::CHICKEN_SOUND_VARIANT => "minecraft:chicken_sound_variant",
                _ => "minecraft:zombie_nautilus_variant",
            };
            *id = ids::synced_down_or_first(registry, *id);
            true
        }
        Value::Particle(p) => particle(p),
        Value::Particles(list) => {
            list.retain_mut(particle);
            true
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests;
