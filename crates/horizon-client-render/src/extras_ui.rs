//! The Horizon Extras page, on the settings shell (`settings_shell`): which rows it has and what
//! pressing them does. Each one's value and what it does stay in `extras::Item`; the sections crates
//! add (`horizon_hooks::pages::Place::Extras`) keep theirs.
use crate::{
    extras::{self, Item},
    gamepad, lang,
    options_ui::{Event, Page},
    pad_glyph::{Glyph, Glyphs},
    settings::Settings,
    settings_shell::{
        self as shell, Binding, Capture, Group, Output, Reset, Row, Screen, Sheet, Shown, Value,
    },
};
use horizon_hooks::pages::{self as added, Act, Label};

const TITLE: &str = "horizon.pages.extras";
const ABOUT: &str = "horizon.pages.extras.tooltip";
/// The group of the mod that replaced an extra.
const MODS: &str = "horizon.pages.mods";
const ZOOM: &str = "horizon.extras.zoom";
const ZOOM_INSTALL: &str = "horizon.extras.zoom_mod_install";
const MOD_SETTINGS: &str = "horizon.mods.settings";
/// Its descriptions run long, as tooltips they were: most need more than two lines.
const NOTE_LINES: usize = 5;
/// The official native mod that took over from the Zoom extra (#8713).
const ZOOM_ID: &str = "zoom";

/// A row of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExtraRow {
    Item(Item),
    /// The Zoom mod, at this place among the installed ones, on or off.
    Zoom(usize),
    /// Its own settings page.
    ZoomSettings(usize),
    /// It isn't installed: where to get it. A note, not a button: Options > Mods already has the
    /// one way into the Mods page (`every_setting_and_page_is_reached_from_one_place`).
    ZoomInstall,
    /// Row `.1` of the section registered page `.0` adds (`Place::Extras`).
    Added(usize, usize),
}

/// The pages crates registered, all places.
fn pages() -> &'static [&'static dyn added::Page] {
    crate::options_ui::pages::registered()
}

/// The sections of this page, by their index among the registered pages.
fn sections() -> impl Iterator<Item = (usize, &'static dyn added::Page)> {
    let pages = pages().iter().copied().enumerate();
    pages.filter(|(_, page)| page.place() == added::Place::Extras)
}

fn label_text(label: Label) -> String {
    match label {
        Label::Key(key) => lang::get(key),
        Label::Value(text) => text,
    }
}

/// The page's group named `name`, made at the end if it has none.
fn group_named<'a>(
    groups: &'a mut Vec<Group<ExtraRow>>,
    name: &'static str,
) -> &'a mut Group<ExtraRow> {
    let at = groups.iter().position(|group| group.name == name);
    let at = at.unwrap_or_else(|| {
        groups.push(Group {
            name,
            rows: Vec::new(),
        });
        groups.len() - 1
    });
    &mut groups[at]
}

