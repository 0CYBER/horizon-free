//! Bounded in-memory packet capture sink for a dedicated server's virtual operator actor.
//!
//! Replaces any TCP socket or `io_pool::Outbox` with a fixed-capacity ring buffer that decodes
//! only human-readable feedback packets (`SystemChat`, `DisguisedChat`, `SetActionBarText`,
//! `SetTitleText`, `SetSubtitleText`, `OpenScreen`, `ContainerClose`, `Disconnect`) and drops
//! everything else after reading a single varint packet id.

use horizon_core::nbt::Tag;
use horizon_protocol::{
    buf::Reader,
    ids::play::clientbound as ids,
    packets::play::Clientbound as C,
    text::{Language, plain},
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError},
};

/// One captured outbound event sent to the virtual operator actor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualEvent {
    /// Monotonic per-sink sequence number (starts at 1).
    pub seq: u64,
    pub kind: VirtualEventKind,
}

/// Structured payload of a captured outbound event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VirtualEventKind {
    Chat(String),
    ActionBar(String),
    Title(String),
    Subtitle(String),
    MenuOpened {
        window: i32,
        menu_kind: i32,
        title: String,
    },
    MenuClosed {
        window: i32,
    },
    Disconnected(String),
}

impl VirtualEventKind {
    /// Human-readable one-line summary for console / RCON / control API output.
    pub fn format_line(&self) -> String {
        match self {
            Self::Chat(text) => format!("[vop:chat] {}", sanitize_line(text)),
            Self::ActionBar(text) => format!("[vop:actionbar] {}", sanitize_line(text)),
            Self::Title(text) => format!("[vop:title] {}", sanitize_line(text)),
            Self::Subtitle(text) => format!("[vop:subtitle] {}", sanitize_line(text)),
            Self::MenuOpened {
                window,
                menu_kind,
                title,
            } => format!(
                "[vop:menu] opened window={window} kind={menu_kind} title={:?}",
                sanitize_line(title)
            ),
            Self::MenuClosed { window } => format!("[vop:menu] closed window={window}"),
            Self::Disconnected(reason) => format!("[vop:disconnect] {}", sanitize_line(reason)),
        }
    }
}

/// Maximum UTF-8 bytes retained per captured line so a hostile or buggy mod cannot bloat memory.
const MAX_EVENT_TEXT_BYTES: usize = 4096;

/// Replaces control characters with spaces and truncates to at most `MAX_EVENT_TEXT_BYTES`
/// UTF-8 bytes (plus `"..."` when truncated) without allocating past the bound.
fn sanitize_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_EVENT_TEXT_BYTES));
    let mut truncated = false;
    for ch in text.chars() {
        let mapped = if ch.is_control() { ' ' } else { ch };
        if out.len() + mapped.len_utf8() > MAX_EVENT_TEXT_BYTES {
            truncated = true;
            break;
        }
        out.push(mapped);
    }
    if truncated {
        out.push_str("...");
    }
    out
}

struct State {
    next_seq: u64,
    dropped: u64,
    events: VecDeque<VirtualEvent>,
}

/// Bounded in-memory sink backing `PlayerSender::virtual_capture`.
pub struct CaptureSink {
    capacity: usize,
    lang: Option<Arc<Language>>,
    state: Mutex<State>,
}

