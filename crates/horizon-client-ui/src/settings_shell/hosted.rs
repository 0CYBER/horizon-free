impl<S: Screen + Default> Hosted for Shell<S> {
    fn open(&mut self) {
        *self = Self::default();
    }
    fn discard_draw(&mut self) {
        self.frame_draw = None;
    }
    fn draw_background(
        &mut self,
        s: &Settings,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        in_world: bool,
        waiting: Option<Capture>,
    ) {
        self.frame_draw = None;
        self.waiting = waiting;
        self.keep(s);
        let size = (batch.width, batch.height);
        let opened = self.focus_next.take();
        if let Some(row) = opened {
            let view = self.view(s, size);
            let target = self
                .focusables(&view, false)
                .into_iter()
                .find(|(target, _)| *target == Target::Row(row));
            if let Some(target) = target {
                self.keyed = true;
                self.focus_on(target, &view);
            }
        }
        let view = self.view(s, size);
        if let Some(row) = self.unfold.take() {
            self.show_attached(&view, row);
        }
        // Where it is now the list has scrolled to it.
        if let Some(row) = opened {
            self.focus_opened = self
                .focusables(&view, false)
                .into_iter()
                .find(|(target, _)| *target == Target::Row(row))
                .map(|(_, rect)| (row, rect));
        }
        let cols = view.cols;
        backdrop(batch, atlas, in_world);
        style::sheet(batch, atlas, cols.plate);
        style::sheet(batch, atlas, cols.dock);
        self.frame_draw = Some(view);
    }
    fn draw_contents(&mut self, batch: &mut HudBatch, atlas: &HudAtlas, cursor: (f32, f32)) {
        let view = self
            .frame_draw
            .take()
            .expect("shell background before contents");
        let cols = view.cols;
        let current = self.current(&view);
        self::mark(batch, atlas, &cols, &lang::get(self.screen.title()));
        let pages = self.page_list(&view, Some(atlas));
        let clock = crate::hud_kit::motion::Clock::new(
            std::time::Instant::now(),
            crate::random_source::still(),
        );
        self.draw_pages(batch, atlas, &view, &pages, cursor, clock);
        side_lines(batch, atlas, &cols, pages.used, &self.screen.side());
        self.drawn = Some(pages);
        let focused = self.focus == Some(Target::Search);
        search_field(&mut self.search, batch, atlas, &cols, cursor, focused);
        let query = self.search.value.trim();
        let heading = if query.is_empty() {
            current.map(|page| view.page_name(page)).unwrap_or_default()
        } else {
            lang::get("Results for \"%s\"").replace("%s", query)
        };
        self::plate(batch, atlas, &cols, &heading);
        let over_list = cursor.1 >= cols.top && cursor.1 < cols.bottom;
        let mut described = None;
        let mut waiting = None;
        let mut choice = None;
        let mut drawn_segments = Vec::new();
        self::list(
            batch,
            atlas,
            &cols,
            &view.lines,
            self.scroll.amount,
            |page| view.page_name(page),
            |batch, i, y| {
                let row = &view.rows[i];
                let [rx, ry, rw, rh] = row_rect(row, &cols, y);
                let hover = over_list && ui::hovered(cursor, rx, ry, rw, rh);
                let focused = self.shows_focus(Target::Row(row.id))
                    || self.shows_focus(Target::Reset(row.id));
                // A wait is what the strip says; then the pointer's row wins over the keyboard's.
                if self.waits(row) {
                    waiting = Some(i);
                }
                if hover || self.dragging == Some(row.id) || (focused && described.is_none()) {
                    described = Some(i);
                }
                let pointer = over_list.then_some(cursor);
                let rects = segment_rects(row, atlas, &cols, y);
                if let (Some(segments), Some(rects)) = (&row.segments, &rects) {
                    let mut choices = segments.choices.iter().zip(rects);
                    choice = choices
                        .find(|&(_, &r)| row.live && at_rect(pointer, r))
                        .map(|(c, _)| c.1.clone());
                }
                self.draw_row(batch, atlas, &cols, row, y, pointer, rects.as_deref());
                drawn_segments.extend(rects.map(|rects| (row.id, rects)));
            },
        );
        self.drawn_segments = drawn_segments;
        scroller(batch, atlas, &cols, view.content, self.scroll.amount);
        if let Some((_, row)) = self.first_row(&view) {
            crate::widgets::focus_link(cols.search(), true, row);
        }
        let choice = choice.as_deref().filter(|_| waiting.is_none());
        self.draw_dock(batch, atlas, &view, waiting.or(described), choice, current);
        // Undo and Apply, over Done, only once there is something for them to do. A controller's
        // X presses Apply where there is one, else Undo.
        for (target, rect) in self.foot(&cols) {
            use crate::widgets::Action as Declared;
            let (label, declared, primary) = match target {
                Target::Undo => (UNDO, (!self.pending).then_some(Declared::Apply), false),
                Target::Apply => (APPLY, Some(Declared::Apply), true),
                _ => (DONE, Some(Declared::Done), true),
            };
            let label = Text::literal(lang::get(label));
            let flags = (self.shows_focus(target), primary);
            let room = match declared {
                Some(declared) => {
                    crate::widgets::declare_action(declared, rect, true);
                    crate::widgets::action_glyph_room()
                }
                None => 0.0,
            };
            foot_button(batch, atlas, rect, &label, cursor, flags, room);
        }
    }
    fn click(
        &mut self,
        s: &mut Settings,
        (x, y): (f32, f32),
        size: (f32, f32),
        drag: bool,
        right: bool,
        shift: bool,
    ) -> Vec<Output> {
        self.keep(s);
        // A click of its own: the focus a page opened on is the mouse's now.
        if !drag {
            self.focus_opened = None;
        }
        let view = self.view(s, size);
        let cols = view.cols;
        let at = |[rx, ry, rw, rh]: [f32; 4]| ui::hovered((x, y), rx, ry, rw, rh);
        if !drag {
            self.keyed = false;
            // A press anywhere ends typing; one on a colour's code starts it.
            self.entry = None;
        }
        if drag {
            if self.scroll.held() && !cols.scrolls() {
                self.scroll.release();
            }
            if self.scroll.held() {
                self.picked = None;
                self.scroll.drag(y, cols.top, cols.bottom, view.content);
                return Vec::new();
            }
            if let Some(row) = self.dragging {
                let field = self.placed(&view).find(|(r, _)| r.id == row);
                if let Some((_, row_y)) =
                    field.filter(|(r, _)| matches!(r.value, Value::Field { .. }))
                {
                    let at = field_at(field_rect(&cols, row_y), (x, y));
                    self.screen.slide_field(s, row, at);
                    self.did(&[DRAGGED]);
                    return vec![DRAGGED];
                }
                let mut position = cols.slider_at(x);
                if self.touch_relative_drag {
                    position = (position - self.touch_grab.unwrap_or(0.0)).clamp(0.0, 1.0);
                }
                self.screen.slide(s, row, position);
                self.did(&[DRAGGED]);
                return vec![DRAGGED];
            }
            return Vec::new();
        }
        // The right button presses nothing, as on vanilla's `CycleButton`.
        if right {
            return Vec::new();
        }
        if cols.scrolls()
            && self
                .scroll
                .press((x, y), cols.bar_x(), cols.top, cols.bottom, view.content)
        {
            return Vec::new();
        }
        if at(cols.search()) {
            if !self.search.value.is_empty() && at(cols.clear()) {
                self.search.set_value("");
                self.searched();
                return vec![CLICK];
            }
            self.focus = Some(Target::Search);
            self.search.reset_blink();
            self.search.move_cursor_to_end(false);
            return Vec::new();
        }
        if self.focus == Some(Target::Search) {
            self.focus = None;
        }
        for (target, rect) in self.foot(&cols) {
            if !at(rect) {
                continue;
            }
            return match target {
                // Undo goes away with the change it undid, and Apply with the changes it applied.
                Target::Undo => {
                    self.focus = None;
                    self.undo(s)
                }
                Target::Apply => {
                    self.focus = None;
                    self.apply(s)
                }
                _ => {
                    self.focus = Some(Target::Done);
                    vec![CLICK, Output::Done]
                }
            };
        }
        for (page, rect, _) in self.places(&view).places {
            if at(rect) && self.has(page, &view) {
                self.focus = Some(Target::Page(page));
                self.pick(page, &view);
                return vec![CLICK];
            }
        }
        let Some((row, row_y)) = self.row_at(&view, (x, y)).filter(|(row, _)| row.live) else {
            return Vec::new();
        };
        if let Value::Field { .. } = row.value {
            let rect = field_rect(&cols, row_y);
            if !at(rect) {
                return Vec::new();
            }
            self.dragging = Some(row.id);
            self.screen.slide_field(s, row.id, field_at(rect, (x, y)));
            self.did(&[DRAGGED]);
            return vec![DRAGGED];
        }
        self.focus = Some(Target::Row(row.id));
        if row.resets() && reset_of(row, &cols, row_y).is_some_and(at) {
            return self.reset(s, row.id);
        }
        // A choice of the row's own; its value shown after them ("Custom") does nothing.
        let drawn = self.drawn_segments.iter().find(|(id, _)| *id == row.id);
        if let Some(segments) = &row.segments
            && let Some(index) = drawn.and_then(|(_, rects)| rects.iter().position(|&r| at(r)))
        {
            if index >= segments.choices.len() {
                return Vec::new();
            }
            let mut outputs = vec![CLICK];
            outputs.extend(self.screen.pick(s, row.id, index));
            self.did(&outputs);
            return outputs;
        }
        if let Value::Colour { text, .. } = &row.value
            && at(code_rect(&cols, row_y))
        {
            self.enter(row.id, text);
            return vec![CLICK];
        }
        // A press on the track sets the value there; on the name, only focuses.
        let track = cols.on_slider(x).then(|| cols.slider_at(x));
        self.activate(s, row, shift, track, self.clicks_step)
    }
    fn opened_focus(&self) -> Option<[f32; 4]> {
        self.focus_opened.map(|(_, rect)| rect)
    }
    fn clear_opened_focus(&mut self) {
        self.focus_opened = None;
    }
    fn clicks_step(&mut self, on: bool) {
        self.clicks_step = on;
    }
    fn touch_relative_drag(&mut self, on: bool) {
        self.touch_relative_drag = on;
    }
    fn release(&mut self) -> Option<Vec<Output>> {
        self.scroll.release();
        self.touch_grab = None;
        self.dragging.take()?;
        Some(self.screen.slider_released())
    }
    fn reveal(&mut self, s: &Settings, size: (f32, f32), [x, y, w, h]: [f32; 4]) -> Option<f32> {
        let view = self.view(s, size);
        let cols = &view.cols;
        let middle = (x + w / 2.0, y + h / 2.0);
        let (_, row_y) = self.placed(&view).find(|&(_, ry)| {
            let [rx, ry, rw, rh] = cols.row(ry);
            ui::hovered(middle, rx, ry, rw, rh)
        })?;
        let before = self.scroll.amount;
        scroll_into_view(&mut self.scroll, cols.row(row_y), cols, view.content);
        let moved = before - self.scroll.amount;
        (moved != 0.0).then(|| {
            self.picked = None;
            moved
        })
    }
    fn wheel(
        &mut self,
        s: &mut Settings,
        size: (f32, f32),
        at: (f32, f32),
        amount: f32,
    ) -> Vec<Output> {
        if amount != 0.0 && s.extras.wheel_cycles_settings {
            let view = self.view(s, size);
            if let Some((row, _)) = self.row_at(&view, at).filter(|(row, _)| row.live)
                && let Some(outputs) = self.screen.wheel_step(s, row.id, amount > 0.0)
            {
                self.did(&outputs);
                return outputs;
            }
        }
        self.scroll(s, size, amount);
        Vec::new()
    }
    fn scroll(&mut self, s: &Settings, size: (f32, f32), amount: f32) {
        let view = self.view(s, size);
        let cols = &view.cols;
        self.picked = None;
        self.scroll
            .wheel(amount, SCROLL_RATE, cols.top, cols.bottom, view.content);
    }
    fn key(
        &mut self,
        s: &mut Settings,
        key: winit::keyboard::KeyCode,
        text: Option<&str>,
        shift: bool,
        size: (f32, f32),
    ) -> Vec<Output> {
        use winit::keyboard::KeyCode as K;
        self.keep(s);
        if let Some(entry) = &mut self.entry {
            match key {
                // Ends typing, and only that.
                K::Escape | K::Enter | K::NumpadEnter => {
                    self.entry = None;
                    return Vec::new();
                }
                K::Tab | K::ArrowUp | K::ArrowDown => self.entry = None,
                _ => {
                    if entry.edit.key(key, false, shift) {
                        entry.typed = true;
                    } else if let Some(text) = text {
                        let typed: String = text.chars().filter(|c| !c.is_control()).collect();
                        self.type_text(&typed);
                    }
                    return self.take_typed(s);
                }
            }
        }
        if key == K::Escape {
            self.can_change_value = false;
            // Back out of a page a link opened, then out of the screen.
            if let Some(from) = self.path.pop() {
                self.page = Some(from);
                self.scroll.amount = 0.0;
                self.focus = None;
                return Vec::new();
            }
            return vec![Output::Done];
        }
        if self.typing() && !matches!(key, K::Tab | K::ArrowDown | K::Enter | K::NumpadEnter) {
            let before = self.search.value.clone();
            if !self.search.key(key, false, shift)
                && let Some(t) = text
            {
                let typed: String = t.chars().filter(|c| !c.is_control()).collect();
                self.type_text(&typed);
            }
            if self.search.value != before {
                self.searched();
            }
            return Vec::new();
        }
        let view = self.view(s, size);
        let focusables = self.focusables(&view, key != K::Tab);
        let current = self
            .focus
            .and_then(|f| focusables.iter().position(|&(t, _)| t == f));
        if key == K::Tab {
            let next = tab_step(focusables.len(), current, shift);
            self.keyed = true;
            self.focus_on(focusables[next], &view);
            return Vec::new();
        }
        if key == K::ArrowDown
            && self.focus == Some(Target::Search)
            && let Some(first) = self.first_row(&view)
        {
            self.keyed = true;
            self.focus_on(first, &view);
            return Vec::new();
        }
        let focused = view
            .rows
            .iter()
            .find(|r| Some(Target::Row(r.id)) == self.focus);
        if matches!(key, K::ArrowLeft | K::ArrowRight)
            && self.can_change_value
            && let Some(row) = focused
            && row.live
            && let Value::Slider {
                position, steps, ..
            } = row.value
        {
            let width = view.cols.slider().1 + 8.0;
            let next = slider_step(position, steps, width, key == K::ArrowRight);
            self.screen.slide(s, row.id, next);
            self.did(&[DRAGGED]);
            let mut outputs = vec![DRAGGED];
            outputs.extend(self.screen.slider_released());
            return outputs;
        }
        // A choice's `<` `>`: Left steps it back and Right on, as a Shift press and a press.
        if matches!(key, K::ArrowLeft | K::ArrowRight)
            && let Some(row) = focused
            && row.live
            && matches!(row.value, Value::Choice(_))
        {
            return self.activate(s, row, key == K::ArrowLeft, None, true);
        }
        if matches!(
            key,
            K::ArrowUp | K::ArrowDown | K::ArrowLeft | K::ArrowRight
        ) {
            let is_row = |t| matches!(t, Target::Row(_));
            if let Some(next) = arrow_step(&focusables, current, key, &view.cols, is_row) {
                self.keyed = true;
                self.focus_on(focusables[next], &view);
                self.can_change_value = false;
            }
            return Vec::new();
        }
        // Typing a code's first character on a focused colour starts it.
        if let Some(row) = focused
            && row.live
            && let Value::Colour { text: code, .. } = &row.value
            && let Some(typed) = text
            && typed.chars().all(|c| c == '#' || c.is_ascii_hexdigit())
            && !typed.is_empty()
        {
            self.enter(row.id, code);
            self.type_text(typed);
            return self.take_typed(s);
        }
        if !matches!(key, K::Space | K::Enter | K::NumpadEnter) {
            return Vec::new();
        }
        match self.focus {
            Some(Target::Page(page)) => {
                self.pick(page, &view);
                vec![CLICK]
            }
            Some(Target::Row(_)) => match focused {
                // A row greyed out while focused does nothing.
                Some(row) if !row.live => Vec::new(),
                Some(Row {
                    value: Value::Slider { .. },
                    ..
                }) => {
                    self.can_change_value = !self.can_change_value;
                    Vec::new()
                }
                Some(row) => self.activate(s, row, shift, None, false),
                None => Vec::new(),
            },
            Some(Target::Reset(row)) => self.reset(s, row),
            Some(Target::Undo) => {
                // Undo goes away with the change it undid: Done has the focus.
                self.focus = Some(Target::Done);
                self.undo(s)
            }
            Some(Target::Apply) => {
                self.focus = Some(Target::Done);
                self.apply(s)
            }
            Some(Target::Done) => vec![CLICK, Output::Done],
            Some(Target::Search) | None => Vec::new(),
        }
    }
    fn typing(&self) -> bool {
        self.entry.is_some() || self.focus == Some(Target::Search)
    }
    fn blur_search(&mut self) {
        self.entry = None;
        if self.typing() {
            self.focus = None;
        }
    }
    fn take_typed(&mut self, s: &mut Settings) -> Vec<Output> {
        let Some(entry) = self.entry.as_mut().filter(|entry| entry.typed) else {
            return Vec::new();
        };
        entry.typed = false;
        let outputs = self.screen.entered(s, entry.row, &entry.edit.value);
        self.did(&outputs);
        outputs
    }
    fn type_text(&mut self, text: &str) {
        if let Some(entry) = &mut self.entry {
            entry.edit.insert_text(text);
            entry.typed = true;
        } else if !text.is_empty() {
            self.search.insert_text(text);
            self.searched();
        }
    }
    fn shortcut(
        &mut self,
        shortcut: crate::clipboard::EditShortcut,
        clipboard: &mut dyn crate::clipboard::Clipboard,
    ) -> bool {
        if !self.typing() {
            return false;
        }
        if let Some(entry) = &mut self.entry {
            entry.typed |= entry.edit.shortcut(shortcut, clipboard);
            return true;
        }
        let before = self.search.value.clone();
        self.search.shortcut(shortcut, clipboard);
        if self.search.value != before {
            self.searched();
        }
        // Whatever it did: the key is the field's, not something to type.
        true
    }
}

