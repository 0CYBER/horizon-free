//! Layout, list row rendering, tooltips, text wrapping, and screen drawing for [`Screen`].
use super::*;

impl<'a> SavedServerRow<'a> {
    pub(super) fn visible(
        server: &'a ServerEntry,
        rect: [f32; 4],
        (top, bottom, width): (f32, f32, f32),
        (mx, my): (f32, f32),
    ) -> Option<Self> {
        let [x, y, w, h] = rect;
        let (x0, y0) = (x.max(0.0), y.max(top));
        let (x1, y1) = ((x + w).min(width), (y + h).min(bottom));
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        Some(Self {
            server,
            rect,
            visible_rect: [x0, y0, x1 - x0, y1 - y0],
            mouse: ((x0..x1).contains(&mx) && (y0..y1).contains(&my)).then_some([mx, my]),
        })
    }
}

/// The list's top and bottom and its rows' left edge (`getRowLeft`).
pub(super) fn list_area(w: f32, h: f32) -> (f32, f32, f32) {
    (
        HEADER,
        h - FOOTER,
        (w / 2.0).floor() - (ROW_WIDTH / 2.0).floor(),
    )
}
pub(super) fn lan_status() -> String {
    if crate::desktop::agent_session() {
        format!(
            "{} ({})",
            crate::lang::get_or("lanServer.title", "LAN World"),
            crate::lang::get_or("options.off", "OFF")
        )
    } else {
        crate::lang::get_or(
            "lanServer.scanning",
            "Scanning for games on your local network",
        )
    }
}

/// `NetworkServerEntry.getServerNarration`: "LAN World" and the MOTD.
pub(super) fn lan_narration(motd: &str) -> Text {
    Text::empty()
        .append(Text::translate("lanServer.title", &[]))
        .append(Text::literal(" "))
        .append(Text::literal(motd))
}
pub(super) fn rows(servers: usize, lan: usize) -> impl Iterator<Item = Row> {
    (0..servers)
        .map(Row::Server)
        .chain(std::iter::once(Row::LanHeader))
        .chain((0..lan).map(Row::Lan))
}
/// `contentHeight`: the rows and 4 pixels of padding.
pub(super) fn content_height(servers: usize, lan: usize) -> f32 {
    (servers + 1 + lan) as f32 * ROW_HEIGHT + 4.0
}
/// The row under `(x, y)` (`getEntryAtPosition`), scrolled by `scroll`.
pub(super) fn row_at(
    servers: usize,
    lan: usize,
    (x, y): (f32, f32),
    size: (f32, f32),
    scroll: f32,
) -> Option<Row> {
    let (top, bottom, left) = list_area(size.0, size.1);
    if y < top || y >= bottom || x < left || x >= left + ROW_WIDTH {
        return None;
    }
    let index = ((y - top - 2.0 + scroll.trunc()) / ROW_HEIGHT).floor();
    if index < 0.0 {
        return None;
    }
    rows(servers, lan).nth(index as usize)
}
/// SelectableEntry's hover areas over the 32-pixel icon, relative to it.
pub(super) fn over_right_half(x: f32, y: f32) -> bool {
    (16.0..32.0).contains(&x) && (0.0..32.0).contains(&y)
}
pub(super) fn over_top_left(x: f32, y: f32) -> bool {
    (0.0..16.0).contains(&x) && (0.0..16.0).contains(&y)
}
pub(super) fn over_bottom_left(x: f32, y: f32) -> bool {
    (0.0..16.0).contains(&x) && (16.0..32.0).contains(&y)
}
/// The server's favicon in icon slot `slot`, else `misc/unknown_server`.
pub(super) fn draw_server_icon(
    atlas: &HudAtlas,
    batch: &mut HudBatch,
    pixels: Option<&[u8]>,
    slot: usize,
    x: f32,
    y: f32,
) {
    let sprite = format!("horizon/world-icon{}", slot % crate::hud::WORLD_ICON_SLOTS);
    if let Some(pixels) = pixels
        && let Some(rect) = atlas.sprites.get(&sprite)
    {
        batch.patches.push(crate::font::Patch {
            x: (rect.u0 * atlas.width as f32).round() as u32,
            y: (rect.v0 * atlas.height as f32).round() as u32,
            width: 64,
            height: 64,
            rgba: pixels.to_vec(),
        });
        batch.sprite_scaled(atlas, &sprite, x, y, 32.0, 32.0, u32::MAX);
    } else {
        batch.sprite_scaled(atlas, "misc/unknown_server", x, y, 32.0, 32.0, u32::MAX);
    }
}
/// `LoadingDotsText.get`.
pub(super) fn loading_dots(millis: u128) -> &'static str {
    ["O o o", "o O o", "o o O", "o O o"][(millis / 300 % 4) as usize]
}

