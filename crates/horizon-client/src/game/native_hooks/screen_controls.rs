use super::*;
use horizon_client::widgets::{self, Kind};
use mod_api::{ControlPresentation, ScreenControl, ScreenControlKind};
use std::collections::HashSet;

const MAX_DECORATIONS: usize = 64;

/// The screen's decorations are not part of its layout. A resize doesn't retire its ids.
#[derive(Default)]
pub(in crate::game) struct Presentations {
    instance: u64,
    screen: Option<(&'static str, Option<u64>)>,
    styles: HashMap<u64, ControlPresentation>,
}

impl Presentations {
    pub(in crate::game) fn close(&mut self) {
        if self.screen.take().is_some() {
            self.instance = self.instance.wrapping_add(1);
            self.styles.clear();
        }
    }

    fn open(&mut self, screen: &'static str, generation: Option<u64>) -> u64 {
        let identity = Some((screen, generation));
        if self.screen != identity {
            self.close();
            self.screen = identity;
        }
        self.instance
    }

    fn apply(&mut self, seen: &HashSet<u64>, changes: Vec<ControlPresentation>) {
        for change in changes {
            if !seen.contains(&change.id) {
                continue;
            }
            if change.tint.is_none() && change.outline.is_none() {
                self.styles.remove(&change.id);
            } else if self.styles.len() < MAX_DECORATIONS || self.styles.contains_key(&change.id) {
                self.styles.insert(change.id, change);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn presentation_refuses_unknown_and_excess_ids_but_allows_updates_and_removal() {
    let mut state = Presentations::default();
    let seen: HashSet<_> = (1..=65).collect();
    let outline = |id| {
        let mut style = ControlPresentation::new(id);
        style.outline = Some(0xff00_ff00);
        style
    };
    state.apply(&seen, (0..=65).map(outline).collect());
    assert!(!state.styles.contains_key(&0));
    assert_eq!(state.styles[&64].outline, Some(0xff00_ff00));
    assert!(!state.styles.contains_key(&65));
    let mut changed = outline(64);
    changed.tint = Some(0x20ff_0000);
    state.apply(
        &seen,
        vec![changed, ControlPresentation::new(1), outline(65)],
    );
    assert!(!state.styles.contains_key(&1));
    assert_eq!(state.styles[&64], changed);
    assert_eq!(state.styles[&65], outline(65));
}

fn kind(kind: Kind) -> ScreenControlKind {
    match kind {
        Kind::Button => ScreenControlKind::Button,
        Kind::Field => ScreenControlKind::Field,
        Kind::Slider { value, track } => ScreenControlKind::Slider { value, track },
        Kind::Row => ScreenControlKind::Row,
        Kind::Slot => ScreenControlKind::Slot,
        Kind::Tab(selected) => ScreenControlKind::Tab { selected },
    }
}

impl Game<'_> {
    pub(in crate::game) fn native_screen_controls(
        &self,
        screen: &ScreenView<'_>,
        controls: &[ScreenControl],
        presentation: &mut Vec<ControlPresentation>,
    ) {
        self.fire_screen_controls(screen, controls, presentation);
    }

    /// Run after all render listeners. Read the actual frame, not the previous screen's
    /// targets and not a second invocation of a mod's widget builder.
    pub(super) fn present_screen_controls(
        &self,
        draw: &mut HudBatch,
        screen: &ScreenView<'_>,
        canceled: bool,
    ) {
        if !mod_api::__private::listened(mod_api::HookId::ScreenControls) {
            return;
        }
        let state = &self.screen_state.build.presentations;
        let generation = screen
            .menu
            .and_then(|_| self.remote.as_ref().map(|r| r.menu.generation));
        let instance = state.borrow_mut().open(screen.id, generation);
        let menu = !canceled
            && screen.id == self.screen.id()
            && matches!(self.screen, Screen::Inventory | Screen::Creative);
        let mut extra = Vec::new();
        if menu {
            self.add_menu_focus_targets(draw, &mut extra);
        }
        let mut nodes = widgets::current_tree([draw.width, draw.height], &extra);
        if menu && nodes.iter().any(|node| node.kind == Kind::Slot) {
            self.add_slot_nodes(&mut nodes, self.inventory_origin(draw));
        }
        let mut controls = Vec::with_capacity(nodes.len());
        let mut seen = HashSet::with_capacity(nodes.len());
        let focus = self.pad_focus_rect();
        for node in nodes {
            let key = node.control.map_or_else(
                || widgets::key_of(&(node.kind.name(), &node.id)),
                |tag| tag.key,
            );
            let mut occurrence = 0usize;
            let id = loop {
                let id = widgets::key_of(&(instance, screen.id, key, occurrence));
                if seen.insert(id) {
                    break id;
                }
                occurrence += 1;
            };
            let role = node.control.map_or_else(|| kind(node.kind), |tag| tag.kind);
            let mut item = ScreenControl::new(id, node.id, role, node.rect);
            item.label = node.label;
            item.active = node.enabled;
            item.focused = item.active
                && (focus == Some(item.rect)
                    || (widgets::narrating() && widgets::narration_focused(item.rect))
                    || node.focused);
            if let Some(tag) = node.control {
                item.rect = tag.visible;
            }
            let [x, y, w, h] = item.rect;
            let [mx, my] = screen.mouse;
            item.hovered = (x..x + w).contains(&mx) && (y..y + h).contains(&my);
            controls.push(item);
        }
        let mut changes = Vec::new();
        self.native_screen_controls(screen, &controls, &mut changes);
        let mut state = state.borrow_mut();
        state.apply(&seen, changes);
        if state.styles.is_empty() {
            return;
        }
        for item in controls {
            let Some(style) = state.styles.get(&item.id) else {
                continue;
            };
            let [x, y, w, h] = item.rect;
            if let Some(color) = style.tint {
                let alpha = (color >> 24).min(64);
                self.native_fill(draw, item.rect, (color & 0x00ff_ffff) | (alpha << 24));
            }
            if let Some(color) = style.outline {
                if w <= 2.0 || h <= 2.0 {
                    self.native_fill(draw, item.rect, color);
                    continue;
                }
                for edge in [
                    [x, y, w, 1.0],
                    [x, y + h - 1.0, w, 1.0],
                    [x, y + 1.0, 1.0, h - 2.0],
                    [x + w - 1.0, y + 1.0, 1.0, h - 2.0],
                ] {
                    self.native_fill(draw, edge, color);
                }
            }
        }
    }
}
