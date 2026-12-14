//! `server_packet`: the game's half of the play packets a player's sender staged for the mods.
//!
//! A mod names the packet ids it rules on (`watch_outgoing_packets`). Packets of other ids are sent
//! at once, as without a mod. The first packet of a watched id a player is sent starts staging on
//! that player's sender ([`PlayerSender::set_staging`]): it and every packet sent after it that
//! tick are held, so nothing overtakes it. Once a tick, just before the tick's flush, the game takes
//! each staging guest's packets, fires the hook for each with that player's state swapped in and
//! nothing of the hub borrowed, and gives the rulings back ([`PlayerSender::release_ruled`]), which
//! hands the packets over and ends the staging. A player is delayed only in a tick in which they are
//! sent a watched packet, and then by the rest of that tick.
use super::Game;
use horizon_client::lan::{Ruling, outgoing_watch};
use mod_api::ClientPacket;

/// What the mods rule on one encoded packet (`body`: its id as a varint, then its bytes). `hook` is
/// the hook's call: the packet id, its view, whether a mod sent it (`from_mod`), the bytes after the
/// id (edit them to rewrite) and the cancel flag.
fn rule_body(
    body: &[u8],
    from_mod: bool,
    hook: impl FnOnce(i32, &ClientPacket, bool, &mut Vec<u8>, &mut bool),
) -> Ruling {
    let mut reader = horizon_protocol::buf::Reader::new(body);
    let Ok(id) = reader.varint() else {
        return Ruling::Keep;
    };
    let rest = reader.rest();
    let view = super::native_hooks::clientbound_body_view(id, rest);
    let mut edited = rest.to_vec();
    let mut canceled = false;
    hook(id, &view, from_mod, &mut edited, &mut canceled);
    if canceled {
        Ruling::Cancel
    } else if edited != rest {
        let mut bytes = Vec::with_capacity(edited.len() + 5);
        horizon_protocol::buf::write_varint(&mut bytes, id);
        bytes.extend_from_slice(&edited);
        Ruling::Replace(bytes)
    } else {
        Ruling::Keep
    }
}

fn rule_staged_body(
    body: &[u8],
    from_mod: bool,
    watched: impl Fn(&[u8]) -> bool,
    hook: impl FnOnce(i32, &ClientPacket, bool, &mut Vec<u8>, &mut bool),
) -> Ruling {
    if !watched(body) {
        return Ruling::Keep;
    }
    rule_body(body, from_mod, hook)
}

