//! Server version negotiation, session-join rate-limit backoff, login handshake, and main connection loop.
use super::*;

/// Joining servers of older releases is on by default.
/// `HORIZON_OLDER_SERVERS=0` turns it off.
pub fn older_servers_enabled() -> bool {
    older_servers_setting(std::env::var_os("HORIZON_OLDER_SERVERS").as_deref())
}

/// [`older_servers_enabled`] for a given `HORIZON_OLDER_SERVERS` value: only `0` turns it off.
pub(super) fn older_servers_setting(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_none_or(|v| v != "0")
}

/// The adapter pinned by a `HORIZON_SERVER_PROTOCOL` value, for servers behind a proxy whose ping reports
/// the client's own protocol. `None`: unset or not a known protocol, so the caller pings as usual;
/// `Some(None)`: pinned to the current protocol, so no adapter.
pub(super) fn pinned_older_server(
    value: Option<&str>,
) -> Option<Option<horizon_protocol::adapter::ServerVersion>> {
    use horizon_protocol::adapter::ServerVersion;
    let protocol = value?.trim().parse::<i32>().ok()?;
    let version = ServerVersion::from_protocol(protocol)?;
    Some((version != ServerVersion::Current).then_some(version))
}

/// The older release a server speaks, by its status ping, when Horizon can translate it; `None` for the
/// pinned version, an unknown one, a failed ping, or with the feature off.
pub(super) fn older_server(
    address: &str,
    keep_on_disk: bool,
) -> Option<horizon_protocol::adapter::ServerVersion> {
    if !older_servers_enabled() {
        return None;
    }
    // Behind a proxy (Velocity) the ping reports the client's own protocol: let the user pin the server's.
    if let Some(pinned) =
        pinned_older_server(std::env::var("HORIZON_SERVER_PROTOCOL").ok().as_deref())
    {
        return pinned;
    }
    server_version::ask(address, keep_on_disk)
}

/// The release a status ping states. horizon-server's proxy answers for a game that is restarting with the
/// protocol it was asked in and its own release's name, so that name counts when it is an older release's.
/// Other proxies echo the protocol too and name the releases they take (`Velocity 1.7.2-26.3`): the newest
/// of them is one the server accepts.
pub(super) fn pinged_version(
    protocol: i32,
    name: Option<&str>,
) -> Option<horizon_protocol::adapter::ServerVersion> {
    use horizon_protocol::adapter::ServerVersion;
    let version = ServerVersion::from_protocol(protocol)?;
    if version != ServerVersion::Current {
        return Some(version);
    }
    let named = name.and_then(|name| {
        let release = newest_in_range(name).unwrap_or(name);
        ServerVersion::ALL.into_iter().find(|v| v.name() == release)
    });
    Some(named.unwrap_or(version))
}

/// The upper end of the release range a status name ends with (`Velocity-CTD 1.21-26.3`: `26.3`).
/// `None` when what stands before the last dash is no release number (`Paper-26.3`).
pub(super) fn newest_in_range(name: &str) -> Option<&str> {
    let (rest, newest) = name.rsplit_once('-')?;
    let oldest = rest.split_whitespace().next_back()?;
    let is_release = oldest.contains('.')
        && oldest
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    is_release.then(|| newest.trim())
}

/// How many times one login waits out a session-service 429 before the
/// disconnect stands (auto-reconnect, when the player enabled that extra,
/// may then retry the whole connection on its own back-off).
pub(super) const RATE_LIMIT_MAX_WAITS: usize = 3;
/// The waits when a 429 carried no readable `Retry-After`.
pub(super) const RATE_LIMIT_BACKOFF: [Duration; RATE_LIMIT_MAX_WAITS] = [
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
];
/// No wait is shorter than this, however small the header's ask: a
/// `Retry-After: 0` would otherwise spin straight back into the limit.
pub(super) const RATE_LIMIT_MIN_WAIT: Duration = Duration::from_secs(1);
/// How often a rate-limit wait re-checks for cancellation.
pub(super) const RATE_LIMIT_POLL: Duration = Duration::from_millis(100);

