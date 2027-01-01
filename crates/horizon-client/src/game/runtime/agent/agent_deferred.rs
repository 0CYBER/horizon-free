//! Control commands that go the way a player's keys and chat box do, so their packets leave in a
//! player's order. Their replies wait for the client tick that takes them.
use super::{Game, Screen, TaskKind};
use crate::game::chat::{ChatDraft, ChatExit};
use horizon_client::Result;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    time::{Duration, Instant},
};
use winit::keyboard::KeyCode;

/// A client that takes this long to tick is stalled.
const TICK_WAIT: Duration = Duration::from_secs(5);

/// A server that has not let the player in by then may never do so: the level loading screen
/// gives up waiting for chunks after 30 s, but only once the server has started to send them.
const LOADING_WAIT: Duration = Duration::from_secs(60);

/// Only isolated clients tie deferred input to the requesting connection.
struct PendingAction {
    cancelled: Arc<AtomicBool>,
    input_seq: u64,
}

impl PendingAction {
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// A `drop` whose key press waits for the tick's `handleKeybinds`.
pub(super) struct PendingDrop {
    reply: Sender<String>,
    action: Option<PendingAction>,
    deadline: Instant,
}

/// A line to send from the chat box, oldest first.
pub(super) struct PendingChat {
    text: String,
    value: Value,
    reply: Sender<String>,
    action: Option<PendingAction>,
    /// A client mod has already turned the command down.
    mods_passed: bool,
    deadline: Instant,
    /// When it stops waiting for the level loading screen, set while that is up.
    loading_deadline: Option<Instant>,
    /// The tick count when its turn came.
    since: Option<u64>,
    /// Set while the chat screen this message opened is up: the draft put aside for it.
    opened: Option<Option<ChatDraft>>,
}

fn answer(reply: &Sender<String>, value: &Value) {
    let _ = reply.send(value.to_string());
}

impl Game<'_> {
    fn pending_action(&self, cancelled: &Arc<AtomicBool>) -> Option<PendingAction> {
        self.options.agent_session.map(|_| PendingAction {
            cancelled: cancelled.clone(),
            input_seq: self.input_trace.events(),
        })
    }

    fn answer_action(
        &self,
        reply: &Sender<String>,
        action: Option<PendingAction>,
        mut value: Value,
    ) {
        if let Some(action) = action {
            value["action"] = self.action_stamp();
            value["action"]["input_seq"] = action.input_seq.into();
        }
        answer(reply, &value);
    }

    // The client tick consumes the key before advance_drop runs.
    pub(in crate::game) fn discard_cancelled_drop(&mut self) -> bool {
        if self
            .agent
            .drop
            .as_ref()
            .and_then(|drop| drop.action.as_ref())
            .is_some_and(PendingAction::cancelled)
        {
            self.agent.drop = None;
            return true;
        }
        false
    }