#[cfg(test)]
impl<S: Screen> Shell<S> {
    /// A point on `row`'s colour code, scrolled into view.
    pub(crate) fn code_at(&mut self, s: &Settings, size: (f32, f32), row: S::Row) -> (f32, f32) {
        self.point_at(s, size, row);
        let view = self.view(s, size);
        let y = self.placed(&view).find(|(r, _)| r.id == row).unwrap().1;
        let [x, y, w, h] = code_rect(&view.cols, y);
        (x + w / 2.0, y + h / 2.0)
    }
    /// A point on `row`, scrolled into view.
    pub(crate) fn point_at(&mut self, s: &Settings, size: (f32, f32), row: S::Row) -> (f32, f32) {
        let view = self.view(s, size);
        let place = |shell: &Self, view| {
            let mut placed = shell.placed(view);
            placed.find(|(r, _)| r.id == row).map(|(_, y)| y).unwrap()
        };
        let rect = view.cols.row(place(self, &view));
        scroll_into_view(&mut self.scroll, rect, &view.cols, view.content);
        (
            view.cols.list_x + 4.0,
            place(self, &view) + style::ROW / 2.0,
        )
    }
    pub(crate) fn scroll_amount(&self) -> f32 {
        self.scroll.amount
    }
    /// What the shell's own focus is on.
    pub(crate) fn focused(&self) -> Option<Target<S::Page, S::Row>> {
        self.focus
    }
    /// Put the focus there, as a key would.
    pub(crate) fn set_focus(&mut self, focus: Option<Target<S::Page, S::Row>>) {
        self.focus = focus;
        self.keyed = true;
    }
    /// Left and Right move the focused slider.
    pub(crate) fn changes_value(&self) -> bool {
        self.can_change_value
    }
    /// Undo shows: the screen changed something since it opened.
    pub(crate) fn changed(&self) -> bool {
        self.changed
    }
    /// The scrollbar is held.
    pub(crate) fn scroller_held(&self) -> bool {
        self.scroll.held()
    }
    /// What the search field holds now, set as typing would.
    pub(crate) fn set_search(&mut self, text: &str) {
        self.search.set_value(text);
        self.searched();
    }
    /// The page shown while nothing is searched, as opened or picked.
    pub(crate) fn open_page(&self) -> Option<S::Page> {
        self.page
    }
    /// The list's lines, in order, and its content's height.
    pub(crate) fn lines_at(
        &mut self,
        s: &Settings,
        size: (f32, f32),
    ) -> (Vec<Line<S::Page, usize>>, f32) {
        let view = self.view(s, size);
        (view.lines.clone(), view.content)
    }
    /// Each row of the list, in order, with its page.
    pub(crate) fn listed(&mut self, s: &Settings, size: (f32, f32)) -> Vec<(S::Page, S::Row)> {
        let view = self.view(s, size);
        let lines = view.lines.iter();
        lines
            .filter_map(|l| Some((l.page, view.rows[l.setting?].id)))
            .collect()
    }
    /// The page the plate is headed with.
    pub(crate) fn current_page(&mut self, s: &Settings, size: (f32, f32)) -> Option<S::Page> {
        let view = self.view(s, size);
        self.current(&view)
    }
    /// Whether `row` is all in the list's view now.
    pub(crate) fn in_view(&mut self, s: &Settings, size: (f32, f32), row: S::Row) -> bool {
        let view = self.view(s, size);
        let cols = view.cols;
        let mut placed = self.placed(&view);
        placed.any(|(r, y)| r.id == row && y >= cols.top && y + style::ROW <= cols.bottom)
    }
    /// Whether Tab reaches `row` now.
    pub(crate) fn tab_reaches(&mut self, s: &Settings, size: (f32, f32), row: S::Row) -> bool {
        let view = self.view(s, size);
        let focusables = self.focusables(&view, false);
        focusables.iter().any(|(t, _)| *t == Target::Row(row))
    }
    /// The names of the rows the list has now.
    pub(crate) fn row_names(&mut self, s: &Settings) -> Vec<String> {
        let view = self.view(s, (854.0, 480.0));
        view.rows.iter().map(|r| r.name.clone()).collect()
    }
    /// The captions of the rows the list has now, as the widget tree reads them.
    pub(crate) fn row_labels(&mut self, s: &Settings) -> Vec<String> {
        let view = self.view(s, (854.0, 480.0));
        let rows = view.rows.iter();
        rows.map(|r| r.label(r.value_text().as_deref())).collect()
    }
    /// The page list as last drawn: each place to pick a page.
    pub(crate) fn page_places(&self) -> Vec<(S::Page, [f32; 4], Part)> {
        self.drawn
            .as_ref()
            .map_or_else(Vec::new, |d| d.places.clone())
    }
    /// The collapsed row as last drawn, if the pages didn't fit: whether there is a page before
    /// and after the one it shows.
    pub(crate) fn strip_ends(&self) -> Option<(bool, bool)> {
        let strip = self.drawn.as_ref()?.strip.as_ref()?;
        Some((strip.0.has_prev, strip.0.has_next))
    }
    /// The page the page list lit, as last drawn.
    pub(crate) fn lit_page(&self) -> Option<S::Page> {
        self.drawn.as_ref()?.lit
    }
    /// The foot's buttons now, in order, with where they are.
    pub(crate) fn foot_at(
        &mut self,
        s: &Settings,
        size: (f32, f32),
    ) -> Vec<(Target<S::Page, S::Row>, [f32; 4])> {
        self.keep(s);
        let view = self.view(s, size);
        self.foot(&view.cols)
    }
}
