//! Button specifications, narration, pointer/keyboard interaction, and focus handling for [`Screen`].
use super::*;

impl Screen {
    pub(super) fn buttons_body(&self, w: f32, h: f32) -> Vec<ButtonSpec> {
        let b = |x: f32, y: f32, bw: f32, label: &str, enabled: bool, id: u8| {
            (x, y, bw, label.to_owned(), enabled, id)
        };
        match self {
            // JoinMultiplayerScreen's footer: two rows of buttons, 4 apart,
            // centred in the 60-pixel footer. Join needs a server or LAN game
            // selected (onSelectedChange), Edit and Delete a saved server.
            Self::List {
                servers, selected, ..
            } => {
                let (w, h) = (w.ceil(), h.ceil());
                let x = ((w - 308.0) / 2.0).floor();
                let saved = selected.is_some_and(|i| i < servers.len());
                let label = |key: &str, fallback: &str| crate::lang::get_or(key, fallback);
                vec![
                    b(
                        x,
                        h - 52.0,
                        100.0,
                        &label("selectServer.select", "Join Server"),
                        selected.is_some(),
                        40,
                    ),
                    b(
                        x + 104.0,
                        h - 52.0,
                        100.0,
                        &label("selectServer.direct", "Direct Connection"),
                        true,
                        41,
                    ),
                    b(
                        x + 208.0,
                        h - 52.0,
                        100.0,
                        &label("selectServer.add", "Add Server"),
                        true,
                        42,
                    ),
                    b(
                        x,
                        h - 28.0,
                        74.0,
                        &label("selectServer.edit", "Edit"),
                        saved,
                        43,
                    ),
                    b(
                        x + 78.0,
                        h - 28.0,
                        74.0,
                        &label("selectServer.delete", "Delete"),
                        saved,
                        44,
                    ),
                    b(
                        x + 156.0,
                        h - 28.0,
                        74.0,
                        &label("selectServer.refresh", "Refresh"),
                        true,
                        45,
                    ),
                    b(
                        x + 234.0,
                        h - 28.0,
                        74.0,
                        &label("gui.back", "Back"),
                        true,
                        46,
                    ),
                ]
            }
            Self::Edit { address, packs, .. } => vec![
                // ManageServerScreen's CycleButton, above Done.
                b(
                    half(w) - 100.0,
                    quarter(h) + 72.0,
                    200.0,
                    &pack_setting_label(*packs),
                    true,
                    60,
                ),
                b(
                    half(w) - 100.0,
                    quarter(h) + 96.0 + 18.0,
                    200.0,
                    &crate::lang::get_or("gui.done", "Done"),
                    servers::is_valid_address(address),
                    50,
                ),
                b(
                    half(w) - 100.0,
                    quarter(h) + 120.0 + 18.0,
                    200.0,
                    &crate::lang::get_or("gui.cancel", "Cancel"),
                    true,
                    51,
                ),
            ],
            // ConfirmScreen's two 150-wide buttons, 4 apart, under the message.
            Self::ConfirmDelete { lines, .. } => {
                let y = confirm_top(h, lines.get()) + 41.0 + lines.get() as f32 * 9.0;
                let x = (w.ceil() / 2.0).floor();
                vec![
                    b(
                        x - 152.0,
                        y,
                        150.0,
                        &crate::lang::get_or("selectServer.deleteButton", "Delete"),
                        true,
                        58,
                    ),
                    b(
                        x + 2.0,
                        y,
                        150.0,
                        &crate::lang::get_or("gui.cancel", "Cancel"),
                        true,
                        59,
                    ),
                ]
            }
            Self::Direct { address } => vec![
                b(
                    half(w) - 100.0,
                    quarter(h) + 96.0 + 12.0,
                    200.0,
                    &crate::lang::get_or("selectServer.select", "Join Server"),
                    servers::is_valid_address(address),
                    52,
                ),
                b(
                    half(w) - 100.0,
                    quarter(h) + 120.0 + 12.0,
                    200.0,
                    &crate::lang::get_or("gui.cancel", "Cancel"),
                    true,
                    53,
                ),
            ],
            Self::Page(form) => form.buttons(w, h),
            Self::Friend { code, .. } => vec![
                b(
                    half(w) - 100.0,
                    quarter(h) + 96.0 + 18.0,
                    200.0,
                    &crate::lang::get_or("horizon.multiplayer.join", "Join"),
                    crate::net::is_invite(code, false),
                    56,
                ),
                b(
                    half(w) - 100.0,
                    quarter(h) + 120.0 + 18.0,
                    200.0,
                    &crate::lang::get_or("gui.cancel", "Cancel"),
                    true,
                    57,
                ),
            ],
            Self::Disconnected {
                retry,
                back,
                lines,
                report,
                bug_report,
                ..
            } => {
                let extra = disconnected_extra_buttons(report, bug_report);
                let mut btn =
                    disconnected_layout(h, lines.get(), retry.is_some(), extra.len()).buttons;
                // DisconnectedScreen.init: Report to Server, then Open Report Directory, above
                // Back, 200 wide with 2 of padding around each.
                let mut v = Vec::new();
                for (id, key, fallback) in extra {
                    v.push(b(
                        half(w) - 100.0,
                        btn,
                        200.0,
                        &crate::lang::get_or(key, fallback),
                        true,
                        id,
                    ));
                    btn += 24.0;
                }
                v.push(b(half(w) - 100.0, btn, 200.0, &back.label(), true, 54));
                if retry.is_some() {
                    v.push(b(
                        half(w) - 100.0,
                        btn + 24.0,
                        200.0,
                        &crate::lang::get_or(
                            "horizon.multiplayer.cancel_reconnecting",
                            "Cancel Reconnecting",
                        ),
                        true,
                        55,
                    ));
                }
                v
            }
            // ConfirmLinkScreen.addButtons: Yes, Copy to Clipboard and No, 100 wide, where the
            // last draw laid them out under the link.
            Self::ConfirmLink { buttons, .. } => buttons
                .get()
                .into_iter()
                .zip([
                    (CONFIRM_LINK_YES, "gui.yes", "Yes"),
                    (CONFIRM_LINK_COPY, "chat.copy", "Copy to Clipboard"),
                    (CONFIRM_LINK_NO, "gui.no", "No"),
                ])
                .map(|((x, y), (id, key, fallback))| {
                    b(x, y, 100.0, &crate::lang::get_or(key, fallback), true, id)
                })
                .collect(),
        }
    }

