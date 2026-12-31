//! The Mods screen, based on NeoForge's `ModListScreen`: a searchable, sortable list of the
//! mods on the left and, for the selected one, a scrollable panel with its name, id, version,
//! license, authors, credits and description over Homepage, Issues and Config buttons. There is
//! no switch on it: which mods run is the launcher's choice, as the loader's is in NeoForge.
//! [`ModsScreen::draw`] gives the screen's GUI calls; the options screens host it as
//! `Page::Mods`.
use crate::{
    font::{Font, Patch},
    hud::HudAtlas,
    mod_list::ModList,
    pack_screen,
    screen_draw::{self as d, Draw, Measure, TextField},
    text::{Style, Text},
};
use horizon_hooks::mod_links::{self, Links};
use std::{cell::Cell, collections::HashMap, sync::Arc};

/// `HeaderAndFooterLayout(8, 38)`: the room above and below the content.
const HEADER_H: i32 = 8;
const FOOTER_H: i32 = 38;
/// The sidebar's width and the controls' sizes.
const SIDEBAR_W: i32 = 150;
const SORT_W: i32 = 50;
const CONTROL_H: i32 = 20;
/// The preferred width of the info panel's contents.
const PANEL_W: i32 = 250;
/// How far the panel's frame reaches beyond its contents.
const FRAME_PAD: i32 = 2;
/// A list row is its icon and 2 px above and below.
const ICON: i32 = 24;
const ROW_H: i32 = ICON + 4;
/// The icon in the row of a mod without one, as a pack's on the pack screen.
const UNKNOWN_ICON: &str = "textures/misc/unknown_pack.png";
/// The tallest the panel's image gets.
const BANNER_H: i32 = 50;
/// The panel's button row.
const BUTTONS_H: i32 = 26;
const MAIN_PAD: i32 = 4;
/// The preferred width of both columns, including the info panel's frame.
const TOTAL_W: i32 = SIDEBAR_W + PANEL_W + 2 * FRAME_PAD;
const SCROLLBAR_W: i32 = 6;
const WHEEL_STEP: f64 = 18.0;
const ROWS: usize = 1000;
const WHITE_TEXT: u32 = 0xFFFFFF;
const RED: u32 = 0xFF5555;
const GOLD: u32 = 0xFFAA00;
/// How many of a mod's left out data files its panel names.
const SKIPPED_SHOWN: usize = 5;

/// What a click on the screen asks the game to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    /// The Open Mods Folder button.
    OpenFolder,
    /// The Back button.
    Back,
    /// Config: the settings page of the native mod at this index of `ModList::installed`.
    Config(usize),
    /// Homepage, Issues or the license: this link, through a confirmation.
    Link(String),
    /// A click to copy the mod id or version.
    Copy(String),
}

/// One mod as the screen shows it.
#[derive(Clone, Debug, Default)]
struct Entry {
    id: String,
    name: String,
    version: String,
    authors: String,
    credits: String,
    license: String,
    license_url: Option<String>,
    homepage: Option<String>,
    issues: Option<String>,
    description: String,
    /// The texture its icon is drawn from: a key of [`ModsScreen::icons`].
    icon: Option<String>,
    /// Its place in `ModList::installed`; none for the entries every game has.
    index: Option<usize>,
    /// It has a settings page for Config to open.
    config: bool,
    /// Why it is not running, or that it is not on; stays above the scroller.
    status: Option<Text>,
    /// Dependency-policy notices, independently scrollable below the status.
    note: Option<Text>,
}
impl Entry {
    fn minecraft() -> Self {
        Self {
            id: "minecraft".into(),
            name: "Minecraft".into(),
            version: horizon_core::VANILLA_VERSION.into(),
            authors: "Mojang Studios".into(),
            license: "Minecraft EULA".into(),
            license_url: Some("https://aka.ms/MinecraftEULA".into()),
            ..Self::default()
        }
    }
    fn horizon() -> Self {
        Self {
            id: "horizon".into(),
            name: "Horizon".into(),
            version: horizon_core::release::VERSION.into(),
            authors: "Ludovic Marie and the Horizon contributors".into(),
            license: "MIT".into(),
            description: crate::lang::get("horizon.mods.screen.horizon.description"),
            ..Self::default()
        }
    }
}

/// A scroll position and the scrollbar press that holds it (`AbstractScrollArea`).
#[derive(Clone, Debug, Default)]
struct Scroll {
    amount: f64,
    /// The pointer's last y while the scrollbar is held.
    held: Option<f64>,
}
impl Scroll {
    fn max(content: i32, view: i32) -> i32 {
        (content - view).max(0)
    }
    fn set(&mut self, value: f64, content: i32, view: i32) {
        self.amount = value.clamp(0.0, f64::from(Self::max(content, view)));
    }
    /// The scroller's height.
    fn bar(content: i32, view: i32) -> i32 {
        let bar = ((view * view) as f32 / content.max(1) as f32) as i32;
        bar.clamp(32, (view - 8).max(32)).min(view.max(0))
    }
    /// `AbstractScrollArea.mouseDragged` while the scrollbar is held.
    fn drag(&mut self, y: f64, top: i32, content: i32, view: i32) {
        let Some(last) = self.held else { return };
        if y < f64::from(top) {
            self.set(0.0, content, view);
        } else if y > f64::from(top + view) {
            self.set(f64::from(Self::max(content, view)), content, view);
        } else {
            let max = f64::from(Self::max(content, view).max(1));
            let room = f64::from((view - Self::bar(content, view)).max(1));
            self.set(
                self.amount + (y - last) * (max / room).max(1.0),
                content,
                view,
            );
        }
        self.held = Some(y);
    }
    /// The scrollbar's sprites, when there is anything to scroll.
    fn draw(&self, out: &mut Vec<Draw>, x: i32, top: i32, content: i32, view: i32) {
        let max = Self::max(content, view);
        if max == 0 {
            return;
        }
        let bar = Self::bar(content, view);
        let y = (self.amount as i32 * (view - bar) / max + top).max(top);
        d::sprite(out, "widget/scroller_background", x, top, SCROLLBAR_W, view);
        d::sprite(out, "widget/scroller", x, y, SCROLLBAR_W, bar);
    }
}

