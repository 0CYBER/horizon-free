//! The options screens: OptionsScreen, Video Settings, Music & Sounds,
//! Controls, Key Binds, Mouse Settings, Chat Settings, Accessibility,
//! Language and Resource Packs, laid out like vanilla's HeaderAndFooter /
//! OptionsList screens and drawn with the shared widgets.
mod draw;
mod input;
mod opt;
mod pack_drop;
mod rows;
#[cfg(test)]
use opt::preset_from_slider;
pub use opt::{apply_preset, set_slider};
use opt::{drag_slider, graphics_api_tooltip};
use rows::{
    ListRows, MIN_KEY_GUI, Row, directional_audio_tooltip, narrate_widget, option_widget,
    tooltip_text,
};

use crate::horizon_optifine::better_grass::Mode as BetterGrassMode;
use horizon_core::java_number::{float_to_string, format_fixed2};
use std::time::Instant;

pub use opt::Opt;

/// `CommonLinks.SYMLINK_HELP`, shared by the world and pack symlink warnings.
pub const SYMLINK_HELP: &str = "https://aka.ms/MinecraftSymLinks";

#[path = "options_ui_widgets.rs"]
mod widgets;
use crate::{
    gamepad::{self, GlyphStyle},
    hdr_calibration::Picture,
    hud::{HudAtlas, HudBatch, rgba},
    keybinds::{self, CATEGORIES, KeyBinds},
    lang::{self, LanguageInfo},
    settings::{SOUND_SOURCES, Settings},
    settings_shell as shell,
    text::{self, Style, Text},
    ui,
};
pub(crate) use widgets::{button, inactive};

#[path = "options_ui_values.rs"]
mod values;
pub(crate) use values::{chat_delay_label, chat_px, generic, on_off, percent};

mod layout;
mod shell_pages;

use self::layout::OptionsLayout;
#[path = "options_ui_wheel.rs"]
mod wheel;
pub(crate) use wheel::slider_unsnapped;

fn tr(key: &str) -> Text {
    Text::translate(key, &[])
}

pub use crate::extras::HORIZON_EXTRAS;
fn horizon_extras() -> bool {
    HORIZON_EXTRAS.load(std::sync::atomic::Ordering::Relaxed)
}
/// `text` cut into lines of at most `width` characters, at spaces where it has them.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let len = line.chars().count();
        if len > 0 && len + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        while line.chars().count() > width {
            let rest: String = line.chars().skip(width).collect();
            line = line.chars().take(width).collect();
            lines.push(std::mem::replace(&mut line, rest));
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}
/// Setting `j` of the native mod in row `i` of Options > Mods.
fn mod_setting(s: &Settings, i: u16, j: u16) -> Option<&crate::mod_list::NativeSetting> {
    s.mods
        .installed
        .get(usize::from(i))?
        .native
        .as_ref()?
        .settings
        .get(usize::from(j))
}
/// A native mod's setting as its row says it: the label, then the value.
fn mod_setting_label(setting: &crate::mod_list::NativeSetting) -> Text {
    use crate::mod_list::NativeSettingValue as V;
    let value = match &setting.value {
        V::Toggle(on) => on_off(*on),
        V::Choice { options, index } => options
            .get(*index)
            .map_or_else(|| Text::literal(""), |o| tr(o)),
        V::Range { value, .. } => {
            let shown = format_fixed2(*value);
            Text::literal(shown.trim_end_matches('0').trim_end_matches('.'))
        }
        V::Color(rgb) => Text::literal(format!("#{rgb:06X}")).with_color(*rgb),
        // Their rows are fields under the label, not a button that says the value.
        V::Text { .. } | V::TextList { .. } => return tr(&setting.label),
    };
    Text::option_name_value(tr(&setting.label), value)
}
/// A music track's name as its row shows it: the file, without its folder
/// (`minecraft:music/game/calm1` -> `calm1`; the group names the situation).
fn track_name(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}
pub(crate) enum Kind {
    /// Slider position 0..1.
    Slider(f32),
    Cycle,
}
/// `PlayerModelPart` keys, in vanilla's bit order (`modelPart_*` in options.txt).
const MODEL_PART_KEYS: [&str; 7] = [
    "modelPart_cape",
    "modelPart_jacket",
    "modelPart_left_sleeve",
    "modelPart_right_sleeve",
    "modelPart_left_pants_leg",
    "modelPart_right_pants_leg",
    "modelPart_hat",
];
/// The Accessibility Settings page:
/// `AccessibilityOptionsScreen.options`, with the Controls link inserted separately.
pub(crate) const ACCESSIBILITY_OPTIONS: &[Opt] = &[
    Opt::Narrator,
    Opt::ShowSubtitles,
    Opt::HighContrast,
    Opt::MenuBlur,
    Opt::TextBackgroundOpacity,
    Opt::TextBackground,
    Opt::ChatOpacity,
    Opt::ChatLineSpacing,
    Opt::ChatDelay,
    Opt::NotificationDisplayTime,
    Opt::ViewBobbing,
    Opt::DistortionEffects,
    Opt::FovEffects,
    Opt::DarknessPulsing,
    Opt::DamageTilt,
    Opt::GlintSpeed,
    Opt::GlintStrength,
    Opt::HideLightningFlashes,
    Opt::MonochromeLogo,
    Opt::PanoramaSpeed,
    Opt::HideSplashTexts,
    Opt::AllowModScreenReplacement,
    Opt::NarratorHotkey,
    Opt::RotateWithMinecarts,
    Opt::HighContrastBlockOutlines,
];

/// `ControlsScreen.options`: the controls added by Java Edition 26.3, in
/// their vanilla order. The macOS-only Control-click switch is omitted on
/// other platforms just as `InputQuirks.EMULATE_RIGHT_CLICK_WITH_CTRL_KEY`
/// does in Java.
pub(crate) fn vanilla_control_options() -> Vec<Opt> {
    let mut options = vec![
        Opt::ToggleCrouch,
        Opt::ToggleSprint,
        Opt::ToggleAttack,
        Opt::ToggleUse,
        Opt::AutoJump,
        Opt::SprintWindow,
        Opt::QuitShortcuts,
    ];
    if cfg!(target_os = "macos") {
        options.push(Opt::CtrlClickEmulatesRightClick);
    }
    options.push(Opt::OperatorItemsTab);
    options
}

