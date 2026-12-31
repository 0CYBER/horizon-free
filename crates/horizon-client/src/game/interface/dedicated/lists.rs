// Included in dedicated/mod.rs to preserve its existing module scope.

/// The event a change of a list is (`operators_added`, `bans_removed`...), and the entry it is about.
fn listed<E>(list: &str, change: Change<E>) -> (String, E) {
    match change {
        Change::Added(e) => (format!("{list}_added"), e),
        Change::Removed(e) => (format!("{list}_removed"), e),
    }
}

/// What a ban says besides who it is for: the reason and the source, and when it ends (milliseconds, or none).
fn ban_fields<T>(ban: &BanEntry<T>) -> serde_json::Value {
    serde_json::json!({ "reason": ban.reason, "source": ban.source, "expires": ban.expires })
}

/// The operator, whitelist and ban lists (DedicatedPlayerList), shared with
/// the connection threads that check logins, and the server's own switches
/// that an operator's command changes.
pub(super) struct Lists {
    pub ops: OpList,
    pub white: WhiteList,
    pub bans: BanList,
    pub ip_bans: IpBanList,
    pub use_whitelist: bool,
    pub enforce_whitelist: bool,
    /// `op-permission-level`: what `/op` grants (operatorUserPermissions).
    pub op_level: i32,
    /// `MinecraftServer.playerIdleTimeout`: the minutes of idleness after
    /// which a player is kicked, `player-idle-timeout` at the start and
    /// `/setidletimeout` after it.
    pub player_idle_timeout: i32,
    /// `/stop` (MinecraftServer.halt): the server loop ends after this tick.
    pub stop: bool,
    /// `MinecraftServer.isAutoSave`: all of Horizon's server levels share this save flag.
    pub autosave: bool,
    /// UUID prefixes (lower case, with dashes) that pass the whitelist: `whitelist-bypass.txt`.
    pub whitelist_bypass: Vec<String>,
}

/// The lines of `whitelist-bypass.txt`: one UUID prefix each, e.g. `00000000-0000-0000-0009-` for Floodgate's
/// Bedrock players. `#` starts a comment. A prefix has to be a dashed UUID start of at least 8 characters, so
/// a typo can't open the whitelist to everybody.
fn parse_whitelist_bypass(text: &str) -> std::result::Result<Vec<String>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line
            .split('#')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if line.is_empty() {
            continue;
        }
        if line.len() < 8
            || line.len() > 36
            || !line.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        {
            return Err(format!(
                "whitelist-bypass.txt line {}: {line:?} is not a UUID prefix",
                n + 1
            ));
        }
        out.push(line);
    }
    Ok(out)
}
impl Lists {
    /// `BanPlayerCommands.banPlayers` for one player, banned by `source` (`getTextName`): whether they
    /// are banned now. One banned already (`isBanned`) is left as they are, their first reason kept.
    pub(in crate::game) fn ban(
        &mut self,
        user: &NameAndId,
        source: &str,
        reason: Option<String>,
    ) -> bool {
        !self.bans.contains(user)
            && self.bans.add(BanEntry::new(
                user.clone(),
                Some(source.to_owned()),
                None,
                reason,
            ))
    }

    /// The console's `/ban-ip` (`BanIpCommands.banIp`): whether the address is banned now. One banned
    /// already (`isBanned`) is left as it is.
    fn ban_ip(&mut self, ip: &str, reason: Option<String>) -> bool {
        let ip = ip.to_owned();
        !self.ip_bans.contains(&ip)
            && self
                .ip_bans
                .add(BanEntry::new(ip, Some("Server".into()), None, reason))
    }