/// The rectangles of the screen, `[x, y, width, height]`.
struct Geo {
    search: [i32; 4],
    sort: [i32; 4],
    list: [i32; 4],
    /// The scrolling part of the info panel.
    panel: [i32; 4],
    /// Homepage, Issues and Config.
    buttons: [[i32; 4]; 3],
    /// Open Mods Folder and Back.
    footer: [[i32; 4]; 2],
}

fn hit(r: [i32; 4], x: f64, y: f64) -> bool {
    x >= f64::from(r[0])
        && y >= f64::from(r[1])
        && x < f64::from(r[0] + r[2])
        && y < f64::from(r[1] + r[3])
}

/// A piece of the panel that copies something when clicked.
struct Piece {
    text: Text,
    x: i32,
    w: i32,
    copy: String,
    hover: &'static str,
}
enum Kind {
    Image {
        texture: String,
        size: i32,
    },
    Lines {
        lines: Vec<(Text, i32)>,
        centered: bool,
    },
    Notice {
        lines: Vec<(Text, i32)>,
    },
    Subtitle(Vec<Piece>),
    License {
        text: Text,
        width: i32,
        link: Option<String>,
    },
    Rule,
}
struct Placed {
    /// Below the top of the panel's contents.
    y: i32,
    kind: Kind,
}

fn tr(key: &str) -> Text {
    Text::translate(key, &[])
}
/// `Authors: x` and its kin: the label gray and bold, the value white and plain.
fn field(key: &str, value: &str, underlined: bool) -> Text {
    let value = Text::styled(
        value,
        Style {
            color: Some(WHITE_TEXT),
            bold: Some(false),
            underlined: underlined.then_some(true),
            ..Style::default()
        },
    );
    Text::translate(key, &[value]).with_style(&Style {
        color: Some(d::GRAY),
        bold: Some(true),
        ..Style::default()
    })
}

/// The Mods screen and its state.
#[derive(Clone, Debug)]
pub struct ModsScreen {
    pub width: i32,
    pub height: i32,
    in_world: bool,
    entries: Vec<Entry>,
    /// The mods' icons by [`Entry::icon`], 128x128 RGBA, for [`Self::bind_icons`].
    pub icons: HashMap<String, Arc<[u8]>>,
    pub(crate) search: TextField,
    descending: bool,
    /// Indices into `entries` that the search keeps, in the order shown.
    shown: Vec<usize>,
    selected: Option<usize>,
    list: Scroll,
    list_focused: bool,
    panel: Scroll,
    /// The panel's contents' height as last drawn, for scrolling.
    panel_content: Cell<i32>,
    panel_pinned: Cell<i32>,
}

/// Conservative vertical ink extent of a styled line relative to its draw y:
/// glyph boxes, their shadow offset, underline and strikethrough. Returns
/// None where a draw could not be bounded (inline objects, obfuscated text, or
/// empty text), so the caller keeps the draw and lets the scissor clip it.
fn text_vertical_bounds(font: &Font, text: &Text) -> Option<(f32, f32)> {
    let resolved = text.resolve_legacy();
    let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
    for (c, style) in resolved.chars() {
        if c == '\u{fffc}' || style.inline_object.is_some() || style.obfuscated == Some(true) {
            return None;
        }
        let glyph = font.glyph_styled(c, style);
        top = top.min(glyph.top).min(glyph.top + glyph.offset);
        bottom = bottom.max(glyph.bottom).max(glyph.bottom + glyph.offset);
        if style.underlined == Some(true) {
            bottom = bottom.max(9.0 + glyph.offset);
        }
        if style.strikethrough == Some(true) {
            bottom = bottom.max(4.5 + glyph.offset);
        }
    }
    top.is_finite().then_some((top, bottom))
}

fn line_outside(font: &Font, text: &Text, line_y: i32, body_top: i32, body_bottom: i32) -> bool {
    let Some((top, bottom)) = text_vertical_bounds(font, text) else {
        return false;
    };
    let top = line_y + top.floor() as i32;
    let bottom = line_y + bottom.ceil() as i32;
    top >= body_bottom || bottom <= body_top
}

impl ModsScreen {
    /// `ModListScreen.init`: Minecraft, Horizon, then the installed mods.
    pub fn new(width: i32, height: i32, in_world: bool, mods: &ModList) -> Self {
        Self::with_links(width, height, in_world, mods, mod_links::engine::all())
    }

