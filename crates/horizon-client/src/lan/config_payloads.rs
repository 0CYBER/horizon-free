//! Configuration transport has no player. Its replies share the engine writer queue.
use crate::{
    net::{PreparedPayload, queued_writer::QueuedWriter},
    raw_payloads::{Incoming, Transport},
};
use horizon_protocol::{
    connection::{ConnWriter, Connection},
    packets::configuration as cfg,
    payload_negotiation::{self, Phase},
};
use mod_api::{PayloadId, PayloadSendError};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct ConfigSender {
    writer: QueuedWriter,
    transport: Arc<Transport>,
}
impl ConfigSender {
    pub fn framing(&self) -> horizon_protocol::connection::Framing {
        self.writer.framing()
    }
    pub(crate) fn payload_capacity(&self) -> usize {
        self.writer.payload_capacity()
    }
    pub fn payload_transport(&self) -> &Arc<Transport> {
        &self.transport
    }
    pub fn prepare_payload(
        &self,
        body: Vec<u8>,
        id: &PayloadId,
    ) -> Result<PreparedPayload, PayloadSendError> {
        // Framed ahead, so it skips the client's session: an older client's id for the packet, as
        // `PlayerSender::body_for_client`. One without the packet gets nothing.
        let body = match self.writer.older_client() {
            Some(version) => version
                .clientbound_body_down(horizon_protocol::State::Configuration, body)
                .ok_or_else(|| PayloadSendError::WrongProtocol(id.clone()))?,
            None => body,
        };
        self.writer.prepare_payload(body, id)
    }
    pub(super) fn send_packet(&self, body: &[u8]) -> horizon_protocol::Result<()> {
        self.writer.send(body)
    }
    pub fn disconnect(&self, reason: horizon_core::nbt::Tag) {
        self.transport.close();
        self.writer
            .disconnect(cfg::Clientbound::Disconnect(cfg::Disconnect { reason }).encode());
    }
}

/// The engine's channels that every configuration loop reads itself, kept into play.
#[derive(Default)]
pub(super) struct EngineChannels {
    /// What the client announced in `minecraft:register`. Allocated on the first
    /// `minecraft:register` / `minecraft:unregister`: most connections never send one.
    pub announced: Option<Arc<super::announced_channels::AnnouncedChannels>>,
    /// Its `horizon:levels` answer.
    pub viewed_levels: super::viewed_levels::capability::Capability,
    /// Its `horizon:menu_extra` revision answer.
    pub menu_extra_rev: super::menu_extra_rev::Capability,
}
impl EngineChannels {
    /// Whether `payload` was one of these channels' and is taken, or the reason that closes the
    /// connection.
    pub fn receive(&mut self, payload: &cfg::CustomPayload) -> Result<bool, String> {
        // ServerCommonPacketListenerImpl hands the lists to the plugin messenger, in
        // configuration as in play: they stay on the connection.
        if super::announced_channels::is_list_channel(&payload.channel) {
            self.announced
                .get_or_insert_with(Arc::default)
                .apply(&payload.channel, &payload.data);
            return Ok(true);
        }
        if payload.channel == horizon_protocol::viewed_levels::CHANNEL {
            self.viewed_levels
                .receive(&payload.data)
                .map_err(|error| error.to_string())?;
            return Ok(true);
        }
        if payload.channel == horizon_protocol::menu_extra::CHANNEL {
            self.menu_extra_rev
                .receive(&payload.data)
                .map_err(|error| error.to_string())?;
            return Ok(true);
        }
        Ok(false)
    }
}