/// The next rate-limit wait (`waits_done` waits already made for this
/// login): the header's ask, clamped, else the back-off for this-many-th
/// wait. None once the waits are used up.
pub(super) fn next_rate_limit_wait(
    retry_after: Option<Duration>,
    waits_done: usize,
) -> Option<Duration> {
    if waits_done >= RATE_LIMIT_MAX_WAITS {
        return None;
    }
    Some(match retry_after {
        Some(wait) => wait.clamp(RATE_LIMIT_MIN_WAIT, crate::auth::MAX_RETRY_AFTER),
        None => RATE_LIMIT_BACKOFF[waits_done.min(RATE_LIMIT_BACKOFF.len() - 1)],
    })
}

/// Sleep out `delay` in [`RATE_LIMIT_POLL`] chunks, reporting what is left
/// before each, so a cancellation lands within one chunk instead of after
/// the whole wait. Err(()) is that cancellation.
pub(super) fn wait_cancellable(
    delay: Duration,
    cancelled: &AtomicBool,
    mut sleep: impl FnMut(Duration),
    mut progress: impl FnMut(Duration),
) -> Result<(), ()> {
    let mut remaining = delay;
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(());
        }
        if remaining.is_zero() {
            return Ok(());
        }
        progress(remaining);
        let chunk = remaining.min(RATE_LIMIT_POLL);
        sleep(chunk);
        remaining = remaining.saturating_sub(chunk);
    }
}

/// The reason a cancelled login ends with (`connect_screen_click`'s
/// `connect.aborted`); the disconnect is already shown by then, so this
/// text only stands if the session survived the cancel.
pub(super) fn aborted(lang: &Language) -> Reason {
    Reason::keyed("connect.aborted", lang)
}

/// Wait out one 429 on the connecting screen, counting down in its status
/// text (its Cancel button stays up the whole time); Err is the player's
/// cancel, which ends the wait at once.
pub(super) fn wait_out_rate_limit(
    lang: &Language,
    send: &ingress::Producer<Event>,
    delay: Duration,
    cancelled: &AtomicBool,
) -> Result<(), Reason> {
    let template = tr(lang, "horizon.multiplayer.session_rate_limited");
    let mut shown: Option<u64> = None;
    wait_cancellable(delay, cancelled, std::thread::sleep, |remaining| {
        let secs = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
        if shown != Some(secs) {
            shown = Some(secs);
            status(send, &template.replacen("%s", &secs.to_string(), 1));
        }
    })
    .map_err(|()| aborted(lang))
}

/// `ClientHandshakePacketListenerImpl.authenticateServer`, waiting out a 429
/// where one is owed: on a fresh socket the wait (and the fresh handshake
/// after it) is the caller's, so the 429 comes back as `Ok(Some(error))`;
/// over a local pipe, which cannot be reopened, the join is retried in place.
/// A LAN entry that goes on after a failed join keeps doing so at once, rate
/// limit included. `Ok(None)`: joined, or going on without it.
pub(super) fn join_server_waiting(
    auth: Option<&AuthSession>,
    hash: &str,
    lan: bool,
    lang: &Language,
    send: &ingress::Producer<Event>,
    cancelled: &AtomicBool,
    fresh_socket: bool,
    rate_limit_waits: &mut usize,
) -> Result<Option<crate::auth::JoinError>, Reason> {
    let Some(account) = auth else {
        // No account: nothing joins, LAN included.
        return Err(Reason::keyed("horizon.multiplayer.not_signed_in", lang));
    };
    early_join::settle();
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(aborted(lang));
        }
        match crate::auth::join_server(account, hash) {
            Ok(()) => return Ok(None),
            Err(error) => {
                let retry_after = error.retry_after();
                if matches!(error, crate::auth::JoinError::RateLimited { .. })
                    && !continues_after_failed_join(lan, true)
                    && let Some(delay) = next_rate_limit_wait(retry_after, *rate_limit_waits)
                {
                    if fresh_socket {
                        return Ok(Some(error));
                    }
                    wait_out_rate_limit(lang, send, delay, cancelled)?;
                    *rate_limit_waits += 1;
                    continue;
                }
                let reason = Reason::login_failure(error, lang);
                if !continues_after_failed_join(lan, true) {
                    return Err(reason);
                }
                log::warn!("Authentication failed: {}", reason.text);
                return Ok(None);
            }
        }
    }
}