    /// The screen as the narrator reads it: its id and `getNarrationMessage`.
    pub(super) fn narration(&self) -> crate::widgets::ScreenInfo {
        use crate::widgets::{ScreenInfo, join_for_narration as join};
        let get = crate::lang::get_or;
        match self {
            Self::List { .. } => {
                ScreenInfo::new("multiplayer", get("multiplayer.title", "Play Multiplayer"))
            }
            Self::Edit { index, .. } => ScreenInfo::new(
                "multiplayer/edit",
                if index.is_some() {
                    get("manageServer.edit.title", "Edit Server Info")
                } else {
                    get("manageServer.add.title", "Add Server")
                },
            ),
            Self::Direct { .. } => ScreenInfo::new(
                "multiplayer/direct",
                get("selectServer.direct", "Direct Connection"),
            ),
            // ConfirmScreen: its title and its message.
            Self::ConfirmDelete { name, .. } => {
                let warning = format_translation(
                    &get(
                        "selectServer.deleteWarning",
                        "'%s' will be lost forever! (A long time!)",
                    ),
                    &[Text::literal(name.clone())],
                );
                ScreenInfo::new(
                    "multiplayer/delete",
                    join(&[
                        &get(
                            "selectServer.deleteQuestion",
                            "Are you sure you want to remove this server?",
                        ),
                        &warning.plain(),
                    ]),
                )
            }
            Self::Page(form) => form.narration(),
            Self::Friend { .. } => ScreenInfo::new(
                "multiplayer/friend",
                get("horizon.multiplayer.join_friend", "Join a Friend"),
            ),
            // DisconnectedScreen: its title and the reason.
            Self::Disconnected { title, reason, .. } => ScreenInfo::new(
                "multiplayer/disconnected",
                join(&[&title.text(), &reason_plain(reason)]),
            ),
            // ConfirmLinkScreen: its title, the link and the warning it shows.
            Self::ConfirmLink { url, .. } => ScreenInfo::new(
                "multiplayer/confirm_link",
                join(&[
                    &get(
                        "chat.link.confirm",
                        "Are you sure you want to open the following website?",
                    ),
                    url,
                    &get(
                        "chat.link.warning",
                        "Never open links from people that you don't trust!",
                    ),
                ]),
            ),
        }
    }
    /// What button `id` narrates: Server Resource Packs is a CycleButton,
    /// the others say their label.
    pub fn button_narration(
        &self,
        id: u8,
        rect: [f32; 4],
        label: &str,
        enabled: bool,
    ) -> crate::widgets::Narratable {
        use crate::widgets::Narratable;
        match self {
            Self::Edit { packs, .. } if id == 60 => {
                let (key, fallback) = match packs {
                    Some(true) => ("manageServer.resourcePack.disabled", "Disabled"),
                    Some(false) => ("manageServer.resourcePack.prompt", "Prompt"),
                    None => ("manageServer.resourcePack.enabled", "Enabled"),
                };
                Narratable::cycle(label, crate::lang::get_or(key, fallback), rect, enabled)
            }
            _ => Narratable::button(label, rect, enabled),
        }
    }
    /// `OnlineServerEntry.getNarration`: the name, then its status.
    pub(super) fn server_narration(server: &ServerEntry, ping: Option<&Ping>) -> String {
        let t = |key: &str, args: &[&str]| crate::screen_narrator::translate(key, args);
        let mut parts = vec![t("narrator.select", &[&server.name])];
        match ping {
            Some(Ping::Ok {
                motd,
                players,
                player_list,
                ms,
                ..
            }) => {
                parts.push(t("multiplayer.status.online", &[]));
                parts.push(t("multiplayer.status.ping.narration", &[&ms.to_string()]));
                parts.push(t("multiplayer.status.motd.narration", &[&motd.plain()]));
                if let Some((online, max)) = players {
                    parts.push(t(
                        "multiplayer.status.player_count.narration",
                        &[&online.to_string(), &max.to_string()],
                    ));
                    let names: Vec<String> = player_list.iter().map(Text::plain).collect();
                    parts.push(names.join(", "));
                }
            }
            Some(Ping::Incompatible { motd, version, .. }) => {
                parts.push(t("multiplayer.status.incompatible", &[]));
                parts.push(t(
                    "multiplayer.status.version.narration",
                    &[&version.plain()],
                ));
                parts.push(t("multiplayer.status.motd.narration", &[&motd.plain()]));
            }
            Some(Ping::Failed(_) | Ping::Unresolved) => {
                parts.push(t("multiplayer.status.no_connection", &[]));
            }
            _ => parts.push(t("multiplayer.status.pinging", &[])),
        }
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        crate::widgets::join_for_narration(&parts)
    }