pub(super) struct ConfigIo<'a> {
    connection: &'a mut Connection,
    pub sender: Option<ConfigSender>,
    events: crate::net::ingress::Producer<super::NetEvent>,
    handed_off: bool,
    pub channels: EngineChannels,
    /// The client's build, once it names it (crate::build_mismatch).
    pub client_build: Option<String>,
}
impl<'a> ConfigIo<'a> {
    pub fn new(
        connection: &'a mut Connection,
        transport: Arc<Transport>,
        events: crate::net::ingress::Producer<super::NetEvent>,
    ) -> horizon_protocol::Result<Self> {
        let sender = if transport.local.manifest.entries().is_empty() {
            None
        } else {
            Some(ConfigSender {
                writer: QueuedWriter::new(connection.writer.take())?,
                transport,
            })
        };
        Ok(Self {
            connection,
            sender,
            events,
            handed_off: false,
            channels: EngineChannels::default(),
            client_build: None,
        })
    }
    pub fn send(&mut self, body: &[u8]) -> horizon_protocol::Result<()> {
        match &self.sender {
            Some(sender) => sender.writer.send(body),
            None => self.connection.send(body),
        }
    }
    /// Asks a Horizon-branded client how many levels besides its own it can view.
    pub fn ask_viewed_levels(&mut self) -> horizon_protocol::Result<()> {
        let query = self.channels.viewed_levels.query();
        self.send(&cfg::Clientbound::CustomPayload(query).encode())
    }
    /// Asks a Horizon-branded client which `horizon:menu_extra` layout it reads.
    pub fn ask_menu_extra_rev(&mut self) -> horizon_protocol::Result<()> {
        let query = self.channels.menu_extra_rev.query();
        self.send(&cfg::Clientbound::CustomPayload(query).encode())
    }
    pub fn application(
        &mut self,
        payload: cfg::CustomPayload,
    ) -> Result<Option<cfg::CustomPayload>, String> {
        match self.channels.receive(&payload) {
            Ok(true) => return Ok(None),
            Ok(false) => {}
            Err(error) => {
                self.disconnect(horizon_core::nbt::Tag::String(error.as_str().into()));
                return Err(error);
            }
        }
        let Some(sender) = &self.sender else {
            return Ok(Some(payload));
        };
        match Incoming::classify(&sender.transport, Phase::Configuration, payload)
            .map_err(|error| error.to_string())?
        {
            crate::raw_payloads::Classified::Other(payload) => Ok(Some(payload)),
            // Raw channels are play-only: configuration never classifies one.
            crate::raw_payloads::Classified::Raw(_) => Ok(None),
            crate::raw_payloads::Classified::Application(incoming) => {
                let endpoint = crate::raw_payloads::Endpoint::configuration(sender.clone());
                crate::raw_payloads::dispatch(
                    incoming,
                    endpoint.clone(),
                    crate::raw_payloads::MainQueue::Server {
                        events: self.events.clone(),
                        endpoint,
                        conn: None,
                    },
                );
                Ok(None)
            }
        }
    }
    pub fn disconnect(&mut self, reason: horizon_core::nbt::Tag) {
        match &self.sender {
            Some(sender) => sender.disconnect(reason),
            None => {
                let _ = self
                    .connection
                    .send(&cfg::Clientbound::Disconnect(cfg::Disconnect { reason }).encode());
            }
        }
    }
    pub fn finish(&mut self) -> Result<(), String> {
        if let Some(sender) = &self.sender {
            self.connection.writer = sender.writer.drain_and_take().map_err(|e| e.to_string())?;
        }
        self.handed_off = true;
        Ok(())
    }
}
impl std::ops::Deref for ConfigIo<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.connection
    }
}
impl std::ops::DerefMut for ConfigIo<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        self.connection
    }
}
impl Drop for ConfigIo<'_> {
    fn drop(&mut self) {
        if !self.handed_off
            && let Some(sender) = &self.sender
        {
            sender.transport.close();
            if !sender.writer.is_terminal() {
                sender.writer.shutdown();
            }
        }
    }
}

pub(super) trait ConfigSink {
    fn client_build(&self) -> Option<&str>;
    fn set_client_build(&mut self, build: Option<String>);
    fn send(&mut self, body: &[u8]) -> horizon_protocol::Result<()>;
    fn disconnect(&mut self, reason: horizon_core::nbt::Tag);
    fn application(
        &mut self,
        payload: cfg::CustomPayload,
    ) -> Result<Option<cfg::CustomPayload>, String>;
}
impl ConfigSink for ConfigIo<'_> {
    fn client_build(&self) -> Option<&str> {
        self.client_build.as_deref()
    }
    fn set_client_build(&mut self, build: Option<String>) {
        self.client_build = build;
    }
    fn send(&mut self, body: &[u8]) -> horizon_protocol::Result<()> {
        ConfigIo::send(self, body)
    }
    fn disconnect(&mut self, reason: horizon_core::nbt::Tag) {
        ConfigIo::disconnect(self, reason);
    }
    fn application(
        &mut self,
        payload: cfg::CustomPayload,
    ) -> Result<Option<cfg::CustomPayload>, String> {
        ConfigIo::application(self, payload)
    }
}
pub(super) struct LockedConfigSink<'a, 'w> {
    pub writer: &'a Mutex<&'w mut ConnWriter>,
    pub channels: &'a mut EngineChannels,
    pub client_build: &'a mut Option<String>,
}
impl ConfigSink for LockedConfigSink<'_, '_> {
    fn client_build(&self) -> Option<&str> {
        self.client_build.as_deref()
    }
    fn set_client_build(&mut self, build: Option<String>) {
        *self.client_build = build;
    }
    fn send(&mut self, body: &[u8]) -> horizon_protocol::Result<()> {
        self.writer.lock().unwrap().send(body)
    }
    fn disconnect(&mut self, reason: horizon_core::nbt::Tag) {
        let _ = self.send(&cfg::Clientbound::Disconnect(cfg::Disconnect { reason }).encode());
    }
    fn application(
        &mut self,
        payload: cfg::CustomPayload,
    ) -> Result<Option<cfg::CustomPayload>, String> {
        match self.channels.receive(&payload) {
            Ok(true) => Ok(None),
            Ok(false) => Ok(Some(payload)),
            Err(error) => {
                self.disconnect(horizon_core::nbt::Tag::String(error.as_str().into()));
                Err(error)
            }
        }
    }
}

