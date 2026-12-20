//! 26.4 to 26.4.1: `ServerboundSetGameRulePacket` names a rule by its registry id (it was an identifier) and
//! caps the entries at 256 and a value at 64 characters. Nothing else on the wire changed (the packet
//! reports, registries and every network class were compared).
use crate::{
    Result,
    buf::{Codec, Reader, Writer},
    packets::play::{GameRuleId, SetGameRuleEntry},
};

/// A 26.4.1 set-game-rule body as a 26.4 server reads it: identifiers, not ids.
pub(crate) fn game_rule_down(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let count = r.varint()?;
    let mut w = Writer::new();
    w.varint(count);
    for _ in 0..count {
        let name = GameRuleId::read(&mut r)?;
        let value = r.string(32767)?;
        crate::buf::Ident::write(&name, &mut w);
        w.string(&value);
    }
    Ok(w.data)
}

/// A 26.4 client's set-game-rule body as 26.4.1 reads it. A rule outside the vanilla registry keeps its
/// identifier behind the escape id; an entry whose value is over the new 64 characters is dropped, as the
/// new server would refuse it.
pub(crate) fn game_rule_up(payload: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(payload);
    let count = r.varint()?;
    let mut kept = Vec::new();
    for _ in 0..count {
        let name = crate::buf::Ident::read(&mut r)?;
        let value = r.string(32767)?;
        if value.chars().count() <= 64
            && kept.len() < crate::packets::play::MAX_SET_GAME_RULE_ENTRIES
        {
            kept.push(SetGameRuleEntry { name, value });
        }
    }
    let mut w = Writer::new();
    w.varint(kept.len() as i32);
    for entry in &kept {
        GameRuleId::write(&entry.name, &mut w);
        w.string(&entry.value);
    }
    Ok(w.data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        State,
        adapter::{ServerVersion, session::Session, translate},
        ids,
    };

    const BY_ID: &[u8] = b"\x02\x12\x04true\x3b\x0amymod:rule\x011";
    const BY_NAME: &[u8] = b"\x02\x18minecraft:keep_inventory\x04true\x0amymod:rule\x011";

    #[test]
    fn a_26_4_server_is_sent_the_rule_by_identifier() {
        assert_eq!(game_rule_down(BY_ID).unwrap(), BY_NAME);
        let session = Session::new(ServerVersion::V26_4);
        let (id, body) = translate::serverbound(
            &session,
            State::Play,
            ids::play::serverbound::SET_GAME_RULE,
            BY_ID,
        )
        .unwrap()
        .unwrap();
        assert_eq!(id, ids::play::serverbound::SET_GAME_RULE);
        assert_eq!(body, BY_NAME);
    }

    #[test]
    fn a_26_4_client_rule_by_identifier_reaches_the_new_server_by_id() {
        assert_eq!(game_rule_up(BY_NAME).unwrap(), BY_ID);
        let long = format!("\x01\x18minecraft:keep_inventory\x41{}", "x".repeat(65));
        assert_eq!(game_rule_up(long.as_bytes()).unwrap(), b"\x00");
    }

    // A 26.4 server's or client's packets are in the pinned layout: nothing but the game rule changes. The
    // bodies below are 26.4's: a 26.3 step run over them would misread or fail (26.4's login and respawn have no
    // seed or debug flag, its explode no knockback or sound flag, its player_action has cancel_use_item at 7).
    use crate::adapter::ClientSession;

    const SHORT: &[u8] = &[1, 2, 3, 4, 5];

    #[test]
    fn a_26_4_servers_play_packets_reach_horizon_untouched() {
        let session = Session::new(ServerVersion::V26_4);
        for id in [
            ids::play::clientbound::LOGIN,
            ids::play::clientbound::RESPAWN,
            ids::play::clientbound::EXPLODE,
            ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT,
            ids::play::clientbound::LIGHT_UPDATE,
            ids::play::clientbound::LEVEL_PARTICLES,
            ids::play::clientbound::MOVE_ENTITY_POS,
            ids::play::clientbound::ENTITY_POSITION_SYNC,
            ids::play::clientbound::ANIMATE,
        ] {
            let sent = translate::clientbound(&session, State::Play, id, SHORT).unwrap();
            assert_eq!(sent, Some((id, None)), "packet {id}");
        }
    }

    #[test]
    fn a_26_4_clients_play_packets_reach_the_server_untouched() {
        let session = Session::new(ServerVersion::V26_4);
        // cancel_use_item (7), a 26.4 action: pos, direction, sequence follow.
        let cancel: &[u8] = &[7, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0];
        for (id, payload) in [
            (ids::play::serverbound::PLAYER_ACTION, cancel),
            (ids::play::serverbound::PUNCH, &[][..]),
            (ids::play::serverbound::ACCEPT_TELEPORTATION, &[9][..]),
        ] {
            let sent = translate::serverbound(&session, State::Play, id, payload).unwrap();
            assert_eq!(sent, Some((id, payload.to_vec())), "packet {id}");
        }
    }

    #[test]
    fn a_26_4_client_gets_every_packet_as_the_server_wrote_it() {
        let session = ClientSession::in_play(ServerVersion::V26_4);
        for id in [
            ids::play::clientbound::LOGIN,
            ids::play::clientbound::RESPAWN,
            ids::play::clientbound::EXPLODE,
            ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT,
            ids::play::clientbound::LIGHT_UPDATE,
            ids::play::clientbound::ENTITY_POSITION_SYNC,
            ids::play::clientbound::SET_ENTITY_DATA,
        ] {
            let mut body = vec![id as u8];
            body.extend_from_slice(SHORT);
            assert_eq!(session.clientbound(&body).unwrap(), Some(body), "{id}");
        }
    }

    #[test]
    fn a_26_4_client_packet_reaches_the_server_as_it_wrote_it() {
        let session = ClientSession::in_play(ServerVersion::V26_4);
        let cancel = vec![7, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0];
        for id in [
            ids::play::serverbound::PLAYER_ACTION,
            ids::play::serverbound::PUNCH,
            ids::play::serverbound::SET_CARRIED_ITEM,
        ] {
            let sent = session.serverbound(id, cancel.clone()).unwrap();
            assert_eq!(sent, Some((id, cancel.clone())), "packet {id}");
        }
    }

    #[test]
    fn a_26_4_login_finished_keeps_its_connection_options() {
        // The login finished a 26.4 server sends ends with the connection options; they stay for a 26.4 client.
        let session = ClientSession::new(ServerVersion::V26_4);
        let body = vec![ids::login::clientbound::LOGIN_FINISHED as u8, 1, 2, 3, 4];
        assert_eq!(session.clientbound(&body).unwrap(), Some(body));
    }

    #[test]
    fn a_26_4_handshake_keeps_a_host_of_a_thousand_characters() {
        let session = Session::new(ServerVersion::V26_4);
        let mut sent = vec![0, 0x8b, 0x06, 0xe8, 0x07];
        sent.extend(std::iter::repeat_n(b'a', 1000));
        sent.extend([0x63, 0xdd, 2]);
        let mut expected = sent.clone();
        expected[1] = 0x8a; // protocol 778, not the pinned 779
        assert_eq!(session.serverbound(&sent).unwrap(), Some(expected));
    }
}