/// How one login attempt on a fresh socket ended ([`login_once`]).
pub(super) enum LoginAttempt {
    /// Logged in: the connection and its profile, for the configuration
    /// phase [`run`] drives next.
    LoggedIn(Connection, login::GameProfile),
    /// The login ended for good with this result (a server disconnect).
    Ended(Result<Reason, Reason>),
    /// The session service answered 429: the socket is dropped as this
    /// returns, and [`run`] waits, then starts a fresh handshake.
    RateLimited(crate::auth::JoinError),
}

/// One login on one socket (`ClientHandshakePacketListenerImpl.handleHello`):
/// connect, handshake, and log in. Err is a
/// terminal failure; Ok says how the attempt ended. A 429 the caller
/// should wait out and retry on a fresh socket comes back as
/// [`LoginAttempt::RateLimited`] with `c` dropped; over a local pipe,
/// which cannot be reopened, the join is instead waited out and retried
/// in place. `rate_limit_waits` counts the waits already made for this
/// login, across attempts.
pub(super) fn login_once(
    local: Option<horizon_protocol::connection::Pipe>,
    address: &str,
    name: &str,
    auth: Option<&AuthSession>,
    lang: &Language,
    send: &ingress::Producer<Event>,
    shared_counters: &SharedCounters,
    cookies: &Cookies,
    transferred: bool,
    lan: bool,
    reached: &AtomicU8,
    cancelled: &AtomicBool,
    rate_limit_waits: &mut usize,
    // In: the release the server named when asked again. Out, in `guess`: the one joined as
    // when it was a guess ([`server_version::changed`]).
    asked: Option<Option<horizon_protocol::adapter::ServerVersion>>,
    guess: &mut Option<Option<horizon_protocol::adapter::ServerVersion>>,
) -> Result<LoginAttempt, Reason> {
    let fresh_socket = local.is_none();
    let mut query_suffix = String::new();
    let mut early_join = None;
    let (host, port, mut c) = if let Some(pipe) = local {
        (address.to_owned(), 0, Connection::local(pipe))
    } else {
        let (host, port, token) = match address.strip_prefix(FRIEND) {
            Some(code) => join_friend(code, lang, send)?,
            None => {
                let target = if lan {
                    lan_target(address).map(|(host, port)| (host, port, String::new()))
                } else {
                    parse_address_with_query(address)
                };
                let Some((host, port, suffix)) = target else {
                    // A refusal: never retried (`horizon.multiplayer
                    // .invalid_address` is in reconnect's key list).
                    return Err(Reason::keyed_arg(
                        "horizon.multiplayer.invalid_address",
                        lang,
                        address,
                    ));
                };
                query_suffix = suffix;
                status(
                    send,
                    &tr(
                        lang,
                        if transferred {
                            "connect.transferring"
                        } else {
                            "connect.connecting"
                        },
                    ),
                );
                log_connecting(&host, port);
                (host, port, Vec::new())
            }
        };
        if let Some(account) = auth {
            crate::auth::warm_session();
            // Once: a login made again joins with the key it is shown.
            if !lan && asked.is_none() && *rate_limit_waits == 0 {
                early_join = server_version::take_key(address)
                    .and_then(|key| early_join::EarlyJoin::start(key, account));
            }
        }
        let lookup = (!address.starts_with(FRIEND)).then(|| {
            asked.map_or_else(
                || server_version::Lookup::start(address, !lan),
                server_version::Lookup::Settled,
            )
        });
        let (mut c, host, port) =
            connect_tcp(&host, port, address.starts_with(FRIEND), READ_TIMEOUT)
                .map_err(|e| connect_failed(&e, lang))?;
        if cancelled.load(Ordering::Acquire) {
            return Err(aborted(lang));
        }
        // The tunnel's port takes only the client that sends its token first.
        if !token.is_empty() {
            c.writer
                .write_raw(&token)
                .map_err(|e| Reason::plain(e.to_string()))?;
        }
        if let Some(lookup) = lookup {
            let (version, unsure) = lookup.finish();
            *guess = unsure.then_some(version);
            if let Some(version) = version {
                log::info!("Joining {address} as a {} server", version.name());
                c.adapt(version);
            }
        }
        (host, port, c)
    };
    // ConnectScreen's connect thread hands the open connection to
    // ClientHandshakePacketListenerImpl: an end from here on is a failed login.
    reached.store(Reached::Login as u8, Ordering::Release);
    *shared_counters.lock().unwrap() = Some(c.reader.counters.clone());
    let e = |e: horizon_protocol::Error| connection_lost(e, lang);
    c.send(
        &handshake::Serverbound::Intention(handshake::Intention {
            protocol: PROTOCOL_VERSION,
            host: format!("{host}{query_suffix}"),
            port,
            intent: if transferred {
                handshake::TRANSFER
            } else {
                handshake::LOGIN
            },
        })
        .encode(),
    )
    .map_err(e)?;
    // Vanilla's login sends the account's profile id, or the offline one.
    let uuid = auth.map_or_else(|| offline_uuid(name), |a| a.uuid);
    c.send(
        &login::Serverbound::Hello(login::ServerHello {
            name: name.to_owned(),
            uuid,
        })
        .encode(),
    )
    .map_err(e)?;
    let adapted = c.older_server().filter(|v| !v.is_pinned_layout());
    let mut pending_compression: Option<i32> = None;
    let mut pending_keys: Option<SessionKeys> = None;
    let mut rate_limited: Option<crate::auth::JoinError> = None;
    let profile = loop {
        let (id, payload) = c.recv().map_err(e)?;
        if cancelled.load(Ordering::Acquire) {
            return Err(aborted(lang));
        }
        // Disconnect, CustomQuery and CookieRequest have the same layout in
        // every version the adapters speak: the old RSA login and the pinned
        // one share them, so only the key, compression and finished handling
        // differ below.
        {
            use horizon_protocol::ids::login::clientbound as ids;
            let shared = match id {
                ids::LOGIN_DISCONNECT | ids::CUSTOM_QUERY | ids::COOKIE_REQUEST => {
                    // The whole packet, as the pinned decoder checks it: extra bytes end the login.
                    Some(login::Clientbound::decode(id, &payload).map_err(e)?)
                }
                _ => None,
            };
            match shared {
                Some(login::Clientbound::Disconnect(d)) => {
                    return Ok(LoginAttempt::Ended(Ok(Reason::component(
                        &d.reason_json,
                        lang,
                    ))));
                }
                Some(login::Clientbound::CustomQuery(q)) => {
                    status(send, &tr(lang, "connect.negotiating"));
                    c.send(
                        &login::Serverbound::CustomQueryAnswer(login::CustomQueryAnswer {
                            transaction: q.transaction,
                            payload: None,
                        })
                        .encode(),
                    )
                    .map_err(e)?;
                    continue;
                }
                Some(login::Clientbound::CookieRequest(q)) => {
                    let payload = cookies.lock().unwrap().get(&q.key).cloned();
                    c.send(
                        &login::Serverbound::CookieResponse(login::CookieResponse {
                            key: q.key,
                            payload,
                        })
                        .encode(),
                    )
                    .map_err(e)?;
                    continue;
                }
                _ => {}
            }
        }
        if let Some(version) = adapted {
            // An older server's login: the pre-26.4 RSA key exchange, compression packet and
            // login finished, decoded from its own layout (the adapter only renumbers ids).
            use horizon_protocol::buf::{Codec, Reader, Writer};
            let mut r = Reader::new(&payload);
            match id {
                horizon_protocol::ids::login::clientbound::KEY => {
                    status(send, &tr(lang, "connect.authorizing"));
                    let horizon_protocol::adapter::session::LegacyHello {
                        server_id,
                        public_key,
                        challenge,
                        should_authenticate,
                    } = horizon_protocol::adapter::session::LegacyHello::read(version, &payload)
                        .map_err(e)?;
                    let key = RsaPublicKey::from_der(&public_key)
                        .map_err(|err| Reason::plain(format!("Protocol error: {err}")))?;
                    let early = early_join.take().filter(|_| should_authenticate);
                    // Not the key expected: several servers may share the address, so this one is
                    // kept only when a login without an early join shows it.
                    let expected = early.as_ref().is_none_or(|early| early.key == public_key);
                    let joined = early.and_then(|early| early.finish(&server_id, &public_key));
                    if should_authenticate && server_id.is_empty() && !lan && expected {
                        server_version::keep_key(address, &public_key);
                    }
                    let secret = match joined {
                        Some(secret) => secret,
                        None => generate_secret().map_err(e)?,
                    };
                    if should_authenticate && joined.is_none() {
                        let hash = server_hash(&server_id, &secret, &public_key);
                        rate_limited = join_server_waiting(
                            auth,
                            &hash,
                            lan,
                            lang,
                            send,
                            cancelled,
                            fresh_socket,
                            rate_limit_waits,
                        )?;
                    }
                    if rate_limited.is_some() {
                        // The caller waits this out, then reopens the login.
                        break None;
                    }
                    if cancelled.load(Ordering::Acquire) {
                        return Err(aborted(lang));
                    }
                    status(send, &tr(lang, "connect.encrypting"));
                    let mut reply = Writer::new();
                    reply.byte_array(&key.encrypt(&secret).map_err(e)?);
                    reply.byte_array(&key.encrypt(&challenge).map_err(e)?);
                    c.send(
                        &login::Serverbound::Unknown(
                            horizon_protocol::ids::login::serverbound::KEY,
                            reply.data,
                        )
                        .encode(),
                    )
                    .map_err(e)?;
                    c.enable_encryption(&secret);
                }
                horizon_protocol::ids::login::clientbound::SETUP_COMPRESSION => {
                    c.set_compression(r.varint().map_err(e)?);
                }
                horizon_protocol::ids::login::clientbound::LOGIN_FINISHED => {
                    let profile = login::GameProfile::read(&mut r).map_err(e)?;
                    let _session = r.uuid().map_err(e)?;
                    reached.store(Reached::LoggedIn as u8, Ordering::Release);
                    c.send(&login::Serverbound::LoginAcknowledged(Empty).encode())
                        .map_err(e)?;
                    break Some(profile);
                }
                _ => {}
            }
            continue;
        }
        match login::Clientbound::decode(id, &payload).map_err(e)? {
            // ClientboundSetupCompressionPacket: the threshold is applied with the login finished
            // packet's options, not before.
            login::Clientbound::SetupCompression(p) => pending_compression = Some(p.threshold),
            login::Clientbound::LoginFinished(p) => {
                reached.store(Reached::LoggedIn as u8, Ordering::Release);
                // The keys are installed once; a second encryption bit finds none.
                horizon_protocol::login_client::apply_connection_options(
                    &mut c,
                    p.options,
                    pending_compression,
                    pending_keys
                        .take_if(|_| p.options & OPTION_ENCRYPTION != 0)
                        .as_ref(),
                    &login::Serverbound::LoginAcknowledged(Empty).encode(),
                )
                .map_err(e)?;
                break Some(p.profile);
            }
            // ClientboundKeyPacket: the server's X25519 key and salt. The client answers with its own
            // key and the HKDF integrity digest, then the server names the options to switch on.
            login::Clientbound::Key(hello) => {
                status(send, &tr(lang, "connect.authorizing"));
                let server_key = public_key_from_der(&hello.public_key)
                    .map_err(|err| Reason::plain(format!("Protocol error: {err}")))?;
                let exchange = KeyExchange::generate().map_err(e)?;
                let shared = exchange.agree(&server_key).map_err(e)?;
                let client_der = exchange.public_key_der();
                let keys = SessionKeys::derive(
                    &shared,
                    SessionInfo {
                        protocol: c.session_protocol(),
                        salt: hello.salt,
                        authentication_requested: hello.should_authenticate,
                    },
                    Peer {
                        name: &hello.server_id,
                        key_der: &hello.public_key,
                    },
                    Peer {
                        name,
                        key_der: &client_der,
                    },
                );
                let digest = keys.integrity_digest();
                if hello.should_authenticate {
                    let hash = keys.authentication_digest();
                    rate_limited = join_server_waiting(
                        auth,
                        &hash,
                        lan,
                        lang,
                        send,
                        cancelled,
                        fresh_socket,
                        rate_limit_waits,
                    )?;
                }
                if rate_limited.is_some() {
                    // The caller waits this out, then reopens the login.
                    break None;
                }
                if cancelled.load(Ordering::Acquire) {
                    return Err(aborted(lang));
                }
                status(send, &tr(lang, "connect.encrypting"));
                c.send(
                    &login::Serverbound::Key(login::ClientKey {
                        client_key: client_der.to_vec(),
                        signature: digest,
                    })
                    .encode(),
                )
                .map_err(e)?;
                pending_keys = Some(keys);
            }
            // ClientboundApplyOptionsPacket: the server switches encryption on at a packet boundary.
            login::Clientbound::ApplyOptions(p) => {
                // The keys are installed once; a second encryption bit finds none.
                horizon_protocol::login_client::apply_connection_options(
                    &mut c,
                    p.options,
                    pending_compression,
                    pending_keys
                        .take_if(|_| p.options & OPTION_ENCRYPTION != 0)
                        .as_ref(),
                    &login::Serverbound::OptionsApplied(Empty).encode(),
                )
                .map_err(e)?;
                status(send, &tr(lang, "connect.encrypting"));
            }
            // Handled before the old-server branch: these layouts are shared.
            login::Clientbound::Disconnect(_)
            | login::Clientbound::CustomQuery(_)
            | login::Clientbound::CookieRequest(_) => {}
            login::Clientbound::Unknown(..) => {}
        }
    };
    match profile {
        Some(profile) => Ok(LoginAttempt::LoggedIn(c, profile)),
        None => Ok(LoginAttempt::RateLimited(
            rate_limited.expect("a login that broke without a profile was rate limited"),
        )),
    }
}

