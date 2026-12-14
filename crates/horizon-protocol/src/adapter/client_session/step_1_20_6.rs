//! 1.21's packets in 1.20.6's layout for a 1.20.6 client (and 1.20.5): the mirror of `translate`'s `v1_20_6`
//! (1.20.6 to 1.21). Clientbound: explode's sound holder passes as it is
//! when inline (both releases write the holder: 0, then the sound event), a registry holder becomes the inline generic
//! explosion sound, projectile_power sends a zero vector (1.21 sends only the power), and
//! merchant_offers pass as they are (1.20.5 and 1.20.6 read a trade like 1.21: an ItemCost, the result ItemStack, an
//! optional ItemCost, checked in the 1.20.6 client jar; turning the costs into stacks kicked the client), player_chat and
//! disguised_chat carry the chat type as a bare registry id (not 1.21's id + 1), and mount_screen_open sends the
//! container's size, not the columns. Serverbound, a 1.20.6
//! client's use_item gets the head's yaw and pitch, which 1.21 reads and 1.20.6 does not send.
//!
//! The pinned ids are renumbered down before this step.
use crate::{
    Result, State,
    adapter::ids::Ids,
    buf::{Reader, Writer},
    ids as packet_ids,
};

/// The clientbound packet `id` (`payload` in 1.21's layout) in 1.20.6's layout; `None` when laid out alike.
/// `ids` is the client's, which the stacks' item and component ids are numbered in.
pub(super) fn clientbound(
    state: State,
    id: i32,
    payload: &[u8],
    _ids: &'static Ids,
) -> Result<Option<Vec<u8>>> {
    use packet_ids::play::clientbound as cb;
    if state != State::Play {
        return Ok(None);
    }
    Ok(match id {
        cb::EXPLODE => Some(explode(payload)?),
        cb::PROJECTILE_POWER => Some(projectile_power(payload)?),
        cb::UPDATE_ATTRIBUTES => Some(update_attributes(payload)?),
        cb::PLAYER_CHAT | cb::DISGUISED_CHAT => Some(chat_type_id(id, payload)?),
        cb::MOUNT_SCREEN_OPEN => Some(mount_screen_open(payload)?),
        _ => None,
    })
}

/// player_chat and disguised_chat (`payload` in 1.21.1's layout, the global index already gone): 1.20.5 and 1.20.6
/// read `ChatType.Bound.chatType` with `ByteBufCodecs.holderRegistry`, the registry id as it is, where 1.21 reads
/// `ByteBufCodecs.holder`, the id plus one with 0 for an inline value. The pinned packets write the latter, so one
/// is taken off. An inline chat type (0) has no registry id and cannot be expressed to this client; the pinned
/// packets never write one (`HolderId` refuses it), so it is an error and not another chat type.
fn chat_type_id(id: i32, payload: &[u8]) -> Result<Vec<u8>> {
    use crate::buf::Codec;
    use crate::packets::play::{FilterMask, PackedSignature, Signature};
    use packet_ids::play::clientbound as cb;
    let mut r = Reader::new(payload);
    if id == cb::PLAYER_CHAT {
        r.uuid()?;
        r.varint()?; // the sender's message index
        if r.bool()? {
            Signature::read(&mut r)?;
        }
        r.string(256)?;
        r.i64()?;
        r.i64()?;
        for _ in 0..r.count(65536)? {
            PackedSignature::read(&mut r)?;
        }
        if r.bool()? {
            r.nbt()?;
        }
        FilterMask::read(&mut r)?;
    } else {
        r.nbt()?; // the disguised message
    }
    let prefix = r.position();
    let holder = r.varint()?;
    let tail = r.position();
    if holder <= 0 {
        return Err(crate::Error::new("an inline chat type has no registry id"));
    }
    let mut w = Writer::new();
    w.bytes(&payload[..prefix]);
    w.varint(holder - 1);
    w.bytes(&payload[tail..]);
    Ok(w.data)
}