impl Game<'_> {
    /// The tick's ruling on the packets a player's sender staged (see the module).
    ///
    /// A guest's packets are taken only when its turn comes, so a packet a hook sends to a guest
    /// who has not been ruled yet is ruled with that guest's own. One sent to a guest who was ruled
    /// already starts a new round; rounds are capped, and what is left waits for the next tick.
    pub(in crate::game) fn rule_outgoing_packets(&mut self) {
        const ROUNDS: usize = 4;
        for _ in 0..ROUNDS {
            let listened = mod_api::__private::listened(mod_api::HookId::ServerPacket);
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let staging: Vec<(u32, u128)> = host
                .hub
                .guests
                .iter()
                .filter(|g| g.sender.staging())
                .map(|g| (g.conn, g.uuid))
                .collect();
            if staging.is_empty() {
                return;
            }
            for (conn, player) in staging {
                let Some(host) = self.lan.as_ref() else {
                    return;
                };
                let Some(g) = host.hub.guest(conn) else {
                    continue;
                };
                // A run staged whole (a mod started watching its packet id after it was
                // queued) comes back from `take_staged` as its packets, each ruled on
                // one by one, not one concatenated payload.
                let staged = g.sender.take_staged();
                if !listened || staged.is_empty() {
                    // Nobody listens any more: they go out as they were.
                    g.sender
                        .release_ruled(staged.into_iter().map(|body| (body, Ruling::Keep)));
                    continue;
                }
                let mut rulings = Vec::with_capacity(staged.len());
                let ruled = self.as_guest(conn, |game| {
                    for body in &staged {
                        let from_mod = body.is_from_mod();
                        rulings.push(rule_staged_body(
                            body,
                            from_mod,
                            outgoing_watch::watched_body,
                            |id, view, from_mod, bytes, canceled| {
                                game.native_server_packet(
                                    player, id, view, from_mod, bytes, canceled,
                                );
                            },
                        ));
                    }
                });
                // A player who left meanwhile keeps nothing: the packets go out as they were.
                if ruled.is_none() {
                    rulings = vec![Ruling::Keep; staged.len()];
                }
                if let Some(host) = self.lan.as_ref()
                    && let Some(g) = host.hub.guest(conn)
                {
                    g.sender.release_ruled(staged.into_iter().zip(rulings));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A packet of id 5 (one varint byte) and these bytes.
    fn packet(bytes: &[u8]) -> Vec<u8> {
        let mut body = vec![5];
        body.extend_from_slice(bytes);
        body
    }

    #[test]
    fn a_hook_that_changes_nothing_keeps_the_packet() {
        let seen = std::cell::RefCell::new(None);
        let ruling = rule_body(&packet(&[1, 2, 3]), false, |id, view, _, bytes, _| {
            *seen.borrow_mut() = Some((id, view.id.to_string(), bytes.clone()));
        });
        assert_eq!(ruling, Ruling::Keep);
        let (id, name, bytes) = seen.into_inner().unwrap();
        assert_eq!((id, bytes), (5, vec![1, 2, 3]));
        assert_ne!(name, "horizon:unknown");
    }

    #[test]
    fn a_cancel_drops_and_an_edit_replaces_under_the_same_id() {
        let cancel = rule_body(&packet(&[1]), false, |_, _, _, _, canceled| {
            *canceled = true
        });
        assert_eq!(cancel, Ruling::Cancel);
        let edit = rule_body(&packet(&[1, 2]), false, |_, _, _, bytes, _| bytes[1] = 9);
        assert_eq!(edit, Ruling::Replace(vec![5, 1, 9]));
        let empty = rule_body(&packet(&[]), false, |_, _, _, bytes, _| bytes.push(4));
        assert_eq!(empty, Ruling::Replace(vec![5, 4]));
        // A cancel wins over an edit.
        let both = rule_body(&packet(&[1]), false, |_, _, _, bytes, canceled| {
            bytes.clear();
            *canceled = true;
        });
        assert_eq!(both, Ruling::Cancel);
    }

    #[test]
    fn an_unwatched_staged_packet_keeps_order_without_reaching_the_hook() {
        let seen = std::cell::Cell::new(0);
        let staged = [packet(&[1]), vec![6, 9]];
        let rulings: Vec<_> = staged
            .iter()
            .map(|body| {
                rule_staged_body(
                    body,
                    false,
                    |body| body.first() == Some(&5),
                    |_, _, _, bytes, _| {
                        seen.set(seen.get() + 1);
                        bytes[0] = 7;
                    },
                )
            })
            .collect();
        assert_eq!(rulings, [Ruling::Replace(vec![5, 7]), Ruling::Keep]);
        assert_eq!(seen.get(), 1);
    }

    #[test]
    fn bytes_that_are_no_packet_are_left_alone() {
        assert_eq!(
            rule_body(&[], false, |_, _, _, _, _| panic!("no id")),
            Ruling::Keep
        );
    }

    #[test]
    fn a_custom_payload_is_shown_with_its_channel_and_bytes() {
        use horizon_protocol::ids::play::clientbound::CUSTOM_PAYLOAD;
        let mut body = vec![CUSTOM_PAYLOAD as u8];
        body.push(4);
        body.extend_from_slice(b"a:bc");
        body.extend_from_slice(&[7, 8]);
        let seen = std::cell::RefCell::new(None);
        rule_body(&body, false, |_, view, _, _, _| {
            *seen.borrow_mut() = view.custom_payload.clone();
        });
        let payload = seen.into_inner().unwrap();
        assert_eq!(
            (payload.channel.as_str(), payload.data),
            ("a:bc", vec![7, 8])
        );
    }
}