impl CaptureSink {
    pub fn new(capacity: usize, lang: Option<Arc<Language>>) -> Self {
        let capacity = capacity.max(1);
        Self {
            capacity,
            lang,
            state: Mutex::new(State {
                next_seq: 1,
                dropped: 0,
                events: VecDeque::with_capacity(capacity.min(256)),
            }),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// The sequence number that the next pushed event will receive.
    pub fn next_seq(&self) -> u64 {
        self.lock().next_seq
    }

    /// Number of events currently retained in the ring buffer.
    pub fn len(&self) -> usize {
        self.lock().events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Total events evicted because the ring buffer reached capacity.
    pub fn dropped(&self) -> u64 {
        self.lock().dropped
    }

    /// All retained events with `seq >= from_seq`, oldest first.
    pub fn since(&self, from_seq: u64) -> Vec<VirtualEvent> {
        self.lock()
            .events
            .iter()
            .filter(|e| e.seq >= from_seq)
            .cloned()
            .collect()
    }

    /// The newest `limit` retained events, oldest first.
    pub fn recent(&self, limit: usize) -> Vec<VirtualEvent> {
        let state = self.lock();
        let skip = state.events.len().saturating_sub(limit);
        state.events.iter().skip(skip).cloned().collect()
    }

    /// Clears all retained events while keeping the monotonic sequence counter advancing.
    pub fn clear(&self) {
        self.lock().events.clear();
    }

    /// Records a disconnect reason directly (from `PlayerSender::disconnect`).
    pub fn record_disconnect(&self, reason: &Tag) {
        let text = self.plain_text(reason);
        self.push(VirtualEventKind::Disconnected(text));
    }

    /// Decodes an encoded play clientbound packet body (`varint(id) + payload`) and records it
    /// if it is a feedback or menu packet. All other packets are ignored after reading the id.
    pub fn record_packet(&self, packet: &[u8]) {
        let mut reader = Reader::new(packet);
        let Ok(id) = reader.varint() else {
            return;
        };
        if !matches!(
            id,
            ids::SYSTEM_CHAT
                | ids::DISGUISED_CHAT
                | ids::SET_ACTION_BAR_TEXT
                | ids::SET_TITLE_TEXT
                | ids::SET_SUBTITLE_TEXT
                | ids::OPEN_SCREEN
                | ids::CONTAINER_CLOSE
                | ids::DISCONNECT
        ) {
            return;
        }
        let Ok(decoded) = C::decode(id, reader.rest()) else {
            return;
        };
        let kind = match decoded {
            C::SystemChat(p) => {
                let text = self.plain_text(&p.content);
                if p.overlay {
                    VirtualEventKind::ActionBar(text)
                } else {
                    VirtualEventKind::Chat(text)
                }
            }
            C::DisguisedChat(p) => VirtualEventKind::Chat(self.plain_text(&p.message)),
            C::SetActionBarText(p) => VirtualEventKind::ActionBar(self.plain_text(&p.text)),
            C::SetTitleText(p) => VirtualEventKind::Title(self.plain_text(&p.text)),
            C::SetSubtitleText(p) => VirtualEventKind::Subtitle(self.plain_text(&p.text)),
            C::OpenScreen(p) => VirtualEventKind::MenuOpened {
                window: p.container,
                menu_kind: p.menu,
                title: self.plain_text(&p.title),
            },
            C::ContainerClose(p) => VirtualEventKind::MenuClosed {
                window: p.container,
            },
            C::Disconnect(p) => VirtualEventKind::Disconnected(self.plain_text(&p.reason)),
            _ => return,
        };
        self.push(kind);
    }

    fn push(&self, kind: VirtualEventKind) {
        let mut state = self.lock();
        if state.events.len() >= self.capacity {
            state.events.pop_front();
            state.dropped = state.dropped.saturating_add(1);
        }
        let seq = state.next_seq;
        state.next_seq = state.next_seq.saturating_add(1);
        state.events.push_back(VirtualEvent { seq, kind });
    }

    fn plain_text(&self, tag: &Tag) -> String {
        let raw = match &self.lang {
            Some(lang) => plain(tag, lang),
            None => plain(tag, &Language::default()),
        };
        sanitize_line(&raw)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::{packets::play, text::literal};

    #[test]
    fn captures_chat_actionbar_titles_and_menus_in_order() {
        let sink = CaptureSink::new(16, None);
        let start = sink.next_seq();
        sink.record_packet(
            &C::SystemChat(play::SystemChat {
                content: literal("hello admin"),
                overlay: false,
            })
            .encode(),
        );
        sink.record_packet(
            &C::SystemChat(play::SystemChat {
                content: literal("hotbar notice"),
                overlay: true,
            })
            .encode(),
        );
        sink.record_packet(
            &C::SetActionBarText(play::Text {
                text: literal("action bar"),
            })
            .encode(),
        );
        sink.record_packet(
            &C::SetTitleText(play::Text {
                text: literal("Big Title"),
            })
            .encode(),
        );
        sink.record_packet(
            &C::OpenScreen(play::OpenScreen {
                container: 7,
                menu: 2,
                title: literal("Shop"),
            })
            .encode(),
        );
        sink.record_packet(&C::ContainerClose(play::ContainerClose { container: 7 }).encode());
        // Unrelated packets are silently skipped.
        sink.record_packet(
            &C::Cooldown(play::Cooldown {
                group: "minecraft:ender_pearl".into(),
                duration: 20,
            })
            .encode(),
        );

        let events = sink.since(start);
        assert_eq!(events.len(), 6);
        assert_eq!(events[0].kind, VirtualEventKind::Chat("hello admin".into()));
        assert_eq!(
            events[1].kind,
            VirtualEventKind::ActionBar("hotbar notice".into())
        );
        assert_eq!(
            events[2].kind,
            VirtualEventKind::ActionBar("action bar".into())
        );
        assert_eq!(events[3].kind, VirtualEventKind::Title("Big Title".into()));
        assert_eq!(
            events[4].kind,
            VirtualEventKind::MenuOpened {
                window: 7,
                menu_kind: 2,
                title: "Shop".into(),
            }
        );
        assert_eq!(events[5].kind, VirtualEventKind::MenuClosed { window: 7 });
    }

    #[test]
    fn ring_buffer_evicts_oldest_and_keeps_monotonic_sequence() {
        let sink = CaptureSink::new(3, None);
        for i in 0..5 {
            sink.record_packet(
                &C::SystemChat(play::SystemChat {
                    content: literal(&format!("line-{i}")),
                    overlay: false,
                })
                .encode(),
            );
        }
        assert_eq!(sink.len(), 3);
        assert_eq!(sink.dropped(), 2);
        let retained: Vec<_> = sink
            .recent(10)
            .into_iter()
            .map(|e| (e.seq, e.kind))
            .collect();
        assert_eq!(
            retained,
            vec![
                (3, VirtualEventKind::Chat("line-2".into())),
                (4, VirtualEventKind::Chat("line-3".into())),
                (5, VirtualEventKind::Chat("line-4".into())),
            ]
        );
        assert_eq!(sink.since(5).len(), 1);
        sink.clear();
        assert!(sink.is_empty());
        assert_eq!(sink.next_seq(), 6);
    }

    #[test]
    fn oversized_and_control_char_packets_are_bounded_on_ingest() {
        let sink = CaptureSink::new(8, None);
        let huge = format!(
            "line\nwith\r\x1bctrl:{}",
            "a".repeat(MAX_EVENT_TEXT_BYTES * 2)
        );
        sink.record_packet(
            &C::SystemChat(play::SystemChat {
                content: literal(&huge),
                overlay: false,
            })
            .encode(),
        );
        let events = sink.recent(1);
        assert_eq!(events.len(), 1);
        let VirtualEventKind::Chat(stored) = &events[0].kind else {
            panic!("expected chat event");
        };
        assert!(stored.len() <= MAX_EVENT_TEXT_BYTES + 3);
        assert!(stored.ends_with("..."));
        assert!(!stored.chars().any(char::is_control));
    }
}
