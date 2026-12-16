use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A play packet the window's game is about to send, right after `client_packet_send`
    /// heard it: `packet` is its type (the view that hook gets) and `body` its bytes after
    /// the id. Read-only: the packet is sent as it was. Client-side.
    pub(in crate::game) fn native_client_packet_send_body(
        &self,
        packet: &ClientPacket,
        body: &mut Vec<u8>,
    ) {
        self.fire_client_packet_send_body(packet, body);
    }
}

#[cfg(test)]
mod client_packet_send_body_tests {
    use horizon_protocol::packets::{
        configuration::CustomPayload,
        play::{Serverbound, SetCarriedItem},
    };
    use mod_api::{ClientHost, ClientPacketSendEvent, Flow, Hooks, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    /// What the mod heard: the packet's type and its body.
    type Heard = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

    struct Recorder(Heard);
    #[mod_api::__subscriptions]
    impl Hooks for Recorder {
        fn client_packet_send_body(
            &self,
            _: &dyn ClientHost,
            event: &mut mod_api::ClientPacketSendBodyEvent<'_>,
        ) {
            self.0
                .lock()
                .unwrap()
                .push((event.packet.id.to_string(), event.body.clone()));
        }
    }

    struct DropSecrets;
    #[mod_api::__subscriptions]
    impl Hooks for DropSecrets {
        fn client_packet_send(
            &self,
            _: &dyn ClientHost,
            event: &mut ClientPacketSendEvent<'_>,
        ) -> Flow {
            match &event.packet.custom_payload {
                Some(payload) if payload.channel == "example:secret" => Flow::Cancel,
                _ => Flow::Continue,
            }
        }
    }

    fn payload(channel: &str) -> Serverbound {
        Serverbound::CustomPayload(CustomPayload {
            channel: channel.into(),
            data: vec![7],
        })
    }

    /// A packet's bytes after its VarInt id, read here rather than through the hook.
    fn body(packet: &Serverbound) -> Vec<u8> {
        let encoded = packet.encode();
        let mut reader = horizon_protocol::buf::Reader::new(&encoded);
        reader.varint().unwrap();
        reader.rest().to_vec()
    }

    /// `client_packet_send_body`: a mod hears the body of each packet the game sends,
    /// a packet `client_packet_send` cancelled is not offered, and nothing is offered
    /// without a listener.
    #[test]
    #[ignore = "daily"]
    fn a_client_mod_hears_sent_packet_bodies_and_not_cancelled_ones() {
        let slot = Serverbound::SetCarriedItem(SetCarriedItem { slot: 2 });
        let secret = payload("example:secret");
        let open = payload("example:open");
        let heard: Heard = Arc::new(Mutex::new(Vec::new()));
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.execution_role = super::ExecutionRole::Client;
            assert!(!game.client_packet_send_canceled(&slot));
        });
        assert!(heard.lock().unwrap().is_empty());
        let mods: mod_api::Mods = vec![
            ModEntry::new("recorder", Box::new(Recorder(Arc::clone(&heard)))),
            ModEntry::new("drop", Box::new(DropSecrets)),
        ]
        .into();
        with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                game.options.execution_role = super::ExecutionRole::Client;
                assert!(!game.client_packet_send_canceled(&slot));
                assert!(game.client_packet_send_canceled(&secret));
                assert!(!game.client_packet_send_canceled(&open));
            });
        });
        assert_eq!(
            *heard.lock().unwrap(),
            [
                ("minecraft:set_carried_item".to_owned(), body(&slot)),
                ("minecraft:custom_payload".to_owned(), body(&open)),
            ]
        );
    }
}
