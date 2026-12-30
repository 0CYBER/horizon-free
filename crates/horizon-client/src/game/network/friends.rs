// game-module-cfg: feature = "friends"
//! Play with friends, host side: "Start Sharing" on the Play with Friends
//! screen (`screen`, the pause menu's Friends button) opens the world to LAN if
//! it isn't (with Open to LAN's defaults) and shares that port behind an
//! invite code (horizon-friends). The code holds this computer's addresses
//! and the key, so friends join with no server of ours; a relay the player
//! configured adds a short code and a fallback. The integrated server is the
//! LAN one, unchanged: tunnelled guests are LAN guests that connect from the
//! loopback address. The joining side is horizon-friends' (`game`), registered by
//! horizon-official.
use super::{Game, lan::LanSettings};
use horizon_client::{Result, hud::HudBatch, lang, text::Text};
use horizon_friends::{
    Host, HostConfig, HostEvent, HostState, PathMode, host::DEFAULT_PORT, reach, stun,
};
use horizon_protocol::{GAME_VERSION, PROTOCOL_VERSION};
use std::time::{Duration, Instant};

#[path = "friends/screen.rs"]
mod screen;

use screen::{self as friends_screen, Action, FriendsView};
pub use screen::{FriendsView as View, Setup, TITLE, title};

pub(super) struct Sharing {
    host: Host,
    /// Sharing opened the world to LAN, so stopping closes it again.
    opened_lan: bool,
    code: Option<String>,
    /// Wrong codes tried so far.
    wrong: u32,
    notice: Option<String>,
    copied: Option<(Action, Instant)>,
    /// The next code goes to the clipboard: it was asked for on the screen.
    copy_next: bool,
    /// The relay may still add its short code to the code.
    relay: bool,
    /// Sessions carried directly and through the relay so far.
    paths: (u32, u32),
}

impl Sharing {
    /// Whether the code is the one to send: it opens the world, and the relay's answer is in it.
    fn settled(&self) -> bool {
        let state = self.host.state();
        self.code.is_some()
            && self.code == state.invite
            && (state.short.is_some()
                || (!self.host.relay_only() && (!self.relay || state.relay_problem.is_some())))
    }
}

pub const HELP: &[&str] = &[
    "friends host                   share the open world behind an invite code",
    "friends stop                   stop sharing",
    "friends status                 the code, how friends reach this host, the guests",
];

/// `HORIZON_STUN_SERVERS`, else `friendsStun` in horizon.txt, else the defaults.
fn stun_servers() -> Vec<String> {
    if std::env::var_os("HORIZON_STUN_SERVERS").is_some() {
        return stun::servers_from_env();
    }
    let dir = std::env::current_dir().unwrap_or_default();
    match horizon_client::ui_theme::preference(&dir, "friendsStun") {
        Some(list) => stun::parse_servers(&list),
        None => stun::servers_from_env(),
    }
}

fn env_flag(name: &str, default: bool) -> bool {
    std::env::var(name).map_or(default, |v| v != "0")
}

/// The `_id` of the address in the handshake packet the official game opens a connection with.
fn java_id(packet: &[u8]) -> Option<String> {
    use horizon_protocol::packets::handshake;
    let (&id, payload) = packet.split_first()?;
    let intention = handshake::decode_intention(i32::from(id), payload, 1024).ok()?;
    handshake::connection_id(&intention.host)
}

/// Whether a world with `guest_commands` and a mode it may `force` needs new settings for friends
/// with or without `commands`. As the world options screen has them: guests with commands choose
/// their mode, and the others have the world's.
fn lan_settings_change(guest_commands: bool, force: bool, commands: bool) -> bool {
    guest_commands != commands || force == commands
}

/// What the screen says under who can join: what to do when friends on the
/// internet can't, and how the relay is doing.
fn advice(host: &Host) -> String {
    let state = host.state();
    let port = state.port.to_string();
    let say =
        |key: &str, english: &str, arg: &str| lang::get_or(key, english).replacen("%s", arg, 1);
    let mut parts = Vec::new();
    match &state.verdict {
        // It has no code before the relay's, and no port to open.
        _ if host.relay_only() => {}
        Some(reach::Verdict::Public) => parts.push(say(
            "horizon.friends.firewall",
            "If a friend can't join, check that your firewall lets TCP port %s through.",
            &port,
        )),
        None | Some(reach::Verdict::Mapped(_)) => {}
        _ if state.short.is_some() => {}
        Some(reach::Verdict::LocalOnly { cgnat: true }) => parts.push(say(
            "horizon.friends.shared_address",
            "Your provider or a second router shares your address, so opening a port isn't enough. Use Tailscale, ZeroTier or a relay.",
            "",
        )),
        Some(reach::Verdict::LocalOnly { cgnat: false }) => {
            parts.push(say(
                "horizon.friends.open_port",
                "For friends on the internet: turn on UPnP on your router, or forward TCP port %s to this computer.",
                &port,
            ));
            if let Some(ip) = host.lan_ip() {
                parts.push(say(
                    "horizon.friends.computer_address",
                    "This computer's address: %s.",
                    &ip.to_string(),
                ));
            }
        }
    }
    if let Some(short) = &state.short {
        parts.push(say(
            "horizon.friends.short_code",
            "Short code for the relay: %s",
            &short.to_string(),
        ));
    }
    parts.extend(state.relay_problem);
    parts.join(" ")
}

