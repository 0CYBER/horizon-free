//! Horizon's shader settings screen, on the settings shell (`settings_shell`): the shader packs in
//! `shaderpacks/` and the options of the picked one. Its pages are the pack list, then the pack's
//! own screens (a `shaders/` pack's `screen.NAME`s, a Horizon pack's `[[pages]]`), read from the
//! pack each time the rows are built; the shell draws and drives them, searches every screen,
//! collapses the screens into one row when the page list has no room for them, and has Undo. A
//! pack's changed options (both `shaders/` and Horizon packs) apply when Apply is pressed, when
//! switching packs, or when the screen closes, so multi-option tweaks rebuild the pack once in
//! the background instead of on every click.
use crate::gfx::output::RayStatus;
use crate::horizon_shader_api::{OptionKind, PageItem};
use crate::shader_pack_list::Kind;
use crate::{
    lang,
    options_ui::Event,
    settings::Settings,
    settings_shell::{self as shell, Group, Output, Row, Sheet, Value},
    text::Text,
};
use std::collections::BTreeMap;

/// A page of the screen: the pack list, or screen `.0` of the picked pack (`screens`, 0 its
/// main one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Packs,
    Screen(u16),
}

/// A row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    /// `s.shader_packs[.0]`: picks it, or turns it off when it is the pick.
    Pack(u16),
    /// Opens `shaderpacks/`.
    Folder,
    /// Option `.0` of the picked pack: of a `shaders/` pack, the `.0`th of its options by name;
    /// of a Horizon pack, its `[[options]]` entry.
    Option(u16),
    /// Opens screen `.0`.
    Link(u16),
    /// The next of a `shaders/` pack's profiles.
    Profile,
    /// Every option of the pack back to its default.
    Reset,
    /// Horizon's own Shadow Cache (`Graphics::shadow_cache`), for every pack: not the pack's.
    ShadowCache,
    /// Horizon's own Hardware Ray Tracing switch (`Graphics::ray_tracing`): Auto / On / Off.
    RayTracing,
}

const TITLE: &str = "Shaders";
const PACKS: &str = "Shader packs";
const GENERAL: &str = "General";
/// The groups: the packs, Horizon's own setting beside them, a pack's options.
const INSTALLED: &str = "Installed";
const BUILT_IN: &str = "Built-in settings";
const PACK_OPTIONS: &str = "Pack settings";
/// The line over the picked pack's screens in the page list.
const PACK_HEADING: &str = "%s settings";
/// What the strip says of a pack's own screens: they are the pack's, not Horizon's.
const PACK_SETTINGS: &str = "Settings made by the pack's author: they change only this pack.";
const NO_PACKS: &str = "No shader packs yet: open the pack folder and put some in it.";
const PICK_A_PACK: &str = "Pick a shader pack. Picking the one in use turns shaders off.";
const PENDING: &str = "Changed options apply with Apply, or when you leave.";
const APPLYING: &str = "Applying shader pack...";
/// Pack descriptions run longer than Horizon's own: the strip has room for a line more.
const NOTE_LINES: usize = 3;
/// Why a picked pack that declares `[ray_tracing]` draws without it.
const RAY_RESTART: &str = "Ray tracing: %s Until then the pack draws without it.";
const RAY_COMPILER: &str = "Ray tracing: %s This start's DirectX 12 shader compiler has none; the next start picks one that has. Until then the pack draws without it.";
const RAY_UNSUPPORTED: &str =
    "This GPU or graphics API has no ray tracing: the pack draws without it.";
const RAY_SOFTWARE_DISABLED: &str =
    "Software ray tracing is off under Auto: set Ray Tracing to On to enable it.";
const RAY_OFF: &str = "Ray tracing is off: HORIZON_RAY_TRACING is set to something other than 1.";
/// The row's short tag while the pack waits for a restart to trace rays.
const RAY_RESTART_TAG: &str = "Restart needed";
const RAY_SETTING_OFF: &str = "Ray tracing is off: the Ray Tracing setting is Off.";
/// Screens this many links from the main one, or fewer, are in the page list.
const LISTED_DEPTH: u8 = 1;

/// One of the picked pack's screens.
struct PackScreen {
    title: String,
    /// What the strip says while nothing on it is pointed at.
    about: String,
    items: Vec<Item>,
    /// How many links away from the main screen: the page list holds the first two levels.
    depth: u8,
}

