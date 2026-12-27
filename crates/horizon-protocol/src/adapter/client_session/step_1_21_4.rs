//! 1.21.5 to 1.21.4 (protocol 770 to 769): the mirror of `translate`'s `v1_21_4` (1.21.4 to 1.21.5), for a
//! [`super::ClientSession`] whose client is 1.21.4 (roadmap `older-clients`).
//!
//! Clientbound, what 1.21.5 added is taken out again: the player chat has no leading global index, the team's name
//! tag visibility and collision rule are names rather than VarInt enums, and the advancements have no trailing show
//! flag.
//! Serverbound, the chat packets have no trailing checksum (the client sends none: the server reads a 0 as "not
//! checked"), and a container click's changed slots and carried item are full stacks, not hashes: they are hashed
//! here with `HashedStack`'s rules (`Hashed::of`), with the client's item ids mapped to the pinned ones first.
//!
//! TODO(step3): the hashes of a stack with a component that names a registry entry are incomplete (`Hashed::of`
//! hashes without registry names), and 1.21.5's item components are not written in 1.21.4's layout (see the
//! TODOs in `translate::v1_21_4`).
use super::{text_down as text, texts};
use crate::{
    Result, State,
    adapter::{
        ids::{self, Ids, Way},
        translate,
    },
    buf::{Codec, List, Reader, Writer},
    chunk::{BlockEntityInfo, storage_len},
    entity_data::{Value, serializer},
    ids as packet_ids,
    item::{Hashed, HashedSlot, Slot, Stack},
    packets::{configuration, play},
};
use horizon_core::nbt::Tag;

/// What becomes of a payload the 1.21.4 client sent.
#[derive(Debug, PartialEq)]
pub(super) enum Out {
    /// Not one of the packets this step rewrites.
    Untouched,
    Rewritten(Vec<u8>),
}

/// The clientbound packet `id` (`payload` in 1.21.5's layout) in 1.21.4's layout; `None` when it is laid out alike.
pub(super) fn clientbound(state: State, id: i32, payload: &[u8]) -> Result<Option<Vec<u8>>> {
    use packet_ids::play::clientbound as cb;
    if state == State::Configuration {
        return match id {
            packet_ids::configuration::clientbound::DISCONNECT
            | packet_ids::configuration::clientbound::RESOURCE_PACK_PUSH
            | packet_ids::configuration::clientbound::SERVER_LINKS => {
                // A packet this step can't read goes on as it is, as in the play state.
                Ok(configuration_text_down(id, payload).ok().flatten())
            }
            _ => Ok(None),
        };
    }
    if state != State::Play {
        return Ok(None);
    }
    Ok(Some(match id {
        cb::PLAYER_CHAT => {
            // The global index goes; 1.21.4 numbers no messages globally.
            // A packet the text rewrite can't read keeps its text as it is.
            let text = text_packet_down(id, payload).ok().flatten();
            let mut r = Reader::new(text.as_deref().unwrap_or(payload));
            r.varint()?;
            r.rest().to_vec()
        }
        cb::SYSTEM_CHAT
        | cb::DISGUISED_CHAT
        | cb::TAB_LIST
        | cb::SET_TITLE_TEXT
        | cb::SET_SUBTITLE_TEXT
        | cb::SET_ACTION_BAR_TEXT
        | cb::DISCONNECT
        | cb::OPEN_SCREEN
        | cb::PLAYER_COMBAT_KILL
        | cb::SET_OBJECTIVE => match text_packet_down(id, payload)? {
            Some(p) => p,
            None => return Ok(None),
        },
        // A packet this step can't read goes on as it is, as a chat line does (see PLAYER_CHAT).
        cb::BOSS_EVENT
        | cb::PLAYER_INFO_UPDATE
        | cb::SET_SCORE
        | cb::RESOURCE_PACK_PUSH
        | cb::MAP_ITEM_DATA
        | cb::SERVER_LINKS
        | cb::TAG_QUERY
        | cb::SERVER_DATA => match text_packet_down(id, payload).ok().flatten() {
            Some(p) => p,
            None => return Ok(None),
        },
        cb::COMMAND_SUGGESTIONS => match command_suggestions_down(payload) {
            Ok(down) => down,
            Err(_) => return Ok(None),
        },
        cb::SET_PLAYER_TEAM => team_down(payload)?,
        // The show flag is the last field; 1.21.4 has none. (The display text was
        // already converted by `layout_26_2::advancements`, which rewrites this packet
        // before the step sees it.)
        cb::UPDATE_ADVANCEMENTS => payload[..payload.len().saturating_sub(1)].to_vec(),
        cb::LEVEL_CHUNK_WITH_LIGHT => chunk_down(payload)?,
        cb::BLOCK_ENTITY_DATA => block_entity_data_down(payload)?,
        cb::CHUNKS_BIOMES => chunks_biomes_down(payload)?,
        _ => return Ok(None),
    }))
}

