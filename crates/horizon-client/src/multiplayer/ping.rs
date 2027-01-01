//! Server status pinging, favicon decoding, and `servers.dat` persistence helpers.
use super::*;

impl Ping {
    /// ServerStatusPinger.formatPlayerCount: dark grey with grey numbers,
    /// or `multiplayer.status.unknown` without a player count.
    pub fn player_count(players: Option<(i64, i64)>) -> Text {
        match players {
            Some((online, max)) => Text::translate(
                "multiplayer.status.player_count",
                &[
                    Text::colored(online.to_string(), GRAY),
                    Text::colored(max.to_string(), GRAY),
                ],
            ),
            None => Text::translate("multiplayer.status.unknown", &[]),
        }
        .with_color(DARK_GRAY)
    }
}
fn is_nil_uuid(id: &str) -> bool {
    id == "00000000-0000-0000-0000-000000000000"
}
/// ServerStatusPinger: each sample name as a literal line (its `§` codes
/// styled as the font does), then `multiplayer.status.and_more` for the
/// players the sample leaves out.
pub(super) fn player_list(players: &serde_json::Value, online: i64) -> Vec<Text> {
    let Some(sample) = players["sample"].as_array().filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let mut lines: Vec<Text> = sample
        .iter()
        .map(|p| {
            let name = p["name"].as_str().unwrap_or_default();
            // MinecraftServer.ANONYMOUS_PLAYER_PROFILE: who turned "Allow Server Listings" off.
            if name == "Anonymous Player" && p["id"].as_str().is_some_and(is_nil_uuid) {
                return Text::translate("multiplayer.status.anonymous_player", &[]);
            }
            Text::literal(name).resolve_legacy()
        })
        .collect();
    let shown = sample.len() as i64;
    if shown < online {
        lines.push(Text::translate(
            "multiplayer.status.and_more",
            &[Text::literal((online - shown).to_string())],
        ));
    }
    lines
}

/// Pings the saved servers before their list is opened, so it opens with their answers.
pub(crate) fn prefetch_pings(saves: &Path) -> Pings {
    let file = servers_file(saves);
    let pings = Pings::default();
    ping_all(&servers::load(&file), &pings, &Icons::default(), &file);
    pings
}

/// The server list, beside `saves/`; with `--player-dir`, the player's own.
pub fn servers_file(saves: &Path) -> PathBuf {
    servers_file_of(crate::logging::player_dir_override(), saves)
}