    /// `DirectJoinServerScreen.keyPressed`: Enter joins the typed address
    /// while the Join Server button is active. On the server list it is
    /// `ServerSelectionList.OnlineServerEntry.keyPressed`: Enter joins the
    /// selected server or LAN game, as a click on it does.
    pub fn confirm(&self) -> Outcome {
        match self {
            Self::Page(form) => form.confirm(),
            Self::Direct { address } if servers::is_valid_address(address) => Outcome::Connect {
                address: direct_address(address),
                lan: false,
                server_name: None,
            },
            Self::List {
                servers,
                selected,
                lan,
                ..
            } => match selected.and_then(|i| entry_address(servers, lan, i)) {
                Some((address, lan, server_name)) => Outcome::Connect {
                    address,
                    lan,
                    server_name,
                },
                None => Outcome::None,
            },
            _ => Outcome::None,
        }
    }
    /// Move the selected saved server one row, as its arrows do: the pad's way to them, since a
    /// click on a row lands at its centre. Whether there was one to move.
    pub fn move_selected(&mut self, down: bool, saves: &Path) -> bool {
        let Self::List {
            servers,
            selected,
            save_error,
            ..
        } = self
        else {
            return false;
        };
        let Some(k) = selected.filter(|k| *k < servers.len()) else {
            return false;
        };
        let to = if down { k + 1 } else { k.wrapping_sub(1) };
        if to < servers.len() {
            if swap_servers(saves, servers, k, to) {
                *selected = Some(to);
                *save_error = false;
            } else {
                *save_error = true;
            }
        }
        true
    }

