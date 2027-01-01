//! The pause menu (PauseScreen) and death screen (DeathScreen) layouts.
use super::screen_build::{PauseInputs, PauseLayout};
use super::{Game, Screen};
use horizon_client::{
    Result,
    confirm_screen::Confirm,
    dialog::Dialog,
    hud::{HudBatch, rgba},
    text::{self, ClickEvent, Text},
    ui,
    widgets::{self, ScreenInfo},
};
use horizon_core::nbt::Tag;
use winit::keyboard::KeyCode;

#[cfg(test)]
#[path = "tests/player_score_tests.rs"]
mod player_score_tests;

impl Screen {
    /// The screens whose own `keyPressed` takes every press: the social
    /// screen, the command block and block editors, the debug options.
    pub(super) fn takes_presses(self) -> bool {
        matches!(
            self,
            Self::Social | Self::CommandBlock | Self::DebugOptions | Self::BlockEditor
        )
    }
}

impl Game<'_> {
    /// `screen_press` on a key's fields, for a press no window event
    /// carries (the touch aux grid's synthetic keys).
    pub(in crate::game) fn screen_press_code(
        &mut self,
        key: winit::keyboard::KeyCode,
        logical_key: &winit::keyboard::Key,
        text: Option<&str>,
    ) {
        let shortcut =
            self.edit_shortcut_key(logical_key, winit::keyboard::PhysicalKey::Code(key), true);
        match self.screen {
            Screen::Social => self.social_key_code(key, shortcut, text),
            Screen::CommandBlock => self.command_block_key_code(key, shortcut, text),
            Screen::DebugOptions => self.debug_options_key_code(key, logical_key, text),
            Screen::BlockEditor => self.block_editor_key_code(key, shortcut, text),
            _ => {}
        }
    }
}

impl Screen {
    /// `Screen.isPauseScreen`: whether this screen, open in a single-player
    /// world, stops the world ticking (`Gui.isPausing` -> `Minecraft.pause`).
    /// The class default is true. 26.3's false overrides are
    /// `AbstractContainerScreen` (creative and inventory), `ChatScreen`,
    /// `DeathScreen`, `GameModeSwitcherScreen`, `SocialInteractionsScreen`
    /// and `LecternScreen`; Horizon's own screens over the world follow
    /// them. The book in hand (`BookViewScreen`, true), the win screen
    /// (`WinScreen`, `!poem`) and a dialog (`DialogScreen`, its `pause`)
    /// answer from their own state, so `Game::pauses_game` reads those where
    /// they live and `Win` is not decided here.
    pub(super) fn is_pause_screen(self) -> bool {
        match self {
            // AbstractContainerScreen.isPauseScreen.
            Self::Creative | Self::Inventory
            // ChatScreen.isPauseScreen.
            | Self::Chat
            // DeathScreen.isPauseScreen.
            | Self::Dead
            // GameModeSwitcherScreen.isPauseScreen.
            | Self::GameModeSwitcher
            // SocialInteractionsScreen.isPauseScreen.
            | Self::Social
            // No screen over the world, and Horizon's own screens that
            // draw over it (a registered overlay screen, a native mod's
            // screen) leave it running as they always have.
            | Self::Playing | Self::Overlay(_) | Self::Mod
            // WinScreen.isPauseScreen is `!poem`: Game::win_screen_pauses.
            | Self::Win => false,
            // Every other screen, and the game-master block editors
            // (StructureBlockEditScreen and its siblings), inherit Screen's
            // true.
            Self::Paused
            | Self::Options
            | Self::Stats
            | Self::Advancements
            | Self::WorldOptions
            | Self::Friends
            | Self::ServerLinks
            | Self::ConfirmLink
            | Self::DialogWarning
            | Self::DemoIntro
            | Self::CommandBlock
            | Self::BlockEditor
            | Self::DebugOptions
            | Self::HudEditor
            | Self::TouchEditor => true,
        }
    }
    /// `Screen.isAllowedInPortal`: `LocalPlayer.handlePortalTransitionEffect`
    /// leaves a screen that allows it open. The class default is
    /// `isPauseScreen`, and only `ChatScreen`, `DeathScreen` and `WinScreen`
    /// override it true (the win screen whatever its poem says).
    pub(super) fn allowed_in_portal(self) -> bool {
        matches!(self, Self::Chat | Self::Dead | Self::Win) || self.is_pause_screen()
    }
    /// Screen.extractBackground for non-isInGameUi screens, and
    /// PauseScreen.extractBackground only when showPauseMenu is true.
    pub(super) fn blurs_background(self, pause_menu: bool) -> bool {
        match self {
            Self::Paused => pause_menu,
            Self::Options
            | Self::Stats
            | Self::Advancements
            | Self::WorldOptions
            | Self::Friends
            | Self::Social
            | Self::ServerLinks
            | Self::ConfirmLink
            | Self::DialogWarning
            | Self::DemoIntro
            | Self::DebugOptions => true,
            Self::Playing
            | Self::GameModeSwitcher
            | Self::Chat
            | Self::Creative
            | Self::Inventory
            | Self::Dead
            | Self::CommandBlock
            | Self::BlockEditor
            | Self::Mod
            // The HUD editor shows the HUD it moves.
            | Self::HudEditor
            | Self::TouchEditor
            | Self::Overlay(_) => false,
            // WinScreen.extractBackground: the poem fills the screen with the End portal, the
            // credits alone blur. Game::menu_blur knows which one rolls.
            Self::Win => false,
        }
    }
}

/// The pause menu grid's origin: GridLayout of two 98px columns (padding 4),
/// aligned at (0.5, 0.25). Extra rows hold a server dialog or links
/// (`PauseScreen.getCustomAdditions`), followed by the guest profile settings.
fn pause_grid(w: f32, h: f32, extra_rows: u8) -> (f32, f32) {
    let (grid_w, grid_h) = (212.0, 166.0 + 24.0 * f32::from(extra_rows));
    (((w - grid_w) * 0.5).floor(), ((h - grid_h) * 0.25).floor())
}