/// [`servers_file`] for a given `--player-dir`.
pub(super) fn servers_file_of(player: Option<&Path>, saves: &Path) -> PathBuf {
    if let Some(player) = player {
        return player.join("servers.dat");
    }
    saves
        .parent()
        .map_or_else(|| PathBuf::from("servers.dat"), |p| p.join("servers.dat"))
}
/// `ServerData.validateIcon`: any PNG up to 1024x1024 is kept in
/// servers.dat. Drawing still needs 64x64 (`FaviconTexture.upload`).
pub(super) fn decode_icon(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    // Check the server's dimensions before the PNG reader sizes its pixel buffer.
    let (w, h) = crate::hud::png_bytes_size(png)?;
    if w > 1024 || h > 1024 {
        return None;
    }
    crate::hud::decode_bytes(png).ok()
}
/// `FaviconTexture.upload`: only a 64x64 icon is drawn.
pub(super) fn icon_pixels((w, h, pixels): (u32, u32, Vec<u8>)) -> Option<Arc<Vec<u8>>> {
    (w == 64 && h == 64).then(|| Arc::new(pixels))
}
/// `ServerStatus.Favicon.CODEC`: a base64 PNG behind the data URL prefix.
pub(super) fn favicon_bytes(json: &serde_json::Value) -> Option<Vec<u8>> {
    let url = json["favicon"].as_str()?;
    let base64 = url
        .strip_prefix("data:image/png;base64,")?
        .replace('\n', "");
    crate::skins::base64_decode(&base64)
}
pub(super) fn ping_all(servers: &[ServerEntry], pings: &Pings, icons: &Icons, file: &Path) {
    let offline = crate::desktop::agent_session();
    for s in servers {
        let address = s.ip.clone();
        let saved = s.icon.clone();
        if let Some(pixels) = saved
            .as_deref()
            .and_then(crate::skins::base64_decode)
            .and_then(|png| decode_icon(&png))
            .and_then(icon_pixels)
        {
            icons.lock().unwrap().insert(address.clone(), pixels);
        }
        if offline {
            continue;
        }
        pings.lock().unwrap().insert(address.clone(), Ping::Pinging);
        let (pings, icons, file) = (pings.clone(), icons.clone(), file.to_owned());
        let _ = std::thread::Builder::new()
            .name("horizon-ping".into())
            .spawn(move || {
                let result = match crate::net::ping(&address, Duration::from_secs(5)) {
                    Ok((json, ms)) => {
                        let motd = crate::component::to_text(&json["description"], &mut |s| {
                            Text::literal(s)
                        });
                        let players = json["players"].as_object().map(|p| {
                            (
                                p.get("online").and_then(|n| n.as_i64()).unwrap_or(0),
                                p.get("max").and_then(|n| n.as_i64()).unwrap_or(0),
                            )
                        });
                        let player_list = players
                            .map(|(online, _)| player_list(&json["players"], online))
                            .unwrap_or_default();
                        let version = json["version"]["name"].as_str().unwrap_or("?").to_owned();
                        // ServerStatus.version absent: `multiplayer.status.old`
                        // and protocol 0.
                        let protocol = json["version"]["protocol"].as_i64().unwrap_or(0);
                        let version_text = if json["version"].is_object() {
                            Text::literal(version.clone())
                        } else {
                            Text::translate("multiplayer.status.old", &[])
                        };
                        // A new favicon replaces the saved one (an invalid one
                        // clears it) and servers.dat is saved again.
                        if let Some(png) = favicon_bytes(&json) {
                            let decoded = decode_icon(&png);
                            let icon = decoded.as_ref().map(|_| crate::lan::base64(&png));
                            match decoded.and_then(icon_pixels) {
                                Some(p) => icons.lock().unwrap().insert(address.clone(), p),
                                None => icons.lock().unwrap().remove(&address),
                            };
                            if icon != saved {
                                save_icon(&file, &address, icon);
                            }
                        }
                        // OnlineServerEntry: SUCCESSFUL only for this game's protocol.
                        let joinable = protocol == i64::from(horizon_protocol::PROTOCOL_VERSION)
                            || (crate::net::older_servers_enabled()
                                && i32::try_from(protocol)
                                    .ok()
                                    .and_then(
                                        horizon_protocol::adapter::ServerVersion::from_protocol,
                                    )
                                    .is_some());
                        if joinable {
                            Ping::Ok {
                                motd,
                                players,
                                player_list,
                                ms,
                                version,
                            }
                        } else {
                            Ping::Incompatible {
                                motd,
                                players,
                                player_list,
                                version: version_text,
                            }
                        }
                    }
                    // ServerStatusPinger.pingServer: an empty resolution calls
                    // onPingFailed and attempts no connection, so no legacy ping.
                    Err(e) if e.is_unknown_host() => Ping::Unresolved,
                    // ClientStatusPacketListener.onDisconnect without a
                    // status: pingLegacyServer.
                    Err(e) => match crate::net::ping_legacy(&address, Duration::from_secs(5)) {
                        Ok(legacy) => Ping::Incompatible {
                            motd: Text::literal(legacy.motd),
                            players: Some((
                                i64::from(legacy.players),
                                i64::from(legacy.max_players),
                            )),
                            player_list: Vec::new(),
                            version: Text::literal(legacy.version),
                        },
                        Err(_) => Ping::Failed(e.to_string()),
                    },
                };
                pings.lock().unwrap().insert(address, result);
            });
    }
}

pub(super) fn save_failure_message() -> String {
    crate::lang::get_or(
        "horizon.multiplayer.save_failed",
        "Couldn't read or save the server list",
    )
}

/// Save the list after a move or delete, keeping the icons pings stored in
/// servers.dat since it was loaded, and the Code of Conduct accepted on a server.
pub(super) fn save_servers(file: &Path, servers: &mut [ServerEntry]) -> bool {
    update_servers(file, |saved| {
        for entry in servers.iter_mut() {
            if let Some(s) = saved.shown.iter().find(|s| s.ip == entry.ip) {
                entry.icon.clone_from(&s.icon);
                entry.accepted_code_of_conduct = s.accepted_code_of_conduct;
            }
        }
        saved.save_shown(servers)
    })
}

