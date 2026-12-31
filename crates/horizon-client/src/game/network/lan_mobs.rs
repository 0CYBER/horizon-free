//! Mobs and the guests of an open world: thin host wrapper over
//! [`horizon_gameplay::lan::mobs`].
use super::Game;
use horizon_client::{
    mobs::{MobEvent, PlayerView, Who},
    projectiles::{Hit, Projectile},
};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_gameplay::lan::mobs as gp;
use winit::keyboard::KeyCode;

pub(super) use horizon_gameplay::lan::mobs::{
    GuestViews, Present, acts_on_player, guest_bounds, omen_of, player_for,
};

impl Game<'_> {
    /// How mobs see each guest in play (`player_view` with the guest swapped in).
    pub(super) fn lan_guest_views(&mut self) -> GuestViews {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        let conns = gp::collect_guest_conns_for_views(&host.hub);
        let host_identity = if self.lan_acting_uuid.is_none() && !self.lan_acting_fake {
            match (self.level.player_uuid, self.player.as_ref()) {
                (Some(uuid), Some(p)) => u32::try_from(p.entity_id).ok().map(|id| (uuid, id)),
                _ => None,
            }
        } else {
            None
        };
        let mut views = Vec::new();
        for (conn, uuid, moved, hidden) in conns {
            let previous_host = self.guest_view_host;
            self.guest_view_host = host_identity;
            let view = self.guest_player_view(conn, Self::player_view);
            self.guest_view_host = previous_host;
            if let Some(Some(v)) = view {
                let mut v = gp::guest_view(v, uuid, moved, hidden);
                if let Some(name) = self
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(conn))
                    .map(|g| g.name.clone())
                {
                    v.team =
                        self.score.board.players_team(&name).map(|t| {
                            (std::sync::Arc::from(t.name.as_str()), t.allow_friendly_fire)
                        });
                }
                views.push((conn, v));
            }
        }
        views
    }

    /// `as_guest(conn, |g| g.player_view())`: light field-swapping view of guest `conn`.
    fn guest_player_view(
        &mut self,
        conn: u32,
        view: impl FnOnce(&Self) -> Option<PlayerView>,
    ) -> Option<Option<PlayerView>> {
        #[cfg(test)]
        if FULL.get() {
            return self.guest_view_in_a_turn(conn, view);
        }
        if !gate(11, self.lan_acting.is_none()) || !gate(12, self.lan_guest_swaps.is_empty()) {
            return self.guest_view_in_a_turn(conn, view);
        }
        let host = self.lan.as_mut()?;
        let i = host.hub.guests.connection_index(conn)?;
        let light = {
            let g = &host.hub.guests[i];
            gate(0, g.motion.is_some())
                && gate(1, !g.dead)
                && gate(2, g.health > 0.0)
                && gate(8, g.participates_online())
                && g.motion.as_ref().is_none_or(|m| {
                    gate(3, m.health.health().to_bits() == g.health.to_bits())
                        && gate(4, !m.health.dead_or_dying())
                        && gate(5, m.health.indicated_dir.is_none())
                        && gate(6, !m.teleported)
                        && gate(7, m.events.is_empty())
                })
        };
        if !light || !gate(10, self.guest_combat.contains_key(&conn)) {
            return self.guest_view_in_a_turn(conn, view);
        }
        #[cfg(test)]
        VIEWS.with_borrow_mut(|v| v.push((conn, true)));
        let host = self.lan.as_mut()?;
        let (mut body, name, uuid) = host.hub.guests.update(i, |g| {
            let motion = g.motion.take().expect("checked above");
            std::mem::swap(&mut self.inventory, &mut g.inventory);
            std::mem::swap(&mut self.armor, &mut g.armor);
            std::mem::swap(&mut self.offhand, &mut g.offhand);
            std::mem::swap(&mut self.equipment, &mut g.equipment);
            std::mem::swap(&mut self.potions.effects, &mut g.effects);
            (Some(*motion), g.name.clone(), g.uuid)
        });
        let g = &host.hub.guests[i];
        if let Some(m) = body.as_mut() {
            m.position = Vec3::new(g.position[0], g.position[1], g.position[2]);
            m.sprinting = g.sprinting;
            m.invulnerable = g.abilities.invulnerable || g.handover.is_some();
            m.health.food.food = g.food;
            m.health.food.saturation = g.saturation;
            m.entity_id = g.entity_id;
            m.ground.on_ground = g.on_ground;
            m.yaw = g.yaw;
            m.pitch = g.pitch;
            m.may_fly = g.abilities.may_fly;
            m.flying = g.abilities.flying;
            m.flying_speed = g.abilities.flying_speed;
            m.fall_flying = g.fall_flying;
            m.client_loaded = g.client_loaded() && !g.restart_protected();
            m.collision_exclusions.clone_from(&g.collision_exclusions);
        }
        let (position_yaw, selected) = ((g.yaw, g.pitch), g.selected);
        let (game_mode, vehicle, bed, sleep_timer, sneaking) =
            (g.game_mode, g.vehicle, g.bed, g.sleep_timer, g.sneaking);
        std::mem::swap(&mut self.player, &mut body);
        let (yaw, pitch) = (self.yaw, self.pitch);
        (self.yaw, self.pitch) = position_yaw;
        let selected = std::mem::replace(&mut self.selected, selected);
        let (mode, creative) = (self.mode, self.creative);
        self.mode = crate::game::game_mode::mode_from_id(game_mode);
        self.creative = self.mode == horizon_client::command::args::GameMode::Creative;
        let host_keys = std::mem::take(&mut self.keys);
        if sneaking {
            self.keys.insert(KeyCode::ShiftLeft);
        }
        let mut combat = self.guest_combat.remove(&conn).expect("checked above");
        std::mem::swap(&mut self.combat, &mut combat);
        let riding = std::mem::replace(&mut self.riding, vehicle);
        let sleeping = std::mem::replace(&mut self.sleeping, bed);
        let sleep_timer = std::mem::replace(&mut self.sleep_timer, sleep_timer);
        let acting = (
            self.lan_acting.replace(conn),
            self.lan_acting_name.replace(name),
            self.lan_acting_uuid.replace(uuid),
            std::mem::replace(&mut self.lan_acting_fake, false),
            std::mem::replace(&mut self.lan_acting_virtual_operator, false),
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| view(self)));
        (
            self.lan_acting,
            self.lan_acting_name,
            self.lan_acting_uuid,
            self.lan_acting_fake,
            self.lan_acting_virtual_operator,
        ) = acting;
        self.sleep_timer = sleep_timer;
        self.sleeping = sleeping;
        self.riding = riding;
        std::mem::swap(&mut self.combat, &mut combat);
        self.guest_combat.insert(conn, combat);
        self.keys = host_keys;
        (self.mode, self.creative) = (mode, creative);
        self.selected = selected;
        (self.yaw, self.pitch) = (yaw, pitch);
        std::mem::swap(&mut self.player, &mut body);
        let host = self.lan.as_mut().expect("host was present for the view");
        host.hub.guests.update(i, |g| {
            std::mem::swap(&mut self.inventory, &mut g.inventory);
            std::mem::swap(&mut self.armor, &mut g.armor);
            std::mem::swap(&mut self.offhand, &mut g.offhand);
            std::mem::swap(&mut self.equipment, &mut g.equipment);
            std::mem::swap(&mut self.potions.effects, &mut g.effects);
            let mut m = body.take().expect("the guest's body");
            m.sprinting = false;
            g.motion = Some(Box::new(m));
        });
        match result {
            Ok(view) => Some(view),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn guest_view_in_a_turn(
        &mut self,
        conn: u32,
        view: impl FnOnce(&Self) -> Option<PlayerView>,
    ) -> Option<Option<PlayerView>> {
        #[cfg(test)]
        VIEWS.with_borrow_mut(|v| v.push((conn, false)));
        self.as_guest(conn, |g| view(g))
    }

    pub(super) fn guest_identity(&self, conn: u32) -> Option<([i32; 4], u32)> {
        gp::guest_identity(&self.lan.as_ref()?.hub, conn)
    }

    pub(in crate::game) fn guest_entity_by_uuid(&self, uuid: [i32; 4]) -> Option<u32> {
        gp::guest_entity_by_uuid(&self.lan.as_ref()?.hub, uuid, |conn| {
            self.guest_identity(conn)
        })
    }

    pub(super) fn each_guest_hit(&mut self, f: impl FnMut(&mut Self)) {
        self.each_guest_hit_except(None, f);
    }

    pub(super) fn each_guest_hit_except(
        &mut self,
        except: Option<u32>,
        mut f: impl FnMut(&mut Self),
    ) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        for conn in gp::collect_guest_conns_for_hit(&host.hub, except) {
            self.guest_hit_by(conn, &mut f);
        }
    }

    pub(super) fn bind_mob_attacker(&mut self, id: u32, conn: Option<u32>) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        match gp::bind_mob_attacker_decision(&host.hub, &host.mob_players, &self.mobs, id, conn) {
            gp::BindAttackerDecision::KeepExisting => return,
            gp::BindAttackerDecision::ReleaseAbsentAndBind => self.release_absent_anger(),
            gp::BindAttackerDecision::Bind => {}
        }
        if let Some(host) = self.lan.as_mut() {
            match conn {
                Some(conn) => host.mob_players.insert(id, conn),
                None => host.mob_players.remove(&id),
            };
        }
    }

    pub(super) fn each_guest_hit_meeting_except(
        &mut self,
        area: Aabb,
        except: Option<u32>,
        mut f: impl FnMut(&mut Self),
    ) {
        for conn in self.guests_meeting_except(area, except) {
            self.guest_hit_by(conn, &mut f);
        }
    }

    pub(super) fn guests_meeting_except(&self, area: Aabb, except: Option<u32>) -> Vec<u32> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        gp::guests_meeting_except(&host.hub, self.lan_acting, area, except)
    }

    pub(super) fn lan_guest_mob_events(&mut self, events: &mut Vec<(u32, u32, MobEvent)>) {
        if events.is_empty() {
            return;
        }
        for (conn, mob, e) in super::creatures::RemainingActions::new(events) {
            self.guest_hit_by(conn, |g| g.guest_mob_event(mob, e));
        }
    }

    pub(super) fn guest_mob_event(&mut self, mob: u32, e: MobEvent) {
        if matches!(
            e,
            MobEvent::AttackPlayer(..)
                | MobEvent::AttackPlayerWithEffect { .. }
                | MobEvent::DamagePlayer { .. }
                | MobEvent::Sting {
                    target: Who::Player,
                    ..
                }
        ) {
            self.combat.melee_mob = Some(mob);
        }
        let _ = self.handle_mob_events(vec![e]);
        self.combat.melee_mob = None;
    }

    pub(super) fn lan_block_trigger_boxes(&self) -> Vec<([f64; 3], [f64; 3])> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        gp::guest_block_trigger_boxes(&host.hub.guests, &host.hub.config.dimension, |uuid| {
            self.staff_vanished(uuid)
        })
    }

    pub(super) fn lan_level_guests(
        &self,
    ) -> (
        Vec<([f64; 3], [f64; 3])>,
        Vec<[f64; 3]>,
        Vec<(Aabb, bool)>,
        Vec<(i32, i32, i32)>,
    ) {
        let Some(host) = self.lan.as_ref() else {
            return (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        };
        let capacity = host.hub.guests.len();
        let mut boxes = Vec::with_capacity(capacity);
        let mut fire = Vec::with_capacity(capacity);
        let mut hooks = Vec::new();
        let mut containers = Vec::new();
        for g in host.hub.guests.simulation_iter() {
            if self.staff_vanished(g.uuid) {
                continue;
            }
            if !g.dead
                && !self.lan_guest_swaps.contains(&g.conn)
                && let Some(hook) = host
                    .play
                    .get(&g.conn)
                    .and_then(|play| super::fishing::hook_in(&play.hook, self.dim))
            {
                hooks.push((hook.bounds(), hook.applies_block_effects()));
            }
            if !host.hub.here(g) || g.spectator() {
                continue;
            }
            fire.push(g.position);
            if g.loaded && g.body_present() {
                let b = guest_bounds(g);
                let (lo, hi) = (b.min_position(), b.max_position());
                boxes.push(([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]));
            }
            if let Some(pos) = g.menu.as_ref().and_then(|m| m.pos) {
                containers.push(pos);
            }
        }
        (boxes, fire, hooks, containers)
    }

    pub(super) fn lan_guest_feet(&self) -> Vec<([f64; 3], bool, u32)> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        gp::guest_feet(&host.hub, |uuid| self.staff_vanished(uuid))
    }

    fn projectile_guests(&self) -> impl Iterator<Item = &horizon_client::lan::guest::Guest> {
        self.lan
            .iter()
            .flat_map(|host| gp::projectile_guests(&host.hub))
    }

    pub(super) fn lan_projectile_targets(&self) -> Vec<(Who, Aabb)> {
        self.projectile_guests()
            .map(|g| (Who::Mob(g.entity_id as u32), guest_bounds(g)))
            .collect()
    }

    pub(super) fn lan_has_projectile_targets(&self) -> bool {
        self.projectile_guests().next().is_some()
    }

    pub(super) fn lan_projectile_guests_lazy(&self) -> bool {
        #[cfg(test)]
        if EAGER_PROJECTILE_GUESTS.get() {
            return false;
        }
        self.entity_section_scope().is_none()
    }

    pub(super) fn lan_projectile_guest_cells(
        &self,
        targets: &[(Who, Aabb)],
    ) -> (
        Vec<(Who, Aabb)>,
        horizon_client::projectile_reach::TargetCells,
    ) {
        #[cfg(test)]
        PROJECTILE_GUESTS_GATHERED.set(PROJECTILE_GUESTS_GATHERED.get() + 1);
        gp::projectile_guest_cells(self.lan.as_ref().map(|h| &h.hub), targets)
    }

    pub(super) fn lan_projectile_hit(&mut self, p: &Projectile, id: u32, at: Vec3) -> bool {
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        let conn = gp::find_projectile_hit_guest(&host.hub, id);
        if let Some(conn) = conn {
            self.guest_hit_by(conn, |g| {
                let hit = Hit::Entity {
                    who: Who::Player,
                    at,
                };
                let _ = g.projectile_hit(p, hit);
            });
        }
        conn.is_some()
    }

    pub(super) fn guest_hit_by<R>(
        &mut self,
        conn: u32,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        let (result, pushed) = self.as_guest(conn, |g| {
            let before = g.player.as_ref().map(|p| p.velocity);
            let result = f(g);
            let pushed = g
                .player
                .as_ref()
                .filter(|p| !p.health.sync_velocity && Some(p.velocity) != before)
                .map(|p| p.velocity);
            (result, pushed)
        })?;
        self.send_guest_motion(conn, pushed);
        Some(result)
    }

    pub(super) fn guest_struck_by<R>(
        &mut self,
        conn: u32,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Option<R> {
        let (result, sent) = self.as_guest(conn, |g| {
            let before = g.player.as_ref().map(|p| p.velocity);
            let result = f(g);
            let sent = g.player.as_mut().zip(before).and_then(|(p, before)| {
                std::mem::take(&mut p.health.sync_velocity)
                    .then(|| std::mem::replace(&mut p.velocity, before))
            });
            (result, sent)
        })?;
        self.send_guest_motion(conn, sent);
        Some(result)
    }

    pub(super) fn send_guest_motion(&self, conn: u32, velocity: Option<Vec3>) {
        if let Some(host) = self.lan.as_ref() {
            gp::send_guest_motion(&host.hub, conn, velocity);
        }
    }

    pub(super) fn lan_present(&self) -> Vec<Present> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        gp::present_guests(&host.hub, self.lan_acting, &self.potions.effects, |uuid| {
            self.staff_vanished(uuid)
        })
    }

    pub(super) fn acting_uuid(&self) -> [i32; 4] {
        gp::acting_uuid(self.lan_acting_uuid, self.level.player_uuid)
    }
}

/// A condition of the light view; in a test, one the test has switched off (`SKIP`, a bit a
/// condition) counts as met, to see which conditions the tests depend on.
#[inline(always)]
fn gate(i: u32, met: bool) -> bool {
    #[cfg(test)]
    if SKIP.get() >> i & 1 == 1 {
        return true;
    }
    #[cfg(not(test))]
    let _ = i;
    met
}

#[cfg(test)]
#[path = "lan_mobs/tests.rs"]
mod tests;

#[cfg(test)]
thread_local! {
    /// Test only: the conditions to treat as met.
    pub(super) static SKIP: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Test only: every view through a turn, as it was.
    pub(super) static FULL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test only: for each view, the connection and whether the light path made it.
    pub(super) static VIEWS: std::cell::RefCell<Vec<(u32, bool)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Test only: set, this thread's projectile passes gather the guests' boxes before their loop.
    pub(in crate::game) static EAGER_PROJECTILE_GUESTS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    /// Test only: how many times this thread's projectile passes gathered the guests' boxes.
    pub(in crate::game) static PROJECTILE_GUESTS_GATHERED: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[path = "tests/lan_mobs_views.rs"]
pub(crate) mod view_tests;
