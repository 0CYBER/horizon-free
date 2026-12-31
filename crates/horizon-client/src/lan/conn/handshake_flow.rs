//! Connection entrypoints, legacy query handler, handshake dispatch, status ping, and refusal logging.
use super::*;

pub(super) fn connection_id_allowed(shared: &Shared, host: &str) -> bool {
    let ids = &shared.config.allowed_connection_ids;
    ids.is_empty() || handshake::connection_id(host).is_some_and(|id| ids.contains(&id))
}

/// LegacyQueryHandler: the pre-1.7 server list ping. What the first read
/// holds decides the reply (1.3 and older: no more bytes; 1.4 and 1.5: 0x01;
/// 1.6: 0x01 then the MC|PingHost payload); anything else gets no reply.
pub(super) fn serve_legacy(mut stream: TcpStream, shared: &Shared) -> Result<(), String> {
    use std::io::{Read, Write};
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let mut data = Vec::new();
    let mut chunk = [0u8; 1024];
    // The bytes of the first read: what arrived together.
    if let Ok(n) = stream.read(&mut chunk) {
        data.extend_from_slice(&chunk[..n]);
    }
    // Before 1.6 there is no host, so a required ID cannot be supplied.
    if data.len() <= 2 && !connection_id_allowed(shared, "") {
        return Ok(());
    }
    let in_string = |d: &[u8], at: &mut usize| -> Option<String> {
        let len = usize::from(u16::from_be_bytes([*d.get(*at)?, *d.get(*at + 1)?]));
        let bytes = d.get(*at + 2..*at + 2 + len * 2)?;
        *at += 2 + len * 2;
        Some(String::from_utf16_lossy(
            &bytes
                .chunks(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect::<Vec<_>>(),
        ))
    };
    let motd = shared.motd();
    let (online, max) = (shared.listed_online().len(), shared.max_players());
    let body = if data.len() == 1 {
        format!("{motd}\u{a7}{online}\u{a7}{max}")
    } else {
        if data.get(1) != Some(&1) {
            return Ok(());
        }
        if data.len() > 2 {
            // readCustomPayloadPacket.
            let mut at = 3;
            let valid = data[2] == 0xFA
                && in_string(&data, &mut at).as_deref() == Some("MC|PingHost")
                && data
                    .get(at..at + 2)
                    .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
                    == Some(data.len().saturating_sub(at + 2))
                && {
                    at += 2;
                    data.get(at).is_some_and(|v| *v >= 73)
                }
                && {
                    at += 1;
                    in_string(&data, &mut at)
                        .is_some_and(|host| connection_id_allowed(shared, &host))
                }
                && data
                    .get(at..at + 4)
                    .is_some_and(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]) <= 65535);
            if !valid {
                return Ok(());
            }
        }
        format!(
            "\u{a7}1\0127\0{}\0{motd}\0{online}\0{max}",
            horizon_core::VANILLA_VERSION
        )
    };
    let units: Vec<u16> = body.encode_utf16().collect();
    let mut out = vec![0xFF];
    out.extend_from_slice(&(units.len() as u16).to_be_bytes());
    for u in units {
        out.extend_from_slice(&u.to_be_bytes());
    }
    stream.write_all(&out).map_err(|e| e.to_string())?;
    super::super::flood::reached(super::super::flood::Stage::Answered);
    let _ = stream.shutdown(std::net::Shutdown::Both);
    Ok(())
}

/// Serve an accepted connection, which holds `counted`'s place among the
/// server's until it closes.
pub(in crate::lan) fn serve(
    stream: TcpStream,
    address: std::net::SocketAddr,
    shared: Arc<Shared>,
    counted: super::super::Counted,
) -> Result<(), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    // The first byte, waited for as long as the handshake may: without a timeout a silent
    // socket would hold its thread and its place until the server, full, closed it to make
    // room. Only a socket that sent none is silent; one that sent part of a handshake isn't.
    // LegacyQueryHandler, ahead of the frame decoder while status is on, reads it too. A
    // socket whose timeout can't be set is closed: the peek would wait for good.
    let timeout = |stream: &TcpStream, wait| stream.set_read_timeout(Some(wait));
    timeout(&stream, LOGIN_TIMEOUT).map_err(|err| err.to_string())?;
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    let mut first = [0u8; 1];
    let peeked = loop {
        match stream.peek(&mut first) {
            // A signal cut the wait short: wait out what is left of it.
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break Err(std::io::ErrorKind::TimedOut.into());
                }
                timeout(&stream, left).map_err(|err| err.to_string())?;
            }
            peeked => break peeked,
        }
    };
    match peeked {
        Ok(1) => {
            counted.3.first_byte.store(true, Ordering::Release);
            super::super::flood::reached(super::super::flood::Stage::FirstByte);
            if first[0] == 0xFE && shared.enable_status() && shared.config.enable_legacy_status {
                return serve_legacy(stream, &shared);
            }
        }
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) =>
        {
            return Err(horizon_protocol::Error::timed_out().to_string());
        }
        _ => {}
    }
    // A peer that stops reading (a frozen game, a dropped network) would otherwise hold
    // its writer in a full send buffer for good, or until TCP gives up minutes later, and
    // its thread and its place among the server's connections with it.
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let c = Connection::from_stream(stream).map_err(e)?;
    serve_connection(c, address, shared, Some(counted))
}