pub(super) fn swap_servers(
    saves: &Path,
    servers: &mut [ServerEntry],
    from: usize,
    to: usize,
) -> bool {
    servers.swap(from, to);
    if save_servers(&servers_file(saves), servers) {
        return true;
    }
    servers.swap(from, to);
    false
}
/// Store `icon` on the entries for `address` (OnlineServerEntry.updateServerList).
pub(super) fn save_icon(file: &Path, address: &str, icon: Option<String>) {
    update_servers(file, |mut list| {
        let mut changed = false;
        for entry in list
            .shown
            .iter_mut()
            .filter(|e| e.ip == address && e.icon != icon)
        {
            entry.icon.clone_from(&icon);
            changed = true;
        }
        if changed {
            list.save()?;
        }
        Ok(())
    });
}

/// `ServerList.saveSingleServer`, behind `handleServerData`: the joined
/// server's entry — the first shown entry whose name and address match the
/// joined row's (`ServerList.set`), else the first hidden one — takes the
/// packet's icon when `ServerData.validateIcon` keeps it. Vanilla maps the
/// packet's icon bytes through `validateIcon` with `Optional.map`, whose
/// result is empty when validation returns null, so an icon validation
/// refuses (like a packet with no icon) leaves the stored one untouched.
/// `server_name` is the joined row's name; without
/// one (a direct join) the address alone matches, as the pack setting's
/// save does. The packet's MOTD is not saved: `ServerData.write` keeps no
/// MOTD in `servers.dat`.
pub fn save_server_icon(
    saves: &Path,
    address: &str,
    server_name: Option<&str>,
    png: Option<&[u8]>,
) {
    let Some(png) = png.filter(|png| decode_icon(png).is_some()) else {
        return;
    };
    let icon = crate::lan::base64(png);
    let file = servers_file(saves);
    update_servers(&file, |mut list| {
        if let Some(entry) =
            list.shown.iter_mut().chain(&mut list.hidden).find(|entry| {
                entry.ip == address && server_name.is_none_or(|name| entry.name == name)
            })
            && entry.icon.as_deref() != Some(icon.as_str())
        {
            entry.icon = Some(icon);
            list.save()?;
        }
        Ok(())
    });
}

/// The address, kind and saved name of list row `index`: saved servers, then
/// discovered LAN games (which have no saved row to answer for).
pub(super) fn entry_address(
    servers: &[ServerEntry],
    lan: &Scanner,
    index: usize,
) -> Option<(String, bool, Option<String>)> {
    match servers.get(index) {
        Some(s) => Some((s.ip.clone(), false, Some(s.name.clone()))),
        None => lan
            .games()
            .into_iter()
            .nth(index - servers.len())
            // A LAN game joins its sender's IP and announced port, never the
            // listed text as a host name. One that names no port passes its
            // listed text, which the LAN connection refuses as an invalid address.
            .map(|g| (g.join.map_or(g.address, |a| a.to_string()), true, None)),
    }
}

/// The Server Resource Packs button's label: `CommonComponents.optionNameValue`.
pub(super) fn pack_setting_label(packs: Option<bool>) -> String {
    let (key, fallback) = match packs {
        Some(true) => ("manageServer.resourcePack.enabled", "Enabled"),
        Some(false) => ("manageServer.resourcePack.disabled", "Disabled"),
        None => ("manageServer.resourcePack.prompt", "Prompt"),
    };
    let name = crate::lang::get_or("manageServer.resourcePack", "Server Resource Packs");
    crate::lang::get_or("options.generic_value", "%s: %s")
        .replacen("%s", &name, 1)
        .replacen("%s", &crate::lang::get_or(key, fallback), 1)
}

/// `JoinMultiplayerScreen.directJoinCallback`: an address no entry has, shown
/// or hidden (`ServerList.get`), gets a hidden one named
/// `selectServer.defaultName`, which keeps the server's resource pack and Code
/// of Conduct answers. A friend's invite gets none.
pub fn remember_direct_join(saves: &Path, address: &str) {
    if address.starts_with(crate::net::FRIEND) {
        return;
    }
    let file = servers_file(saves);
    update_servers(&file, |list| {
        if list
            .shown
            .iter()
            .chain(&list.hidden)
            .any(|s| s.ip == address)
        {
            return Ok(());
        }
        let name = crate::lang::get_or("selectServer.defaultName", "Minecraft Server");
        list.add_hidden(ServerEntry::new(&name, address))
    });
}

/// Direct Connection's address; a full invite code pasted there joins the
/// friend (a short relay code could be a host name, so it needs Join a Friend).
pub(crate) fn direct_address(address: &str) -> String {
    let code: String = address.chars().filter(|c| !c.is_whitespace()).collect();
    if crate::net::is_invite(&code, true) {
        format!("{}{code}", crate::net::FRIEND)
    } else {
        address.trim().to_owned()
    }
}
