//! `player_send_packet`: a server mod's clientbound play packet, sent as it is to one player.
use super::Game;
use horizon_protocol::packets::play::Clientbound as C;
use mod_api::{ClientboundPlayPacket, PlayerRef, SendPacketError, SendPacketsError};

/// Vanilla's bundle size limit (`BundlerInfo.BUNDLE_SIZE_LIMIT`).
const BUNDLE_LIMIT: usize = 4096;

/// The presentation packets a mod may send as a list. Connection and gameplay
/// transitions (disconnect, keep-alive, respawn, start-configuration) and custom
/// payloads stay behind their existing APIs, so they are not listed here.
const PRESENTATION: &[&str] = &[
    "add_entity",
    "animate",
    "block_destruction",
    "block_entity_data",
    "block_event",
    "block_update",
    "boss_event",
    "clear_titles",
    "entity_event",
    "entity_position_sync",
    "hurt_animation",
    "level_event",
    "level_particles",
    "map_item_data",
    "move_entity_pos",
    "move_entity_pos_rot",
    "move_entity_rot",
    "player_info_remove",
    "player_info_update",
    "remove_entities",
    "reset_score",
    "rotate_head",
    "set_action_bar_text",
    "set_display_objective",
    "set_entity_data",
    "set_entity_link",
    "set_entity_motion",
    "set_equipment",
    "set_objective",
    "set_player_team",
    "set_score",
    "set_subtitle_text",
    "set_time",
    "set_title_text",
    "set_titles_animation",
    "sound",
    "sound_entity",
    "stop_sound",
    "system_chat",
    "tab_list",
    "teleport_entity",
    "waypoint",
];

impl Game<'_> {
    /// Sends `packet` to that player's client as it is (`ServerPlayer.connection.send`),
    /// once its body decodes whole as the named clientbound play packet. See the declaration
    /// in `host/network.rs` for the errors.
    pub(super) fn player_send_packet(
        &mut self,
        player: PlayerRef,
        packet: ClientboundPlayPacket,
    ) -> Result<(), SendPacketError> {
        if self.remote.is_some() {
            return Err(SendPacketError::NotConnected);
        }
        let reachable = self.native_acting_player() == Some(player)
            || self.online_player_record(player).is_some();
        if !reachable {
            return Err(SendPacketError::NotConnected);
        }
        let decoded = decode(packet)?;
        if self.native_send(player.uuid(), decoded) {
            Ok(())
        } else {
            Err(SendPacketError::NotConnected)
        }
    }

    /// Sends `packets` to that player's client in order, after the whole list
    /// validates: a refused packet sends none of the list. Only the
    /// presentation packets in `PRESENTATION` may be sent this way. With
    /// `bundle`, two or more packets go between bundle delimiters. See the
    /// declaration in `host/network.rs` for the errors.
    pub(super) fn player_send_packets(
        &mut self,
        player: PlayerRef,
        packets: Vec<ClientboundPlayPacket>,
        bundle: bool,
    ) -> Result<(), SendPacketsError> {
        if self.remote.is_some() {
            return Err(SendPacketsError::NotConnected);
        }
        // A fake acting player has no connection, so it is not reachable even
        // for an empty list, which would otherwise succeed without sending.
        let reachable = (self.native_acting_player() == Some(player) && !self.lan_acting_fake)
            || self.online_player_record(player).is_some();
        if !reachable {
            return Err(SendPacketsError::NotConnected);
        }
        let decoded = decode_batch(packets, bundle)?;
        if decoded.is_empty() || self.native_send_all(player.uuid(), decoded) {
            Ok(())
        } else {
            Err(SendPacketsError::NotConnected)
        }
    }
}