/// mount_screen_open: 1.20.5 and 1.20.6 read the second field as the container's size, where 1.21 sends the
/// inventory columns. The saddle takes one slot, so a horse (0 columns) has 1 and a chested donkey, mule or llama
/// `1 + 3 * columns`: the mirror of `translate`'s `v1_20_5`. The window id is a byte by now (`step_1_21_1`).
fn mount_screen_open(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let container = r.u8()?;
    let columns = r.varint()?;
    let entity = r.i32()?;
    if !(0..=5).contains(&columns) {
        return Err(crate::Error::new("invalid horse inventory columns"));
    }
    let mut w = Writer::new();
    w.u8(container);
    w.varint(columns * 3 + 1);
    w.i32(entity);
    Ok(w.data)
}

/// 1.21's update_attributes as 1.20.6's: a modifier is named by a UUID, not an identifier (vanilla's own
/// modifiers keep their old UUIDs, any other gets `UUID.nameUUIDFromBytes` of its identifier).
fn update_attributes(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    w.varint(r.varint()?);
    let n = r.count(r.remaining())?;
    w.varint(n as i32);
    for _ in 0..n {
        w.varint(r.varint()?);
        w.f64(r.f64()?);
        let m = r.count(r.remaining())?;
        w.varint(m as i32);
        for _ in 0..m {
            let id = r.string(32767)?;
            w.uuid(crate::item::v1_20_5::modifier_uuid(&id));
            w.f64(r.f64()?);
            w.varint(r.varint()?);
        }
    }
    Ok(w.data)
}

/// The serverbound `use_item` the 1.20.6 client sent (`payload`, under the pinned id `id`) with the head's yaw and
/// pitch, which 1.21 reads and 1.20.6 does not send: the caller passes the client's last rotation. `None` when `id`
/// is not `use_item`.
// TODO(step3): the last rotation is the one the client sent last (Place in ClientSession); the server sets the
// player's head to it before using the item, so a rotation the client has not sent yet is not known here.
pub(super) fn serverbound(
    state: State,
    id: i32,
    payload: &[u8],
    (yaw, pitch): (f32, f32),
) -> Result<Option<Vec<u8>>> {
    use packet_ids::play::serverbound as sb;
    if (state, id) != (State::Play, sb::USE_ITEM) {
        return Ok(None);
    }
    let mut r = Reader::new(payload);
    let mut w = Writer::new();
    w.varint(r.varint()?);
    w.varint(r.varint()?);
    w.f32(yaw);
    w.f32(pitch);
    Ok(Some(w.data))
}

/// explode: 1.20.6's `ClientboundExplodePacket` ends with the sound as a holder, as 1.21's does (`ByteBufCodecs.holder`
/// over the sound event: a VarInt, 0 for an inline sound event, which follows). An inline sound passes as it is.
// TODO(step3): a registry sound (a holder id other than 0) has no name in Horizon's tables; the generic explosion
// sound is sent in its place, which is what most explosions play.
fn explode(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    r.bytes(24 + 4)?; // the centre and the strength
    let records = r.count(1 << 20)?;
    r.bytes(records * 3)?;
    r.bytes(12)?; // the push the player takes
    r.varint()?; // the block interaction
    r.varint()?; // the small explosion particle's id
    r.varint()?; // the large explosion particle's id
    let mut w = Writer::new();
    w.bytes(r.since(0));
    let holder = r.varint()?;
    w.varint(0);
    if holder == 0 {
        w.bytes(r.rest());
    } else {
        w.string("minecraft:entity.generic.explode");
        w.bool(false);
    }
    Ok(w.data)
}

/// projectile_power: 1.21 sends the power's length; 1.20.6 wants the vector.
// TODO(step3): the vector is along the direction the projectile travels, which this step does not know; a zero
// vector is sent, so the client's prediction of the projectile's push is off until the next move packet.
fn projectile_power(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let id = r.varint()?;
    r.f64()?;
    let mut w = Writer::new();
    w.varint(id);
    w.f64(0.0);
    w.f64(0.0);
    w.f64(0.0);
    Ok(w.data)
}

#[cfg(test)]
mod attribute_tests {
    use super::*;

