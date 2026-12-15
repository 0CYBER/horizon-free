//! Studio Live Session Packet Recorder
//!
//! Captures clientbound network packets in real-time onto a background writer
//! thread so gameplay frame rates and latency are unaffected.

use super::mcpr::{McprWriter, Metadata, TimestampedPacket};
use crate::net::PacketRecorder;
pub use crate::net::RecorderStatus;
use horizon_protocol::{
    buf::Reader,
    crypto::generate_secret,
    packets::{login::Property, play},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

/// The id the recorded player's tab list entry has in a recording. The recorder's account id
/// stays out of the file, and playback takes this id for the local player (their skin is the
/// entry's textures).
pub const RECORDER_UUID: u128 = 0;

/// The recorded player's tab list entry as a recording keeps it: their name, game mode and
/// skin textures (URLs only, unsigned) under [`RECORDER_UUID`]. Nothing of any other player.
pub fn recorder_entry(
    name: &str,
    game_mode: i32,
    textures: Option<&crate::skins::Textures>,
) -> play::Clientbound {
    play::Clientbound::PlayerInfoUpdate(play::PlayerInfoUpdate {
        // ADD_PLAYER, UPDATE_GAME_MODE, UPDATE_LISTED.
        actions: 1 | 4 | 8,
        entries: vec![play::PlayerInfo {
            uuid: RECORDER_UUID,
            name: Some(name.to_owned()),
            properties: textures
                .filter(|t| t.skin.is_some())
                .map(|t| Property {
                    name: "textures".into(),
                    value: crate::skins::pack(t),
                    signature: None,
                })
                .into_iter()
                .collect(),
            game_mode: Some(game_mode),
            listed: Some(true),
            ..play::PlayerInfo::default()
        }],
    })
}

/// What a later `PlayerInfoUpdate` of the recorder's own entry keeps: that entry alone, under
/// [`RECORDER_UUID`], without its chat key and with its textures re-packed as URLs only.
/// `None` when the update names no one but other players.
fn own_entry_update(update: &play::PlayerInfoUpdate, own: u128) -> Option<play::Clientbound> {
    let mut entries: Vec<play::PlayerInfo> = update
        .entries
        .iter()
        .filter(|entry| entry.uuid == own)
        .cloned()
        .collect();
    if entries.is_empty() {
        return None;
    }
    for entry in &mut entries {
        entry.uuid = RECORDER_UUID;
        entry.chat_session = None;
        // Only the skin: another property is not the recording's to keep.
        entry
            .properties
            .retain(|property| property.name == "textures");
        for property in &mut entry.properties {
            if property.name == "textures" {
                let textures = crate::skins::unpack(
                    &property.value,
                    crate::skins::Signature::Unsigned,
                    crate::skins::texture_uris(),
                );
                property.value = crate::skins::pack(&textures);
                property.signature = None;
            }
        }
    }
    Some(play::Clientbound::PlayerInfoUpdate(
        play::PlayerInfoUpdate {
            // INITIALIZE_CHAT carried the chat key; it is not kept.
            actions: update.actions & !2,
            entries,
        },
    ))
}

static RECORDING_NAME_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Commands sent to the background recording thread.
enum RecordCommand {
    Packet(TimestampedPacket),
    Stop,
}

const RECORD_QUEUE_PACKETS: usize = 2048;

/// Asynchronous packet recorder that writes `.mcpr` sessions on a worker thread.
pub struct StudioRecorder {
    active: Arc<AtomicBool>,
    packet_count: Arc<AtomicU64>,
    bytes_written: Arc<AtomicU64>,
    sender: SyncSender<RecordCommand>,
    failure: Arc<std::sync::Mutex<Option<String>>>,
    worker: Option<JoinHandle<io::Result<PathBuf>>>,
    start_time: Instant,
    dest_path: PathBuf,
    /// The recording player's account id, whose own tab list entry the recording keeps.
    own_player: Option<u128>,
}

impl StudioRecorder {
    /// Start a new recording session saving to `dest_path`.
    pub fn start(dest_path: PathBuf, metadata: Metadata) -> io::Result<Self> {
        Self::start_with_configuration(dest_path, metadata, &[])
    }

    /// As [`start`](Self::start), keeping the session's configuration-phase packets (its
    /// registries and tags, see [`super::configuration`]) in the recording, so playback
    /// reads the play packets' ids against them. An empty list keeps none.
    pub fn start_with_configuration(
        dest_path: PathBuf,
        mut metadata: Metadata,
        configuration: &[TimestampedPacket],
    ) -> io::Result<Self> {
        let active = Arc::new(AtomicBool::new(true));
        let packet_count = Arc::new(AtomicU64::new(0));
        let bytes_written = Arc::new(AtomicU64::new(0));

        let start_time = Instant::now();
        let start_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        metadata.date = start_unix_ms;

        let (sender, receiver): (SyncSender<RecordCommand>, Receiver<RecordCommand>) =
            sync_channel(RECORD_QUEUE_PACKETS);
        let mut writer = McprWriter::new(dest_path.clone(), metadata)?;
        if !configuration.is_empty() {
            writer.set_configuration(configuration)?;
        }
        // Older recordings a crash left are packaged beside this one, off the caller's thread.
        if let Some(dir) = dest_path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            super::mcpr::recover_crashed_recordings_in_background(dir.to_path_buf());
        }

        let worker_active = active.clone();
        let worker_count = packet_count.clone();
        let worker_bytes = bytes_written.clone();
        let failure = Arc::new(std::sync::Mutex::new(None));
        let worker_failure = failure.clone();
        let thread_dest = dest_path.clone();

        let worker = thread::Builder::new()
            .name("Studio Recorder".into())
            .spawn(move || -> io::Result<PathBuf> {
                let mut duration_ms = 0;
                while let Ok(cmd) = receiver.recv() {
                    match cmd {
                        RecordCommand::Packet(pkt) => {
                            duration_ms = duration_ms.max(pkt.timestamp_ms);
                            if let Err(error) =
                                writer.write_packet(pkt.timestamp_ms, pkt.id, &pkt.payload)
                            {
                                *worker_failure.lock().unwrap() = Some(error.to_string());
                                worker_active.store(false, Ordering::SeqCst);
                                break;
                            }
                            worker_count.fetch_add(1, Ordering::Relaxed);
                            worker_bytes.store(writer.bytes_written(), Ordering::Relaxed);
                        }
                        RecordCommand::Stop => break,
                    }
                }
                // Drain any lingering packets in queue
                while let Ok(cmd) = receiver.try_recv() {
                    if let RecordCommand::Packet(pkt) = cmd {
                        duration_ms = duration_ms.max(pkt.timestamp_ms);
                        if let Err(error) =
                            writer.write_packet(pkt.timestamp_ms, pkt.id, &pkt.payload)
                        {
                            *worker_failure.lock().unwrap() = Some(error.to_string());
                            break;
                        }
                        worker_count.fetch_add(1, Ordering::Relaxed);
                        worker_bytes.store(writer.bytes_written(), Ordering::Relaxed);
                    }
                }
                worker_active.store(false, Ordering::SeqCst);
                writer.finish(duration_ms)?;
                if let Some(error) = worker_failure.lock().unwrap().clone() {
                    return Err(io::Error::other(format!(
                        "recording stopped with an error: {error}"
                    )));
                }
                Ok(thread_dest)
            })?;

        Ok(Self {
            active,
            packet_count,
            bytes_written,
            sender,
            failure,
            worker: Some(worker),
            start_time,
            dest_path,
            own_player: None,
        })
    }

    /// Keep the tab list entry of `uuid` (the recording player, under [`RECORDER_UUID`]) while
    /// every other player's stays out of the recording. Without it none is kept.
    pub fn with_own_player(mut self, uuid: u128) -> Self {
        self.own_player = Some(uuid);
        self
    }

    /// Record a clientbound packet if recording is active.
    pub fn record_packet(&self, id: i32, payload: &[u8]) {
        if !self.active.load(Ordering::Relaxed) {
            return;
        }
        let timestamp_ms = self.start_time.elapsed().as_millis() as u32;
        let pkt = TimestampedPacket::new(timestamp_ms, id, payload.to_vec());
        if let Err(error) = self.sender.try_send(RecordCommand::Packet(pkt)) {
            let message = match error {
                TrySendError::Full(_) => "recorder queue is full; capture stopped",
                TrySendError::Disconnected(_) => "recorder worker stopped unexpectedly",
            };
            *self.failure.lock().unwrap() = Some(message.into());
            self.active.store(false, Ordering::SeqCst);
        }
    }

    /// Record a clientbound packet the client made, at an explicit timestamp, through the same
    /// privacy filter as the packets the server sent ([`recordable`]): an `AddEntity` gets a
    /// fresh UUID, and the ones the filter drops are not written.
    pub fn record_filtered_at(&self, timestamp_ms: u32, packet: &play::Clientbound) {
        let encoded = packet.encode();
        let mut reader = Reader::new(&encoded);
        let Ok(id) = reader.varint() else { return };
        if let Some((id, payload)) = recordable(packet, id, reader.rest(), self.own_player) {
            self.record_baseline_at(timestamp_ms, id, &payload);
        }
    }

    /// Record a packet of the baseline a recording opens with, at an explicit timestamp. Unlike
    /// a live packet it waits for room when the writer's queue is full: a snapshot of chunks and
    /// entities is far more than the queue holds, and capture must not end half way through it.
    /// Only a writer that has gone ends it.
    pub fn record_baseline_at(&self, timestamp_ms: u32, id: i32, payload: &[u8]) {
        if !self.active.load(Ordering::Relaxed) {
            return;
        }
        let pkt = TimestampedPacket::new(timestamp_ms, id, payload.to_vec());
        if self.sender.send(RecordCommand::Packet(pkt)).is_err() {
            *self.failure.lock().unwrap() = Some("recorder worker stopped unexpectedly".into());
            self.active.store(false, Ordering::SeqCst);
        }
    }

    /// Record a clientbound packet at an explicit timestamp (e.g. 0ms for initial world baseline).
    pub fn record_packet_at(&self, timestamp_ms: u32, id: i32, payload: &[u8]) {
        if !self.active.load(Ordering::Relaxed) {
            return;
        }
        let pkt = TimestampedPacket::new(timestamp_ms, id, payload.to_vec());
        if let Err(error) = self.sender.try_send(RecordCommand::Packet(pkt)) {
            let message = match error {
                TrySendError::Full(_) => "recorder queue is full; capture stopped",
                TrySendError::Disconnected(_) => "recorder worker stopped unexpectedly",
            };
            *self.failure.lock().unwrap() = Some(message.into());
            self.active.store(false, Ordering::SeqCst);
        }
    }

    /// Check if currently recording.
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    /// Query current recording status.
    pub fn status(&self) -> RecorderStatus {
        RecorderStatus {
            active: self.is_active(),
            path: self.dest_path.clone(),
            elapsed: self.start_time.elapsed(),
            packet_count: self.packet_count.load(Ordering::Relaxed),
            bytes_written: self.bytes_written.load(Ordering::Relaxed),
            error: self.failure.lock().unwrap().clone(),
        }
    }

    /// Stop recording and finalize the `.mcpr` archive.
    pub fn stop(mut self) -> io::Result<PathBuf> {
        self.active.store(false, Ordering::SeqCst);
        let _ = self.sender.send(RecordCommand::Stop);
        if let Some(worker) = self.worker.take() {
            match worker.join() {
                Ok(res) => res,
                Err(_) => Err(io::Error::other("studio recorder worker thread panicked")),
            }
        } else {
            Ok(self.dest_path.clone())
        }
    }
}

