//! Disconnect reasons, JSON chat text extraction, friend invite helpers, and language loading.
use super::*;

/// Whether `code` is an invite code; with `full`, only a full one (a short
/// relay code could also be a host name). Without a resolver nothing is one.
pub fn is_invite(code: &str, full: bool) -> bool {
    horizon_hooks::engine::tunnel().is_some_and(|r| r.is_code(code, full))
}

/// Whether an invite code can be joined: a resolver is registered (horizon-official registers
/// horizon-friends'). The title screen's Friends icon, which opens Join a Friend, is inactive
/// without one, as the pause menu's is without a page to share from.
pub fn joins_friends() -> bool {
    #[cfg(test)]
    if JOINS_FRIENDS_IN_TEST.get() {
        return true;
    }
    horizon_hooks::engine::tunnel().is_some()
}
#[cfg(test)]
thread_local! {
    /// A test's stand-in for a registered resolver: the registry is the process's and sealed.
    pub(crate) static JOINS_FRIENDS_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// An address as players and logs see it: a friend's invite code stays
/// out of it (its secret is in there).
pub fn shown_address(address: &str) -> String {
    match address.strip_prefix(FRIEND) {
        Some(code) => match horizon_hooks::engine::tunnel().and_then(|r| r.nameplate(code)) {
            Some(nameplate) => format!("Friend's world ({nameplate}-****)"),
            None => "Friend's world".to_owned(),
        },
        None => address.to_owned(),
    }
}

/// A disconnect reason as the log keeps it. The player sees the address they typed in the
/// "invalid address" refusal; the log, which a bug report carries, gets `<server>` instead.
pub fn logged_reason(reason: &str, key: Option<&str>) -> String {
    match key {
        Some("horizon.multiplayer.invalid_address") => "Invalid server address: <server>".into(),
        _ => reason.to_owned(),
    }
}

/// The relay the player set (`friendsRelay` in horizon.txt, beside
/// options.txt), else the resolver's (`HORIZON_RELAY_URL`). None by default.
pub fn friends_relay_setting() -> Option<String> {
    let dir = std::env::current_dir().ok()?;
    crate::ui_theme::preference(&dir, "friendsRelay")
        .filter(|r| !r.is_empty())
        .or_else(|| horizon_hooks::engine::tunnel().and_then(|r| r.relay_from_env()))
}
/// Remember the relay typed on Join a friend (empty forgets it).
pub fn save_friends_relay(relay: &str) {
    if let Ok(dir) = std::env::current_dir() {
        crate::ui_theme::set_preference(&dir, "friendsRelay", (!relay.is_empty()).then_some(relay));
    }
}

/// Reach the friend's world from the code (directly, or through a relay)
/// and open the tunnel: the loopback address to connect to, and the token to send on it first.
/// Without a resolver (a build without Play with Friends) the address is refused, never retried.
pub(super) fn join_friend(
    code: &str,
    lang: &Language,
    send: &ingress::Producer<Event>,
) -> Result<(String, u16, Vec<u8>), Reason> {
    let Some(resolver) = horizon_hooks::engine::tunnel() else {
        return Err(Reason::keyed_arg(
            "horizon.multiplayer.invalid_address",
            lang,
            &shown_address(&format!("{FRIEND}{code}")),
        ));
    };
    let mut progress = |p: tunnel::Progress| {
        let key = match p {
            tunnel::Progress::Finding => "horizon.multiplayer.finding_friend",
            tunnel::Progress::Connected { direct: true } => {
                "horizon.multiplayer.connected_friend_direct"
            }
            tunnel::Progress::Connected { direct: false } => {
                "horizon.multiplayer.connected_friend_relay"
            }
        };
        status(send, &tr(lang, key));
    };
    let opened = resolver
        .open(code, friends_relay_setting(), &mut progress)
        .map_err(Reason::plain)?;
    Ok(("127.0.0.1".to_owned(), opened.port, opened.token))
}

pub(super) fn status(send: &ingress::Producer<Event>, text: &str) {
    let _ = send.send(Event::Status(text.to_owned()));
}

/// A translation, or the key itself (Language.getOrDefault).
pub(super) fn tr(lang: &Language, key: &str) -> String {
    lang.get(key).cloned().unwrap_or_else(|| key.to_owned())
}

impl Reason {
    pub(super) fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            key: None,
            server_component: None,
            exception: None,
        }
    }
    /// A failure vanilla raises as an exception (a packet that won't decode): the text the
    /// screen shows, with `error` kept for the disconnect report.
    pub(super) fn exception(text: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            exception: Some(error.into()),
            ..Self::plain(text)
        }
    }
    /// A vanilla key's text in the session's language, with the key.
    pub(super) fn keyed(key: &str, lang: &Language) -> Self {
        Self {
            text: tr(lang, key),
            key: Some(key.to_owned()),
            server_component: None,
            exception: None,
        }
    }
    /// A Horizon key's text with a `%s` argument filled.
    pub(super) fn keyed_arg(key: &str, lang: &Language, arg: &str) -> Self {
        let mut r = Self::keyed(key, lang);
        r.text = r.text.replacen("%s", arg, 1);
        r
    }
    /// A peer-state cap refusal (cookies, registries): keyed permanent, so
    /// auto-reconnect never retries a server that will only hit it again.
    pub(super) fn peer_limit(lang: &Language, detail: String) -> Self {
        Self::keyed_arg("horizon.multiplayer.peer_state_too_large", lang, &detail)
    }
    /// Wraps the session service's reason in vanilla's login failure message.
    /// Auto-reconnect uses the reason key, treating rate limits like temporary
    /// outages and other plain-text refusals as permanent.
    pub(super) fn login_failure(error: crate::auth::JoinError, lang: &Language) -> Self {
        let wrapper = "disconnect.loginFailedInfo";
        let (reason, key) = match error.reason() {
            Ok(key) => (tr(lang, key), key),
            Err(message) if matches!(error, crate::auth::JoinError::RateLimited { .. }) => (
                message.to_owned(),
                "disconnect.loginFailedInfo.serversUnavailable",
            ),
            Err(message) => (message.to_owned(), wrapper),
        };
        Self {
            text: plain(&translatable(wrapper, &[&reason]), lang),
            key: Some(key.to_owned()),
            server_component: None,
            exception: None,
        }
    }
    /// A server's disconnect component: the resolved text and the
    /// `translate` key when the component named one (servers' literal
    /// kicks have none; their text is the server's own language).
    pub(super) fn component(reason_json: &str, lang: &Language) -> Self {
        match serde_json::from_str::<serde_json::Value>(reason_json) {
            Ok(v) => {
                let text = json_text(&v, lang);
                let root = v.as_array().and_then(|a| a.first()).unwrap_or(&v);
                Self {
                    server_component: (!text.is_empty()).then(|| reason_json.to_owned()),
                    text: if text.is_empty()
                        && !is_json_component(&v, 0)
                        && !reason_json.trim().is_empty()
                    {
                        reason_json.chars().take(200).collect()
                    } else {
                        text
                    },
                    key: root
                        .get("translate")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    exception: None,
                }
            }
            Err(_) => Self::plain(reason_json),
        }
    }
    /// The play/configuration phases' disconnect: the reason arrives as
    /// an NBT component.
    pub(super) fn tag(tag: &Tag, lang: &Language) -> Self {
        let key = match tag {
            Tag::Compound(map) => map
                .get(&JavaString::from("translate"))
                .and_then(|t| match t {
                    Tag::String(s) => s.to_string().ok(),
                    _ => None,
                }),
            _ => None,
        };
        Self {
            text: plain(tag, lang),
            key,
            server_component: Some(component_json(tag).to_string()),
            exception: None,
        }
    }
}