// An advancement update in 1.21.4's form: display titles and descriptions in its event
// spelling, and no trailing show flag (1.21.4 has none). A packet this step cannot read
// keeps the raw flag strip.

/// A command-suggestions packet in 1.21.4's form: transaction id, range, texts and any
/// trailing bytes copied, each tooltip in 1.21.4's event spelling. The packet has no pinned
/// struct, so its fields are copied one by one. An unreadable packet is left as it is by the caller.
fn command_suggestions_down(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    w.varint(r.varint()?); // transaction id
    w.varint(r.varint()?); // range start
    w.varint(r.varint()?); // range length
    let n = r.count(r.remaining())?;
    w.varint(n as i32);
    for _ in 0..n {
        w.string(&r.string(32767)?);
        let tooltip = r.bool()?;
        w.bool(tooltip);
        if tooltip {
            let mut tip = r.nbt()?;
            text::component_down(&mut tip);
            w.nbt(&tip);
        }
    }
    w.bytes(r.rest());
    Ok(w.data)
}

/// A packet that carries text components, with their click and hover events in 1.21.4's form: `None` for any
/// other packet. Not converted yet: books and the item components of a `show_item` hover.
fn text_packet_down(id: i32, payload: &[u8]) -> Result<Option<Vec<u8>>> {
    use play::Clientbound as P;
    let mut p = P::decode(id, payload)?;
    if let P::TagQuery(q) = &mut p {
        text::block_entity_text_down(&mut q.tag);
        // A converted reply the writer cannot serialize (a JSON expansion past the
        // NBT string limit) goes as it was instead of losing the whole tag to `End`.
        if horizon_core::nbt::write_network_into(
            &q.tag,
            horizon_core::nbt::Limits::default(),
            &mut Vec::new(),
        )
        .is_err()
        {
            return Ok(None);
        }
    } else {
        let mut any = false;
        texts::play_texts(&mut p, &mut |tag| {
            text::component_down(tag);
            any = true;
        });
        if !any {
            return Ok(None);
        }
    }
    let encoded = p.encode();
    let mut r = Reader::new(&encoded);
    r.varint()?;
    Ok(Some(r.rest().to_vec()))
}

/// The configuration packets with text components (the disconnect's reason, a resource pack's prompt, and
/// server links' custom labels), with their click and hover events in 1.21.4's form: `None` for any other packet.
fn configuration_text_down(id: i32, payload: &[u8]) -> Result<Option<Vec<u8>>> {
    use configuration::Clientbound as C;
    let mut p = C::decode(id, payload)?;
    texts::configuration_texts(&mut p, &mut text::component_down);
    let encoded = p.encode();
    let mut r = Reader::new(&encoded);
    r.varint()?;
    Ok(Some(r.rest().to_vec()))
}