/// The whole list as the player's client would read it, bundle delimiters
/// included when asked. Nothing is sent unless every packet validates.
fn decode_batch(
    packets: Vec<ClientboundPlayPacket>,
    bundle: bool,
) -> Result<Vec<C>, SendPacketsError> {
    if bundle && packets.len() > BUNDLE_LIMIT {
        return Err(SendPacketsError::BundleTooLong {
            size: packets.len() as u64,
            limit: BUNDLE_LIMIT as u64,
        });
    }
    let mut decoded = Vec::with_capacity(packets.len() + 2);
    if bundle && packets.len() >= 2 {
        decoded.push(C::BundleDelimiter(horizon_protocol::packets::Empty));
    }
    for (index, packet) in packets.into_iter().enumerate() {
        decoded.push(decode_presentational(packet).map_err(|error| {
            SendPacketsError::Packet {
                index: index as u64,
                error,
            }
        })?);
    }
    if bundle && decoded.len() >= 3 {
        decoded.push(C::BundleDelimiter(horizon_protocol::packets::Empty));
    }
    Ok(decoded)
}

/// One presentation packet, strictly: allowlisted name, modeled codec, and a
/// body that re-encodes to itself, so a tolerant decoder dropping part of the
/// body (an unsupported entity-data serializer) cannot pass it.
fn decode_presentational(packet: ClientboundPlayPacket) -> Result<C, SendPacketError> {
    let id = match packet.id.namespace() {
        "minecraft" if PRESENTATION.contains(&packet.id.path()) => {
            horizon_protocol::ids::play::clientbound::NAMES
                .iter()
                .position(|name| *name == packet.id.path())
        }
        _ => None,
    }
    .ok_or_else(|| SendPacketError::UnknownPacket {
        id: packet.id.clone(),
    })?;
    let body = packet.body.clone();
    let decoded = decode(packet)?;
    if matches!(decoded, C::Unknown(..)) {
        return Err(SendPacketError::UnknownPacket {
            id: mod_api::Identifier::parse(&format!(
                "minecraft:{}",
                horizon_protocol::ids::play::clientbound::NAMES[id]
            ))
            .expect("packet name is an identifier"),
        });
    }
    let mut expected = horizon_protocol::buf::Writer::new();
    expected.varint(id as i32);
    expected.bytes(&body);
    if decoded.encode() != expected.data {
        return Err(SendPacketError::InvalidBody);
    }
    Ok(decoded)
}

