//! `ServerLinksDialogScreen`: the pause menu's "Server Links..." button opens
//! the `minecraft:server_links` dialog (the `pause_screen_additions` tag's
//! fallback when a server sent ClientboundServerLinksPacket): a scrollable
//! list of the server's links, each opened through `ConfirmLinkScreen`
//! (Screen.clickUrlAction), and the `dialog/warning_button`'s
//! DialogScreen.WarningScreen ("Note about custom screens").
//! https://mcsrc.dev/2/26.3/net/minecraft/client/gui/screens/dialog/ServerLinksDialogScreen
use super::{Game, Screen, packs::open_uri};
use horizon_client::confirm_screen::{ConfirmLayout, confirm_layout, confirm_link_layout};
use horizon_client::{Result, clipboard::Clipboard, hud::HudBatch, text::Text, ui};
use horizon_protocol::packets::configuration::{ServerLink, ServerLinkKind};

/// HeaderAndFooterLayout's header and footer heights; the content wants to
/// start 30 pixels under the header (its `CONTENTS_MARGIN_TOP`).
const HEADER: f32 = 33.0;
const FOOTER: f32 = 33.0;
const CONTENT_TOP: f32 = HEADER + 30.0;
/// `server_links.json`: `columns` 1, `button_width` 310, `exit_action`'s 200.
const LINK_WIDTH: f32 = 310.0;
/// packControlsIntoColumns: rowSpacing 2 under the 20-pixel buttons.
const ROW: f32 = 22.0;
/// ScrollableLayout's BOTH reserve (scrollbarSpacing 4 + SCROLLBAR_WIDTH 6).
const SCROLL_RESERVE: f32 = 10.0;
/// DialogScreen's `dialog/warning_button` ImageButton.
const WARNING_BUTTON: f32 = 20.0;

/// The ServerLinks screen's state: ScrollableLayout's scroll and the link
/// ConfirmLinkScreen is asking about (`Screen::ConfirmLink`).
#[derive(Default)]
pub(super) struct LinksUi {
    pub scroll: f32,
    pub confirm: Option<String>,
    /// `ConfirmLinkScreen.trusted`: the pause menu's buttons ask with the
    /// trusted text and no warning; a server's link is untrusted.
    pub trusted: bool,
    /// The screen the confirmation returns to (its parent); Server Links when unset.
    pub back: Option<Screen>,
}

/// `Util.parseAndValidateUntrustedUri`: an absolute `http`/`https` URI
/// (java.net.URI's scheme then the allowlist; whitespace-free).
pub(super) fn valid_untrusted_uri(uri: &str) -> bool {
    let Some(colon) = uri.find(':') else {
        return false;
    };
    let scheme = &uri[..colon];
    let mut chars = scheme.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return false;
    }
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return false;
    }
    !uri.chars().any(|c| c.is_control() || c == ' ')
}
/// `ClientCommonPacketListenerImpl.handleServerLinks`: keep only the links
/// that validate, warning about the dropped ones.
pub(super) fn trusted(links: Vec<ServerLink>) -> Vec<ServerLink> {
    links
        .into_iter()
        .filter(|l| {
            let ok = valid_untrusted_uri(&l.link);
            if !ok {
                log::warn!("Horizon: server sent an invalid link: {}", l.link);
            }
            ok
        })
        .collect()
}
/// `ServerLinks.KnownLinkType` by id.
const KNOWN: [&str; 10] = [
    "report_bug",
    "community_guidelines",
    "support",
    "status",
    "feedback",
    "community",
    "website",
    "forums",
    "news",
    "announcements",
];
/// `ServerLinks.Entry.displayName`: `known_server_link.<name>` for a known
/// type (ByIdMap.ZERO reads unknown ids as `report_bug`), the component else.
fn link_label(link: &ServerLink) -> Text {
    match &link.kind {
        ServerLinkKind::Known(id) => Text::translate(
            &format!(
                "known_server_link.{}",
                KNOWN.get(*id as usize).copied().unwrap_or(KNOWN[0])
            ),
            &[],
        ),
        ServerLinkKind::Custom(tag) => {
            horizon_client::scoreboard::comp_text(&horizon_client::scoreboard::tag_to_json(tag))
        }
    }
}

