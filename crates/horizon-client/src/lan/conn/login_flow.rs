//! Login authentication, native login hooks, admission slots, proxy forwarding, and login-to-config handoff.
use super::*;

/// UNIQUE_THREAD_ID: the User Authenticator threads are numbered from 1.
pub(super) static AUTHENTICATORS: AtomicU32 = AtomicU32::new(0);

/// ServerLoginPacketListenerImpl.handleKey and the User Authenticator
/// thread: check the client's answer to the encryption request, encrypt the
/// connection, and ask the session service whether the player joined with
/// this server's hash. The profile, or the text of the refusal.
pub(super) fn authenticate(
    c: &mut Connection,
    shared: &Shared,
    online: &super::super::OnlineMode,
    name: &str,
    address: std::net::SocketAddr,
    user: &str,
) -> Result<Result<(u128, Vec<login::Property>), String>, String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    let (digest, session) = match c.older_client().filter(|v| !v.is_pinned_layout()) {
        // A client before 26.4 still logs in with RSA, encrypted as soon as its key arrives.
        Some(version) => (
            horizon_protocol::login_server::legacy_key_exchange(c, online.legacy_key(), version)?,
            None,
        ),
        None => {
            let session = horizon_protocol::login_server::key_exchange(
                c,
                &online.key,
                &online.public_der,
                name,
            )
            .map_err(|_| "Protocol error".to_owned())?;
            // ServerboundKeyPacket: the client proved it derived the same session keys.
            (session.authentication_digest(), Some(session))
        }
    };
    let thread = format!(
        "User Authenticator #{}",
        AUTHENTICATORS.fetch_add(1, Ordering::Relaxed) + 1
    );
    let log = |level: &str, line: &str| {
        if let Some(log) = &shared.config.log {
            (log.write)(&thread, level, line);
        }
    };
    let ip = online.prevent_proxy.then(|| address.ip());
    // Vanilla verifies the signature and runs `hasJoinedServer` before sending
    // `ApplyOptions`: a refused login goes out unencrypted.
    let profile = match crate::auth::has_joined(name, &digest, ip) {
        Ok(Some(profile)) => {
            log(
                "INFO",
                &format!("UUID of player {name} is {}", uuid_string(profile.uuid)),
            );
            profile
        }
        Ok(None) => {
            super::super::flood::reached(super::super::flood::Stage::VerifyFailed);
            let text = refuse(
                c,
                shared,
                &thread,
                user,
                &translatable("multiplayer.disconnect.unverified_username", &[]),
            );
            log(
                "ERROR",
                &format!("Username '{name}' tried to join with an invalid session"),
            );
            return Ok(Err(text));
        }
        Err(_) => {
            super::super::flood::reached(super::super::flood::Stage::VerifyUnavailable);
            let text = refuse(
                c,
                shared,
                &thread,
                user,
                &translatable("multiplayer.disconnect.authservers_down", &[]),
            );
            log(
                "ERROR",
                "Couldn't verify username because servers are unavailable",
            );
            return Ok(Err(text));
        }
    };
    // The encryption switch is acknowledged before either side uses it.
    if let Some(session) = &session {
        horizon_protocol::login_server::apply_encryption(c, session).map_err(e)?;
    }
    Ok(Ok((profile.uuid, profile.properties)))
}

/// The profile property limits the login success keeps (`ExtraCodecs.GAME_PROFILE_PROPERTIES`):
/// 16 properties, names of 64 UTF-16 units, values of 32767 and signatures of 1024.
pub(super) const MAX_LOGIN_PROPERTIES: usize = 16;
pub(super) const MAX_LOGIN_PROPERTY_NAME: usize = 64;
pub(super) const MAX_LOGIN_PROPERTY_VALUE: usize = 32767;
pub(super) const MAX_LOGIN_PROPERTY_SIGNATURE: usize = 1024;

/// A string's length in UTF-16 code units, what the profile's wire limits count.
pub(super) fn utf16_units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The login's own properties as the mod API's, for `player_login_profile`.
pub(super) fn api_profile_properties(
    properties: &[login::Property],
) -> Vec<mod_api::ProfileProperty> {
    properties
        .iter()
        .map(|property| {
            mod_api::ProfileProperty::new(
                property.name.clone(),
                property.value.clone(),
                property.signature.clone(),
            )
        })
        .collect()
}