/// A component's NBT as the JSON `Text` reads: `NbtOps`' `{"": value}` wrappers from mixed
/// lists unwrapped, and bytes booleans only as style flags (else a number argument).
pub(super) fn component_json(tag: &Tag) -> serde_json::Value {
    use serde_json::Value;
    match tag {
        Tag::Byte(b) => Value::from(*b),
        Tag::List(items) => Value::Array(items.iter().map(component_json).collect()),
        Tag::Compound(map) => {
            if let (1, Some(wrapped)) = (map.len(), map.get(&JavaString::from(""))) {
                return component_json(wrapped);
            }
            let object = map.iter().map(|(key, value)| {
                let key = key.to_string_lossy();
                let flag = matches!(
                    key.as_str(),
                    "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated"
                );
                let value = match value {
                    Tag::Byte(b) if flag => Value::Bool(*b != 0),
                    value => component_json(value),
                };
                (key, value)
            });
            Value::Object(object.collect())
        }
        other => crate::scoreboard::tag_to_json(other),
    }
}

/// `ConnectScreen.connect`'s log line, as vanilla writes it from its "Server Connector #N" thread:
/// the address as the player gave it, and the port (25565 when none was given), before any SRV
/// lookup. Other launchers read the last one from `latest.log` to offer the server again.
pub(super) fn connecting_line(host: &str, port: u16) -> String {
    format!("Connecting to {host}, {port}")
}
pub(super) fn log_connecting(host: &str, port: u16) {
    // ConnectScreen.UNIQUE_THREAD_ID: the first connector is #1.
    static CONNECTORS: AtomicU32 = AtomicU32::new(0);
    let n = CONNECTORS.fetch_add(1, Ordering::Relaxed) + 1;
    crate::logging::write_as(
        &format!("Server Connector #{n}"),
        log::Level::Info,
        &connecting_line(host, port),
    );
}