/// `serverLinks.findKnownType(KnownLinkType.BUG_REPORT)`: the first known link whose type reads
/// as `report_bug` (ByIdMap.ZERO reads unknown ids as it too).
fn bug_report_link(links: &[ServerLink]) -> Option<&str> {
    links
        .iter()
        .find(|link| match link.kind {
            ServerLinkKind::Known(id) => {
                KNOWN.get(id as usize).is_none_or(|name| *name == KNOWN[0])
            }
            ServerLinkKind::Custom(_) => false,
        })
        .map(|link| link.link.as_str())
}

/// `DisconnectionDetails`' report and bug report link, kept for the disconnect screen the next
/// `leave_server` opens.
#[derive(Default)]
pub(super) struct DisconnectDetails {
    pub report: Option<std::path::PathBuf>,
    pub bug_report: Option<String>,
}

/// The scrolled column of link buttons: content height and, for a list that
/// fits, the `HeaderAndFooterLayout` contents frame's top.
fn list_height(n: usize) -> f32 {
    n as f32 * ROW - 2.0
}
fn list_top(h: f32, n: usize) -> f32 {
    CONTENT_TOP.min(h - FOOTER - list_height(n).min(h - HEADER - FOOTER))
}
fn scroll_limit(h: f32, n: usize) -> f32 {
    (list_height(n) - (h - HEADER - FOOTER)).max(0.0)
}

/// `ServerLinksScreen`'s buttons as (x, y) over the scrolled content, and the
/// footer `Back` button's corner. `top` includes the scroll.
fn link_buttons(w: f32, top: f32, n: usize) -> Vec<(f32, f32)> {
    let x = ((w - LINK_WIDTH - 2.0 * SCROLL_RESERVE) / 2.0 + SCROLL_RESERVE).floor();
    (0..n).map(|i| (x, top + i as f32 * ROW)).collect()
}
/// The warning button beside the title (DialogScreen's title row: 10 pixels
/// apart), clamped onto the screen (makeSureWarningButtonIsInBounds).
fn warning_button(w: f32, h: f32, title_width: f32) -> (f32, f32) {
    let x = ((w - title_width - 30.0) / 2.0).floor() + title_width + 10.0;
    let y = ((HEADER - WARNING_BUTTON) / 2.0).floor();
    if x < 0.0 || y < 0.0 || x > w - WARNING_BUTTON || y > h - WARNING_BUTTON {
        (0.0f32.max(w - 40.0), 5.0f32.min(h))
    } else {
        (x, y)
    }
}
fn back_button(w: f32, h: f32) -> (f32, f32) {
    (
        ((w - 200.0) / 2.0).floor(),
        h - FOOTER + ((FOOTER - 20.0) / 2.0).floor(),
    )
}