/// The picked pack: its index in `s.shader_packs` and kind, and for a `shaders/` pack whether its
/// options (`s.shader_options`) are read.
fn picked(s: &Settings) -> Option<(usize, Kind)> {
    let i = s
        .shader_packs
        .iter()
        .position(|p| !s.horizon.shader_pack.is_empty() && p.key == s.horizon.shader_pack)?;
    Some((i, s.shader_packs[i].kind))
}

/// The picked `shaders/` pack's options, when they are the picked pack's.
fn classic(s: &Settings) -> Option<&crate::shader_options::ShaderOptions> {
    s.shader_options
        .as_ref()
        .filter(|o| o.pack == s.horizon.shader_pack)
}

/// The picked Horizon pack, and its index in `s.shader_packs`.
fn native(s: &Settings) -> Option<(usize, &crate::shader_pack_list::Entry)> {
    picked(s)
        .filter(|p| p.1 == Kind::Horizon)
        .map(|(i, _)| (i, &s.shader_packs[i]))
}

/// The `.0`th option name of a `shaders/` pack.
fn option_name(o: &crate::shader_options::ShaderOptions, i: u16) -> Option<&str> {
    o.options.keys().nth(usize::from(i)).map(String::as_str)
}

fn plain(t: Text) -> String {
    t.strip_legacy().plain()
}

/// The picked pack's screens, its main one first, then in the order their links are met.
fn screens(s: &Settings) -> Vec<PackScreen> {
    match picked(s) {
        Some((_, Kind::Classic)) => classic(s).map_or_else(Vec::new, classic_screens),
        Some((i, Kind::Horizon)) => native_screens(&s.shader_packs[i]),
        None => Vec::new(),
    }
}

fn classic_screens(o: &crate::shader_options::ShaderOptions) -> Vec<PackScreen> {
    use crate::horizon_shaders::ScreenItem;
    let keys: Vec<&String> = o.options.keys().collect();
    let mut names = vec![(String::new(), 0u8)];
    let mut out = Vec::new();
    let mut at = 0;
    while let Some((name, depth)) = names.get(at).cloned() {
        at += 1;
        let mut items = Vec::new();
        for item in o.screens.screen(&name).map_or(&[][..], |(items, _)| items) {
            match item {
                ScreenItem::Option(n) => {
                    if let Some(k) = keys.iter().position(|k| *k == n) {
                        items.push(Item::Option(k as u16));
                    }
                }
                ScreenItem::Screen(n) if o.screens.screen(n).is_some() => {
                    let k = match names.iter().position(|(m, _)| m == n) {
                        Some(k) => k,
                        None => {
                            names.push((n.clone(), depth.saturating_add(1)));
                            names.len() - 1
                        }
                    };
                    items.push(Item::Link(k as u16));
                }
                ScreenItem::Profile if !o.screens.profiles.is_empty() => items.push(Item::Profile),
                _ => {}
            }
        }
        let comment = |key: &str| o.comment(key).map(plain);
        let (title, about) = if name.is_empty() {
            items.push(Item::Reset);
            (lang::get(GENERAL), lang::get(PACK_SETTINGS))
        } else {
            let title = plain(o.screen_label(&name));
            let title = title.strip_suffix("...").unwrap_or(&title).to_owned();
            let about = comment(&format!("screen.{name}")).unwrap_or_default();
            (title, about)
        };
        out.push(PackScreen {
            title,
            about,
            items,
            depth,
        });
    }
    out
}

fn native_screens(pack: &crate::shader_pack_list::Entry) -> Vec<PackScreen> {
    let count = pack.options.len().min(pack.values.len());
    let reset = |mut items: Vec<Item>, first: bool| {
        if first {
            items.push(Item::Reset);
        }
        items
    };
    if pack.pages.is_empty() {
        if count == 0 {
            return Vec::new();
        }
        let items = (0..count).map(|o| Item::Option(o as u16)).collect();
        return vec![PackScreen {
            title: lang::get(GENERAL),
            about: lang::get(PACK_SETTINGS),
            items: reset(items, true),
            depth: 0,
        }];
    }
    // A page's depth: links from the first page are one away, the rest two.
    let linked: Vec<usize> = pack.pages[0]
        .items
        .iter()
        .filter_map(|i| match i {
            PageItem::Page(p) => Some(*p),
            _ => None,
        })
        .collect();
    pack.pages
        .iter()
        .enumerate()
        .map(|(i, page)| {
            let items = page
                .items
                .iter()
                .filter_map(|item| match *item {
                    PageItem::Option(o) if o < count => Some(Item::Option(o as u16)),
                    PageItem::Page(p) if p < pack.pages.len() && p != i => {
                        Some(Item::Link(p as u16))
                    }
                    _ => None,
                })
                .collect();
            PackScreen {
                title: if i == 0 {
                    lang::get(GENERAL)
                } else {
                    page.name.clone()
                },
                about: page.description.clone(),
                items: reset(items, i == 0),
                depth: match i {
                    0 => 0,
                    _ if linked.contains(&i) => 1,
                    _ => 2,
                },
            }
        })
        .collect()
}