/// The serverbound packet `id` the 1.21.4 client sent (`payload`, under the pinned id) in 1.21.5's layout. `ids` is
/// the 1.21.4 table, which the stacks of a container click are read by.
pub(super) fn serverbound(
    state: State,
    id: i32,
    payload: &[u8],
    ids: Option<&'static Ids>,
) -> Result<Out> {
    use packet_ids::play::serverbound as sb;
    if state != State::Play {
        return Ok(Out::Untouched);
    }
    Ok(match id {
        sb::CHAT | sb::CHAT_COMMAND_SIGNED => {
            // 0 is the checksum 1.21.5 reads as "not checked".
            let mut p = payload.to_vec();
            p.push(0);
            Out::Rewritten(p)
        }
        sb::CONTAINER_CLICK => match ids {
            Some(ids) => Out::Rewritten(container_click(ids, payload)?),
            None => Out::Untouched,
        },
        _ => Out::Untouched,
    })
}

/// Entity data in 1.21.4's indexes, from 1.21.5's (`translate::client_layout_v1_21_4::remap_entity_data`, back). `kind` is the
/// entity's type in the pinned ids, `None` when unknown, which leaves the data as it is.
pub(super) fn entity_data(
    kind: Option<i32>,
    data: &mut play::SetEntityData,
    ids: Option<&crate::adapter::ids::Ids>,
) {
    if let Some(kind) = kind {
        translate::client_layout_v1_21_4::remap_entity_data(kind, data, false);
        // The minecart display state the remap created as a bare INT is still in the
        // pinned numbering: renumber it like every other block state written down.
        if translate::client_layout_v1_21_4::MINECARTS.contains(&kind)
            && let Some(ids) = ids
        {
            for (index, ser, value) in &mut data.values {
                if *index == 8
                    && *ser == crate::entity_data::serializer::INT
                    && let Value::Int(state) = value
                {
                    *state = super::state_down(ids, *state);
                }
            }
        }
    }
    // A text component of any entry (a custom name, a text display's text) takes 1.21.4's event spelling.
    for (_, _, value) in &mut data.values {
        if let Value::Text(tag) | Value::OptText(Some(tag)) = value {
            text::component_down(tag);
        }
    }
}

/// EquipmentSlot.SADDLE, the saddle slot of set_equipment in 26.3 (and 1.21.5 and later). Up to 1.21.4 there is none.
const SADDLE_SLOT: u8 = 7;

/// The kinds whose saddle is a bit of their flags byte (`AbstractHorse.DATA_ID_FLAGS`, index 17, bit 4) up to 1.21.4:
/// horses, donkeys, mules, the undead horses and camels. 26.3 keeps the saddle in the equipment slot instead.
pub(super) fn is_saddled_by_flags(kind: Option<i32>) -> bool {
    use crate::adapter::pinned_ids::entity_type as e;
    matches!(
        kind,
        Some(e::HORSE | e::DONKEY | e::MULE | e::SKELETON_HORSE | e::ZOMBIE_HORSE | e::CAMEL)
    )
}

/// The bit of an up-to-1.21.4 horse's flags byte that is the saddle.
pub(super) const HORSE_SADDLED_BIT: i8 = 4;

/// The saddle slot of a set_equipment in 26.3's layout (`payload`): the entity and whether it holds an item.
/// `None` when the packet has no saddle slot.
pub(super) fn saddle_slot(payload: &[u8]) -> Option<(i32, bool)> {
    let equipment = play::SetEquipment::read(&mut Reader::new(payload)).ok()?;
    let (_, saddle) = equipment
        .slots
        .iter()
        .find(|(slot, _)| *slot == SADDLE_SLOT)?;
    Some((equipment.id, saddle.is_some()))
}

/// The entity data that sets a horse's flags byte (index 17) to `flags`, in the client's numbering.
pub(super) fn horse_flags_data(ids: &'static Ids, entity: i32, flags: i8) -> Vec<u8> {
    let data = play::Clientbound::SetEntityData(play::SetEntityData {
        id: entity,
        values: vec![(17, serializer::BYTE, Value::Byte(flags))],
    });
    super::encode_down(ids, &data)
}