/// The properties a `player_login_profile` listener left, as the login's own, or None when the
/// list is past the profile's wire limits: the login's own properties are sent then.
pub(super) fn login_profile_properties(
    changed: Vec<mod_api::ProfileProperty>,
) -> Option<Vec<login::Property>> {
    if changed.len() > MAX_LOGIN_PROPERTIES {
        return None;
    }
    changed
        .into_iter()
        .map(|property| {
            if property.name.is_empty()
                || utf16_units(&property.name) > MAX_LOGIN_PROPERTY_NAME
                || utf16_units(&property.value) > MAX_LOGIN_PROPERTY_VALUE
                || property
                    .signature
                    .as_deref()
                    .is_some_and(|signature| utf16_units(signature) > MAX_LOGIN_PROPERTY_SIGNATURE)
            {
                return None;
            }
            Some(login::Property {
                name: property.name,
                value: property.value,
                signature: property.signature,
            })
        })
        .collect()
}

/// Whether a mod turns away the socket just accepted from `ip`. One atomic load, and nothing
/// allocated, when none listens.
pub(in crate::lan) fn refused_on_accept(ip: std::net::IpAddr) -> bool {
    if !mod_api::__private::listened(mod_api::HookId::ConnectionAccepted) {
        return false;
    }
    let mut cancel = false;
    native_connection_accepted(&ip.to_string(), &mut cancel);
    cancel
}

/// The disconnect reason, when a mod refuses the login that sent this Login Start.
pub(super) fn refused_at_login_start(
    address: Option<std::net::IpAddr>,
    name: &str,
    protocol: i32,
    host: &str,
) -> Option<horizon_core::nbt::Tag> {
    if !mod_api::__private::listened(mod_api::HookId::PlayerLoginStart) {
        return None;
    }
    let address = address.map(|ip| ip.to_string()).unwrap_or_default();
    let (mut cancel, mut reason) = (false, None);
    native_player_login_start(&address, name, protocol, host, &mut cancel, &mut reason);
    cancel.then(|| match reason {
        Some(text) => crate::lan::data::component_nbt(&text.component()),
        None => translatable("multiplayer.disconnect.generic", &[]),
    })
}

/// Holds an admitted login's uuid until the login reaches play. Dropping it while armed releases
/// the uuid, including while a panic unwinds.
pub(super) struct Admission<'a> {
    shared: &'a Shared,
    uuid: u128,
    armed: bool,
}

impl<'a> Admission<'a> {
    fn new(shared: &'a Shared, uuid: u128) -> Self {
        Self {
            shared,
            uuid,
            armed: true,
        }
    }

    /// The login reached play, whose connection releases the uuid when it closes.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.shared.release(self.uuid);
        }
    }
}