/// A screen's name in the page list and over its rows.
fn screen_name(i: u16, screens: &[PackScreen]) -> String {
    let screen = screens.get(usize::from(i));
    screen.map_or_else(String::new, |s| s.title.clone())
}

/// A row as its name and its value; `None` makes it a button across the row.
fn parts(item: Item, s: &Settings, screens: &[PackScreen]) -> (String, Option<String>) {
    match item {
        Item::Pack(i) => {
            let pack = s.shader_packs.get(usize::from(i));
            let name = pack.map_or_else(String::new, |p| p.title.clone());
            (name, Some(String::new()))
        }
        Item::Folder => (lang::get("pack.openFolder"), None),
        Item::Link(i) => (format!("{}...", screen_name(i, screens)), None),
        Item::Reset => (lang::get("Reset all options"), None),
        Item::ShadowCache => (lang::get("Shadow Cache"), Some(String::new())),
        Item::RayTracing => (
            lang::get("Ray Tracing"),
            Some(lang::get(s.horizon.ray_tracing.label())),
        ),
        Item::Profile => match classic(s) {
            Some(o) => shell::name_and_value(&plain(o.profile_label())),
            None => (String::new(), None),
        },
        Item::Option(i) => {
            if let Some((_, pack)) = native(s) {
                let i = usize::from(i);
                let (Some(o), Some(v)) = (pack.options.get(i), pack.values.get(i)) else {
                    return (String::new(), None);
                };
                let value = crate::shader_pack_list::show_value(&o.kind, *v);
                return (o.name.clone(), Some(value));
            }
            match classic(s).and_then(|o| Some((o, option_name(o, i)?))) {
                Some((o, name)) => (plain(o.option_name(name)), Some(plain(o.value_text(name)))),
                None => (String::new(), None),
            }
        }
    }
}

/// A tick box's state, for a pack (picked) or an on/off option.
fn switch(item: Item, s: &Settings) -> Option<bool> {
    match item {
        Item::ShadowCache => Some(s.horizon.shadow_cache),
        Item::Pack(i) => Some(
            s.shader_packs
                .get(usize::from(i))
                .is_some_and(|p| p.key == s.horizon.shader_pack),
        ),
        Item::Option(i) => match picked(s)? {
            (p, Kind::Horizon) => {
                let pack = &s.shader_packs[p];
                let i = usize::from(i);
                match pack.options.get(i)?.kind {
                    OptionKind::Bool { .. } => Some(*pack.values.get(i)? != 0.0),
                    _ => None,
                }
            }
            (_, Kind::Classic) => {
                let o = classic(s)?;
                let name = option_name(o, i)?;
                o.options[name]
                    .switch
                    .then(|| o.value(name) == Some("true"))
            }
        },
        _ => None,
    }
}

/// A slider's position, for an option the pack shows as one.
fn slider(item: Item, s: &Settings) -> Option<f32> {
    let Item::Option(i) = item else { return None };
    match picked(s)? {
        (p, Kind::Horizon) => s.shader_packs[p].slider_position(usize::from(i)),
        (_, Kind::Classic) => {
            let o = classic(s)?;
            o.slider_position(option_name(o, i)?)
        }
    }
}

/// A slider's stops, which Left and Right step between: a `shaders/` option's values, a Horizon
/// float's steps from its minimum (the last one its maximum) or an int's whole numbers.
fn slider_steps(item: Item, s: &Settings) -> Option<u32> {
    let Item::Option(i) = item else { return None };
    let stops = match picked(s)? {
        (p, Kind::Horizon) => match s.shader_packs[p].options.get(usize::from(i))?.kind {
            OptionKind::Float { min, max, step, .. } => {
                crate::shader_pack_list::float_steps(min, max, step) as f32
            }
            OptionKind::Int { min, max, .. } => (max - min) as f32,
            _ => return None,
        },
        (_, Kind::Classic) => {
            let o = classic(s)?;
            o.options[option_name(o, i)?].values.len().saturating_sub(1) as f32
        }
    };
    (stops >= 1.0).then_some(stops as u32)
}