/// `ServerConnectionListener.startMemoryChannel`: an integrated server's
/// own player, over one end of an in-memory pipe.
pub fn serve_local(
    pipe: horizon_protocol::connection::Pipe,
    shared: Arc<Shared>,
) -> Result<(), String> {
    serve_connection(Connection::local(pipe), MEMORY_ADDRESS, shared, None)
}

pub(super) fn serve_connection(
    mut c: Connection,
    address: std::net::SocketAddr,
    shared: Arc<Shared>,
    counted: Option<super::super::Counted>,
) -> Result<(), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    c.reader.set_read_timeout(Some(LOGIN_TIMEOUT)).map_err(e)?;
    let (id, payload) = c.recv().map_err(|err| {
        // Whatever the peek saw: a byte read means the socket wasn't silent.
        if c.reader.counters.bytes_in.load(Ordering::Relaxed) > 0 {
            super::super::flood::reached(super::super::flood::Stage::FirstByte);
        }
        e(err)
    })?;
    super::super::flood::reached(super::super::flood::Stage::Login);
    // Proxy forwarding carries data after the host (for example Floodgate's).
    let forwarding = shared.config.forwarding_secret.is_some()
        && shared.config.online.is_none()
        && !c.is_memory();
    let intention = if forwarding {
        handshake::decode_intention(id, &payload, handshake::PROXY_HOST_LIMIT).map_err(e)?
    } else {
        match handshake::Serverbound::decode(id, &payload).map_err(e)? {
            handshake::Serverbound::Intention(i) => i,
            _ => return Err("expected a handshake".into()),
        }
    };
    // allowed-connection-ids (26.4): an empty list leaves every peer alone; otherwise
    // the intention's host query must carry a listed `_id`. Status closes without a
    // reply, as with enable-status off; login and transfer get a disconnect.
    if !connection_id_allowed(&shared, &intention.host) {
        if matches!(intention.intent, handshake::LOGIN | handshake::TRANSFER) {
            login_disconnect(&mut c, &translatable("multiplayer.disconnect.generic", &[]));
        }
        return Ok(());
    }
    match intention.intent {
        // ServerHandshakePacketListenerImpl: a server that does not reply
        // to status requests closes the connection.
        handshake::STATUS if !shared.enable_status() => Ok(()),
        handshake::STATUS => {
            let host = typed_address(&intention, c.is_memory())
                .map(|(host, _)| host.to_string())
                .unwrap_or_default();
            let address = (!c.is_memory()).then_some(address.ip());
            serve_status(&mut c, &shared, intention.protocol, address, &host)
        }
        handshake::TRANSFER if !shared.accepts_transfers() => {
            login_disconnect(
                &mut c,
                &translatable("multiplayer.disconnect.transfers_disabled", &[]),
            );
            Ok(())
        }
        handshake::LOGIN | handshake::TRANSFER => {
            // `player_handshake`: the mods read, rewrite or refuse the handshake before the login.
            let mut intention = intention;
            match shared.handshake.pass(
                (!c.is_memory()).then_some(address.ip()),
                &intention.host,
                intention.port,
                intention.protocol,
                super::super::handshake_gate::WAIT,
                || translatable("multiplayer.disconnect.generic", &[]),
            ) {
                Ok(host) => intention.host = host,
                Err(reason) => {
                    login_disconnect(&mut c, &reason);
                    return Ok(());
                }
            }
            if let Some(version) = older_client(&shared, intention.protocol) {
                c.serve_older(version);
            } else if intention.protocol != PROTOCOL_VERSION {
                let key = if intention.protocol < 754 {
                    "multiplayer.disconnect.outdated_client"
                } else {
                    "multiplayer.disconnect.incompatible"
                };
                let json = format!(
                    "{{\"translate\":\"{key}\",\"with\":[\"{}\"]}}",
                    horizon_protocol::GAME_VERSION
                );
                let _ = c.send(
                    &login::Clientbound::Disconnect(login::Disconnect { reason_json: json })
                        .encode(),
                );
                return Ok(());
            }
            let typed = typed_address(&intention, c.is_memory());
            serve_login(c, address, intention.protocol, typed, &shared, counted)
        }
        other => Err(format!("unknown intent {other}")),
    }
}

/// The host and port a client typed (`ClientIntentionPacket`), the host cut at its first NUL,
/// where a proxy appends its own data (Floodgate's, Forge's marker). None for a memory
/// connection, whose client typed nothing, and for an empty host.
pub(super) fn typed_address(
    intention: &handshake::Intention,
    memory: bool,
) -> Option<(Arc<str>, u16)> {
    let host = intention.host.split('\0').next().unwrap_or_default();
    (!memory && !host.is_empty()).then(|| (host.into(), intention.port))
}