    fn with_links(
        width: i32,
        height: i32,
        in_world: bool,
        mods: &ModList,
        links: &[&Links],
    ) -> Self {
        let mut icons = HashMap::new();
        let mut entries = vec![Entry::minecraft(), Entry::horizon()];
        for entry in &mut entries {
            if let Some(links) = links.iter().find(|links| links.id == entry.id) {
                if let Some(license) = links.license {
                    entry.license_url = Some(license.into());
                }
                entry.homepage = links.homepage.map(str::to_owned);
                entry.issues = links.issues.map(str::to_owned);
            }
        }
        for (index, installed) in mods.installed.iter().enumerate() {
            let info = mods.info.get(&installed.id);
            let key = format!("mod/{index}/icon");
            let png = info
                .and_then(|i| i.icon.as_deref())
                .and_then(pack_screen::load_icon);
            let has_icon = png.is_some();
            if let Some(png) = png {
                icons.insert(key.clone(), png);
            }
            let status = if let Some(problem) = &installed.problem {
                Some(Text::literal(problem.clone()).with_color(RED))
            } else if !mods.is_on(index) {
                Some(tr("horizon.mods.screen.off").with_color(d::GRAY))
            } else {
                None
            };
            let mut notes = Vec::new();
            // Status does not hide load notices. Every applied override and
            // discouraged pair remains readable in this row's scrollable panel.
            if let Some(info) = info {
                for (key, args) in &info.warnings {
                    let args: Vec<_> = args.iter().map(|arg| Text::literal(arg.clone())).collect();
                    notes.push(Text::translate(key, &args).with_color(GOLD));
                }
            }
            let skipped = horizon_mod_package::skipped_data::of(&installed.id);
            for (file, reason) in skipped.iter().take(SKIPPED_SHOWN) {
                let args = [file, reason].map(|arg| Text::literal(arg.clone()));
                let key = "horizon.mods.warning.skipped_data";
                notes.push(Text::translate(key, &args).with_color(GOLD));
            }
            if let Some(more) = skipped.len().checked_sub(SKIPPED_SHOWN + 1) {
                let more = [Text::literal((more + 1).to_string())];
                let key = "horizon.mods.warning.skipped_data_more";
                notes.push(Text::translate(key, &more).with_color(GOLD));
            }
            let note = notes
                .into_iter()
                .reduce(|left, right| left.append(Text::literal("\n\n")).append(right));
            entries.push(Entry {
                id: installed.id.clone(),
                name: info.map_or_else(|| installed.title.clone(), |i| i.name.clone()),
                version: info.map(|i| i.version.clone()).unwrap_or_default(),
                authors: info.map(|i| i.authors.join(", ")).unwrap_or_default(),
                credits: info.map(|i| i.credits.clone()).unwrap_or_default(),
                license: info.map(|i| i.license.clone()).unwrap_or_default(),
                license_url: info.and_then(|i| i.license_url.clone()),
                homepage: info.and_then(|i| i.homepage.clone()),
                issues: info.and_then(|i| i.issues.clone()),
                description: installed.description.clone(),
                icon: has_icon.then_some(key),
                index: Some(index),
                config: installed
                    .native
                    .as_ref()
                    .is_some_and(|page| !page.settings.is_empty() || !page.mappings.is_empty()),
                status,
                note,
            });
        }
        let mut search = TextField::new(0, 0, SIDEBAR_W - SORT_W - 4, CONTROL_H);
        search.max_length = 64;
        search.hint = Some(tr("horizon.mods.screen.search").with_color(d::GRAY));
        let mut screen = Self {
            width,
            height,
            in_world,
            entries,
            icons,
            search,
            descending: false,
            shown: Vec::new(),
            selected: None,
            list: Scroll::default(),
            list_focused: false,
            panel: Scroll::default(),
            panel_content: Cell::new(0),
            panel_pinned: Cell::new(0),
        };
        screen.place();
        screen.refresh();
        screen
    }

    /// Gives Minecraft or Horizon, which no package describes, its icon.
    pub fn set_icon(&mut self, id: &str, icon: Option<Arc<[u8]>>) {
        let entry = self
            .entries
            .iter_mut()
            .find(|e| e.index.is_none() && e.id == id);
        if let (Some(entry), Some(icon)) = (entry, icon) {
            let key = format!("mod/{id}/icon");
            self.icons.insert(key.clone(), icon);
            entry.icon = Some(key);
        }
    }

