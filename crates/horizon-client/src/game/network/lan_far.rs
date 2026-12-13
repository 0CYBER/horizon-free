//! Far terrain for a server's Horizon clients (`horizon_client::lod_net`): each
//! `horizon:lod` request is checked on its connection's network thread, and each
//! finished tile leaves from the thread that sampled it. All the tick does is
//! tell each player's seat where the player is: its position, its level and
//! that level's far terrain, unless the player's view of the terrain is
//! protected, at the end of every tick. A player about to be told of another
//! level (`Guest::send` of a `Respawn` or `Login`) is unsettled first, and
//! settled again here.
use super::{Dim, Game};

impl Game<'_> {
    /// Where each Horizon player is, for the requests and tiles of its seat.
    pub(super) fn settle_far_terrain(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        if host.far.is_none() {
            return;
        }
        let hub = &host.hub;
        let players: Vec<_> = hub
            .guests
            .iter()
            .filter_map(|g| {
                let seat = g.sender.far_seat()?;
                let protected = hub.terrain_protected(g.conn, &g.dimension);
                Some((seat, g.position, Dim::from_name(g.dimension), protected))
            })
            .collect();
        for (seat, position, dim, protected) in players {
            let source = if protected {
                None
            } else {
                self.lod_source_in(dim)
            };
            let save = if protected {
                None
            } else {
                self.save_in(dim)
            };
            seat.settle(position, dim.id(), source, save);
        }
    }
}

impl Game<'_> {
    /// Once a second, whatever kind of server this is, the average tick (the server's own clock)
    /// goes to the two things that give way to it: the far ring's reach (dedicated servers) and the
    /// number of far terrain's sampling threads that may work (`lan::brake`).
    pub(super) fn brake_far_work(&mut self) {
        let mspt = self.clock.average_nanos() as f64 / 1e6;
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if host.braked.elapsed() < std::time::Duration::from_secs(1) {
            return;
        }
        host.braked = std::time::Instant::now();
        if let Some(ring) = host.hub.far.as_mut() {
            ring.brake(mspt, host.hub.config.view_distance);
        }
        if let Some(service) = host.far.as_mut() {
            service.brake(mspt);
        }
    }
}