/// The entity data a client through 1.21.4 reads for a pig's or strider's saddle, from a set_equipment in 26.3's layout
/// (`payload`, for an entity of `kind`). Clients 1.20.2 to 1.21.4 keep the saddle in a boolean (`DATA_SADDLE_ID`): index
/// 17 on a pig and 19 on a strider (counted by hierarchy, the same in those releases). It is set while the saddle slot
/// holds an item. The body is without the packet id, in the client's numbering. `None` when the packet has no saddle
/// slot or the entity has no such boolean.
pub(super) fn saddle_data(ids: &'static Ids, kind: Option<i32>, payload: &[u8]) -> Option<Vec<u8>> {
    let index: u8 = match kind? {
        translate::client_layout_v1_21_4::PIG => 17,
        translate::client_layout_v1_21_4::STRIDER => 19,
        _ => return None,
    };
    let equipment = play::SetEquipment::read(&mut Reader::new(payload)).ok()?;
    let (_, saddle) = equipment
        .slots
        .iter()
        .find(|(slot, _)| *slot == SADDLE_SLOT)?;
    let data = play::Clientbound::SetEntityData(play::SetEntityData {
        id: equipment.id,
        values: vec![(index, serializer::BOOLEAN, Value::Bool(saddle.is_some()))],
    });
    Some(super::encode_down(ids, &data))
}

/// A paletted container as 1.21.5 sends it, back to 1.21.4's: its data array's length (a VarInt) comes before
/// the longs, computed from the bits per entry (`storage_len`, with a block palette stored in at least 4 bits).
fn paletted_down(r: &mut Reader, w: &mut Writer, blocks: bool) -> Result<()> {
    let bits = r.u8()?;
    w.u8(bits);
    let mut storage = bits;
    if bits == 0 {
        w.varint(r.varint()?);
    } else if translate::client_layout_v1_21_4::indirect(bits, blocks) {
        let n = r.varint()?;
        w.varint(n);
        for _ in 0..n {
            w.varint(r.varint()?);
        }
        if blocks {
            storage = bits.max(4);
        }
    }
    let entries = if blocks { 4096 } else { 64 };
    let longs = storage_len(storage, entries);
    w.varint(longs as i32);
    w.bytes(r.bytes(longs * 8)?);
    Ok(())
}

/// The sections of a chunk column (or only their biomes) in 1.21.5's layout, back to 1.21.4's.
fn sections_down(data: &[u8], biomes_only: bool) -> Result<Vec<u8>> {
    let mut r = Reader::new(data);
    let mut w = Writer::new();
    while r.remaining() > 0 {
        if !biomes_only {
            w.i16(r.i16()?);
            paletted_down(&mut r, &mut w, true)?;
        }
        paletted_down(&mut r, &mut w, false)?;
    }
    Ok(w.data)
}

/// The heightmaps as 1.21.4 sends them: an NBT compound with a long array per name. A type 1.21.4 has no name for
/// is dropped.
fn heightmaps_down(r: &mut Reader, w: &mut Writer) -> Result<()> {
    let n = r.count(16)?;
    let mut map = std::collections::BTreeMap::new();
    for _ in 0..n {
        let kind = r.varint()?;
        let longs = r.long_array()?;
        if let Some(&(_, name)) = translate::client_layout_v1_21_4::HEIGHTMAPS
            .iter()
            .find(|(k, _)| *k == kind)
        {
            map.insert(
                horizon_core::nbt::JavaString::from(name),
                horizon_core::nbt::Tag::LongArray(longs),
            );
        }
    }
    w.nbt(&horizon_core::nbt::Tag::Compound(map));
    Ok(())
}

/// Level chunk with light, 1.21.5's layout to 1.21.4's (the mirror of `translate::client_layout_v1_21_4::chunk_up`).
fn chunk_down(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    w.i32(r.i32()?);
    w.i32(r.i32()?);
    heightmaps_down(&mut r, &mut w)?;
    let data = r.byte_array(r.remaining())?;
    w.byte_array(&sections_down(&data, false)?);
    // The column's block entities (signs' text, custom names), then the light data, which is laid out alike.
    let mut block_entities = <List<BlockEntityInfo>>::read(&mut r)?;
    for b in &mut block_entities {
        text::block_entity_text_down(&mut b.tag);
    }
    <List<BlockEntityInfo>>::write(&block_entities, &mut w);
    w.bytes(r.rest());
    Ok(w.data)
}