/// The packet the name and body make, as the player's client would read it.
fn decode(packet: ClientboundPlayPacket) -> Result<C, SendPacketError> {
    let id = match packet.id.namespace() {
        "minecraft" => horizon_protocol::ids::play::clientbound::NAMES
            .iter()
            .position(|name| *name == packet.id.path()),
        _ => None,
    }
    .ok_or(SendPacketError::UnknownPacket {
        id: packet.id.clone(),
    })?;
    let decoded =
        C::decode(id as i32, &packet.body).map_err(|error| match error.payload_limit() {
            Some(detail) => SendPacketError::PayloadTooLarge {
                size: detail.size as u64,
                limit: detail.limit as u64,
            },
            None => SendPacketError::InvalidBody,
        })?;
    // The engine's own channels carry its state; a mod's bytes there would be read as it.
    if let C::CustomPayload(payload) = &decoded
        && payload.channel.starts_with("horizon:")
    {
        return Err(SendPacketError::InvalidBody);
    }
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::{
        C, ClientboundPlayPacket, SendPacketError, SendPacketsError, decode, decode_batch,
    };
    use horizon_protocol::buf::Writer;
    use mod_api::Identifier;

    fn packet(id: &str, body: Vec<u8>) -> ClientboundPlayPacket {
        ClientboundPlayPacket::new(Identifier::parse(id).unwrap(), body)
    }
    fn payload(channel: &str, len: usize) -> ClientboundPlayPacket {
        let mut body = Writer::new();
        body.string(channel);
        body.bytes(&vec![0; len]);
        packet("minecraft:custom_payload", body.data)
    }

    /// The body must decode whole as the named packet; a custom payload keeps vanilla's
    /// clientbound limit and stays off the engine's channels.
    #[test]
    fn a_mod_packet_is_checked_as_the_client_reads_it() {
        let mut ping = Writer::new();
        ping.i32(7);
        assert!(matches!(
            decode(packet("minecraft:ping", ping.data.clone())),
            Ok(C::Ping(_))
        ));
        ping.bytes(&[0]);
        assert_eq!(
            decode(packet("minecraft:ping", ping.data)).err(),
            Some(SendPacketError::InvalidBody)
        );
        for unknown in ["minecraft:no_such_packet", "test:ping"] {
            assert_eq!(
                decode(packet(unknown, Vec::new())).err(),
                Some(SendPacketError::UnknownPacket {
                    id: Identifier::parse(unknown).unwrap()
                })
            );
        }
        let limit = horizon_protocol::packets::custom_payload::CLIENTBOUND_LIMIT;
        assert!(decode(payload("voicechat:secret", limit)).is_ok());
        assert!(matches!(
            decode(payload("voicechat:secret", limit + 1)),
            Err(SendPacketError::PayloadTooLarge { .. })
        ));
        assert_eq!(
            decode(payload("horizon:mod_net", 1)).err(),
            Some(SendPacketError::InvalidBody)
        );
    }

    fn set_time(game_time: i64) -> ClientboundPlayPacket {
        let mut body = Writer::new();
        body.i64(game_time);
        body.varint(0);
        packet("minecraft:set_time", body.data)
    }

    /// The list validates whole before anything is sent: only presentation
    /// packets, strict bodies, bundle delimiters around two or more, and the
    /// bundle cap checked before per-packet validation.
    #[test]
    fn a_packet_list_is_checked_whole() {
        let bundled = decode_batch(vec![set_time(5), set_time(6)], true).unwrap();
        assert_eq!(bundled.len(), 4);
        assert!(matches!(bundled[0], C::BundleDelimiter(_)));
        assert!(matches!(bundled[3], C::BundleDelimiter(_)));
        assert!(decode_batch(Vec::new(), true).unwrap().is_empty());
        assert_eq!(decode_batch(vec![set_time(5)], true).unwrap().len(), 1);
        assert_eq!(decode_batch(vec![set_time(5), set_time(6)], false).unwrap().len(), 2);

        // A connection transition at index 1 refuses the whole list.
        assert_eq!(
            decode_batch(
                vec![set_time(5), packet("minecraft:disconnect", Vec::new())],
                true
            )
            .err(),
            Some(SendPacketsError::Packet {
                index: 1,
                error: SendPacketError::UnknownPacket {
                    id: Identifier::parse("minecraft:disconnect").unwrap()
                }
            })
        );
        // An unmodeled packet the decoder would pass through opaque is refused.
        assert!(matches!(
            decode_batch(vec![packet("minecraft:command_suggestions", Vec::new())], false),
            Err(SendPacketsError::Packet {
                index: 0,
                error: SendPacketError::UnknownPacket { .. }
            })
        ));
        // The cap is checked before the bad packet inside the list.
        assert_eq!(
            decode_batch(
                vec![packet("minecraft:disconnect", Vec::new()); 4097],
                true
            )
            .err(),
            Some(SendPacketsError::BundleTooLong {
                size: 4097,
                limit: 4096
            })
        );
        // Entity data: terminator-only passes, an unsupported serializer does not.
        let mut ok = Writer::new();
        ok.varint(1);
        ok.bytes(&[0xff]);
        assert!(decode_batch(vec![packet("minecraft:set_entity_data", ok.data)], false).is_ok());
        let mut bad = Writer::new();
        bad.varint(1);
        bad.bytes(&[0x01, 0x7f]);
        assert_eq!(
            decode_batch(vec![packet("minecraft:set_entity_data", bad.data)], false).err(),
            Some(SendPacketsError::Packet {
                index: 0,
                error: SendPacketError::InvalidBody
            })
        );
    }
}