/// `horizon-ctl friends status`: the same in English, with the addresses.
fn summary(state: &HostState) -> String {
    let mut summary = state.summary.clone();
    if let Some(short) = &state.short {
        summary.push_str(&format!(" Short code for the relay: {short}."));
    }
    if let Some(problem) = &state.relay_problem {
        summary.push(' ');
        summary.push_str(problem);
    }
    summary
}

fn friends_visible(sharing: bool, remote: bool, integrated: bool) -> bool {
    sharing || !remote || integrated
}

impl Game<'_> {
    /// The pause menu's Friends button.
    pub(super) fn open_friends(&mut self) {
        self.friends_drawn = None;
        self.read_friends_setup();
        self.set_screen(super::Screen::Friends);
    }

    /// The screen's settings start as the world has them.
    fn read_friends_setup(&mut self) {
        let options = match &self.integrated {
            Some(server) => server.call(|g| g.server_options()),
            None => Some(self.server_options()),
        };
        self.friends_setup = options.map(|o| Setup {
            mode: o.default_mode,
            hardcore: o.hardcore,
            commands: o.guest_commands,
            cheats: o.cheats,
        });
    }

    /// Give the open world the screen's settings; false when it doesn't answer.
    fn apply_friends_setup(&mut self, setup: Setup) -> bool {
        let apply = move |g: &mut Game<'_>| {
            let commands = setup.guest_commands();
            let now = g.server_options();
            if lan_settings_change(now.guest_commands, now.force, commands) {
                g.lan_apply_settings(commands, !commands);
            }
            if now.default_mode != setup.mode {
                g.set_default_game_mode(setup.mode);
                g.update_game_mode_based_on_permission();
                // Without cheats it is forced on the host too, but it is for friends.
                g.set_owner_mode(now.personal_mode);
            }
        };
        match &self.integrated {
            Some(server) => server.call(apply).is_some(),
            None => {
                apply(self);
                true
            }
        }
    }

    /// Whether the world's server checks its players' accounts: an offline one takes any name, and
    /// doesn't encrypt the official game's connection.
    fn friends_accounts_checked(&self) -> bool {
        let checked = |g: &Game<'_>| {
            let lan = g.lan.as_ref();
            lan.is_some_and(|lan| lan.hub.lan.shared.config.online.is_some())
        };
        match &self.integrated {
            Some(server) => server.call(move |g| checked(g)).unwrap_or(false),
            None => checked(self),
        }
    }

    /// Send a friend away, as `/kick` does.
    fn friends_kick(&mut self, id: u128) {
        let kick = move |g: &mut Game<'_>| {
            let reason = horizon_protocol::text::translatable("multiplayer.disconnect.kicked", &[]);
            g.kick_uuid(id, reason);
        };
        match &self.integrated {
            Some(server) => {
                server.post(kick);
            }
            None => kick(self),
        }
    }

    /// Start sharing the open world, guests without commands.
    pub(super) fn friends_start(&mut self) -> Result<()> {
        self.friends_start_with(None)
    }
    /// With the screen's settings, which the world has before anyone can join.
    fn friends_start_with(&mut self, setup: Option<Setup>) -> Result<()> {
        if self.options.agent_session.is_some() {
            return Err(
                horizon_client::lang::get("horizon.developer_offline.single_player").into(),
            );
        }
        if self.friends.is_some() {
            return Ok(());
        }
        // Single player on its server thread shares that server, as Open to
        // LAN publishes it; another server can't be shared.
        if self.title.is_some() || (self.remote.is_some() && self.integrated.is_none()) {
            return Err("open a singleplayer world first".into());
        }
        let opened_lan = self.lan_port().is_none();
        if opened_lan {
            // ShareToLanScreen's defaults, as the world options screen offers them.
            self.lan_open(LanSettings {
                port: horizon_client::lan::available_port(),
                guest_commands: false,
                force_game_mode: true,
            })?;
        }
        if setup.is_some_and(|setup| !self.apply_friends_setup(setup)) {
            if opened_lan {
                self.lan_close(true);
            }
            return Err(lang::get_or(
                "horizon.friends.no_answer",
                "The world isn't answering, so it can't be shared yet. Go back and open this screen again.",
            )
            .into());
        }
        let port = self.lan_port().ok_or("the world isn't open to LAN")?;
        let relay = horizon_client::net::friends_relay_setting();
        let has_relay = relay.is_some();
        let config = HostConfig {
            lan: std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            protocol: PROTOCOL_VERSION,
            game: GAME_VERSION.to_owned(),
            relay,
            path: PathMode::from_env(),
            port: std::env::var("HORIZON_FRIENDS_PORT")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or(DEFAULT_PORT),
            reach: reach::Options {
                // HORIZON_FRIENDS_UPNP=0 leaves the router alone.
                map_port: env_flag("HORIZON_FRIENDS_UPNP", true),
                stun: stun_servers(),
                // Both ends on one machine (tests).
                loopback: env_flag("HORIZON_FRIENDS_LOOPBACK", false),
            },
        };
        let started = if self.friends_accounts_checked() {
            Host::start_with_java(config, java_id)
        } else {
            Host::start(config)
        };
        let host = match started {
            Ok(h) => h,
            Err(e) => {
                if opened_lan {
                    self.lan_close(true);
                }
                return Err(e.into());
            }
        };
        self.friends = Some(Sharing {
            host,
            opened_lan,
            code: None,
            wrong: 0,
            notice: None,
            copied: None,
            copy_next: false,
            relay: has_relay,
            paths: (0, 0),
        });
        Ok(())
    }

    /// Stop sharing: the code ends (direct port closed, router mapping
    /// deleted); the world closes to LAN again if sharing opened it.
    pub(super) fn friends_stop(&mut self) {
        let Some(mut sharing) = self.friends.take() else {
            return;
        };
        sharing.host.stop();
        if sharing.opened_lan {
            self.lan_close(true);
        } else {
            self.system_message(Text::literal(lang::get_or(
                "horizon.friends.stopped",
                "Stopped sharing the invite code.",
            )));
        }
    }

    /// The LAN server is closing: the code goes with it.
    pub(super) fn friends_lan_closed(&mut self) {
        if let Some(mut sharing) = self.friends.take() {
            sharing.host.stop();
        }
    }

    /// New codes and sessions, once a tick and while the pause menu is drawn.
    pub(super) fn tick_friends(&mut self) {
        let Some(sharing) = self.friends.as_mut() else {
            return;
        };
        let mut announce = false;
        let mut stopped = None;
        for event in sharing.host.poll() {
            match event {
                HostEvent::Code(code) => {
                    if sharing.code.is_some() && sharing.wrong >= horizon_friends::host::MAX_WRONG {
                        sharing.notice = Some(lang::get_or(
                            "horizon.friends.short_code_changed",
                            "Someone kept trying a wrong short code, so it changed.",
                        ));
                        sharing.wrong = 0;
                    }
                    announce = sharing.code.is_none() && !sharing.copy_next;
                    sharing.code = Some(code);
                }
                HostEvent::WrongCode { count } => {
                    sharing.wrong = count;
                    sharing.notice = Some(lang::get_or(
                        "horizon.friends.wrong_code",
                        "Someone tried a wrong code.",
                    ));
                }
                HostEvent::Connected { direct: true, .. } => sharing.paths.0 += 1,
                HostEvent::Connected { direct: false, .. } => sharing.paths.1 += 1,
                HostEvent::Disconnected { .. } => {}
                HostEvent::RelayStopped => {
                    let text = lang::get_or(
                        "horizon.friends.relay_stopped",
                        "Too many wrong short codes, so the relay is off until you share again. Friends can still join with the full code.",
                    );
                    sharing.relay = false;
                    sharing.notice = Some(text.clone());
                    stopped = Some(text);
                }
            }
        }
        let copy = sharing.copy_next && sharing.settled();
        if copy {
            sharing.copy_next = false;
        }
        if let Some(text) = stopped {
            self.system_message(Text::literal(text));
        }
        if copy {
            self.friends_copy(Action::Copy);
            self.system_message(Text::literal(lang::get_or(
                "horizon.friends.code_copied",
                "Your invite code is copied: paste it to your friends.",
            )));
        } else if announce {
            self.system_message(Text::literal(lang::get_or(
                "horizon.friends.code_ready",
                "Your invite code is ready: Game Menu, Play with Friends. Copy it and send it to your friends.",
            )));
        }
    }

    /// Copy the code, or the address for the official game ([`Action::CopyJava`]).
    pub(super) fn friends_copy(&mut self, what: Action) {
        let text = self.friends.as_ref().and_then(|s| match what {
            Action::CopyJava => s.host.java_address(),
            _ => s.code.clone(),
        });
        let Some(text) = text else {
            return;
        };
        use horizon_client::clipboard::Clipboard;
        self.clipboard.set(&text);
        if let Some(s) = self.friends.as_mut() {
            s.copied = Some((what, Instant::now()));
        }
    }

    /// Play with Friends. The world is paused under it in singleplayer, so
    /// new codes and sessions are read while it is drawn.
    pub(super) fn draw_friends_screen(&mut self, batch: &mut HudBatch) {
        self.tick_friends();
        let view = self.friends_view();
        horizon_client::widgets::begin_screen(|| {
            horizon_client::widgets::ScreenInfo::new("friends", friends_screen::TITLE)
        });
        // Only a head with room to be drawn asks for its skin.
        let heads: Vec<_> =
            friends_screen::heads(&self.gui.atlas, (batch.width, batch.height), &view)
                .into_iter()
                .zip(&view.guest_ids)
                .map(|(at, id)| (at, self.player_face_skin(*id)))
                .collect();
        friends_screen::draw(
            batch,
            &self.gui.atlas,
            self.cursor.pixel(),
            &view,
            true,
            &mut |phase, batch| {
                if matches!(phase, horizon_client::screen_draw::RenderPhase::Foreground) {
                    friends_screen::draw_heads(batch, &self.gui.atlas, &heads);
                }
                self.draw_screen_phase(batch, phase);
            },
        );
        self.friends_drawn = Some(view);
    }
    pub(super) fn friends_screen_click(&mut self) {
        // What the player saw as they clicked: a guest who joins since moves the others.
        let Some(view) = self.friends_drawn.clone() else {
            return;
        };
        let Some(action) =
            friends_screen::click(&self.gui.atlas, self.gui_size(), self.cursor.input(), &view)
        else {
            return;
        };
        self.audio.play_button_click();
        match action {
            Action::Mode => {
                if let Some(setup) = &mut self.friends_setup {
                    setup.mode = (setup.mode + 1).rem_euclid(4);
                }
            }
            Action::Commands => {
                if let Some(setup) = &mut self.friends_setup {
                    setup.commands = !setup.commands;
                }
            }
            Action::Share => {
                let started = self.friends_start_with(self.friends_setup);
                if let Some(sharing) = self.friends.as_mut() {
                    sharing.copy_next = true;
                }
                if let Err(e) = started {
                    self.system_message(Text::literal(
                        lang::get_or(
                            "horizon.friends.share_failed",
                            "Couldn't share the world: %s",
                        )
                        .replacen("%s", &e.to_string(), 1),
                    ));
                }
            }
            Action::Copy | Action::CopyJava => self.friends_copy(action),
            Action::Renew => {
                if let Some(sharing) = self.friends.as_mut() {
                    match sharing.host.renew() {
                        Ok(()) => {
                            sharing.copy_next = true;
                            sharing.wrong = 0;
                            sharing.notice = None;
                        }
                        Err(e) => log::warn!("Horizon: no new invite code: {e}"),
                    }
                }
            }
            Action::Kick(id) => self.friends_kick(id),
            Action::Stop => {
                self.friends_stop();
                self.read_friends_setup();
            }
            // The system browser, as the folder buttons open their folders.
            Action::Help => {
                if let Some(url) = &view.help {
                    super::packs::open_uri(url);
                }
            }
            Action::Done => self.set_screen(super::Screen::Paused),
        }
    }

    /// Whether the pause menu offers Play with Friends (a singleplayer world).
    pub(super) fn friends_shown(&self) -> bool {
        friends_visible(
            self.friends.is_some(),
            self.remote.is_some(),
            self.integrated.is_some(),
        )
    }

    /// What Play with Friends shows.
    pub(super) fn friends_view(&self) -> FriendsView {
        let shown = self.friends_shown();
        let Some(s) = &self.friends else {
            return FriendsView {
                shown,
                setup: self.friends_setup,
                ..FriendsView::default()
            };
        };
        let state = s.host.state();
        let reachable = matches!(
            state.verdict,
            Some(reach::Verdict::Mapped(_) | reach::Verdict::Public)
        ) || state.short.is_some();
        // Through the relay only, the code opens nothing before the relay answers.
        let usable = !s.host.relay_only() || state.short.is_some();
        let code = s.code.clone().filter(|_| usable);
        let copied = s
            .copied
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(2))
            .map(|(what, _)| what);
        let (guest_ids, guests) = self.friends_guests().into_iter().unzip();
        FriendsView {
            shown,
            sharing: true,
            help: (!reachable && code.is_some()).then(|| reach::HELP_URL.to_owned()),
            code,
            status: advice(&s.host),
            reachable,
            guests,
            guest_ids,
            setup: self.friends_setup,
            notice: s.notice.clone(),
            copied: copied == Some(Action::Copy),
            java: s.host.java_address().is_some(),
            copied_java: copied == Some(Action::CopyJava),
        }
    }

    /// The players in the world besides the host, by name.
    fn friends_guests(&self) -> Vec<(u128, String)> {
        let mut players: Vec<(u128, String)> = match (&self.lan, &self.remote) {
            (Some(h), _) => {
                let guests = h.hub.guests.iter();
                guests.map(|g| (g.uuid, g.name.clone())).collect()
            }
            // On the server thread: the other players the server lists.
            (None, Some(r)) if self.integrated.is_some() => {
                let me = r.profile();
                let others = r.tab_players.values().filter(|p| p.uuid != me);
                others.map(|p| (p.uuid, p.name.clone())).collect()
            }
            _ => Vec::new(),
        };
        players.sort_by(|a, b| a.1.cmp(&b.1));
        players
    }

    /// `horizon-ctl friends ...`.
    pub(super) fn friends_control(&mut self, words: &[&str]) -> Result<Option<serde_json::Value>> {
        use serde_json::json;
        if words[0] != "friends" {
            return Ok(None);
        }
        match words.get(1).copied() {
            Some("host") => {
                self.friends_start()?;
                Ok(Some(json!({ "ok": true, "lan_port": self.lan_port() })))
            }
            Some("stop") => {
                self.friends_stop();
                Ok(Some(json!({ "ok": true })))
            }
            Some("status") => {
                self.tick_friends();
                let view = self.friends_view();
                let state = self.friends.as_ref().map(|s| s.host.state());
                Ok(Some(json!({
                    "sharing": view.sharing,
                    "code": view.code,
                    "java": self.friends.as_ref().and_then(|s| s.host.java_address()),
                    "short": state.as_ref().and_then(|s| s.short.as_ref().map(ToString::to_string)),
                    "summary": state.as_ref().map_or_else(String::new, summary),
                    "reachable": view.reachable,
                    "verdict": state.as_ref().and_then(|s| s.verdict.as_ref().map(|v| format!("{v:?}"))),
                    "direct_port": state.as_ref().map(|s| s.port),
                    "sessions": self.friends.as_ref().map_or(0, |s| s.host.sessions()),
                    "direct": self.friends.as_ref().map_or(0, |s| s.paths.0),
                    "relayed": self.friends.as_ref().map_or(0, |s| s.paths.1),
                    "guests": view.guests,
                    "lan_port": self.lan_port(),
                })))
            }
            _ => Err("friends host|stop|status".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    /// What 26.4.1 sends after typing `K7@10.0.0.2:25580` (`ServerConnectionDetails`).
    #[test]
    fn the_key_is_read_from_the_official_games_handshake() {
        let host = b"10.0.0.2?_id=K7&_o=10.0.0.2%3A25580";
        let packet = |host: &[u8]| {
            let mut packet = vec![0, 0x89, 0x06, host.len() as u8];
            packet.extend(host);
            packet.extend([0x63, 0xec, 2]);
            packet
        };
        assert_eq!(super::java_id(&packet(host)).as_deref(), Some("K7"));
        assert_eq!(super::java_id(&packet(b"10.0.0.2")), None);
        assert_eq!(super::java_id(&[]), None);
        assert_eq!(super::java_id(&[0xfe, 1, 0xfa]), None);
    }

    #[test]
    fn only_a_remote_session_without_sharing_or_an_integrated_server_hides_friends() {
        for (remote, integrated, visible) in [
            (false, false, true),
            (false, true, true),
            (true, false, false),
            (true, true, true),
        ] {
            assert_eq!(super::friends_visible(false, remote, integrated), visible);
            assert!(super::friends_visible(true, remote, integrated));
        }
    }

    /// Open to LAN before sharing, without commands but with a mode for each guest to choose.
    #[test]
    fn an_open_world_that_forces_no_mode_gets_new_settings() {
        assert!(super::lan_settings_change(false, false, false));
        assert!(!super::lan_settings_change(false, true, false));
        assert!(super::lan_settings_change(true, true, true));
        assert!(!super::lan_settings_change(true, false, true));
    }
}