/// The older release a client's handshake states, when this server lets it join
/// (`horizon-accept-older-clients`): 26.3 down to 1.20.5. The client-direction adapter
/// also knows older releases whose server-direction layouts are not implemented.
pub(super) fn older_client(
    shared: &Shared,
    protocol: i32,
) -> Option<horizon_protocol::adapter::ServerVersion> {
    translatable_client(protocol).filter(|_| shared.config.accept_older_clients)
}

/// The older release of `protocol`, when a client of it can be translated for.
pub(super) fn translatable_client(
    protocol: i32,
) -> Option<horizon_protocol::adapter::ServerVersion> {
    use horizon_protocol::adapter::ServerVersion;
    ServerVersion::from_protocol(protocol).filter(|version| {
        version.at_most(ServerVersion::V26_4) && !version.at_most(ServerVersion::V1_20_3)
    })
}

pub(super) fn serve_status(
    c: &mut Connection,
    shared: &Shared,
    protocol: i32,
    address: Option<std::net::IpAddr>,
    virtual_host: &str,
) -> Result<(), String> {
    let e = |e: horizon_protocol::Error| e.to_string();
    let mut requested = false;
    loop {
        let (id, payload) = c.recv().map_err(e)?;
        match status::Serverbound::decode(id, &payload).map_err(e)? {
            // ServerStatusPacketListenerImpl: a second request disconnects.
            status::Serverbound::StatusRequest(_) if requested => return Ok(()),
            status::Serverbound::StatusRequest(_) => {
                requested = true;
                // A client this server lets join is told its own protocol, so its list shows it joinable.
                let shown = match older_client(shared, protocol) {
                    Some(_) => protocol,
                    None => PROTOCOL_VERSION,
                };
                // The mods may change the answer, or cancel it: the connection then closes.
                let Some(json) = shared.status_for(protocol, shown, address, virtual_host) else {
                    return Ok(());
                };
                c.send(
                    &status::Clientbound::StatusResponse(status::StatusResponse { json }).encode(),
                )
                .map_err(e)?;
                // The list got its entry: what the ping came for, however it ends now.
                super::super::flood::reached(super::super::flood::Stage::Answered);
            }
            status::Serverbound::PingRequest(p) => {
                c.send(&status::Clientbound::PongResponse(p).encode())
                    .map_err(e)?;
                return Ok(());
            }
            status::Serverbound::Unknown(..) => return Ok(()),
        }
    }
}

/// ServerLoginPacketListenerImpl.getUserName: the name and the address
/// (Connection.getLoggableAddress, `/ip:port` as InetSocketAddress prints it).
pub(super) fn user_name(
    name: &str,
    address: std::net::SocketAddr,
    log: &super::super::NetLog,
) -> String {
    if log.log_ips {
        format!("{name} (/{address})")
    } else {
        format!("{name} (<ip address withheld>)")
    }
}

/// ServerLoginPacketListenerImpl.disconnect: log the reason's text and send
/// it. Returns the text, for the "lost connection" line that follows.
pub(super) fn refuse(
    c: &mut Connection,
    shared: &Shared,
    thread: &str,
    user: &str,
    reason: &horizon_core::nbt::Tag,
) -> String {
    let text = log_disconnect(shared, thread, user, reason);
    login_disconnect(c, reason);
    text
}

/// The "Disconnecting" log line of a refusal; returns the reason's text.
pub(super) fn log_disconnect(
    shared: &Shared,
    thread: &str,
    user: &str,
    reason: &horizon_core::nbt::Tag,
) -> String {
    let text = shared
        .config
        .log
        .as_ref()
        .map(|log| horizon_protocol::text::plain(reason, &log.lang))
        .unwrap_or_default();
    if let Some(log) = &shared.config.log {
        (log.write)(thread, "INFO", &format!("Disconnecting {user}: {text}"));
    }
    text
}

/// ServerCommonPacketListenerImpl.handleCookieResponse in the configuration state: this server
/// sends no cookie request there, so an answer is unexpected (DISCONNECT_UNEXPECTED_QUERY) and
/// ends the connection with a configuration disconnect.
pub(super) fn refuse_cookie_in_configuration(
    c: &mut ConfigIo<'_>,
    shared: &Shared,
    user: &str,
) -> Result<Option<Parts>, String> {
    let reason = translatable("multiplayer.disconnect.unexpected_query_response", &[]);
    let text = log_disconnect(shared, "Server thread", user, &reason);
    // Through ConfigIo: with a payload manifest the queued writer owns the socket.
    c.disconnect(reason);
    lost(shared, user, &text);
    Ok(None)
}

/// ServerLoginPacketListenerImpl.onDisconnect, once the server thread sees
/// the connection closed: by a refusal, or by the client ("Disconnected").
pub(super) fn lost(shared: &Shared, user: &str, text: &str) {
    // Some of `text` comes from the client (its mod list): one log line, whatever it holds.
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if let Some(log) = &shared.config.log {
        (log.write)(
            "Server thread",
            "INFO",
            &format!("{user} lost connection: {text}"),
        );
    }
}
