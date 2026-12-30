//! `serverbound_packet`: the game's half of a play packet the hub holds for the mods.
use super::Game;
use horizon_protocol::packets::play::Serverbound as S;

/// A packet's bytes after its id.
fn body_of(packet: &S) -> Vec<u8> {
    let encoded = packet.encode();
    let mut reader = horizon_protocol::buf::Reader::new(&encoded);
    let _ = reader.varint();
    reader.rest().to_vec()
}

/// The protocol id a packet type id in `#[listener(packets = ...)]` names, when it is a
/// serverbound play packet.
pub(super) fn play_packet_id(filter: &str) -> Option<i32> {
    play_packet_index(horizon_protocol::ids::play::serverbound::NAMES, filter)
}

fn play_packet_index(names: &[&str], filter: &str) -> Option<i32> {
    let path = match filter.split_once(':') {
        Some((namespace, path)) if namespace.is_empty() || namespace == "minecraft" => path,
        Some(_) => return None,
        None => filter,
    };
    names
        .iter()
        .position(|name| *name == path)
        .and_then(|id| i32::try_from(id).ok())
}

/// The selections, as (mod id, packet type id), that name no serverbound play packet.
fn unknown_selections<'a>(selections: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    selections
        .iter()
        .filter(|(_, filter)| play_packet_id(filter).is_none())
        .copied()
        .collect()
}

/// Warns at start of each `#[listener(packets = ...)]` id that names no play packet in its direction,
/// so its listener is not silently never called.
pub(in crate::game) fn warn_unknown_packet_ids() {
    let clientbound = horizon_protocol::ids::play::clientbound::NAMES;
    for (module, filter) in mod_api::__private::client_packet_body_selections() {
        if filter != "horizon:unknown" && play_packet_index(clientbound, filter).is_none() {
            log::warn!(
                "Horizon: mod {module} listens for clientbound packet {filter}, which does not exist"
            );
        }
    }
    let selections = mod_api::__private::serverbound_packet_body_selections();
    for (module, filter) in unknown_selections(&selections) {
        log::warn!(
            "Horizon: mod {module} listens for serverbound packet {filter}, which does not exist"
        );
    }
}

/// What a mod's edit of `body` makes of `packet`: None when it left the bytes alone, the packet
/// decoded from the new bytes otherwise, or an error when they are no packet of that type.
fn rewritten(packet: &S, original: &[u8], body: &[u8]) -> Option<horizon_protocol::Result<S>> {
    (body != original).then(|| S::decode(packet.id(), body))
}

impl Game<'_> {
    /// The hub holds guest `conn`'s next packet: the mods hear it with the player's state swapped in
    /// and nothing of the hub borrowed (`serverbound_packet`, then `serverbound_packet_body` for a
    /// packet it let through, whose edited body replaces the packet), then the hub handles the
    /// packet or drops it. The ruling is always given, also when the player is gone, so the hub never keeps a packet nobody rules on.
    pub(in crate::game) fn lan_packet_heard(&mut self, conn: u32) {
        let heard = self.lan.as_ref().and_then(|host| {
            let (player, packet) = host.hub.heard_packet(conn)?;
            let view = super::native_hooks::serverbound_packet_view(packet);
            let body_listened = mod_api::__private::serverbound_packet_body_listened(&view);
            Some((player, view, packet.clone(), body_listened))
        });
        let mut canceled = false;
        let mut replacement = None;
        if let Some((player, view, packet, body_listened)) = heard {
            let mut original = Vec::new();
            let mut body = Vec::new();
            let mut body_ran = false;
            self.as_guest(conn, |game| {
                game.native_serverbound_packet(player, &view, &mut canceled);
                if !canceled && body_listened {
                    original = body_of(&packet);
                    body = original.clone();
                    body_ran = true;
                    game.native_serverbound_packet_body(player, &view, &mut body, &mut canceled);
                }
            });
            if !canceled && body_ran {
                match rewritten(&packet, &original, &body) {
                    None => {}
                    Some(Ok(new)) => replacement = Some(new),
                    Some(Err(error)) => {
                        log::debug!(
                            "Horizon: a mod rewrote {} into nothing: {error}",
                            packet.name()
                        );
                        canceled = true;
                    }
                }
            }
        }
        if let Some(host) = self.lan.as_mut() {
            if let Some(new) = replacement {
                host.hub.replace_heard_packet(conn, new);
            }
            host.hub.rule_packet(conn, !canceled);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::packets::play::{MovePlayerRot, Serverbound};

    fn turn(yaw: f32) -> S {
        Serverbound::MovePlayerRot(MovePlayerRot {
            yaw,
            pitch: 0.0,
            flags: 1,
        })
    }

    #[test]
    fn packet_selection_names_resolve_to_serverbound_play_ids() {
        use horizon_protocol::ids::play::serverbound::SIGN_UPDATE;
        assert_eq!(play_packet_id("minecraft:sign_update"), Some(SIGN_UPDATE));
        assert_eq!(play_packet_id("sign_update"), Some(SIGN_UPDATE));
        assert_eq!(play_packet_id(":sign_update"), Some(SIGN_UPDATE));
        assert_eq!(play_packet_id("example:sign_update"), None);
        assert_eq!(play_packet_id("minecraft:not_a_packet"), None);
    }

    #[test]
    fn only_ids_of_no_play_packet_are_warned_about() {
        let selections = [
            ("a", "minecraft:sign_update"),
            ("a", "minecraft:sign_updat"),
            ("b", "example:sign_update"),
        ];
        assert_eq!(
            unknown_selections(&selections),
            [("a", "minecraft:sign_updat"), ("b", "example:sign_update")]
        );
    }

    #[test]
    fn the_body_is_what_follows_the_id() {
        let packet = turn(40.0);
        let encoded = packet.encode();
        let body = body_of(&packet);
        assert!(encoded.ends_with(&body));
        assert_eq!(encoded.len(), body.len() + 1, "one id byte");
        assert_eq!(S::decode(packet.id(), &body).unwrap(), packet);
    }

    #[test]
    fn only_a_changed_body_rewrites_the_packet() {
        let packet = turn(40.0);
        let original = body_of(&packet);
        assert!(rewritten(&packet, &original, &original).is_none());
        let changed = body_of(&turn(90.0));
        assert_eq!(
            rewritten(&packet, &original, &changed).unwrap().unwrap(),
            turn(90.0)
        );
        // Bytes that are no such packet are an error, which the game turns into a cancel.
        assert!(
            rewritten(&packet, &original, &original[..2])
                .unwrap()
                .is_err()
        );
    }
}
