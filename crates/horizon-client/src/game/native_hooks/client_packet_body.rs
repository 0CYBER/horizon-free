use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// A play packet from the server reached the window's game, decoded, right after
    /// `client_packet` heard it: `packet` is its type (the view `client_packet` gets) and
    /// `body` its bytes after the id. Read-only: the game handles the packet as it was.
    /// Client-side.
    pub(in crate::game) fn native_client_packet_body(
        &mut self,
        packet: &ClientPacket,
        body: &mut Vec<u8>,
    ) {
        self.fire_client_packet_body(packet, body);
    }
}

#[cfg(test)]
mod client_packet_body_tests {
    use horizon_protocol::packets::{
        configuration::{CustomPayload, Ping},
        play::Clientbound,
    };
    use mod_api::{ClientHost, ClientPacketBodyEvent, ClientPacketEvent, Hooks, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    /// What the mod heard: the packet's type and its body.
    type Heard = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

    struct Recorder(Heard);
    #[mod_api::__subscriptions]
    impl Hooks for Recorder {
        fn client_packet_body(
            &self,
            _: &mut dyn ClientHost,
            event: &mut ClientPacketBodyEvent<'_>,
        ) {
            self.0
                .lock()
                .unwrap()
                .push((event.packet.id.to_string(), event.body.clone()));
        }
    }

    struct Pings(Heard);
    #[mod_api::__subscriptions]
    impl Hooks for Pings {
        fn client_packet(&self, _: &mut dyn ClientHost, event: &mut ClientPacketEvent<'_>) {
            self.0
                .lock()
                .unwrap()
                .push((event.packet.id.to_string(), vec![]));
        }

        #[listener(packets = ["ping", "example:custom_payload"], priority = 10)]
        fn client_packet_body(
            &self,
            _: &mut dyn ClientHost,
            event: &mut ClientPacketBodyEvent<'_>,
        ) {
            self.0
                .lock()
                .unwrap()
                .push(("selected".into(), event.body.clone()));
        }
    }

    /// A packet's bytes after its VarInt id, read here rather than through the hook.
    fn body(packet: &Clientbound) -> Vec<u8> {
        let encoded = packet.encode();
        let mut reader = horizon_protocol::buf::Reader::new(&encoded);
        reader.varint().unwrap();
        reader.rest().to_vec()
    }

    /// `client_packet_body`: a mod hears the body of each play packet the game receives,
    /// and nothing is offered without a listener.
    #[test]
    #[ignore = "daily"]
    fn a_client_mod_hears_packet_bodies_only_when_listening() {
        let ping = Clientbound::Ping(Ping { id: 7 });
        let payload = Clientbound::CustomPayload(CustomPayload {
            channel: "example:message".into(),
            data: vec![0, 127, 255],
        });
        let heard: Heard = Arc::new(Mutex::new(Vec::new()));
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.observe_client_packet(&ping);
            game.observe_client_packet(&payload);
        });
        assert!(heard.lock().unwrap().is_empty());
        let mods: mod_api::Mods = vec![
            ModEntry::new("recorder", Box::new(Recorder(Arc::clone(&heard)))),
            ModEntry::new("pings", Box::new(Pings(Arc::clone(&heard)))),
        ]
        .into();
        with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                game.observe_client_packet(&ping);
                game.observe_client_packet(&payload);
            });
        });
        assert_eq!(
            *heard.lock().unwrap(),
            [
                ("minecraft:ping".to_owned(), vec![]),
                ("selected".to_owned(), body(&ping)),
                ("minecraft:ping".to_owned(), body(&ping)),
                ("minecraft:custom_payload".to_owned(), vec![]),
                ("minecraft:custom_payload".to_owned(), body(&payload)),
            ]
        );
    }
}