pub(super) fn serve_login(
    mut c: Connection,
    address: std::net::SocketAddr,
    protocol: i32,
    typed: Option<(Arc<str>, u16)>,
    shared: &Arc<Shared>,
    counted: Option<super::super::Counted>,
) -> Result<(), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    let (id, payload) = c.recv().map_err(e)?;
    let hello = match login::Serverbound::decode(id, &payload).map_err(e)? {
        login::Serverbound::Hello(h) => h,
        _ => return Err("expected a login hello".into()),
    };
    if !valid_name(&hello.name) {
        // handleHello's validState throws; Connection.exceptionCaught sends the
        // exception as the login disconnect.
        login_disconnect(
            &mut c,
            &translatable(
                "disconnect.genericReason",
                &[
                    "Internal Exception: java.lang.IllegalStateException: Invalid characters in username",
                ],
            ),
        );
        return Ok(());
    }
    // `player_login_start`: the mods refuse a login before it costs a Mojang lookup.
    if let Some(reason) = refused_at_login_start(
        (!c.is_memory()).then_some(address.ip()),
        &hello.name,
        protocol,
        typed.as_ref().map_or("", |(host, _)| host),
    ) {
        login_disconnect(&mut c, &reason);
        return Ok(());
    }
    let (mut name, mut address) = (hello.name.clone(), address);
    let user_of = |name: &str, address| {
        shared
            .config
            .log
            .as_ref()
            .map(|log| user_name(name, address, log))
            .unwrap_or_default()
    };
    let mut user = user_of(&name, address);
    // The older release of a client the proxy in front translates for.
    let mut behind_proxy = None;
    // handleHello: online mode authenticates first; offline mode, and the
    // integrated server's own player through memory, derive the profile
    // from the name. Behind a Velocity proxy (forwarding.secret) the proxy has
    // authenticated the player and the profile is the one it forwards.
    let online = shared.config.online.as_ref().filter(|_| !c.is_memory());
    let forwarding = shared
        .config
        .forwarding_secret
        .as_deref()
        .filter(|_| online.is_none() && !c.is_memory());
    // `ServerLoginPacketListenerImpl.handleHello`: the integrated server's own player
    // (the name matches `getSingleplayerProfile`) logs in as that profile — the account's
    // UUID — never as an offline profile made from the name. Every other memory player
    // (a splitscreen seat) stays offline; a LAN guest could not own the name in online
    // mode, and this keeps an offline host's name from being taken over a memory room.
    let singleplayer = shared
        .config
        .singleplayer_profile
        .as_ref()
        .filter(|(owner_name, _)| c.is_memory() && hello.name.eq_ignore_ascii_case(owner_name))
        .map(|(owner_name, uuid)| (owner_name.clone(), *uuid));
    let (uuid, mut properties) = match (online, forwarding) {
        (Some(online), _) => {
            match authenticate(&mut c, shared, online, &hello.name, address, &user) {
                Ok(Ok(profile)) => {
                    if let Some(counted) = &counted {
                        shared.verified(counted);
                    }
                    profile
                }
                Ok(Err(refused)) => {
                    lost(shared, &user, &refused);
                    return Ok(());
                }
                Err(err) => {
                    lost(shared, &user, "Disconnected");
                    return Err(err);
                }
            }
        }
        (None, Some(secret)) => match forward(&mut c, secret) {
            Ok(Ok(forwarded)) => {
                (name, address) = (
                    forwarded.name,
                    std::net::SocketAddr::new(forwarded.address, address.port()),
                );
                user = user_of(&name, address);
                // Whatever this game's own `accept_older_clients` says: the proxy read its setting when it
                // started, and has let the client in and translates for it already.
                behind_proxy = forwarded.client_protocol.and_then(translatable_client);
                (forwarded.uuid, forwarded.properties)
            }
            Ok(Err(reason)) => {
                let text = "This server is behind a proxy: join through the proxy.";
                let json = format!("{{\"text\":\"{text}\"}}");
                let _ = c.send(
                    &login::Clientbound::Disconnect(login::Disconnect { reason_json: json })
                        .encode(),
                );
                if let Some(log) = &shared.config.log {
                    (log.write)(
                        "Server thread",
                        "WARN",
                        &format!("Refused {user}: {reason}"),
                    );
                }
                lost(shared, &user, text);
                return Ok(());
            }
            Err(err) => {
                lost(shared, &user, "Disconnected");
                return Err(err);
            }
        },
        (None, None) => match singleplayer {
            Some((owner_name, owner_uuid)) => {
                name = owner_name;
                let properties = shared
                    .config
                    .owner_profile
                    .as_ref()
                    .map(|profile| profile.properties().to_vec())
                    .unwrap_or_default();
                (owner_uuid, properties)
            }
            None => (offline_uuid(&hello.name), Vec::new()),
        },
    };
    // verifyLoginAndFinishConnectionSetup: PlayerList.canPlayerLogin, then
    // duplicates and a full server.
    // The place, taken as the connection leaves the waiting list, in one step: a full server no
    // longer closes it to make room while it configures. Configuration's own limits end one
    // that stalls there.
    if let Some(reason) = shared.try_admit_counted(address, uuid, &name, counted.as_ref()) {
        let text = refuse(&mut c, shared, "Server thread", &user, &reason);
        lost(shared, &user, &text);
        return Ok(());
    }
    // Holds the admitted uuid until the login reaches play. A panic in a mod listener or in a
    // later login step drops it, which releases the uuid.
    let mut admitted = Admission::new(shared.as_ref(), uuid);
    // The mods may change the profile the login success carries, before it is sent: a skin mod
    // replaces the `textures` property here. A list past the profile limits keeps the login's own.
    if mod_api::__private::listened(mod_api::HookId::PlayerLoginProfile) {
        let mut changed = api_profile_properties(&properties);
        native_player_login_profile(uuid, &name, &mut changed);
        match login_profile_properties(changed) {
            Some(changed) => properties = changed,
            None => log::warn!(
                "Horizon: a mod's login profile for {name} is past the profile limits; keeping the login's own"
            ),
        }
    }
    // A player a proxy said would arrive (`player-expect`) uses the expectation up
    // here, as the login starts: one that ran out while the player was still in
    // configuration (a resource pack prompt) would otherwise make it an ordinary
    // login from this server's own file.
    let expected = shared.config.arrivals.as_ref().and_then(|table| {
        table
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_until(uuid, std::time::Instant::now())
    });
    // A login that does not reach play (it failed in configuration) gives the
    // expectation back, so the proxy's next attempt is still expected.
    let put_back = || {
        if let (Some(deadline), Some(table)) = (expected, shared.config.arrivals.as_ref()) {
            table.lock().unwrap_or_else(|e| e.into_inner()).put_back(
                uuid,
                deadline,
                std::time::Instant::now(),
            );
        }
    };
    let result = login_and_configure(
        &mut c,
        shared,
        (uuid, &name, &user),
        properties,
        behind_proxy,
    );
    match result {
        Ok(Some(parts)) => {
            // Asked while the admission still releases the uuid if the mod's factory panics.
            let rewriter = super::super::clientbound_rewriter::clientbound_rewriter_for(uuid);
            admitted.disarm();
            play(
                c,
                shared,
                parts,
                rewriter,
                address,
                typed,
                counted,
                expected.is_some(),
            );
            Ok(())
        }
        Ok(None) => {
            put_back();
            Ok(())
        }
        Err(err) => {
            put_back();
            // ServerConfigurationPacketListenerImpl.onDisconnect.
            let profile = format!("{name} ({})", uuid_string(uuid));
            lost(shared, &profile, "Disconnected");
            Err(err)
        }
    }
}

