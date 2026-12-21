//! How many play on a Minecraft server, by the server-list status ping every client sends to show
//! a server in its Multiplayer list (vanilla's `ServerStatusPinger`): a handshake asking for the
//! status state, a status request, and the server's JSON answer. Nothing about the asker is sent.
//!
//! The launcher shows the official server's count beside "N playing now", and the telemetry
//! server writes it down every minute for playhorizon.dev/stats (`history`, the `official`
//! series). [`OFFICIAL_ADDRESS`] is the official server's built-in address for both; the launcher
//! takes the current one from `launcher/links.json`.
use std::time::Duration;

use horizon_platform::protocol::server_status;
pub use horizon_platform::protocol::server_status::{
    DEFAULT_PORT, read_answer, request, split_address,
};

/// Horizon's official survival server (SMP), from `horizon_addresses`. The launcher's server list
/// offers the same entry (`launcher/src/server_list.rs`) until links.json names another; the
/// telemetry server's `HORIZON_TELEMETRY_OFFICIAL_SERVER` overrides it there.
pub const OFFICIAL_ADDRESS: &str = horizon_addresses::OFFICIAL_SERVER;

/// The official server's earlier addresses ([`horizon_addresses::OFFICIAL_SERVER_PREVIOUS`]).
pub const OFFICIAL_PREVIOUS: &[&str] = horizon_addresses::OFFICIAL_SERVER_PREVIOUS;

/// [`OFFICIAL_ADDRESS`] with the port its SRV record gives, for askers that don't look SRV up
/// (the telemetry server).
pub const OFFICIAL_STATUS_ADDRESS: &str = horizon_addresses::OFFICIAL_SERVER_STATUS;

/// The players part of a status answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Players {
    pub online: u64,
    pub max: u64,
}

fn counts(players: server_status::Players) -> Players {
    Players {
        online: players.online,
        max: players.max,
    }
}

/// Asks `address` for its status within `timeout` -- one deadline for the whole exchange
/// (connect, write, answer), so a server sending slowly cannot hold the call past it -- and
/// returns its player count. The deadline starts once the name is resolved; looking the name
/// (and the address's SRV record, by the caller) up keeps the system resolver's own timeouts.
pub fn players(address: &str, timeout: Duration) -> Result<Players, String> {
    server_status::players(address, timeout).map(counts)
}

/// [`players`], connecting to `target` instead: where the address's SRV record leads. The
/// handshake still names the address, as vanilla's status ping does.
pub fn players_at(
    address: &str,
    target: (&str, u16),
    timeout: Duration,
) -> Result<Players, String> {
    server_status::players_at(address, target, timeout).map(counts)
}

/// `players.online` and `players.max` from a status answer.
pub fn parse_players(json: &str) -> Result<Players, String> {
    server_status::parse_players(json).map(counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_counts_keep_online_and_max_separate() {
        assert_eq!(
            parse_players(r#"{"players":{"online":12,"max":100}}"#).unwrap(),
            Players {
                online: 12,
                max: 100
            }
        );
        assert_eq!(
            parse_players(r#"{"players":{"online":3}}"#).unwrap(),
            Players { online: 3, max: 0 }
        );
        assert!(parse_players(r#"{"players":{"max":5}}"#).is_err());
    }
}
