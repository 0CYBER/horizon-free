//! Modern and legacy server list status pings.
use super::*;

/// Ask a server for its status (ServerStatusPinger): MOTD, players and the
/// round trip time in milliseconds.
/// A host name that resolves to nothing fails with [`horizon_protocol::Error::is_unknown_host`].
pub fn ping(
    address: &str,
    timeout: Duration,
) -> Result<(serde_json::Value, u128), horizon_protocol::Error> {
    let (json, pong) = ping_status(address, timeout, true)?;
    Ok((json, pong?))
}

/// [`ping`] with the status of a server that never answered the ping itself: vanilla shows what
/// arrived (`ServerStatusPinger`'s `handleStatusResponse` is its success). `keep_on_disk` is
/// whether the server's version is kept for the next start of the game.
pub fn ping_status(
    address: &str,
    timeout: Duration,
    keep_on_disk: bool,
) -> Result<(serde_json::Value, Result<u128, horizon_protocol::Error>), horizon_protocol::Error> {
    use horizon_protocol::packets::status;
    let (mut c, json) = status_exchange(address, timeout)?;
    server_version::remember(address, &json, keep_on_disk);
    let start = Instant::now();
    let mut pong = || {
        c.reader.set_deadline(Some(start + timeout), timeout)?;
        c.send(&status::Serverbound::PingRequest(status::Ping { time: 1 }).encode())?;
        let _ = c.recv()?;
        Ok(start.elapsed().as_millis())
    };
    let pong = pong();
    Ok((json, pong))
}

/// The status request and its answer, on the connection it came back on.
pub(super) fn status_exchange(
    address: &str,
    timeout: Duration,
) -> Result<(Connection, serde_json::Value), horizon_protocol::Error> {
    use horizon_protocol::packets::status;
    let (host, port, query) = parse_address_with_query(address)
        .ok_or_else(|| horizon_protocol::Error::new("Invalid address"))?;
    let (mut c, _, _) = open_server_socket(&host, port, timeout, false)?;
    // For the whole answer: a server sending it a byte at a time is not waited for.
    c.reader
        .set_deadline(Some(Instant::now() + timeout), timeout)?;
    c.send(
        &handshake::Serverbound::Intention(handshake::Intention {
            protocol: PROTOCOL_VERSION,
            host: format!("{host}{query}"),
            port,
            intent: handshake::STATUS,
        })
        .encode(),
    )?;
    c.send(&status::Serverbound::StatusRequest(Empty).encode())?;
    let (id, payload) = c.recv()?;
    let json = match status::Clientbound::decode(id, &payload)? {
        status::Clientbound::StatusResponse(s) => serde_json::from_str(&s.json)
            .map_err(|e| horizon_protocol::Error::new(e.to_string()))?,
        _ => return Err(horizon_protocol::Error::new("unexpected status reply")),
    };
    Ok((c, json))
}

/// `Mth.getInt(str, default)`.
pub(super) fn legacy_int(s: &str, default: i32) -> i32 {
    s.parse().unwrap_or(default)
}

/// `LegacyServerPinger.channelRead0` on the string after the 0xFF byte: split
/// on NUL (at most 6 parts) and the first part must be `§1`.
pub(super) fn parse_legacy_status(text: &str) -> Option<LegacyStatus> {
    let parts: Vec<&str> = text.splitn(6, '\0').collect();
    if parts.first() != Some(&"\u{a7}1") || parts.len() < 6 {
        return None;
    }
    Some(LegacyStatus {
        protocol: legacy_int(parts[1], 0),
        version: parts[2].to_owned(),
        motd: parts[3].to_owned(),
        players: legacy_int(parts[4], -1),
        max_players: legacy_int(parts[5], -1),
    })
}

/// `LegacyProtocolUtils.writeLegacyString`: the UTF-16 length, then UTF-16BE.
pub(super) fn write_legacy_string(out: &mut Vec<u8>, s: &str) {
    let units: Vec<u16> = s.encode_utf16().collect();
    out.extend_from_slice(&(units.len() as u16).to_be_bytes());
    for unit in units {
        out.extend_from_slice(&unit.to_be_bytes());
    }
}

/// `LegacyServerPinger.channelActive`: the 1.6 `0xFE 0x01 0xFA MC|PingHost` request.
pub(super) fn legacy_ping_request(host: &str, port: u16) -> Vec<u8> {
    let mut out = vec![254, 1, 250];
    write_legacy_string(&mut out, "MC|PingHost");
    let mut payload = vec![127];
    write_legacy_string(&mut payload, host);
    payload.extend_from_slice(&i32::from(port).to_be_bytes());
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(&payload);
    out
}

/// `ServerStatusPinger.pingLegacyServer`: ask a server that does not answer
/// the status handshake with the pre-1.7 ping.
pub fn ping_legacy(address: &str, timeout: Duration) -> Result<LegacyStatus, String> {
    let (host, port, query) = parse_address_with_query(address).ok_or("Invalid address")?;
    let (mut c, _, _) =
        open_server_socket(&host, port, timeout, false).map_err(|e| e.to_string())?;
    let e = |e: horizon_protocol::Error| e.to_string();
    // For the whole answer, as `status_exchange` gives it.
    c.reader
        .set_deadline(Some(Instant::now() + timeout), timeout)
        .map_err(e)?;
    c.writer
        .write_raw(&legacy_ping_request(&format!("{host}{query}"), port))
        .map_err(e)?;
    let head = c.reader.read_raw(3).map_err(e)?;
    if head[0] != 255 {
        return Err("unexpected legacy reply".into());
    }
    let units = usize::from(u16::from_be_bytes([head[1], head[2]]));
    let bytes = c.reader.read_raw(units * 2).map_err(e)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| u16::from_be_bytes(*p))
        .collect();

    parse_legacy_status(&String::from_utf16_lossy(&units))
        .ok_or_else(|| "unexpected legacy reply".to_owned())
}
