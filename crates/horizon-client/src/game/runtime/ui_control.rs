//! The widget tree of the open screen for agents (`ui`, `click ID`, `set ID
//! VALUE`; docs/agent-control.md): what the last frame drew, with ids, and
//! clicks that go through the same window events as the mouse.
use super::event_loop::EventLoopCtl;
use super::{Game, Screen, agent::Handled};
use horizon_client::{
    Result,
    control::Request,
    creative::Creative,
    widgets::{self, Kind, Node},
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    time::{Duration, Instant},
};
use winit::event::MouseButton;

pub(super) const HELP: &[&str] = &[
    "ui                             every widget of the open screen: id, kind, label, bounds, value",
    "click ID [right|middle] [shift] [--if-frame N]  click a widget of ui by its id",
    "set ID VALUE [--if-frame N]     move a slider to VALUE (0..1), as a click on its track",
];

/// After a click, `ui`, `click` and `set` wait for a frame drawn since, so
/// they never read the screen the click left; before the first frame, for
/// that one, as a game answers its socket before it has drawn anything.
#[derive(Default)]
pub(super) struct UiWait {
    /// The widget generation at the last click.
    after: Option<u64>,
    waiting: Vec<(Instant, Request)>,
}

impl UiWait {
    pub(super) fn stale(&self) -> bool {
        let frame = widgets::generation();
        frame == 0 || self.after == Some(frame)
    }
    /// The commands that can run now.
    pub(super) fn ready(&mut self) -> Vec<Request> {
        // Never click stale widgets after an expired deadline or client disconnect.
        if !self.waiting.is_empty() {
            let now = Instant::now();
            self.waiting.retain(|(deadline, request)| {
                if request.cancelled.load(Ordering::Relaxed) {
                    return false;
                }
                if now >= *deadline {
                    let _ = request.reply.send(
                        json!({
                            "kind": "timeout", "error": "no fresh UI frame was drawn"
                        })
                        .to_string(),
                    );
                    return false;
                }
                true
            });
        }
        if self.stale() {
            return Vec::new();
        }
        self.after = None;
        self.waiting.drain(..).map(|(_, request)| request).collect()
    }
    /// The screen changed: widget commands wait for it to be drawn again.
    pub(super) fn clicked(&mut self) {
        self.after = Some(widgets::generation());
    }
}

/// A pending click invalidates the last drawn generation even before the
/// next frame. Check coordinates and widget ids before dispatching either.
fn check_frame(words: &[&str], stale: bool) -> Result<Option<Value>> {
    let mut expected = None;
    for (i, word) in words.iter().enumerate() {
        let value = if *word == "--if-frame" {
            *words
                .get(i + 1)
                .ok_or("--if-frame needs the frame from ui")?
        } else if let Some(n) = word.strip_prefix("--if-frame=") {
            n
        } else {
            continue;
        };
        if expected.is_some() {
            return Err("duplicate --if-frame".into());
        }
        expected = Some(
            value
                .parse::<u64>()
                .map_err(|_| "--if-frame needs the frame from ui")?,
        );
    }
    let frame = widgets::generation();
    Ok(expected.filter(|n| stale || *n != frame).map(|n| {
        json!({
            "kind": "stale_frame", "error": "UI frame changed, read ui before retrying",
            "expected_frame": n, "frame": frame,
        })
    }))
}

