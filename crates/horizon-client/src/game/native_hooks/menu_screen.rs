use super::*;

impl Game<'_> {
    /// The menu type's client layout when the open has no matching mod block.
    pub(in crate::game) fn native_menu_screen(&self, call: mod_api::__private::MenuScreenCall<'_>) {
        self.fire_menu_screen(call);
    }

    pub(in crate::game) fn native_menu_screen_draw(
        &self,
        menu: &str,
        data: &[i32],
        draw: &mut HudBatch,
        origin: [f32; 2],
    ) {
        self.fire_menu_screen_draw(menu, data, draw, origin);
    }

    pub(in crate::game) fn native_menu_screen_click(
        &self,
        menu: &str,
        data: &[i32],
        at: [f32; 2],
        right: bool,
        button: &mut Option<i32>,
    ) {
        self.fire_menu_screen_click(menu, data, at, right, button);
    }

    pub(in crate::game) fn native_menu_screen_tooltip(
        &self,
        menu: &str,
        data: &[i32],
        at: [f32; 2],
        lines: &mut Vec<String>,
    ) {
        self.fire_menu_screen_tooltip(menu, data, at, lines);
    }

    /// Only the owner of the shown layout can claim a press outside its slots.
    pub(in crate::game) fn native_screen_button(
        &self,
        batch: &HudBatch,
        right: bool,
    ) -> Option<i32> {
        let screen = self.shown_native_screen()?;
        let (x, y) = self.cursor.input();
        if self.slot_at(batch, x, y).is_some() {
            return None;
        }
        let mut button = None;
        if screen.block.is_some() {
            let (block, data, at) = self.native_screen_at()?;
            self.native_screen_click(&block, &data, at, right, &mut button);
        } else {
            let menu = self.remote_menu_type()?;
            let at = self.native_screen_cursor(batch);
            self.native_menu_screen_click(menu, &screen.data, at, right, &mut button);
        }
        button
    }

    pub(in crate::game) fn native_screen_tooltip_lines(&self, batch: &HudBatch) -> Vec<String> {
        let mut lines = Vec::new();
        let Some(screen) = self.shown_native_screen() else {
            return lines;
        };
        // An empty slot can have a hint, but an item's own tooltip takes priority.
        let (x, y) = self.cursor.pixel();
        let slot = self.slot_at(batch, x, y);
        if slot.is_some_and(|i| self.slot_view(i).is_some()) {
            return lines;
        }
        let at = self.native_screen_cursor(batch);
        if let Some(block) = &screen.block {
            self.native_screen_tooltip(block, &screen.data, at, &mut lines);
        } else if let Some(menu) = self.remote_menu_type() {
            self.native_menu_screen_tooltip(menu, &screen.data, at, &mut lines);
        }
        lines
    }
}