pub(super) fn ping_tooltip(
    servers: &[ServerEntry],
    pings: &HashMap<String, Ping>,
    size: (f32, f32),
    scroll: f32,
    cursor: (f32, f32),
) -> Option<Text> {
    let Row::Server(i) = row_at(servers.len(), 0, cursor, size, scroll)? else {
        return None;
    };
    let (top, _, left) = list_area(size.0, size.1);
    let x = left + 2.0 + ROW_WIDTH - 4.0 - 15.0;
    let y = top + 4.0 - scroll.trunc() + i as f32 * ROW_HEIGHT;
    if cursor.0 < x || cursor.0 >= x + 10.0 || cursor.1 < y || cursor.1 >= y + 8.0 {
        return None;
    }
    Some(match pings.get(&servers[i].ip) {
        Some(Ping::Ok { ms, .. }) => format_translation(
            &crate::lang::get_or("multiplayer.status.ping", "%s ms"),
            &[Text::literal(ms.to_string())],
        ),
        Some(Ping::Incompatible { .. }) => Text::literal(crate::lang::get_or(
            "multiplayer.status.incompatible",
            "Incompatible version!",
        )),
        Some(Ping::Failed(_) | Ping::Unresolved) => Text::literal(crate::lang::get_or(
            "multiplayer.status.no_connection",
            "(no connection)",
        )),
        _ => Text::literal(crate::lang::get_or(
            "multiplayer.status.pinging",
            "Pinging...",
        )),
    })
}
/// OnlineServerEntry's player list, over the player count drawn left of
/// the status icon; `width` measures that count.
pub(super) fn player_list_tooltip(
    servers: &[ServerEntry],
    pings: &HashMap<String, Ping>,
    size: (f32, f32),
    scroll: f32,
    cursor: (f32, f32),
    width: impl Fn(&Text) -> f32,
) -> Option<Vec<Text>> {
    let Row::Server(i) = row_at(servers.len(), 0, cursor, size, scroll)? else {
        return None;
    };
    let (status, player_list) = match pings.get(&servers[i].ip)? {
        Ping::Ok {
            players,
            player_list,
            ..
        } => (Ping::player_count(*players), player_list),
        Ping::Incompatible {
            player_list,
            version,
            ..
        } => (version.clone().with_color(crate::text::RED), player_list),
        _ => return None,
    };
    let (top, _, left) = list_area(size.0, size.1);
    let icon_x = left + 2.0 + ROW_WIDTH - 4.0 - 15.0;
    let y = top + 4.0 - scroll.trunc() + i as f32 * ROW_HEIGHT;
    let w = width(&status).ceil();
    let x = icon_x - w - 5.0;
    if cursor.0 < x || cursor.0 >= x + w || cursor.1 < y || cursor.1 >= y + 8.0 {
        return None;
    }
    (!player_list.is_empty()).then(|| player_list.clone())
}

