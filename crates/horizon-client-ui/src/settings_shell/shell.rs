/// What the keyboard or a controller can focus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Target<P, R> {
    Row(R),
    /// A row's reset button.
    Reset(R),
    Page(P),
    Search,
    Undo,
    Apply,
    Done,
}

/// A page as the page list and the strip read it.
struct PageOf<P> {
    id: P,
    name: String,
    /// What it holds.
    about: String,
    /// A note shown above `about` in the warning colour.
    warning: Option<String>,
    listed: bool,
    heading: Option<String>,
}

/// A screen as this moment's settings describe it, laid out.
struct View<P, R> {
    cols: Columns,
    /// Every page.
    pages: Vec<PageOf<P>>,
    rows: Vec<Row<R>>,
    /// The list; a line's setting is an index into `rows`.
    lines: Vec<Line<P, usize>>,
    content: f32,
}

impl<P: PartialEq, R> View<P, R> {
    fn page_name(&self, page: P) -> String {
        self.pages
            .iter()
            .find(|p| p.id == page)
            .map(|p| p.name.clone())
            .unwrap_or_default()
    }
}

/// What a [`View`] was built for: when any of it changes, the rows are built again.
#[derive(PartialEq)]
struct Built<P, R> {
    stamp: u64,
    /// Which language the rows' text is in (`lang::generation`).
    language: u64,
    size: (f32, f32),
    query: String,
    page: Option<P>,
    /// While searching, the rows the focus and a drag keep in the list.
    kept: (Option<R>, Option<R>),
}

/// A [`Value::Colour`] row's code while it is typed in.
struct Entry<R> {
    row: R,
    edit: ui::EditBox,
    /// Changed since the screen was last told (`Hosted::take_typed`).
    typed: bool,
}
/// The longest text an entry takes, in characters.
const ENTRY_MAX: usize = 32;
/// An entry's field, and its gap to the colour's sample.
const ENTRY_W: f32 = 60.0;
const ENTRY_GAP: f32 = 4.0;
/// Where a colour's code is typed, before its sample, on its row at `y`.
fn code_rect(cols: &Columns, y: f32) -> [f32; 4] {
    let (tx, tw) = cols.track();
    let sample = style::colour_sample(tx + tw, y);
    let top = y + (style::ROW - style::CONTROL_H) / 2.0;
    let left = sample[0] - ENTRY_GAP - ENTRY_W;
    [left, top, ENTRY_W, style::CONTROL_H]
}
/// An entry's text box, at the size its row draws it.
fn entry_box(value: &str) -> ui::EditBox {
    let mut edit = ui::EditBox::new(0.0, 0.0, ENTRY_W - 10.0, 8.0);
    edit.max_length = ENTRY_MAX;
    edit.bordered = false;
    edit.focused = false;
    edit.set_value(value);
    edit
}