    fn geo(&self) -> Geo {
        let content = (self.height - HEADER_H - FOOTER_H).max(0);
        let columns_w = self.width.clamp(0, TOTAL_W);
        let left = (self.width - columns_w) / 2;
        let top = HEADER_H - FRAME_PAD;
        // At very small GUI sizes, reserve at least half the width for the panel.
        let sidebar_w = SIDEBAR_W.min(columns_w / 2);
        let sort_w = SORT_W.min(sidebar_w / 3);
        let search_w = (sidebar_w - sort_w - 4).max(0);
        let panel_x = left + sidebar_w + FRAME_PAD;
        let panel_w = (columns_w - sidebar_w - 2 * FRAME_PAD).max(0);
        let view = (content - BUTTONS_H).max(0);
        let button_w = (panel_w / 3 - 1).max(0);
        let gap = (panel_w + 2 * FRAME_PAD - 3 * button_w) / 4;
        let button_y = HEADER_H + view + (BUTTONS_H - CONTROL_H);
        let footer_w = ((self.width - 4) / 2).clamp(1, 150);
        let footer_x = (self.width - (2 * footer_w + 4)) / 2;
        let footer_y = self.height - FOOTER_H + 6 + 5;
        Geo {
            search: [left, top, search_w, CONTROL_H],
            sort: [left + sidebar_w - sort_w, top, sort_w, CONTROL_H],
            list: [
                left,
                top + CONTROL_H + 6,
                sidebar_w,
                (content - CONTROL_H - 5).max(0),
            ],
            panel: [panel_x, HEADER_H, panel_w, view],
            buttons: [0, 1, 2].map(|i| {
                [
                    panel_x - FRAME_PAD + gap + i * (button_w + gap),
                    button_y,
                    button_w,
                    CONTROL_H,
                ]
            }),
            footer: [0, 1].map(|i| [footer_x + i * (footer_w + 4), footer_y, footer_w, 20]),
        }
    }
    /// Puts the search box where the layout has it.
    fn place(&mut self) {
        let [x, y, w, h] = self.geo().search;
        (
            self.search.x,
            self.search.y,
            self.search.width,
            self.search.height,
        ) = (x, y, w, h);
    }
    pub fn resize(&mut self, width: i32, height: i32) {
        (self.width, self.height) = (width, height);
        self.place();
        self.clamp_scrolls();
    }
    fn list_content(&self) -> i32 {
        self.shown.len() as i32 * ROW_H + 4
    }
    fn clamp_scrolls(&mut self) {
        let g = self.geo();
        let (list, panel) = (self.list_content(), self.panel_content.get());
        self.list.set(self.list.amount, list, g.list[3]);
        self.panel.set(self.panel.amount, panel, g.panel[3]);
    }
    /// `updateModsList`: the search's matches, in the sort order; the selection stays when it can,
    /// and a lone match is selected.
    fn refresh(&mut self) {
        let query = self.search.value.to_lowercase();
        let mut shown: Vec<usize> = (0..self.entries.len())
            .filter(|&i| query.is_empty() || self.entries[i].name.to_lowercase().contains(&query))
            .collect();
        shown.sort_by_key(|&i| self.entries[i].name.to_lowercase());
        if self.descending {
            shown.reverse();
        }
        let before = self.selected;
        if !before.is_some_and(|s| shown.contains(&s)) {
            self.selected = (shown.len() == 1).then(|| shown[0]);
        }
        if self.selected != before {
            self.panel.amount = 0.0;
        }
        self.shown = shown;
        self.clamp_scrolls();
    }
    fn select(&mut self, entry: usize) {
        if self.selected != Some(entry) {
            self.panel.amount = 0.0;
        }
        self.selected = Some(entry);
    }
    fn current(&self) -> Option<&Entry> {
        self.entries.get(self.selected?)
    }
    /// The name of the mod the panel beside the list shows, once one is selected.
    pub fn shown_mod(&self) -> Option<&str> {
        self.current().map(|e| e.name.as_str())
    }
    /// How wide the list's rows are: its width less the margins, and the scrollbar when it has one.
    fn row_width(&self, g: &Geo) -> i32 {
        let scrollable = Scroll::max(self.list_content(), g.list[3]) > 0;
        g.list[2] - 6 - if scrollable { SCROLLBAR_W } else { 0 }
    }
    /// The mod whose row is under a point of the list scrolled by `amount`, as an index into
    /// `entries`.
    fn row_at(&self, g: &Geo, x: f64, y: f64, amount: f64) -> Option<usize> {
        let [lx, ly, ..] = g.list;
        let rows = f64::from(lx + 3)..f64::from(lx + 3 + self.row_width(g));
        if !hit(g.list, x, y) || !rows.contains(&x) {
            return None;
        }
        let below = y - f64::from(ly + 2) + amount;
        let row = (below >= 0.0).then(|| (below / f64::from(ROW_H)) as usize)?;
        self.shown.get(row).copied()
    }
    /// `AbstractSelectionList.setFocused`: the controller's or the keyboard's focus is on the row
    /// at this point of the list drawn scrolled by `amount`, so that mod is selected and the
    /// search box lets go of the typing. Whether a row was there.
    pub fn focus_row(&mut self, x: f64, y: f64, amount: f64) -> bool {
        let Some(entry) = self.row_at(&self.geo(), x, y, amount) else {
            return false;
        };
        self.search.focused = false;
        self.list_focused = true;
        self.select(entry);
        true
    }
    /// Where the right stick's wheel lands while a controller's hidden pointer is at `at`, on the
    /// focused widget: over the list or the panel it stays, and anywhere else it is the middle of
    /// the one in its column, so the stick scrolls the list from the search box and the panel from
    /// its buttons.
    pub fn stick_scroll_point(&self, at: (f32, f32)) -> (f32, f32) {
        let g = self.geo();
        let (x, y) = (f64::from(at.0), f64::from(at.1));
        if hit(g.list, x, y) || hit(g.panel, x, y) {
            return at;
        }
        let [ax, ay, aw, ah] = if at.0 < g.panel[0] as f32 {
            g.list
        } else {
            g.panel
        };
        ((ax + aw / 2) as f32, (ay + ah / 2) as f32)
    }
    /// The up and down keys: the previous or next mod in the list.
    pub fn step(&mut self, delta: i32) {
        let Some(last) = self.shown.len().checked_sub(1) else {
            return;
        };
        let at = self
            .selected
            .and_then(|s| self.shown.iter().position(|&i| i == s));
        let next = match at {
            Some(at) => (at as i32 + delta).clamp(0, last as i32) as usize,
            None if delta > 0 => 0,
            None => last,
        };
        self.select(self.shown[next]);
        let view = self.geo().list[3];
        let content = self.list_content();
        let (top, bottom) = (next as i32 * ROW_H, (next as i32 + 1) * ROW_H + 4);
        let amount = self.list.amount;
        if f64::from(top) < amount {
            self.list.set(f64::from(top), content, view);
        } else if f64::from(bottom) > amount + f64::from(view) {
            self.list.set(f64::from(bottom - view), content, view);
        }
    }

