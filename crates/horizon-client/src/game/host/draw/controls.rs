//! Retained mod controls draw on the same batch, focus collection and narration frame as stock.
use super::*;
use horizon_client::hud::rgba;
use horizon_client::text::Text as EngineText;
use horizon_client::ui;
use horizon_client::widgets::{self, ControlTag, Kind, ListKind, Narratable, Row};

fn drawable([x, y, w, h]: [f32; 4]) -> bool {
    w > 0.0 && h > 0.0 && [x, y, x + w, y + h].iter().all(|n| n.is_finite())
}

/// One call draws and names its own registration. Keep this mark local to that call
/// so the next listener can never relabel or suppress an earlier listener's controls.
struct Registration {
    mark: (usize, usize),
    narration: usize,
}

impl Registration {
    fn start() -> Self {
        Self {
            mark: widgets::frame_mark(),
            narration: widgets::narratables_mark(),
        }
    }

    fn finish(
        self,
        draw: &GameDrawContext<'_, '_>,
        rect: [f32; 4],
        caption: impl FnOnce() -> String,
        kind: Kind,
        role: ScreenControlKind,
        state: Option<WidgetState>,
    ) {
        let visible = draw.clips.visible_rect(rect);
        let snapshot_only = !draw.visible(rect);
        if snapshot_only {
            widgets::discard_control(self.mark, self.narration);
            if !drawable(visible) {
                return;
            }
        }
        let Some(state) = state else { return };
        let row = match role {
            ScreenControlKind::ListRow { index, .. } => Some(index),
            _ => None,
        };
        let owner = mod_api::content::crash::current_native_mod();
        let key = widgets::key_of(&(
            owner,
            state.group,
            state.id,
            std::mem::discriminant(&role),
            row,
        ));
        let focused = state.active && state.focused;
        if widgets::narratables_mark() > self.narration {
            widgets::last_narratable(|item| {
                item.key = key;
                item.focused = focused;
                item.hovered = Some(state.hovered);
                if let widgets::What::EditBox { active, .. } = &mut item.what {
                    *active = state.active;
                }
            });
        }
        let label = (widgets::frame_mark().0 == self.mark.0).then(caption);
        widgets::tag_control(
            self.mark,
            rect,
            label.as_deref().unwrap_or_default(),
            kind,
            state.active,
            focused,
            ControlTag {
                key,
                kind: role,
                visible,
                snapshot_only,
            },
        );
    }
}

impl GameDrawContext<'_, '_> {
    fn visible(&self, [x, y, w, h]: [f32; 4]) -> bool {
        self.clips.contains([x + w / 2.0, y + h / 2.0])
    }

    pub(super) fn button(
        &mut self,
        rect: [f32; 4],
        label: &Text,
        active: bool,
        highlighted: bool,
        sprites: Option<&ButtonSprites>,
        state: Option<WidgetState>,
    ) -> Result<(), mod_api::text::TextFormError> {
        let label = label.try_into_engine(&())?;
        let rect = self.translated_rect(rect);
        let registration = Registration::start();
        self.game
            .native_widget_button(self.surface, rect, &label, active, highlighted, sprites);
        registration.finish(
            self,
            rect,
            || label.plain(),
            Kind::Button,
            ScreenControlKind::Button,
            state,
        );
        Ok(())
    }

    pub(super) fn field(
        &mut self,
        field: &TextFieldView,
        state: Option<WidgetState>,
    ) -> TextFieldLayout {
        let rect = self.translated_rect(field.rect);
        let inside =
            state.is_none_or(|s| s.active) && self.clips.contains(self.game.cursor.pixel().into());
        let registration = Registration::start();
        let layout = self
            .game
            .native_widget_text_field(self.surface, field, rect, inside);
        registration.finish(
            self,
            rect,
            || field.message.clone(),
            Kind::Field,
            ScreenControlKind::Field,
            state,
        );
        layout
    }

    pub(super) fn label(
        &mut self,
        rect: [f32; 4],
        label: &EngineText,
        layout: LabelLayout,
        argb: u32,
    ) {
        if !drawable(rect) || argb >> 24 == 0 {
            return;
        }
        let [x, y, w, h] = rect;
        let [a, r, g, b] = argb.to_be_bytes();
        let color = rgba(r, g, b, a);
        let atlas = &self.game.gui.atlas;
        let top = y + ((h - 8.0) / 2.0).floor();
        let start = self.surface.vertices.len();
        match layout {
            LabelLayout::Wrap => {
                for (i, line) in self.game.text_split(label, w as i32).iter().enumerate() {
                    let top = y + i as f32 * 9.0;
                    if top >= y + h {
                        break;
                    }
                    self.surface.text_styled(atlas, line, x, top, color, true);
                }
            }
            LabelLayout::Scroll => {
                ui::scrolling_text(self.surface, atlas, label, x, x + w, y, y + h, top, color)
            }
            LabelLayout::Ellipsis => {
                let text = label.plain();
                let fit = horizon_client::graphics_style::fit(atlas, &text, w);
                if atlas.font.width(&fit) <= w {
                    self.surface.text(atlas, &fit, x, top, color, true);
                }
            }
            _ => return,
        }
        self.surface.clip_since(start, x, y, x + w, y + h);
        if self.visible(rect) {
            widgets::narratable(|| Narratable::text(label.plain(), rect));
        }
    }