    pub(super) fn click_body(
        &mut self,
        id: Option<u8>,
        x: f32,
        y: f32,
        size: (f32, f32),
        saves: &Path,
    ) -> Outcome {
        let (w, h) = size;
        if let Self::Page(form) = self {
            return form.click(id, x, y);
        }
        match (&mut *self, id) {
            (
                Self::List {
                    servers,
                    selected,
                    lan,
                    ..
                },
                Some(40),
            ) => {
                if let Some((address, lan, server_name)) =
                    selected.and_then(|i| entry_address(servers, lan, i))
                {
                    return Outcome::Connect {
                        address,
                        lan,
                        server_name,
                    };
                }
            }
            (Self::List { .. }, Some(41)) => {
                return Outcome::Open(Box::new(Self::direct()));
            }
            (Self::List { .. }, Some(47)) => return Outcome::Open(Box::new(Self::friend(false))),
            (Self::List { .. }, Some(42)) => {
                return Outcome::Open(Box::new(Self::add_server()));
            }
            (
                Self::List {
                    servers, selected, ..
                },
                Some(43),
            ) => {
                if let Some((i, s)) = selected.and_then(|i| servers.get(i).map(|s| (i, s.clone())))
                {
                    return Outcome::Open(Box::new(Self::Edit {
                        index: Some(i),
                        name: s.name,
                        address: s.ip,
                        focus: 0,
                        packs: s.accept_textures,
                        save_error: false,
                    }));
                }
            }
            (
                Self::List {
                    servers, selected, ..
                },
                Some(44),
            ) => {
                // JoinMultiplayerScreen's Delete asks first (ConfirmScreen).
                if let Some(name) = selected
                    .and_then(|i| servers.get(i))
                    .map(|s| s.name.clone())
                {
                    // The list stays shown until the confirmation opens.
                    return Outcome::Open(Box::new(Self::ConfirmDelete {
                        list: Box::new(self.clone()),
                        name,
                        lines: std::cell::Cell::new(1),
                    }));
                }
            }
            // deleteCallback: yes removes the server and clears the
            // selection; either answer returns to the list as it was.
            (Self::ConfirmDelete { list, .. }, Some(id @ (58 | 59))) => {
                let mut list = (**list).clone();
                if id == 58
                    && let Self::List {
                        servers, selected, ..
                    } = &mut list
                    && let Some(i) = *selected
                    && i < servers.len()
                {
                    let removed = servers.remove(i);
                    if save_servers(&servers_file(saves), servers) {
                        *selected = None;
                        if let Self::List { save_error, .. } = &mut list {
                            *save_error = false;
                        }
                    } else {
                        servers.insert(i, removed);
                        if let Self::List { save_error, .. } = &mut list {
                            *save_error = true;
                        }
                    }
                }
                return Outcome::Open(Box::new(list));
            }
            (Self::List { .. }, Some(45)) => return Outcome::Open(Box::new(Self::list(saves))),
            (Self::List { .. }, Some(46)) => return Outcome::Back,
            (
                Self::List {
                    servers,
                    selected,
                    save_error,
                    lan,
                    scroll,
                    held,
                    ..
                },
                None,
            ) => {
                let (w, h) = (w.ceil(), h.ceil());
                let games = lan.games().len();
                let (top, bottom, left) = list_area(w, h);
                let content = content_height(servers.len(), games);
                if scroll.press((x, y), left + ROW_WIDTH + 8.0, top, bottom, content) {
                    return Outcome::None;
                }
                let row = row_at(servers.len(), games, (x, y), (w, h), scroll.amount);
                // OnlineServerEntry.mouseClicked: the icon's right half joins,
                // its left quarters move the server up or down (and keep it
                // selected).
                if let Some(Row::Server(k)) = row {
                    let row_top = top + 2.0 - scroll.amount.trunc() + k as f32 * ROW_HEIGHT;
                    let (rx, ry) = ((x - left - 2.0).floor(), (y - row_top - 2.0).floor());
                    if over_right_half(rx, ry) {
                        *selected = Some(k);
                        return Outcome::Connect {
                            address: servers[k].ip.clone(),
                            lan: false,
                            server_name: Some(servers[k].name.clone()),
                        };
                    }
                    let to = if k > 0 && over_top_left(rx, ry) {
                        Some(k - 1)
                    } else if k + 1 < servers.len() && over_bottom_left(rx, ry) {
                        Some(k + 1)
                    } else {
                        None
                    };
                    if let Some(to) = to {
                        if swap_servers(saves, servers, k, to) {
                            *selected = Some(to);
                            *save_error = false;
                        } else {
                            *save_error = true;
                        }
                        return Outcome::None;
                    }
                }
                // Clicking a selected row again joins it; the LAN header
                // takes the click without anything to join.
                let index = match row {
                    Some(Row::Server(k)) => Some(k),
                    Some(Row::Lan(k)) => Some(servers.len() + k),
                    Some(Row::LanHeader) => {
                        *selected = None;
                        None
                    }
                    None => None,
                };
                if let Some(index) = index
                    && let Some((address, lan, server_name)) = entry_address(servers, lan, index)
                {
                    if *selected == Some(index) {
                        return Outcome::Connect {
                            address,
                            lan,
                            server_name,
                        };
                    }
                    *selected = Some(index);
                    // The press that selects a saved server can drag it.
                    if let Some(Row::Server(k)) = row {
                        *held = Some(Held {
                            row: k,
                            moved: false,
                            previous_servers: servers.clone(),
                            previous_selected: *selected,
                        });
                    }
                }
            }
            // CycleButton: Enabled, Disabled, Prompt, and round again.
            (Self::Edit { packs, .. }, Some(60)) => {
                *packs = match *packs {
                    Some(true) => Some(false),
                    Some(false) => None,
                    None => Some(true),
                }
            }
            (
                Self::Edit {
                    index,
                    name,
                    address,
                    packs,
                    save_error,
                    ..
                },
                Some(50),
            ) => {
                let saved = update_servers(&servers_file(saves), |mut list| {
                    let mut entry = ServerEntry::new(name.trim(), address.trim());
                    entry.accept_textures = *packs;
                    match index.and_then(|i| list.shown.get_mut(i)) {
                        Some(e) => {
                            e.name = entry.name;
                            e.ip = entry.ip;
                            e.accept_textures = entry.accept_textures;
                        }
                        None => list.add_shown(entry),
                    }
                    list.save()
                });
                if saved {
                    return Outcome::Open(Box::new(Self::list(saves)));
                }
                *save_error = true;
            }
            (
                Self::Friend {
                    from_title: true, ..
                },
                Some(57),
            ) => return Outcome::Back,
            (Self::Disconnected { back, .. }, Some(54)) => return back.outcome(saves),
            (Self::Edit { .. } | Self::Direct { .. } | Self::Friend { .. }, Some(51 | 53 | 57)) => {
                return Outcome::Open(Box::new(Self::list(saves)));
            }
            (Self::Disconnected { retry, .. }, Some(55)) => *retry = None,
            // ConfirmLinkScreen.confirmLink(this, bugReportLink, false).
            (
                Self::Disconnected {
                    bug_report: Some(url),
                    ..
                },
                Some(REPORT_TO_SERVER),
            ) => {
                return Outcome::Open(Box::new(Self::ConfirmLink {
                    url: url.clone(),
                    parent: Box::new(self.clone()),
                    buttons: std::cell::Cell::new([(0.0, 0.0); 3]),
                }));
            }
            // Blaze3D.openPath(report.getParent()).
            (
                Self::Disconnected {
                    report: Some(report),
                    ..
                },
                Some(OPEN_REPORT_DIR),
            ) => {
                if let Some(dir) = report.parent() {
                    return Outcome::OpenFolder(dir.to_owned());
                }
            }
            // ConfirmLinkScreen.confirmLinkNow's callback: yes opens the link, copy copies it,
            // and every answer returns to the screen that asked.
            (Self::ConfirmLink { url, parent, .. }, Some(id)) => match id {
                CONFIRM_LINK_YES => return Outcome::OpenUri(url.clone(), parent.clone()),
                CONFIRM_LINK_COPY => return Outcome::CopyText(url.clone(), parent.clone()),
                CONFIRM_LINK_NO => return Outcome::Open(parent.clone()),
                _ => {}
            },
            (Self::Direct { address }, Some(52)) => {
                let address = direct_address(address);
                remember_direct_join(saves, &address);
                return Outcome::Connect {
                    address,
                    lan: false,
                    server_name: None,
                };
            }
            (Self::Friend { code, relay, .. }, Some(56)) => {
                if crate::net::is_invite(code, false) {
                    crate::net::save_friends_relay(relay.trim());
                    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
                    return Outcome::Connect {
                        address: format!("{}{code}", crate::net::FRIEND),
                        lan: false,
                        server_name: None,
                    };
                }
            }
            (Self::Edit { .. } | Self::Friend { .. }, None) => {
                let boxes = if matches!(self, Self::Edit { .. }) {
                    [66.0, 106.0]
                } else {
                    [64.0, 105.0]
                };
                let (Self::Edit { focus, .. } | Self::Friend { focus, .. }) = self else {
                    unreachable!()
                };
                for (i, fy) in [(0u8, boxes[0]), (1, boxes[1])] {
                    if y >= fy && y < fy + 20.0 && (half(w) - 100.0..half(w) + 100.0).contains(&x) {
                        *focus = i;
                    }
                }
            }
            _ => {}
        }
        Outcome::None
    }