/// One registered row as a shell row; a heading is the caller's group change, not a row.
fn added_shell_row(
    page: usize,
    r: usize,
    row: added::Row,
    s: &Settings,
    section: &dyn added::Page,
    glyphs: Glyphs,
) -> Vec<Row<ExtraRow>> {
    let id = ExtraRow::Added(page, r);
    let rows = match row {
        added::Row::Heading(_) => return Vec::new(),
        added::Row::Note(text) => vec![Row::new(id, text, Value::Note).live(false)],
        added::Row::Toggle { label, on } => {
            vec![Row::new(id, lang::get(label), Value::Switch(on))]
        }
        added::Row::Cycle { label, value } => {
            vec![Row::new(
                id,
                lang::get(label),
                Value::Choice(label_text(value)),
            )]
        }
        added::Row::Slider { label, value, text } => {
            let value = Value::Slider {
                position: value.clamp(0.0, 1.0),
                steps: None,
                text: label_text(text),
            };
            vec![Row::new(id, lang::get(label), value)]
        }
        added::Row::Button { label, active, .. } => {
            vec![Row::new(id, lang::get(label), Value::Press).live(active)]
        }
        added::Row::Text { text, .. } => crate::options_ui::wrap(&text, 64)
            .into_iter()
            .map(|line| Row::new(id, line, Value::Note).live(false))
            .collect(),
        added::Row::Key { label, key } => {
            let key = crate::keybinds::display_name(&key).plain();
            vec![Row::new(
                id,
                lang::get(label),
                Value::Binding(Binding::key(crate::options_ui::pages::PAGE_KEY, key)),
            )]
        }
        added::Row::PadBind { label, action } => {
            let shared = match s.controller.binding(action) {
                Some(button) if s.controller.conflicts(action) => s
                    .controller
                    .actions_of(button)
                    .into_iter()
                    .filter(|other| *other != action)
                    .map(|other| lang::get(gamepad::action_caption(other)))
                    .collect(),
                _ => Vec::new(),
            };
            let binding = Binding {
                capture: Capture::Pad(action),
                shown: Shown::Pad {
                    glyph: Glyph::of(gamepad::GlyphOf::Bound(action), &s.controller, glyphs),
                },
                shared,
                reset: Reset::None,
            };
            vec![Row::new(id, lang::get(label), Value::Binding(binding))]
        }
        added::Row::Read { label, value } => {
            vec![Row::new(
                id,
                lang::get(label),
                Value::Read(label_text(value)),
            )]
        }
        _ => return Vec::new(),
    };
    match section.tooltip(r) {
        Some(about) => {
            let about = label_text(about);
            rows.into_iter()
                .map(|row| row.about(about.clone()))
                .collect()
        }
        None => rows,
    }
}

/// The sections' rows, in the groups their titles and headings name.
fn add_sections(groups: &mut Vec<Group<ExtraRow>>, s: &Settings, glyphs: Glyphs) {
    for (page, section) in sections() {
        let mut rows = Vec::new();
        section.rows(&mut rows);
        let mut name = section.title();
        for (r, row) in rows.into_iter().enumerate() {
            if let added::Row::Heading(key) = row {
                name = key;
                continue;
            }
            group_named(groups, name)
                .rows
                .extend(added_shell_row(page, r, row, s, section, glyphs));
        }
    }
}

/// Row `r` of registered page `page` was acted on: the options screen saves when it closes.
fn act(page: usize, r: usize, act: Act) -> Vec<Output> {
    let Some(section) = pages().get(page) else {
        return Vec::new();
    };
    section.act(r, act);
    vec![Output::Event(Event::Changed)]
}

/// Whether row `r` of registered page `page` steps (a switch or a cycle).
fn steps(page: usize, r: usize) -> bool {
    let mut rows = Vec::new();
    if let Some(section) = pages().get(page) {
        section.rows(&mut rows);
    }
    matches!(
        rows.get(r),
        Some(added::Row::Toggle { .. } | added::Row::Cycle { .. })
    )
}

fn item_row(item: Item, s: &Settings) -> Row<ExtraRow> {
    let e = &s.extras;
    let value = match (item.key_name(), item.switch(e)) {
        (Some(key), _) => Value::Binding(Binding::key(key, item.value(e))),
        (None, Some(on)) => Value::Switch(on),
        (None, None) => Value::Choice(item.value(e)),
    };
    // A setting of a switch that is off does nothing, so it is greyed out.
    let live = item
        .parent()
        .is_none_or(|parent| parent.switch(e) != Some(false));
    Row::new(ExtraRow::Item(item), item.caption_text(), value)
        .about(item.description_text())
        .live(live)
}

