use super::*;
use crate::game::screen_build::DrawnScreenWidgets;

/// Screen widget collection and drawing: the game draws the buttons a mod adds in
/// `screen_widgets` over the open screen and routes their clicks to the owning mod.
impl Game<'_> {
    /// Buttons a mod adds to `screen`, the open vanilla or title screen.
    pub(in crate::game) fn native_screen_widgets(
        &self,
        screen: &ScreenView<'_>,
        widgets: &mut Vec<Answered<ScreenWidget>>,
    ) {
        self.fire_screen_widgets(screen, widgets);
    }

    /// Collects the widgets mods add to `screen`, dropping malformed rectangles.
    fn screen_mod_widgets(&self, screen: &ScreenView<'_>) -> Vec<Answered<ScreenWidget>> {
        if !mod_api::__private::listened(mod_api::HookId::ScreenWidgets) {
            return Vec::new();
        }
        let mut widgets = Vec::new();
        self.native_screen_widgets(screen, &mut widgets);
        widgets.retain(|w| {
            w.answer.rect.iter().all(|v| v.is_finite())
                && w.answer.rect[2] > 0.0
                && w.answer.rect[3] > 0.0
        });
        widgets
    }

    /// Draws the widgets mods add to `screen` over it, highlighting the one under the mouse.
    pub(super) fn draw_screen_widgets(&self, draw: &mut HudBatch, screen: &ScreenView<'_>) {
        let [mx, my] = screen.mouse;
        let mut context = crate::game::host::draw::GameDrawContext::new(self, draw);
        let mut widgets = self.screen_mod_widgets(screen);
        widgets.retain(|widget| {
            let [x, y, width, height] = widget.answer.rect;
            let highlighted =
                widget.answer.active && mx >= x && my >= y && mx < x + width && my < y + height;
            let mark = horizon_client::widgets::frame_mark();
            if mod_api::DrawContext::widget_button(
                &mut context,
                widget.answer.rect,
                &widget.answer.label,
                widget.answer.active,
                highlighted,
            )
            .is_err()
            {
                return false;
            }
            if mod_api::__private::listened(mod_api::HookId::ScreenControls) {
                use horizon_client::widgets::{self, ControlTag, Kind};
                widgets::tag_control(
                    mark,
                    widget.answer.rect,
                    "",
                    Kind::Button,
                    widget.answer.active,
                    false,
                    ControlTag {
                        key: widgets::key_of(&(widget.mod_id, &widget.answer.id)),
                        kind: mod_api::ScreenControlKind::Button,
                        visible: widget.answer.rect,
                        snapshot_only: false,
                    },
                );
            }
            true
        });
        let drawn = (!widgets.is_empty()).then(|| DrawnScreenWidgets {
            id: screen.id,
            menu: screen.menu.map(str::to_owned),
            menu_generation: self.remote.as_ref().map(|remote| remote.menu.generation),
            rect: screen.rect,
            widgets,
        });
        self.screen_state.build.drawn_widgets.replace(drawn);
    }

    /// Routes a left press to the topmost active button actually drawn on this screen.
    pub(in crate::game) fn click_screen_widget(
        &self,
        screen: &ScreenView<'_>,
        button: i32,
    ) -> bool {
        if button != 0 || !mod_api::__private::listened(mod_api::HookId::ScreenWidgetClick) {
            return false;
        }
        let [mx, my] = screen.mouse;
        let target = self.screen_state.build.drawn_widgets.borrow();
        let menu_generation = self.remote.as_ref().map(|remote| remote.menu.generation);
        let Some(drawn) = target.as_ref().filter(|drawn| {
            drawn.id == screen.id
                && drawn.menu.as_deref() == screen.menu
                && drawn.menu_generation == menu_generation
                && drawn.rect == screen.rect
        }) else {
            return false;
        };
        let widget = drawn.widgets.iter().rev().find(|widget| {
            let [x, y, width, height] = widget.answer.rect;
            widget.answer.active && mx >= x && my >= y && mx < x + width && my < y + height
        });
        let Some((owner, id)) = widget.map(|widget| (widget.mod_id, widget.answer.id.clone()))
        else {
            return false;
        };
        drop(target);
        let mut handled = None;
        self.native_screen_widget_click(screen, owner, &id, &mut handled);
        handled.is_some_and(|answer| answer.answer)
    }

    pub(in crate::game) fn press_screen_widget(&mut self) -> bool {
        let handled = self
            .screen_view_now()
            .is_some_and(|screen| self.click_screen_widget(&screen, 0));
        if handled && matches!(self.screen, Screen::Inventory | Screen::Creative) {
            self.inv_clicks.skip_release();
        }
        handled
    }
}