/// What a row does, or says of itself, for the strip and the search.
fn description(item: Item, s: &Settings, screens: &[PackScreen]) -> String {
    match item {
        Item::Pack(i) => {
            let Some(pack) = s.shader_packs.get(usize::from(i)) else {
                return String::new();
            };
            let kind = lang::get(match pack.kind {
                Kind::Horizon => "A Horizon shader pack.",
                Kind::Classic => "An OptiFine or Iris shader pack.",
            });
            let what = lang::get(if pack.key == s.horizon.shader_pack {
                "In use: press to turn shaders off."
            } else {
                "Press to use it."
            });
            format!("{kind} {what} ({})", pack.file)
        }
        Item::Folder => lang::get("Put shader pack .zip files or folders in it."),
        Item::Reset => lang::get("Puts every option of this pack back to its default."),
        Item::ShadowCache => {
            lang::get("Reuses the pack shadow map when sun, view and world match. Off by default.")
        }
        Item::RayTracing => lang::get(
            "Ray tracing for packs that use it: Auto as the pack asks, On always, Off never.",
        ),
        Item::Profile => classic(s)
            .and_then(|o| o.comment("profile"))
            .map(plain)
            .unwrap_or_else(|| lang::get("Sets many options at once, as the pack groups them.")),
        Item::Link(i) => screens
            .get(usize::from(i))
            .map(|s| s.about.clone())
            .unwrap_or_default(),
        Item::Option(i) => match native(s) {
            Some((_, pack)) => pack
                .options
                .get(usize::from(i))
                .map(|o| o.description.clone())
                .unwrap_or_default(),
            None => classic(s)
                .and_then(|o| o.comment(&format!("option.{}", option_name(o, i)?)))
                .map(plain)
                .unwrap_or_default(),
        },
    }
}

/// A row as the shell draws it: a tick box for a pack and an on/off option, a slider for an
/// option the pack shows as one, a value between `<` `>` for the other options and the profile,
/// a button across the row for the folder, a link and Reset.
fn row(item: Item, s: &Settings, screens: &[PackScreen]) -> Row<Item> {
    let (name, text) = parts(item, s, screens);
    let value = match (item, switch(item, s), slider(item, s), text) {
        (_, Some(on), ..) => Value::Switch(on),
        (_, None, Some(position), Some(text)) => Value::Slider {
            position,
            steps: slider_steps(item, s),
            text,
        },
        (Item::Option(_) | Item::Profile | Item::RayTracing, None, None, Some(text)) => {
            Value::Choice(text)
        }
        _ => Value::Press,
    };
    Row::new(item, name, value).about(description(item, s, screens))
}

fn refused_row(s: &Settings, refused: Option<&(String, String)>, i: u16) -> bool {
    let Some((id, file)) = refused else {
        return false;
    };
    s.horizon.shader_pack == *id
        && s.shader_packs.get(usize::from(i)).is_some_and(|pack| {
            // A refreshed list uses the filename as key when the manifest stops parsing.
            pack.kind == Kind::Horizon
                && (pack.key == *id
                    || (id.starts_with("horizon:") && pack.key == *file && pack.file == *file))
        })
}

pub(crate) fn shadow_cache_reason(cacheable: bool) -> Option<&'static str> {
    (!cacheable).then_some("Load a world with a pack that supports Shadow Cache.")
}

/// The pack list and Horizon's own settings beside it.
fn pack_sheet(
    s: &Settings,
    cacheable: bool,
    refused: Option<&(String, String)>,
) -> Sheet<Tab, Item> {
    let packs = (0..s.shader_packs.len()).map(|i| Item::Pack(i as u16));
    let installed = packs.chain([Item::Folder]);
    let about = lang::get(if s.shader_packs.is_empty() {
        NO_PACKS
    } else {
        PICK_A_PACK
    });
    let groups = vec![
        Group {
            name: INSTALLED,
            rows: installed
                .map(|item| {
                    if let Item::Pack(i) = item
                        && refused_row(s, refused, i)
                    {
                        let pack = &s.shader_packs[usize::from(i)];
                        return Row::new(item, pack.title.clone(), Value::Switch(false)).about(
                            lang::get("Shader pack refused. Press to clear the selection."),
                        );
                    }
                    row(item, s, &[])
                })
                .collect(),
        },
        Group {
            name: BUILT_IN,
            rows: vec![
                row(Item::ShadowCache, s, &[]).inactive(shadow_cache_reason(cacheable)),
                row(Item::RayTracing, s, &[]),
            ],
        },
    ];
    Sheet::new(Tab::Packs, lang::get(PACKS), about, groups)
}