/// `DisconnectedScreen.init`: a vertical layout centred on the screen. The
/// title and message cells pad 10 on each side, the buttons 2; the message
/// is `lines` rows of 9, so the buttons always sit below it.
/// `DisconnectedScreen.init`'s buttons above Back: Report to Server when the server sent a
/// `bug_report` link, Open Report Directory when a report was written; id, key and fallback.
pub(super) fn disconnected_extra_buttons(
    report: &Option<PathBuf>,
    bug_report: &Option<String>,
) -> Vec<(u8, &'static str, &'static str)> {
    let mut extra = Vec::new();
    if bug_report.is_some() {
        extra.push((REPORT_TO_SERVER, "gui.report_to_server", "Report to Server"));
    }
    if report.is_some() {
        extra.push((
            OPEN_REPORT_DIR,
            "gui.open_report_dir",
            "Open Report Directory",
        ));
    }
    extra
}

/// `extra`: how many buttons sit above Back ([`disconnected_extra_buttons`]).
pub(super) fn disconnected_layout(
    h: f32,
    lines: usize,
    retry: bool,
    extra: usize,
) -> DisconnectedLayout {
    let message_h = lines as f32 * 9.0 + 20.0;
    let retry_h = if retry { 13.0 } else { 0.0 };
    let buttons = 24.0 * (1 + usize::from(retry) + extra) as f32;
    let top = half(h - (29.0 + message_h + retry_h + buttons));
    DisconnectedLayout {
        title: top + 10.0,
        message: top + 39.0,
        retry: top + 29.0 + message_h + 2.0,
        buttons: top + 29.0 + message_h + retry_h + 2.0,
    }
}

/// `Component.getString` of a disconnect reason, in the language active now.
///
/// A `Text` caches the spans of the language it was built under, so resolving it once — when the
/// server turned the player away — and drawing those spans later would keep reading in that
/// language. The screen keeps the component itself (`Screen::Disconnected::reason`), so it is
/// decoded again here, at the moment it draws and narrates, as `DisconnectedScreen` renders its
/// own component every frame.
pub fn reason_plain(reason: &Text) -> String {
    reason_text(reason).plain()
}

/// [`reason_plain`] with the component's styles.
pub(super) fn reason_text(reason: &Text) -> Text {
    match reason.source_component() {
        // The resolver `Text::from(Value)` uses: a selector reads as its own text.
        Some(source) => crate::component::to_text(source, &mut |s| Text::literal(s)),
        // Span-only text keeps no component to resolve again: nothing in it to translate.
        None => reason.clone(),
    }
}

/// Greedy word wrap to a pixel width.
pub fn wrap(text: &str, width: f32, atlas: &HudAtlas) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let candidate = if line.is_empty() {
                word.to_owned()
            } else {
                format!("{line} {word}")
            };
            if HudBatch::text_width(atlas, &candidate) > width && !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                line = word.to_owned();
            } else {
                line = candidate;
            }
        }
        // `Font.wordWrap` also breaks a word that does not fit by itself: Chinese has no
        // spaces, so its text only wraps between characters.
        if HudBatch::text_width(atlas, &line) > width {
            let mut rest = std::mem::take(&mut line);
            while !rest.is_empty() {
                let mut cut = 0;
                let mut chunk = String::new();
                for (at, ch) in rest.char_indices() {
                    chunk.push(ch);
                    if HudBatch::text_width(atlas, &chunk) > width && at > 0 {
                        chunk.pop();
                        break;
                    }
                    cut = at + ch.len_utf8();
                }
                if cut == 0 {
                    // One character wider than the line: it goes out alone.
                    cut = rest.chars().next().map_or(rest.len(), char::len_utf8);
                }
                lines.push(rest[..cut].to_owned());
                rest = rest[cut..].to_owned();
            }
        } else {
            lines.push(line);
        }
    }
    lines
}