impl Game<'_> {
    /// The open screen's widgets: those the last frame drew, then the slots
    /// of an open inventory or menu (`slot-ID`, the ids of `click-slot`).
    pub(super) fn ui_nodes(&self) -> Vec<Node> {
        let size = self.gui_batch().map(|b| [b.width, b.height]);
        let mut nodes = widgets::tree(&widgets::last_labelled(), &widgets::last_targets(), size);
        if matches!(self.screen, Screen::Inventory | Screen::Creative)
            && self.title.is_none()
            && self.book.is_none()
            && let Ok((ox, oy)) = self.gui_origin()
        {
            self.add_slot_nodes(&mut nodes, (ox, oy));
        }
        nodes
    }

    /// Share the game slot ids with screen snapshots, including nonconsecutive ids
    /// on the creative tabs. Focus-only targets carry a draw order, not a slot id.
    pub(super) fn add_slot_nodes(&self, nodes: &mut Vec<Node>, (ox, oy): (f32, f32)) {
        nodes.retain(|n| n.kind != Kind::Slot);
        nodes.extend(self.slots().into_iter().map(|i| {
            let (x, y) = self.slot_position(i);
            Node {
                id: format!("slot-{i}"),
                control: None,
                focused: false,
                kind: Kind::Slot,
                label: None,
                rect: [ox + x, oy + y, 16.0, 16.0],
                enabled: true,
            }
        }));
    }

    fn node_value(&mut self, node: &Node) -> Value {
        let mut v = json!({
            "id": node.id,
            "kind": node.kind.name(),
            "bounds": node.rect,
            "enabled": node.enabled,
        });
        if let Some(label) = &node.label {
            v["label"] = json!(label);
        }
        match node.kind {
            Kind::Slider { value, .. } => v["value"] = json!(value),
            Kind::Tab(selected) => v["selected"] = json!(selected),
            Kind::Slot => {
                if let Some(slot) = node.id.strip_prefix("slot-").and_then(|s| s.parse().ok()) {
                    let stack = if slot == 200 {
                        self.craft_result()
                    } else if slot >= Creative::DISPLAY {
                        // An item tab's display slot shows the tab's list.
                        self.creative_screen
                            .display_window(&self.pack.names)
                            .stack(slot)
                            .cloned()
                    } else {
                        self.slot_mut(slot).clone()
                    };
                    v["stack"] = stack.map_or(Value::Null, |s| self.stack_value(&s));
                }
            }
            _ => {}
        }
        v
    }

    fn find_node(&self, id: &str) -> Result<Node> {
        let nodes = self.ui_nodes();
        nodes.iter().find(|n| n.id == id).cloned().ok_or_else(|| {
            let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
            format!(
                "no widget {id:?} on the {} screen; widgets: {ids:?}",
                self.screen_label()
            )
            .into()
        })
    }

    pub(super) fn ui_value(&mut self) -> Value {
        let nodes = self.ui_nodes();
        let widgets: Vec<Value> = nodes.iter().map(|n| self.node_value(n)).collect();
        let size = self
            .gui_batch()
            .map(|b| [b.width.round(), b.height.round()]);
        json!({
            "screen": self.screen_label(),
            "gui_size": size,
            "frame": widgets::generation(),
            "widgets": widgets,
        })
    }

    /// `ui`, `click` and `set`, and `screen` and `click-button` held until the first frame;
    /// `Handled::No` for other commands.
    pub(super) fn ui_command(
        &mut self,
        words: &[&str],
        line: &str,
        reply: &Sender<String>,
        cancelled: &Arc<AtomicBool>,
        event_loop: &dyn EventLoopCtl,
    ) -> Result<Handled> {
        let guarded = matches!(
            words[0],
            "click" | "set" | "click-at" | "drag-at" | "scroll-at"
        );
        if self.options.headless {
            // 'screen' can report the live menu and inventory without a draw.
            // The widget tree, on the other hand, will never gain a generation.
            if guarded || matches!(words[0], "ui" | "click-button") {
                return Ok(Handled::Reply(json!({
                    "kind": "unsupported", "error": "this command needs a rendered viewport"
                })));
            }
            return Ok(Handled::No);
        }
        if guarded && let Some(error) = check_frame(words, self.ui_wait.stale())? {
            return Ok(Handled::Reply(error));
        }
        // Both screen commands also expose or consume the last frame's buttons.
        if !matches!(words[0], "ui" | "click" | "set" | "screen" | "click-button") {
            return Ok(Handled::No);
        }
        if self.ui_wait.stale() {
            self.ui_wait.waiting.push((
                Instant::now() + Duration::from_secs(10),
                Request {
                    line: line.to_owned(),
                    reply: reply.clone(),
                    cancelled: cancelled.clone(),
                },
            ));
            return Ok(Handled::Deferred);
        }
        let id = || words.get(1).copied().ok_or("missing the widget id; see ui");
        match words[0] {
            "ui" => Ok(Handled::Reply(self.ui_value())),
            "click" => {
                let node = self.find_node(id()?)?;
                if !node.enabled {
                    return Err(format!("widget {:?} is disabled", node.id).into());
                }
                let right = words.contains(&"right");
                let middle = words.contains(&"middle");
                if node.kind == Kind::Slot && !middle && self.options.agent_session.is_none() {
                    let slot = node.id.trim_start_matches("slot-");
                    let mut click = vec!["click-slot", slot];
                    click.extend(words.iter().filter(|w| matches!(**w, "right" | "shift")));
                    self.station_command(&click)?;
                } else {
                    let (x, y) = (
                        node.rect[0] + node.rect[2] / 2.0,
                        node.rect[1] + node.rect[3] / 2.0,
                    );
                    // The middle button goes through the window's own
                    // events at the widget's centre, slots included.
                    let button = if middle {
                        MouseButton::Middle
                    } else if right {
                        MouseButton::Right
                    } else {
                        MouseButton::Left
                    };
                    if node.kind == Kind::Slot && words.contains(&"shift") {
                        self.pad_with_modifier(winit::keyboard::KeyCode::ShiftLeft, |game| {
                            game.synth_click(event_loop, x, y, button)
                        })?;
                    } else {
                        self.synth_click(event_loop, x, y, button)?;
                    }
                }
                self.ui_wait.clicked();
                Ok(Handled::Reply(
                    json!({ "ok": true, "clicked": node.id, "screen": self.screen_label() }),
                ))
            }
            "set" => {
                let node = self.find_node(id()?)?;
                let value: f32 = words
                    .get(2)
                    .ok_or("set ID VALUE: missing the value")?
                    .parse()
                    .map_err(|_| "set ID VALUE: the value is a number from 0 to 1")?;
                if !value.is_finite() {
                    return Err("set ID VALUE: the value must be finite".into());
                }
                let Kind::Slider { track, .. } = node.kind else {
                    return Err(format!(
                        "widget {:?} is a {}; set moves sliders (click a button, type into a field)",
                        node.id,
                        node.kind.name()
                    )
                    .into());
                };
                if !node.enabled {
                    return Err(format!("widget {:?} is disabled", node.id).into());
                }
                // AbstractSliderButton.setValueFromMouse: (x - track start) / track width.
                let x = track[0] + value.clamp(0.0, 1.0) * track[1];
                let y = node.rect[1] + node.rect[3] / 2.0;
                self.synth_click(event_loop, x, y, MouseButton::Left)?;
                self.ui_wait.clicked();
                Ok(Handled::Reply(
                    json!({ "ok": true, "set": node.id, "screen": self.screen_label() }),
                ))
            }
            _ => Ok(Handled::No),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game answers its socket before it draws: `ui` would read no widgets yet.
    #[test]
    fn widget_commands_wait_for_the_first_frame() {
        let wait = UiWait::default();
        assert!(wait.stale());
        widgets::end_frame(1);
        assert!(!wait.stale());
    }

    #[test]
    fn a_click_cannot_reuse_the_layout_it_changed() {
        let mut wait = UiWait::default();
        widgets::end_frame(1);
        let frame = widgets::generation().to_string();
        let click = ["click", "test", "--if-frame", frame.as_str()];
        assert!(check_frame(&click, wait.stale()).unwrap().is_none());
        wait.clicked();
        assert_eq!(
            check_frame(&click, wait.stale()).unwrap().unwrap()["kind"],
            "stale_frame"
        );
        widgets::end_frame(2);
        let stale = check_frame(&click, wait.stale()).unwrap().unwrap();
        assert_eq!(stale["frame"], widgets::generation());
        assert_eq!(stale["kind"], "stale_frame");
        assert!(check_frame(&["set", "s", "0.5", "--if-frame"], false).is_err());
        assert!(check_frame(&["click-at", "9", "2", "--if-frame=-1"], false).is_err());
    }

    #[test]
    fn a_stalled_frame_cannot_deliver_expired_or_disconnected_clicks() {
        let mut wait = UiWait::default();
        let (reply, replies) = std::sync::mpsc::channel();
        wait.waiting.push((
            Instant::now(),
            Request::new("click old".into(), reply.clone()),
        ));
        let disconnected = Request::new("click lost".into(), reply);
        disconnected.cancelled.store(true, Ordering::Relaxed);
        wait.waiting
            .push((Instant::now() + Duration::from_secs(10), disconnected));
        assert!(wait.ready().is_empty());
        let reply: Value = serde_json::from_str(&replies.try_recv().unwrap()).unwrap();
        assert_eq!(reply["kind"], "timeout");
        widgets::end_frame(1);
        assert!(wait.ready().is_empty());
        assert!(replies.try_recv().is_err());
    }
}