    /// `drop [all]`: the Q key, with Control for the whole stack.
    pub(super) fn agent_drop(
        &mut self,
        all: bool,
        reply: &Sender<String>,
        cancelled: &Arc<AtomicBool>,
    ) -> Result<Option<Value>> {
        if self.agent.drop.is_some() {
            return Err("a drop is already waiting for its tick".into());
        }
        let before = self.held_value();
        self.agent.drop_press = Some(all);
        let pressed = self.key_pressed(KeyCode::KeyQ, KeyCode::KeyQ);
        self.agent.drop_press = None;
        pressed?;
        if !self.drop_queued() {
            let refused = self.screen == Screen::Playing
                && self
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.pending_keys.is_full());
            if refused {
                return Err("the key queue is full; nothing was dropped".into());
            }
            return Ok(Some(self.drop_reply(before)));
        }
        self.agent.drop = Some(PendingDrop {
            reply: reply.clone(),
            action: self.pending_action(cancelled),
            deadline: Instant::now() + TICK_WAIT,
        });
        Ok(None)
    }

    pub(in crate::game) fn held_value(&self) -> Option<Value> {
        self.held().map(|s| self.stack_value(s))
    }

    fn drop_queued(&self) -> bool {
        self.remote.as_ref().is_some_and(|r| {
            r.pending_keys
                .entries()
                .iter()
                .any(|(_, agent)| agent.is_some())
        })
    }

    /// Take back a press no tick has acted on.
    fn unqueue_drop(&mut self) {
        if let Some(r) = self.remote.as_mut() {
            r.pending_keys.retain(|(_, agent)| agent.is_none());
        }
    }

    fn drop_reply(&self, before: Option<Value>) -> Value {
        json!({ "ok": true, "dropped_from": before, "held": self.held_value() })
    }

    /// The tick has acted on the agent's press.
    pub(in crate::game) fn agent_drop_done(&mut self, before: Option<Value>) {
        if let Some(drop) = self.agent.drop.take() {
            self.answer_action(&drop.reply, drop.action, self.drop_reply(before));
        }
    }

    /// A drop no tick will answer fails, and leaves no press behind.
    pub(super) fn advance_drop(&mut self) {
        let Some(drop) = self.agent.drop.take() else {
            return;
        };
        let why = if drop.action.as_ref().is_some_and(PendingAction::cancelled) {
            self.unqueue_drop();
            return;
        } else if self.remote.is_none() {
            "disconnected before the drop".to_string()
        } else if !self.drop_queued() {
            "the drop key was discarded; nothing was dropped".to_string()
        } else if Instant::now() >= drop.deadline {
            format!(
                "no client tick has taken the drop key; nothing was dropped (screen: {})",
                self.screen_label()
            )
        } else {
            self.agent.drop = Some(drop);
            return;
        };
        self.unqueue_drop();
        answer(&drop.reply, &json!({ "error": why }));
    }

    /// Send `text` as a player does: open the chat (`KeyMapping.releaseAll`), let a tick tell
    /// the server the keys are up, then submit; closing the chat holds the keys down again
    /// (`MouseHandler.grabMouse`, `KeyMapping.setAll`). A screen already open has released
    /// them, so the line goes after the tick without touching it.
    pub(in crate::game) fn chat_as_typed(
        &mut self,
        text: String,
        value: Value,
        mods_passed: bool,
        reply: &Sender<String>,
        cancelled: &Arc<AtomicBool>,
    ) {
        // The chat box cuts a longer line, which would run a different command.
        if text.starts_with('/') && text.encode_utf16().count() > 256 {
            let why = "longer than the 256 characters the chat box holds; nothing was sent";
            answer(reply, &json!({ "error": why }));
            return;
        }
        self.agent.chats.push_back(PendingChat {
            text,
            value,
            reply: reply.clone(),
            action: self.pending_action(cancelled),
            mods_passed,
            deadline: Instant::now(),
            loading_deadline: None,
            since: None,
            opened: None,
        });
        if self.agent.chats.len() == 1 {
            self.advance_chat();
        }
    }

    /// The chat screen a pending message opened is up.
    pub(super) fn agent_chat_open(&self) -> bool {
        self.screen == Screen::Chat && self.agent.chats.front().is_some_and(|c| c.opened.is_some())
    }

    pub(super) fn advance_chat(&mut self) {
        let Some(mut chat) = self.agent.chats.pop_front() else {
            return;
        };
        if chat.action.as_ref().is_some_and(PendingAction::cancelled) {
            self.abandon_chat(
                chat,
                &json!({ "error": "request cancelled", "cancelled": true }),
            );
            self.advance_chat();
            return;
        }
        if self.remote.is_none() {
            let value = json!({ "error": "disconnected before the message was sent" });
            self.abandon_chat(chat, &value);
            self.advance_chat();
            return;
        }
        // Someone closed the chat before it was sent: open it again.
        if self.screen == Screen::Playing
            && let Some(draft) = chat.opened.take()
        {
            self.ui.chat_draft = draft;
            chat.since = None;
        }
        let Some(since) = chat.since else {
            // The level loading screen takes the keys.
            let loading = self.player.is_some() && self.loading_screen_up();
            let now = Instant::now();
            for waiting in self.agent.chats.iter_mut().chain([&mut chat]) {
                let deadline = waiting.loading_deadline.unwrap_or(now + LOADING_WAIT);
                waiting.loading_deadline = loading.then_some(deadline);
            }
            if chat.loading_deadline.is_some_and(|at| now >= at) {
                let why = "the level loading screen did not close; nothing was sent";
                self.abandon_chat(chat, &json!({ "error": why }));
                self.advance_chat();
                return;
            }
            // A turn in flight ends first: a player does not turn and type at once.
            if self.agent.glide.is_none() && !loading {
                chat.since = Some(self.ticks);
                chat.deadline = Instant::now() + TICK_WAIT;
                if self.screen == Screen::Playing
                    && self.player.is_some()
                    && !self.screen_over_playing()
                {
                    let draft = self.ui.chat_draft.take();
                    let pressed = self.key_pressed(KeyCode::KeyT, KeyCode::KeyT);
                    if pressed.is_err() || self.screen != Screen::Chat {
                        self.ui.chat_draft = draft;
                        let value = json!({ "error": "the chat screen did not open" });
                        answer(&chat.reply, &value);
                        self.advance_chat();
                        return;
                    }
                    chat.opened = Some(draft);
                }
            }
            self.agent.chats.push_front(chat);
            return;
        };
        // A paused game does not tick, and nothing in it moves.
        if self.ticks <= since && !self.pause {
            if Instant::now() < chat.deadline {
                self.agent.chats.push_front(chat);
                return;
            }
            let value = json!({ "error": "game ticks are not advancing; nothing was sent" });
            self.abandon_chat(chat, &value);
            self.advance_chat();
            return;
        }
        // The screen it waited behind has closed, and the keys may be down again.
        if chat.opened.is_none()
            && self.screen == Screen::Playing
            && self.player.is_some()
            && !self.screen_over_playing()
        {
            chat.since = None;
            self.agent.chats.push_front(chat);
            return;
        }
        let screen = if chat.opened.is_some() && self.screen == Screen::Chat {
            self.ui.chat_screen.take()
        } else {
            None
        };
        self.agent.mods_passed = chat.mods_passed;
        match screen {
            // Enter in the chat box.
            Some(screen) => self.submit_chat_line(screen, &chat.text),
            None => self.handle_chat_input(&chat.text),
        }
        self.agent.mods_passed = false;
        if let Some(draft) = chat.opened {
            self.ui.chat_draft = draft;
        }
        self.answer_action(&chat.reply, chat.action, chat.value);
        self.advance_chat();
    }

    /// The running action waits while a pending message has the chat open, as the player's
    /// own hands would.
    pub(super) fn pause_for_chat(&self, kind: &mut TaskKind) -> bool {
        if !self.agent_chat_open() {
            return false;
        }
        match kind {
            // Standing still here is not being stuck.
            TaskKind::Goto(goto) => goto.progress_tick = self.ticks,
            TaskKind::Break(b) if b.collect_until.is_none() => {}
            TaskKind::Click {
                sneak: Some(sneak), ..
            } if sneak.click_tick.is_some() => sneak.click_tick = Some(self.ticks + 2),
            _ => return false,
        }
        true
    }

    /// Give up on a message: close the chat it opened and put the player's draft back.
    fn abandon_chat(&mut self, chat: PendingChat, value: &Value) {
        if let Some(draft) = chat.opened {
            if self.screen == Screen::Chat {
                self.close_chat(ChatExit::Done);
            }
            self.ui.chat_draft = draft;
        }
        answer(&chat.reply, value);
    }

    /// Answer every waiting command with `reply` and undo what it has started. Returns what
    /// was cancelled.
    pub(super) fn cancel_deferred(&mut self, reply: &Value) -> Option<&'static str> {
        let drop = self.agent.drop.take().map(|drop| {
            self.unqueue_drop();
            answer(&drop.reply, reply);
            "drop"
        });
        let mut chats = None;
        while let Some(chat) = self.agent.chats.pop_front() {
            self.abandon_chat(chat, reply);
            chats = Some("chat");
        }
        drop.or(chats)
    }
}
