//! `LivingEntity.pushEntities`'s cramming damage for a server player (#20869).
//!
//! Each player's turn asks which pushable entities stand in its box. The other players come from the guest list's
//! index of their boxes (`GuestList::each_meeting`) and the mobs from a grid of their boxes kept while the mob list
//! is not written (`SeenGrid`), so a crowd of n players no longer costs n² box tests. Both hand over exactly the
//! entities a walk over all of them finds, in another order; only the counts are read, so the order does not matter.
use super::super::Game;
use horizon_client::{
    gamerules::vanilla::MAX_ENTITY_CRAMMING,
    join_seq::ListStamp,
    lan::guest::Guest,
    mobs::{Mob, seen_grid::SeenGrid},
    scoreboard::{Team, pushable_by},
};
use horizon_core::geometry::Aabb;
use horizon_core::random::RandomSource;
use std::cell::RefCell;

#[cfg(test)]
thread_local! {
    /// A test sets this to make the cramming check walk every guest and mob (`Some(false)`), the reference the
    /// indexes are compared with.
    pub(in crate::game) static TEST_GRID: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether the cramming check reads the indexes of the boxes (always, but in a test that sets otherwise).
fn cramming_grid() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_GRID.get() {
        return on;
    }
    true
}

/// Up to this many mobs a query tests each of them.
const FEW_MOBS: usize = 8;

/// The grid of the mob list's boxes, for the list as it stood at the stamp it was built at (any write to the list
/// gives it a new stamp, and no two lists share one).
#[derive(Default)]
struct MobBoxes {
    built: Option<(ListStamp, SeenGrid)>,
    /// The stamp the last query walked the mobs at: a grid is built when a second query finds the list unwritten
    /// since, so a list written between every two queries costs walks only, as before.
    walked: Option<ListStamp>,
    near: Vec<u32>,
}

thread_local! {
    static MOB_BOXES: RefCell<MobBoxes> = RefCell::default();
}

/// What the cramming check counts in a box: the pushable entities, and how many of them ride nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::game) struct Crowd {
    pub(in crate::game) all: usize,
    pub(in crate::game) unridden: usize,
}
impl Crowd {
    fn add(&mut self, riding: bool) {
        self.all += 1;
        self.unridden += usize::from(!riding);
    }
}

/// `Player.isPushable` for another guest, as the check asks it: alive, not a spectator and not on a ladder or vine
/// (`Player.onClimbable` is false while flying); and placed in the level in place (`here`) and loaded.
fn guest_pushable(hub: &horizon_client::lan::hub::Hub, acting: Option<u32>, g: &Guest) -> bool {
    let climbing = !g.abilities.flying && g.motion.as_ref().is_some_and(|m| m.on_climbable);
    hub.here(g)
        && g.loaded
        && !g.dead
        && !g.spectator()
        && !climbing
        && acting
            .and_then(|conn| hub.guest(conn))
            .is_none_or(|viewer| hub.sees_from(viewer, g.uuid))
}