    /// The mouse wheel over the server list (`scrollRate`: half a row).
    /// Up or Down on the list (`AbstractSelectionList.nextEntry`): the next
    /// server or LAN game, the first (Down) or last (Up) with none selected, and
    /// none past the ends. With Shift a saved server swaps with its neighbour
    /// (`OnlineServerEntry.keyPressed`) and stays selected. False when the screen
    /// is not the list or has no entries.
    pub fn arrow(&mut self, up: bool, shift: bool, size: (f32, f32), saves: &Path) -> bool {
        let Self::List {
            servers,
            selected,
            save_error,
            lan,
            scroll,
            ..
        } = self
        else {
            return false;
        };
        let total = servers.len() + lan.games().len();
        if total == 0 {
            return false;
        }
        let next = match *selected {
            Some(k) if shift => {
                // A LAN game has no place to move to.
                let to = if up { k.checked_sub(1) } else { Some(k + 1) };
                match to.filter(|&to| k < servers.len() && to < servers.len()) {
                    Some(to) if swap_servers(saves, servers, k, to) => {
                        *save_error = false;
                        Some(to)
                    }
                    Some(_) => {
                        *save_error = true;
                        Some(k)
                    }
                    None => Some(k),
                }
            }
            Some(k) if up => Some(k.saturating_sub(1)),
            Some(k) => Some((k + 1).min(total - 1)),
            None if shift => None,
            None => Some(if up { total - 1 } else { 0 }),
        };
        *selected = next;
        if let Some(k) = next {
            // scrollToEntry: the row, with the LAN header between the servers
            // and the games, into view.
            let row = if k < servers.len() { k } else { k + 1 };
            let (top, bottom, _) = list_area(size.0.ceil(), size.1.ceil());
            let content = content_height(servers.len(), lan.games().len());
            let (row_top, view) = (2.0 + row as f32 * ROW_HEIGHT, bottom - top);
            if row_top < scroll.amount {
                scroll.amount = row_top;
            } else if row_top + ROW_HEIGHT > scroll.amount + view {
                scroll.amount = row_top + ROW_HEIGHT - view;
            }
            scroll.clamp(top, bottom, content);
        }
        true
    }
    pub fn wheel(&mut self, delta: f32, cursor: (f32, f32), size: (f32, f32)) {
        if let Self::List {
            servers,
            lan,
            scroll,
            ..
        } = self
        {
            let (top, bottom, _) = list_area(size.0.ceil(), size.1.ceil());
            if cursor.1 >= top && cursor.1 < bottom {
                let content = content_height(servers.len(), lan.games().len());
                scroll.wheel(delta, ROW_HEIGHT / 2.0, top, bottom, content);
            }
        }
    }
    /// The pointer moved: a held scrollbar follows it, and a held server
    /// moves to the saved server's row under the pointer, the others closing
    /// up behind it; it stays selected.
    pub fn drag(&mut self, y: f32, size: (f32, f32)) {
        if let Self::List {
            servers,
            selected,
            lan,
            scroll,
            held,
            ..
        } = self
        {
            let (w, h) = (size.0.ceil(), size.1.ceil());
            let (top, bottom, left) = list_area(w, h);
            let games = lan.games().len();
            scroll.drag(y, top, bottom, content_height(servers.len(), games));
            if let Some(held) = held
                && let Some(Row::Server(to)) =
                    row_at(servers.len(), games, (left + 1.0, y), (w, h), scroll.amount)
                && to != held.row
            {
                let server = servers.remove(held.row);
                servers.insert(to, server);
                held.row = to;
                held.moved = true;
                *selected = Some(to);
            }
        }
    }
    /// The button was released: a server that was dragged somewhere else is
    /// saved there.
    pub fn release(&mut self, saves: &Path) {
        if let Self::List {
            servers,
            selected,
            scroll,
            held,
            save_error,
            ..
        } = self
        {
            scroll.release();
            if let Some(held) = held.take().filter(|h| h.moved) {
                if !save_servers(&servers_file(saves), servers) {
                    *servers = held.previous_servers;
                    *selected = held.previous_selected;
                    *save_error = true;
                } else {
                    *save_error = false;
                }
            }
        }
    }
    /// The focused box, in GUI pixels: name at 66, address at 106
    /// (`ManageServerScreen`), direct address at 116, friend fields at 64 and 105.
    pub fn focused_box(&self, (w, _h): (f32, f32)) -> Option<[f32; 4]> {
        let y = match self {
            Self::Edit { focus: 0, .. } => 66.0,
            Self::Edit { focus: 1, .. } => 106.0,
            Self::Edit { .. } => return None,
            Self::Direct { .. } => 116.0,
            Self::Friend { focus: 0, .. } => 64.0,
            Self::Friend { focus: 1, .. } => 105.0,
            Self::Friend { .. } => return None,
            Self::Page(form) => return form.focused_box(),
            _ => return None,
        };
        Some([(w / 2.0).floor() - 100.0, y, 200.0, 20.0])
    }
    pub(super) fn focused_field(&mut self) -> Option<&mut String> {
        match self {
            Self::Edit {
                name,
                address,
                focus,
                ..
            } => match *focus {
                0 => Some(name),
                1 => Some(address),
                // A button has the focus.
                _ => None,
            },
            Self::Direct { address } => Some(address),
            Self::Friend {
                code, relay, focus, ..
            } => match *focus {
                0 => Some(code),
                1 => Some(relay),
                _ => None,
            },
            _ => None,
        }
    }
    /// Whether a press off the buttons may land on one of its text fields.
    pub fn has_fields(&self) -> bool {
        matches!(
            self,
            Self::Edit { .. } | Self::Friend { .. } | Self::Page(_)
        )
    }
    /// Join a friend, with the relay the player set before.
    pub fn friend(from_title: bool) -> Self {
        Self::Friend {
            from_title,
            code: String::new(),
            relay: crate::net::friends_relay_setting().unwrap_or_default(),
            focus: 0,
        }
    }
    /// Auto-reconnect's attempt, once its countdown is over.
    pub fn due_retry(&mut self) -> Option<horizon_hooks::Reconnect> {
        let Self::Disconnected { retry, .. } = self else {
            return None;
        };
        if !retry.as_ref()?.due(std::time::Instant::now()) {
            return None;
        }
        retry.take()
    }
    /// `ServerSelectionList.updateNetworkServers`' narration: for each LAN
    /// world found since the last call whose row is in the list's view,
    /// `multiplayer.lan.server_found` with its `getServerNarration`.
    pub fn lan_found_narrations(&self, (w, h): (f32, f32)) -> Vec<Text> {
        let Self::List {
            servers,
            lan,
            scroll,
            ..
        } = self
        else {
            return Vec::new();
        };
        let found = lan.take_found();
        if found.is_empty() {
            return Vec::new();
        }
        let (top, bottom, _) = list_area(w.ceil(), h.ceil());
        let mut scroll = *scroll;
        scroll.clamp(
            top,
            bottom,
            content_height(servers.len(), lan.games().len()),
        );
        found
            .into_iter()
            .filter(|(k, _)| {
                // getRowTop / getRowBottom of the entry after the servers and
                // the LAN header.
                let row = (servers.len() + 1 + k) as f32;
                let row_top = top + 2.0 - scroll.amount.trunc() + row * ROW_HEIGHT;
                row_top + ROW_HEIGHT >= top && row_top <= bottom
            })
            .map(|(_, game)| {
                Text::translate("multiplayer.lan.server_found", &[lan_narration(&game.motd)])
            })
            .collect()
    }
    /// The focused text field, its id and maximum length (copy and paste).
    pub fn focused_text(&mut self) -> Option<(crate::clipboard::FieldId, &mut String, usize)> {
        if let Self::Page(form) = self {
            return form.focused_text();
        }
        let id = match self {
            Self::Edit { focus: 0, .. } => SERVER_NAME,
            Self::Edit { .. } => SERVER_ADDRESS,
            Self::Direct { .. } => SERVER_DIRECT,
            Self::Friend { focus: 0, .. } => FRIEND_CODE,
            Self::Friend { .. } => FRIEND_RELAY,
            _ => return None,
        };
        let max = self.max_length();
        self.focused_field().map(|f| (id, f, max))
    }
    /// Invite codes with IPv6 and a relay run past a server address's 128.
    pub(super) fn max_length(&self) -> usize {
        if matches!(self, Self::Friend { .. }) {
            256
        } else {
            128
        }
    }
    /// Tab (`reverse`: Shift+Tab) through the focus order of `ManageServerScreen`
    /// and the friend screen: the text fields, then the enabled `buttons`, then
    /// round to the first field. `button` is the focused button, if any; a field
    /// has the focus (`focus` below 2) only while no button does.
    pub fn tab_dir(&mut self, reverse: bool, buttons: &[u8], button: &mut Option<u8>) {
        if let Self::Page(form) = self {
            return form.tab_dir(reverse, buttons, button);
        }
        let (Self::Edit { focus, .. } | Self::Friend { focus, .. }) = self else {
            return;
        };
        let stops = 2 + buttons.len();
        let at = match *button {
            Some(id) => buttons.iter().position(|&b| b == id).map(|i| 2 + i),
            None => Some(usize::from(*focus).min(1)),
        }
        .unwrap_or(0);
        let next = if reverse {
            (at + stops - 1) % stops
        } else {
            (at + 1) % stops
        };
        if next < 2 {
            *focus = next as u8;
            *button = None;
        } else {
            *focus = 2;
            *button = Some(buttons[next - 2]);
        }
    }
    /// Escape: out of the list (`Back`), or back to it (`Open`).
    pub fn escape(&self, saves: &Path) -> Outcome {
        match self {
            Self::List { .. }
            | Self::Page(_)
            | Self::Friend {
                from_title: true, ..
            } => Outcome::Back,
            // Where its button leads.
            Self::Disconnected { back, .. } => back.outcome(saves),
            // ConfirmScreen.keyPressed: Escape answers no.
            Self::ConfirmDelete { list, .. } => Outcome::Open(list.clone()),
            Self::ConfirmLink { parent, .. } => Outcome::Open(parent.clone()),
            _ => Outcome::Open(Box::new(Self::list(saves))),
        }
    }
}