/// The picked pack's name, over its screens in the page list.
pub(crate) fn pack_name(s: &Settings) -> &str {
    match native(s) {
        Some((_, pack)) => pack.title.as_str(),
        None => (s.horizon.shader_pack)
            .strip_suffix(".zip")
            .unwrap_or(&s.horizon.shader_pack),
    }
}

/// The picked pack declares `[ray_tracing]` and the renderer (`rays`) traces none for it: why,
/// after the pack's row's description and the pack list's and the pack's main screen's.
fn ray_note(s: &Settings, rays: Option<RayStatus>, sheets: &mut [Sheet<Tab, Item>]) {
    let Some((i, _)) = native(s).filter(|(_, p)| p.traces) else {
        return;
    };
    let note = match rays {
        None | Some(RayStatus::Ready) => return,
        Some(RayStatus::Restart) => lang::tr(RAY_RESTART, &[&lang::get("options.needsRestart")]),
        Some(RayStatus::Compiler) => lang::tr(RAY_COMPILER, &[&lang::get("options.needsRestart")]),
        Some(RayStatus::Unsupported) => lang::get(RAY_UNSUPPORTED),
        Some(RayStatus::SoftwareDisabled) => lang::get(RAY_SOFTWARE_DISABLED),
        Some(RayStatus::Off) => lang::get(off_note(
            s.horizon.ray_tracing,
            std::env::var_os("HORIZON_RAY_TRACING").is_some(),
        )),
    };
    let tag = matches!(rays, Some(RayStatus::Restart | RayStatus::Compiler))
        .then(|| lang::get(RAY_RESTART_TAG));
    for sheet in sheets.iter_mut() {
        if matches!(sheet.id, Tab::Packs | Tab::Screen(0)) {
            // A line of its own above the description: a long description must not push the
            // reason the pack draws without rays out of the strip.
            sheet.warning = Some(note.clone());
        }
        let rows = sheet.groups.iter_mut().flat_map(|g| &mut g.rows);
        for row in rows.filter(|r| r.id == Item::Pack(i as u16)) {
            row.warning = Some(note.clone());
            row.tag = tag.clone();
        }
    }
}

/// Why ray tracing is off (`RayStatus::Off`), under the Ray Tracing `setting`: the variable
/// overrides the setting while it is set (`overridden`), so only Off without it is the setting's.
fn off_note(setting: crate::graphics::RayTracingMode, overridden: bool) -> &'static str {
    if !overridden && setting == crate::graphics::RayTracingMode::Off {
        RAY_SETTING_OFF
    } else {
        RAY_OFF
    }
}

/// The shader screen. Its rows read the settings; what it keeps is for Undo and batched Apply.
#[derive(Default)]
pub(crate) struct ShaderScreen {
    /// The last saved values of each Horizon pack edited while this screen is open, by `Entry::key`:
    /// a pack whose current `values` differ from these waits for Apply, leaving, or switching packs.
    native_saved: BTreeMap<String, Vec<f64>>,
    /// The values this screen actually saved to disk for a Horizon pack (via Apply or switching
    /// away), by `Entry::key`: Undo writes `before`'s values back over them.
    native_written: BTreeMap<String, Vec<f64>>,
    /// The values this screen saved to a `shaders/` pack's file (picking another pack, Apply),
    /// by pack: Undo puts back the ones the screen opened with over them.
    written: BTreeMap<String, BTreeMap<String, String>>,
    /// What the renderer's ray tracing is to a pack that asks for it (`OptionsUi::draw`).
    pub(crate) rays: Option<RayStatus>,
    pub(crate) cacheable_shadows: bool,
    /// Whether a shader pack is currently compiling in the background (`OptionsUi::draw`).
    pub(crate) loading: bool,
    pub(crate) refused: Option<(String, String)>,
}

impl ShaderScreen {
    /// The picked `shaders/` pack's options are saved: what Undo has to put back over.
    fn saving(&mut self, s: &Settings) {
        if let Some(o) = s.shader_options.as_ref() {
            self.written.insert(o.pack.clone(), o.chosen.clone());
        }
    }