    /// A 1.20.6 client reads a modifier as UUID, amount, operation (wiki and minecraft-data 1.20.6 agree).
    #[test]
    fn a_1_20_6_client_gets_modifier_uuids() {
        let mut w = Writer::new();
        w.varint(9); // entity
        w.varint(1);
        w.varint(0); // armor
        w.f64(0.0);
        w.varint(1);
        w.string("minecraft:armor.boots");
        w.f64(3.0);
        w.varint(0);
        let out = update_attributes(&w.data).unwrap();
        let mut r = Reader::new(&out);
        assert_eq!(
            (
                r.varint().unwrap(),
                r.varint().unwrap(),
                r.varint().unwrap()
            ),
            (9, 1, 0)
        );
        assert_eq!(r.f64().unwrap(), 0.0);
        assert_eq!(r.varint().unwrap(), 1);
        assert_eq!(
            r.uuid().unwrap(),
            crate::item::v1_20_5::modifier_uuid("minecraft:armor.boots")
        );
        assert_eq!((r.f64().unwrap(), r.varint().unwrap()), (3.0, 0));
        assert_eq!(r.remaining(), 0);
    }
}

#[cfg(test)]
mod tests {
    //! Each change written here is read back with `translate`'s 1.20.6 reader: the mirror, both ways.
    use super::*;
    use crate::adapter::{ServerVersion, session::Session, translate};

    /// A 1.21 `level_particles` for a particle with no data, as 1.21 sends it.
    fn level_particles_1_21() -> Vec<u8> {
        let mut w = Writer::new();
        w.bool(false);
        for v in [1.5, 64.0, -2.25] {
            w.f64(v);
        }
        for v in [0.5, 0.5, 0.5, 0.1] {
            w.f32(v);
        }
        w.i32(3);
        w.varint(7); // the particle
        w.data
    }

    /// Both 1.20.6's and 1.21's clients (ClientboundLevelParticlesPacket) read the particle after the count, as 1.21
    /// sends it: the step leaves the packet alone.
    #[test]
    fn a_particle_stays_after_its_count_in_1_20_6() {
        let original = level_particles_1_21();
        let id = packet_ids::play::clientbound::LEVEL_PARTICLES;
        assert_eq!(
            clientbound(
                State::Play,
                id,
                &original,
                ServerVersion::V1_20_6.ids().unwrap()
            )
            .unwrap(),
            None
        );
        assert_eq!(original.len(), 1 + 24 + 16 + 4 + 1);
        assert_eq!(original.last(), Some(&7));
    }

    #[test]
    fn an_inline_explosion_sound_is_1_20_6_s_alone() {
        let session = Session::new(ServerVersion::V1_20_6);
        let mut w = Writer::new();
        for v in [1.0, 2.0, 3.0] {
            w.f64(v);
        }
        w.f32(4.0);
        w.varint(1);
        w.bytes(&[1, 2, 3]);
        for v in [0.1f32, 0.2, 0.3] {
            w.f32(v);
        }
        w.varint(0); // block interaction
        w.varint(2); // small particle
        w.varint(3); // large particle
        w.varint(0); // the inline sound (holder 0 in 1.21)
        w.string("minecraft:entity.generic.explode");
        w.bool(false);
        let original = w.data;
        let id = packet_ids::play::clientbound::EXPLODE;
        let down = clientbound(
            State::Play,
            id,
            &original,
            ServerVersion::V1_20_6.ids().unwrap(),
        )
        .unwrap()
        .unwrap();
        let mut r = Reader::new(&down);
        r.bytes(24 + 4 + 1 + 3 + 12).unwrap();
        assert_eq!(r.varint().unwrap(), 0);
        assert_eq!(r.varint().unwrap(), 2);
        assert_eq!(r.varint().unwrap(), 3);
        assert_eq!(r.varint().unwrap(), 0);
        assert_eq!(r.string(32767).unwrap(), "minecraft:entity.generic.explode");
        let up = translate::client_layout_v1_20_6::clientbound(&session, State::Play, id, &down)
            .unwrap()
            .unwrap();
        assert_eq!(up, original);
    }