/// Why opening the socket failed. `ConnectScreen.startConnecting`: an address that resolves to
/// nothing ends with `disconnect.genericReason` around `disconnect.unknownHost` ("Unknown host"
/// in the player's language); any other failure keeps its message.
pub(super) fn connect_failed(e: &horizon_protocol::Error, lang: &Language) -> Reason {
    if e.is_unknown_host() {
        let unknown = tr(lang, "disconnect.unknownHost");
        Reason {
            text: plain(&translatable("disconnect.genericReason", &[&unknown]), lang),
            key: Some("disconnect.unknownHost".to_owned()),
            server_component: None,
            exception: None,
        }
    } else {
        Reason::plain(e.to_string())
    }
}

/// `Connection.exceptionCaught`: a read that timed out ends with
/// `disconnect.timeout`, any other failure with `disconnect.genericReason`
/// ("Internal Exception: ...") and the exception kept for its report
/// (`ClientCommonPacketListenerImpl.createDisconnectionInfo`); a stream the server closed ends
/// with `disconnect.endOfStream` (`Connection.channelInactive`).
pub(super) fn connection_lost(e: horizon_protocol::Error, lang: &Language) -> Reason {
    if e.is_timed_out() {
        Reason::plain(tr(lang, "disconnect.timeout"))
    } else if e.is_end_of_stream() {
        Reason::plain(tr(lang, "disconnect.endOfStream"))
    } else {
        Reason::exception(
            plain(
                &translatable(
                    "disconnect.genericReason",
                    &[&format!("Internal Exception: {e}")],
                ),
                lang,
            ),
            e.to_string(),
        )
    }
}

/// Returns whether `v` is a recognisable JSON chat component (as opposed to an
/// arbitrary unknown JSON payload like `{"custom": ...}` or `null`).
pub(super) fn is_json_component(v: &serde_json::Value, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    match v {
        serde_json::Value::String(_)
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_) => true,
        serde_json::Value::Array(a) => {
            !a.is_empty() && a.iter().all(|e| is_json_component(e, depth + 1))
        }
        serde_json::Value::Object(o) => [
            "text",
            "translate",
            "keybind",
            "selector",
            "score",
            "nbt",
            "object",
            "extra",
        ]
        .iter()
        .any(|k| o.contains_key(*k)),
        serde_json::Value::Null => false,
    }
}

/// Flatten a JSON chat component (login disconnects are JSON).
/// At most `horizon_protocol::text::MAX_TEXT` bytes, as `plain`: a login-phase reason from a
/// server is any JSON it likes.
pub fn json_text(v: &serde_json::Value, lang: &Language) -> String {
    let mut out = String::new();
    append_json_text(v, lang, &mut out, 0);
    out
}