    /// Remembers a Horizon pack's on-disk values before the first unsaved edit to it.
    fn record_native_saved(&mut self, pack: &crate::shader_pack_list::Entry) {
        self.native_saved
            .entry(pack.key.clone())
            .or_insert_with(|| pack.values.clone());
    }

    /// Whether `pack` has unsaved option edits waiting for Apply or leaving.
    fn native_pack_pending(&self, pack: &crate::shader_pack_list::Entry) -> bool {
        self.native_saved
            .get(&pack.key)
            .is_some_and(|saved| *saved != pack.values)
    }

    /// Saves pending edits of Horizon pack `i`, if any, returning its `NativePackOptions` event.
    fn save_native_pack(&mut self, s: &Settings, i: usize) -> Option<Event> {
        let pack = s.shader_packs.get(i)?;
        if !self.native_pack_pending(pack) {
            return None;
        }
        self.native_saved
            .insert(pack.key.clone(), pack.values.clone());
        self.native_written
            .insert(pack.key.clone(), pack.values.clone());
        Some(Event::NativePackOptions(i))
    }

    /// Flushes any unsaved Horizon pack option edits when leaving the shader screen.
    pub(crate) fn flush_native(&mut self, s: &Settings) -> Vec<Event> {
        let mut events = Vec::new();
        for i in 0..s.shader_packs.len() {
            if let Some(event) = self.save_native_pack(s, i) {
                events.push(event);
            }
        }
        self.native_saved.clear();
        self.native_written.clear();
        events
    }

    /// Picks `next_pack` (empty for none), saving any unsaved options of the outgoing pack and
    /// returning the events the Shader Packs screen emits.
    pub fn pick_pack(&mut self, s: &mut Settings, next_pack: String) -> Vec<Event> {
        let native = native(s).map(|p| p.0);
        let mut events = Vec::new();
        // The last pack's changed options are kept before the next one's are read.
        if s.shader_options.as_ref().is_some_and(|o| o.changed) {
            self.saving(s);
            events.push(Event::ShaderOptions);
        }
        if let Some(prev) = native
            && let Some(event) = self.save_native_pack(s, prev)
        {
            events.push(event);
        }
        s.set_shader_pick(next_pack);
        events.push(Event::ShaderPack);
        events.push(Event::OpenShaderOptions);
        events
    }
}