/// `MouseSettingsScreen.options` in Java Edition 26.3, in vanilla order.
pub(crate) const MOUSE_OPTIONS: &[Opt] = &[
    Opt::Sensitivity,
    Opt::WheelSensitivity,
    Opt::DiscreteScroll,
    Opt::InvertX,
    Opt::InvertY,
    Opt::AllowCursorChanges,
];

/// `selected_key` while a key a native mod registered waits (`selected_mod_key`).
const MOD_KEY: &str = "horizon.modKey";

/// The id of mod `i`'s registered key `k` in `mods.installed`, with the mod's id.
fn mod_mapping(s: &Settings, i: usize, k: usize) -> Option<(String, String)> {
    let m = s.mods.installed.get(i)?;
    let mapping = m.native.as_ref()?.mappings.get(k)?;
    Some((m.id.clone(), mapping.id.clone()))
}

fn key_conflicts(
    s: &Settings,
    owner: &str,
    id: &str,
    key: &str,
    modifiers: u32,
    context: crate::mod_list::KeyConflictContext,
    at_default: bool,
) -> Vec<String> {
    use crate::mod_list::{KeyConflictContext, bindings_conflict};
    let binding = (key, modifiers, context, at_default);
    let mut conflicts = Vec::new();
    for &(name, _, _) in keybinds::all_mappings() {
        if !(owner.is_empty() && name == id)
            && bindings_conflict(
                binding,
                (
                    s.keys.get(name),
                    0,
                    KeyConflictContext::Universal,
                    s.keys.is_default(name),
                ),
            )
        {
            conflicts.push(lang::get(name));
        }
    }
    for installed in &s.mods.installed {
        for mapping in installed.native.iter().flat_map(|page| &page.mappings) {
            if installed.id == owner && mapping.id == id {
                continue;
            }
            let (other_key, other_modifiers) = s.mods.binding(
                &installed.id,
                &mapping.id,
                (&mapping.key, mapping.modifiers),
            );
            if bindings_conflict(
                binding,
                (
                    &other_key,
                    other_modifiers,
                    mapping.context,
                    other_key == mapping.key && other_modifiers == mapping.modifiers,
                ),
            ) {
                conflicts.push(lang::get(&mapping.label));
            }
        }
    }
    conflicts
}

/// A native mod's title or key category on Controls: bold and underlined, centred on the row at `y`.
fn section_title(text: Text, y: f32, w: f32) -> Widget {
    Widget {
        x: 0.0,
        y: y + 7.0,
        w,
        h: 9.0,
        kind: WKind::Text {
            text: text.with_style(&Style {
                bold: Some(true),
                underlined: Some(true),
                ..Style::default()
            }),
            color: u32::MAX,
            centered: true,
        },
        list: false,
        row: 0,
    }
}