/// PauseScreen buttons: (x, y, width, label key, action id, active).
/// `links`: the `minecraft:server_links` dialog's button, which
/// `PauseScreen.getCustomAdditions` falls back to when `pause_screen_additions`
/// is empty and the server sent links — a full-width row that pushes the last
/// two rows down.
/// `additions`: the `pause_screen_additions` button instead of the links one
/// (vanilla shows one or the other, never both); its label is the dialog's
/// external title, so the caller draws it (id 14).
/// https://mcsrc.dev/2/26.3/net/minecraft/client/gui/screens/PauseScreen
fn pause_buttons(
    w: f32,
    h: f32,
    remote: bool,
    links: bool,
    additions: bool,
    rows: &[(&'static str, u8)],
) -> Vec<(f32, f32, f32, &'static str, u8, bool)> {
    let row3 = links || additions;
    let extra = u8::from(row3) + rows.len() as u8;
    let (x0, y0) = pause_grid(w, h, extra);
    let down = 24.0 * f32::from(extra);
    let mut v = vec![
        (x0 + 4.0, y0 + 50.0, 204.0, "menu.returnToGame", 0, true),
        (x0 + 4.0, y0 + 74.0, 98.0, "gui.advancements", 4, true),
        (x0 + 110.0, y0 + 74.0, 98.0, "gui.stats", 3, true),
    ];
    if additions {
        // addCustomDialogButtons: one full-width button, labelled with the
        // dialog's CommonDialogData.computeExternalTitle.
        v.push((x0 + 4.0, y0 + 122.0, 204.0, "", 14, true));
    } else if links {
        // CommonDialogData.computeExternalTitle of Dialogs.SERVER_LINKS.
        v.push((x0 + 4.0, y0 + 122.0, 204.0, "menu.server_links", 11, true));
    }
    for (k, &(key, id)) in rows.iter().enumerate() {
        let y = y0 + 122.0 + 24.0 * (f32::from(u8::from(row3)) + k as f32);
        v.push((x0 + 4.0, y, 204.0, key, id, true));
    }
    v.extend([
        (x0 + 4.0, y0 + 122.0 + down, 98.0, "menu.options", 1, true),
        (
            x0 + 110.0,
            y0 + 122.0 + down,
            98.0,
            "options.worldOptions.button",
            9,
            true,
        ),
        (
            x0 + 4.0,
            y0 + 146.0 + down,
            204.0,
            if remote {
                "menu.disconnect"
            } else {
                "menu.returnToMenu"
            },
            2,
            true,
        ),
    ]);
    v
}

/// The icon row (26.4 `PauseScreen.createPauseMenu`): friends, other
/// players, report bugs, feedback.
/// `FRIENDS_ICON` (vanilla's `CommonButtons.friends`) opens Horizon's
/// Play with Friends; report bugs and feedback open their link through
/// `ConfirmLinkScreen`; other players opens `SocialInteractionsScreen`.
const FRIENDS_ICON: usize = 0;
/// The icons' action ids, in row order: friends, other players, report
/// bugs, feedback.
const ICON_IDS: [u8; 4] = [10, 15, 12, 13];
/// `CommonLinks.SNAPSHOT_BUGS_FEEDBACK`, behind `PauseScreen.REPORT_BUGS`.
const BUGS_LINK: &str = "https://aka.ms/snapshotbugs?ref=game";
/// `CommonLinks.RELEASE_FEEDBACK` / `SNAPSHOT_FEEDBACK`, by `WorldVersion.stable()`.
fn feedback_link() -> &'static str {
    if horizon_core::version::STABLE {
        "https://aka.ms/javafeedback?ref=game"
    } else {
        "https://aka.ms/snapshotfeedback?ref=game"
    }
}
/// `PauseScreen.createPauseMenu`'s icon tooltips (`SpriteIconButton.withTootip`).
/// The icons' ids as a mod removes them from the screen, in row order.
const ICON_CHILD_IDS: [&str; 4] = ["friends", "player-reporting", "report-bugs", "feedback"];
const ICON_LABELS: [&str; 4] = [
    "gui.friends.open",
    "menu.other_players",
    "menu.reportBugs",
    "menu.sendFeedback",
];
/// `PauseScreen.NO_OTHER_PLAYERS_TOOLTIP`.
const NO_PLAYERS_TO_REPORT: &str = "menu.other_players.no_players";
/// `PauseScreen.createPauseMenu`'s other players icon.
const PLAYER_REPORTING: usize = 1;
/// Whether an icon button is active: friends when the friends list is
/// shown, other players only on a multiplayer server, `reportBugsButton.active =
/// !dataVersion().isSideSeries()` (26.4 is the `main` series), and the
/// feedback button always.
fn icon_active(icon: usize, friends: bool, reporting: bool) -> bool {
    match icon {
        FRIENDS_ICON => friends,
        PLAYER_REPORTING => reporting,
        2 | 3 => true,
        _ => false,
    }
}
/// The icon's tooltip: `NO_OTHER_PLAYERS_TOOLTIP` while other players is
/// inactive, the button's own label otherwise.
fn icon_label(icon: usize, active: bool) -> &'static str {
    if icon == PLAYER_REPORTING && !active {
        NO_PLAYERS_TO_REPORT
    } else {
        ICON_LABELS[icon]
    }
}
fn pause_icon_focus_ids(
    friends: bool,
    reporting: bool,
    removed: &std::collections::HashSet<String>,
) -> impl Iterator<Item = u8> {
    (0..ICON_IDS.len())
        .filter(move |&i| {
            icon_active(i, friends, reporting) && !removed.contains(ICON_CHILD_IDS[i])
        })
        .map(|i| ICON_IDS[i])
}
const SPLIT_SETTINGS: &str = "horizon.pages.split_settings";
/// The pause menu's first id for the pages crates registered there: id `ADDED_PAGES + i` opens
/// registered page `i`.
const ADDED_PAGES: u8 = 40;
fn pause_icons(
    w: f32,
    h: f32,
    links: bool,
    additions: bool,
    rows: &[(&'static str, u8)],
) -> [(f32, f32, &'static str); 4] {
    let (x0, y0) = pause_grid(w, h, u8::from(links || additions) + rows.len() as u8);
    let (x0, y) = (x0 + 60.0, y0 + 98.0);
    [
        (x0, y, "gui/sprites/friends/friends"),
        (x0 + 24.0, y, "gui/sprites/pause_menu/other_players"),
        (x0 + 48.0, y, "gui/sprites/pause_menu/bug"),
        (x0 + 72.0, y, "gui/sprites/pause_menu/feedback"),
    ]
}
/// DeathScreen.init: a hardcore player can only spectate.
/// `DeathScreen.TitleConfirmScreen`: its title and the yes and no labels.
fn death_confirm_texts() -> (Text, [Text; 2]) {
    let t = |key: &str| Text::translate(key, &[]);
    (
        t("deathScreen.quit.confirm"),
        [t("deathScreen.titleScreen"), t("deathScreen.respawn")],
    )
}
fn death_buttons(w: f32, h: f32, hardcore: bool) -> [(f32, f32, &'static str, u8); 2] {
    let respawn = if hardcore {
        "deathScreen.spectate"
    } else {
        "deathScreen.respawn"
    };
    // DeathScreen.init: `width / 2 - 100`, `height / 4 + 72` and `+ 96`, in
    // int GUI pixels.
    let (x, y) = ((w.ceil() / 2.0).floor() - 100.0, (h.ceil() / 4.0).floor());
    [
        (x, y + 72.0, respawn, 0),
        (x, y + 96.0, "deathScreen.titleScreen", 1),
    ]
}
/// `ActiveTextCollector`'s width of one line: every glyph's `advance`.
fn line_width(advance: &dyn Fn(char, &text::Style) -> f32, line: &Text) -> f32 {
    line.resolve_legacy()
        .chars()
        .map(|(c, style)| advance(c, style))
        .sum()
}

/// `DeathScreen.mouseClicked`'s `ClickableStyleFinder` over the cause line,
/// which `DeathScreen.visitText` draws centred at y 85: the style of the glyph
/// under `cursor`.
fn death_style_at(
    advance: &dyn Fn(char, &text::Style) -> f32,
    cause: &Text,
    width: f32,
    cursor: (f32, f32),
) -> Option<text::Style> {
    let left = ((width - line_width(advance, cause)) / 2.0).floor();
    let top = 85.0;
    if cursor.1 < top || cursor.1 >= top + 9.0 || cursor.0 < left {
        return None;
    }
    let mut x = cursor.0 - left;
    for (c, style) in cause.resolve_legacy().chars() {
        x -= advance(c, style);
        if x < 0.0 {
            return Some(style.clone());
        }
    }
    None
}
impl Game<'_> {
    /// `PauseScreen.getCustomAdditions`'s additions: the
    /// `minecraft:pause_screen_additions` tag's one dialog, or the
    /// `minecraft:custom_options` `dialog_list` when it names several. `None`
    /// when the tag is empty: the caller falls back to the server links
    /// button, as vanilla does.
    fn pause_screen_additions(&self) -> Option<(Text, Tag)> {
        let registries = &self.remote.as_ref()?.registries;
        let dialogs = registries.registries.get("minecraft:dialog")?;
        let tag = registries.tag("minecraft:dialog", "minecraft:pause_screen_additions")?;
        // addCustomDialogButtons' label: computeExternalTitle falls back to the title.
        let button = |dialog_tag: Tag| -> Option<(Text, Tag)> {
            let dialog = Dialog::parse(&dialog_tag)?;
            let label = dialog.external_title.unwrap_or(dialog.title);
            Some((label, dialog_tag))
        };
        match tag.len() {
            0 => None,
            1 => {
                let i = usize::try_from(tag[0]).ok()?;
                button(dialogs.get(i)?.1.clone()?)
            }
            // `Dialogs.CUSTOM_OPTIONS`: the dialog list over the same tag.
            _ => button(
                dialogs
                    .iter()
                    .find(|(name, _)| name == "minecraft:custom_options")?
                    .1
                    .clone()?,
            ),
        }
    }

    /// Singleplayer also has a connection, backed by the integrated server.
    pub(super) fn external_server(&self) -> bool {
        self.remote.is_some() && self.integrated.is_none()
    }
    /// `PauseScreen.createPauseMenu` (26.4): the other players icon is
    /// inactive unless this is a multiplayer server
    /// (`!minecraft.isMultiplayerServer()`), and says why on hover.
    fn player_reporting_active(&self) -> bool {
        self.external_server()
    }
    /// What `PauseScreen.init` reads and this screen can see change while it
    /// is open: the connection, a server's links, the custom-additions dialog
    /// and the rows the registered pages add.
    pub(super) fn pause_inputs(&self) -> PauseInputs {
        PauseInputs {
            remote: self.external_server(),
            links: !self.server_links().is_empty(),
            additions: self.pause_screen_additions().is_some(),
            rows: self.pause_rows().collect(),
        }
    }
    pub(super) fn pause_inputs_match(&self, old: &PauseInputs) -> bool {
        old.remote == self.external_server()
            && old.links == !self.server_links().is_empty()
            && old.additions == self.pause_screen_additions().is_some()
            && self.pause_rows().eq(old.rows.iter().copied())
    }
    /// The pause menu's widgets for a `ScreenBuild` at `(w, h)`: the buttons
    /// and the icon row. The build makes it once per open, resize and input
    /// change; the drawing, the click hit test and the key focus list read it.
    pub(super) fn pause_layout(&self, w: f32, h: f32) -> PauseLayout {
        self.pause_layout_for(&self.pause_inputs(), w, h)
    }
    /// `pause_layout` from inputs already read, as the build compares them.
    pub(super) fn pause_layout_for(&self, inputs: &PauseInputs, w: f32, h: f32) -> PauseLayout {
        PauseLayout {
            inputs: inputs.clone(),
            buttons: pause_buttons(
                w,
                h,
                inputs.remote,
                inputs.links,
                inputs.additions,
                &inputs.rows,
            ),
            icons: pause_icons(w, h, inputs.links, inputs.additions, &inputs.rows),
        }
    }

    /// The pause screen's built controls in `PauseScreen.init` order, for
    /// `screen_init_post` listeners.
    pub(super) fn pause_init_children(&self, w: f32, h: f32) -> Vec<mod_api::ScreenChild> {
        let fallback;
        let layout = match self.built_pause(w, h) {
            Some(layout) => layout,
            None => {
                fallback = self.pause_layout(w, h);
                &fallback
            }
        };
        let mut children = Vec::with_capacity(layout.buttons.len() + layout.icons.len());
        let friends = self.friends_shown();
        let reporting = self.player_reporting_active();
        for &(x, y, width, key, id, active) in &layout.buttons {
            let key = self.pause_button_key(key);
            let label = if id == 14 {
                self.pause_screen_additions()
                    .map(|(title, _)| title.plain())
            } else {
                None
            };
            children.push(mod_api::ScreenChild::new(
                pause_button_child_id(key, id),
                label.as_deref().unwrap_or(key),
                [x, y, width, 20.0],
                active,
            ));
            // PauseScreen.createPauseMenu registers the icon row immediately after Statistics.
            if id == 3 {
                for (i, &(x, y, _)) in layout.icons.iter().enumerate() {
                    children.push(mod_api::ScreenChild::new(
                        ICON_CHILD_IDS[i],
                        ICON_LABELS[i],
                        [x, y, 20.0, 20.0],
                        icon_active(i, friends, reporting),
                    ));
                }
            }
        }
        children
    }

    fn pause_button_removed(&self, key: &'static str, id: u8) -> bool {
        let removed = &self.screen_state.removed_children;
        !removed.is_empty()
            && removed.contains(pause_button_child_id(self.pause_button_key(key), id).as_ref())
    }

    fn pause_icon_removed(&self, i: usize) -> bool {
        self.screen_state
            .removed_children
            .contains(ICON_CHILD_IDS[i])
    }

    fn pause_button_key(&self, key: &'static str) -> &'static str {
        if self.options.split_guest && key == "menu.disconnect" {
            "horizon.split.leave"
        } else {
            key
        }
    }
    pub(super) fn draw_pause_menu(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        let friends = self.friends_shown();
        let reporting = self.player_reporting_active();
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        ui::menu_background(batch, atlas, 0.0, 0.0, w, h, true);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let title = Text::translate("menu.game", &[]);
        widgets::begin_screen(|| ScreenInfo::new("pause", title.plain()));
        let tw = atlas.font.width_text(&title);
        batch.text_styled(
            atlas,
            &title,
            ((w - tw) / 2.0).floor(),
            40.0,
            u32::MAX,
            true,
        );
        let additions = self.pause_screen_additions();
        let fallback;
        let layout = match self.built_pause(w, h) {
            Some(layout) => layout,
            None => {
                fallback = self.pause_layout(w, h);
                &fallback
            }
        };
        let mut tooltip = None;
        for &(x, y, bw, key, id, active) in &layout.buttons {
            let key = self.pause_button_key(key);
            if self.pause_button_removed(key, id) {
                continue;
            }
            let is_focused = self.pause_focus == Some(id);
            let hover = active && (ui::hovered(cursor, x, y, bw, 20.0) || is_focused);
            let label = match (id, &additions) {
                (14, Some((label, _))) => label.clone(),
                _ => Text::translate(key, &[]),
            };
            let agent_id = pause_button_agent_id(key, id);
            let action = match id {
                0 => Some(horizon_client::widgets::Action::Back),
                1 => Some(horizon_client::widgets::Action::Options),
                2 => Some(horizon_client::widgets::Action::Exit),
                _ => None,
            };
            ui::focused_button(
                batch,
                atlas,
                [x, y, bw, 20.0],
                &label,
                active,
                hover,
                is_focused,
                action,
                agent_id,
            );
            // PauseScreen's customAdditions button: CUSTOM_OPTIONS_TOOLTIP.
            if (id == 11 || id == 14) && hover {
                tooltip = Some(Text::translate("menu.custom_options.tooltip", &[]));
            }
        }
        for (i, &(x, y, sprite)) in layout.icons.iter().enumerate() {
            if self.pause_icon_removed(i) {
                continue;
            }
            let active = icon_active(i, friends, reporting);
            let is_focused = self.pause_focus == Some(ICON_IDS[i]);
            let hovered = ui::hovered(cursor, x, y, 20.0, 20.0);
            let hover = active && (hovered || is_focused);
            // The icon has no label: name it for controller focus and the
            // control socket's widget tree.
            if i == FRIENDS_ICON {
                horizon_client::widgets::record(super::friends::TITLE, [x, y, 20.0, 20.0], active);
            }
            ui::button(
                batch,
                atlas,
                x,
                y,
                20.0,
                20.0,
                &Text::empty(),
                active,
                hover,
            );
            // PauseScreen adds the icon row after Statistics: the icons'
            // messages (their tooltips too), the friends button's own.
            widgets::last_narratable_at(3 + i, |n| {
                let t = |key: &str| Text::translate(key, &[]).plain();
                let key = [
                    "",
                    "menu.other_players",
                    "menu.reportBugs",
                    "menu.sendFeedback",
                ][i];
                *n = if i == FRIENDS_ICON {
                    widgets::Narratable::named(t("gui.friends.open.narration"), n.rect, active)
                        .hint(t("gui.friends.open.tooltip"))
                } else {
                    widgets::Narratable::button(t(key), n.rect, active)
                        .hint(t(icon_label(i, active)))
                }
                .hovered(hover);
            });
            // SpriteIconButton.CenteredIcon: the 15x15 sprite at
            // x + width / 2 - 15 / 2 in integer pixels, untinted even
            // when the button is inactive.
            batch.sprite_scaled(atlas, sprite, x + 3.0, y + 3.0, 15.0, 15.0, u32::MAX);
            // A disabled widget still shows its tooltip in vanilla; the
            // other players icon then says there are no other players.
            if (hovered && (active || i == PLAYER_REPORTING)) || (is_focused && active) {
                tooltip = Some(if i == FRIENDS_ICON {
                    Text::literal(super::friends::title())
                } else {
                    Text::translate(icon_label(i, active), &[])
                });
            }
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        // SpriteIconButton.withTootip: the label as a tooltip.
        if let Some(tip) = tooltip {
            let lines: Vec<Text> = atlas
                .font
                .split_lines(&tip, batch.width)
                .into_iter()
                .map(|(line, _)| line)
                .collect();
            ui::tooltip(batch, atlas, &lines, cursor);
        }
    }
    pub(super) fn execute_pause_action(&mut self, hit: u8) -> Result<()> {
        match hit {
            0 => {
                self.pause_focus = None;
                self.set_screen(Screen::Playing);
                self.capture(true);
            }
            1 => self.open_options(false),
            3 => self.open_stats(),
            4 => self.open_advancements(true),
            9 => self.open_world_options(),
            10 => self.open_friends(),
            // DialogConnectionAccess.openDialog(Dialogs.SERVER_LINKS).
            11 => {
                self.links_ui.scroll = 0.0;
                self.set_screen(Screen::ServerLinks);
            }
            // ConfirmLinkScreen.confirmLink(this, CommonLinks...) on the pause screen.
            12 => {
                #[cfg(feature = "horizon-extras")]
                let url = crate::game::bugs_link::product_bugs_link();
                #[cfg(not(feature = "horizon-extras"))]
                let url: Option<String> = None;
                self.confirm_trusted_link(url.as_deref().unwrap_or(BUGS_LINK), Screen::Paused);
            }
            13 => self.confirm_trusted_link(feedback_link(), Screen::Paused),
            // PauseScreen: `new SocialInteractionsScreen(this)`. A stale
            // focus does not press it off a multiplayer server.
            15 => {
                if self.player_reporting_active() {
                    self.open_social(true);
                }
            }
            30 => self.open_split_settings(),
            id @ ADDED_PAGES.. => {
                let page = usize::from(id - ADDED_PAGES);
                self.open_options_at(false, horizon_client::options_ui::Page::Added(page));
            }
            // addCustomDialogButtons: DialogConnectionAccess.openDialog of the
            // additions dialog, from the pause menu.
            14 => {
                if let Some((_, dialog)) = self.pause_screen_additions() {
                    self.pause_focus = None;
                    self.set_screen(Screen::Playing);
                    self.capture(true);
                    self.show_dialog(&dialog);
                }
            }
            2 => self.close_world()?,
            _ => {}
        }
        Ok(())
    }
    /// The pause menu's full-width rows above Options: Splitscreen's settings, then the pages
    /// crates registered for the pause menu (`horizon_hooks::pages`), by their title.
    fn pause_rows(&self) -> impl Iterator<Item = (&'static str, u8)> {
        let split = self.options.split_guest || self.split_hud.menu;
        let pages = horizon_hooks::pages::engine::all().iter().enumerate();
        let added = pages
            .filter(|(i, page)| {
                page.place() == horizon_hooks::pages::Place::Pause
                    && *i < usize::from(u8::MAX - ADDED_PAGES)
            })
            .map(|(i, page)| (page.title(), ADDED_PAGES + i as u8));
        split
            .then_some((SPLIT_SETTINGS, 30))
            .into_iter()
            .chain(added)
    }
    pub(super) fn pause_click(&mut self) -> Result<()> {
        let cursor = self.cursor.input();
        let (w, h) = {
            let size = self
                .renderer
                .as_ref()
                .map_or([1, 1], |r| [r.config.width, r.config.height]);
            let b = HudBatch::new(size, self.settings.gui_scale_inputs());
            (b.width, b.height)
        };
        let fallback;
        let layout = match self.built_pause(w, h) {
            Some(layout) => layout,
            None => {
                fallback = self.pause_layout(w, h);
                &fallback
            }
        };
        let reporting = self.player_reporting_active();
        let friends_shown = self.friends_shown();
        let icons = layout.icons;
        let hit = layout
            .buttons
            .iter()
            .copied()
            .find(|b| {
                b.5 && !self.pause_button_removed(b.3, b.4)
                    && ui::hovered(cursor, b.0, b.1, b.2, 20.0)
            })
            .map(|b| b.4)
            .or_else(|| {
                // The icon row, by its action ids.
                (0..icons.len())
                    .filter(|&i| {
                        !self.pause_icon_removed(i) && icon_active(i, friends_shown, reporting)
                    })
                    .find(|&i| ui::hovered(cursor, icons[i].0, icons[i].1, 20.0, 20.0))
                    .map(|i| ICON_IDS[i])
            });
        if let Some(id) = hit {
            self.pause_focus = Some(id);
            self.audio.play_button_click();
            self.execute_pause_action(id)?;
        }
        Ok(())
    }
    pub(super) fn pause_key(&mut self, key: KeyCode) -> Result<()> {
        let (w, h) = {
            let size = self
                .renderer
                .as_ref()
                .map_or([1, 1], |r| [r.config.width, r.config.height]);
            let b = HudBatch::new(size, self.settings.gui_scale_inputs());
            (b.width, b.height)
        };
        let fallback;
        let layout = match self.built_pause(w, h) {
            Some(layout) => layout,
            None => {
                fallback = self.pause_layout(w, h);
                &fallback
            }
        };
        // The widget tuples are `Copy`: one small copy per press keeps the
        // build readable while the focus moves.
        let buttons = layout.buttons.to_vec();
        let icons = layout.icons;
        let mut active_ids: Vec<u8> = buttons
            .iter()
            .copied()
            .filter(|b| b.5 && !self.pause_button_removed(b.3, b.4))
            .map(|b| b.4)
            .collect();
        let friends = self.friends_shown();
        let reporting = self.player_reporting_active();
        active_ids.extend(pause_icon_focus_ids(
            friends,
            reporting,
            &self.screen_state.removed_children,
        ));
        if active_ids.is_empty() {
            return Ok(());
        }
        match key {
            KeyCode::Tab => {
                let reverse = self.has_shift_down();
                let next = match self.pause_focus {
                    Some(cur) => {
                        if let Some(pos) = active_ids.iter().position(|&id| id == cur) {
                            if reverse {
                                if pos == 0 {
                                    active_ids.last().copied()
                                } else {
                                    Some(active_ids[pos - 1])
                                }
                            } else if pos + 1 >= active_ids.len() {
                                active_ids.first().copied()
                            } else {
                                Some(active_ids[pos + 1])
                            }
                        } else if reverse {
                            active_ids.last().copied()
                        } else {
                            active_ids.first().copied()
                        }
                    }
                    None => {
                        if reverse {
                            active_ids.last().copied()
                        } else {
                            active_ids.first().copied()
                        }
                    }
                };
                self.pause_focus = next;
            }
            KeyCode::ArrowUp | KeyCode::ArrowDown | KeyCode::ArrowLeft | KeyCode::ArrowRight => {
                let mut rects: Vec<(u8, f32, f32, f32)> = buttons
                    .iter()
                    .copied()
                    .filter(|b| active_ids.contains(&b.4))
                    .map(|b| (b.4, b.0, b.1, b.2))
                    .collect();
                for (i, &(x, y, _)) in icons.iter().enumerate() {
                    let id = ICON_IDS[i];
                    if active_ids.contains(&id) {
                        rects.push((id, x, y, 20.0));
                    }
                }
                let cur_id = self.pause_focus.unwrap_or(0);
                if let Some(cur) = rects.iter().find(|r| r.0 == cur_id) {
                    let (cx, cy) = (cur.1 + cur.3 / 2.0, cur.2 + 10.0);
                    let mut best: Option<(u8, f32)> = None;
                    for r in &rects {
                        if r.0 == cur_id {
                            continue;
                        }
                        let (rx, ry) = (r.1 + r.3 / 2.0, r.2 + 10.0);
                        let (dx, dy) = (rx - cx, ry - cy);
                        let valid = match key {
                            KeyCode::ArrowUp => dy < -4.0,
                            KeyCode::ArrowDown => dy > 4.0,
                            KeyCode::ArrowLeft => dx < -4.0,
                            KeyCode::ArrowRight => dx > 4.0,
                            _ => false,
                        };
                        if !valid {
                            continue;
                        }
                        let dist = match key {
                            KeyCode::ArrowUp | KeyCode::ArrowDown => dy.abs() + dx.abs() * 2.0,
                            KeyCode::ArrowLeft | KeyCode::ArrowRight => dx.abs() + dy.abs() * 2.0,
                            _ => f32::MAX,
                        };
                        if best.as_ref().is_none_or(|(_, d)| dist < *d) {
                            best = Some((r.0, dist));
                        }
                    }
                    if let Some((next_id, _)) = best {
                        self.pause_focus = Some(next_id);
                    }
                } else {
                    self.pause_focus = Some(active_ids[0]);
                }
            }
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => {
                if let Some(hit) = self.pause_focus.filter(|id| active_ids.contains(id)) {
                    self.audio.play_button_click();
                    self.execute_pause_action(hit)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    /// DeathScreen: gradient, the title at double size, the cause and score.
    pub(super) fn draw_death_screen(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        // fillGradient(0x60500000 -> 0xA0803030).
        let rows = h.ceil() as i32;
        for y in 0..rows {
            let t = y as f32 / h.max(1.0);
            let lerp = |a: f32, b: f32| (a + (b - a) * t) as u8;
            batch.fill(
                atlas,
                0.0,
                y as f32,
                w,
                1.0,
                rgba(
                    lerp(80.0, 128.0),
                    lerp(0.0, 48.0),
                    lerp(0.0, 48.0),
                    lerp(96.0, 160.0),
                ),
            );
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        // DeathScreen.handleExitToTitleScreen: the TitleConfirmScreen takes the
        // screen over, on the same background.
        if let Some(opened) = self.ui.death_confirm {
            let (title, labels) = death_confirm_texts();
            // ConfirmScreen.getNarrationMessage: its title and its (empty)
            // message.
            widgets::begin_screen(|| {
                ScreenInfo::new(
                    "death/confirm",
                    widgets::join_for_narration(&[&title.plain(), ""]),
                )
            });
            let size = self.gui_size();
            let mut confirm = Confirm::new(&atlas.font, size, &title, &Text::literal(""));
            confirm.focus = self.death_focus.map(|f| f as usize);
            confirm.draw_active(
                batch,
                atlas,
                cursor,
                [&labels[0], &labels[1]],
                opened.elapsed().as_millis() >= 1000,
            );
            self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
            return;
        }
        let title = if self.level.hardcore {
            "deathScreen.title.hardcore"
        } else {
            "deathScreen.title"
        };
        let title = Text::translate(title, &[]);
        widgets::begin_screen(|| ScreenInfo::new("death", title.plain()));
        let tw = atlas.font.width_text(&title);
        ui::text_scaled(
            batch,
            atlas,
            &title,
            (w / 2.0 - tw).floor(),
            60.0,
            2.0,
            u32::MAX,
        );
        if let Some(cause) = &self.ui.death_text {
            let cw = atlas.font.width_text(cause);
            batch.text_styled(atlas, cause, ((w - cw) / 2.0).floor(), 85.0, u32::MAX, true);
        }
        let score = Text::translate(
            "deathScreen.score.value",
            &[Text::colored(
                self.experience.score.to_string(),
                text::YELLOW,
            )],
        );
        let sw = atlas.font.width_text(&score);
        batch.text_styled(
            atlas,
            &score,
            ((w - sw) / 2.0).floor(),
            100.0,
            u32::MAX,
            true,
        );
        let active = self
            .ui
            .died_at
            .is_none_or(|t| t.elapsed().as_millis() >= 1000);
        for (x, y, key, id) in death_buttons(w, h, self.level.hardcore) {
            let is_focused = self.death_focus == Some(id);
            let hover = active && (ui::hovered(cursor, x, y, 200.0, 20.0) || is_focused);
            ui::button(
                batch,
                atlas,
                x,
                y,
                200.0,
                20.0,
                &Text::translate(key, &[]),
                active,
                hover,
            );
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        // DeathScreen.visitText(HoveredTextEffects.TOOLTIP_AND_CURSOR): a
        // styled cause shows its hover tooltip, and a clickable one asks for
        // the hand.
        if let Some(cause) = &self.ui.death_text
            && let Some(style) =
                death_style_at(&|c, style| atlas.font.advance(c, style), cause, w, cursor)
        {
            if let Some(hover) = &style.hover {
                ui::tooltip(batch, atlas, &[(**hover).clone()], cursor);
            }
            if style.click.is_some() {
                widgets::request_cursor(widgets::Cursor::PointingHand);
            }
        }
    }
    /// LocalPlayer.respawn: the player comes back (the death screen's
    /// button, or at once with `immediate_respawn`).
    pub(super) fn respawn_player(&mut self) -> Result<()> {
        self.death_focus = None;
        self.ui.death_text = None;
        // LocalPlayer.respawn: KeyMapping.resetToggleKeys.
        self.toggles.respawn();
        self.remote_respawn();
        Ok(())
    }
    pub(super) fn death_click(&mut self) -> Result<()> {
        let cursor = self.cursor.input();
        if self
            .ui
            .died_at
            .is_some_and(|t| t.elapsed().as_millis() < 1000)
        {
            return Ok(());
        }
        if let Some(opened) = self.ui.death_confirm {
            // ConfirmScreen.setDelay: both buttons wait 20 ticks.
            if opened.elapsed().as_millis() < 1000 {
                return Ok(());
            }
            let (title, _) = death_confirm_texts();
            let confirm = Confirm::new(
                &self.gui.atlas.font,
                self.gui_size(),
                &title,
                &Text::literal(""),
            );
            if let Some(yes) = confirm.answer_at(cursor) {
                self.death_focus = Some(if yes { 0 } else { 1 });
                self.death_confirm_answer(yes)?;
            }
            return Ok(());
        }
        // DeathScreen.mouseClicked first looks for a click event on the
        // cause line: an open_url link goes through the chat link flow.
        if let Some(cause) = &self.ui.death_text {
            let atlas = &self.gui.atlas;
            let mid = self.gui_size().0;
            if let Some(text::Style {
                click: Some(ClickEvent::OpenUrl(url)),
                ..
            }) = death_style_at(&|c, style| atlas.font.advance(c, style), cause, mid, cursor)
            {
                self.click_url(url);
                return Ok(());
            }
        }
        let size = self
            .renderer
            .as_ref()
            .map_or([1, 1], |r| [r.config.width, r.config.height]);
        let b = HudBatch::new(size, self.settings.gui_scale_inputs());
        let hit = death_buttons(b.width, b.height, self.level.hardcore)
            .into_iter()
            .find(|d| ui::hovered(cursor, d.0, d.1, 200.0, 20.0))
            .map(|d| d.3);
        if let Some(id) = hit {
            self.death_focus = Some(id);
        }
        // handleExitToTitleScreen: outside hardcore, Title Screen asks first.
        if hit == Some(1) && !self.level.hardcore {
            self.ui.death_confirm = Some(std::time::Instant::now());
            self.audio.play_button_click();
            return Ok(());
        }
        self.death_action(hit)
    }
    pub(super) fn death_key(&mut self, key: KeyCode) -> Result<()> {
        if self
            .ui
            .died_at
            .is_some_and(|t| t.elapsed().as_millis() < 1000)
        {
            return Ok(());
        }
        if let Some(opened) = self.ui.death_confirm {
            if opened.elapsed().as_millis() < 1000 {
                return Ok(());
            }
            match key {
                KeyCode::Escape => {
                    self.audio.play_button_click();
                    self.death_confirm_answer(false)?;
                }
                KeyCode::Tab => {
                    let reverse = self.has_shift_down();
                    self.death_focus = match self.death_focus {
                        Some(0) => Some(1),
                        Some(1) => Some(0),
                        _ => {
                            if reverse {
                                Some(1)
                            } else {
                                Some(0)
                            }
                        }
                    };
                }
                KeyCode::ArrowLeft => self.death_focus = Some(0),
                KeyCode::ArrowRight => self.death_focus = Some(1),
                KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => {
                    let yes = self.death_focus != Some(1);
                    self.audio.play_button_click();
                    self.death_confirm_answer(yes)?;
                }
                _ => {}
            }
            return Ok(());
        }
        match key {
            KeyCode::Tab => {
                let reverse = self.has_shift_down();
                self.death_focus = match self.death_focus {
                    Some(0) => Some(1),
                    Some(1) => Some(0),
                    _ => {
                        if reverse {
                            Some(1)
                        } else {
                            Some(0)
                        }
                    }
                };
            }
            KeyCode::ArrowUp => self.death_focus = Some(0),
            KeyCode::ArrowDown => self.death_focus = Some(1),
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => {
                let Some(hit) = self.death_focus else {
                    return Ok(());
                };
                self.audio.play_button_click();
                if hit == 1 && !self.level.hardcore {
                    self.ui.death_confirm = Some(std::time::Instant::now());
                    self.death_focus = Some(0);
                    return Ok(());
                }
                self.death_action(Some(hit))?;
            }
            _ => {}
        }
        Ok(())
    }
    /// The confirm screen's answer: yes leaves the world, no respawns
    /// (`DeathScreen.handleExitToTitleScreen`'s callback).
    pub(super) fn death_confirm_answer(&mut self, yes: bool) -> Result<()> {
        self.ui.death_confirm = None;
        if yes {
            self.audio.play_button_click();
            self.close_world()
        } else {
            self.death_action(Some(0))
        }
    }
    /// A death screen button: 0 respawns (or spectates in hardcore), 1 leaves.
    fn death_action(&mut self, hit: Option<u8>) -> Result<()> {
        match hit {
            Some(0) => self.respawn_player()?,
            Some(1) => self.close_world()?,
            _ => {}
        }
        if hit.is_some() {
            self.audio.play_button_click();
        }
        Ok(())
    }
}

fn pause_button_agent_id(key: &'static str, id: u8) -> Option<&'static str> {
    match id {
        0 => Some("back-to-game"),
        1 => Some("options"),
        2 => Some(match key {
            "menu.disconnect" => "disconnect",
            "horizon.split.leave" => "leave",
            _ => "save-and-quit-to-title",
        }),
        3 => Some("statistics"),
        4 => Some("advancements"),
        9 => Some("world-options"),
        11 => Some("server-links"),
        14 => Some("custom-additions"),
        30 => Some("splitscreen-settings"),
        _ => None,
    }
}

fn pause_button_child_id(key: &'static str, id: u8) -> std::borrow::Cow<'static, str> {
    pause_button_agent_id(key, id).map_or_else(|| format!("pause-button-{id}").into(), Into::into)
}

#[cfg(test)]
mod tests {
    use super::{
        ADDED_PAGES, PLAYER_REPORTING, SPLIT_SETTINGS, Screen, death_buttons, icon_label,
        pause_buttons, pause_icon_focus_ids, pause_icons,
    };

    #[test]
    fn death_buttons_sit_on_whole_gui_pixels() {
        // DeathScreen.init in ints: a 427x253 GUI (1709x1009 at scale 4) puts
        // Respawn at (113, 63 + 72), not (113.5, 63.25 + 72).
        let at = |w, h| death_buttons(w, h, false).map(|b| (b.0, b.1));
        assert_eq!(at(427.0, 253.0), [(113.0, 135.0), (113.0, 159.0)]);
        assert_eq!(at(320.0, 334.0), [(60.0, 155.0), (60.0, 179.0)]);
    }

    #[test]
    fn menu_blur_matches_vanilla_screen_backgrounds() {
        for screen in [
            Screen::Options,
            Screen::Stats,
            Screen::Advancements,
            Screen::WorldOptions,
        ] {
            assert!(screen.blurs_background(false));
            assert!(screen.blurs_background(true));
        }
        assert!(Screen::Paused.blurs_background(true));
        assert!(!Screen::Paused.blurs_background(false));
        for screen in [
            Screen::Playing,
            Screen::GameModeSwitcher,
            Screen::Chat,
            Screen::Creative,
            Screen::Inventory,
            Screen::Dead,
            Screen::CommandBlock,
            Screen::BlockEditor,
            Screen::Win,
        ] {
            assert!(!screen.blurs_background(true));
            assert!(!screen.blurs_background(false));
        }
    }

    /// `Screen.isPauseScreen` per 26.3: the class default is true, and only
    /// these classes override it false; the game-master editors keep the
    /// default. A world with one of the true screens open stops ticking
    /// (`Minecraft.pause` through `Gui.isPausing`).
    #[test]
    fn only_the_screens_that_override_is_pause_screen_keep_the_world_running() {
        for screen in [
            Screen::Creative,
            Screen::Inventory,
            Screen::Chat,
            Screen::Dead,
            Screen::GameModeSwitcher,
            Screen::Social,
            Screen::Playing,
            Screen::Overlay("emote_wheel"),
            Screen::Mod,
            Screen::Win,
        ] {
            assert!(!screen.is_pause_screen(), "{}", screen.id());
        }
        for screen in [
            Screen::Paused,
            Screen::Options,
            Screen::Stats,
            Screen::Advancements,
            Screen::WorldOptions,
            Screen::Friends,
            Screen::ServerLinks,
            Screen::ConfirmLink,
            Screen::DialogWarning,
            Screen::DemoIntro,
            Screen::CommandBlock,
            Screen::BlockEditor,
            Screen::DebugOptions,
            Screen::HudEditor,
            Screen::TouchEditor,
        ] {
            assert!(screen.is_pause_screen(), "{}", screen.id());
        }
    }

    #[test]
    fn pause_menu_uses_disconnect_for_servers_and_keeps_world_options() {
        for (remote, label) in [(false, "menu.returnToMenu"), (true, "menu.disconnect")] {
            let buttons = pause_buttons(427.0, 240.0, remote, false, false, &[]);
            let quit = buttons.iter().find(|b| b.4 == 2).unwrap();
            assert_eq!(quit.3, label);
            assert!(quit.5);
            assert!(buttons.iter().any(|b| b.4 == 9 && b.5));
        }
    }

    #[test]
    fn pause_icons_report_bugs_and_feedback_are_active_like_vanilla() {
        use super::{FRIENDS_ICON, icon_active};
        // PauseScreen.createPauseMenu (26.4): the row is friends, other
        // players, report bugs, feedback; bugs and feedback are live,
        // friends follows its list, other players follows the server kind.
        assert!(icon_active(2, false, false) && icon_active(3, false, false));
        assert!(icon_active(FRIENDS_ICON, true, false) && !icon_active(FRIENDS_ICON, false, false));
        assert!(icon_active(PLAYER_REPORTING, false, true));
        assert!(!icon_active(PLAYER_REPORTING, true, false));
    }

    #[test]
    fn pause_keyboard_focus_includes_the_active_icon_buttons() {
        let removed = Default::default();
        assert!(pause_icon_focus_ids(false, true, &removed).eq([15, 12, 13]));
        assert!(pause_icon_focus_ids(true, true, &removed).eq([10, 15, 12, 13]));
        assert!(pause_icon_focus_ids(true, false, &removed).eq([10, 12, 13]));
        let removed = ["friends".to_owned(), "report-bugs".to_owned()].into();
        assert!(pause_icon_focus_ids(true, true, &removed).eq([15, 13]));
        assert_ne!(
            super::pause_button_child_id("menu.options", super::ADDED_PAGES),
            super::pause_button_child_id("menu.options", 1)
        );
    }

    /// `PauseScreen.createPauseMenu` (26.4): other players is inactive
    /// unless this is a multiplayer server, and its tooltip then says
    /// `menu.other_players.no_players`.
    #[test]
    fn other_players_tooltip_names_the_inactive_reason() {
        assert_eq!(
            icon_label(PLAYER_REPORTING, false),
            "menu.other_players.no_players"
        );
        assert_eq!(icon_label(PLAYER_REPORTING, true), "menu.other_players");
    }

    #[test]
    fn server_links_adds_a_full_width_row_above_options() {
        let with = pause_buttons(427.0, 240.0, true, true, false, &[]);
        let without = pause_buttons(427.0, 240.0, true, false, false, &[]);
        let links = with.iter().find(|b| b.4 == 11).unwrap();
        assert_eq!(links.2, 204.0);
        assert_eq!(links.3, "menu.server_links");
        assert!(links.5);
        // The icon row sits above it; Options and Disconnect move down 24.
        let icons = pause_icons(427.0, 240.0, true, false, &[]);
        let y0_icons = ((240.0f32 - 190.0) * 0.25).floor() + 98.0;
        assert_eq!(icons[0].1, y0_icons);
        assert!(links.1 > icons[0].1);
        for b in &with {
            if b.4 == 1 || b.4 == 9 || b.4 == 2 {
                let same = without.iter().find(|o| o.4 == b.4).unwrap();
                assert_eq!(b.1, same.1 + 24.0 - 6.0, "{}", b.3);
            }
        }
    }

    #[test]
    fn pause_screen_additions_takes_the_server_links_row() {
        // getCustomAdditions: one additions button in row 3, never next to the
        // links button, so the grid keeps one extra row either way.
        let with = pause_buttons(427.0, 240.0, true, true, true, &[]);
        let links = pause_buttons(427.0, 240.0, true, true, false, &[]);
        assert!(with.iter().all(|b| b.4 != 11));
        let button = with.iter().find(|b| b.4 == 14).unwrap();
        assert_eq!(
            (button.0, button.1, button.2, button.5),
            (links[3].0, links[3].1, 204.0, true)
        );
        for id in [1, 9, 2] {
            let add = with.iter().find(|b| b.4 == id).unwrap();
            let link = links.iter().find(|b| b.4 == id).unwrap();
            assert_eq!(add.1, link.1);
        }
        assert_eq!(
            pause_icons(427.0, 240.0, true, true, &[])[0].1,
            pause_icons(427.0, 240.0, true, false, &[])[0].1
        );
    }
    #[test]
    fn registered_pages_stack_above_options_in_the_pause_menu() {
        let rows = [
            (SPLIT_SETTINGS, 30),
            ("test.page.a", ADDED_PAGES),
            ("test.page.b", ADDED_PAGES + 2),
        ];
        let buttons = pause_buttons(427.0, 300.0, true, false, false, &rows);
        let y = |id| buttons.iter().find(|b| b.4 == id).unwrap().1;
        assert_eq!(y(ADDED_PAGES), y(30) + 24.0);
        assert_eq!(y(ADDED_PAGES + 2), y(ADDED_PAGES) + 24.0);
        assert_eq!(
            y(1),
            y(ADDED_PAGES + 2) + 24.0,
            "Options under the last one"
        );
        // The grid stays centred: three more rows start it higher.
        let without = pause_buttons(427.0, 300.0, true, false, false, &[]);
        let back = |b: &[(f32, f32, f32, &str, u8, bool)]| b.iter().find(|b| b.4 == 0).unwrap().1;
        assert!(back(&buttons) < back(&without));
    }
    #[test]
    fn split_settings_preserves_dialog_rows_and_icon_actions() {
        for (links, additions) in [(false, false), (true, false), (false, true), (true, true)] {
            let buttons = pause_buttons(
                427.0,
                300.0,
                true,
                links,
                additions,
                &[(SPLIT_SETTINGS, 30)],
            );
            let split = buttons.iter().find(|b| b.4 == 30).unwrap();
            let options = buttons.iter().find(|b| b.4 == 1).unwrap();
            assert_eq!(options.1, split.1 + 24.0);
            if links || additions {
                let custom = buttons
                    .iter()
                    .find(|b| b.4 == if additions { 14 } else { 11 })
                    .unwrap();
                assert_eq!(split.1, custom.1 + 24.0);
            }
            assert!(buttons.iter().all(|b| b.4 != 12 && b.4 != 13));
            assert!(
                !pause_buttons(427.0, 300.0, true, links, additions, &[])
                    .iter()
                    .any(|b| b.4 == 30)
            );
        }
    }

    /// `DeathScreen.mouseClicked`'s `ClickableStyleFinder`: the cause line's
    /// glyph under the pointer decides the link, and the line's edges are no
    /// link.
    #[test]
    fn a_death_causes_link_is_the_glyph_under_the_pointer() {
        use horizon_client::text::{ClickEvent, Style, Text};
        let link = Style {
            click: Some(ClickEvent::OpenUrl("https://example.com".into())),
            ..Style::default()
        };
        let cause = Text::literal("ab").append(Text::styled("cd", link));
        let advance = |_: char, _: &Style| 6.0;
        let at = |x: f32, y: f32| {
            super::death_style_at(&advance, &cause, 427.0, (x, y)).and_then(|s| s.click)
        };
        // Four 6-pixel glyphs centred in 427: the line starts at 201.
        assert_eq!(at(203.0, 86.0), None);
        assert_eq!(at(209.0, 86.0), None);
        assert_eq!(
            at(215.0, 86.0),
            Some(ClickEvent::OpenUrl("https://example.com".into()))
        );
        assert_eq!(
            at(221.0, 86.0),
            Some(ClickEvent::OpenUrl("https://example.com".into()))
        );
        assert_eq!(at(227.0, 86.0), None);
        assert_eq!(at(215.0, 84.0), None);
    }
}
