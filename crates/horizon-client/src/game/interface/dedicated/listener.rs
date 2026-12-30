use super::{
    Game, HubConfig, LanSettings, Lists, LoginGate, NameAndId, NetConfig, NetLog, OnlineMode,
    Result, ServerProperties, ban_screen, bind_address, events, forwarding_secret, log, log_from,
    png_size,
};
use horizon_client::{
    lan::{SecureChat, arrivals::Transfers},
    spans::startup,
};
use horizon_protocol::packets::configuration::{ServerLink, ServerLinkKind};
use std::sync::{Arc, Mutex};

struct Listener {
    net: NetConfig,
    transfers: Option<Transfers>,
}

impl Game<'_> {
    /// Both name resolution and a failed listen are logged startup refusals, not crashes.
    pub(super) fn listen_dedicated(
        &mut self,
        props: &ServerProperties,
        lists: &Arc<Mutex<Lists>>,
        port: u16,
        online: Option<Arc<OnlineMode>>,
        secure_chat: Arc<SecureChat>,
    ) -> Result<bool> {
        let net_step = startup::step("server.net_config");
        let Some(Listener { net, transfers }) =
            self.dedicated_listener(props, lists, port, online, secure_chat)?
        else {
            return Ok(false);
        };
        let config = HubConfig {
            allow_flight: props.allow_flight,
            default_game_mode: props.game_mode,
            guest_commands: true,
            force_game_mode: props.force_game_mode,
            hardcore: self.level.hardcore,
            view_distance: props.view_distance.clamp(2, 32),
            simulation_distance: props.simulation_distance,
            dimension: self.dim.id().to_owned(),
            levels: self.level_shapes.clone(),
            level_seeds: self.levels.runtime.seeds(),
            seed: self.level.seed,
            max_players: props.max_players.max(0) as usize,
            integrated: false,
        };
        let settings = LanSettings {
            port,
            guest_commands: true,
            force_game_mode: props.force_game_mode,
        };
        drop(net_step);
        let host_step = startup::step("server.lan_host");
        if let Err(e) = self.lan_host(settings, net, config) {
            warn_bind_failure(e);
            return Ok(false);
        }
        if let Some(transfers) = transfers
            && let Some(host) = self.lan.as_mut()
        {
            let s = &transfers.settings;
            log(
                "INFO",
                &format!(
                    "Transfers on (server.toml [transfer]): players expected for {} s ({} s at most, {} at once), frozen for {} ticks and held for {} ticks at most",
                    s.expect.as_secs(),
                    s.max_expect.as_secs(),
                    s.max_expected,
                    s.max_freeze_ticks,
                    s.max_hold_ticks
                ),
            );
            host.hub.transfers = Some(transfers);
        }
        drop(host_step);
        Ok(true)
    }

    fn dedicated_listener(
        &self,
        props: &ServerProperties,
        lists: &Arc<Mutex<Lists>>,
        port: u16,
        online: Option<Arc<OnlineMode>>,
        secure_chat: Arc<SecureChat>,
    ) -> Result<Option<Listener>> {
        let gate = login_gate(lists.clone());
        let bypass_lists = lists.clone();
        // DedicatedServer's constructor: `enable-code-of-conduct` reads the
        // `codeofconduct` folder, and a folder it can't read stops the start.
        let code_of_conducts = if props.code_of_conduct {
            horizon_client::lan::code_of_conduct::read(std::path::Path::new("codeofconduct"))?
        } else {
            Vec::new()
        };
        let favicon = std::fs::read("server-icon.png")
            .ok()
            .filter(|b| png_size(b) == Some((64, 64)));
        // Behind a Velocity proxy: `forwarding.secret` in the server folder, like the proxy's own file.
        let forwarding_secret = forwarding_secret(online.is_some())?;
        // `[transfer]` on: a player's only way in must be the proxy, or one who joins this server
        // directly finds the older copy of itself that a hand-over left here, and items double.
        let transfers = self.options.transfers.clone().map(Transfers::new);
        if transfers.is_some() && forwarding_secret.is_none() {
            return Err("server.toml's [transfer] is on, but players can join this server without the proxy: \
                 turn on Velocity forwarding (forwarding.secret, docs/velocity-forwarding.md) or turn [transfer] off"
                .into());
        }
        // What the server keeps of the far terrain it samples (read before any is).
        horizon_client::lod_net::configure(horizon_client::lod_net::Caches::from_properties(
            props.raw.get(horizon_client::lod_net::MEMORY_PROPERTY),
            props.raw.get(horizon_client::lod_net::DISK_PROPERTY),
        ));
        let accept_older_clients = props
            .raw
            .get(horizon_client::lan::ACCEPT_OLDER_CLIENTS)
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
        // `server-ip` goes through vanilla's `InetAddress.getByName`: a name
        // binds the address it names, and one that names nothing fails the
        // start instead of quietly listening on every interface.
        let bind = match bind_address(&props.server_ip) {
            Ok(bind) => bind,
            Err(e) => {
                warn_bind_failure(e);
                return Ok(None);
            }
        };
        let net = NetConfig {
            bind,
            port,
            motd: props.motd.clone(),
            max_players: props.max_players.max(0) as usize,
            compression_threshold: props.network_compression_threshold,
            rate_limit: props.rate_limit,
            enable_status: props.enable_status,
            allowed_connection_ids: props.allowed_connection_id_list(),
            status_contact_details: props.status_contact_details.clone(),
            enable_legacy_status: props.enable_legacy_status,
            hide_online_players: props.hide_online_players,
            favicon,
            secure_chat: Some(secure_chat),
            accepts_transfers: props.accepts_transfers,
            announce: false,
            listen: true,
            bypasses_limit: Some(Arc::new(move |uuid| {
                bypass_lists
                    .lock()
                    .unwrap()
                    .ops
                    .entries()
                    .iter()
                    .any(|e| e.user.id == uuid && e.bypasses_player_limit)
            })),
            gate: Some(gate),
            online,
            forwarding_secret,
            arrivals: transfers.as_ref().map(|t| t.expected.clone()),
            log: Some(NetLog {
                write: Arc::new(log_from),
                lang: Arc::new(horizon_client::net::load_language(&self.options.resources)),
                log_ips: props.log_ips,
            }),
            resource_pack: props.resource_pack.clone(),
            code_of_conducts,
            // DedicatedServer.serverLinks: `bug-report-link` as the only link
            // (ServerLinks.KnownLinkType.BUG_REPORT is id 0).
            levels: self.level_shapes.clone(),
            horizon_clients_only: props
                .raw
                .get(horizon_client::lan::HORIZON_CLIENTS_ONLY)
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("true")),
            accept_older_clients,
            // The packets of every release from 1.20.5 to 26.2 are translated now, so a server that accepts
            // older clients lets them play.
            older_clients_play: accept_older_clients,
            lod_distance: horizon_client::lod_net::distance_property(
                props.raw.get(horizon_client::lod_net::PROPERTY),
            ),
            server_links: server_links(&props.bug_report_link),
            owner_profile: None,
            singleplayer_profile: None,
        };
        Ok(Some(Listener { net, transfers }))
    }
}