    #[test]
    fn a_1_20_6_explosion_keeps_its_inline_sound_holder_byte() {
        // Literal bytes: centre (1,2,3), power 4, no records, knockback 0, interaction 0, particles 2 and 3, then
        // the holder 0 and the inline sound "a:b" without a range. 1.20.6's client reads the holder first.
        let mut input = Vec::new();
        for v in [1.0f64, 2.0, 3.0] {
            input.extend_from_slice(&v.to_be_bytes());
        }
        input.extend_from_slice(&4.0f32.to_be_bytes());
        input.push(0); // records
        input.extend_from_slice(&[0u8; 12]);
        input.extend_from_slice(&[0, 2, 3]); // interaction, small, large
        input.extend_from_slice(&[0, 3, b'a', b':', b'b', 0]); // holder 0, "a:b", no range
        let id = packet_ids::play::clientbound::EXPLODE;
        let down = clientbound(
            State::Play,
            id,
            &input,
            ServerVersion::V1_20_6.ids().unwrap(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(down, input);
        // A registry holder becomes the generic explosion sound, still behind holder 0.
        let mut registry = input[..input.len() - 6].to_vec();
        registry.extend_from_slice(&[7]);
        let down = clientbound(
            State::Play,
            id,
            &registry,
            ServerVersion::V1_20_6.ids().unwrap(),
        )
        .unwrap()
        .unwrap();
        let mut want = input[..input.len() - 6].to_vec();
        want.push(0);
        want.push(32);
        want.extend_from_slice(b"minecraft:entity.generic.explode");
        want.push(0);
        assert_eq!(down, want);
    }

    #[test]
    fn a_projectile_power_is_sent_as_a_vector_of_zero_and_read_as_its_length() {
        let session = Session::new(ServerVersion::V1_20_6);
        let id = packet_ids::play::clientbound::PROJECTILE_POWER;
        let mut w = Writer::new();
        w.varint(4);
        w.f64(5.0);
        let down = clientbound(
            State::Play,
            id,
            &w.data,
            ServerVersion::V1_20_6.ids().unwrap(),
        )
        .unwrap()
        .unwrap();
        let mut r = Reader::new(&down);
        assert_eq!(r.varint().unwrap(), 4);
        assert_eq!(
            [r.f64().unwrap(), r.f64().unwrap(), r.f64().unwrap()],
            [0.0; 3]
        );
        let mut v = Writer::new();
        v.varint(4);
        v.f64(0.0);
        v.f64(3.0);
        v.f64(4.0);
        let up = translate::client_layout_v1_20_6::clientbound(&session, State::Play, id, &v.data)
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&up);
        assert_eq!(r.varint().unwrap(), 4);
        assert_eq!(r.f64().unwrap(), 5.0);
    }

    /// 1.20.5 and 1.20.6 read merchant_offers like 1.21 (MerchantOffer.STREAM_CODEC in the 1.20.6 client jar: ItemCost,
    /// ItemStack, optional ItemCost, then the same fields), so the packet passes this step unchanged. A 1.20.5 client
    /// was disconnected with "Empty ItemStack not allowed" when the costs were rewritten as stacks.
    #[test]
    fn a_merchant_offer_passes_unchanged_to_1_20_6() {
        let ids = ServerVersion::V1_20_6.ids().unwrap();
        let id = packet_ids::play::clientbound::MERCHANT_OFFERS;
        let mut w = Writer::new();
        w.varint(7); // the window
        w.varint(1); // one offer
        w.varint(42); // the first cost: item, count, no component predicates
        w.varint(2);
        w.varint(0);
        w.varint(1); // the output: count 1, item 9, no components added or removed
        w.varint(9);
        w.varint(0);
        w.varint(0);
        w.bool(false); // no second cost
        w.bool(false); // not disabled
        w.i32(0);
        w.i32(12);
        w.i32(1);
        w.i32(0);
        w.f32(0.05);
        w.i32(0);
        w.varint(2); // level
        w.varint(0); // experience
        w.bool(true);
        w.bool(true);
        assert!(
            clientbound(State::Play, id, &w.data, ids)
                .unwrap()
                .is_none()
        );
    }

    /// A signed-less player_chat in 1.21.1's layout (the global index is gone by now) whose chat type is the pinned
    /// holder `holder`, followed by a name and a target.
    fn chat_bytes(player: bool, holder: i32) -> Vec<u8> {
        let mut w = Writer::new();
        if player {
            w.uuid(1);
            w.varint(3); // the sender's message index
            w.bool(false); // no signature
            w.string("Wire message");
            w.i64(12345);
            w.i64(99);
            w.varint(0); // no last-seen messages
            w.bool(false); // no unsigned content
            w.varint(0); // the filter mask passes
        } else {
            w.nbt(&horizon_core::nbt::Tag::String("Wire message".into()));
        }
        w.varint(holder);
        w.nbt(&horizon_core::nbt::Tag::String("Wire".into()));
        w.bool(true);
        w.nbt(&horizon_core::nbt::Tag::String("Target".into()));
        w.data
    }

    /// 1.20.5 and 1.20.6 read `ChatType.Bound.chatType` with `ByteBufCodecs.holderRegistry` (the registry id as it
    /// is), where 1.21 reads `ByteBufCodecs.holder` (id + 1, 0 for an inline value), and the pinned packets write
    /// the latter. Sent as it was, plain chat (`minecraft:chat`, id 0) arrived as `minecraft:emote_command`.
    #[test]
    fn a_1_20_6_chat_type_is_the_registry_id_not_the_holder_id() {
        use packet_ids::play::clientbound as cb;
        let ids = ServerVersion::V1_20_6.ids().unwrap();
        for id in [cb::PLAYER_CHAT, cb::DISGUISED_CHAT] {
            for chat_type in [0, 1, 2, 5] {
                let player = id == cb::PLAYER_CHAT;
                let down = clientbound(State::Play, id, &chat_bytes(player, chat_type + 1), ids)
                    .unwrap()
                    .unwrap();
                assert_eq!(down, chat_bytes(player, chat_type), "chat type {chat_type}");
            }
        }
    }

    /// Only a registry entry can be written for 1.20.6's `holderRegistry`: an inline chat type (holder 0, which the
    /// pinned packets never write) is refused, not sent as some other type.
    #[test]
    fn a_1_20_6_chat_with_an_inline_chat_type_is_refused() {
        use packet_ids::play::clientbound as cb;
        let ids = ServerVersion::V1_20_6.ids().unwrap();
        for id in [cb::PLAYER_CHAT, cb::DISGUISED_CHAT] {
            let player = id == cb::PLAYER_CHAT;
            assert!(clientbound(State::Play, id, &chat_bytes(player, 0), ids).is_err());
        }
    }

    /// 1.20.5 and 1.20.6 read `ClientboundHorseScreenOpenPacket`'s second field as the container's size
    /// (`new SimpleContainer(size)`, 1 for a horse, `1 + 3 * columns` for a chested donkey, mule or llama), where
    /// 1.21 sends the columns. Sent as they were, a donkey's menu got a 5-slot container.
    #[test]
    fn a_1_20_6_horse_screen_gets_the_container_size_and_not_the_columns() {
        let ids = ServerVersion::V1_20_6.ids().unwrap();
        let id = packet_ids::play::clientbound::MOUNT_SCREEN_OPEN;
        let bytes = |columns: i32| {
            let mut w = Writer::new();
            w.u8(7); // the window, a byte since the 1.21.1 step
            w.varint(columns);
            w.i32(42);
            w.data
        };
        for (columns, size) in [(0, 1), (1, 4), (3, 10), (5, 16)] {
            let down = clientbound(State::Play, id, &bytes(columns), ids)
                .unwrap()
                .unwrap();
            assert_eq!(down, bytes(size), "{columns} columns");
        }
        assert!(clientbound(State::Play, id, &bytes(-1), ids).is_err());
        assert!(clientbound(State::Play, id, &bytes(6), ids).is_err());
        assert!(clientbound(State::Play, id, &bytes(5)[..5], ids).is_err());
    }

    #[test]
    fn a_1_20_6_use_item_gets_the_clients_last_rotation() {
        let session = Session::new(ServerVersion::V1_20_6);
        let id = packet_ids::play::serverbound::USE_ITEM;
        let mut w = Writer::new();
        w.varint(0); // main hand
        w.varint(5); // the sequence
        let up = serverbound(State::Play, id, &w.data, (1.5, -2.0))
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&up);
        assert_eq!((r.varint().unwrap(), r.varint().unwrap()), (0, 5));
        assert_eq!((r.f32().unwrap(), r.f32().unwrap()), (1.5, -2.0));
        let (mapped, back) = translate::serverbound(&session, State::Play, id, &up)
            .unwrap()
            .unwrap();
        assert_eq!(
            Some(mapped),
            ServerVersion::V1_20_6.serverbound_id(State::Play, id)
        );
        assert_eq!(back, w.data);
    }
}