impl PacketRecorder for StudioRecorder {
    fn is_active(&self) -> bool {
        StudioRecorder::is_active(self)
    }
    /// Keeps what [`recordable`] lets through: the filter copies what it keeps, and re-encodes
    /// AddEntity with a fresh UUID.
    fn received(&self, packet: &play::Clientbound, id: i32, payload: &[u8]) {
        if let Some((id, payload)) = recordable(packet, id, payload, self.own_player) {
            StudioRecorder::record_packet(self, id, &payload);
        }
    }
    fn record_packet(&self, id: i32, payload: &[u8]) {
        StudioRecorder::record_packet(self, id, payload);
    }
    fn status(&self) -> RecorderStatus {
        StudioRecorder::status(self)
    }
    fn stop(self: Box<Self>) -> io::Result<PathBuf> {
        StudioRecorder::stop(*self)
    }
}

/// Return the packet bytes safe to persist in a Studio recording.
///
/// Unknown packets fail closed so a newly added protocol packet cannot bypass
/// the privacy policy. `AddEntity` retains its entity id and state, but gets a
/// fresh UUID so the recording cannot link that entity to an account UUID.
/// `horizon:attachment_sync` is kept for the recording player under [`RECORDER_UUID`];
/// a sync for another player is dropped, and other custom payloads are not persisted.
fn recordable<'a>(
    packet: &play::Clientbound,
    packet_id: i32,
    payload: &'a [u8],
    own_player: Option<u128>,
) -> Option<(i32, std::borrow::Cow<'a, [u8]>)> {
    use play::Clientbound as P;
    use std::borrow::Cow;
    match packet {
        P::AddEntity(entity) => {
            let mut anonymous = entity.clone();
            anonymous.uuid = u128::from_be_bytes(generate_secret().ok()?);
            let encoded = P::AddEntity(anonymous).encode();
            let mut reader = Reader::new(&encoded);
            let id = reader.varint().ok()?;
            Some((id, Cow::Owned(reader.rest().to_vec())))
        }
        // Only the recorder's own entry, so the replay's player has the skin it was recorded with.
        P::PlayerInfoUpdate(update) => {
            let kept = own_entry_update(update, own_player?)?;
            let encoded = kept.encode();
            let mut reader = Reader::new(&encoded);
            let id = reader.varint().ok()?;
            Some((id, Cow::Owned(reader.rest().to_vec())))
        }
        P::CustomPayload(custom)
            if custom.channel == horizon_protocol::attachment_sync::CHANNEL =>
        {
            let mut message = horizon_protocol::attachment_sync::decode(&custom.data).ok()?;
            if let horizon_mod_runtime::attachments::Holder::Player(uuid) = message.holder {
                if Some(uuid) != own_player {
                    return None;
                }
                message.holder = horizon_mod_runtime::attachments::Holder::Player(RECORDER_UUID);
            }
            let data = horizon_protocol::attachment_sync::encode(&message).ok()?;
            let encoded =
                P::CustomPayload(horizon_protocol::packets::configuration::CustomPayload {
                    channel: custom.channel.clone(),
                    data,
                })
                .encode();
            let mut reader = Reader::new(&encoded);
            let id = reader.varint().ok()?;
            Some((id, Cow::Owned(reader.rest().to_vec())))
        }
        P::CookieRequest(_)
        | P::CustomChatCompletions(_)
        | P::CustomPayload(_)
        | P::DeleteChat(_)
        | P::Disconnect(_)
        | P::DisguisedChat(_)
        | P::PlayerChat(_)
        | P::PlayerCombatKill(_)
        | P::PlayerInfoRemove(_)
        | P::ResetScore(_)
        | P::ResourcePackPush(_)
        | P::ServerLinks(_)
        | P::SetPlayerTeam(_)
        | P::SetScore(_)
        | P::StoreCookie(_)
        | P::SystemChat(_)
        | P::TabList(_)
        | P::TrackedWaypoint(_)
        | P::Transfer(_)
        | P::Unknown(..) => None,
        _ => Some((packet_id, Cow::Borrowed(payload))),
    }
}