/// block_entity_data: the block entity's update tag, its text as 1.21.4 reads it.
fn block_entity_data_down(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    w.i64(r.i64()?);
    w.varint(r.varint()?);
    let mut tag = r.nbt()?;
    text::block_entity_text_down(&mut tag);
    w.nbt(&tag);
    w.bytes(r.rest());
    Ok(w.data)
}

/// Chunk biomes, 1.21.5's layout to 1.21.4's (the mirror of `translate::client_layout_v1_21_4::chunks_biomes_up`).
/// The packet is a list of columns in both: a VarInt count, then each column's ChunkPos (a long) and its biome
/// containers (a byte array). Only the containers change.
fn chunks_biomes_down(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    let n = r.count(r.remaining())?;
    w.varint(n as i32);
    for _ in 0..n {
        w.i64(r.i64()?);
        let data = r.byte_array(2_097_152)?;
        w.byte_array(&sections_down(&data, true)?);
    }
    w.bytes(r.rest());
    Ok(w.data)
}

fn text_nbt(mut tag: Tag) -> Tag {
    text::component_down(&mut tag);
    tag
}

/// An update to a team in 1.21.4's layout: the name tag visibility and collision rule are sent by name.
fn team_down(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    w.string(&r.string(32767)?);
    let method = r.u8()?;
    w.u8(method);
    if method == 0 || method == 2 {
        w.nbt(&text_nbt(r.nbt()?));
        w.u8(r.u8()?);
        w.string(translate::client_layout_v1_21_4::name_of(
            &translate::client_layout_v1_21_4::VISIBILITY,
            r.varint()?,
        )?);
        w.string(translate::client_layout_v1_21_4::name_of(
            &translate::client_layout_v1_21_4::COLLISION,
            r.varint()?,
        )?);
        w.varint(r.varint()?);
        w.nbt(&text_nbt(r.nbt()?));
        w.nbt(&text_nbt(r.nbt()?));
    }
    if method == 0 || method == 3 || method == 4 {
        let n = r.count(r.remaining())?;
        w.varint(n as i32);
        for _ in 0..n {
            w.string(&r.string(32767)?);
        }
    }
    w.bytes(r.rest());
    Ok(w.data)
}

/// A container click with its stacks as 1.21.4 sends them (full slots, item ids of 1.21.4) in 1.21.5's hashed layout.
fn container_click(ids: &'static Ids, payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    w.varint(r.varint()?);
    w.varint(r.varint()?);
    w.i16(r.i16()?);
    w.i8(r.i8()?);
    w.varint(r.varint()?);
    let n = r.count(crate::packets::play::MAX_CHANGED_SLOTS)?;
    w.varint(n as i32);
    for _ in 0..n {
        w.i16(r.i16()?);
        let stack = slot(ids, &mut r)?;
        hashed_slot(ids, stack, &mut w);
    }
    let carried = slot(ids, &mut r)?;
    hashed_slot(ids, carried, &mut w);
    w.bytes(r.rest());
    Ok(w.data)
}

/// A full slot as 1.21.4 wrote it, its item and component ids mapped to the pinned ones.
fn slot(ids: &'static Ids, r: &mut Reader<'_>) -> Result<Option<Stack>> {
    let _up = ids::renumbering(ids, Way::Up);
    Slot::read(r)
}

/// A hashed slot in the client's own ids, as a 1.21.5 client sends it: the session maps the whole
/// click to the pinned ids afterwards, as for every newer client.
fn hashed_slot(ids: &'static Ids, stack: Option<Stack>, w: &mut Writer) {
    let _down = ids::renumbering(ids, Way::Down);
    HashedSlot::write(&hashed(stack), w);
}

fn hashed(stack: Option<Stack>) -> Option<Hashed> {
    stack.as_ref().map(Hashed::of)
}

#[cfg(test)]
mod tests;