    fn load() -> Result<Self> {
        let mut l = Self {
            ops: OpList::new("ops.json"),
            white: WhiteList::new("whitelist.json"),
            bans: BanList::new("banned-players.json"),
            ip_bans: IpBanList::new("banned-ips.json"),
            use_whitelist: false,
            enforce_whitelist: false,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
            whitelist_bypass: Vec::new(),
        };
        // Horizon only: players from a proxy's Bedrock bridge (Floodgate) are never on whitelist.json.
        if let Ok(text) = std::fs::read_to_string("whitelist-bypass.txt") {
            match parse_whitelist_bypass(&text) {
                Ok(prefixes) => {
                    log(
                        "INFO",
                        &format!(
                            "whitelist-bypass.txt: {} UUID prefix(es) skip the whitelist",
                            prefixes.len()
                        ),
                    );
                    l.whitelist_bypass = prefixes;
                }
                Err(e) => log("ERROR", &format!("{e}; the file is ignored")),
            }
        }
        // Each list tells the event stream what changes in it, as vanilla's tell their `NotificationService`.
        l.ops.watch(|change| {
            let (kind, e) = listed("operators", change);
            events::record(
                &kind,
                &e.user.name,
                e.user.id,
                serde_json::json!({ "level": e.level, "bypassesPlayerLimit": e.bypasses_player_limit }),
            );
        });
        l.white.watch(|change| {
            let (kind, e) = listed("allowlist", change);
            events::record(&kind, &e.user.name, e.user.id, serde_json::json!({}));
        });
        l.bans.watch(|change| {
            let added = matches!(change, Change::Added(_));
            let (kind, e) = listed("bans", change);
            events::record(&kind, &e.user.name, e.user.id, ban_fields(&e));
            crate::game::native_ban_changes::queue(
                mod_api::BanListKind::Players,
                added,
                crate::game::native_server_bans::player_record(&e),
            );
        });
        l.ip_bans.watch(|change| {
            let added = matches!(change, Change::Added(_));
            let (kind, e) = listed("ip_bans", change);
            let mut fields = ban_fields(&e);
            fields["ip"] = e.user.clone().into();
            events::record_server(&kind, fields);
            crate::game::native_ban_changes::queue(
                mod_api::BanListKind::Ips,
                added,
                crate::game::native_server_bans::ip_record(&e),
            );
        });
        horizon_server_files::user_lists::load_dedicated_lists(
            &mut l.bans,
            &mut l.ip_bans,
            &mut l.ops,
            &mut l.white,
            |message| log("WARN", message),
        )?;
        Ok(l)
    }
    /// PlayerList.isWhiteListed.
    fn whitelisted(&self, user: &NameAndId) -> bool {
        !self.use_whitelist
            || self.ops.contains(user)
            || self.white.contains(user)
            || self.bypasses_whitelist(user.id)
    }
    /// Whether `user` counts as listed for the enforce-whitelist kick: on the
    /// whitelist file, or admitted through a bypass prefix (the same exception
    /// login makes in `whitelisted`). Operators are not spared here, as vanilla.
    fn listed_for_kick(&self, user: &NameAndId) -> bool {
        self.white.contains(user) || self.bypasses_whitelist(user.id)
    }
    fn bypasses_whitelist(&self, id: u128) -> bool {
        let id = horizon_protocol::crypto::uuid_string(id);
        self.whitelist_bypass
            .iter()
            .any(|p| id.starts_with(p.as_str()))
    }
    /// PlayerList.canPlayerLogin before the player count.
    #[cfg(test)]
    pub(crate) fn can_login(
        &mut self,
        address: std::net::SocketAddr,
        user: &NameAndId,
    ) -> Option<Tag> {
        self.login_refusal(address, user).map(|(text, _)| text)
    }

    /// PlayerList.canPlayerLogin before the player count: vanilla's text, and the ban when a ban
    /// refused the login (`player_login_refused` may change its text).
    fn login_refusal(
        &mut self,
        address: std::net::SocketAddr,
        user: &NameAndId,
    ) -> Option<(Tag, Option<ban_screen::Ban>)> {
        if self.bans.contains(user)
            && let Some(ban) = self.bans.get(user).cloned()
        {
            return Some((ban_message(&ban), Some(ban_screen::Ban::Player(ban))));
        }
        if !self.whitelisted(user) {
            return Some((
                translatable("multiplayer.disconnect.not_whitelisted", &[]),
                None,
            ));
        }
        if let Some(ban) = ip_ban(&mut self.ip_bans, address.ip()) {
            let mut reason = translatable_tag(
                "multiplayer.disconnect.banned_ip.reason",
                vec![ban_reason(&ban.reason)],
            );
            if let Some(expires) = ban.expires {
                append(
                    &mut reason,
                    translatable_tag(
                        "multiplayer.disconnect.banned_ip.expiration",
                        vec![Tag::String(JavaString::from(
                            format_ban_date(expires).as_str(),
                        ))],
                    ),
                );
            }
            return Some((reason, Some(ban_screen::Ban::Ip(ban))));
        }
        None
    }
}

