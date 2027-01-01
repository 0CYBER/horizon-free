//! Players and the server's player lists with regions on (docs/server-levels.md#players-and-the-network):
//!
//! - **a join** goes to the region that owns the saved place, in whichever level it is: the server's thread admits
//!   the player (the login, their saved data) and hands them on in the same call, so it never ticks them. Ground no
//!   region owns gets a region of its own at that level's next turn (`Game::route_strays`);
//! - **a duplicate login** of a player a region holds: their region kicks them, by a task that follows the player;
//!   the new login waits for that leave, as it does on one thread;
//! - **ops, bans and the whitelist** are one set of lists every game shares. A change, wherever it was made (a
//!   command in a region, the console, the management API, the anticheat), bumps a counter every game reads at the
//!   start of its tick: each then gives its own players their permission levels and commands again, and sends away
//!   the ones a ban or the whitelist now refuses.
use super::Game;
use super::region_tasks::Arrival;
use horizon_core::nbt::Tag;
use std::sync::atomic::Ordering;

impl Game<'_> {
    /// The ops, bans or whitelist changed here: every other game checks its players against them at its next tick
    /// ([`Game::reconcile_server_lists`]).
    pub(super) fn server_lists_changed(&mut self) {
        if self.regions.reconciling_lists {
            return;
        }
        // This game does not mark the change seen: it checks its own players again too, against the lists as
        // they stand then, whoever wrote last.
        self.regions.global.lists.fetch_add(1, Ordering::Relaxed);
    }

    /// The start of a region's tick, and of the server's level pass with regions out: the lists changed since this
    /// game last looked, so its players get their levels again, and the ones the lists now refuse are kicked.
    pub(super) fn reconcile_server_lists(&mut self) {
        let rev = self.regions.global.lists.load(Ordering::Relaxed);
        if rev == self.regions.lists_seen {
            return;
        }
        self.regions.lists_seen = rev;
        let Some(lists) = self.server_lists.clone() else {
            return;
        };
        self.regions.reconciling_lists = true;
        self.sync_ops(&lists);
        self.kick_unlisted_players(&lists);
        self.kick_banned_players(&lists);
        self.regions.reconciling_lists = false;
    }

    /// Kicks the player `uuid` in the region that holds them (a task that follows them); nothing when no other
    /// game holds them.
    pub(super) fn kick_away(&mut self, uuid: u128, reason: Tag) {
        let away = (self.lan.as_ref()).and_then(|h| {
            (h.hub.roster_others_list().iter())
                .find(|e| e.uuid == uuid)
                .map(|e| e.conn)
        });
        if let Some(conn) = away {
            self.kick_away_conn(uuid, conn, reason);
        }
    }

    /// Kicks the player `uuid` as long as they are on `conn`: by the time the task runs they can have left, and be
    /// back with another connection.
    fn kick_away_conn(&mut self, uuid: u128, conn: u32, reason: Tag) {
        self.regions.tasks.entity(
            uuid,
            move |owner| {
                owner.kick_conn(conn, reason);
            },
            None,
            self.regions.abandoned.as_deref(),
        );
    }

    /// The players who logged in again from another place while a region holds them: each region kicks its own.
    pub(super) fn kick_away_duplicates(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let duplicates = std::mem::take(&mut host.hub.away_duplicates);
        for (uuid, conn) in duplicates {
            self.kick_away_conn(
                uuid,
                conn,
                horizon_protocol::text::translatable("multiplayer.disconnect.duplicate_login", &[]),
            );
        }
    }

    /// The player who just joined on `conn`, given to the region of their level that owns where they stand, as a
    /// task it runs at its next tick: the server's thread does not keep them. A place no region owns waits for its
    /// level's turn, where a region is made for it.
    pub(super) fn hand_joined_to_region(&mut self, conn: u32) {
        if self.regions.worker || self.regions.resident.is_empty() {
            return;
        }
        let Some((dim, position, rotation, chunk)) = self
            .lan
            .as_ref()
            .and_then(|h| h.hub.guest(conn))
            .filter(|g| g.placed && !g.held && g.left_reason.is_empty())
            .map(|g| {
                (
                    super::Dim::from_id(&g.dimension),
                    g.position,
                    [g.yaw, g.pitch],
                    g.chunk(),
                )
            })
        else {
            return;
        };
        let Some(set) = self.regions.resident.get(&dim) else {
            return;
        };
        let Some(owner) = set.shared.map.owner_of_chunk(chunk) else {
            return;
        };
        if !set.games.iter().any(|s| s.uid == owner.id) {
            return;
        }
        let Some(kit) = self.take_player_kit(conn, dim) else {
            return;
        };
        // Their packets wait for the region from now on.
        if let Some(host) = self.lan.as_mut() {
            host.hub.away.insert(conn);
        }
        self.bind_lan_residents();
        let arrival = Arrival {
            dim,
            position,
            rotation: Some(rotation),
            keep_motion: false,
        };
        self.regions.tasks.transfer_player(
            owner.id,
            kit,
            arrival,
            self.regions.abandoned.as_deref(),
        );
        self.regions.prof.joined_into_region();
        log::info!(
            "regions: the player who joined on connection {conn} goes to region {} of {}",
            owner.id,
            dim.id()
        );
    }

    /// `handleTeleportToEntityPacket` for a spectator whose target is a player another game holds (another region,
    /// another level): their place is read from the shared roster (at most a tick old) and the spectator is handed
    /// to whoever owns it. False when no other game holds a player `uuid`.
    pub(super) fn spectate_remote(&mut self, own: u32, uuid: u128) -> bool {
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        let Some(me) = host.hub.guest(own) else {
            return false;
        };
        let (my_uuid, my_dim) = (me.uuid, super::Dim::from_id(&me.dimension));
        let Some(place) = host
            .hub
            .roster_others_list()
            .into_iter()
            .find(|e| e.uuid == uuid && e.uuid != my_uuid)
            .and_then(|e| e.place)
        else {
            return false;
        };
        let dim = super::Dim::from_id(&place.dimension);
        if dim != my_dim
            && !self.server_player_travel_allowed(
                own,
                dim,
                crate::game::server_travel::TravelCause::Teleport,
            )
        {
            return true;
        }
        self.teleport_player_task(
            my_uuid,
            Arrival {
                dim,
                position: place.position,
                rotation: Some(place.rotation),
                keep_motion: false,
            },
        );
        true
    }
}