impl Screen {
    /// Draw after the list and footer so the tooltip is neither clipped nor covered.
    pub fn draw_tooltip(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        cursor: (f32, f32),
        mut decorations: Vec<Text>,
    ) {
        let Self::List {
            servers,
            pings,
            lan,
            scroll,
            ..
        } = self
        else {
            return;
        };
        let size = (batch.width.ceil(), batch.height.ceil());
        let (top, bottom, _) = list_area(size.0, size.1);
        let mut scroll = *scroll;
        scroll.clamp(
            top,
            bottom,
            content_height(servers.len(), lan.games().len()),
        );
        let pings = pings.lock().unwrap();
        let mut lines = match ping_tooltip(servers, &pings, size, scroll.amount, cursor) {
            Some(text) => vec![text],
            None => player_list_tooltip(servers, &pings, size, scroll.amount, cursor, |t| {
                atlas.font.width_text(t)
            })
            .unwrap_or_default(),
        };
        if lines.is_empty() {
            lines = decorations;
        } else {
            lines.append(&mut decorations);
        }
        crate::ui::tooltip(batch, atlas, &lines, cursor);
    }

    /// An EditBox and its label: the label at `label_y` (one pixel in, in
    /// 0xA0A0A0), the 200x20 box at `box_y`. The box is the same `EditBox`
    /// the world screens edit (`Caret`): cursor, selection and scrolling.
    pub(super) fn field(
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        caret: &mut crate::ui::Caret,
        focused_at: Instant,
        cursor: (f32, f32),
        label: &str,
        value: &str,
        id: crate::clipboard::FieldId,
        max: usize,
        (label_y, box_y): (f32, f32),
        focused: bool,
    ) {
        let x = (batch.width.ceil() / 2.0).floor() - 100.0;
        batch.text(
            atlas,
            label,
            x + 1.0,
            label_y,
            rgba(160, 160, 160, 255),
            true,
        );
        let hovered = crate::ui::hovered(cursor, x, box_y, 200.0, 20.0);
        caret.draw_hovered(
            batch,
            atlas,
            (id, value, max),
            [x, box_y, 200.0, 20.0],
            focused,
            focused_at,
            hovered,
        );
        // The box's message is its label.
        crate::widgets::name_last_edit_box(|| label.to_owned());
    }