/// A registered key's binding as Controls shows it: its modifiers' key names, then its key's.
pub fn binding_text(key: &str, modifiers: u32) -> Text {
    let mut text = Text::empty();
    for (bit, name) in [
        (crate::mod_list::SHIFT, "key.keyboard.left.shift"),
        (crate::mod_list::CONTROL, "key.keyboard.left.control"),
        (crate::mod_list::ALT, "key.keyboard.left.alt"),
    ] {
        if modifiers & bit != 0 {
            text = text.append(keybinds::display_name(name)).append(" + ");
        }
    }
    text.append(keybinds::display_name(key))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Main,
    Video,
    Sound,
    Controls,
    KeyBinds,
    Mouse,
    Chat,
    Accessibility,
    Language,
    Font,
    Packs,
    Mods,
    /// Browse mods: the registry's content mods, searched (`mod_browser`).
    ModBrowser,
    /// One registry project's page: `OptionsUi::mod_project`.
    ModProject,
    /// A native mod's settings page: its index in `mods.installed`.
    NativeMod(usize),
    /// A page a crate registered (`horizon_hooks::pages`): its index in `OptionsUi::pages`.
    Added(usize),
    /// Horizon's shader packs, either kind (`shader_pack_list`).
    ShaderPacks,
    /// The picked pack's options: the shader screen (`shader_ui`) at the pack's main screen.
    ShaderOptions,
    /// The selected resource packs' Polytone options (`pack_options_ui`), from the pack screen.
    PackOptions,
    /// Horizon's graphics settings (`graphics_ui`).
    Graphics,
    GraphicsAdvanced,
    GraphicsHdr,
    /// HDR calibration, full screen (`calibration`).
    HdrCalibration,
    /// Horizon's controller settings and button binds.
    Controller,
    PadBinds,
    /// The radial menu's pages (`radial_editor`), on the settings shell, and a page's name.
    ControllerRadial,
    ControllerRadialName,
    /// The list of every action for one of its slots.
    ControllerRadialPick,
    Extras,
    /// PvP & HUD (`pvp`): the extras a PvP player sets, on their own page.
    Pvp,
    /// CreditsAndAttributionScreen.
    Credits,
    /// Horizon Settings: every page Horizon adds, as a mod's settings
    /// screen hangs off vanilla's Options.
    Horizon,
    /// AI Agent: agent control on or off, whether an agent is connected, the connection details.
    Agent,
    /// SkinCustomizationScreen: the skin layers and Main Hand.
    Skin,
    /// OnlineOptionsScreen: server listing, Realms and friends notifications.
    Online,
    /// Splitscreen: the profile another player joins as (`split_profiles`).
    SplitProfiles,
    /// Splitscreen: the monitor map and draft window arrangement.
    SplitSetup,
    /// The built-in music tracks, by situation: play one, turn any off
    /// (vanilla's `minecraft:audio/background_music` pools).
    Music,
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Act {
    None,
    Push(Page),
    Done,
    Cycle(Opt),
    Extra(crate::extras::Item),
    Key(&'static str),
    ResetKey(&'static str),
    ResetKeys,
    /// A native mod's key (mod, key) waits for a key; a button of its page.
    /// A key a native mod registered (mod, mapping) waits for a key, or is reset.
    ModKey(usize, usize),
    ResetModKey(usize, usize),
    /// Setting `.1` of native mod `.0`'s page clicked: a toggle, choice or colour steps on.
    NativeSetting(usize, usize),
    /// Entry `.2` of the text or text list setting `.1` of native mod `.0`: its text field.
    NativeField(usize, usize, usize),
    /// A text list's add button.
    NativeAdd(usize, usize),
    /// A text list's button that removes entry `.2`.
    NativeRemove(usize, usize, usize),
    /// Browse mods: the page of listing `.0` of `mod_browser`.
    ModProject(usize),
    /// The open project page's Install or Update.
    InstallMod,
    /// The open project page's page on the website.
    OpenModPage,
    /// Accessibility's "Accessibility Help" link
    /// (`AccessibilityOptionsScreen.addFooter`'s openLinkButton).
    AccessibilityHelp,
    /// Credits & Attribution's Credits button (WinScreen without the poem).
    Credits,
    /// The touch layout editor button.
    TouchEditor,
    CopyAgentDetails,
    /// AI Agent: start or stop the repro recording.
    ToggleRecording,
    /// AI Agent: write the repro bundle now.
    ExportRepro,
    /// The Music page: play this track of this event now.
    PlayMusicTrack(String, String),
    /// The Music page: turn this track off, or back on.
    MusicTrackOn(String, bool),
}
#[derive(Clone, Debug, PartialEq)]
enum WKind {
    Button {
        label: Text,
        active: bool,
        act: Act,
    },
    Slider {
        label: Text,
        value: f32,
        opt: Opt,
    },
    Text {
        text: Text,
        color: u32,
        centered: bool,
    },
    /// `OptionsList.HeaderEntry`'s `FocusableTextWidget` (also
    /// `KeyBindsList.CategoryEntry`): centred bold-underlined text in a
    /// focusable widget — Tab lands on it, and focused it fills black with
    /// a white border (`BackgroundFill.ON_FOCUS`, no border unfocused).
    Header {
        text: Text,
    },
    LanguageRow {
        label: Text,
        selected: bool,
        code: String,
    },
    /// A text field of a native mod's setting (`Act::NativeField`).
    Field {
        value: String,
        max_len: usize,
        act: Act,
        /// What the narrator calls it.
        message: String,
    },
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Widget {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    kind: WKind,
    /// Scrolls with the list (clipped to the list area).
    list: bool,
    /// The list row it sits in (`ContainerObjectSelectionList`'s entry).
    row: usize,
}

/// The keyboard-focused UI target on an options page.
#[derive(Clone, Debug, PartialEq)]
enum FocusId {
    Search,
    Slider(Opt),
    Cycle(Opt),
    Act(Act),
    Lang(String),
    Index(usize),
}

fn focus_id(i: usize, wd: &Widget) -> FocusId {
    match &wd.kind {
        WKind::Slider { opt, .. } => FocusId::Slider(*opt),
        WKind::Button {
            act: Act::Cycle(opt),
            ..
        } => FocusId::Cycle(*opt),
        WKind::Button { act, .. } if *act != Act::None => FocusId::Act(act.clone()),
        WKind::LanguageRow { code, .. } => FocusId::Lang(code.clone()),
        WKind::Field { act, .. } => FocusId::Act(act.clone()),
        _ => FocusId::Index(i),
    }
}

fn matches_focus(id: &FocusId, i: usize, wd: &Widget) -> bool {
    match (id, &wd.kind) {
        (FocusId::Slider(a), WKind::Slider { opt, .. }) => a == opt,
        (
            FocusId::Cycle(a),
            WKind::Button {
                act: Act::Cycle(opt),
                ..
            },
        ) => a == opt,
        (FocusId::Act(a), WKind::Button { act, .. } | WKind::Field { act, .. }) => a == act,
        (FocusId::Lang(a), WKind::LanguageRow { code, .. }) => a == code,
        (FocusId::Index(idx), _) => *idx == i,
        _ => false,
    }
}
/// What the game must do after an interaction.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Dropped resource packs accepted on the confirmation screen.
    ImportPacks(Vec<std::path::PathBuf>),
    /// The Pack Options page closed with changes: the player's choices of its entries, the
    /// ones that differ from their defaults (the others went back to theirs).
    PackOptions {
        entries: Vec<String>,
        chosen: std::collections::BTreeMap<String, crate::horizon_polytone::pack::ConfigValue>,
    },
    /// An accepted button press or the release of a slider.
    ButtonClick,
    /// Horizon's own: download the Modrinth hit at this index of the pack
    /// screen's browser. The game owns the packs folder, not this screen.
    DownloadPack(usize),
    /// Close the options screens (back to the pause menu or title).
    Close,
    /// Settings changed: apply and save them.
    Changed,
    /// A player explicitly requested a local graphics benchmark action.
    GraphicsBenchmark(crate::graphics_ui::BenchmarkAction),
    /// The reduced-debug-info option rebuilt the debug entry list.
    DebugEntriesChanged,
    /// A slider is being dragged: apply settings live but defer saving.
    SliderDrag,
    /// A category volume slider (`SoundSource` index) moved to a new value,
    /// after its `SliderDrag` (the sound slider's `onValueUpdate`).
    Volume(usize, f32),
    /// The language changed (reload translations).
    Language(String),
    /// The pack selection changed (reload resources).
    Packs(Vec<String>),
    /// Create World's Data Packs screen closed with a new selection.
    DataPacks(Vec<String>),
    OpenPackFolder,
    /// Data Packs' Open Pack Folder: create the folder if needed and open it.
    OpenDataPackFolder(std::path::PathBuf),
    OpenModFolder,
    /// A link on the Mods screen (Homepage, Issues, a license): confirm and open it.
    OpenLink(String),
    /// A click on the Mods screen's mod id or version: copy it.
    CopyText(String),
    /// Browse mods opened: read the registry's index into `mod_browser`.
    BrowseMods,
    /// Install (or update) the registry's content mod with this id.
    InstallMod(String),
    /// Open a registry project's page on the website.
    OpenModPage(String),
    /// Accessibility's Help link: confirm and open
    /// `CommonLinks.ACCESSIBILITY_HELP` over the options screen.
    AccessibilityHelp,
    /// The Shader Packs page opened: list `shaderpacks/` into `shader_packs`.
    ListShaderPacks,
    /// A shader pack was picked or turned off: save and apply it.
    ShaderPack,
    OpenShaderPackFolder,
    /// The Shader Options page opened: read the picked pack's options into `shader_options`.
    OpenShaderOptions,
    /// The Shader Options page closed with changes: save them and load the pack again.
    ShaderOptions,
    /// The options of `shader_packs[.0]`, a Horizon pack, changed: save them (the pack reloads
    /// with them).
    NativePackOptions(usize),
    /// Native mod `.0`'s page opened: the game reads its settings' kept values again.
    NativeSettings(usize),
    /// Setting `.1` of native mod `.0`'s page changed (`settings.mods`): the game keeps it and
    /// tells the mod (`setting_changed`).
    NativeSetting(usize, usize),
    /// Roll the credits (`CreditsAndAttributionScreen.openCreditsScreen`).
    Credits,
    /// PvP & HUD's Edit HUD: open the HUD editor over the game.
    HudEditor,
    /// Open the touch layout editor canvas.
    TouchEditor,
    /// Copy how an agent connects (the AI Agent page).
    CopyAgentDetails,
    /// The AI Agent page's recording button: start or stop.
    ToggleRecording,
    /// The AI Agent page's export button.
    ExportRepro,
    /// The narrator option changed (after its `Changed`): the option's
    /// `onValueUpdate`, `GameNarrator.updateNarratorStatus`.
    Narrator,
    /// The Music page opened: fill `music_groups` from the sound registry
    /// (the game owns it).
    ListMusicTracks,
    /// A Music page row: play this track of this event now.
    PlayMusicTrack(String, String),
}
/// A row of the Music page: the track, and the pool it is played from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MusicTrack {
    /// The music event the track belongs to (`minecraft:music.game`).
    pub event: String,
    /// The sound id (`minecraft:music/game/calm1`).
    pub id: String,
}
/// One group of rows on the Music page: a situation, or a dimension's biomes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MusicGroup {
    /// The lang key of the heading the page shows (`horizon.pages.music.overworld`).
    pub label: String,
    /// The rows, in `sounds.json` order.
    pub tracks: Vec<MusicTrack>,
}
/// The held modifier that makes a text field's key a shortcut, in GLFW's bits
/// (`InputQuirks.EDIT_SHORTCUT_KEY_MODIFIER`): Command on macOS, else Ctrl.
const EDIT_MODIFIER: u32 = if cfg!(target_os = "macos") {
    8
} else {
    crate::mod_list::CONTROL
};
pub struct OptionsUi {
    frame_draw: Option<draw::FrameDraw>,
    pub stack: Vec<Page>,
    scroll: f32,
    pub(crate) dragging: Option<Opt>,
    /// Shift is held during the click (it resets a shader pack option to its default).
    pub shift: bool,
    /// The window's modifier keys (GLFW bits) when a key or button is bound: a mod's key keeps them.
    pub modifiers: u32,
    /// The pressed slider's own position (`AbstractSliderButton.value`) and
    /// when it last moved: the handle follows the pointer while the option
    /// keeps its stepped value, then snaps to it (`resetValue`).
    slider_value: Option<(Opt, f32, Instant)>,
    /// A touch press is driving: pressing a slider grabs it without the
    /// value jumping to the finger, and dragging adjusts by the finger's
    /// travel from the grab point (menu touch, parts 9a/11b).
    pub touch_relative_drag: bool,
    /// The grabbed slider and how far the finger sat from its value, in
    /// slider units, when the touch press landed.
    touch_slider_grab: Option<(Opt, f32)>,
    /// The pointer's last y while a scrollbar is held.
    pub(crate) scrollbar_drag_y: Option<f32>,
    /// Key Binds: the mapping waiting for a key (`MOD_KEY` for a registered mod key).
    pub selected_key: Option<&'static str>,
    /// The registered key waiting: (mod, mapping) in `mods.installed`.
    selected_mod_key: Option<(usize, usize)>,
    selected_page_key: Option<(usize, usize)>,
    pending_mod_key: Option<winit::keyboard::KeyCode>,
    /// Bindings: the action waiting for a pad button.
    pub selected_pad_action: Option<&'static str>,
    /// The glyphs menus show (`Glyphs::of`: the setting, else the pad's family, and a Nintendo
    /// pad's letters when it goes by them). The game sets it each frame.
    pub pad_glyphs: crate::pad_glyph::Glyphs,
    /// The pad's focus drives the page: its hidden pointer sits mid-widget, so a tooltip goes
    /// under the widget instead of beside the pointer.
    pub pad_driving: bool,
    pub languages: Vec<LanguageInfo>,
    language_choice: Option<String>,
    language_search: ui::EditBox,
    pub(crate) settings_search: ui::EditBox,
    /// The box of the mod text field last focused, by (mod, setting, entry).
    native_box: Option<((usize, usize, usize), ui::EditBox)>,
    /// That box holds typed text the setting doesn't have yet.
    native_typed: bool,
    /// The button is held since a press on a mod's field: moving the pointer selects.
    native_drag: bool,
    /// Browse mods: the registry's projects, filled by the game.
    pub mod_browser: crate::mod_browser::ModBrowser,
    /// The project whose page is open (`Page::ModProject`).
    pub mod_project: String,
    /// The line about mods that wait for a restart to switch, for Browse mods' message.
    pub mods_note: Option<String>,
    /// The Mods screen (`Page::Mods`), made when the page opens.
    pub mods_screen: Option<crate::mods_screen::ModsScreen>,
    /// Horizon's `packBrowser` extra: the pack screen's Add button.
    pub pack_browser: bool,
    /// Packs: the packs found and the selection the screen opens with.
    pub pack_infos: Vec<crate::pack_screen::PackInfo>,
    pub pack_selection: Vec<String>,
    /// The open pack screen, made at its first frame.
    pub pack_screen: Option<crate::pack_screen::PackScreen>,
    /// The Packs page is Create World's Data Packs screen on this folder.
    data_pack_dir: Option<std::path::PathBuf>,
    /// The game's resources, for the built-in data pack's icon.
    data_pack_resources: std::path::PathBuf,
    /// Additional repository entries retained while the folder watcher refreshes.
    additional_data_pack_infos: Vec<crate::pack_screen::PackInfo>,
    /// The folder's entries when its packs were listed, and when they were
    /// last compared with it.
    data_pack_stamp: (Vec<(String, Option<std::time::SystemTime>)>, Instant),
    /// A reload failure, dismissed before returning to the current page.
    pub resource_error: Option<String>,
    /// The title over `resource_error`, when it is not `resourcePack.load_fail`
    /// (a pack drop's alert, `pack_drop::show_drop_outcome`).
    resource_error_title: Option<Text>,
    /// When the pack screen's search box took the focus (its cursor blink).
    pack_focus: Instant,
    /// The selection carried over from a pack screen made again over a changed pack list
    /// (`update_pack_infos`) differs from the settings'.
    pack_reselected: bool,
    pub in_world: bool,
    /// Whether the Controls page shows the touch editor button: in a world,
    /// on Android or once touch has been used. The startup menu and the
    /// title leave it false.
    pub touch_editor_available: bool,
    /// AccessibilityOptionsScreen: the loaded world's experimental feature.
    pub minecart_improvements: bool,
    /// Scroll the selected language into the middle on the next layout.
    center_language: bool,
    /// The output of the renderer the options are drawn for, as of the last draw. It lives
    /// here, not on the graphics screen, which opening resets: `shell_mut` hands it over.
    output: crate::gfx::EffectiveOutput,
    graphics: shell::Shell<crate::graphics_ui::GraphicsScreen>,
    /// Controller Settings, on the settings shell.
    controller: shell::Shell<crate::controller_ui::ControllerScreen>,
    /// Horizon Extras, on the settings shell.
    pub(crate) extras: shell::Shell<crate::extras_ui::ExtrasScreen>,
    pub(crate) pvp: shell::Shell<crate::pvp_ui::PvpScreen>,
    /// A registered page of its own, on the settings shell.
    pub(crate) added: shell::Shell<crate::extras_ui::AddedScreen>,
    /// The radial menu's pages, on the settings shell.
    radial: shell::Shell<crate::radial_editor::RadialScreen>,
    /// The list of actions for one of the radial menu's slots.
    radial_pick: shell::Shell<crate::radial_editor::PickScreen>,
    /// Shaders: the shader packs and the picked one's options, on the settings shell.
    shader: shell::Shell<crate::shader_ui::ShaderScreen>,
    /// Pack Options, on the settings shell, and the packs' Polytone config entries by pack id
    /// (the game fills them beside `pack_infos`).
    pack_options: shell::Shell<crate::pack_options_ui::PackOptionsScreen>,
    pub pack_configs: std::collections::BTreeMap<String, crate::horizon_polytone::pack::Configs>,
    pub split_profiles: crate::split_profiles::SplitProfiles,
    /// HDR calibration while its page is open.
    pub calibration: Option<crate::hdr_calibration::Calibration>,
    /// The window as calibration found it before making it fullscreen (the game keeps it).
    pub calibration_window: Option<crate::hdr_calibration::WindowState>,
    pub split_setup: crate::split_ui::SplitUi,
    /// The AI Agent page's status lines (set by the game while it shows).
    pub agent_status: Vec<String>,
    /// A repro recording is running: the AI Agent page's button says stop.
    pub agent_recording: bool,
    /// The Music page's groups (set by the game when it opens the page).
    pub music_groups: Vec<MusicGroup>,
    /// Keyboard focus: the interactive target currently focused.
    focus: Option<FocusId>,
    /// The focus came from keyboard or pad navigation, so the mouse wheel steps it
    /// from anywhere (`wheel`). A click focuses its widget too, for the highlight,
    /// but vanilla's wheel ignores that: only the hovered widget then reacts.
    focus_from_keyboard: bool,
    /// The shared keyboard/pad focus, which hides behind the pointer.
    pub nav_focus: Option<[f32; 4]>,
    /// `Minecraft.getLastInputType().isMouse()`.
    pub mouse_input: bool,
    /// Whether a focused slider is in value-editing mode (`AbstractSliderButton.canChangeValue`).
    pub(crate) can_change_value: bool,
    /// The current GUI size (w, h).
    pub size: (f32, f32),
    /// The current window framebuffer dimensions [w, h].
    pub framebuffer: [i32; 2],
    /// Splitscreen: another player's options. Language and resource packs are the whole
    /// process's (every player's text and textures), so they're P1's to change.
    pub split_guest: bool,
    /// Splitscreen: the first player's sound device, the one a guest's row shows.
    split_output: String,
    split_directional: bool,
    /// The list's rows as last laid out: each row's top and bottom (GUI
    /// pixels), for the narration's row under the mouse.
    row_bands: Vec<[f32; 2]>,
    /// The page layout's revision: every change to an input the layout reads
    /// (the page, the scroll, the search text, a setting's shown value) bumps
    /// it, so the layout is made again once and not on every draw or click.
    rev: u64,
    /// The page's layout at `layout_key`: shared by the drawing, the hit
    /// tests and the scroll, so all three read the same rectangles.
    layout_cache: Option<((f32, f32, u64, u32), std::sync::Arc<OptionsLayout>)>,
    /// How many layouts were made (the caching test).
    #[cfg(test)]
    layouts_built: u32,
}

impl Default for OptionsUi {
    fn default() -> Self {
        let mut search = ui::EditBox::new(0.0, 0.0, 200.0, 15.0);
        search.max_length = 32;
        let mut settings_search = ui::EditBox::new(0.0, 0.0, 200.0, 15.0);
        settings_search.focused = false;
        Self {
            frame_draw: None,
            stack: vec![Page::Main],
            scroll: 0.0,
            dragging: None,
            shift: false,
            modifiers: 0,
            slider_value: None,
            touch_relative_drag: false,
            touch_slider_grab: None,
            scrollbar_drag_y: None,
            selected_key: None,
            selected_mod_key: None,
            selected_page_key: None,
            pending_mod_key: None,
            selected_pad_action: None,
            pad_glyphs: crate::pad_glyph::Glyphs::default(),
            pad_driving: false,
            languages: Vec::new(),
            language_choice: None,
            language_search: search,
            settings_search,
            native_box: None,
            native_typed: false,
            native_drag: false,
            mod_browser: Default::default(),
            mod_project: String::new(),
            mods_note: None,
            mods_screen: None,
            pack_browser: false,
            pack_infos: Vec::new(),
            pack_selection: Vec::new(),
            pack_screen: None,
            data_pack_dir: None,
            data_pack_resources: Default::default(),
            additional_data_pack_infos: Vec::new(),
            data_pack_stamp: (Vec::new(), Instant::now()),
            resource_error: None,
            resource_error_title: None,
            pack_focus: Instant::now(),
            pack_reselected: false,
            in_world: false,
            touch_editor_available: false,
            minecart_improvements: false,
            center_language: false,
            output: crate::gfx::EffectiveOutput::NONE,
            graphics: Default::default(),
            controller: Default::default(),
            extras: Default::default(),
            pvp: Default::default(),
            added: Default::default(),
            radial: Default::default(),
            radial_pick: Default::default(),
            shader: Default::default(),
            pack_options: Default::default(),
            pack_configs: Default::default(),
            split_profiles: Default::default(),
            calibration: None,
            calibration_window: None,
            split_setup: Default::default(),
            agent_status: Vec::new(),
            agent_recording: false,
            music_groups: Vec::new(),
            focus: None,
            focus_from_keyboard: false,
            nav_focus: None,
            mouse_input: false,
            can_change_value: false,
            size: (427.0, 240.0),
            framebuffer: [1280, 720],
            split_guest: false,
            split_output: String::new(),
            split_directional: false,
            row_bands: Vec::new(),
            rev: 0,
            layout_cache: None,
            #[cfg(test)]
            layouts_built: 0,
        }
    }
}

impl OptionsUi {
    /// No widget keeps the highlight a click gave it; a focus the keyboard
    /// moved stays.
    pub fn clear_click_focus(&mut self) {
        if !self.focus_from_keyboard {
            self.focus = None;
        }
        if let Some(shell) = self.shell_mut() {
            shell.blur_search();
        }
    }
    /// A switch of `horizon-extras.txt` as the Extras page draws it: "Caption: On".
    fn extra_button(&self, s: &Settings, item: crate::extras::Item) -> Widget {
        let label = Text::option_name_value(
            Text::literal(item.caption_text()),
            Text::literal(item.value(&s.extras)),
        );
        button(0.0, 0.0, 150.0, label, Act::Extra(item))
    }
    fn settings_search_active(&self) -> bool {
        self.settings_search.focused
            && matches!(
                self.page(),
                Page::Video | Page::Controls | Page::KeyBinds | Page::ModBrowser
            )
    }
    pub fn page(&self) -> Page {
        *self.stack.last().unwrap_or(&Page::Main)
    }
    /// Whether the screen's focus is a search box that takes the keys (an
    /// `EditBox` that `canConsumeInput`): the language list's, the settings
    /// search, or the pack screen's.
    pub fn typing(&self) -> bool {
        self.resource_error.is_none()
            && match self.page() {
                Page::Language => true,
                Page::Packs => self
                    .pack_screen
                    .as_ref()
                    .is_some_and(|p| p.search_focused()),
                Page::Mods => self
                    .mods_screen
                    .as_ref()
                    .is_some_and(|p| p.search_focused()),
                Page::ControllerRadialName => self.radial_name_typing(),
                Page::NativeMod(_) => self.focused_field().is_some(),
                _ => match self.shell() {
                    Some(shell) => shell.typing(),
                    None => self.settings_search_active(),
                },
            }
    }
    /// The mod text field with the focus, by (mod, setting, entry).
    fn focused_field(&self) -> Option<(usize, usize, usize)> {
        match (self.page(), &self.focus) {
            (Page::NativeMod(_), Some(FocusId::Act(Act::NativeField(i, j, k)))) => {
                Some((*i, *j, *k))
            }
            _ => None,
        }
    }
    /// The box of the focused mod text field.
    fn focused_box(&mut self) -> Option<&mut ui::EditBox> {
        let at = self.focused_field()?;
        self.native_box
            .as_mut()
            .filter(|(key, _)| *key == at)
            .map(|(_, edit)| edit)
    }
    /// Makes the focused field's box, or makes it again when the setting changed elsewhere.
    fn sync_field(&mut self, s: &Settings) {
        use crate::mod_list::NativeSettingValue as V;
        let Some(at @ (i, j, k)) = self.focused_field() else {
            self.native_box = None;
            return;
        };
        let setting = u16::try_from(i)
            .ok()
            .zip(u16::try_from(j).ok())
            .and_then(|(i, j)| mod_setting(s, i, j));
        let found = match setting.map(|m| &m.value) {
            Some(V::Text { value, max_len }) => Some((value, *max_len)),
            Some(V::TextList {
                values, max_len, ..
            }) => values.get(k).map(|value| (value, *max_len)),
            _ => None,
        };
        let Some((value, max_len)) = found else {
            self.native_box = None;
            return;
        };
        if self
            .native_box
            .as_ref()
            .is_none_or(|(key, edit)| *key != at || edit.value != *value)
        {
            let mut edit = ui::EditBox::new(0.0, 0.0, 150.0, 20.0);
            edit.max_length = max_len;
            // Set whole: typing's character filter would drop what the setting keeps.
            edit.value.clone_from(value);
            edit.move_cursor_to_end(false);
            edit.focused = true;
            self.native_box = Some((at, edit));
        }
    }
    /// Puts text typed into a mod's field or a settings page's (`type_text`, `shortcut`, a key)
    /// into its setting, answering with the event that has the game keep it.
    pub fn take_typed(&mut self, s: &mut Settings) -> Vec<Event> {
        use crate::mod_list::NativeSettingValue as V;
        if let Some(shell) = self.shell_mut() {
            let outputs = shell.take_typed(s);
            return self.shell_events(s, outputs);
        }
        if !std::mem::take(&mut self.native_typed) {
            return Vec::new();
        }
        let Some(((i, j, k), edit)) = &self.native_box else {
            return Vec::new();
        };
        let (i, j, k, typed) = (*i, *j, *k, edit.value.clone());
        let Some(setting) = s
            .mods
            .installed
            .get_mut(i)
            .and_then(|m| m.native.as_mut())
            .and_then(|page| page.settings.get_mut(j))
        else {
            return Vec::new();
        };
        let value = match &mut setting.value {
            V::Text { value, .. } => value,
            V::TextList { values, .. } => match values.get_mut(k) {
                Some(value) => value,
                None => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        if *value == typed {
            return Vec::new();
        }
        *value = typed;
        self.relayout();
        vec![Event::NativeSetting(i, j)]
    }
    /// A text list's add or remove button. Adding focuses the new, empty entry.
    fn change_list(&mut self, s: &mut Settings, act: &Act) -> Vec<Event> {
        let (Act::NativeAdd(i, j) | Act::NativeRemove(i, j, _)) = *act else {
            return Vec::new();
        };
        let Some(crate::mod_list::NativeSettingValue::TextList { values, most, .. }) = s
            .mods
            .installed
            .get_mut(i)
            .and_then(|m| m.native.as_mut())
            .and_then(|page| page.settings.get_mut(j))
            .map(|setting| &mut setting.value)
        else {
            return Vec::new();
        };
        self.native_box = None;
        match *act {
            Act::NativeRemove(_, _, k) if k < values.len() => {
                values.remove(k);
                self.focus = None;
            }
            Act::NativeAdd(..) if values.len() < *most => {
                values.push(String::new());
                self.focus = Some(FocusId::Act(Act::NativeField(i, j, values.len() - 1)));
                self.sync_field(s);
            }
            _ => return Vec::new(),
        }
        vec![Event::NativeSetting(i, j)]
    }
    /// Jump straight to a page (control socket / tests).
    pub fn show(&mut self, page: Page) {
        if page != Page::Main {
            self.push(page);
        }
    }
    pub fn open(&mut self, in_world: bool) {
        self.open_at(in_world, Page::Main);
    }
    /// Create World's Data Packs (`openDataPackSelectionScreen`): the Packs
    /// page on the new world's pack folder `dir`, `selected` chosen;
    /// `resources` holds the built-in pack's icon.
    pub fn open_data_packs(
        &mut self,
        dir: std::path::PathBuf,
        selected: Vec<String>,
        resources: std::path::PathBuf,
        additional: Vec<crate::pack_screen::PackInfo>,
    ) {
        self.open_at(false, Page::Packs);
        self.pack_infos = crate::datapack::screen_packs(&dir, &resources);
        self.pack_infos.extend(additional.iter().cloned());
        self.additional_data_pack_infos = additional;
        self.data_pack_resources = resources;
        self.pack_selection = selected;
        self.data_pack_stamp = (crate::datapack::folder_stamp(&dir), Instant::now());
        self.data_pack_dir = Some(dir);
    }
    /// `PackSelectionScreen.tick`'s watcher: once a second, the Data Packs
    /// folder's packs are listed again if it changed, the selection kept
    /// (the search text and scroll start over).
    fn watch_data_packs(&mut self, atlas: &HudAtlas, size: (f32, f32)) {
        let Some(dir) = &self.data_pack_dir else {
            return;
        };
        if self.data_pack_stamp.1.elapsed().as_secs() < 1 {
            return;
        }
        let stamp = crate::datapack::folder_stamp(dir);
        let changed = stamp != self.data_pack_stamp.0;
        self.data_pack_stamp = (stamp, Instant::now());
        if !changed {
            return;
        }
        self.pack_infos = crate::datapack::screen_packs(dir, &self.data_pack_resources);
        self.pack_infos
            .extend(self.additional_data_pack_infos.iter().cloned());
        if let Some(p) = self.pack_screen.take() {
            self.pack_selection = p.commit();
            self.packs(atlas, size).changed = p.changed;
        }
    }
    /// Steps a slider option forward or backward, derived from its own slider definition.
    pub fn step_slider_option(
        &mut self,
        s: &mut Settings,
        opt: Opt,
        forward: bool,
        width: f32,
    ) -> Vec<Event> {
        let volume = |s: &Settings| match opt {
            Opt::Volume(0) => Some(s.master_volume),
            Opt::Volume(i) => Some(s.volumes[i]),
            _ => None,
        };
        let before_vol = volume(s);
        opt.step_slider(s, forward, width);
        self.slider_value = None;
        let mut events = vec![Event::Changed, Event::SliderDrag];
        if let Opt::ModSetting(i, j) = opt {
            events.push(Event::NativeSetting(usize::from(i), usize::from(j)));
        }
        if let (Opt::Volume(source), Some(after)) = (opt, volume(s))
            && before_vol != Some(after)
        {
            events.push(Event::Volume(source, after));
        }
        events
    }
    /// Open a page whose Done/Escape returns directly to the calling screen.
    pub fn open_at(&mut self, in_world: bool, page: Page) {
        self.discard_draw();
        self.stack.clear();
        self.data_pack_dir = None;
        self.push(page);
        self.in_world = in_world;
        self.selected_key = None;
        self.selected_mod_key = None;
        self.pending_mod_key = None;
    }
    fn clear_widget_focus(&mut self) {
        self.focus = None;
        self.focus_from_keyboard = false;
        self.can_change_value = false;
    }
    fn push(&mut self, page: Page) {
        self.relayout();
        self.stack.push(page);
        self.scroll = 0.0;
        self.scrollbar_drag_y = None;
        self.clear_widget_focus();
        if matches!(
            page,
            Page::Video | Page::Controls | Page::KeyBinds | Page::ModBrowser
        ) {
            self.settings_search.set_value("");
            self.settings_search.focused = false;
        }
        if page == Page::Language {
            self.language_choice = None;
            self.language_search.set_value("");
            self.center_language = true;
        }
        if page == Page::Packs {
            self.pack_screen = None;
        }
        if page == Page::Mods {
            self.mods_screen = None;
        }
        if let Some(shell) = self.shell_mut() {
            shell.open();
        }
        if let Some(at) = Self::shader_page(page) {
            self.shader.show(at);
        }
        if let Some(at) = Self::graphics_page(page) {
            self.graphics.show(at);
        }
        if let Some(at) = Self::controller_page(page) {
            self.controller.show(at);
        }
        if page == Page::SplitSetup {
            self.split_setup.reset();
        }
        if page == Page::SplitProfiles {
            self.split_profiles.reset();
        }
    }
    /// Picks a shader pack (empty for none) through the Shader Packs screen's path: saves any
    /// unsaved options of the outgoing pack, updates `s.horizon.shader_pack`, and returns the
    /// events the screen emits.
    pub fn pick_shader_pack(&mut self, s: &mut Settings, key: String) -> Vec<Event> {
        self.shader.screen.pick_pack(s, key)
    }
    /// A controller's or the keyboard's focus landed on `rect`: a row of a shell screen's list
    /// that is partly hidden scrolls all into view. How far it moved down, when it moved.
    pub fn reveal(&mut self, s: &Settings, size: (f32, f32), rect: [f32; 4]) -> Option<f32> {
        self.shell_mut()?.reveal(s, size, rect)
    }
    pub fn set_graphics_benchmark(
        &mut self,
        view: Option<std::sync::Arc<crate::graphics_ui::BenchmarkView>>,
    ) {
        if horizon_extras() {
            self.graphics.screen.benchmark = view;
        }
    }
    /// Whether a video settings screen is open, Horizon's or vanilla's: the fullscreen mode
    /// waits for it to close, and Ctrl with the wheel steps the GUI scale.
    pub fn video_open(&self) -> bool {
        self.page() == Page::Video || Self::graphics_page(self.page()).is_some()
    }
    /// Where the graphics screen opens for `page`, if it is one of its pages.
    fn graphics_page(page: Page) -> Option<crate::graphics_ui::Page> {
        match page {
            Page::Graphics => Some(crate::graphics_ui::Page::General),
            Page::GraphicsAdvanced => Some(crate::graphics_ui::Page::Advanced),
            Page::GraphicsHdr => Some(crate::graphics_ui::Page::Hdr),
            _ => None,
        }
    }
    fn title(page: Page) -> &'static str {
        match page {
            Page::Main => "options.title",
            Page::Video => "options.videoTitle",
            Page::Sound => "options.sounds.title",
            Page::Skin => "options.skinCustomisation.title",
            Page::Online => "options.online.title",
            Page::Controls => "controls.title",
            Page::KeyBinds => "controls.keybinds.title",
            Page::Mouse => "options.mouse_settings.title",
            Page::Chat => "options.chat.title",
            Page::Accessibility => "options.accessibility.title",
            Page::Language => "options.language.title",
            Page::Font => "options.font.title",
            Page::Packs => "resourcePack.title",
            Page::Mods => "horizon.pages.mods",
            Page::ModBrowser => "horizon.mods.browse.title",
            Page::ModProject => "horizon.mods.browse.project",
            Page::NativeMod(_) => "Mod Settings",
            Page::Added(i) => pages::title(i),
            Page::ShaderPacks => "horizon.pages.shader_packs",
            Page::ShaderOptions => "horizon.pages.shader_options",
            Page::PackOptions => "horizon.pack.options.title",
            Page::Graphics | Page::GraphicsAdvanced | Page::GraphicsHdr | Page::HdrCalibration => {
                "options.videoTitle"
            }
            Page::Controller | Page::PadBinds => "horizon.pages.controller",
            Page::ControllerRadial => "horizon.pages.controller_radial",
            Page::ControllerRadialName => "horizon.radial.name_title",
            Page::ControllerRadialPick => "horizon.radial.pick_title",
            Page::Extras => "horizon.pages.extras",
            Page::Pvp => "horizon.pages.pvp",
            Page::Credits => "credits_and_attribution.screen.title",
            Page::Horizon => "horizon.pages.settings",
            Page::Agent => "horizon.pages.agent",
            Page::SplitProfiles => "horizon.pages.split_profiles",
            Page::SplitSetup => "horizon.pages.split_setup",
            Page::Music => "horizon.pages.music",
        }
    }
    fn scrollbar_x(&self, width: f32) -> f32 {
        (width / 2.0).floor()
            + match self.page() {
                Page::KeyBinds => 178.0,
                Page::Language => 118.0,
                _ => 163.0,
            }
    }
    fn clamp_scroll(&mut self, top: f32, bottom: f32, content: f32) {
        let max = (content - (bottom - top)).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max);
    }
    fn mods_page(&mut self, s: &Settings, size: (f32, f32)) -> &mut crate::mods_screen::ModsScreen {
        let (w, h) = (size.0 as i32, size.1 as i32);
        let in_world = self.in_world;
        let screen = self.mods_screen.get_or_insert_with(|| {
            let mut screen = crate::mods_screen::ModsScreen::new(w, h, in_world, &s.mods);
            let vanilla = self.pack_infos.iter().find(|p| p.id == "vanilla");
            screen.set_icon("minecraft", vanilla.and_then(|p| p.icon.clone()));
            let horizon = crate::window::icon_png().and_then(crate::pack_screen::load_icon);
            screen.set_icon("horizon", horizon);
            screen
        });
        if screen.width != w || screen.height != h {
            screen.resize(w, h);
        }
        screen
    }
    /// The pack screen at this GUI size, made on first use.
    fn packs(&mut self, atlas: &HudAtlas, size: (f32, f32)) -> &mut crate::pack_screen::PackScreen {
        let m = crate::screen_draw::Measure(&atlas.font);
        let (w, h) = (size.0 as i32, size.1 as i32);
        match &mut self.pack_screen {
            Some(p) => {
                if p.width != w || p.height != h {
                    p.resize(&m, w, h);
                }
            }
            None => {
                self.pack_focus = Instant::now();
                let title = if self.data_pack_dir.is_some() {
                    "dataPack.title"
                } else {
                    "resourcePack.title"
                };
                let mut screen = crate::pack_screen::PackScreen::new(
                    &m,
                    crate::text::Text::translate(title, &[]),
                    w,
                    h,
                    self.in_world,
                    self.pack_infos.clone(),
                    &self.pack_selection,
                );
                screen.browsing_allowed = self.pack_browser && crate::pack_browser::available();
                screen.changed = std::mem::take(&mut self.pack_reselected);
                self.pack_screen = Some(screen);
            }
        }
        // The cards of packs with Polytone options carry their button (data packs have none).
        let with_options = if self.data_pack_dir.is_none() {
            self.pack_configs
                .iter()
                .filter(|(_, c)| !c.entries().is_empty())
                .map(|(id, _)| id.clone())
                .collect()
        } else {
            Default::default()
        };
        let screen = self.pack_screen.as_mut().expect("made above");
        screen.with_options = with_options;
        screen
    }
    /// Escape or Done: leave the current page, applying page results.
    /// After an input on HDR calibration: Save keeps what it landed on, Cancel what was
    /// set before; both go back to the graphics screen's HDR page.
    fn calibration_outcome(
        &mut self,
        s: &mut Settings,
        outcome: crate::hdr_calibration::Outcome,
    ) -> Vec<Event> {
        use crate::hdr_calibration::Outcome;
        match outcome {
            Outcome::Nothing | Outcome::Changed => Vec::new(),
            Outcome::Click => vec![Event::ButtonClick],
            Outcome::Save | Outcome::Cancel => {
                if let Some(c) = self.calibration.take()
                    && outcome == Outcome::Save
                {
                    c.save(s);
                }
                let mut events = vec![Event::ButtonClick];
                events.extend(self.back(s));
                events
            }
        }
    }
    /// HDR calibration's test picture, while its page is open, in a GUI of `size`.
    pub fn calibration_picture(&self, atlas: &HudAtlas, size: (f32, f32)) -> Option<Picture> {
        self.calibration
            .as_ref()
            .filter(|_| self.page() == Page::HdrCalibration)
            .map(|c| c.picture(&atlas.font, size))
    }
}

#[cfg(feature = "test-support")]
mod daily_tests;
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub use daily_tests::{
    daily_test_classic_hover_draws_the_selected_options_wrapped_tooltip,
    daily_test_the_new_video_options_read_as_vanilla_words_them,
};

#[cfg(test)]
#[path = "options_ui_graphics_tests.rs"]
mod graphics_tests;
#[path = "options_ui_pages.rs"]
pub(crate) mod pages;
#[cfg(test)]
mod tests;