/// Asks the proxy for the player's forwarded information (login plugin channel `velocity:player_info`) and
/// checks it against the shared secret. The outer error is the connection failing; the inner one is a refusal
/// (the client isn't a proxy, or signed with another secret), with the reason for the log.
pub(super) fn forward(
    c: &mut Connection,
    secret: &[u8],
) -> Result<Result<forwarding::Forwarded, String>, String> {
    const TRANSACTION: i32 = 1;
    let e = |e: horizon_protocol::Error| e.to_string();
    c.send(
        &login::Clientbound::CustomQuery(login::CustomQuery {
            transaction: TRANSACTION,
            channel: forwarding::CHANNEL.into(),
            data: forwarding::request(),
        })
        .encode(),
    )
    .map_err(e)?;
    let (id, payload) = c.recv().map_err(e)?;
    match login::Serverbound::decode(id, &payload).map_err(e)? {
        login::Serverbound::CustomQueryAnswer(answer) if answer.transaction == TRANSACTION => {
            Ok(match answer.payload {
                Some(data) => forwarding::verify(secret, &data),
                None => Err("the client didn't answer the forwarding request".into()),
            })
        }
        _ => Err("unexpected packet during login".into()),
    }
}

pub(super) struct Parts {
    pub(super) payload_transport: Arc<Transport>,
    pub(super) hidden_cauldron_kind: Option<i32>,
    pub(super) uuid: u128,
    pub(super) name: String,
    pub(super) properties: Vec<login::Property>,
    pub(super) info: ClientInformation,
    pub(super) brand: String,
    pub(super) client_build: Option<String>,
    /// The older release of a client the proxy in front translates for ([`ConnectionInfo::behind_proxy`]).
    pub(super) behind_proxy: Option<horizon_protocol::adapter::ServerVersion>,
    pub(super) datapack_offer: Option<Vec<u8>>,
    pub(super) data_map_generation: u64,
    pub(super) channels: super::super::config_payloads::EngineChannels,
}

pub(super) fn login_and_configure(
    c: &mut Connection,
    shared: &Arc<Shared>,
    player: (u128, &str, &str),
    properties: Vec<login::Property>,
    behind_proxy: Option<horizon_protocol::adapter::ServerVersion>,
) -> Result<Option<Parts>, String> {
    let limits = *shared
        .configuration_limits
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // The place is taken already (`try_admit`): from here each step runs to a deadline, its
    // writes included, and the watch closes the connection when one passes.
    let mut watch = ConfigurationWatch::start(c, limits.automatic)?;
    #[cfg(windows)]
    watch.limit_writes(c)?;
    let result = configure(
        c,
        shared,
        player,
        properties,
        behind_proxy,
        limits,
        &mut watch,
    );
    if watch.finish() {
        return Err(horizon_protocol::Error::timed_out().to_string());
    }
    #[cfg(windows)]
    if matches!(result, Ok(Some(_))) {
        c.writer.clear_write_limit().map_err(|e| e.to_string())?;
    }
    result
}