    pub fn search_focused(&self) -> bool {
        self.search.focused
    }
    /// Typed text, when the search box has the focus.
    pub fn type_text(&mut self, m: &Measure, s: &str) {
        if self.search.focused && self.search.insert_text(m, s) {
            self.refresh();
        }
    }
    /// A key press on the search box with the `text` it types (`EditBox.keyPressed`, then
    /// `charTyped`). Whether the box used it.
    pub fn key(
        &mut self,
        m: &Measure,
        key: winit::keyboard::KeyCode,
        text: Option<&str>,
        shift: bool,
        ctrl: bool,
    ) -> bool {
        if !self.search.focused {
            return false;
        }
        let used = self.search.key_or_text(m, key, text, shift, ctrl);
        if used == Some(true) {
            self.refresh();
        }
        used.is_some()
    }
    /// Ctrl+A/C/V/X in the search box; false when it does not have the focus.
    pub fn shortcut(
        &mut self,
        m: &Measure,
        shortcut: crate::clipboard::EditShortcut,
        clipboard: &mut dyn crate::clipboard::Clipboard,
    ) -> bool {
        if !self.search.focused {
            return false;
        }
        if self.search.shortcut(m, shortcut, clipboard) {
            self.refresh();
        }
        true
    }

    /// What the panel holds for `e`, each item's place below the panel's top, and the height.
    fn items(&self, m: &Measure, e: &Entry, width: i32) -> (Vec<Placed>, i32, i32) {
        let lines = |text: Text| d::label_lines(m, &text, width, ROWS, &Style::default());
        let mut out = Vec::new();
        let mut y = FRAME_PAD;
        // The banner, else the logo: a mod has its icon only.
        if let Some(texture) = &e.icon {
            out.push(Placed {
                y,
                kind: Kind::Image {
                    texture: texture.clone(),
                    size: BANNER_H,
                },
            });
            y += BANNER_H;
        }
        y += MAIN_PAD;
        let name = lines(Text::literal(e.name.clone()));
        let rows = name.len() as i32;
        out.push(Placed {
            y,
            kind: Kind::Lines {
                lines: name,
                centered: true,
            },
        });
        y += 9 * rows;
        // `<id> <version>`, each copied by a click.
        let space = m.width_str(" ");
        let mut pieces = Vec::new();
        let mut at = 0;
        if !e.id.is_empty() {
            let text = Text::styled(
                e.id.clone(),
                Style {
                    color: Some(d::GRAY),
                    italic: Some(true),
                    ..Style::default()
                },
            );
            let w = m.width(&text);
            pieces.push(Piece {
                text,
                x: at,
                w,
                copy: e.id.clone(),
                hover: "horizon.mods.screen.copy_id",
            });
            at += w;
        }
        if !e.version.is_empty() {
            if !pieces.is_empty() {
                at += space;
            }
            let text = Text::colored(e.version.clone(), d::GRAY);
            let w = m.width(&text);
            pieces.push(Piece {
                text,
                x: at,
                w,
                copy: e.version.clone(),
                hover: "horizon.mods.screen.copy_version",
            });
            at += w;
        }
        let start = (width - at) / 2;
        for piece in &mut pieces {
            piece.x += start;
        }
        out.push(Placed {
            y,
            kind: Kind::Subtitle(pieces),
        });
        // Room for an update notice, and its spacer.
        y += 9 + 10;
        if let Some(status) = &e.status {
            let status = lines(status.clone());
            let rows = status.len() as i32;
            out.push(Placed {
                y,
                kind: Kind::Lines {
                    lines: status,
                    centered: true,
                },
            });
            y += 9 * rows + 9;
        }
        let pinned = y;
        if let Some(note) = &e.note {
            let note = d::label_lines(m, note, width - 12, usize::MAX, &Style::default());
            let rows = note.len() as i32;
            out.push(Placed {
                y,
                kind: Kind::Notice { lines: note },
            });
            y += 9 * rows + 9;
        }
        let license = if e.license.is_empty() {
            crate::lang::get("horizon.mods.screen.license.none")
        } else {
            e.license.clone()
        };
        let text = field(
            "horizon.mods.screen.license",
            &license,
            e.license_url.is_some(),
        );
        let text = if m.width(&text) > width {
            d::clip(m, &text, width)
        } else {
            text
        };
        let text_width = m.width(&text).min(width);
        out.push(Placed {
            y,
            kind: Kind::License {
                text,
                width: text_width,
                link: e.license_url.clone(),
            },
        });
        y += 9;
        for (key, value) in [
            ("horizon.mods.screen.authors", &e.authors),
            ("horizon.mods.screen.credits", &e.credits),
        ] {
            if value.is_empty() {
                continue;
            }
            let block = lines(field(key, value, false));
            let rows = block.len() as i32;
            out.push(Placed {
                y,
                kind: Kind::Lines {
                    lines: block,
                    centered: false,
                },
            });
            y += 9 * rows;
        }
        if !e.description.is_empty() {
            y += MAIN_PAD;
            out.push(Placed {
                y,
                kind: Kind::Rule,
            });
            y += 1 + MAIN_PAD;
            let block = lines(Text::literal(e.description.clone()));
            let rows = block.len() as i32;
            out.push(Placed {
                y,
                kind: Kind::Lines {
                    lines: block,
                    centered: false,
                },
            });
            y += 9 * rows;
        }
        (out, y + FRAME_PAD, pinned)
    }
    /// The panel's content height at `width`, measured without building the
    /// items (the panel must know whether the scrollbar takes six pixels
    /// before laying its items out at their final width).
    fn items_height(&self, m: &Measure, e: &Entry, width: i32) -> i32 {
        let mut y = FRAME_PAD;
        if e.icon.is_some() {
            y += BANNER_H;
        }
        y += MAIN_PAD;
        y += 9 * m.line_count(&Text::literal(e.name.clone()), width, ROWS) as i32;
        y += 9 + 10;
        if let Some(status) = &e.status {
            y += 9 * m.line_count(status, width, ROWS) as i32 + 9;
        }
        if let Some(note) = &e.note {
            y += 9 * m.line_count(note, width - 12, usize::MAX) as i32 + 9;
        }
        y += 9;
        for (key, value) in [
            ("horizon.mods.screen.authors", &e.authors),
            ("horizon.mods.screen.credits", &e.credits),
        ] {
            if value.is_empty() {
                continue;
            }
            y += 9 * m.line_count(&field(key, value, false), width, ROWS) as i32;
        }
        if !e.description.is_empty() {
            y += MAIN_PAD;
            y += 1 + MAIN_PAD;
            y += 9 * m.line_count(&Text::literal(e.description.clone()), width, ROWS) as i32;
        }
        y + FRAME_PAD
    }
    /// The panel's items for the selected mod, narrower by the scrollbar when they need one.
    fn panel_items(&self, m: &Measure, e: &Entry) -> (Vec<Placed>, i32, i32, i32) {
        let [_, _, panel_w, view] = self.geo().panel;
        if self.items_height(m, e, panel_w) <= view {
            let (items, content, pinned) = self.items(m, e, panel_w);
            debug_assert_eq!(content, self.items_height(m, e, panel_w));
            return (items, content, panel_w, pinned);
        }
        let width = (panel_w - SCROLLBAR_W).max(0);
        let (items, content, pinned) = self.items(m, e, width);
        // Keep at least three body lines and a third of the view useful.
        // Otherwise the whole pane scrolls, including an unusually tall status.
        let minimum_body = 27.max(view / 3);
        let pinned = if pinned + minimum_body <= view {
            pinned
        } else {
            0
        };
        (items, content, width, pinned)
    }