impl Drop for StudioRecorder {
    fn drop(&mut self) {
        self.active.store(false, Ordering::SeqCst);
        let _ = self.sender.send(RecordCommand::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Default storage directory for video studio recordings (`recordings/`).
pub fn default_recordings_dir() -> PathBuf {
    Path::new("recordings").to_path_buf()
}

/// Generate a timestamped file name for a recording.
pub fn generate_recording_filename(name: Option<&str>) -> String {
    let now = chrono::Local::now();
    let sequence = RECORDING_NAME_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let stamp = format!("{}_{}", now.format("%Y-%m-%d_%H-%M-%S_%3f"), sequence);
    match name {
        Some(custom) if !custom.trim().is_empty() => {
            let stem: String = custom
                .trim()
                .chars()
                .filter_map(|c| match c {
                    'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => Some(c),
                    _ if c.is_whitespace() => Some('_'),
                    _ => None,
                })
                .take(80)
                .collect();
            let stem = stem.trim_matches(['-', '_']);
            if stem.is_empty() {
                format!("recording_{stamp}.mcpr")
            } else {
                format!("{stem}_{stamp}.mcpr")
            }
        }
        _ => format!("recording_{stamp}.mcpr"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::Tag;
    use horizon_protocol::packets::configuration as cfg;
    use std::fs;

    #[test]
    fn studio_recording_drops_packets_with_direct_player_identity_or_private_text() {
        use horizon_protocol::packets::configuration::{
            ResourcePackPush, ServerLink, ServerLinkKind, ServerLinks, StoreCookie, Transfer,
        };
        use play::{
            ChatTypeBound, Clientbound as P, CustomChatCompletions, PlayerInfo, PlayerInfoRemove,
            PlayerInfoUpdate, ResetScore, SetPlayerTeam, SetScore, TrackedWaypoint, WaypointId,
            WaypointTarget,
        };

        let packets = [
            P::CookieRequest(cfg::CookieRequest {
                key: "private_cookie".into(),
            }),
            P::CustomChatCompletions(CustomChatCompletions {
                action: 2,
                entries: vec!["/msg PlayerName private text".into()],
            }),
            P::CustomPayload(cfg::CustomPayload {
                channel: "private:channel".into(),
                data: b"private payload".to_vec(),
            }),
            P::DeleteChat(play::DeleteChat {
                signature: (3, Some(vec![1, 2, 3])),
            }),
            P::DisguisedChat(play::DisguisedChat {
                message: Tag::String("private message".into()),
                chat_type: ChatTypeBound {
                    chat_type: horizon_protocol::packets::play::ChatTypeHolder::Registry(0),
                    name: Tag::String("PlayerName".into()),
                    target: None,
                },
            }),
            P::PlayerCombatKill(play::PlayerCombatKill {
                id: 7,
                message: Tag::String("PlayerName was slain".into()),
            }),
            P::PlayerChat(play::PlayerChat {
                global_index: 1,
                sender: 7,
                index: 2,
                signature: None,
                content: "private message".into(),
                timestamp: 3,
                salt: 4,
                last_seen: vec![],
                unsigned_content: None,
                filter: (0, vec![]),
                chat_type: ChatTypeBound {
                    chat_type: horizon_protocol::packets::play::ChatTypeHolder::Registry(0),
                    name: Tag::String("PlayerName".into()),
                    target: None,
                },
            }),
            P::ResetScore(ResetScore {
                owner: "PlayerName".into(),
                objective: Some("deaths".into()),
            }),
            P::SetScore(SetScore {
                owner: "PlayerName".into(),
                objective: "deaths".into(),
                score: 1,
                display: None,
                number_format: None,
            }),
            P::PlayerInfoRemove(PlayerInfoRemove { uuids: vec![7] }),
            P::PlayerInfoUpdate(PlayerInfoUpdate {
                actions: 1,
                entries: vec![PlayerInfo {
                    uuid: 7,
                    name: Some("PlayerName".into()),
                    ..PlayerInfo::default()
                }],
            }),
            P::ResourcePackPush(ResourcePackPush {
                id: 8,
                url: "https://private.example/pack.zip".into(),
                hash: "hash".into(),
                required: false,
                prompt: None,
            }),
            P::ServerLinks(ServerLinks {
                links: vec![ServerLink {
                    kind: ServerLinkKind::Known(0),
                    link: "https://private.example".into(),
                }],
            }),
            P::SetPlayerTeam(SetPlayerTeam {
                name: "red".into(),
                method: 3,
                parameters: None,
                players: vec!["PlayerName".into()],
            }),
            P::StoreCookie(StoreCookie {
                key: "private_cookie".into(),
                payload: b"secret".to_vec(),
            }),
            P::SystemChat(play::SystemChat {
                content: Tag::String("private message".into()),
                overlay: false,
            }),
            P::TabList(play::TabList {
                header: Tag::String("PlayerName".into()),
                footer: Tag::End,
            }),
            P::TrackedWaypoint(TrackedWaypoint {
                operation: play::waypoint_operation::TRACK,
                id: WaypointId::Uuid(7),
                style: horizon_core::identifier::Identifier::parse("minecraft:default").unwrap(),
                color: None,
                target: WaypointTarget::Empty,
            }),
            P::Transfer(Transfer {
                host: "private.example".into(),
                port: 25565,
            }),
            P::Disconnect(cfg::Disconnect {
                reason: Tag::String("PlayerName was disconnected".into()),
            }),
            P::Unknown(999, b"unclassified private payload".to_vec()),
        ];

        for packet in packets {
            assert!(
                recordable(&packet, packet.id(), b"raw packet payload", None).is_none(),
                "{} should be excluded from recordings",
                packet.name()
            );
        }
    }

    #[test]
    fn studio_recording_keeps_attachment_sync_without_other_player_identities() {
        use horizon_mod_runtime::attachments::{AttachmentSync, Holder};
        use horizon_protocol::attachment_sync::{CHANNEL, Message, decode, encode};

        let change = AttachmentSync {
            namespace: "mana".into(),
            name: "pool".into(),
            value: Some([("value".into(), Tag::Int(12))].into()),
        };
        let packet_for = |holder| {
            let message = Message {
                holder,
                replace: true,
                changes: vec![change.clone()],
            };
            play::Clientbound::CustomPayload(cfg::CustomPayload {
                channel: CHANNEL.into(),
                data: encode(&message).unwrap(),
            })
        };

        let level = packet_for(Holder::Level);
        let (id, payload) = recordable(&level, level.id(), b"unused", None).unwrap();
        let play::Clientbound::CustomPayload(recorded) =
            play::Clientbound::decode(id, &payload).unwrap()
        else {
            panic!("recorded attachment sync changed type")
        };
        assert_eq!(recorded.channel, CHANNEL);
        let message = decode(&recorded.data).unwrap();
        assert_eq!(message.holder, Holder::Level);
        assert_eq!(message.changes, vec![change.clone()]);

        let own = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10;
        let own_packet = packet_for(Holder::Player(own));
        let (id, payload) = recordable(&own_packet, own_packet.id(), b"unused", Some(own)).unwrap();
        let play::Clientbound::CustomPayload(recorded) =
            play::Clientbound::decode(id, &payload).unwrap()
        else {
            panic!("recorded own attachment sync changed type")
        };
        let message = decode(&recorded.data).unwrap();
        assert_eq!(message.holder, Holder::Player(RECORDER_UUID));
        assert_eq!(message.changes, vec![change.clone()]);
        assert!(
            !recorded
                .data
                .windows(16)
                .any(|window| window == own.to_be_bytes().as_slice())
        );

        let other = packet_for(Holder::Player(own.wrapping_add(1)));
        assert!(recordable(&other, other.id(), b"unused", Some(own)).is_none());
        assert!(recordable(&own_packet, own_packet.id(), b"unused", None).is_none());
    }

    /// A signed `textures` property as a server sends it: it names the account (`profileId`,
    /// `profileName`) next to the skin.
    const SIGNED_TEXTURES: &str = "eyJ0aW1lc3RhbXAiOjEsInByb2ZpbGVJZCI6ImFiY2RlZjAxMjM0NTY3ODlhYmNkZWYwMTIzNDU2Nzg5IiwicHJvZmlsZU5hbWUiOiJNZSIsInRleHR1cmVzIjp7IlNLSU4iOnsidXJsIjoiaHR0cHM6Ly90ZXh0dXJlcy5taW5lY3JhZnQubmV0L3RleHR1cmUvYWJjIiwibWV0YWRhdGEiOnsibW9kZWwiOiJzbGltIn19fX0=";

    fn info(uuid: u128, name: &str) -> play::PlayerInfo {
        play::PlayerInfo {
            uuid,
            name: Some(name.into()),
            properties: vec![Property {
                name: "textures".into(),
                value: SIGNED_TEXTURES.into(),
                signature: Some("signature".into()),
            }],
            chat_session: Some((5, 6, vec![1], vec![2])),
            game_mode: Some(1),
            ..play::PlayerInfo::default()
        }
    }

    #[test]
    fn studio_recording_keeps_only_the_recorders_own_tab_entry() {
        let own = 0x99;
        let packet = play::Clientbound::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 1 | 2 | 4,
            entries: vec![info(7, "Other"), info(own, "Me")],
        });
        let (id, payload) = recordable(&packet, packet.id(), b"unused", Some(own)).unwrap();
        let play::Clientbound::PlayerInfoUpdate(kept) =
            play::Clientbound::decode(id, &payload).unwrap()
        else {
            panic!("sanitized packet changed type")
        };

        // The chat key action is gone, and one entry stays: ours, under the recorder id.
        assert_eq!(kept.actions, 1 | 4);
        assert_eq!(kept.entries.len(), 1);
        let entry = &kept.entries[0];
        assert_eq!(entry.uuid, RECORDER_UUID);
        assert_eq!(entry.name.as_deref(), Some("Me"));
        assert_eq!(entry.game_mode, Some(1));
        assert_eq!(entry.chat_session, None);
        let textures = &entry.properties[0];
        assert_eq!(textures.signature, None);
        // The skin survives; the account it named does not.
        let decoded =
            String::from_utf8(crate::skins::base64_decode(&textures.value).unwrap()).unwrap();
        assert!(
            !decoded.contains("profileId") && !decoded.contains("profileName"),
            "{decoded}"
        );
        let skin = crate::skins::unpack(
            &textures.value,
            crate::skins::Signature::Unsigned,
            crate::skins::texture_uris(),
        );
        assert_eq!(
            skin.skin.as_deref(),
            Some("https://textures.minecraft.net/texture/abc")
        );
        assert!(skin.slim);
    }

    #[test]
    fn studio_recording_drops_tab_updates_that_name_only_other_players() {
        let packet = play::Clientbound::PlayerInfoUpdate(play::PlayerInfoUpdate {
            actions: 1,
            entries: vec![info(7, "Other")],
        });
        assert!(recordable(&packet, packet.id(), b"unused", Some(0x99)).is_none());
    }

    #[test]
    fn studio_recording_replaces_entity_uuids_but_keeps_entity_state() {
        let original = play::AddEntity {
            id: 18,
            uuid: 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10,
            kind: 42,
            position: [1.0, 64.0, -2.0],
            velocity: [0.0, 0.0, 0.0],
            pitch: 1,
            yaw: 2,
            head_yaw: 3,
            data: 4,
        };
        let packet = play::Clientbound::AddEntity(original.clone());
        let (id, payload) = recordable(&packet, packet.id(), b"unused", None).unwrap();
        let play::Clientbound::AddEntity(recorded) =
            play::Clientbound::decode(id, &payload).unwrap()
        else {
            panic!("sanitized packet changed type")
        };

        assert_ne!(recorded.uuid, original.uuid);
        assert_eq!(recorded.id, original.id);
        assert_eq!(recorded.kind, original.kind);
        assert_eq!(recorded.position, original.position);
        assert_eq!(recorded.velocity, original.velocity);
        assert_eq!(recorded.pitch, original.pitch);
        assert_eq!(recorded.yaw, original.yaw);
        assert_eq!(recorded.head_yaw, original.head_yaw);
        assert_eq!(recorded.data, original.data);
    }

    #[test]
    fn a_snapshot_packet_is_written_at_zero_through_the_privacy_filter() {
        let dir = std::env::temp_dir().join(format!(
            "studio_snapshot_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("snapshot_test.mcpr");
        let recorder = StudioRecorder::start(path.clone(), Metadata::default()).unwrap();
        let uuid = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10;
        let entity = play::AddEntity {
            id: 18,
            uuid,
            kind: 42,
            position: [1.0, 64.0, -2.0],
            velocity: [0.0; 3],
            pitch: 1,
            yaw: 2,
            head_yaw: 3,
            data: 4,
        };
        let data = play::SetEntityData {
            id: 18,
            values: vec![(0, 0, horizon_protocol::entity_data::Value::Byte(1))],
        };
        recorder.record_filtered_at(0, &play::Clientbound::AddEntity(entity.clone()));
        recorder.record_filtered_at(0, &play::Clientbound::SetEntityData(data.clone()));
        // A dropped packet is not written.
        recorder.record_filtered_at(
            0,
            &play::Clientbound::PlayerInfoRemove(play::PlayerInfoRemove { uuids: vec![uuid] }),
        );
        recorder.stop().unwrap();

        let mut reader = super::super::mcpr::McprReader::open(&path).unwrap();
        assert_eq!(reader.total_packets(), 2);
        let mut recorded = Vec::new();
        while let Some(packet) = reader.next_packet().unwrap() {
            assert_eq!(packet.timestamp_ms, 0);
            recorded.push(play::Clientbound::decode(packet.id, &packet.payload).unwrap());
        }
        let [
            play::Clientbound::AddEntity(added),
            play::Clientbound::SetEntityData(kept),
        ] = &recorded[..]
        else {
            panic!("unexpected snapshot packets: {recorded:?}")
        };
        assert_ne!(added.uuid, uuid);
        assert_eq!(
            play::AddEntity {
                uuid: 0,
                ..added.clone()
            },
            play::AddEntity { uuid: 0, ..entity }
        );
        assert_eq!(kept, &data);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn queue_failure_stops_both_packet_entry_points() {
        for timestamped in [false, true] {
            for disconnected in [false, true] {
                let (sender, receiver) = sync_channel(1);
                let recorder = StudioRecorder {
                    active: Arc::new(AtomicBool::new(true)),
                    packet_count: Arc::new(AtomicU64::new(0)),
                    bytes_written: Arc::new(AtomicU64::new(0)),
                    sender,
                    failure: Arc::new(std::sync::Mutex::new(None)),
                    worker: None,
                    start_time: Instant::now(),
                    dest_path: PathBuf::from("unused.mcpr"),
                    own_player: None,
                };
                // Disconnect before the recorder's blocking Drop, including on assertion failure.
                let mut receiver = Some(receiver);
                if disconnected {
                    drop(receiver.take());
                } else {
                    assert!(recorder.sender.try_send(RecordCommand::Stop).is_ok());
                }
                if timestamped {
                    recorder.record_packet_at(0, 1, &[2]);
                } else {
                    recorder.record_packet(1, &[2]);
                }
                let status = recorder.status();
                assert!(!status.active);
                assert_eq!(
                    status.error.as_deref(),
                    Some(if disconnected {
                        "recorder worker stopped unexpectedly"
                    } else {
                        "recorder queue is full; capture stopped"
                    })
                );
                recorder.record_packet(1, &[2]);
                recorder.record_packet_at(0, 1, &[2]);
                assert_eq!(recorder.status().error, status.error);
                assert_eq!(recorder.status().packet_count, 0);
            }
        }
    }

    #[test]
    fn a_baseline_waits_for_the_writer_instead_of_ending_capture() {
        let (sender, receiver) = sync_channel(1);
        let recorder = StudioRecorder {
            active: Arc::new(AtomicBool::new(true)),
            packet_count: Arc::new(AtomicU64::new(0)),
            bytes_written: Arc::new(AtomicU64::new(0)),
            sender,
            failure: Arc::new(std::sync::Mutex::new(None)),
            worker: None,
            start_time: Instant::now(),
            dest_path: PathBuf::from("unused.mcpr"),
            own_player: None,
        };
        let writer = std::thread::spawn(move || {
            let mut packets = 0;
            while let Ok(RecordCommand::Packet(_)) = receiver.recv() {
                packets += 1;
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            packets
        });
        for i in 0..50u8 {
            recorder.record_baseline_at(0, 1, &[i]);
        }
        let status = recorder.status();
        assert!(status.active);
        assert_eq!(status.error, None);
        // Dropping sends the writer its Stop.
        drop(recorder);
        assert_eq!(writer.join().unwrap(), 50);
    }

    #[test]
    fn test_studio_recorder_lifecycle() {
        let temp_dir = std::env::temp_dir().join(format!(
            "studio_rec_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::create_dir_all(&temp_dir);
        let mcpr_path = temp_dir.join("live_test.mcpr");

        let meta = Metadata::default();
        let recorder = StudioRecorder::start(mcpr_path.clone(), meta).unwrap();
        assert!(recorder.is_active());

        // Send a few packets
        recorder.record_packet(0x01, &[1, 2, 3]);
        recorder.record_packet(0x02, &[4, 5]);

        let st = recorder.status();
        assert_eq!(st.path, mcpr_path);

        let finished = recorder.stop().unwrap();
        assert_eq!(finished, mcpr_path);
        assert!(mcpr_path.exists());

        // Verify with reader
        let mut reader = super::super::mcpr::McprReader::open(&mcpr_path).unwrap();
        assert_eq!(reader.total_packets(), 2);
        let p0 = reader.next_packet().unwrap().unwrap();
        assert_eq!(p0.id, 0x01);
        let p1 = reader.next_packet().unwrap().unwrap();
        assert_eq!(p1.id, 0x02);

        let _ = fs::remove_file(mcpr_path);
        let _ = fs::remove_dir(temp_dir);
    }
}