/// A screen on the shell, with all that isn't the screen's: where the list is, what has the focus,
/// what is held and what is searched.
pub(crate) struct Shell<S: Screen> {
    pub(crate) screen: S,
    scroll: ui::Scroll,
    dragging: Option<S::Row>,
    /// A touch press is driving: slider presses grab without the value
    /// jumping to the finger (menu touch, parts 9a/11b).
    pub(crate) touch_relative_drag: bool,
    /// How far the finger sat from the grabbed slider's position.
    touch_grab: Option<f32>,
    focus: Option<Target<S::Page, S::Row>>,
    /// The focus came from this screen's keys, so it shows. A click only leaves it for the next
    /// key to go on from: a controller presses with a click and moves its own focus, which would
    /// leave this one lit on the row it pressed.
    keyed: bool,
    /// Left and Right move the focused slider rather than the focus.
    can_change_value: bool,
    search: ui::EditBox,
    /// The page the plate shows, alone, while nothing is searched; `None` is the first.
    page: Option<S::Page>,
    /// While searching, the page last picked in the page list: current until the list scrolls.
    picked: Option<S::Page>,
    waiting: Option<Capture>,
    /// The rows as last built, and what for.
    built: Option<(Built<S::Page, S::Row>, Arc<View<S::Page, S::Row>>)>,
    /// This frame's prepared view, consumed before the foreground hook.
    frame_draw: Option<Arc<View<S::Page, S::Row>>>,
    /// The [`Value::Colour`] row whose code is being typed.
    entry: Option<Entry<S::Row>>,
    /// The settings as the screen found them, for Undo (`Screen::undoes`), and whether it
    /// changed them since.
    before: Option<Box<Settings>>,
    changed: bool,
    /// A row to put the focus on, scrolled into view, at the next draw, and where it went.
    focus_next: Option<S::Row>,
    focus_opened: Option<(S::Row, [f32; 4])>,
    /// A colour whose picker just opened: the next draw scrolls the picker into view.
    unfold: Option<S::Row>,
    /// Clicks are a controller's Left or Right (`Hosted::clicks_step`).
    clicks_step: bool,
    /// The pages links were followed from, to go back to with Escape (`Screen::link`).
    path: Vec<S::Page>,
    /// Changes wait for Apply (`Screen::pending`).
    pending: bool,
    /// The page list as last drawn: what a press or a key picks is what is on the screen (the
    /// collapsed row's arrows sit either side of a name as wide as the font draws it).
    drawn: Option<PageList<S::Page>>,
    /// The segments as last drawn: a press picks what is on the screen, which the font lays out.
    drawn_segments: Vec<(S::Row, Vec<[f32; 4]>)>,
    /// The last open tab and its y, for sliding the highlight when the tab changes.
    lit_tab: Option<(S::Page, f32)>,
    /// Active tab-highlight slide (`from_y`, `to_y`, `started_at`), cleared once settled.
    tab_slide: Option<(f32, f32, std::time::Instant)>,
}
impl<S: Screen + Default> Default for Shell<S> {
    fn default() -> Self {
        let mut search = ui::EditBox::new(0.0, 0.0, 0.0, 8.0);
        search.bordered = false;
        search.focused = false;
        search.message = lang::get("Search options");
        Self {
            screen: S::default(),
            scroll: ui::Scroll::default(),
            dragging: None,
            touch_relative_drag: false,
            touch_grab: None,
            focus: None,
            keyed: false,
            can_change_value: false,
            search,
            page: None,
            picked: None,
            waiting: None,
            built: None,
            frame_draw: None,
            entry: None,
            before: None,
            changed: false,
            focus_next: None,
            focus_opened: None,
            unfold: None,
            clicks_step: false,
            path: Vec::new(),
            pending: false,
            drawn: None,
            drawn_segments: Vec::new(),
            lit_tab: None,
            tab_slide: None,
        }
    }
}
impl<S: Screen> Shell<S> {
    /// Put the focus on `row` as the keyboard would, scrolled into view, once it is drawn.
    pub(crate) fn focus_soon(&mut self, row: S::Row) {
        self.focus_next = Some(row);
    }
    fn query(&self) -> String {
        self.search.value.trim().to_lowercase()
    }
    fn shows_focus(&self, target: Target<S::Page, S::Row>) -> bool {
        self.keyed && self.focus == Some(target)
    }
    /// The screen's rows now, built again only when what they were built for changed
    /// ([`Built`]). The scroll is kept within them.
    fn view(&mut self, s: &Settings, size: (f32, f32)) -> Arc<View<S::Page, S::Row>> {
        let query = self.query();
        let searching = !query.is_empty();
        let focused = match self.focus {
            Some(Target::Row(row)) if searching => Some(row),
            _ => None,
        };
        let key = Built {
            stamp: self.screen.stamp(s),
            language: lang::generation(),
            size,
            query,
            page: self.page,
            kept: (focused, self.dragging.filter(|_| searching)),
        };
        let view = match &self.built {
            Some((built, view)) if *built == key => view.clone(),
            _ => {
                let view = Arc::new(self.build(s, size));
                self.built = Some((key, view.clone()));
                view
            }
        };
        self.scroll
            .clamp(view.cols.top, view.cols.bottom, view.content);
        // A page gone (another shader pack has fewer screens): the first page opens.
        if let Some(page) = self.page
            && !view.pages.iter().any(|p| p.id == page)
        {
            self.page = None;
            self.path.clear();
        }
        view
    }
    /// A row may read otherwise now: the screen changed something.
    fn rebuild(&mut self) {
        self.built = None;
    }
    /// A row did `outputs`: it reads anew, and Undo has something to put back if they changed it.
    fn did(&mut self, outputs: &[Output]) {
        self.rebuild();
        // Only a screen with Undo has something for it to put back.
        if self.screen.undoes() && self.screen.changes(outputs) {
            self.changed = true;
        }
    }
    /// Remember the settings before the first change, for Undo, and ask a screen that can tell
    /// whether they differ now (`Screen::differs`).
    fn keep(&mut self, s: &Settings) {
        self.pending = self.screen.pending(s);
        if !self.screen.undoes() {
            return;
        }
        let before = self.before.get_or_insert_with(|| Box::new(s.clone()));
        if let Some(differs) = self.screen.differs(s, before) {
            self.changed = differs;
        }
    }
    /// Undo, gone once it has put the settings back.
    fn undo(&mut self, s: &mut Settings) -> Vec<Output> {
        let mut outputs = vec![CLICK, Output::Event(crate::options_ui::Event::Changed)];
        if let Some(before) = self.before.take() {
            outputs.extend(self.screen.undo(s, &before));
            self.before = Some(before);
        }
        self.changed = false;
        self.rebuild();
        outputs
    }
    /// Apply, which stays while the screen says changes wait for it.
    fn apply(&mut self, s: &mut Settings) -> Vec<Output> {
        let mut outputs = vec![CLICK];
        outputs.extend(self.screen.apply(s));
        self.rebuild();
        outputs
    }
    /// A page the screen pushed over itself changed what Undo puts back.
    pub(crate) fn changed_elsewhere(&mut self) {
        self.did(&[Output::Event(crate::options_ui::Event::Changed)]);
    }
    /// Open at `page`.
    pub(crate) fn show(&mut self, page: S::Page) {
        self.page = Some(page);
        self.path.clear();
    }
    /// Follow `row`'s link to `page`: it opens alone, and Escape comes back to the page the row
    /// is on (while searching, the page it was found on).
    fn follow(&mut self, row: S::Row, page: S::Page) -> Vec<Output> {
        let on = self.built.as_ref().and_then(|(_, view)| {
            let mut lines = view.lines.iter();
            let line = lines.find(|l| l.setting.is_some_and(|i| view.rows[i].id == row));
            line.map(|l| l.page)
        });
        if let Some(from) = on.or(self.page) {
            self.path.push(from);
        }
        self.page = Some(page);
        self.scroll.amount = 0.0;
        self.search.set_value("");
        self.picked = None;
        self.focus = None;
        self.can_change_value = false;
        self.rebuild();
        vec![CLICK]
    }
    /// The screen's rows: the open page's or, while searching, every page's whose name or
    /// description has the search in it, under their pages' names. The row being changed stays
    /// whatever it reads now.
    fn build(&self, s: &Settings, (w, h): (f32, f32)) -> View<S::Page, S::Row> {
        let cols = Columns::of(w, h).with_note_lines(self.screen.note_lines());
        let query = self.query();
        let sheets = self.screen.sheets(s);
        let open = self
            .page
            .filter(|&page| sheets.iter().any(|sheet| sheet.id == page));
        let open = open.or(sheets.first().map(|sheet| sheet.id));
        let mut pages = Vec::new();
        let mut rows = Vec::new();
        let mut lines = Lines::new();
        for sheet in sheets {
            pages.push(PageOf {
                id: sheet.id,
                name: sheet.name,
                about: sheet.about,
                warning: sheet.warning,
                listed: sheet.listed,
                heading: sheet.heading,
            });
            if query.is_empty() && open != Some(sheet.id) {
                continue;
            }
            let mut titled = query.is_empty();
            for group in sheet.groups {
                let mut indices = Vec::new();
                let mut shown = false;
                for row in group.rows {
                    let found = || {
                        self.focus == Some(Target::Row(row.id))
                            || self.dragging == Some(row.id)
                            || row.name.to_lowercase().contains(&query)
                            || row.about.to_lowercase().contains(&query)
                    };
                    // An attached row goes with the one before it.
                    if !row.attached {
                        shown = if query.is_empty() {
                            !row.folded
                        } else {
                            found()
                        };
                    }
                    if shown {
                        let beside = row.slot.is_some_and(|(i, _)| i > 0);
                        indices.push((rows.len(), beside, row.h()));
                        rows.push(row);
                    }
                }
                if indices.is_empty() {
                    continue;
                }
                if !std::mem::replace(&mut titled, true) {
                    lines.page(sheet.id);
                }
                lines.group(sheet.id, group.name, indices);
            }
        }
        let (lines, content) = lines.finish();
        View {
            cols,
            pages,
            rows,
            lines,
            content,
        }
    }
    /// Whether the page list's `page` has anything to show.
    fn has(&self, page: S::Page, view: &View<S::Page, S::Row>) -> bool {
        self.query().is_empty() || view.lines.iter().any(|l| l.page == page)
    }
    /// Whether the screen has a page list: two pages or more in it.
    fn has_list(view: &View<S::Page, S::Row>) -> bool {
        view.pages.iter().filter(|p| p.listed).count() > 1
    }
    /// The page the page list lights: the one the plate shows or, for a page out of the list, the
    /// one its link was followed from.
    fn lit(&self, view: &View<S::Page, S::Row>) -> Option<S::Page> {
        let listed = |page| view.pages.iter().any(|p| p.id == page && p.listed);
        let current = self.current(view)?;
        if listed(current) {
            return Some(current);
        }
        self.path.iter().rev().copied().find(|&page| listed(page))
    }
    /// The page list laid out: its pages one under another while they fit, each section under
    /// its line; past that, the last section collapses into one row, `‹ Name ›` with a pip per
    /// page, rather than leaving some out. Without the atlas, the font that lays the row out, it
    /// doesn't collapse.
    fn page_list(
        &self,
        view: &View<S::Page, S::Row>,
        atlas: Option<&HudAtlas>,
    ) -> PageList<S::Page> {
        if !Self::has_list(view) {
            return PageList::default();
        }
        let cols = &view.cols;
        let listed: Vec<&PageOf<S::Page>> = view.pages.iter().filter(|p| p.listed).collect();
        let headings = listed.iter().filter(|p| p.heading.is_some()).count();
        let section = listed
            .iter()
            .rposition(|p| p.heading.is_some())
            .unwrap_or(0);
        let room = cols.page_room(self.screen.undoes() || self.pending);
        let collapse = atlas.filter(|_| listed.len() + headings > room);
        let mut list = PageList {
            lit: self.lit(view),
            ..PageList::default()
        };
        for (i, page) in listed.iter().enumerate() {
            if let Some(text) = &page.heading {
                list.headings.push((text.clone(), cols.page(list.used)));
                list.used += 1;
            }
            if collapse.is_some() && i >= section {
                break;
            }
            list.places.push((page.id, cols.page(list.used), Part::Tab));
            list.used += 1;
        }
        let Some(atlas) = collapse else {
            return list;
        };
        let pages: Vec<S::Page> = listed[section..].iter().map(|p| p.id).collect();
        let mut names: Vec<String> = listed[section..].iter().map(|p| p.name.clone()).collect();
        let shown = pages.iter().position(|&p| Some(p) == list.lit).unwrap_or(0);
        let row = cols.page(list.used);
        list.used += 1;
        let room = row[2] - 2.0 * tabs::collapsed_inset(atlas);
        if let Cow::Owned(short) = fit_tab(atlas, &names[shown], room) {
            names[shown] = short;
        }
        let mut strip = tabs::collapsed(atlas, &names, shown, row);
        // While searching, the arrows skip the pages with no matches.
        let prev = pages[..shown].iter().rev().find(|&&p| self.has(p, view));
        let next = pages[shown + 1..].iter().find(|&&p| self.has(p, view));
        (strip.has_prev, strip.has_next) = (prev.is_some(), next.is_some());
        let [x, y, w, h] = row;
        let [nx, _, nw, _] = strip.label_area;
        // Either side of the name, as far as the row's ends, the page before and the one after.
        if let Some(&prev) = prev {
            list.places.push((prev, [x, y, nx - x, h], Part::Prev));
        }
        list.places
            .push((pages[shown], [nx, y, nw, h], Part::Shown));
        if let Some(&next) = next {
            let after = nx + nw;
            list.places
                .push((next, [after, y, x + w - after, h], Part::Next));
        }
        list.strip = Some((strip, pages[shown]));
        list
    }
    /// The page list as drawn, else laid out without collapsing (nothing drawn yet).
    fn places(&self, view: &View<S::Page, S::Row>) -> PageList<S::Page> {
        (self.drawn.clone()).unwrap_or_else(|| self.page_list(view, None))
    }
    fn tab_tween() -> crate::hud_kit::motion::Tween {
        let m = crate::menu_style::get().motion;
        crate::hud_kit::motion::Tween::new(std::time::Duration::from_millis(m.ms), m.curve)
    }
    /// Tracks tab changes and returns the sliding highlight rect (snapped to GUI px) while in flight.
    fn update_tab_slide(
        &mut self,
        list: &PageList<S::Page>,
        clock: crate::hud_kit::motion::Clock,
    ) -> Option<[f32; 4]> {
        if style::vanilla_surfaces() || list.strip.is_some() {
            self.tab_slide = None;
            self.lit_tab = None;
            return None;
        }
        let current = list.lit.and_then(|lit| {
            list.places
                .iter()
                .find(|&&(p, _, part)| p == lit && part == Part::Tab)
                .map(|&(p, rect, _)| (p, rect))
        });
        let Some((lit, rect)) = current else {
            self.tab_slide = None;
            self.lit_tab = None;
            return None;
        };
        let tween = Self::tab_tween();
        if let Some((prev_lit, prev_y)) = self.lit_tab {
            if prev_lit != lit {
                let start_y = self.tab_slide.map_or(prev_y, |(from_y, to_y, at)| {
                    tween.lerp(clock, at, from_y, to_y)
                });
                if (start_y - rect[1]).abs() > 0.5 && !clock.still {
                    self.tab_slide = Some((start_y, rect[1], clock.now));
                } else {
                    self.tab_slide = None;
                }
            } else if (prev_y - rect[1]).abs() > 0.5 {
                self.tab_slide = None;
            }
        }
        self.lit_tab = Some((lit, rect[1]));
        let (from_y, to_y, at) = self.tab_slide?;
        if tween.done(clock, at) {
            self.tab_slide = None;
            return None;
        }
        let y = tween.lerp(clock, at, from_y, to_y).round();
        Some([rect[0], y, rect[2], rect[3]])
    }
    /// The page list: each section's line, the collapsed row and each place to pick a page.
    fn draw_pages(
        &mut self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        view: &View<S::Page, S::Row>,
        list: &PageList<S::Page>,
        cursor: (f32, f32),
        clock: crate::hud_kit::motion::Clock,
    ) {
        for (text, rect) in &list.headings {
            heading(batch, atlas, text, *rect);
        }
        let sliding = self.update_tab_slide(list, clock);
        if let Some(slide_rect) = sliding {
            style::open_page(batch, atlas, slide_rect);
        }
        if let Some((strip, shown)) = &list.strip {
            // The row's page is open: lit as the list's open page is.
            if list.lit == Some(*shown) {
                style::open_page(batch, atlas, strip.area);
            }
            tabs::draw(batch, atlas, strip);
        }
        let draw_open_bg = sliding.is_none();
        for &(page, rect, part) in &list.places {
            let flags = (
                self.has(page, view),
                list.lit == Some(page),
                self.shows_focus(Target::Page(page)),
            );
            let name = match part {
                Part::Prev => lang::get(PREVIOUS_PAGE),
                Part::Next => lang::get(NEXT_PAGE),
                Part::Tab | Part::Shown => view.page_name(page),
            };
            match (part, &list.strip) {
                (Part::Tab, _) => page_tab(batch, atlas, rect, &name, flags, cursor, draw_open_bg),
                // The shown page's ring goes round the whole row, as a listed page's does.
                (Part::Shown, Some((strip, _))) => {
                    strip_place(batch, atlas, (rect, strip.area), &name, flags, cursor)
                }
                _ => strip_place(batch, atlas, (rect, rect), &name, flags, cursor),
            }
        }
    }
    /// The foot's buttons: Undo while there is something to undo and Apply while changes wait for
    /// it, side by side over Done.
    fn foot(&self, cols: &Columns) -> Vec<(Target<S::Page, S::Row>, [f32; 4])> {
        let shown = [(self.changed, Target::Undo), (self.pending, Target::Apply)];
        let over: Vec<_> = shown.into_iter().filter(|s| s.0).map(|s| s.1).collect();
        let [x, y, w, h] = cols.button(1);
        let n = over.len().max(1) as f32;
        let each = ((w - FOOT_GAP * (n - 1.0)) / n).floor();
        let mut foot: Vec<_> = (over.into_iter().enumerate())
            .map(|(i, t)| (t, [x + i as f32 * (each + FOOT_GAP), y, each, h]))
            .collect();
        foot.push((Target::Done, cols.button(0)));
        foot
    }
    /// The page the plate shows: the open one or, while searching, the one picked, else the
    /// topmost line's.
    fn current(&self, view: &View<S::Page, S::Row>) -> Option<S::Page> {
        if self.query().is_empty() {
            // A page that went (a screen whose pages are the player's) leaves the first.
            let open = self
                .page
                .filter(|page| view.pages.iter().any(|p| p.id == *page));
            return open.or(view.pages.first().map(|p| p.id));
        }
        self.picked.or_else(|| {
            let line = view.lines.iter().find(|l| l.y + l.h() > self.scroll.amount);
            line.map(|l| l.page)
        })
    }
    /// Pick `page`: the plate shows it alone or, while searching, scrolls to its matches.
    fn pick(&mut self, page: S::Page, view: &View<S::Page, S::Row>) {
        self.page = Some(page);
        self.path.clear();
        self.scroll.amount = 0.0;
        if self.query().is_empty() {
            return;
        }
        if let Some(line) = view.lines.iter().find(|l| l.page == page) {
            self.scroll.amount = line.y;
            let cols = &view.cols;
            self.scroll.clamp(cols.top, cols.bottom, view.content);
            self.picked = Some(page);
        }
    }
    /// Each row with where it is now.
    fn placed<'a>(
        &self,
        view: &'a View<S::Page, S::Row>,
    ) -> impl Iterator<Item = (&'a Row<S::Row>, f32)> + use<'a, S> {
        let (top, scroll) = (view.cols.top, self.scroll.amount);
        let lines = view.lines.iter();
        lines.filter_map(move |l| Some((&view.rows[l.setting?], top + l.y - scroll)))
    }
    /// The row under the pointer, inside the list's view, and where it is.
    fn row_at<'a>(
        &self,
        view: &'a View<S::Page, S::Row>,
        (x, y): (f32, f32),
    ) -> Option<(&'a Row<S::Row>, f32)> {
        let cols = &view.cols;
        if y < cols.top || y >= cols.bottom {
            return None;
        }
        let mut placed = self.placed(view);
        placed.find(|&(row, ry)| {
            // Find an ordinary binding's reset button with the row that owns it.
            let [rx, ry, rw, _] = row
                .slot
                .map_or_else(|| cols.row(ry), |slot| slot_rect(row, cols, ry, slot));
            let rh = row.h();
            ui::hovered((x, y), rx, ry, rw, rh)
        })
    }
    /// Press `row`, or (`stepped`) Left or Right on it: `track` is where on its slider's track
    /// (`None` from the keyboard, or off it).
    fn activate(
        &mut self,
        s: &mut Settings,
        row: &Row<S::Row>,
        back: bool,
        track: Option<f32>,
        stepped: bool,
    ) -> Vec<Output> {
        if let Some(page) = self.screen.link(row.id) {
            return self.follow(row.id, page);
        }
        match row.value {
            Value::Note | Value::Read(_) | Value::Field { .. } => Vec::new(),
            // The shell, not the screen, starts the wait.
            Value::Binding(ref binding) => {
                self.can_change_value = false;
                let outputs = vec![CLICK, Output::Bind(binding.capture)];
                self.did(&outputs);
                outputs
            }
            Value::Slider {
                position: current, ..
            } => {
                self.can_change_value = true;
                let Some(position) = track else {
                    return Vec::new();
                };
                self.dragging = Some(row.id);
                let target = if self.touch_relative_drag {
                    self.touch_grab = Some(position - current);
                    current
                } else {
                    self.touch_grab = None;
                    position
                };
                self.screen.slide(s, row.id, target);
                self.did(&[DRAGGED]);
                vec![DRAGGED]
            }
            _ => {
                self.can_change_value = false;
                let mut outputs = vec![CLICK];
                let chosen = matches!(row.value, Value::Choice(_)) && !stepped && !back;
                match chosen.then(|| self.screen.choose(s, row.id)).flatten() {
                    Some(opened) => outputs.extend(opened),
                    None => outputs.extend(self.screen.press(s, row.id, back)),
                }
                if let Value::Colour { open: false, .. } = row.value {
                    self.unfold = Some(row.id);
                }
                self.did(&outputs);
                outputs
            }
        }
    }
    /// Starts typing over `row`'s colour code, `text`.
    fn enter(&mut self, row: S::Row, text: &str) {
        self.can_change_value = false;
        let mut edit = entry_box(text);
        // All of it chosen: typing or pasting replaces it.
        edit.key(winit::keyboard::KeyCode::Home, false, false);
        edit.move_cursor_to_end(true);
        edit.focused = true;
        let typed = false;
        self.entry = Some(Entry { row, edit, typed });
    }
    /// Scrolls `row`'s attached rows into view, as far as `row` itself stays in it.
    fn show_attached(&mut self, view: &View<S::Page, S::Row>, row: S::Row) {
        let cols = &view.cols;
        let placed: Vec<_> = self.placed(view).collect();
        let Some(first) = placed.iter().position(|(r, _)| r.id == row) else {
            return;
        };
        let parts = placed[first + 1..].iter().take_while(|(r, _)| r.attached);
        let top = placed[first].1;
        let end = parts.last().map_or(top, |(r, y)| y + r.h());
        let down = (end - cols.bottom).max(0.0).min((top - cols.top).max(0.0));
        self.scroll.amount += down;
        self.scroll.clamp(cols.top, cols.bottom, view.content);
    }
    /// What Tab steps through, in order, with where each is on screen (`reach`).
    fn focusables(
        &self,
        view: &View<S::Page, S::Row>,
        near: bool,
    ) -> Vec<(Target<S::Page, S::Row>, [f32; 4])> {
        let cols = &view.cols;
        let mut out = vec![(Target::Search, cols.search())];
        for (page, rect, _) in self.places(view).places {
            if self.has(page, view) {
                out.push((Target::Page(page), rect));
            }
        }
        let rows: Vec<(&Row<S::Row>, f32, bool)> = self
            .placed(view)
            .filter(|(row, _)| !matches!(row.value, Value::Field { .. }))
            .map(|(row, y)| (row, y, row.live))
            .collect();
        for &(row, y, live) in &rows[reach(&rows, cols, near)] {
            if !live {
                continue;
            }
            out.push((Target::Row(row.id), target_rect(row, cols, y)));
            // Its reset, right of it, only while it would do something.
            if row.resets()
                && let Some(reset) = reset_of(row, cols, y)
            {
                out.push((Target::Reset(row.id), reset));
            }
        }
        out.extend(self.foot(cols));
        out
    }
    /// Where Down from the search field goes on a screen with no page list, whose foot is under the
    /// field instead: the first row to use that is all in view.
    fn first_row(
        &self,
        view: &View<S::Page, S::Row>,
    ) -> Option<(Target<S::Page, S::Row>, [f32; 4])> {
        if Self::has_list(view) {
            return None;
        }
        let cols = &view.cols;
        let mut placed = self.placed(view);
        let first = placed.find(|&(row, y)| {
            row.live && row.value != Value::Note && y >= cols.top && y + style::ROW <= cols.bottom
        });
        first.map(|(row, y)| (Target::Row(row.id), cols.row(y)))
    }
    /// Focus `target`, scrolling its row into the list's view.
    fn focus_on(
        &mut self,
        (target, rect): (Target<S::Page, S::Row>, [f32; 4]),
        view: &View<S::Page, S::Row>,
    ) {
        self.focus = Some(target);
        let row = |id| view.rows.iter().find(|r| r.id == id);
        self.can_change_value = matches!(target, Target::Row(id)
            if row(id).is_some_and(|r| matches!(r.value, Value::Slider { .. })));
        if matches!(target, Target::Row(_) | Target::Reset(_)) {
            scroll_into_view(&mut self.scroll, rect, &view.cols, view.content);
            self.picked = None;
        }
    }
    /// A row's reset: the binding goes back to its default and, as the reset goes away
    /// with it, the focus to its row.
    fn reset(&mut self, s: &mut Settings, row: S::Row) -> Vec<Output> {
        let mut outputs = vec![CLICK];
        outputs.extend(self.screen.reset(s, row));
        self.did(&outputs);
        self.focus = Some(Target::Row(row));
        outputs
    }
    /// The row the shell's own focus is on.
    pub(crate) fn focused_row(&self) -> Option<S::Row> {
        match self.focus {
            Some(Target::Row(row)) => Some(row),
            _ => None,
        }
    }
    /// The search changed: the list starts over at its top.
    fn searched(&mut self) {
        self.scroll.amount = 0.0;
        self.picked = None;
    }
    /// What the strip and the narrator say about `row`: a binding's wait, its missing button or
    /// its shared one, else what the row does. A row's own `chosen` outranks the binding's note
    /// except while it waits, so a binding can say why it has no button (the radial opener).
    fn strip_text(&self, row: &Row<S::Row>) -> String {
        if let Some(why) = &row.why {
            return why.clone();
        }
        let waits = self.waits(row);
        if let (Some(chosen), false) = (&row.chosen, waits) {
            return chosen.clone();
        }
        let note = row.binding().and_then(|b| b.note(waits));
        note.unwrap_or_else(|| row.described().to_owned())
    }
    /// Whether the host waits on `row`'s binding.
    fn waits(&self, row: &Row<S::Row>) -> bool {
        row.binding()
            .is_some_and(|b| self.waiting == Some(b.capture))
    }
    /// A row of the list at `y`; `pointer`: the cursor, while it is over the list.
    fn draw_row(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        cols: &Columns,
        row: &Row<S::Row>,
        y: f32,
        pointer: Option<(f32, f32)>,
        segments: Option<&[[f32; 4]]>,
    ) {
        if let Some(slot) = row.slot {
            let rect = slot_rect(row, cols, y, slot);
            let over =
                pointer.is_some_and(|at| ui::hovered(at, rect[0], rect[1], rect[2], rect[3]));
            let focused = self.shows_focus(Target::Row(row.id));
            slot_row(batch, atlas, row, rect, (over, focused));
            return;
        }
        if row.value == Value::Note {
            let rect = cols.row(y);
            crate::widgets::record(&row.name, rect, false);
            crate::widgets::narratable(|| crate::widgets::Narratable::text(row.name.clone(), rect));
            let ty = y + ((style::ROW - 8.0) / 2.0).floor();
            let name = Text::literal(style::fit(atlas, &row.name, rect[2] - 2.0 * style::INSET));
            batch.text_styled(
                atlas,
                &name,
                rect[0] + style::INSET,
                ty,
                style::muted(),
                true,
            );
            return;
        }
        if let Value::Field { hue, at } = row.value {
            let rect = field_rect(cols, y);
            crate::widgets::record(&row.name, rect, row.live);
            crate::widgets::widget_cursor(at_rect(pointer, rect), row.live);
            style::colour_field(batch, atlas, rect, hue, at);
            return;
        }
        let over = |[x, y, w, h]: [f32; 4]| pointer.is_some_and(|at| ui::hovered(at, x, y, w, h));
        let hover = over(row_rect(row, cols, y));
        let waits = self.waits(row);
        let value = row
            .value_text()
            .map(|text| if waits { format!("> {text} <") } else { text });
        let label = row.label(value.as_deref());
        let focused = self.shows_focus(Target::Row(row.id));
        // The narrator hears the warning as part of the row's hint, as the strip shows it.
        let hint = match row.warning.as_deref() {
            Some(warning) => format!("{warning} {}", self.strip_text(row)),
            None => self.strip_text(row),
        };
        if let Value::Read(value) = &row.value {
            let view = (label.as_str(), row.name.as_str(), value.as_str());
            read_row(batch, atlas, cols, y, view, (hover, focused), row.tint);
            crate::widgets::last_narratable(|n| n.hint = Some(hint.clone()));
            return;
        }
        if let Some(binding) = row.binding()
            && let Shown::Pad { glyph, .. } = binding.shown
        {
            let view = PadRow {
                label: &label,
                name: &row.name,
                hint: &hint,
                glyph,
                waits,
                shared: !binding.shared.is_empty(),
                reset: binding.reset,
                live: row.live,
                hover: (hover, over(reset_rect(cols, y))),
                focus: (focused, self.shows_focus(Target::Reset(row.id))),
            };
            pad_row(batch, atlas, cols, y, &view);
            return;
        }
        let target = target_rect(row, cols, y);
        let held = self.dragging == Some(row.id);
        let view = RowView {
            agent_id: row.agent_id,
            label: &label,
            name: &row.name,
            value: value.as_deref(),
            switch: match row.value {
                Value::Switch(on) => Some(on),
                _ => None,
            },
            slider: match row.value {
                Value::Slider { position, .. } => Some(position),
                _ => None,
            },
            live: row.live,
            inactive: row.why.is_some(),
            hover,
            focused,
            held,
            key: row.binding().map(|_| waits),
            tag: row.tag.as_deref(),
            target,
            segments: row.segments.as_ref().zip(segments),
            pointer,
            indent: if row.sub { SUB_INDENT } else { 0.0 },
            ramp: row.ramp.as_deref(),
            sample: match row.value {
                Value::Colour { sample, open, .. } => Some((sample, open)),
                _ => None,
            },
        };
        self::row(batch, atlas, cols, y, &view);
        if row.live && matches!(row.value, Value::Choice(_)) {
            crate::widgets::steps_value(target);
        }
        crate::widgets::last_narratable(|n| n.hint = Some(hint.clone()));
        if let Value::Colour { text, .. } = &row.value {
            self.draw_code(batch, atlas, code_rect(cols, y), (row, text), pointer);
        }
        // The choices, each under the row's name and its own, for the widget tree to press.
        if let (Some(segments), Some(rects)) = (&row.segments, segments) {
            for (choice, &rect) in segments.choices.iter().zip(rects) {
                crate::widgets::record(&row.label(Some(&choice.0)), rect, row.live);
            }
        }
    }
    /// A colour's code in its `well`, to type over.
    fn draw_code(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        well: [f32; 4],
        (row, text): (&Row<S::Row>, &str),
        pointer: Option<(f32, f32)>,
    ) {
        style::well(batch, atlas, well);
        let typing = self.entry.as_ref().filter(|entry| entry.row == row.id);
        let mut edit = typing.map_or_else(|| entry_box(text), |entry| entry.edit.clone());
        (edit.x, edit.y) = (well[0] + 5.0, well[1] + ((well[3] - 8.0) / 2.0).floor());
        edit.editable = row.live;
        edit.text_color = style::WHITE;
        edit.text_color_uneditable = style::muted();
        edit.message = row.name.clone();
        edit.frame = Some(well);
        edit.draw_hovered(batch, atlas, None, row.live && at_rect(pointer, well));
        if typing.is_some() {
            style::ring(batch, atlas, well, style::accent());
        }
    }
    /// The strip under the plate: the hovered or focused row's name and what it does; with none,
    /// what the open page holds.
    fn draw_dock(
        &self,
        batch: &mut HudBatch,
        atlas: &HudAtlas,
        view: &View<S::Page, S::Row>,
        described: Option<usize>,
        choice: Option<&str>,
        current: Option<S::Page>,
    ) {
        let cols = &view.cols;
        let [x, y, w, _] = cols.dock;
        let left = x + DOCK_INSET;
        let top = y + DOCK_NAME_Y;
        let row = described.map(|i| &view.rows[i]);
        let why = row.and_then(|row| row.why.as_deref());
        // What the choice under the pointer does, else what the row does.
        let said = row.map(|row| choice.map_or_else(|| self.strip_text(row), str::to_owned));
        let (name, about, warning) = match (row, &said) {
            (Some(row), Some(said)) => (
                row.name.as_str(),
                why.unwrap_or(said),
                row.warning.as_deref(),
            ),
            _ => {
                let Some(page) = view.pages.iter().find(|p| Some(p.id) == current) else {
                    return;
                };
                (
                    page.name.as_str(),
                    page.about.as_str(),
                    page.warning.as_deref(),
                )
            }
        };
        // Its default, at the right of its name.
        let default = row.and_then(|row| row.default.as_ref());
        let default = default.map(|value| lang::tr(DEFAULT, &[value]));
        let default_w = default
            .as_deref()
            .map_or(0.0, |d| atlas.font.width(d) + DOCK_INSET);
        if let Some(default) = default {
            let at = x + w - default_w;
            batch.text_styled(
                atlas,
                &Text::literal(default),
                at,
                top,
                style::muted(),
                true,
            );
        }
        match row.and_then(|row| row.cost) {
            // Its cost in its colour, after a square of it.
            Some(cost) => {
                let line = format!("{name} · {}", lang::get(cost.label()));
                let line = style::fit(atlas, &line, w - COST_LINE_SLACK - default_w);
                let line = Text::literal(line).with_color(cost.rgb());
                let square = [left, y + COST_SQUARE_Y, COST_SQUARE, COST_SQUARE];
                style::fill(batch, atlas, square, style::cost_color(cost));
                let after = left + COST_NAME_X;
                batch.text_styled(atlas, &line, after, top, style::WHITE, true);
            }
            None => {
                let name = Text::literal(name.to_owned());
                batch.text_styled(atlas, &name, left, top, style::WHITE, true);
            }
        }
        // Labelled for the widget tree: what the strip says is what a test or an agent reads.
        // The warning is part of it, even though it is drawn on a line of its own.
        let recorded = match warning {
            Some(warning) => format!("{warning} {about}"),
            None => about.to_owned(),
        };
        crate::widgets::record(&recorded, cols.dock, false);
        let color = if why.is_some() {
            style::muted()
        } else {
            style::GREY
        };
        dock_note(batch, atlas, cols, about.to_owned(), warning, color);
    }
}