pub(super) fn send_payload_control(
    c: &mut impl ConfigSink,
    control: payload_negotiation::Control,
) -> Result<(), String> {
    c.send(
        &cfg::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: payload_negotiation::CHANNEL.into(),
            data: control.encode().map_err(|e| e.to_string())?,
        })
        .encode(),
    )
    .map_err(|e| e.to_string())
}
pub(super) fn payload_disconnect(c: &mut impl ConfigSink, error: String) -> String {
    let reason = horizon_core::nbt::Tag::String(error.as_str().into());
    c.disconnect(reason);
    error
}
/// [`payload_disconnect`] for a failed `horizon:payloads` negotiation: the reason names this
/// build and the client's when they differ (crate::build_mismatch).
pub(super) fn negotiation_disconnect(
    c: &mut impl ConfigSink,
    error: payload_negotiation::Error,
) -> String {
    let error = error.to_string();
    let this = crate::build_mismatch::this_build();
    match crate::build_mismatch::refusal(Some(&this), c.client_build(), &error) {
        Some(text) => {
            c.disconnect(super::data::component_nbt(&text.component()));
            text.plain()
        }
        None => payload_disconnect(c, error),
    }
}

/// Consume transport metadata in every configuration receive loop. Application
/// payloads stay ordered for the configuration dispatcher (not implemented here).
pub(super) fn receive_configuration(
    c: &mut impl ConfigSink,
    id: i32,
    bytes: &[u8],
    transport: &Transport,
    negotiation: &mut payload_negotiation::Negotiation,
) -> Result<Option<cfg::Serverbound>, String> {
    let packet = cfg::Serverbound::decode_with_payload_codecs(id, bytes, &transport.local.codecs)
        .map_err(|e| payload_disconnect(c, e.to_string()))?;
    if let cfg::Serverbound::CustomPayload(payload) = &packet
        && payload.channel == crate::build_mismatch::CHANNEL
    {
        c.set_client_build(crate::build_mismatch::decode(&payload.data));
        return Ok(None);
    }
    if let cfg::Serverbound::CustomPayload(payload) = &packet
        && payload.channel == payload_negotiation::CHANNEL
    {
        let result = payload_negotiation::Control::decode(&payload.data)
            .and_then(|control| negotiation.receive(control));
        let reply = result.map_err(|e| negotiation_disconnect(c, e))?;
        if let Some(reply) = reply {
            send_payload_control(c, reply)?;
        }
        if let Some(accepted) = negotiation.accepted() {
            transport
                .accept_negotiated(accepted, negotiation.peer_negotiated())
                .map_err(|e| payload_disconnect(c, e))?;
        }
        return Ok(None);
    }
    match packet {
        cfg::Serverbound::CustomPayload(payload) => c
            .application(payload)
            .map(|payload| payload.map(cfg::Serverbound::CustomPayload)),
        packet => Ok(Some(packet)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw_payloads::{Local, Side};
    use horizon_protocol::{
        connection::Pipe,
        packets::{Empty, custom_payload::CustomPayload},
        payload_negotiation::{CHANNEL, Control, Negotiation, RAW_PROTOCOL},
    };
    use std::time::Duration;

    /// Both direct and queued configuration waits run through the same packet handling:
    /// build-channel payloads are recorded, negotiation replies are sent, and negotiation
    /// failures produce identical `negotiation_disconnect` wording and wire packets.
    #[test]
    fn configuration_wait_shares_build_channel_and_negotiation_across_direct_and_queued_writers() {
        let client_build = "Nightly 2000-01-01 · 0000000";
        let server_build = crate::build_mismatch::this_build();
        let make_transport = |queued: bool| {
            if queued {
                Transport::new(Local::capture(Side::Server).unwrap(), Side::Server)
            } else {
                Transport::empty()
            }
        };

        // 1. Build-channel payload + negotiation failure -> identical error & disconnect packet.
        let mut failure_outcomes = Vec::new();
        for queued in [false, true] {
            let (client, server) = Pipe::pair();
            let mut client = Connection::local(client);
            let mut server = Connection::local(server);
            for (channel, data) in [
                (
                    crate::build_mismatch::CHANNEL,
                    crate::build_mismatch::encode(client_build),
                ),
                (CHANNEL, vec![0, RAW_PROTOCOL + 1]),
            ] {
                client
                    .send(
                        &cfg::Serverbound::CustomPayload(CustomPayload {
                            channel: channel.into(),
                            data,
                        })
                        .encode(),
                    )
                    .unwrap();
            }
            let transport = make_transport(queued);
            let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
            let mut io = ConfigIo::new(&mut server, transport.clone(), events).unwrap();
            assert_eq!(io.sender.is_some(), queued);
            let mut negotiation = Negotiation::new(transport.local.manifest.clone());
            let mut info = cfg::ClientInformation::new(10);
            let error = super::super::conn::accept_code_of_conduct(
                &mut io,
                "Be kind.",
                &mut info,
                &transport,
                &mut negotiation,
                Duration::from_secs(5),
            )
            .unwrap_err();
            assert_eq!(io.client_build.as_deref(), Some(client_build));

            // First packet is CodeOfConduct, second is Disconnect with build-mismatch wording.
            let (id, payload) = client.recv().unwrap();
            assert!(matches!(
                cfg::Clientbound::decode(id, &payload).unwrap(),
                cfg::Clientbound::CodeOfConduct(_)
            ));
            let (id, payload) = client.recv().unwrap();
            let cfg::Clientbound::Disconnect(disconnect) =
                cfg::Clientbound::decode(id, &payload).unwrap()
            else {
                panic!("expected configuration disconnect on queued={queued}");
            };
            let plain = horizon_protocol::text::plain(&disconnect.reason, &Default::default());
            assert!(
                plain.starts_with(&format!("This server runs Horizon {server_build}; ")),
                "{plain}"
            );
            assert!(
                plain.contains(&format!("your game is Horizon {client_build}.")),
                "{plain}"
            );
            assert!(plain.contains("protocol version"), "{plain}");
            assert_eq!(error, plain);
            failure_outcomes.push((error, disconnect.reason));
        }
        assert_eq!(failure_outcomes[0], failure_outcomes[1]);

        // 2. Build-channel payload + negotiation Query -> Offer reply on both paths.
        for queued in [false, true] {
            let (client, server) = Pipe::pair();
            let mut client = Connection::local(client);
            let mut server = Connection::local(server);
            for packet in [
                cfg::Serverbound::CustomPayload(CustomPayload {
                    channel: crate::build_mismatch::CHANNEL.into(),
                    data: crate::build_mismatch::encode(client_build),
                }),
                cfg::Serverbound::CustomPayload(CustomPayload {
                    channel: CHANNEL.into(),
                    data: Control::Query.encode().unwrap(),
                }),
                cfg::Serverbound::AcceptCodeOfConduct(Empty),
            ] {
                client.send(&packet.encode()).unwrap();
            }
            let transport = make_transport(queued);
            let (events, _receiver) = super::super::event_channel_with_capacity(1 << 20);
            let mut io = ConfigIo::new(&mut server, transport.clone(), events).unwrap();
            assert_eq!(io.sender.is_some(), queued);
            let mut negotiation = Negotiation::new(transport.local.manifest.clone());
            let mut info = cfg::ClientInformation::new(10);
            super::super::conn::accept_code_of_conduct(
                &mut io,
                "Be kind.",
                &mut info,
                &transport,
                &mut negotiation,
                Duration::from_secs(5),
            )
            .unwrap();
            assert_eq!(io.client_build.as_deref(), Some(client_build));
            io.finish().unwrap();

            let (id, payload) = client.recv().unwrap();
            assert!(matches!(
                cfg::Clientbound::decode(id, &payload).unwrap(),
                cfg::Clientbound::CodeOfConduct(_)
            ));
            let (id, payload) = client.recv().unwrap();
            let cfg::Clientbound::CustomPayload(reply) =
                cfg::Clientbound::decode_with_payload_codecs(id, &payload, &transport.local.codecs)
                    .unwrap()
            else {
                panic!("expected negotiation offer reply on queued={queued}");
            };
            assert_eq!(reply.channel, CHANNEL);
            assert_eq!(
                Control::decode(&reply.data).unwrap(),
                Control::Offer(transport.local.manifest.clone())
            );
        }
    }
}