    /// A left click: what it asks of the game, and whether it sounds as a button.
    pub fn click(&mut self, m: &Measure, x: f64, y: f64) -> (Action, bool) {
        self.place();
        let g = self.geo();
        for (i, r) in g.footer.into_iter().enumerate() {
            if hit(r, x, y) {
                self.search.focused = false;
                let action = if i == 0 {
                    Action::OpenFolder
                } else {
                    Action::Back
                };
                return (action, true);
            }
        }
        if hit(g.search, x, y) {
            self.search.focused = true;
            self.list_focused = false;
            self.search.click(m, x, false, false);
            return (Action::None, false);
        }
        self.search.focused = false;
        if hit(g.sort, x, y) {
            self.descending = !self.descending;
            self.refresh();
            return (Action::None, true);
        }
        let [lx, _, lw, lh] = g.list;
        if hit(g.list, x, y) {
            self.list_focused = true;
            let scrollable = Scroll::max(self.list_content(), lh) > 0;
            if scrollable && x >= f64::from(lx + lw - SCROLLBAR_W) {
                self.list.held = Some(y);
                return (Action::None, false);
            }
            if let Some(entry) = self.row_at(&g, x, y, self.list.amount) {
                self.select(entry);
            }
            return (Action::None, false);
        }
        let Some(e) = self.current() else {
            return (Action::None, false);
        };
        for (i, r) in g.buttons.into_iter().enumerate() {
            if !hit(r, x, y) {
                continue;
            }
            let link = |url: &Option<String>| url.clone().map_or(Action::None, Action::Link);
            let action = match i {
                0 => link(&e.homepage),
                1 => link(&e.issues),
                _ => match (e.config, e.index) {
                    (true, Some(index)) => Action::Config(index),
                    _ => Action::None,
                },
            };
            return (action.clone(), action != Action::None);
        }
        if !hit(g.panel, x, y) {
            return (Action::None, false);
        }
        let e = e.clone();
        let (items, content, _, pinned) = self.panel_items(m, &e);
        self.panel_content.set(content);
        self.panel_pinned.set(pinned);
        let [panel_x, panel_y, panel_w, view] = g.panel;
        if Scroll::max(content, view) > 0
            && y >= f64::from(panel_y + pinned)
            && x >= f64::from(panel_x + panel_w + FRAME_PAD - SCROLLBAR_W)
        {
            self.panel.held = Some(y);
            return (Action::None, false);
        }
        for placed in &items {
            let fixed = placed.y < pinned;
            if !fixed && y < f64::from(panel_y + pinned) {
                continue;
            }
            let top = panel_y - if fixed { 0 } else { self.panel.amount as i32 };
            let row = |left: i32, w: i32| [panel_x + left, top + placed.y, w, 9];
            match &placed.kind {
                Kind::Subtitle(pieces) => {
                    for piece in pieces {
                        if hit(row(piece.x, piece.w), x, y) {
                            return (Action::Copy(piece.copy.clone()), false);
                        }
                    }
                }
                Kind::License {
                    width,
                    link: Some(url),
                    ..
                } if hit(row(0, *width), x, y) => {
                    return (Action::Link(url.clone()), false);
                }
                _ => {}
            }
        }
        (Action::None, false)
    }
    /// The pointer moved with the button held: a held scrollbar follows it.
    pub fn drag(&mut self, y: f64) {
        let g = self.geo();
        let content = self.list_content();
        self.list.drag(y, g.list[1], content, g.list[3]);
        let pinned = self.panel_pinned.get();
        self.panel.drag(
            y,
            g.panel[1] + pinned,
            self.panel_content.get() - pinned,
            g.panel[3] - pinned,
        );
    }
    pub fn release(&mut self) {
        self.list.held = None;
        self.panel.held = None;
    }
    /// The mouse wheel over the list or the panel.
    pub fn scroll(&mut self, x: f64, y: f64, amount: f64) {
        let g = self.geo();
        if hit(g.list, x, y) {
            let content = self.list_content();
            self.list
                .set(self.list.amount - amount * WHEEL_STEP, content, g.list[3]);
        } else if hit(
            [
                g.panel[0] - FRAME_PAD,
                g.panel[1],
                g.panel[2] + 2 * FRAME_PAD,
                g.panel[3],
            ],
            x,
            y,
        ) {
            let content = self.panel_content.get();
            self.panel
                .set(self.panel.amount - amount * WHEEL_STEP, content, g.panel[3]);
        }
    }

