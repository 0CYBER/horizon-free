//! Play with Friends: Horizon's own sharing of the open world behind an
//! invite code (`game/network/friends.rs`). The pause menu's Friends button, the icon
//! vanilla's PauseScreen already has, opens it. It is drawn the way a mod adds
//! a screen to vanilla: the menu background, a centred title and text, the code
//! in a text field's frame, the players' heads as the tab list draws them,
//! vanilla's buttons and Done in the footer.
use horizon_client::{
    hud::{HudAtlas, HudBatch, rgba},
    hud_layout,
    multiplayer::wrap,
    tab_list,
    text::Text,
    ui,
};

/// The English title: the fallback of [`title`], and what the screen's widgets are named by.
pub const TITLE: &str = "Play with Friends";
/// A string of this screen: the language table's, or the English text.
fn tr(key: &str, english: &str) -> String {
    horizon_client::lang::get_or(key, english)
}
/// The title in the current language.
pub fn title() -> String {
    tr("horizon.friends.title", TITLE)
}
/// What the screen shows (game/network/friends.rs fills it).
#[derive(Clone, Debug, Default)]
pub struct FriendsView {
    /// A singleplayer world (not a server): sharing is offered.
    pub shown: bool,
    pub sharing: bool,
    /// None: still finding out how friends can reach the host.
    pub code: Option<String>,
    /// Under who can join: what to do when friends on the internet can't, and
    /// how the relay is doing.
    pub status: String,
    /// Friends on the internet can reach the host.
    pub reachable: bool,
    /// Where the troubleshooting is, when they can't.
    pub help: Option<String>,
    /// The players in the world besides the host.
    pub guests: Vec<String>,
    pub notice: Option<String>,
    /// The code was just copied.
    pub copied: bool,
    /// There is an address for friends with the official Minecraft: Java Edition.
    pub java: bool,
    /// It was just copied.
    pub copied_java: bool,
    /// Who each of the guests is.
    pub guest_ids: Vec<u128>,
    /// None: the world didn't say what friends may do, so it isn't shared.
    pub setup: Option<Setup>,
}
/// What friends may do, chosen before sharing: the world options screen's own settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Setup {
    /// The world's default game mode, which friends play in.
    pub mode: i32,
    /// Hardcore keeps its mode.
    pub hardcore: bool,
    /// Friends may use commands, where the world allows them.
    pub commands: bool,
    pub cheats: bool,
}
impl Setup {
    pub fn guest_commands(self) -> bool {
        self.commands && self.cheats
    }
}

/// A button's action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Share,
    Copy,
    Stop,
    /// The next game mode.
    Mode,
    Commands,
    /// A new code: the old one ends.
    Renew,
    Kick(u128),
    /// The address for friends with the official game.
    CopyJava,
    /// Open the troubleshooting page.
    Help,
    Done,
}

fn grey() -> u32 {
    rgba(160, 160, 160, 255)
}
const WHITE: u32 = u32::MAX;
/// `GameType`'s names, by id.
const MODES: [&str; 4] = ["survival", "creative", "adventure", "spectator"];
/// Who can join, and its colour: `ChatFormatting.GREEN`, `GOLD` and grey.
fn state(view: &FriendsView) -> (String, u32) {
    if view.code.is_none() {
        let finding = "Finding how friends can reach you…";
        (tr("horizon.friends.finding_route", finding), grey())
    } else if view.reachable {
        let anywhere = "Friends anywhere can join";
        let green = rgba(85, 255, 85, 255);
        (tr("horizon.friends.anywhere", anywhere), green)
    } else {
        let network = "Only friends on your network or VPN can join";
        let gold = rgba(255, 170, 0, 255);
        (tr("horizon.friends.network_only", network), gold)
    }
}
fn hint() -> String {
    tr(
        "horizon.friends.hint",
        "Friends paste the code after the title screen's Friends button, in Direct Connection, or on the launcher's Play page.",
    )
}