impl Game<'_> {
    /// `ServerPlayer.pushEntities` -> `LivingEntity.pushEntities`, its cramming check, for the
    /// player the server acts for: with `maxEntityCramming` or more pushable entities in its box
    /// (`Level.getPushableEntities`: mobs, other players, boats and minecarts the teams'
    /// collision rules let it push), a quarter of the ticks (`random.nextInt(4)`) hurt it by 6
    /// (`minecraft:cramming`) when as many of them ride nothing. `ServerPlayer` runs it only while
    /// the tick rate runs normally. The pushes themselves move only the server's copy, which the
    /// player's own moves overwrite, so they are left out.
    pub(in crate::game) fn player_cramming(&mut self) {
        if self.remote.is_some() || !self.clock.runs_normally() {
            return;
        }
        let limit = self.ui.rules.int_at(MAX_ENTITY_CRAMMING);
        if limit <= 0 {
            return;
        }
        let Some(own) = self.player.as_ref().map(|p| p.bounds()) else {
            return;
        };
        let crowd = self.cramming_crowd(own, cramming_grid());
        // `size > maxCramming - 1`, with `maxCramming` above 0.
        if (crowd.all as i64) < i64::from(limit) {
            return;
        }
        let Some(p) = self.player.as_mut() else {
            return;
        };
        if p.random.next_int_bound(4).unwrap_or(1) != 0 {
            return;
        }
        if crowd.unridden as i64 >= i64::from(limit) {
            self.hurt_player_by("minecraft:cramming", 6.0);
        }
    }

    /// The pushable entities in the acting player's box `own`: read from the indexes (`grid`) or walked, with the
    /// same answer.
    pub(in crate::game) fn cramming_crowd(&self, own: Aabb, grid: bool) -> Crowd {
        let own_team = self.player_team();
        if grid {
            self.crowd_in(own, self.lan_acting, Some(own_team), usize::MAX)
        } else {
            self.crowd_walk(own, own_team)
        }
    }

    /// The walk over every mob and guest: the reference the indexes are compared with.
    fn crowd_walk(&self, own: Aabb, own_team: Option<&Team>) -> Crowd {
        let mut crowd = Crowd::default();
        for m in self.mobs.iter() {
            if !m.removed
                && m.bounds().intersects(own)
                && m.pushable()
                && pushable_by(own_team, self.mob_team_of(m), true)
            {
                crowd.add(m.extra.mount.is_some());
            }
        }
        if let Some(host) = self.lan.as_ref() {
            for g in host.hub.guests.iter() {
                if Some(g.conn) != self.lan_acting
                    && guest_pushable(&host.hub, self.lan_acting, g)
                    && g.bounds().intersects(own)
                    && pushable_by(own_team, self.score.board.players_team(&g.name), true)
                {
                    crowd.add(g.vehicle.is_some());
                }
            }
        }
        self.vehicles_in(own, Some(own_team), &mut crowd);
        crowd
    }

    /// The pushable entities in `own`, read from the indexes. `acting`: the guest whose box it is (left out).
    /// `team`: the owner's team, for the teams' collision rules; None leaves the rules out (a superset). Counting
    /// may stop once `enough` are found.
    fn crowd_in(
        &self,
        own: Aabb,
        acting: Option<u32>,
        team: Option<Option<&Team>>,
        enough: usize,
    ) -> Crowd {
        let mut crowd = Crowd::default();
        self.mobs_meeting_box(own, |m| {
            if crowd.all < enough
                && !m.removed
                && m.bounds().intersects(own)
                && m.pushable()
                && team.is_none_or(|t| pushable_by(t, self.mob_team_of(m), true))
            {
                crowd.add(m.extra.mount.is_some());
            }
        });
        if let Some(host) = self.lan.as_ref() {
            let board = &self.score.board;
            // The index hands over only the guests whose box meets `own`: the cheap tests first.
            host.hub.guests.each_meeting(own, |_, g| {
                if crowd.all < enough
                    && Some(g.conn) != acting
                    && guest_pushable(&host.hub, acting, g)
                    && team.is_none_or(|t| pushable_by(t, board.players_team(&g.name), true))
                {
                    crowd.add(g.vehicle.is_some());
                }
            });
        }
        if crowd.all < enough {
            self.vehicles_in(own, team, &mut crowd);
        }
        crowd
    }

    /// The boats and minecarts in `own` (`team` as for [`Self::crowd_in`]): few, walked.
    fn vehicles_in(&self, own: Aabb, team: Option<Option<&Team>>, crowd: &mut Crowd) {
        let vehicle_team = |id: u32| {
            if self.score.board.teams.is_empty() {
                None
            } else {
                self.team_with_owner(id, || None)
            }
        };
        let rule = |id: u32| team.is_none_or(|t| pushable_by(t, vehicle_team(id), true));
        for b in self.boats.iter() {
            if b.bounds().intersects(own) && rule(b.id) {
                crowd.add(self.vehicle_rides(b.id));
            }
        }
        for c in self.carts.iter() {
            if c.bounds().intersects(own) && rule(c.id) {
                crowd.add(self.vehicle_rides(c.id));
            }
        }
    }

    /// Hands `f` every mob whose box may meet `area` (a superset: `f` still tests the box), each once: from a grid
    /// of the mobs' boxes while the mob list is unwritten since it was built, else every mob.
    fn mobs_meeting_box(&self, area: Aabb, mut f: impl FnMut(&Mob)) {
        if self.mobs.len() > FEW_MOBS {
            let stamp = self.mobs.stamp();
            let near = MOB_BOXES.with_borrow_mut(|cache| {
                if cache.built.as_ref().is_none_or(|(s, _)| *s != stamp) {
                    if cache.walked != Some(stamp) {
                        cache.walked = Some(stamp);
                        return None;
                    }
                    cache.built = Some((stamp, SeenGrid::new(self.mobs.iter().map(Mob::bounds))));
                }
                let mut near = std::mem::take(&mut cache.near);
                let grid = cache.built.as_ref().map(|(_, grid)| grid);
                if grid.is_some_and(|grid| grid.candidates(area, &mut near)) {
                    Some(near)
                } else {
                    cache.near = near;
                    None
                }
            });
            if let Some(near) = near {
                for &j in &near {
                    f(&self.mobs[j as usize]);
                }
                MOB_BOXES.with_borrow_mut(|cache| cache.near = near);
                return;
            }
        }
        for m in self.mobs.iter() {
            f(m);
        }
    }
}

#[cfg(test)]
#[path = "player_cramming_grid_tests.rs"]
mod grid_tests;