impl shell::Screen for ShaderScreen {
    type Page = Tab;
    type Row = Item;
    fn title(&self) -> &'static str {
        TITLE
    }
    fn note_lines(&self) -> usize {
        NOTE_LINES
    }
    fn side(&self) -> Vec<String> {
        if self.loading {
            vec![lang::get(APPLYING)]
        } else {
            Vec::new()
        }
    }
    /// The rows read the packs, the pick, its options, the Shadow Cache and the loading state.
    fn stamp(&self, s: &Settings) -> u64 {
        let packs: Vec<_> = (s.shader_packs.iter())
            .map(|p| (&p.key, &p.title, &p.values, p.options.len(), p.pages.len()))
            .collect();
        let options = (s.shader_options.as_ref()).map(|o| (&o.pack, &o.chosen, o.changed));
        let h = &s.horizon;
        shell::stamp_of(&(
            &h.shader_pack,
            &s.extras.last_shader_pack,
            h.shadow_cache,
            h.ray_tracing,
            packs,
            options,
            self.rays,
            self.cacheable_shadows,
            self.loading,
            &self.refused,
            self.pending(s),
        ))
    }
    /// The pack list, then the picked pack's screens under its name: those the main screen links
    /// to in the page list, the ones farther in opened by their links.
    fn sheets(&self, s: &Settings) -> Vec<Sheet<Tab, Item>> {
        let screens = screens(s);
        let pending = self.pending(s);
        let mut sheets = vec![pack_sheet(s, self.cacheable_shadows, self.refused.as_ref())];
        for (i, screen) in screens.iter().enumerate() {
            let about = if pending {
                lang::get(PENDING)
            } else {
                screen.about.clone()
            };
            let rows = (screen.items.iter())
                .map(|&item| row(item, s, &screens))
                .collect();
            let groups = vec![Group {
                name: PACK_OPTIONS,
                rows,
            }];
            let mut sheet = Sheet::new(Tab::Screen(i as u16), screen.title.clone(), about, groups);
            sheet.listed = screen.depth <= LISTED_DEPTH;
            sheet.heading = (i == 0).then(|| lang::tr(PACK_HEADING, &[&pack_name(s)]));
            sheets.push(sheet);
        }
        ray_note(s, self.rays, &mut sheets);
        sheets
    }
    fn link(&self, item: Item) -> Option<Tab> {
        match item {
            Item::Link(i) => Some(Tab::Screen(i)),
            _ => None,
        }
    }
    /// A pack is picked (or turned off) and saved, the last pack's changed options first; an
    /// option steps (back with Shift) and waits for Apply or leaving; the folder opens.
    fn press(&mut self, s: &mut Settings, item: Item, back: bool) -> Vec<Output> {
        let changed = vec![Output::Event(Event::Changed)];
        let pack = s.horizon.shader_pack.clone();
        let native = native(s).map(|p| p.0);
        match item {
            Item::Pack(i) => {
                let Some(p) = s.shader_packs.get(usize::from(i)) else {
                    return Vec::new();
                };
                let next_pack =
                    if s.horizon.shader_pack == p.key || refused_row(s, self.refused.as_ref(), i) {
                        String::new()
                    } else {
                        p.key.clone()
                    };
                self.pick_pack(s, next_pack)
                    .into_iter()
                    .map(Output::Event)
                    .collect()
            }
            Item::Folder => vec![Output::Event(Event::OpenShaderPackFolder)],
            Item::ShadowCache => {
                s.horizon.shadow_cache = !s.horizon.shadow_cache;
                changed
            }
            Item::RayTracing => {
                let all = crate::graphics::RayTracingMode::ALL;
                let at = all
                    .iter()
                    .position(|&m| m == s.horizon.ray_tracing)
                    .unwrap_or(0);
                let next = if back {
                    (at + all.len() - 1) % all.len()
                } else {
                    (at + 1) % all.len()
                };
                s.horizon.ray_tracing = all[next];
                changed
            }
            // The shell follows a link (`link`).
            Item::Link(_) => Vec::new(),
            Item::Profile => match s.shader_options.as_mut().filter(|o| o.pack == pack) {
                Some(o) => {
                    o.next_profile();
                    changed
                }
                None => Vec::new(),
            },
            Item::Reset => match native {
                Some(p) => {
                    self.record_native_saved(&s.shader_packs[p]);
                    s.shader_packs[p].reset_options();
                    changed
                }
                None => match s.shader_options.as_mut().filter(|o| o.pack == pack) {
                    Some(o) => {
                        o.reset();
                        changed
                    }
                    None => Vec::new(),
                },
            },
            Item::Option(i) => match native {
                Some(p) => {
                    self.record_native_saved(&s.shader_packs[p]);
                    if s.shader_packs[p].step_option(usize::from(i), back, false) {
                        changed
                    } else {
                        Vec::new()
                    }
                }
                None => {
                    let options = s.shader_options.as_mut().filter(|o| o.pack == pack);
                    match options.and_then(|o| Some((option_name(o, i)?.to_owned(), o))) {
                        Some((name, o)) => {
                            o.cycle(&name, back);
                            changed
                        }
                        None => Vec::new(),
                    }
                }
            },
        }
    }
    /// A slider moves an option to the value nearest it; changes wait for Apply or leaving.
    fn slide(&mut self, s: &mut Settings, item: Item, position: f32) {
        let Item::Option(i) = item else {
            return;
        };
        if let Some((p, _)) = native(s) {
            self.record_native_saved(&s.shader_packs[p]);
            s.shader_packs[p].set_slider_position(usize::from(i), position);
            return;
        }
        let pack = s.horizon.shader_pack.clone();
        if let Some(o) = s.shader_options.as_mut().filter(|o| o.pack == pack)
            && let Some(name) = option_name(o, i).map(str::to_owned)
        {
            o.set_position(&name, position);
        }
    }
    /// With the "Scroll wheel changes settings" extra, the wheel steps an option between `<` `>`
    /// and the profile (up goes back); the other rows leave it to scroll the list.
    fn wheel_step(&mut self, s: &mut Settings, item: Item, back: bool) -> Option<Vec<Output>> {
        let steps = match item {
            Item::Profile | Item::RayTracing => true,
            Item::Option(_) => switch(item, s).is_none() && slider(item, s).is_none(),
            _ => false,
        };
        if !steps {
            return None;
        }
        let mut outputs = vec![Output::Event(Event::ButtonClick)];
        outputs.extend(self.press(s, item, back));
        Some(outputs)
    }
    fn undoes(&self) -> bool {
        true
    }
    /// The pick, the Shadow Cache, the Horizon packs' options (saved back when this screen had
    /// already written over them) and the options of the `shaders/` pack picked when the screen
    /// opened (saved when it closes, or Apply), as the screen opened with them. Another
    /// `shaders/` pack keeps what was saved for it.
    fn undo(&mut self, s: &mut Settings, before: &Settings) -> Vec<Output> {
        let mut outputs = Vec::new();
        s.horizon.shadow_cache = before.horizon.shadow_cache;
        s.horizon.ray_tracing = before.horizon.ray_tracing;
        for (i, pack) in s.shader_packs.iter_mut().enumerate() {
            let Some(was) = before.shader_packs.iter().find(|p| p.key == pack.key) else {
                continue;
            };
            if was.values != pack.values {
                pack.values = was.values.clone();
            }
            if self
                .native_written
                .get(&pack.key)
                .is_some_and(|written| *written != was.values)
            {
                self.native_saved
                    .insert(pack.key.clone(), was.values.clone());
                self.native_written
                    .insert(pack.key.clone(), was.values.clone());
                outputs.push(Output::Event(Event::NativePackOptions(i)));
            }
        }
        if s.horizon.shader_pack != before.horizon.shader_pack {
            // The pick goes back with its options as they were; what this screen saved over
            // them is saved again when it closes. The other pack's changes are dropped.
            s.horizon.shader_pack = before.horizon.shader_pack.clone();
            s.extras.last_shader_pack = before.extras.last_shader_pack.clone();
            s.shader_options = before.shader_options.clone();
            if let Some(o) = s.shader_options.as_mut()
                && let Some(written) = self.written.get(&o.pack)
            {
                o.saved_as(written.clone());
            }
            outputs.push(Output::Event(Event::ShaderPack));
            if s.shader_options.is_none() {
                outputs.push(Output::Event(Event::OpenShaderOptions));
            }
        } else {
            if s.extras.last_shader_pack != before.extras.last_shader_pack {
                s.extras.last_shader_pack = before.extras.last_shader_pack.clone();
                outputs.push(Output::Event(Event::ShaderPack));
            }
            if let Some(o) = s.shader_options.as_mut()
                && let Some(was) = before.shader_options.as_ref().filter(|w| w.pack == o.pack)
            {
                o.restore(was.chosen.clone());
            }
        }
        outputs
    }
    /// Undo shows exactly while the pick, the Shadow Cache or a pack's options (visible or already
    /// written to disk by Apply) differ from what the screen opened with.
    fn differs(&self, s: &Settings, before: &Settings) -> Option<bool> {
        let native = s.shader_packs.iter().any(|pack| {
            let was = before.shader_packs.iter().find(|p| p.key == pack.key);
            was.is_some_and(|was| {
                was.values != pack.values
                    || self
                        .native_written
                        .get(&pack.key)
                        .is_some_and(|written| *written != was.values)
            })
        });
        let options = match (classic(s), before.shader_options.as_ref()) {
            (Some(o), Some(was)) => o.pack == was.pack && o.chosen != was.chosen,
            _ => false,
        };
        let h = (&s.horizon, &before.horizon);
        let pick = h.0.shader_pack != h.1.shader_pack
            || s.extras.last_shader_pack != before.extras.last_shader_pack;
        Some(
            pick || h.0.shadow_cache != h.1.shadow_cache
                || h.0.ray_tracing != h.1.ray_tracing
                || native
                || options,
        )
    }
    /// Changed options of either kind wait for Apply until the pack rebuilds with them.
    fn pending(&self, s: &Settings) -> bool {
        classic(s).is_some_and(|o| o.changed)
            || native(s).is_some_and(|(_, pack)| self.native_pack_pending(pack))
    }
    /// The options are saved, and the pack rebuilds with them.
    fn apply(&mut self, s: &mut Settings) -> Vec<Output> {
        let mut outputs = Vec::new();
        if classic(s).is_some_and(|o| o.changed) {
            self.saving(s);
            outputs.push(Output::Event(Event::ShaderOptions));
            outputs.push(Output::Event(Event::OpenShaderOptions));
        }
        if let Some((p, _)) = native(s)
            && let Some(event) = self.save_native_pack(s, p)
        {
            outputs.push(Output::Event(event));
        }
        outputs
    }
}

#[cfg(test)]
mod tests;