/// `ClientHandshakePacketListenerImpl.handleHello`: the whole connection.
/// Ok: why it ended for good (the server's reason, or
/// a refusal no retry fixes); Err: the connection failed.
pub(super) fn run(
    local: Option<horizon_protocol::connection::Pipe>,
    address: &str,
    name: &str,
    auth: Option<&AuthSession>,
    info: cfg::ClientInformation,
    lang: &Language,
    send: &ingress::Producer<Event>,
    shared_writer: &Arc<Mutex<Option<QueuedWriter>>>,
    configuring: &Arc<AtomicBool>,
    play_epoch: &Arc<AtomicU64>,
    shared_counters: &SharedCounters,
    cookies: &Cookies,
    far: &crate::lod_net::Inbox,
    transferred: bool,
    resources: &ItemData,
    lan: bool,
    recorder: &RecorderSlot,
    payloads: &Arc<crate::raw_payloads::Transport>,
    reached: &AtomicU8,
    cancelled: &AtomicBool,
) -> Result<Reason, Reason> {
    // A 429 from the session service ends the login, not the connection:
    // wait it out on the connecting screen (cancellable there), then start
    // a fresh handshake on a fresh socket. A connection over a local pipe
    // has no fresh socket to reopen, so its login waits and retries the
    // join in place instead ([`login_once`]).
    let mut local = local;
    let mut rate_limit_waits = 0usize;
    crate::chunk_ref_net::connect(address);
    let mut asked = None;
    // The login a launch into this server began while the game loaded is the first attempt.
    let mut early = (local.is_none() && !transferred && !lan)
        .then(|| early_login::take(address, auth))
        .flatten()
        .and_then(|early| early.wait(send, shared_counters, reached, cancelled));
    let (mut c, profile) = loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(aborted(lang));
        }
        let mut guess = None;
        let attempt = if let Some((attempt, early_guess)) = early.take() {
            guess = early_guess;
            attempt
        } else {
            login_once(
                local.take(),
                address,
                name,
                auth,
                lang,
                send,
                shared_counters,
                cookies,
                transferred,
                lan,
                reached,
                cancelled,
                &mut rate_limit_waits,
                asked,
                &mut guess,
            )
        };
        // A server updated since it was pinged refuses the version it used to speak.
        if matches!(attempt, Err(_) | Ok(LoginAttempt::Ended(_)))
            && asked.is_none()
            && !cancelled.load(Ordering::Acquire)
            && let Some(used) = guess
            && let Some(version) = server_version::changed(address, used, !lan)
        {
            asked = Some(version);
            reached.store(Reached::Connecting as u8, Ordering::Release);
            continue;
        }
        match attempt? {
            LoginAttempt::LoggedIn(c, profile) => break (c, profile),
            LoginAttempt::Ended(result) => return result,
            LoginAttempt::RateLimited(error) => {
                let Some(delay) = next_rate_limit_wait(error.retry_after(), rate_limit_waits)
                else {
                    return Err(Reason::login_failure(error, lang));
                };
                reached.store(Reached::Connecting as u8, Ordering::Release);
                wait_out_rate_limit(lang, send, delay, cancelled)?;
                rate_limit_waits += 1;
            }
        }
    };
    let e = |e: horizon_protocol::Error| connection_lost(e, lang);
    status(send, &tr(lang, "connect.joining"));
    // ClientHandshakePacketListenerImpl.handleLoginFinished: the brand, then
    // vanilla's empty mod list, then the client information. Horizon's own
    // list in `configure` stays Horizon-servers-only.
    c.send(
        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: "minecraft:brand".into(),
            data: brand(),
        })
        .try_encode()
        .map_err(e)?,
    )
    .map_err(e)?;
    c.send(
        &cfg::Serverbound::CustomPayload(cfg::CustomPayload {
            channel: horizon_protocol::mod_list::VANILLA_CHANNEL.into(),
            data: horizon_protocol::mod_list::encode_vanilla(&[]),
        })
        .try_encode()
        .map_err(e)?,
    )
    .map_err(e)?;
    c.send(&cfg::Serverbound::ClientInformation(info).encode())
        .map_err(e)?;
    let (mut reader, writer) = c.split();
    *shared_writer.lock().unwrap() =
        Some(QueuedWriter::new(writer).map_err(|error| Reason::plain(error.to_string()))?);
    let registries = configure(
        &mut reader,
        shared_writer,
        configuring,
        lang,
        send,
        cookies,
        resources,
        payloads,
        true,
    )?;
    deliver(
        send,
        lang,
        Event::Joined {
            registries: Arc::new(registries),
            uuid: profile.uuid,
            name: profile.name,
        },
    )?;
    receive_play(
        &mut reader,
        shared_writer,
        configuring,
        play_epoch,
        lang,
        send,
        cookies,
        far,
        resources,
        recorder,
        payloads,
    )
}