pub(super) fn append_json_text(
    v: &serde_json::Value,
    lang: &Language,
    out: &mut String,
    depth: usize,
) {
    use horizon_protocol::text::{MAX_TEXT, push_capped};
    if depth > 32 || out.len() >= MAX_TEXT {
        return;
    }
    match v {
        serde_json::Value::String(s) => push_capped(out, s),
        serde_json::Value::Bool(b) => push_capped(out, if *b { "true" } else { "false" }),
        serde_json::Value::Number(n) => push_capped(out, &n.to_string()),
        serde_json::Value::Null => {}
        serde_json::Value::Array(a) => {
            for e in a {
                if out.len() >= MAX_TEXT {
                    break;
                }
                append_json_text(e, lang, out, depth + 1);
            }
        }
        serde_json::Value::Object(o) => {
            if let Some(t) = o.get("text").and_then(serde_json::Value::as_str) {
                push_capped(out, t);
            } else if let Some(key) = o.get("translate").and_then(serde_json::Value::as_str) {
                // One budget for all the arguments, as in `horizon_protocol::text::plain`.
                let mut room = MAX_TEXT;
                let args: Vec<String> = o
                    .get("with")
                    .and_then(serde_json::Value::as_array)
                    .map(|a| {
                        a.iter()
                            .map(|e| {
                                let mut s = String::new();
                                if room > 0 {
                                    append_json_text(e, lang, &mut s, depth + 1);
                                    room = room.saturating_sub(s.len());
                                }
                                s
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let pattern = lang
                    .get(key)
                    .cloned()
                    .or_else(|| {
                        o.get("fallback")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| key.to_owned());
                push_capped(out, &horizon_protocol::text::format_java(&pattern, &args));
            } else if let Some(key) = o.get("keybind").and_then(serde_json::Value::as_str) {
                push_capped(out, lang.get(key).map_or(key, String::as_str));
            }
            // Vanilla leaves unresolved `selector` and `score` contents empty on the client.
            if let Some(extra) = o.get("extra").and_then(serde_json::Value::as_array) {
                for e in extra {
                    if out.len() >= MAX_TEXT {
                        break;
                    }
                    append_json_text(e, lang, out, depth + 1);
                }
            }
        }
    }
}

/// The language a session resolves server-sent components with: the selected
/// one as `lang` loaded it (`en_us` under it, packs included), so a menu title
/// the server sends as a key follows the language screen. A process with no
/// language set (a dedicated server's log) reads en_us.json.
pub fn load_language(resources: &std::path::Path) -> Language {
    if let Some(lang) = crate::lang::current() {
        return lang.map().clone();
    }
    // No language screen ran (a dedicated server's log): en_us, with
    // Horizon's own strings included — the net thread resolves keys with
    // this map (`Reason::keyed`).
    horizon_client_core::lang::Language::load(&[&resources.to_path_buf()], "en_us")
        .map()
        .clone()
}

/// Keep the release each server speaks between launches, under the game's `home`: a join then
/// need not wait for its status ping. Without this call nothing is read or written.
#[doc(hidden)]
pub fn keep_releases_in(home: &std::path::Path) {
    server_version::keep_releases_in(home);
}

/// `ClientHandshakePacketListenerImpl.handleHello`: a failed session join goes
/// on to encryption only for an entry picked from LAN discovery
/// (`ServerData.isLan`), and the host decides. A vanilla client always has an
/// account; Horizon without one never joins anything (Mojang's rules: no play
/// without an account that owns the game), LAN included.
pub(super) fn continues_after_failed_join(lan: bool, signed_in: bool) -> bool {
    lan && signed_in
}

/// Where a LAN game's join leads: only an IP and a port from 1 to 65535 (the
/// multiplayer list passes the sender's IP and the announced port). Anything
/// else is an invalid address, so a LAN announcement never starts a host name
/// or SRV lookup.
pub(super) fn lan_target(address: &str) -> Option<(String, u16)> {
    let target: std::net::SocketAddr = address.parse().ok()?;
    (target.port() != 0).then(|| (target.ip().to_string(), target.port()))
}