/// The `banned-ips.json` keys that ban `ip`: its own text and other spellings of the same address, as
/// a file written by vanilla has them (Java writes `::1` as `0:0:0:0:0:0:0:1`) or an IPv4 address in
/// its `::ffff:` form. Keys that are not addresses never match.
pub(super) fn ip_ban_keys<'a>(
    keys: impl IntoIterator<Item = &'a str>,
    ip: std::net::IpAddr,
) -> impl Iterator<Item = &'a str> {
    let ip = ip.to_canonical();
    keys.into_iter().filter(move |key| {
        key.parse::<std::net::IpAddr>()
            .is_ok_and(|k| k.to_canonical() == ip)
    })
}

/// The ban in force on `ip`, whichever spelling its entry has: of several, the longest (one for
/// good first). `get` drops the ended ones on the way, so one of them never hides another.
pub(super) fn ip_ban(ip_bans: &mut IpBanList, ip: std::net::IpAddr) -> Option<BanEntry<String>> {
    let keys: Vec<String> = {
        let entries = ip_bans.entries();
        ip_ban_keys(entries.iter().map(|e| e.user.as_str()), ip)
            .map(str::to_owned)
            .collect()
    };
    keys.iter()
        .filter_map(|key| ip_bans.get(key).cloned())
        .max_by_key(|ban| (ban.expires.is_none(), ban.expires))
}

/// What a banned player is told: `multiplayer.disconnect.banned.reason` and, for a ban that ends,
/// `multiplayer.disconnect.banned.expiration` (PlayerList.canPlayerLogin).
pub(super) fn ban_message(ban: &BanEntry<NameAndId>) -> Tag {
    let mut reason = translatable_tag(
        "multiplayer.disconnect.banned.reason",
        vec![ban_reason(&ban.reason)],
    );
    if let Some(expires) = ban.expires {
        append(
            &mut reason,
            translatable_tag(
                "multiplayer.disconnect.banned.expiration",
                vec![Tag::String(JavaString::from(
                    format_ban_date(expires).as_str(),
                ))],
            ),
        );
    }
    reason
}
/// BanListEntry.getReasonMessage.
fn ban_reason(reason: &Option<String>) -> Tag {
    match reason {
        Some(r) => Tag::String(JavaString::from(r.as_str())),
        None => translatable("multiplayer.disconnect.banned.reason.default", &[]),
    }
}
fn translatable_tag(key: &str, args: Vec<Tag>) -> Tag {
    Tag::compound([
        ("translate", Tag::String(JavaString::from(key))),
        ("with", Tag::List(args)),
    ])
}
/// MutableComponent.append.
fn append(to: &mut Tag, sibling: Tag) {
    if let Tag::Compound(map) = to {
        let extra = map
            .entry(JavaString::from("extra"))
            .or_insert_with(|| Tag::List(Vec::new()));
        if let Tag::List(items) = extra {
            items.push(sibling);
        }
    }
}

/// `BanIpCommands.banIp`'s `commands.banip.info`: the count of affected players and
/// `EntitySelector.joinNames` of them (their `Player.getDisplayName`, a gray ", " between
/// them). None when no one is affected, as vanilla sends no line then.
fn ban_ip_info(names: &[Text]) -> Option<Text> {
    if names.is_empty() {
        return None;
    }
    Some(Text::translate(
        "commands.banip.info",
        &[
            Text::literal(names.len().to_string()),
            horizon_client::scoreboard_cmd::format_list(names.to_vec()),
        ],
    ))
}

/// `MinecraftServer.setAutoSave`: enable or disable periodic saves and report whether it changed.
pub(super) fn set_auto_save(lists: &Mutex<Lists>, enabled: bool) -> bool {
    let mut l = lists.lock().unwrap();
    let changed = l.autosave != enabled;
    l.autosave = enabled;
    changed
}