impl Game<'_> {
    /// `ClientCommonPacketListenerImpl.storeDisconnectionReport`, for `createDisconnectionInfo`
    /// (an exception ended the connection) and `onPacketError`: the report goes to the game
    /// folder's `debug/` (`PacketUtils.fillCrashReport`'s `Connection` details with it), and
    /// the disconnect screen gets its path and the server's `bug_report` link.
    pub(super) fn store_disconnection_report(&mut self, error: &str) {
        let bug_report = bug_report_link(self.server_links()).map(str::to_owned);
        // PacketListener.fillCrashReport, then fillListenerSpecificCrashDetails.
        let server_type = if self.integrated.is_some() {
            "<none>"
        } else if self.last_server.realm {
            "REALM"
        } else if self.last_server.lan() {
            "LAN"
        } else {
            "OTHER"
        };
        let mut connection = vec![("Flow".to_owned(), "CLIENTBOUND".to_owned())];
        if let Some(remote) = &self.remote {
            connection.push(("Is Local".into(), (!remote.external_server).to_string()));
            connection.push(("Server type".into(), server_type.into()));
            connection.push(("Server brand".into(), remote.brand.clone()));
        }
        let game_dir = std::env::current_dir().unwrap_or_default();
        let report = horizon_client::crash::save_disconnect_report(
            &game_dir,
            error,
            &connection,
            bug_report.as_deref(),
        );
        self.disconnect_details = Some(DisconnectDetails { report, bug_report });
    }
    /// `connection.serverLinks()`: the links the open server sent (empty for
    /// a world without a connection or one that sent none).
    pub(super) fn server_links(&self) -> &[ServerLink] {
        self.remote
            .as_ref()
            .map_or(&[], |r| r.server_links.as_slice())
    }
    /// DialogScreen over the pause menu: `menu.server_links.title`, the
    /// scrollable link buttons and `gui.back` in the footer.
    pub(super) fn draw_server_links(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        // ServerLinksDialogScreen: the dialog's title.
        horizon_client::widgets::begin_screen(|| {
            horizon_client::widgets::ScreenInfo::new(
                "server_links",
                super::screen_info::tr("menu.server_links.title", &[]),
            )
        });
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        ui::menu_background(batch, atlas, 0.0, 0.0, w, h, true);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let links = self.server_links().to_vec();
        self.links_ui.scroll = self
            .links_ui
            .scroll
            .clamp(0.0, scroll_limit(h, links.len()));
        let top = list_top(h, links.len()) - self.links_ui.scroll.trunc();
        // The title row: the title, then 10 pixels on the warning button.
        let title = Text::translate("menu.server_links.title", &[]);
        let tw = atlas.font.width_text(&title);
        let tx = ((w - tw - 30.0) / 2.0).floor();
        batch.text_styled(atlas, &title, tx, 12.0, u32::MAX, true);
        let (wx, wy) = warning_button(w, h, tw);
        let wh = ui::hovered(cursor, wx, wy, WARNING_BUTTON, WARNING_BUTTON);
        // DialogScreen.createWarningButton: an ImageButton with its own
        // message and its tooltip.
        horizon_client::widgets::narratable(|| {
            horizon_client::widgets::Narratable::button(
                super::screen_info::tr("menu.custom_screen_info.button_narration", &[]),
                [wx, wy, WARNING_BUTTON, WARNING_BUTTON],
                true,
            )
            .hovered(wh)
            .hint(super::screen_info::tr(
                "menu.custom_screen_info.tooltip",
                &[],
            ))
        });
        horizon_client::widgets::record(
            "menu.custom_screen_info.tooltip",
            [wx, wy, WARNING_BUTTON, WARNING_BUTTON],
            true,
        );
        batch.sprite_scaled(
            atlas,
            if wh {
                "gui/sprites/dialog/warning_button_highlighted"
            } else {
                "gui/sprites/dialog/warning_button"
            },
            wx,
            wy,
            WARNING_BUTTON,
            WARNING_BUTTON,
            u32::MAX,
        );
        let first = batch.vertices.len();
        let inside = cursor.1 >= HEADER && cursor.1 < h - FOOTER;
        for (link, (x, y)) in links.iter().zip(link_buttons(w, top, links.len())) {
            let hover = inside && ui::hovered(cursor, x, y, LINK_WIDTH, 20.0);
            ui::button(
                batch,
                atlas,
                x,
                y,
                LINK_WIDTH,
                20.0,
                &link_label(link),
                true,
                hover,
            );
        }
        batch.clip_since(first, 0.0, HEADER, w, h - FOOTER);
        ui::scrollbar(
            batch,
            atlas,
            (w / 2.0).floor() + 155.0 + 4.0,
            HEADER,
            h - FOOTER,
            list_height(links.len()),
            self.links_ui.scroll.trunc(),
        );
        let (bx, by) = back_button(w, h);
        let hover = ui::hovered(cursor, bx, by, 200.0, 20.0);
        ui::action_button(
            batch,
            atlas,
            horizon_client::widgets::Action::Back,
            bx,
            by,
            200.0,
            20.0,
            &Text::translate("gui.back", &[]),
            true,
            hover,
        );
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        if wh {
            ui::tooltip(
                batch,
                atlas,
                &[Text::translate("menu.custom_screen_info.tooltip", &[])],
                cursor,
            );
        }
    }
    /// A click on `Screen::ServerLinks`: a link, the warning button or Back.
    pub(super) fn server_links_click(&mut self) -> Result<()> {
        let cursor = self.cursor.input();
        let (w, h) = self.gui_size();
        let links = self.server_links().to_vec();
        let top = list_top(h, links.len()) - self.links_ui.scroll.trunc();
        let inside = cursor.1 >= HEADER && cursor.1 < h - FOOTER;
        if inside
            && let Some(i) = link_buttons(w, top, links.len())
                .iter()
                .position(|(x, y)| ui::hovered(cursor, *x, *y, LINK_WIDTH, 20.0))
        {
            self.audio.play_button_click();
            self.click_link(&links[i].link);
            return Ok(());
        }
        let title = Text::translate("menu.server_links.title", &[]);
        let tw = self.gui.atlas.font.width_text(&title);
        let (wx, wy) = warning_button(w, h, tw);
        if ui::hovered(cursor, wx, wy, WARNING_BUTTON, WARNING_BUTTON) {
            self.audio.play_button_click();
            self.set_screen(Screen::DialogWarning);
            return Ok(());
        }
        let (bx, by) = back_button(w, h);
        if ui::hovered(cursor, bx, by, 200.0, 20.0) {
            self.audio.play_button_click();
            self.set_screen(Screen::Paused);
        }
        Ok(())
    }
    /// `Screen.clickUrlAction`: "Web Links" off ignores the click; "Prompt on
    /// Links" asks with ConfirmLinkScreen, else the browser opens directly.
    fn click_link(&mut self, url: &str) {
        if !self.settings.chat_links {
            return;
        }
        if self.settings.chat_links_prompt {
            self.links_ui.confirm = Some(url.to_owned());
            self.links_ui.trusted = false;
            self.links_ui.back = None;
            self.set_screen(Screen::ConfirmLink);
        } else {
            open_uri(url);
        }
    }
    /// `ConfirmLinkScreen.confirmLinkNow(parent, uri, true)`: ask about a link
    /// Mojang's own button names, whatever the "Web Links" options say.
    pub(super) fn confirm_trusted_link(&mut self, url: &str, parent: Screen) {
        self.links_ui.confirm = Some(url.to_owned());
        self.links_ui.trusted = true;
        self.links_ui.back = Some(parent);
        self.set_screen(Screen::ConfirmLink);
    }
    /// `ConfirmLinkScreen.confirmLinkNow(parent, uri, false)`: ask about a link that is not
    /// Mojang's, with the warning, whatever the "Web Links" options say.
    pub(super) fn confirm_untrusted_link(&mut self, url: &str, parent: Screen) {
        self.links_ui.confirm = Some(url.to_owned());
        self.links_ui.trusted = false;
        self.links_ui.back = Some(parent);
        self.set_screen(Screen::ConfirmLink);
    }
    /// The screen `ConfirmLinkScreen`'s callback returns to (`setScreen(parent)`).
    pub(super) fn confirm_link_back(&self) -> Screen {
        self.links_ui.back.unwrap_or(Screen::ServerLinks)
    }
    /// `ScrollableLayout`'s mouse wheel over the links.
    pub(super) fn server_links_scroll(&mut self, delta: f32) {
        let (_, h) = self.gui_size();
        self.links_ui.scroll = (self.links_ui.scroll - delta * 10.0)
            .clamp(0.0, scroll_limit(h, self.server_links().len()));
    }
    /// `ConfirmLinkScreen` (untrusted): "Are you sure you want to open the
    /// following website?", the link, the red warning, and Yes / Copy Link to
    /// Clipboard / No.
    pub(super) fn draw_confirm_link(&mut self, batch: &mut HudBatch) {
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        // In a world, the translucent in-world texture; over the title, the
        // menu background the options screen behind this one draws.
        ui::menu_background(batch, atlas, 0.0, 0.0, w, h, self.player.is_some());
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let url = self.links_ui.confirm.clone().unwrap_or_default();
        let trusted = self.links_ui.trusted;
        horizon_client::widgets::begin_screen(|| {
            let title = if trusted {
                "chat.link.confirmTrusted"
            } else {
                "chat.link.confirm"
            };
            let mut info = super::screen_info::confirm(
                "server_links/confirm_link",
                &super::screen_info::tr(title, &[]),
                &url,
            );
            // `ConfirmLinkScreen.getNarrationMessage` adds the warning it shows.
            if !trusted {
                info.title = horizon_client::widgets::join_for_narration(&[
                    &info.title,
                    &super::screen_info::tr("chat.link.warning", &[]),
                ]);
            }
            info
        });
        let layout = confirm_link_layout(atlas, (w, h), &url, trusted);
        for (line, x, y) in &layout.lines {
            batch.text_styled(atlas, line, *x, *y, u32::MAX, true);
        }
        let labels = confirm_link_labels(self.links_ui.trusted);
        // Its third button answers no, as Escape does.
        if let Some(&(x, y)) = layout.buttons.get(2) {
            horizon_client::widgets::declare_action(
                horizon_client::widgets::Action::Cancel,
                [x, y, 100.0, 20.0],
                true,
            );
        }
        for ((x, y), key) in layout.buttons.iter().zip(labels) {
            let hover = ui::hovered(self.cursor.pixel(), *x, *y, 100.0, 20.0);
            ui::button(
                batch,
                atlas,
                *x,
                *y,
                100.0,
                20.0,
                &Text::translate(key, &[]),
                true,
                hover,
            );
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
    }
    /// ConfirmLinkScreen's answer: yes opens the browser, the middle button
    /// copies the link, no closes; all return to Server Links.
    pub(super) fn confirm_link_click(&mut self) {
        let (w, h) = self.gui_size();
        let url = self.links_ui.confirm.clone().unwrap_or_default();
        let layout = confirm_link_layout(&self.gui.atlas, (w, h), &url, self.links_ui.trusted);
        for (i, (x, y)) in layout.buttons.iter().enumerate() {
            if !ui::hovered(self.cursor.input(), *x, *y, 100.0, 20.0) {
                continue;
            }
            self.audio.play_button_click();
            match i {
                0 => open_uri(&url),
                1 => {
                    self.clipboard.set(&url);
                }
                _ => {}
            }
            self.close_confirm_link();
            return;
        }
    }
    /// `ConfirmLinkScreen`'s callback: `setScreen(parent)`, and a parent of none
    /// (the demo intro's store link) grabs the mouse again as `setScreen(null)` does.
    pub(super) fn close_confirm_link(&mut self) {
        let back = self.confirm_link_back();
        self.set_screen(back);
        if back == Screen::Playing {
            self.capture(true);
        }
    }
    /// `DialogScreen.WarningScreen`: the custom-screens note, a disconnect
    /// button ("Custom screen rejected" is the shown reason) and Back.
    pub(super) fn draw_dialog_warning(&mut self, batch: &mut HudBatch) {
        horizon_client::widgets::begin_screen(|| {
            super::screen_info::confirm(
                "dialog_warning",
                &super::screen_info::tr("menu.custom_screen_info.title", &[]),
                &super::screen_info::tr("menu.custom_screen_info.contents", &[]),
            )
        });
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        ui::menu_background(batch, atlas, 0.0, 0.0, w, h, true);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let layout = dialog_warning_layout(atlas, (w, h));
        for (line, x, y) in &layout.lines {
            batch.text_styled(atlas, line, *x, *y, u32::MAX, true);
        }
        let quit = if self.external_server() {
            "menu.disconnect"
        } else {
            "menu.returnToMenu"
        };
        for ((x, y), key) in layout.buttons.into_iter().zip([quit, "gui.back"]) {
            let hover = ui::hovered(self.cursor.pixel(), x, y, 150.0, 20.0);
            if key == "gui.back" {
                horizon_client::widgets::declare_action(
                    horizon_client::widgets::Action::Back,
                    [x, y, 150.0, 20.0],
                    true,
                );
            }
            ui::button(
                batch,
                atlas,
                x,
                y,
                150.0,
                20.0,
                &Text::translate(key, &[]),
                true,
                hover,
            );
        }
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
    }
    /// WarningScreen's answer: disconnect, or back to Server Links.
    pub(super) fn dialog_warning_click(&mut self) -> Result<()> {
        let (w, h) = self.gui_size();
        let layout = dialog_warning_layout(&self.gui.atlas, (w, h));
        for (i, (x, y)) in layout.buttons.iter().enumerate() {
            if !ui::hovered(self.cursor.input(), *x, *y, 150.0, 20.0) {
                continue;
            }
            self.audio.play_button_click();
            if i == 0 {
                // DialogConnectionAccess.disconnect: leave with the custom
                // screens' reason.
                self.leave_server(Some(Text::translate_with_fallback(
                    "menu.custom_screen_info.disconnect",
                    "Custom screen rejected",
                    &[],
                )))?;
            } else {
                self.set_screen(Screen::ServerLinks);
            }
            return Ok(());
        }
        Ok(())
    }
}