    /// Points the icon blits of `draws` at the atlas's icon slots and writes the icons into them.
    pub fn bind_icons(&self, draws: &mut [Draw], atlas: &HudAtlas, patches: &mut Vec<Patch>) {
        pack_screen::bind_icon_slots(&self.icons, draws, atlas, patches);
    }

    /// The screen's calls over the menu background. `blink_ms` is the time since the search box
    /// took the focus.
    pub fn draw(&self, m: &Measure, mouse: (i32, i32), blink_ms: u64, now_ms: i64) -> Vec<Draw> {
        let g = self.geo();
        let mut out = Vec::new();
        let prefix = if self.in_world { "inworld_" } else { "" };
        let separator_at = |out: &mut Vec<Draw>, name: &str, x: i32, y: i32, w: i32| {
            d::blit(
                out,
                &format!("textures/gui/{prefix}{name}_separator.png"),
                x,
                y,
                (0.0, 0.0),
                w,
                2,
                [32, 2],
            );
        };
        separator_at(&mut out, "header", 0, HEADER_H - 2, self.width);
        separator_at(&mut out, "footer", 0, self.height - FOOTER_H, self.width);
        let mut tooltip = None;

        // The sidebar: the search box and the sort button over the list.
        let hovered = self.search.contains(f64::from(mouse.0), f64::from(mouse.1));
        self.search
            .draw_hovered(&mut out, m, blink_ms, None, hovered);
        let [sx, sy, sw, sh] = g.sort;
        let sort_hover = d::inside(mouse, sx, sy, sw, sh);
        crate::widgets::widget_cursor(sort_hover, true);
        let sort = if self.descending { "z_to_a" } else { "a_to_z" };
        let name = format!("horizon.mods.screen.sort.{sort}");
        crate::widgets::record(
            &tr(&name).plain(),
            [sx as f32, sy as f32, sw as f32, sh as f32],
            true,
        );
        d::button(
            &mut out,
            m,
            &tr(&name),
            sx,
            sy,
            sw,
            sh,
            true,
            sort_hover,
            now_ms,
        );
        if sort_hover {
            tooltip = Some(tr(&format!("{name}.hover")));
        }
        let [px, py, panel_w, view] = g.panel;
        // `BackgroundWithPipingWidget`: the list's background and separators, with the frame's
        // 2 px inset on every side for the separators and the scrolling contents between them.
        let frame_w = panel_w + 2 * FRAME_PAD;
        d::blit(
            &mut out,
            &format!("textures/gui/{prefix}menu_list_background.png"),
            px - FRAME_PAD,
            py - FRAME_PAD,
            (0.0, 0.0),
            frame_w,
            view + 2 * FRAME_PAD,
            [32, 32],
        );
        separator_at(&mut out, "header", px - FRAME_PAD, py - FRAME_PAD, frame_w);
        separator_at(&mut out, "footer", px - FRAME_PAD, py + view, frame_w);

        self.draw_list(&mut out, m, &g);

        // The info panel's contents.
        let selected = self.current();
        if let Some(e) = selected {
            let (items, content, width, pinned) = self.panel_items(m, e);
            self.panel_content.set(content);
            self.panel_pinned.set(pinned);
            let scroll = self.panel.amount.min(f64::from(Scroll::max(content, view))) as i32;
            let body_top = py + pinned.min(view);
            let body_bottom = py + view;
            out.push(Draw::Scissor {
                x0: px - FRAME_PAD,
                y0: py,
                x1: px + panel_w + FRAME_PAD,
                y1: body_top,
            });
            let mut body = false;
            for placed in &items {
                if !body && placed.y >= pinned {
                    out.push(Draw::NoScissor);
                    out.push(Draw::Scissor {
                        x0: px - FRAME_PAD,
                        y0: body_top,
                        x1: px + panel_w + FRAME_PAD,
                        y1: body_bottom,
                    });
                    body = true;
                }
                let y = py + placed.y - if body { scroll } else { 0 };
                match &placed.kind {
                    Kind::Image { texture, size } => {
                        let x = px + (panel_w - size) / 2;
                        d::blit(
                            &mut out,
                            texture,
                            x,
                            y,
                            (0.0, 0.0),
                            *size,
                            *size,
                            [*size, *size],
                        );
                    }
                    Kind::Lines { lines, centered } => {
                        for (i, (line, w)) in lines.iter().enumerate() {
                            let line_y = y + 9 * i as i32;
                            if body && line_outside(m.0, line, line_y, body_top, body_bottom) {
                                continue;
                            }
                            let x = if *centered { px + (width - w) / 2 } else { px };
                            d::text(&mut out, line.clone(), x, line_y, d::WHITE, true);
                        }
                    }
                    Kind::Notice { lines } => {
                        for (i, (line, _)) in lines.iter().enumerate() {
                            let line_y = y + 9 * i as i32;
                            if body && line_outside(m.0, line, line_y, body_top, body_bottom) {
                                continue;
                            }
                            d::text(&mut out, line.clone(), px + 6, line_y, d::WHITE, true);
                        }
                    }
                    Kind::Subtitle(pieces) => {
                        for piece in pieces {
                            let x = px + piece.x;
                            d::text(&mut out, piece.text.clone(), x, y, d::WHITE, true);
                            if d::inside(mouse, x, y, piece.w, 9)
                                && hit(g.panel, mouse.0.into(), mouse.1.into())
                            {
                                tooltip = Some(tr(piece.hover));
                            }
                        }
                    }
                    Kind::License { text, .. } => {
                        d::text(&mut out, text.clone(), px, y, d::WHITE, true);
                    }
                    Kind::Rule => {
                        d::fill(
                            &mut out,
                            px + 4,
                            y + 1,
                            px + width - 4,
                            y + 2,
                            0xFF00_0000u32 as i32,
                        );
                        d::fill(
                            &mut out,
                            px + 4,
                            y,
                            px + width - 4,
                            y + 1,
                            0xFFAA_AAAAu32 as i32,
                        );
                    }
                }
            }
            out.push(Draw::NoScissor);
            self.panel.draw(
                &mut out,
                px + panel_w + FRAME_PAD - SCROLLBAR_W,
                py + pinned,
                content - pinned,
                view - pinned,
            );
        }
        let e = selected;
        let enabled = [
            e.is_some_and(|e| e.homepage.is_some()),
            e.is_some_and(|e| e.issues.is_some()),
            e.is_some_and(|e| e.config && e.index.is_some()),
        ];
        let labels = ["homepage", "issues", "config"];
        for ((r, active), label) in g.buttons.into_iter().zip(enabled).zip(labels) {
            let hover = d::inside(mouse, r[0], r[1], r[2], r[3]);
            crate::widgets::widget_cursor(hover, active);
            let text = tr(&format!("horizon.mods.screen.{label}"));
            crate::widgets::record(
                &text.plain(),
                [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32],
                active,
            );
            d::button(
                &mut out,
                m,
                &text,
                r[0],
                r[1],
                r[2],
                r[3],
                active,
                hover && active,
                now_ms,
            );
        }

        // The footer.
        let labels = [tr("horizon.mods.open_folder"), tr("gui.back")];
        for (i, (r, label)) in g.footer.into_iter().zip(&labels).enumerate() {
            let hover = d::inside(mouse, r[0], r[1], r[2], r[3]);
            crate::widgets::widget_cursor(hover, true);
            if i == 1 {
                crate::widgets::declare_action(
                    crate::widgets::Action::Back,
                    [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32],
                    true,
                );
            }
            crate::widgets::record(
                &label.plain(),
                [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32],
                true,
            );
            d::button(
                &mut out, m, label, r[0], r[1], r[2], r[3], true, hover, now_ms,
            );
        }
        if let Some(tooltip) = tooltip {
            d::tooltip(&mut out, m, &tooltip, mouse);
        }
        out
    }