    pub(super) fn draw_body(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        caret: &mut crate::ui::Caret,
        focused_at: Instant,
        cursor: (f32, f32),
        hide_address: bool,
        phases: &mut dyn FnMut(crate::screen_draw::RenderPhase, &mut HudBatch),
        decorate_server_row: Option<&mut DecorateServerRow<'_>>,
    ) -> Vec<Text> {
        let mut row_tooltip = Vec::new();
        let (w, h) = (batch.width, batch.height);
        let max = self.max_length();
        crate::widgets::begin_screen(|| self.narration());
        crate::ui::menu_background(batch, atlas, 0.0, 0.0, w, h, false);
        phases(crate::screen_draw::RenderPhase::Background, batch);
        // GuiGraphicsExtractor.centeredText at width / 2: x - width(text) / 2.
        let centered = |batch: &mut HudBatch, text: &str, y: f32, color: u32| {
            let tw = HudBatch::text_width(atlas, text);
            batch.text(atlas, text, centered_x(w, tw), y, color, true);
        };
        match self {
            Self::List {
                servers,
                selected,
                save_error,
                pings,
                icons,
                lan,
                scroll,
                ..
            } => {
                let (w, h) = (w.ceil(), h.ceil());
                let title = crate::lang::get_or("multiplayer.title", "Play Multiplayer");
                // The header's StringWidget, centred in its 33 pixels.
                let tw = HudBatch::text_width(atlas, &title);
                let tx = ((w - tw.ceil()) / 2.0).floor();
                batch.text(
                    atlas,
                    &title,
                    tx,
                    ((HEADER - 9.0) / 2.0).floor(),
                    u32::MAX,
                    true,
                );
                if *save_error {
                    // In the header, under the title: the list starts right below it.
                    centered(batch, &save_failure_message(), 22.0, rgba(255, 85, 85, 255));
                }
                let games = lan.games();
                let (top, bottom, left) = list_area(w, h);
                let content = content_height(servers.len(), games.len());
                let mut scroll = *scroll;
                scroll.clamp(top, bottom, content);
                // AbstractSelectionList.extractWidgetRenderState: background,
                // the rows clipped to the list, separators, scrollbar.
                crate::ui::list_background(batch, atlas, top, bottom, false);
                let first = batch.vertices.len();
                let pings = pings.lock().unwrap();
                let icons = icons.lock().unwrap();
                // The row under the pointer (`isHovered`).
                let hovered = row_at(servers.len(), games.len(), cursor, (w, h), scroll.amount);
                // ServerSelectionList: the saved servers, the LAN header, the
                // LAN games; the row under the mouse, else the selected one.
                crate::widgets::narratable(|| {
                    use crate::widgets::{ListKind, Narratable, Row as Narrated};
                    let all: Vec<Row> = rows(servers.len(), games.len()).collect();
                    let narrate = |i: usize| {
                        let text = match all[i] {
                            Row::Server(k) => {
                                Self::server_narration(&servers[k], pings.get(&servers[k].ip))
                            }
                            Row::LanHeader => lan_status(),
                            Row::Lan(k) => crate::screen_narrator::translate(
                                "narrator.select",
                                &[&lan_narration(&games[k].motd).plain()],
                            ),
                        };
                        Narrated::new(i, text)
                    };
                    let selected = selected.and_then(|s| {
                        let row = if s < servers.len() {
                            Row::Server(s)
                        } else {
                            Row::Lan(s - servers.len())
                        };
                        all.iter().position(|r| *r == row)
                    });
                    Narratable::list(
                        ListKind::Object,
                        all.len(),
                        hovered
                            .and_then(|h| all.iter().position(|r| *r == h))
                            .map(narrate),
                        selected.map(narrate),
                        [0.0, top, w, bottom - top],
                    )
                    .key(crate::widgets::key_of(&"multiplayer/servers"))
                });
                let millis = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis());
                let gray = rgba(128, 128, 128, 255);
                let start = top + 2.0 - scroll.amount.trunc();
                let drawn_rows = || {
                    rows(servers.len(), games.len())
                        .enumerate()
                        .map(move |(i, row)| {
                            let y = start + i as f32 * ROW_HEIGHT;
                            (i, row, [left, y, ROW_WIDTH, ROW_HEIGHT])
                        })
                        .skip_while(move |&(_, _, [_, y, _, h])| y + h < top)
                        .take_while(move |&(_, _, [_, y, _, _])| y <= bottom)
                };
                for (i, row, rect) in drawn_rows() {
                    let y = rect[1];
                    let index = match row {
                        Row::Server(k) => Some(k),
                        Row::Lan(k) => Some(servers.len() + k),
                        Row::LanHeader => None,
                    };
                    if index.is_some()
                        && y + ROW_HEIGHT / 2.0 > top
                        && y + ROW_HEIGHT / 2.0 < bottom
                    {
                        // The control socket's widget tree names the row.
                        let name = match row {
                            Row::Server(k) => servers[k].name.as_str(),
                            Row::Lan(k) => games[k].motd.as_str(),
                            Row::LanHeader => "",
                        };
                        crate::widgets::record_as(name, rect, true, crate::widgets::Kind::Row);
                        crate::widgets::target_as(rect, crate::widgets::Kind::Row);
                    }
                    // extractSelection: a white outline round black (the list
                    // has focus once a row is clicked).
                    if index.is_some() && *selected == index {
                        batch.fill(atlas, left, y, ROW_WIDTH, ROW_HEIGHT, u32::MAX);
                        batch.fill(
                            atlas,
                            left + 1.0,
                            y + 1.0,
                            ROW_WIDTH - 2.0,
                            ROW_HEIGHT - 2.0,
                            rgba(0, 0, 0, 255),
                        );
                    }
                    // Entry content: 2 pixels in from the row.
                    let (cx, cy) = (left + 2.0, y + 2.0);
                    match row {
                        Row::Server(k) => {
                            let server = &servers[k];
                            let icon = icons.get(&server.ip);
                            draw_server_icon(atlas, batch, icon.map(|p| p.as_slice()), i, cx, cy);
                            batch.text(atlas, &server.name, cx + 35.0, cy + 1.0, u32::MAX, true);
                            // OnlineServerEntry: up to two lines of MOTD, the
                            // player count left of the status icon, all with
                            // GuiGraphicsExtractor.text's shadow.
                            let (motd, status, sprite) = match pings.get(&server.ip) {
                                Some(Ping::Ok {
                                    motd, players, ms, ..
                                }) => (
                                    motd.resolve_legacy(),
                                    Ping::player_count(*players),
                                    format!(
                                        "gui/sprites/server_list/ping_{}",
                                        match ms {
                                            0..150 => 5,
                                            150..300 => 4,
                                            300..600 => 3,
                                            600..1000 => 2,
                                            _ => 1,
                                        }
                                    ),
                                ),
                                Some(Ping::Incompatible { motd, version, .. }) => (
                                    motd.resolve_legacy(),
                                    version.clone().with_color(crate::text::RED),
                                    "gui/sprites/server_list/incompatible".to_owned(),
                                ),
                                Some(Ping::Failed(_) | Ping::Unresolved) => (
                                    Text::translate("multiplayer.status.cannot_connect", &[])
                                        .with_color(0xFF0000),
                                    Text::empty(),
                                    "gui/sprites/server_list/unreachable".to_owned(),
                                ),
                                _ => {
                                    // The pinging bars bounce, offset by the row.
                                    let frame = (millis / 100 + i as u128 * 2) & 7;
                                    let frame = if frame > 4 { 8 - frame } else { frame };
                                    (
                                        Text::translate("multiplayer.status.pinging", &[]),
                                        Text::empty(),
                                        format!("gui/sprites/server_list/pinging_{}", frame + 1),
                                    )
                                }
                            };
                            for (n, line) in atlas
                                .font
                                .split(&motd, ROW_WIDTH - 4.0 - 32.0 - 2.0)
                                .iter()
                                .take(2)
                                .enumerate()
                            {
                                batch.text_styled(
                                    atlas,
                                    line,
                                    cx + 35.0,
                                    cy + 12.0 + 9.0 * n as f32,
                                    gray,
                                    true,
                                );
                            }
                            let icon_x = cx + ROW_WIDTH - 4.0 - 15.0;
                            batch.sprite_scaled(atlas, &sprite, icon_x, cy, 10.0, 8.0, u32::MAX);
                            let sw = atlas.font.width_text(&status).ceil();
                            batch.text_styled(
                                atlas,
                                &status,
                                icon_x - sw - 5.0,
                                cy + 1.0,
                                gray,
                                true,
                            );
                            // Hovering the row: the join arrow over the icon
                            // and the move arrows, each highlighted under
                            // the pointer.
                            if hovered == Some(row) {
                                let (rx, ry) = (cursor.0 - cx, cursor.1 - cy);
                                batch.fill(atlas, cx, cy, 32.0, 32.0, 0xA0909090);
                                for (sprite, shown, over) in [
                                    ("join", true, over_right_half(rx, ry)),
                                    ("move_up", k > 0, over_top_left(rx, ry)),
                                    ("move_down", k + 1 < servers.len(), over_bottom_left(rx, ry)),
                                ] {
                                    if shown {
                                        let lit = if over { "_highlighted" } else { "" };
                                        batch.sprite_scaled(
                                            atlas,
                                            &format!("gui/sprites/server_list/{sprite}{lit}"),
                                            cx,
                                            cy,
                                            32.0,
                                            32.0,
                                            u32::MAX,
                                        );
                                    }
                                }
                            }
                        }
                        Row::LanHeader => {
                            // LANHeader's LoadingDotsWidget: the label, then
                            // the dots on its last line, both centred.
                            let label = lan_status();
                            let middle = cx + ((ROW_WIDTH - 4.0) / 2.0).floor();
                            let lw = HudBatch::text_width(atlas, &label).ceil();
                            let lx = middle - (lw / 2.0).floor();
                            let centre = lx + (lw / 2.0).floor();
                            batch.text(atlas, &label, lx, cy + 2.0, u32::MAX, false);
                            let dots = if crate::desktop::agent_session() {
                                ""
                            } else {
                                loading_dots(millis)
                            };
                            let dw = HudBatch::text_width(atlas, dots).ceil();
                            batch.text(
                                atlas,
                                dots,
                                centre - (dw / 2.0).floor(),
                                cy + 28.0 - 9.0 - 2.0,
                                gray,
                                false,
                            );
                        }
                        Row::Lan(k) => {
                            let game = &games[k];
                            let header = crate::lang::get_or("lanServer.title", "LAN World");
                            batch.text(atlas, &header, cx + 35.0, cy + 1.0, u32::MAX, false);
                            batch.text(atlas, &game.motd, cx + 35.0, cy + 12.0, gray, false);
                            // NetworkServerEntry.extractContent: `hideServerAddress`
                            // draws HIDDEN_ADDRESS_TEXT in the address's place.
                            let address = if hide_address {
                                crate::lang::get_or("selectServer.hiddenAddress", "(Hidden)")
                            } else {
                                game.shown_address()
                            };
                            batch.text(atlas, &address, cx + 35.0, cy + 23.0, gray, false);
                        }
                    }
                }
                batch.clip_since(first, 0.0, top, w, bottom);
                drop(icons);
                drop(pings);
                // Use the very same placements as the list above, but leave
                // its ping locks and batch clip behind before invoking mods.
                if let Some(decorate) = decorate_server_row {
                    for (_, row, rect) in drawn_rows() {
                        let Row::Server(k) = row else { break };
                        if let Some(row) =
                            SavedServerRow::visible(&servers[k], rect, (top, bottom, w), cursor)
                        {
                            let hovered = row.mouse.is_some();
                            let tooltip = decorate(row, batch);
                            if hovered {
                                row_tooltip = tooltip;
                            }
                        }
                    }
                }
                crate::ui::separators(batch, atlas, top, bottom, false);
                crate::ui::scrollbar(
                    batch,
                    atlas,
                    left + ROW_WIDTH + 8.0,
                    top,
                    bottom,
                    content,
                    scroll.amount,
                );
            }
            Self::Edit {
                index,
                name,
                address,
                focus,
                save_error,
                ..
            } => {
                centered(
                    batch,
                    &if index.is_some() {
                        crate::lang::get_or("manageServer.edit.title", "Edit Server Info")
                    } else {
                        crate::lang::get_or("manageServer.add.title", "Add Server")
                    },
                    17.0,
                    u32::MAX,
                );
                if *save_error {
                    centered(batch, &save_failure_message(), 34.0, rgba(255, 85, 85, 255));
                }
                // ManageServerScreen: labels at 53 and 94, boxes at 66 and 106.
                Self::field(
                    atlas,
                    batch,
                    caret,
                    focused_at,
                    cursor,
                    &crate::lang::get_or("manageServer.enterName", "Server Name"),
                    name,
                    SERVER_NAME,
                    max,
                    (53.0, 66.0),
                    *focus == 0,
                );
                Self::field(
                    atlas,
                    batch,
                    caret,
                    focused_at,
                    cursor,
                    &crate::lang::get_or("manageServer.enterIp", "Server Address"),
                    address,
                    SERVER_ADDRESS,
                    max,
                    (94.0, 106.0),
                    *focus == 1,
                );
            }
            Self::Direct { address } => {
                // DirectJoinServerScreen: the title at 20, the label at 100
                // and the box at 116.
                centered(
                    batch,
                    &crate::lang::get_or("selectServer.direct", "Direct Connection"),
                    20.0,
                    u32::MAX,
                );
                Self::field(
                    atlas,
                    batch,
                    caret,
                    focused_at,
                    cursor,
                    &crate::lang::get_or("manageServer.enterIp", "Server Address"),
                    address,
                    SERVER_DIRECT,
                    max,
                    (100.0, 116.0),
                    true,
                );
            }
            Self::ConfirmDelete { name, lines, .. } => {
                // ConfirmScreen: the title, then the message wrapped to
                // width - 50, centred as a block.
                let warning = format_translation(
                    &crate::lang::get_or(
                        "selectServer.deleteWarning",
                        "'%s' will be lost forever! (A long time!)",
                    ),
                    &[Text::literal(name.clone())],
                );
                let message = atlas.font.split(&warning, (w.ceil() - 50.0).max(1.0));
                lines.set(message.len());
                let top = confirm_top(h, message.len());
                centered(
                    batch,
                    &crate::lang::get_or(
                        "selectServer.deleteQuestion",
                        "Are you sure you want to remove this server?",
                    ),
                    top,
                    u32::MAX,
                );
                for (i, line) in message.iter().enumerate() {
                    centered(batch, &line.plain(), top + 17.0 + i as f32 * 9.0, u32::MAX);
                }
            }
            Self::Page(form) => form.draw(atlas, batch, caret, focused_at, cursor),
            Self::Friend {
                code, relay, focus, ..
            } => {
                centered(
                    batch,
                    &crate::lang::get_or("horizon.multiplayer.join_friend", "Join a Friend"),
                    20.0,
                    u32::MAX,
                );
                Self::field(
                    atlas,
                    batch,
                    caret,
                    focused_at,
                    cursor,
                    &crate::lang::get_or("horizon.multiplayer.invite_code", "Invite Code"),
                    code,
                    FRIEND_CODE,
                    max,
                    (53.0, 64.0),
                    *focus == 0,
                );
                Self::field(
                    atlas,
                    batch,
                    caret,
                    focused_at,
                    cursor,
                    &crate::lang::get_or("horizon.multiplayer.relay", "Relay (optional)"),
                    relay,
                    FRIEND_RELAY,
                    max,
                    (94.0, 105.0),
                    *focus == 1,
                );
            }
            Self::Disconnected {
                title,
                reason,
                retry,
                lines,
                report,
                bug_report,
                ..
            } => {
                // DisconnectedScreen: the reason wraps to width - 50, rendered in the language
                // the player has now, not the one it was resolved in.
                let wrapped = atlas
                    .font
                    .split_formatted(&reason_text(reason), (w.ceil() - 50.0).max(1.0));
                lines.set(wrapped.len());
                let l = disconnected_layout(
                    h,
                    wrapped.len(),
                    retry.is_some(),
                    disconnected_extra_buttons(report, bug_report).len(),
                );
                // StringWidget and MultiLineTextWidget: white unless the component
                // says otherwise.
                centered(batch, &title.text(), l.title, u32::MAX);
                for (i, line) in wrapped.iter().enumerate() {
                    let x = centered_x(w, atlas.font.width_text(line));
                    let y = l.message + i as f32 * 9.0;
                    batch.text_styled(atlas, line, x, y, u32::MAX, true);
                }
                if let Some(r) = retry {
                    let now = std::time::Instant::now();
                    let text = crate::lang::tr(
                        horizon_hooks::Reconnect::TEXT_KEY,
                        &[&r.seconds_left(now), &r.attempt, &r.attempts],
                    );
                    centered(batch, &text, l.retry, rgba(170, 170, 170, 255));
                }
            }
            Self::ConfirmLink { url, buttons, .. } => {
                let layout = crate::confirm_screen::confirm_link_layout(atlas, (w, h), url, false);
                for (line, x, y) in &layout.lines {
                    batch.text_styled(atlas, line, *x, *y, u32::MAX, true);
                }
                if let [yes, copy, no] = layout.buttons[..] {
                    buttons.set([yes, copy, no]);
                }
            }
        }
        row_tooltip
    }
}