/// `ConfirmLinkScreen`'s yes, copy and no labels: Open in Browser and Cancel
/// when trusted.
fn confirm_link_labels(trusted: bool) -> [&'static str; 3] {
    if trusted {
        ["chat.link.open", "gui.copy_link_to_clipboard", "gui.cancel"]
    } else {
        ["gui.yes", "gui.copy_link_to_clipboard", "gui.no"]
    }
}
fn dialog_warning_layout(atlas: &horizon_client::hud::HudAtlas, size: (f32, f32)) -> ConfirmLayout {
    confirm_layout(
        &atlas.font,
        size,
        &Text::translate("menu.custom_screen_info.title", &[]),
        &Text::translate("menu.custom_screen_info.contents", &[]),
        &[],
        &[150.0; 2],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trusted_link_asks_with_open_in_browser_and_cancel() {
        // ConfirmLinkScreen: trusted swaps yes/no for chat.link.open / gui.cancel.
        assert_eq!(
            confirm_link_labels(true),
            ["chat.link.open", "gui.copy_link_to_clipboard", "gui.cancel"]
        );
        assert_eq!(
            confirm_link_labels(false),
            ["gui.yes", "gui.copy_link_to_clipboard", "gui.no"]
        );
    }

    #[test]
    fn untrusted_uris_are_http_or_https_with_a_scheme() {
        for ok in [
            "https://example.net/x",
            "http://example.net",
            "HTTPS://EXAMPLE.NET",
        ] {
            assert!(valid_untrusted_uri(ok), "{ok}");
        }
        for bad in [
            "example.net/no-scheme",
            "ftp://example.net",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://exa mple.net",
            "://example.net",
            "",
        ] {
            assert!(!valid_untrusted_uri(bad), "{bad}");
        }
    }

    /// `findKnownType(BUG_REPORT)`: the first link of type `report_bug`, an unknown id reading as
    /// it (ByIdMap.ZERO); a custom label or another known type is not it.
    #[test]
    fn the_bug_report_link_is_the_first_report_bug_entry() {
        let link = |kind, link: &str| ServerLink {
            kind,
            link: link.to_owned(),
        };
        let custom = ServerLinkKind::Custom(horizon_core::nbt::Tag::String("Bugs".into()));
        let links = [
            link(custom, "https://example.net/custom"),
            link(ServerLinkKind::Known(6), "https://example.net/website"),
            link(ServerLinkKind::Known(0), "https://example.net/bugs"),
            link(ServerLinkKind::Known(0), "https://example.net/later"),
        ];
        assert_eq!(bug_report_link(&links), Some("https://example.net/bugs"));
        assert_eq!(bug_report_link(&links[..2]), None);
        let unknown = [link(
            ServerLinkKind::Known(42),
            "https://example.net/unknown",
        )];
        assert_eq!(
            bug_report_link(&unknown),
            Some("https://example.net/unknown")
        );
    }
}