/// Zoom, the FPS counter, Keystrokes and the Minimap are official mods now; Extras keeps a way to
/// the one players look for here.
fn zoom_rows(s: &Settings) -> Vec<Row<ExtraRow>> {
    let installed = &s.mods.installed;
    let found = installed
        .iter()
        .position(|m| m.id == ZOOM_ID && m.native.is_some());
    let Some(i) = found else {
        let note = Row::new(ExtraRow::ZoomInstall, lang::get(ZOOM_INSTALL), Value::Note);
        return vec![note.live(false)];
    };
    let about = installed[i].problem.as_ref();
    let about = about.unwrap_or(&installed[i].description).clone();
    let on = Value::Switch(s.mods.is_on(i));
    let mut rows = vec![Row::new(ExtraRow::Zoom(i), lang::get(ZOOM), on).about(about)];
    let page = installed[i].native.as_ref();
    if page.is_some_and(|page| !page.mappings.is_empty() || !page.settings.is_empty()) {
        let name = lang::get(MOD_SETTINGS);
        rows.push(Row::new(ExtraRow::ZoomSettings(i), name, Value::Press));
    }
    rows
}

/// The page itself holds only the glyphs its pad rows show: the rest is in the settings.
#[derive(Default)]
pub(crate) struct ExtrasScreen {
    pub(crate) glyphs: Glyphs,
}

impl Screen for ExtrasScreen {
    type Page = ();
    type Row = ExtraRow;
    fn title(&self) -> &'static str {
        TITLE
    }
    fn note_lines(&self) -> usize {
        NOTE_LINES
    }
    /// The rows read the extras, the mods, the controller (a section's pad binding) and the
    /// sections' rows.
    fn stamp(&self, s: &Settings) -> u64 {
        let mut added = Vec::new();
        for (_, section) in sections() {
            section.rows(&mut added);
        }
        shell::stamp_of(&(&s.extras, &s.mods, &s.controller, self.glyphs, added))
    }
    fn sheets(&self, s: &Settings) -> Vec<Sheet<(), ExtraRow>> {
        let mut groups = vec![Group {
            name: MODS,
            rows: zoom_rows(s),
        }];
        for row in extras::rows() {
            match row {
                Err(name) => groups.push(Group {
                    name,
                    rows: Vec::new(),
                }),
                Ok(item) => {
                    if let Some(group) = groups.last_mut() {
                        group.rows.push(item_row(item, s));
                    }
                }
            }
        }
        add_sections(&mut groups, s, self.glyphs);
        // A heading whose rows all come from sections (Third person's own name tag) shows only
        // when a section fills it: the plain executable registers none.
        groups.retain(|g| !g.rows.is_empty());
        vec![Sheet::new((), lang::get(TITLE), lang::get(ABOUT), groups)]
    }
    fn press(&mut self, s: &mut Settings, row: ExtraRow, back: bool) -> Vec<Output> {
        match row {
            ExtraRow::Item(item) => {
                item.cycle(&mut s.extras, back);
                vec![Output::Event(Event::Changed)]
            }
            ExtraRow::Zoom(i) => {
                s.mods.toggle(i);
                vec![Output::Event(Event::Changed)]
            }
            ExtraRow::ZoomSettings(i) => vec![
                Output::Event(Event::ButtonClick),
                Output::Push(Page::NativeMod(i)),
                Output::Event(Event::NativeSettings(i)),
            ],
            ExtraRow::ZoomInstall => Vec::new(),
            ExtraRow::Added(page, r) => {
                act(page, r, if back { Act::PressBack } else { Act::Press })
            }
        }
    }
    fn slide(&mut self, _s: &mut Settings, row: ExtraRow, position: f32) {
        if let ExtraRow::Added(page, r) = row {
            act(page, r, Act::Slide(position));
        }
    }
    /// With the wheel extra on, the wheel over an item changes it, without a click; the mod's rows
    /// let the list scroll.
    fn wheel_step(&mut self, s: &mut Settings, row: ExtraRow, back: bool) -> Option<Vec<Output>> {
        match row {
            ExtraRow::Item(item) => {
                item.cycle(&mut s.extras, back);
                Some(vec![Output::Event(Event::Changed)])
            }
            ExtraRow::Added(page, r) if steps(page, r) => {
                Some(act(page, r, if back { Act::PressBack } else { Act::Press }))
            }
            _ => None,
        }
    }
}

/// A registered page of its own (`Place::HorizonSettings` or `Place::Pause`), on the settings
/// shell as the Extras sections are: headings start groups, a toggle is a switch, a cycle a
/// choice, and the tooltip goes in the about strip.
#[derive(Default)]
pub(crate) struct AddedScreen {
    /// Its index among the registered pages; the host sets it when the page opens.
    pub(crate) page: usize,
    pub(crate) glyphs: Glyphs,
}