    pub(super) fn control(
        &mut self,
        rect: [f32; 4],
        label: &EngineText,
        next: Option<&EngineText>,
        face: WidgetFace,
        state: WidgetState,
    ) {
        if !drawable(rect) {
            return;
        }
        let [x, y, w, h] = rect;
        let visible = self.visible(rect);
        let active = state.active;
        let hovered = visible && state.hovered;
        let focused = active && visible && state.focused;
        let lit = active && (focused || hovered);
        let atlas = &self.game.gui.atlas;
        let batch = &mut *self.surface;
        let registration = Registration::start();
        let color = if active {
            u32::MAX
        } else {
            rgba(160, 160, 160, 255)
        };
        let mut kind = Kind::Button;
        let role = match face {
            WidgetFace::Checkbox { checked } => {
                let sprite = match (checked, lit) {
                    (true, true) => "gui/sprites/widget/checkbox_selected_highlighted",
                    (true, false) => "gui/sprites/widget/checkbox_selected",
                    (false, true) => "gui/sprites/widget/checkbox_highlighted",
                    (false, false) => "gui/sprites/widget/checkbox",
                };
                let size = 17.0_f32.min(w).min(h);
                ui::blit_sprite(
                    batch,
                    atlas,
                    sprite,
                    x,
                    y + ((h - size) / 2.0).floor(),
                    size,
                    size,
                    color,
                );
                if w > size + 4.0 {
                    ui::scrolling_text(
                        batch,
                        atlas,
                        label,
                        x + size + 4.0,
                        x + w,
                        y,
                        y + h,
                        y + ((h - 8.0) / 2.0).floor(),
                        color,
                    );
                }
                widgets::widget_cursor(hovered, active);
                widgets::narratable(|| Narratable::checkbox(label.plain(), checked, rect, active));
                ScreenControlKind::Checkbox { checked }
            }
            WidgetFace::Cycle { index, count } if index < count => {
                ui::button_as(batch, atlas, x, y, w, h, label, active, lit, |rect| {
                    Narratable::cycle(
                        label.plain(),
                        next.map(EngineText::plain).unwrap_or_default(),
                        rect,
                        active,
                    )
                });
                ScreenControlKind::Cycle { index, count }
            }
            WidgetFace::Icon => {
                ui::button_as(
                    batch,
                    atlas,
                    x,
                    y,
                    w,
                    h,
                    &EngineText::literal(""),
                    active,
                    lit,
                    |rect| Narratable::button(label.plain(), rect, active),
                );
                ScreenControlKind::Icon
            }
            WidgetFace::Slider {
                value,
                editing,
                dragging,
            } if w > 8.0 && h == 20.0 && value.is_finite() => {
                let value = value.clamp(0.0, 1.0);
                ui::slider_ext(
                    batch, atlas, x, y, w, label, value, hovered, focused, editing, active,
                    dragging, None,
                );
                widgets::slider_cursor(hovered, active, dragging);
                let track = [x + 4.0, w - 8.0];
                kind = Kind::Slider { value, track };
                ScreenControlKind::Slider { value, track }
            }
            WidgetFace::Row {
                index,
                count,
                selected,
            } if index < count => {
                if selected || lit {
                    batch.fill(
                        atlas,
                        x,
                        y,
                        w,
                        h,
                        if lit { color } else { rgba(128, 128, 128, 255) },
                    );
                    if w > 2.0 && h > 2.0 {
                        batch.fill(
                            atlas,
                            x + 1.0,
                            y + 1.0,
                            w - 2.0,
                            h - 2.0,
                            rgba(0, 0, 0, 255),
                        );
                    }
                }
                if w > 4.0 {
                    ui::scrolling_text(
                        batch,
                        atlas,
                        label,
                        x + 2.0,
                        x + w - 2.0,
                        y,
                        y + h,
                        y + ((h - 8.0) / 2.0).floor(),
                        color,
                    );
                }
                kind = Kind::Row;
                if active {
                    widgets::target_as(rect, kind);
                    widgets::narratable(|| {
                        let entry = || Row::new(index, label.plain());
                        Narratable::list(
                            ListKind::Object,
                            count,
                            hovered.then(entry),
                            (selected || focused || widgets::narration_focused(rect)).then(entry),
                            rect,
                        )
                    });
                }
                widgets::widget_cursor(hovered, active);
                ScreenControlKind::ListRow {
                    index,
                    count,
                    selected,
                }
            }
            WidgetFace::Panel { amount, max } | WidgetFace::Scrollbar { amount, max }
                if w > 6.0 && h > 8.0 && amount.is_finite() && max.is_finite() && max >= 0.0 =>
            {
                let amount = amount.clamp(0.0, max);
                if max > 0.0 {
                    ui::scrollbar_sprites(batch, atlas, x + w - 6.0, y, y + h, h + max, amount);
                    if visible && active {
                        widgets::scroll_area(rect, amount, max);
                    }
                }
                if matches!(face, WidgetFace::Scrollbar { .. }) {
                    return;
                }
                if focused {
                    batch.fill(atlas, x, y, w, 1.0, color);
                }
                widgets::narratable(|| Narratable::named(label.plain(), rect, active));
                ScreenControlKind::Panel { amount, max }
            }
            _ => return,
        };
        registration.finish(self, rect, || label.plain(), kind, role, Some(state));
    }
}