fn login_gate(gate_lists: Arc<Mutex<Lists>>) -> LoginGate {
    Arc::new(move |address, uuid, name| {
        // `ServerActivityMonitor.reportLoginActivity`: a login attempt, however it ends. The management
        // protocol's `server/activity` notification is rate limited from these.
        events::record_server("login_activity", serde_json::json!({}));
        let user = NameAndId {
            id: uuid,
            name: name.to_owned(),
        };
        let refusal = gate_lists.lock().unwrap().login_refusal(address, &user);
        let (text, ban) = refusal?;
        // The lists are free again: a mod's `player_login_refused` may read them.
        Some(match ban {
            Some(ban) => {
                ban_screen::BAN_SCREEN.text(&user, address.ip(), ban, text, ban_screen::WAIT)
            }
            None => text,
        })
    })
}

fn server_links(link: &str) -> Vec<ServerLink> {
    if link.is_empty() {
        Vec::new()
    } else if super::super::server_links::valid_untrusted_uri(link) {
        vec![ServerLink {
            kind: ServerLinkKind::Known(0),
            link: link.to_owned(),
        }]
    } else {
        log("WARN", &format!("Failed to parse bug link {link}"));
        Vec::new()
    }
}

fn warn_bind_failure(e: impl std::fmt::Display) {
    log("WARN", "**** FAILED TO BIND TO PORT!");
    log("WARN", &format!("The exception was: {e}"));
    log("WARN", "Perhaps a server is already running on that port?");
}