struct Button {
    x: f32,
    y: f32,
    w: f32,
    label: String,
    action: Action,
    active: bool,
}
impl Button {
    fn height(&self) -> f32 {
        match self.action {
            Action::Kick(_) => KICK,
            _ => 20.0,
        }
    }
    fn hovered(&self, cursor: (f32, f32)) -> bool {
        self.active && ui::hovered(cursor, self.x, self.y, self.w, self.height())
    }
}

/// A player's name, with room before it for their head (8 pixels, as in the tab list).
struct Row {
    x: f32,
    y: f32,
    name: String,
}
const ROW: f32 = 16.0;
/// A Kick button's height, centred on the row's text.
const KICK: f32 = 14.0;
/// The state line's square.
const DOT: f32 = 5.0;

#[derive(Default)]
struct Page {
    /// Centred: text, colour, y.
    lines: Vec<(String, u32, f32)>,
    /// The state line's square: x, y, colour.
    dot: Option<(f32, f32, u32)>,
    /// Around the code.
    frame: Option<[f32; 4]>,
    rows: Vec<Row>,
    /// The rows that are players; one more counts those there is no room for.
    listed: usize,
    buttons: Vec<Button>,
}

/// The centred lines (text, colour, y) and the buttons.
fn layout(
    atlas: &HudAtlas,
    size: (f32, f32),
    view: &FriendsView,
) -> (Vec<(String, u32, f32)>, Vec<Button>) {
    let page = page(atlas, size, view);
    (page.lines, page.buttons)
}
/// The page, without the advice under who can join when a small window has no room for it above
/// the footer: the buttons and the players matter more, and Troubleshooting has the advice too.
/// Then with as many of the notice's lines as fit.
fn page(atlas: &HudAtlas, size: (f32, f32), view: &FriendsView) -> Page {
    let (mut page, mut fits) = page_with(atlas, size, view, &view.status, usize::MAX);
    let mut lines = (view.notice.as_ref()).map_or(0, |n| wrap(n, width(size.0), atlas).len());
    if !fits {
        (page, fits) = page_with(atlas, size, view, "", lines);
    }
    while !fits && lines > 0 {
        lines -= 1;
        (page, fits) = page_with(atlas, size, view, "", lines);
    }
    page
}
fn width(w: f32) -> f32 {
    (w - 12.0).min(310.0)
}
/// The page, and whether it fits above the footer.
fn page_with(
    atlas: &HudAtlas,
    (w, h): (f32, f32),
    view: &FriendsView,
    status: &str,
    notice_lines: usize,
) -> (Page, bool) {
    let width = width(w);
    let cx = (w / 2.0).floor();
    let left = (cx - width / 2.0).floor();
    // HeaderAndFooterLayout's footer.
    let bottom = h - 33.0;
    let mut page = Page::default();
    let mut fits = true;
    let mut y = 32.0;
    let add = |lines: &mut Vec<(String, u32, f32)>, text: &str, color: u32, y: &mut f32| {
        for line in wrap(text, width, atlas) {
            lines.push((line, color, *y));
            *y += 10.0;
        }
    };
    if view.sharing {
        let (text, color) = state(view);
        for (i, line) in wrap(&text, width - 2.0 * (DOT + 4.0), atlas)
            .into_iter()
            .enumerate()
        {
            if i == 0 {
                let half = HudBatch::text_width(atlas, &line) / 2.0;
                page.dot = Some(((cx - half).floor() - DOT - 4.0, y + 1.0, color));
            }
            page.lines.push((line, color, y));
            y += 10.0;
        }
        y += 2.0;
        if !status.is_empty() {
            add(&mut page.lines, status, grey(), &mut y);
        }
        if let Some(notice) = &view.notice {
            for line in wrap(notice, width, atlas).into_iter().take(notice_lines) {
                page.lines.push((line, WHITE, y));
                y += 10.0;
            }
        }
        y += 2.0;
        if let Some(code) = &view.code {
            let top = y;
            y += 5.0;
            for line in code_lines(atlas, code, width - 10.0) {
                page.lines.push((line, WHITE, y));
                y += 10.0;
            }
            y += 4.0;
            page.frame = Some([left, top, width, y - top]);
            y += 4.0;
        }
        let half = ((width - 8.0) / 2.0).floor();
        let copy = |done: bool, key, english| {
            if done {
                tr("horizon.friends.copied", "Copied")
            } else {
                tr(key, english)
            }
        };
        let ready = view.code.is_some();
        let java = (
            copy(
                view.copied_java,
                "horizon.friends.copy_java",
                "Copy Java Address",
            ),
            Action::CopyJava,
            view.java,
        );
        let buttons = [
            (
                copy(view.copied, "horizon.friends.copy_code", "Copy Code"),
                Action::Copy,
                ready,
            ),
            java,
            (
                tr("horizon.friends.new_code", "New Code"),
                Action::Renew,
                ready,
            ),
            (
                tr("horizon.friends.stop_sharing", "Stop Sharing"),
                Action::Stop,
                true,
            ),
        ];
        for (i, (label, action, active)) in buttons.into_iter().enumerate() {
            page.buttons.push(Button {
                x: left + (i % 2) as f32 * (width - half),
                y: y + (i / 2) as f32 * 24.0,
                w: half,
                label,
                action,
                active,
            });
        }
        y += 24.0;
        y += 26.0;
        if view.guests.is_empty() {
            let none = tr("horizon.friends.none_yet", "No friends here yet.");
            add(&mut page.lines, &none, grey(), &mut y);
            fits = y <= bottom;
            // Where friends paste each, while it fits above the footer.
            let java = view.java.then(|| {
                tr(
                    "horizon.friends.java_hint",
                    "Without Horizon: paste the Java address in Minecraft's Multiplayer, Direct Connection.",
                )
            });
            for hint in java.into_iter().chain([hint()]) {
                if y + 10.0 * wrap(&hint, width, atlas).len() as f32 <= bottom {
                    add(&mut page.lines, &hint, grey(), &mut y);
                }
            }
        } else {
            let here = tr("horizon.friends.here_now", "Here now: %s").replacen(
                "%s",
                &view.guests.len().to_string(),
                1,
            );
            add(&mut page.lines, &here, WHITE, &mut y);
            y += 4.0;
            // Two columns; the last cell counts who has no room above the footer.
            let cells = 2 * ((bottom - y) / ROW).max(0.0) as usize;
            fits = cells > 0;
            let all = view.guests.len();
            let shown = if all > cells {
                cells.saturating_sub(1)
            } else {
                all
            };
            let cell = |i: usize| {
                let x = left + 4.0 + (i % 2) as f32 * (width / 2.0).floor();
                (x, y + (i / 2) as f32 * ROW)
            };
            let kick = tr("horizon.friends.kick", "Kick");
            let kick_w = HudBatch::text_width(atlas, &kick).ceil() + 8.0;
            for (i, guest) in view.guests.iter().take(shown).enumerate() {
                let (x, y) = cell(i);
                if let Some(&id) = view.guest_ids.get(i) {
                    page.buttons.push(Button {
                        x: x + (width / 2.0).floor() - 8.0 - kick_w,
                        y: y - 3.0,
                        w: kick_w,
                        label: kick.clone(),
                        action: Action::Kick(id),
                        active: true,
                    });
                }
                page.rows.push(Row {
                    x,
                    y,
                    name: guest.clone(),
                });
            }
            page.listed = shown;
            if shown < all && cells > 0 {
                let (x, y) = cell(shown);
                page.rows.push(Row {
                    x,
                    y,
                    name: format!("+{}", all - shown),
                });
            }
        }
    } else {
        y += 8.0;
        add(
            &mut page.lines,
            &tr(
                "horizon.friends.share_intro",
                "Share this world behind an invite code: it opens to LAN, and friends on the internet join with the code. No server of ours is involved.",
            ),
            WHITE,
            &mut y,
        );
        y += 4.0;
        // The advice about what is under it, while that keeps its place above the footer.
        let hint = match view.setup {
            None if view.shown => tr(
                "horizon.friends.no_answer",
                "The world isn't answering, so it can't be shared yet. Go back and open this screen again.",
            ),
            _ => hint(),
        };
        if y + 10.0 * wrap(&hint, width, atlas).len() as f32 + 8.0 + 44.0 <= bottom {
            add(&mut page.lines, &hint, grey(), &mut y);
        }
        y += 8.0;
        let ready = view.shown && view.setup.is_some();
        let setup = view.setup.unwrap_or_default();
        let mode = MODES[setup.mode.clamp(0, 3) as usize];
        let commands = if setup.guest_commands() {
            "options.on"
        } else {
            "options.off"
        };
        // The world options screen's labels, whose settings these are.
        for (x, key, value, action, active) in [
            (
                cx - 154.0,
                "options.worldOptions.game_mode",
                format!("selectWorld.gameMode.{mode}"),
                Action::Mode,
                !setup.hardcore,
            ),
            (
                cx + 4.0,
                "options.worldOptions.guest.command_access",
                commands.to_owned(),
                Action::Commands,
                setup.cheats,
            ),
        ] {
            let args = [Text::translate(key, &[]), Text::translate(&value, &[])];
            page.buttons.push(Button {
                x,
                y,
                w: 150.0,
                label: Text::translate("options.generic_value", &args).plain(),
                action,
                active: ready && active,
            });
        }
        page.buttons.push(Button {
            x: cx - 100.0,
            y: y + 24.0,
            w: 200.0,
            label: tr("horizon.friends.start_sharing", "Start Sharing"),
            action: Action::Share,
            active: ready,
        });
    }
    // Done, beside Troubleshooting when friends on the internet can't reach the host.
    let help = view.sharing && view.help.is_some();
    if help {
        page.buttons.push(Button {
            x: cx - 154.0,
            y: h - 27.0,
            w: 150.0,
            label: tr("horizon.friends.troubleshooting", "Troubleshooting..."),
            action: Action::Help,
            active: true,
        });
    }
    page.buttons.push(Button {
        x: if help { cx + 4.0 } else { cx - 100.0 },
        y: h - 27.0,
        w: if help { 150.0 } else { 200.0 },
        label: "gui.done".to_owned(),
        action: Action::Done,
        active: true,
    });
    (page, fits)
}
/// The code's groups packed into lines of at most `width`.
fn code_lines(atlas: &HudAtlas, code: &str, width: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for group in code.split('-') {
        match lines.last_mut() {
            Some(l) if HudBatch::text_width(atlas, &format!("{l}-{group}")) <= width => {
                l.push('-');
                l.push_str(group);
            }
            _ => lines.push(group.to_owned()),
        }
    }
    lines
}
fn label(key: &str) -> Text {
    if key.starts_with("gui.") {
        Text::translate(key, &[])
    } else {
        Text::literal(key)
    }
}
pub fn draw(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cursor: (f32, f32),
    view: &FriendsView,
    in_world: bool,
    phases: &mut dyn FnMut(horizon_client::screen_draw::RenderPhase, &mut HudBatch),
) {
    let (w, h) = (batch.width, batch.height);
    ui::menu_background(batch, atlas, 0.0, 0.0, w, h, in_world);
    phases(horizon_client::screen_draw::RenderPhase::Background, batch);
    let title = Text::literal(title());
    let tw = atlas.font.width_text(&title);
    batch.text_styled(atlas, &title, ((w - tw) / 2.0).floor(), 15.0, WHITE, true);
    let page = page(atlas, (w, h), view);
    if let Some([x, y, w, h]) = page.frame {
        ui::nine_slice(
            batch,
            atlas,
            "gui/sprites/widget/text_field",
            x,
            y,
            w,
            h,
            WHITE,
        );
    }
    if let Some((x, y, color)) = page.dot {
        batch.fill(atlas, x, y, DOT, DOT, color);
    }
    for (line, color, y) in page.lines {
        let lw = HudBatch::text_width(atlas, &line);
        batch.text(atlas, &line, ((w - lw) / 2.0).floor(), y, color, true);
    }
    for row in page.rows {
        batch.text(atlas, &row.name, row.x + 11.0, row.y, WHITE, true);
    }
    for b in page.buttons {
        let hover = b.hovered(cursor);
        if matches!(b.action, Action::Done) {
            horizon_client::widgets::declare_action(
                horizon_client::widgets::Action::Done,
                [b.x, b.y, b.w, 20.0],
                b.active,
            );
        }
        ui::button(
            batch,
            atlas,
            b.x,
            b.y,
            b.w,
            b.height(),
            &label(&b.label),
            b.active,
            hover,
        );
    }
    phases(horizon_client::screen_draw::RenderPhase::Foreground, batch);
}
/// Where the heads of the first guests go: those with a row.
pub fn heads(atlas: &HudAtlas, size: (f32, f32), view: &FriendsView) -> Vec<(i32, i32)> {
    let page = page(atlas, size, view);
    let listed = page.rows.iter().take(page.listed);
    listed.map(|r| (r.x as i32, r.y as i32)).collect()
}
/// The [`heads`], each with the skin's texture in the atlas.
pub fn draw_heads(batch: &mut HudBatch, atlas: &HudAtlas, heads: &[((i32, i32), String)]) {
    let mut faces = Vec::new();
    for ((x, y), skin) in heads {
        tab_list::face(&mut faces, skin, *x, *y, 8, true, false, WHITE);
    }
    hud_layout::paint(batch, atlas, &faces);
}
/// The button under a click, if it is active.
pub fn click(
    atlas: &HudAtlas,
    size: (f32, f32),
    cursor: (f32, f32),
    view: &FriendsView,
) -> Option<Action> {
    layout(atlas, size, view)
        .1
        .into_iter()
        .find(|b| b.hovered(cursor))
        .map(|b| b.action)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atlas() -> HudAtlas {
        HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            (std::path::Path::new("/nonexistent/horizon-test-assets")).to_owned(),
        ))
        .unwrap()
    }

    #[test]
    fn share_then_copy_and_stop() {
        let atlas = atlas();
        let size = (427.0, 240.0);
        let unanswered = FriendsView {
            shown: true,
            ..FriendsView::default()
        };
        let idle = FriendsView {
            setup: Some(Setup::default()),
            ..unanswered.clone()
        };
        let buttons = layout(&atlas, size, &idle).1;
        let share = buttons.iter().find(|b| b.action == Action::Share).unwrap();
        assert_eq!(
            click(&atlas, size, (share.x + 1.0, share.y + 1.0), &idle),
            Some(Action::Share)
        );
        for b in layout(&atlas, size, &unanswered).1 {
            assert_eq!(b.active, b.action == Action::Done, "nothing to go by");
        }
        let sharing = FriendsView {
            shown: true,
            sharing: true,
            ..FriendsView::default()
        };
        let buttons = layout(&atlas, size, &sharing).1;
        let copy = buttons.iter().find(|b| b.action == Action::Copy).unwrap();
        assert!(!copy.active, "nothing to copy before the code");
        let with_code = FriendsView {
            code: Some("0B33K-Q405Q-1Z5CV-X6NHY-R12N0-VK8T1-60N00-RA134-952PE-1HA08-910P0-K5M01-ST1NB-JDTB6-K4W1P-0".into()),
            status: "For friends on the internet: turn on UPnP on your router, or forward TCP port 25580 to this computer. This computer's address: 10.0.0.2.".into(),
            help: Some("https://example.invalid/help".into()),
            java: true,
            ..sharing
        };
        let buttons = layout(&atlas, size, &with_code).1;
        for action in [
            Action::Copy,
            Action::CopyJava,
            Action::Renew,
            Action::Stop,
            Action::Help,
            Action::Done,
        ] {
            let b = buttons.iter().find(|b| b.action == action).unwrap();
            assert_eq!(
                click(&atlas, size, (b.x + 1.0, b.y + 1.0), &with_code),
                Some(action)
            );
        }
    }

    #[test]
    fn a_server_offers_no_sharing() {
        let atlas = atlas();
        let view = FriendsView::default();
        let buttons = layout(&atlas, (427.0, 240.0), &view).1;
        let share = buttons.iter().find(|b| b.action == Action::Share).unwrap();
        assert!(!share.active);
    }

    /// From the smallest window up, whatever there is to say and however long a language says it:
    /// nothing under the footer or wider than the window, and each player listed or counted.
    #[test]
    fn everybody_is_listed_or_counted_above_the_footer() {
        let atlas = atlas();
        let long = |key: &str| (key.to_owned(), "a longer translation ".repeat(4));
        let wordy = || {
            horizon_client::lang::Language::of(
                "en_us",
                [
                    long("horizon.friends.network_only"),
                    long("horizon.friends.none_yet"),
                ],
            )
        };
        for size in [(320.0, 240.0), (427.0, 240.0), (640.0, 360.0)] {
            for guests in [0, 1, 2, 7, 40] {
                let long = "what to do about it ".repeat(40);
                for (status, notice) in [("", None), (&long, None), (&long, Some(&long))] {
                    let view = FriendsView {
                        shown: true,
                        sharing: true,
                        code: Some(["0B33K"; 16].join("-")),
                        status: status.to_owned(),
                        notice: notice.cloned(),
                        guests: (0..guests).map(|i| format!("Player{i}")).collect(),
                        guest_ids: (0..guests as u128).collect(),
                        ..FriendsView::default()
                    };
                    let plain = page(&atlas, size, &view);
                    let (wordy, _) =
                        horizon_client::lang::scoped(wordy(), || page(&atlas, size, &view));
                    let bottom = size.1 - 33.0;
                    for page in [&plain, &wordy] {
                        for (line, _, y) in &page.lines {
                            assert!(y + 8.0 <= bottom, "{size:?} {guests} {line}");
                            assert!(HudBatch::text_width(&atlas, line) <= size.0);
                        }
                        for b in &page.buttons {
                            assert!(b.action == Action::Done || b.y + b.height() <= bottom + 3.0);
                        }
                        assert!(page.rows.iter().all(|r| r.y + 8.0 <= bottom));
                        let counted: usize = page.rows[page.listed..]
                            .iter()
                            .map(|r| r.name[1..].parse::<usize>().unwrap())
                            .sum();
                        assert_eq!(page.listed + counted, guests, "{size:?} {status:?}");
                        // Each one listed can be sent away, by their own button.
                        let kicks = page.buttons.iter().filter_map(|b| match b.action {
                            Action::Kick(id) => Some((id, (b.x + 1.0, b.y + 1.0))),
                            _ => None,
                        });
                        let kicks: Vec<_> = kicks.collect();
                        assert_eq!(kicks.len(), page.listed);
                        for (i, (id, _)) in kicks.iter().enumerate() {
                            assert_eq!(*id, i as u128);
                        }
                    }
                    for b in plain.buttons.iter().filter(|b| b.active) {
                        let at = (b.x + 1.0, b.y + 1.0);
                        assert_eq!(click(&atlas, size, at, &view), Some(b.action));
                    }
                    if guests <= 4 && status.is_empty() {
                        assert_eq!(plain.listed, guests, "a few friends fit: {size:?}");
                    }
                }
            }
        }
    }

    /// Hardcore keeps its mode, and commands need a world that allows them.
    #[test]
    fn the_settings_follow_the_world() {
        let atlas = atlas();
        for (hardcore, cheats) in [(false, true), (true, false)] {
            let setup = Setup {
                hardcore,
                commands: true,
                cheats,
                ..Setup::default()
            };
            assert_eq!(setup.guest_commands(), cheats);
            let view = FriendsView {
                shown: true,
                setup: Some(setup),
                ..FriendsView::default()
            };
            let buttons = layout(&atlas, (320.0, 240.0), &view).1;
            let active = |action| buttons.iter().find(|b| b.action == action).unwrap().active;
            assert_eq!(active(Action::Mode), !hardcore);
            assert_eq!(active(Action::Commands), cheats);
            assert!(active(Action::Share));
            let mut above = buttons.iter().filter(|b| b.action != Action::Done);
            assert!(above.all(|b| b.y + 20.0 <= 240.0 - 33.0));
        }
    }
}