    /// The sidebar's `ModsList`: an `ObjectSelectionList` of 28 px rows.
    fn draw_list(&self, out: &mut Vec<Draw>, m: &Measure, g: &Geo) {
        let [x, y, w, h] = g.list;
        let prefix = if self.in_world { "inworld_" } else { "" };
        let amount = self.list.amount as i32;
        d::blit(
            out,
            &format!("textures/gui/{prefix}menu_list_background.png"),
            x,
            y,
            ((x + w) as f32, (y + h + amount) as f32),
            w,
            h,
            [32, 32],
        );
        out.push(Draw::Scissor {
            x0: x,
            y0: y,
            x1: x + w,
            y1: y + h,
        });
        let content = self.list_content();
        let row_w = self.row_width(g);
        let left = x + 3;
        for (position, &i) in self.shown.iter().enumerate() {
            let top = y + 2 - amount + position as i32 * ROW_H;
            if top + ROW_H < y || top > y + h {
                continue;
            }
            let e = &self.entries[i];
            // A row a controller's focus can land on, while its middle, where a press goes, is in
            // view; the control socket's widget tree names it.
            if (y..y + h).contains(&(top + ROW_H / 2)) {
                let rect = [left as f32, top as f32, row_w as f32, ROW_H as f32];
                crate::widgets::record_as(&e.name, rect, true, crate::widgets::Kind::Row);
                crate::widgets::target_as(rect, crate::widgets::Kind::Row);
            }
            if self.selected == Some(i) {
                let border = if self.list_focused { -1 } else { -8355712 };
                d::fill(out, left, top, left + row_w, top + ROW_H, border);
                d::fill(
                    out,
                    left + 1,
                    top + 1,
                    left + row_w - 1,
                    top + ROW_H - 1,
                    -16777216,
                );
            }
            let (cx, cy) = (left + 2, top + 2);
            let icon = e.icon.as_deref().unwrap_or(UNKNOWN_ICON);
            d::blit(out, icon, cx, cy, (0.0, 0.0), ICON, ICON, [ICON, ICON]);
            let text_left = cx + 2 + ICON + 4;
            let room = row_w - (text_left - cx) - 4;
            if room <= 0 {
                continue;
            }
            d::string_widget(
                out,
                m,
                &Text::literal(e.name.clone()),
                text_left,
                cy + 4,
                room,
            );
            if !e.version.is_empty() {
                let version = Text::colored(e.version.clone(), d::GRAY);
                d::string_widget(out, m, &version, text_left, cy + 4 + 9, room);
            }
        }
        out.push(Draw::NoScissor);
        d::blit(
            out,
            &format!("textures/gui/{prefix}header_separator.png"),
            x,
            y - 2,
            (0.0, 0.0),
            w,
            2,
            [32, 2],
        );
        d::blit(
            out,
            &format!("textures/gui/{prefix}footer_separator.png"),
            x,
            y + h,
            (0.0, 0.0),
            w,
            2,
            [32, 2],
        );
        self.list.draw(out, x + w - SCROLLBAR_W, y, content, h);
        // A focus step off the rows in view scrolls the list before it leaves it.
        let max = Scroll::max(content, h);
        if max > 0 {
            let rect = [x as f32, y as f32, w as f32, h as f32];
            crate::widgets::scroll_area(rect, self.list.amount as f32, max as f32);
        }
    }
}

#[cfg(test)]
mod tests;