impl AddedScreen {
    fn registered(&self) -> Option<&'static dyn added::Page> {
        pages().get(self.page).copied()
    }
}

impl Screen for AddedScreen {
    type Page = ();
    type Row = ExtraRow;
    fn title(&self) -> &'static str {
        self.registered().map_or(TITLE, |page| page.title())
    }
    fn note_lines(&self) -> usize {
        NOTE_LINES
    }
    fn stamp(&self, s: &Settings) -> u64 {
        let mut rows = Vec::new();
        if let Some(page) = self.registered() {
            page.rows(&mut rows);
        }
        shell::stamp_of(&(self.page, &s.controller, self.glyphs, rows))
    }
    fn sheets(&self, s: &Settings) -> Vec<Sheet<(), ExtraRow>> {
        let Some(page) = self.registered() else {
            return vec![Sheet::new((), lang::get(TITLE), String::new(), Vec::new())];
        };
        let mut rows = Vec::new();
        page.rows(&mut rows);
        let mut groups: Vec<Group<ExtraRow>> = Vec::new();
        let mut name = page.title();
        for (r, row) in rows.into_iter().enumerate() {
            if let added::Row::Heading(key) = row {
                name = key;
                continue;
            }
            group_named(&mut groups, name).rows.extend(added_shell_row(
                self.page,
                r,
                row,
                s,
                page,
                self.glyphs,
            ));
        }
        groups.retain(|g| !g.rows.is_empty());
        vec![Sheet::new(
            (),
            lang::get(page.title()),
            String::new(),
            groups,
        )]
    }
    fn press(&mut self, _s: &mut Settings, row: ExtraRow, back: bool) -> Vec<Output> {
        match row {
            ExtraRow::Added(page, r) => {
                act(page, r, if back { Act::PressBack } else { Act::Press })
            }
            _ => Vec::new(),
        }
    }
    fn slide(&mut self, _s: &mut Settings, row: ExtraRow, position: f32) {
        if let ExtraRow::Added(page, r) = row {
            act(page, r, Act::Slide(position));
        }
    }
    fn wheel_step(&mut self, _s: &mut Settings, row: ExtraRow, back: bool) -> Option<Vec<Output>> {
        match row {
            ExtraRow::Added(page, r) if steps(page, r) => {
                Some(act(page, r, if back { Act::PressBack } else { Act::Press }))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_shell::{Hosted, Shell};

    const SIZE: (f32, f32) = (854.0, 480.0);

    fn rows_of(s: &Settings) -> Vec<Row<ExtraRow>> {
        let sheets = ExtrasScreen::default().sheets(s);
        let groups = sheets.into_iter().flat_map(|sheet| sheet.groups);
        groups.flat_map(|group| group.rows).collect()
    }

    /// Greyed exactly while its own switch is off, so it takes no press then.
    #[test]
    fn a_setting_of_a_switch_that_is_off_is_greyed_and_takes_no_press() {
        let mut s = Settings::default();
        let live = |s: &Settings| {
            let wheel = ExtraRow::Item(Item::MouseTweaksWheel);
            rows_of(s).iter().find(|r| r.id == wheel).unwrap().live
        };
        s.extras.mouse_tweaks = false;
        assert!(!live(&s));
        let mut shell = Shell::<ExtrasScreen>::default();
        let row = ExtraRow::Item(Item::MouseTweaksWheel);
        let at = shell.point_at(&s, SIZE, row);
        let before = s.extras.mouse_tweaks_wheel;
        assert!(
            shell
                .click(&mut s, at, SIZE, false, false, false)
                .is_empty()
        );
        assert_eq!(s.extras.mouse_tweaks_wheel, before);
        s.extras.mouse_tweaks = true;
        assert!(live(&s));
        assert!(
            !shell
                .click(&mut s, at, SIZE, false, false, false)
                .is_empty()
        );
        assert_ne!(s.extras.mouse_tweaks_wheel, before);
    }

    /// The sort key binds instead of cycling; the wheel leaves it be.
    #[test]
    fn the_key_row_waits_for_a_key() {
        use crate::settings_shell::Capture;
        let mut s = Settings::default();
        s.extras.sort = true;
        let mut shell = Shell::<ExtrasScreen>::default();
        let row = ExtraRow::Item(Item::SortKey);
        let key = s.extras.sort_key.clone();
        let at = shell.point_at(&s, SIZE, row);
        assert_eq!(
            shell.click(&mut s, at, SIZE, false, false, false),
            vec![
                Output::Event(Event::ButtonClick),
                Output::Bind(Capture::Key(extras::SORT_KEY))
            ]
        );
        ExtrasScreen::default().wheel_step(&mut s, row, true);
        assert_eq!(s.extras.sort_key, key);

        let shader_row = ExtraRow::Item(Item::ShaderPackKey);
        let shader_key = s.extras.shader_pack_key.clone();
        let shader_at = shell.point_at(&s, SIZE, shader_row);
        assert_eq!(
            shell.click(&mut s, shader_at, SIZE, false, false, false),
            vec![
                Output::Event(Event::ButtonClick),
                Output::Bind(Capture::Key(extras::SHADER_PACK_KEY))
            ]
        );
        ExtrasScreen::default().wheel_step(&mut s, shader_row, true);
        assert_eq!(s.extras.shader_pack_key, shader_key);
    }

    #[test]
    fn picking_remembers_last_pack_and_undo_restores_last_only_change() {
        use crate::shader_pack_list::{Entry, Kind};
        use crate::shader_ui::ShaderScreen;

        let entry = |file: &str| Entry {
            file: file.into(),
            key: file.into(),
            title: file.into(),
            kind: Kind::Classic,
            options: Vec::new(),
            values: Vec::new(),
            pages: Vec::new(),
            traces: false,
        };
        let mut s = Settings {
            shader_packs: vec![entry("PackA.zip"), entry("PackB.zip")],
            ..Settings::default()
        };
        s.extras.last_shader_pack = "PackA.zip".into();
        let before = s.clone();
        let mut screen = ShaderScreen::default();

        screen.pick_pack(&mut s, "PackB.zip".into());
        assert_eq!(s.horizon.shader_pack, "PackB.zip");
        assert_eq!(s.extras.last_shader_pack, "PackB.zip");
        screen.pick_pack(&mut s, String::new());
        assert!(s.horizon.shader_pack.is_empty());
        assert_eq!(s.extras.last_shader_pack, "PackB.zip");

        assert_eq!(screen.differs(&s, &before), Some(true));
        let outputs = screen.undo(&mut s, &before);
        assert!(outputs.contains(&Output::Event(Event::ShaderPack)));
        assert!(s.horizon.shader_pack.is_empty());
        assert_eq!(s.extras.last_shader_pack, "PackA.zip");
        assert_eq!(screen.differs(&s, &before), Some(false));
    }

    #[test]
    fn the_wheel_flips_a_switch_and_leaves_the_mod_to_scroll() {
        let mut s = Settings::default();
        let mut screen = ExtrasScreen::default();
        let row = ExtraRow::Item(Item::Sort);
        assert_eq!(
            screen.wheel_step(&mut s, row, true),
            Some(vec![Output::Event(Event::Changed)])
        );
        assert!(s.extras.sort);
        assert_eq!(screen.wheel_step(&mut s, ExtraRow::Zoom(0), true), None);
    }

    /// Extras has no Undo: a change leaves none to press or reach.
    #[test]
    fn a_change_on_extras_leaves_no_undo() {
        use crate::settings_shell::{Columns, Target};
        use winit::keyboard::KeyCode as K;
        let mut s = Settings::default();
        let mut shell = Shell::<ExtrasScreen>::default();
        let at = shell.point_at(&s, SIZE, ExtraRow::Item(Item::Sort));
        assert!(
            !shell
                .click(&mut s, at, SIZE, false, false, false)
                .is_empty()
        );
        assert!(s.extras.sort && !shell.changed());
        let cols = Columns::of(SIZE.0, SIZE.1).with_note_lines(NOTE_LINES);
        let [x, y, ..] = cols.button(1);
        assert!(
            shell
                .click(&mut s, (x + 2.0, y + 2.0), SIZE, false, false, false)
                .is_empty()
        );
        assert!(s.extras.sort);
        let reached = (0..100).any(|_| {
            shell.key(&mut s, K::Tab, None, false, SIZE);
            shell.focused() == Some(Target::Undo)
        });
        assert!(!reached);
    }

    /// A page with no page list has Done under the search field: Down goes to the first row
    /// instead, from the keys and, as the frame declares it, from a controller's focus.
    #[test]
    fn down_from_the_search_field_lands_on_the_first_row() {
        use crate::{hud::HudBatch, settings_shell::Columns, ui};
        use winit::keyboard::KeyCode as K;
        let atlas = crate::hud::HudAtlas::build(
            &crate::resource_source::ResourceSource::directory("/nonexistent".into()),
        )
        .unwrap();
        let mut s = Settings::default();
        let mut shell = Shell::<ExtrasScreen>::default();
        let mut batch = HudBatch::scratch([1708, 960]);
        shell.draw_test_frame(
            &s,
            &mut batch,
            &atlas,
            (0.0, 0.0),
            false,
            None,
            &mut |_, _| {},
        );
        crate::widgets::end_frame(1);
        let size = (batch.width, batch.height);
        let cols = Columns::of(size.0, size.1).with_note_lines(NOTE_LINES);
        // The first item can take the focus.
        let first = ExtraRow::Item(Item::SpyglassPolarLook);
        let at = shell.point_at(&s, size, first);
        let [x, y, w, h] = crate::widgets::linked_step(cols.search(), true).unwrap();
        assert!(ui::hovered(at, x, y, w, h));
        assert_eq!(crate::widgets::linked_step(cols.search(), false), None);
        let [x, y, w, h] = cols.search();
        shell.click(
            &mut s,
            (x + w / 2.0, y + h / 2.0),
            size,
            false,
            false,
            false,
        );
        shell.key(&mut s, K::ArrowDown, None, false, size);
        assert_eq!(shell.focused_row(), Some(first));
    }

    /// A section with a switch in the page's Multiplayer group, then a heading of its own with a
    /// number that steps either way, a note, a volume and a key.
    struct Section {
        on: std::sync::Mutex<bool>,
        step: std::sync::Mutex<i32>,
        volume: std::sync::Mutex<f32>,
        key: std::sync::Mutex<String>,
    }
    impl added::Page for Section {
        fn id(&self) -> &'static str {
            "test.section"
        }
        fn title(&self) -> &'static str {
            "horizon.extras.header.multiplayer"
        }
        fn place(&self) -> added::Place {
            added::Place::Extras
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            rows.push(added::Row::Toggle {
                label: "test.section.switch",
                on: *self.on.lock().unwrap(),
            });
            rows.push(added::Row::Heading("test.section.heading"));
            rows.push(added::Row::Cycle {
                label: "test.section.step",
                value: Label::Value(self.step.lock().unwrap().to_string()),
            });
            rows.push(added::Row::Note("a note".into()));
            rows.push(added::Row::Slider {
                label: "test.section.volume",
                value: *self.volume.lock().unwrap(),
                text: Label::Value(String::new()),
            });
            rows.push(added::Row::Key {
                label: "test.section.key",
                key: self.key.lock().unwrap().clone(),
            });
        }
        fn act(&self, row: usize, act: Act) {
            match (row, act) {
                (0, Act::Press | Act::PressBack) => {
                    let mut on = self.on.lock().unwrap();
                    *on = !*on;
                }
                (2, Act::Press) => *self.step.lock().unwrap() += 1,
                (2, Act::PressBack) => *self.step.lock().unwrap() -= 1,
                (4, Act::Slide(v)) => *self.volume.lock().unwrap() = v,
                (5, Act::Bind(key)) => *self.key.lock().unwrap() = key,
                _ => {}
            }
        }
    }

    /// A page for Horizon Settings: never on Extras.
    struct Elsewhere;
    impl added::Page for Elsewhere {
        fn id(&self) -> &'static str {
            "test.elsewhere"
        }
        fn title(&self) -> &'static str {
            "test.elsewhere"
        }
        fn place(&self) -> added::Place {
            added::Place::HorizonSettings
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            rows.push(added::Row::button("test.elsewhere.button"));
        }
        fn act(&self, _: usize, _: Act) {}
    }

    fn with_section() -> &'static Section {
        let section: &'static Section = Box::leak(Box::new(Section {
            on: false.into(),
            step: 0.into(),
            volume: 0.5.into(),
            key: "key.keyboard.b".to_owned().into(),
        }));
        let pages: &'static [&'static dyn added::Page] = Box::leak(Box::new([
            &Elsewhere as &dyn added::Page,
            section as &dyn added::Page,
        ]));
        crate::options_ui::pages::set_test_pages(Some(pages));
        section
    }

    /// The section's first row joins the page's own Multiplayer group, after its rows; its heading
    /// starts a group after the page's; a page for elsewhere adds nothing.
    #[test]
    fn a_section_joins_the_group_its_title_names_and_heads_its_own() {
        with_section();
        let s = Settings::default();
        let sheets = ExtrasScreen::default().sheets(&s);
        let groups = &sheets[0].groups;
        let ids = |name: &str| -> Vec<ExtraRow> {
            let group = groups.iter().find(|g| g.name == name).unwrap();
            group.rows.iter().map(|r| r.id).collect()
        };
        let multiplayer = ids("horizon.extras.header.multiplayer");
        assert_eq!(multiplayer.last(), Some(&ExtraRow::Added(1, 0)));
        assert_eq!(groups.last().unwrap().name, "test.section.heading");
        let own = [
            ExtraRow::Added(1, 2),
            ExtraRow::Added(1, 3),
            ExtraRow::Added(1, 4),
            ExtraRow::Added(1, 5),
        ];
        assert_eq!(ids("test.section.heading"), own);
        let all = rows_of(&s);
        assert!(!all.iter().any(|r| matches!(r.id, ExtraRow::Added(0, _))));
    }

    /// A click flips the switch, a Shift click steps the number back, the wheel steps it, and the
    /// note takes no click; the rows show what the section holds after each.
    #[test]
    fn a_sections_rows_act_on_it() {
        let section = with_section();
        let mut s = Settings::default();
        let mut shell = Shell::<ExtrasScreen>::default();
        let switch = ExtraRow::Added(1, 0);
        let at = shell.point_at(&s, SIZE, switch);
        assert!(
            !shell
                .click(&mut s, at, SIZE, false, false, false)
                .is_empty()
        );
        assert!(*section.on.lock().unwrap());
        let value = |s: &Settings, id| rows_of(s).into_iter().find(|r| r.id == id).unwrap().value;
        assert_eq!(value(&s, switch), Value::Switch(true));
        let step = ExtraRow::Added(1, 2);
        let mut screen = ExtrasScreen::default();
        screen.press(&mut s, step, true);
        assert_eq!(value(&s, step), Value::Choice("-1".into()));
        assert!(screen.wheel_step(&mut s, step, false).is_some());
        assert_eq!(*section.step.lock().unwrap(), 0);
        assert_eq!(
            screen.wheel_step(&mut s, ExtraRow::Added(1, 3), false),
            None
        );
        let note = shell.point_at(&s, SIZE, ExtraRow::Added(1, 3));
        assert!(
            shell
                .click(&mut s, note, SIZE, false, false, false)
                .is_empty()
        );
        screen.slide(&mut s, ExtraRow::Added(1, 4), 0.25);
        assert_eq!(*section.volume.lock().unwrap(), 0.25);
    }

    /// A section's key row starts a key wait on click, binds a key or mouse button, and clears on
    /// Escape, delivering `Act::Bind` to the section page.
    #[test]
    fn a_sections_key_row_binds_and_clears_on_escape() {
        use crate::options_ui::{OptionsUi, pages::PAGE_KEY};
        use winit::keyboard::KeyCode as K;
        let section = with_section();
        let mut s = Settings::default();
        let mut ui = OptionsUi::default();
        ui.open_at(false, Page::Extras);
        let atlas = crate::hud::HudAtlas::build(
            &crate::resource_source::ResourceSource::directory("/nonexistent".into()),
        )
        .unwrap();
        let key_row = ExtraRow::Added(1, 5);
        let at = ui.extras.point_at(&s, SIZE, key_row);
        // Clicking the key row starts the bind wait for the section row.
        ui.click(&mut s, &atlas, at.0, at.1, SIZE, [854, 480], false, false);
        assert_eq!(ui.selected_key, Some(PAGE_KEY));
        // Pressing a key delivers `Act::Bind` with its key name.
        assert_eq!(ui.key(&mut s, &atlas, K::KeyG, None), vec![Event::Changed]);
        assert_eq!(ui.selected_key, None);
        assert_eq!(*section.key.lock().unwrap(), "key.keyboard.g");
        // Clicking again and right-clicking binds the mouse button.
        let at = ui.extras.point_at(&s, SIZE, key_row);
        ui.click(&mut s, &atlas, at.0, at.1, SIZE, [854, 480], false, false);
        assert_eq!(ui.selected_key, Some(PAGE_KEY));
        assert_eq!(
            ui.click(&mut s, &atlas, at.0, at.1, SIZE, [854, 480], false, true),
            vec![Event::Changed]
        );
        assert_eq!(ui.selected_key, None);
        assert_eq!(*section.key.lock().unwrap(), "key.mouse.right");
        // Clicking again and pressing Escape clears the binding.
        let at = ui.extras.point_at(&s, SIZE, key_row);
        ui.click(&mut s, &atlas, at.0, at.1, SIZE, [854, 480], false, false);
        assert_eq!(ui.selected_key, Some(PAGE_KEY));
        assert_eq!(
            ui.key(&mut s, &atlas, K::Escape, None),
            vec![Event::Changed]
        );
        assert_eq!(ui.selected_key, None);
        assert_eq!(*section.key.lock().unwrap(), "key.keyboard.unknown");
    }

    /// A pad bind row starts a controller button wait (the game binds it), and a read row shows
    /// its value without acting.
    struct PadSection;
    impl added::Page for PadSection {
        fn id(&self) -> &'static str {
            "test.pad"
        }
        fn title(&self) -> &'static str {
            "test.pad.title"
        }
        fn place(&self) -> added::Place {
            added::Place::Extras
        }
        fn rows(&self, rows: &mut Vec<added::Row>) {
            rows.push(added::Row::pad_bind("test.pad.bind", "key.jump"));
            rows.push(added::Row::read(
                "test.pad.device",
                Label::Value("Pad".to_owned()),
            ));
        }
        fn act(&self, row: usize, act: Act) {
            panic!("nothing acts on row {row}: {act:?}");
        }
    }
    static PAD_SECTION: PadSection = PadSection;

    #[test]
    fn a_sections_pad_bind_row_waits_for_a_button_and_its_read_row_shows() {
        let pages: &'static [&'static dyn added::Page] =
            Box::leak(Box::new([&PAD_SECTION as &dyn added::Page]));
        crate::options_ui::pages::set_test_pages(Some(pages));
        let s = Settings::default();
        let rows = rows_of(&s);
        let bind = rows
            .iter()
            .find(|r| r.name == lang::get("test.pad.bind"))
            .unwrap();
        assert!(matches!(&bind.value, Value::Binding(b) if b.capture == Capture::Pad("key.jump")));
        let read = rows
            .iter()
            .find(|r| r.name == lang::get("test.pad.device"))
            .unwrap();
        assert!(matches!(&read.value, Value::Read(value) if value == "Pad"));
        crate::options_ui::pages::set_test_pages(None);
    }
}
