//! Mobs and the guests of an open world. A mob's tick starts with one player
//! as its own (`MobWorld.player`, `Who::Player`): the player it is bound to,
//! or the nearest. With guests on, the tick also sees every player of the
//! level (`mobs/level_players.rs`), as vanilla's goals scan `Level.players()`,
//! and a goal that picks another one makes them the tick's player; the mob
//! keeps the guest it targets until it lets go. What it then does to
//! `Who::Player` (hits, pushes, fire, its projectiles) runs with that guest
//! swapped in.
use super::Game;
use horizon_client::{
    mobs::{Mob, MobEvent, PlayerView, Species, Who},
    projectiles::{Hit, Projectile},
};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_protocol::packets::play::{self, Clientbound as C};
use winit::keyboard::KeyCode;

/// The guests mobs can see this tick, by connection.
pub(super) type GuestViews = Vec<(u32, PlayerView)>;

/// The player a mob sees this tick: `None` for the host, else a guest.
/// A mob's target is one player (`Mob.getTarget` is an entity): while it has
/// one, it keeps that player, host or guest, as long as they are in play, and
/// its goals drop a target that stopped being valid; it never passes to
/// another player. A mob that a guest hurt in the last 100 ticks
/// (`LivingEntity.getLastHurtByMob`), or an angry golem, keeps that guest while
/// they are still a valid target; otherwise it sees the nearest player
/// (`TargetingConditions`: alive, neither creative nor spectator), or the
/// nearest one that is not a spectator if none qualifies. A player a goal
/// picked (`MobWorld::see_player`) stays while its hold lasts.
///
/// The second value: the mob is bound to that player (an owner, a holder, an
/// attacker), so its goals don't pick another one.
pub(super) fn player_for(
    m: &Mob,
    host: Option<&PlayerView>,
    guests: &GuestViews,
    bound: Option<u32>,
) -> (Option<u32>, bool) {
    // Warden.hurtServer reacts even to a hit refused by the cooldown.
    // Bind its actual player before the queued reaction reads Who::Player.
    if let Some(warden) = &m.extra.warden {
        for uuid in warden.hurt_players() {
            if host.is_some_and(|v| v.uuid == uuid) {
                return (None, true);
            }
            if let Some((conn, _)) = guests.iter().find(|(_, v)| v.uuid == uuid) {
                return (Some(*conn), true);
            }
        }
    }
    // A tame cat reads its owner wherever they are while they sleep, or just
    // woke up (`CatRelaxOnOwnerGoal` uses `getOwner`, not the nearest player).
    if m.species() == Species::Cat
        && m.extra.tame
        && let Some(owner) = m.extra.owner
    {
        let asleep = |v: &PlayerView| v.uuid == owner && (v.sleeping || v.sleep_timer > 0);
        if host.is_some_and(asleep) {
            return (None, true);
        }
        if let Some((conn, _)) = guests.iter().find(|(_, v)| asleep(v)) {
            return (Some(*conn), true);
        }
    }
    // Neutral mob anger (`NeutralMob` keeps the angry-at UUID) outlasts the
    // 100 ticks of `getLastHurtByMob`: while it lasts, the mob keeps that
    // player, not whoever is nearest.
    let angry = m.extra.angry_at == Some(Who::Player)
        || (m.extra.anger > 0 && m.extra.piglin.angry_at == Some(Who::Player))
        || (m.species() == Species::Bee
            && horizon_client::mobs::bee::get(m).and_then(|b| b.angry_at) == Some(Who::Player));
    let targeting = m.ai.target == Some(Who::Player)
        || angry
        || m.ai.last_hurt_by == Some(Who::Player)
            && (m.age as i32).wrapping_sub(m.ai.last_hurt_by_time) <= 100;
    // Keep an absent guest's slot empty until the goals release it. A new
    // connection can take that slot only for the same UUID. An explicit
    // rebind (e.g. another player hitting the mob) supersedes this memory.
    if targeting && let Some(conn) = bound {
        if let Some((old, uuid)) = m.ai.guest_identity
            && old == conn
            && !guests.iter().any(|(id, _)| *id == conn)
            && let Some((new, _)) = guests.iter().find(|(_, v)| v.uuid == uuid)
        {
            return (Some(*new), true);
        }
        return (Some(conn), true);
    }
    // A tame wolf, cat or parrot sees its owner (`TamableAnimal.getOwner`), while they
    // are in play, whoever is nearer. Not while it targets or was just hurt by
    // a player: then `Who::Player` is that attacker, whoever it is, and the
    // owner goals ignore it until the wolf lets go.
    if !targeting
        && matches!(m.species(), Species::Wolf | Species::Cat | Species::Parrot)
        && m.extra.tame
        && let Some(owner) = m.extra.owner
    {
        if host.is_some_and(|v| v.alive && v.uuid == owner) {
            return (None, true);
        }
        if let Some((conn, _)) = guests.iter().find(|(_, v)| v.alive && v.uuid == owner) {
            return (Some(*conn), true);
        }
    }
    // A mob on a player's lead follows and measures its rope against the
    // player who holds it, not whoever is nearest or in survival mode.
    if m.extra.leash == Some(horizon_client::mobs::leash::Holder::Player)
        && let Some(holder) = m.extra.leash_player
    {
        if host.is_some_and(|v| v.uuid == holder) {
            return (None, true);
        }
        if let Some((conn, _)) = guests.iter().find(|(_, v)| v.uuid == holder) {
            return (Some(*conn), true);
        }
    }
    // A warden or allay with a vibration on its way sees the player it came
    // from, not the nearest: the info names that one player by UUID
    // (`source_uuid`, a guest boat driver's splash included, or the
    // projectile owner's), and what it does when the vibration arrives —
    // the warden's anger above all — reads the player this tick sees. Seeing
    // a nearer guest would put that anger on the wrong player. A player
    // vibration with no UUID is the window player's own (a guest's context
    // always names its guest), so the host is seen, not the nearest guest.
    if let Some(player) = vibration_player(m) {
        match player {
            VibrationPlayer::Host => return (None, true),
            VibrationPlayer::Named(uuid) => {
                if host.is_some_and(|v| v.uuid == uuid) {
                    return (None, true);
                }
                if let Some((conn, _)) = guests.iter().find(|(_, v)| v.uuid == uuid) {
                    return (Some(*conn), true);
                }
            }
        }
    }
    let aimed = m.ai.target == Some(Who::Player);
    let held = m.ai.player_hold > m.age as i32;
    choose(m.position, targeting, aimed, held, host, guests, bound)
}

/// The player a mob's pending vibration names: the source player, or the
/// player who shot the projectile (`owner`) — by the UUID its info saved
/// when the event was posted, or the window player when it saved none (a
/// guest's context always carries its UUID, the window player's never
/// does). A loaded vibration's info has no live source or owner, so a
/// `None` source or owner with a UUID counts too (a mob's UUID names no
/// player view and falls through). `None` when no vibration is travelling
/// or waiting, or it names no player.
fn vibration_player(m: &Mob) -> Option<VibrationPlayer> {
    let data = match (&m.extra.warden, &m.extra.allay) {
        (Some(w), _) => Some(&w.vibration),
        (_, Some(a)) => Some(&a.vibration),
        _ => None,
    }?;
    let pending = [data.current, data.selector.current.map(|(info, _)| info)];
    for info in pending.into_iter().flatten() {
        if (info.source == Some(Who::Player.into()) || info.source.is_none())
            && let Some(uuid) = info.source_uuid
        {
            return Some(VibrationPlayer::Named(uuid));
        }
        if (info.owner == Some(Who::Player) || info.owner.is_none())
            && let Some(uuid) = info.owner_uuid
        {
            return Some(VibrationPlayer::Named(uuid));
        }
        if info.source == Some(Who::Player.into()) || info.owner == Some(Who::Player) {
            return Some(VibrationPlayer::Host);
        }
    }
    None
}

/// [`vibration_player`]'s answer: the window player, or the named player by
/// the UUID its info saved.
enum VibrationPlayer {
    Host,
    Named([i32; 4]),
}

fn choose(
    at: Vec3,
    targeting: bool,
    aimed: bool,
    held: bool,
    host: Option<&PlayerView>,
    guests: &GuestViews,
    bound: Option<u32>,
) -> (Option<u32>, bool) {
    let targetable = |v: &PlayerView| v.alive && !v.creative && !v.spectator && !v.hidden;
    if aimed {
        match bound {
            Some(conn) if guests.iter().any(|(c, _)| *c == conn) => return (Some(conn), true),
            None if host.is_some() => return (None, true),
            _ => {}
        }
    }
    if targeting {
        // Keep a hidden bound player while pending retaliation/anger state
        // remains so `Who::Player` does not rebind to an innocent bystander.
        let keep = |v: &PlayerView| targetable(v) || v.hidden;
        match bound {
            Some(conn) if guests.iter().any(|(c, v)| *c == conn && keep(v)) => {
                return (Some(conn), true);
            }
            None if host.is_some_and(keep) => return (None, true),
            _ => {}
        }
    }
    // A goal's or sensor's pick, while its hold lasts and the player is in play.
    if held {
        let in_play = |v: &PlayerView| v.alive && !v.spectator;
        match bound {
            Some(conn) if guests.iter().any(|(c, v)| *c == conn && in_play(v)) => {
                return (Some(conn), false);
            }
            None if host.is_some_and(in_play) => return (None, false),
            _ => {}
        }
    }
    let d = |v: &PlayerView| at.distance_squared(v.position);
    let nearest = |ok: &dyn Fn(&PlayerView) -> bool| {
        let mut best = host.filter(|v| ok(v)).map(|v| (None, d(v)));
        for (conn, v) in guests.iter().filter(|(_, v)| ok(v)) {
            if best.is_none_or(|(_, b)| d(v) < b) {
                best = Some((Some(*conn), d(v)));
            }
        }
        best
    };
    let conn = nearest(&targetable)
        .or_else(|| nearest(&|v: &PlayerView| v.alive && !v.spectator && !v.hidden))
        .and_then(|(conn, _)| conn);
    (conn, false)
}

/// The events of a mob's tick that act on the player it sees.
pub(super) fn acts_on_player(e: &MobEvent) -> bool {
    matches!(
        e,
        MobEvent::AttackPlayer(..)
            | MobEvent::CubeHurtPlayer { .. }
            | MobEvent::AttackPlayerWithEffect { .. }
            | MobEvent::Sting {
                target: Who::Player,
                ..
            }
            | MobEvent::DamagePlayer { .. }
            | MobEvent::SonicBoom {
                target: Who::Player,
                ..
            }
            | MobEvent::Push {
                target: Who::Player,
                ..
            }
            | MobEvent::Knockback {
                target: Who::Player,
                ..
            }
            | MobEvent::KnockbackIfHit {
                target: Who::Player,
                ..
            }
            | MobEvent::RememberHurtTarget {
                target: Who::Player,
                ..
            }
            | MobEvent::StabDismount {
                target: Who::Player,
            }
            | MobEvent::Ignite(Who::Player, _)
            | MobEvent::IgniteIfHit(Who::Player, _)
            | MobEvent::IronGolemHit {
                target: Who::Player,
                ..
            }
            | MobEvent::EffectPlayer { .. }
            | MobEvent::AxolotlSupportPlayer { .. }
            | MobEvent::ParrotToShoulder { .. }
    )
}

/// A guest's `player_view`, taken with their state swapped in, as the mobs see
/// them. Their last attacker and last victim stay: a tamed wolf defends and
/// helps whoever owns it (`OwnerHurtByTargetGoal`, `OwnerHurtTargetGoal`), and
/// the window's own player is a guest of its server thread.
fn guest_view(mut v: PlayerView, uuid: u128, moved: [f64; 3], hidden: bool) -> PlayerView {
    v.velocity = Vec3::new(moved[0], moved[1], moved[2]);
    v.uuid = horizon_client::lan::playerdata::uuid_ints(uuid);
    v.allies = Default::default();
    v.remote = true;
    v.hidden = hidden;
    v
}

impl Game<'_> {
    /// How mobs see each guest in play (`player_view` with the guest swapped
    /// in).
    pub(super) fn lan_guest_views(&mut self) -> GuestViews {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        let conns: Vec<(u32, u128, [f64; 3], bool)> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g) && g.loaded && !g.dead && !g.is_fake())
            .map(|g| {
                let moved = [0, 1, 2].map(|k| g.position[k] - g.previous_position[k]);
                let hidden = host.hub.hidden.contains_key(&g.uuid);
                (g.conn, g.uuid, moved, hidden)
            })
            .collect();
        // The host's identity, for the views below: while a guest is swapped
        // in, the host is in neither the body in place nor the guest list,
        // so a hurt record naming the host by entity id resolves through
        // `guest_view_host` (`hurt_mob_who`).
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
                let mut v = guest_view(v, uuid, moved, hidden);
                // The light guest view reads the acting player's team; name
                // the guest's own, as `player_may_harm` asks it, so a pet's
                // `canHarmPlayer` sees the guest owner's team.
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

    /// `as_guest(conn, |g| g.player_view())`: the view of the guest `conn` as mobs see it. The
    /// view reads a dozen fields of the game (the body, the look, the hands' items, the armour,
    /// the effects, the mode, the sneak key, the vehicle and bed, the damage record, the name
    /// for the team); a turn swaps a hundred. This swaps those in and out, nothing else, and
    /// leaves to the turn what it would have done beyond them (a guest with a hurt direction,
    /// a teleport, events or a health that differs from its record, or no body yet, a nested
    /// or a fake one).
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
            // `participates_online` is a network guest: not a fake one either.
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
            // The rest of what a turn's entry writes into the body, so that the body is left as
            // the turn would leave it.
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
        // The view can call a native armor hook. Restore both players before unwinding.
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
            std::mem::swap(&mut self.potions.effects, &mut g.effects);
            let mut m = body.take().expect("the guest's body");
            // What a turn's leave leaves in the stored body: the sprint is the record's.
            m.sprinting = false;
            g.motion = Some(Box::new(m));
        });
        match result {
            Ok(view) => Some(view),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// The view through a turn of the guest: what every view was.
    fn guest_view_in_a_turn(
        &mut self,
        conn: u32,
        view: impl FnOnce(&Self) -> Option<PlayerView>,
    ) -> Option<Option<PlayerView>> {
        #[cfg(test)]
        VIEWS.with_borrow_mut(|v| v.push((conn, false)));
        self.as_guest(conn, |g| view(g))
    }

    /// The guest `conn`'s real identity — the uuid its lent view carries and
    /// its entity id — when the guest is a player the tick can name: a fake
    /// guest resolves as none, as the write handle refuses it (arismoko/horizon#1077).
    pub(super) fn guest_identity(&self, conn: u32) -> Option<([i32; 4], u32)> {
        let guest = self
            .lan
            .as_ref()?
            .hub
            .guests
            .iter()
            .find(|g| g.conn == conn)?;
        if guest.is_fake() {
            return None;
        }
        let uuid = horizon_client::lan::playerdata::uuid_ints(guest.uuid);
        let id = u32::try_from(guest.entity_id).ok()?;
        Some((uuid, id))
    }

    /// The entity id of the guest whose saved UUID `uuid` is: the concrete
    /// player a game event names by UUID (`GameEvent.Context`'s source for a
    /// guest driver) while nobody is acting, so a `VanillaGameEvent` hook
    /// still hears who caused it. A fake guest names none, as
    /// [`Self::guest_identity`] does.
    pub(in crate::game) fn guest_entity_by_uuid(&self, uuid: [i32; 4]) -> Option<u32> {
        let host = self.lan.as_ref()?;
        for g in host.hub.guests.iter() {
            if let Some((u, id)) = self.guest_identity(g.conn)
                && u == uuid
            {
                return Some(id);
            }
        }
        None
    }

    /// Runs `f` as each guest in play here, for what strikes every player in
    /// an area (`Level.getEntities`), not only the window's own.
    pub(super) fn each_guest_hit(&mut self, f: impl FnMut(&mut Self)) {
        self.each_guest_hit_except(None, f);
    }

    /// [`Self::each_guest_hit`] leaving out the guest `except` (the one a
    /// firework rocket is attached to, which it hurts on its own).
    pub(super) fn each_guest_hit_except(
        &mut self,
        except: Option<u32>,
        mut f: impl FnMut(&mut Self),
    ) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let conns: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g) && g.loaded && !g.dead && Some(g.conn) != except)
            .map(|g| g.conn)
            .collect();
        for conn in conns {
            self.guest_hit_by(conn, &mut f);
        }
    }

    /// Run a hit as each potential victim when no attacker-side veto is needed.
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

    /// Guests in hub order whose boxes may meet the area. Always include
    /// the acting guest, whose current body can differ from its indexed box.
    pub(super) fn guests_meeting_except(&self, area: Aabb, except: Option<u32>) -> Vec<u32> {
        let acting = self.lan_acting;
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        let guests = &host.hub.guests;
        let mut rows: Vec<usize> = Vec::new();
        guests.each_meeting(area, |i, _| rows.push(i));
        let acting_row = acting.and_then(|conn| guests.connection_index(conn));
        if let Some(i) = acting_row {
            rows.push(i);
        }
        rows.sort_unstable();
        rows.dedup();
        let enters = |g: &horizon_client::lan::guest::Guest| {
            host.hub.here(g) && g.loaded && !g.dead && Some(g.conn) != except
        };
        let conns: Vec<u32> = rows
            .into_iter()
            .map(|i| &guests[i])
            .filter(|g| enters(g))
            .map(|g| g.conn)
            .collect();
        // A guest left out is one whose box does not meet the area (the acting guest is always in).
        debug_assert!(
            guests
                .iter()
                .filter(|g| enters(g) && !conns.contains(&g.conn))
                .all(|g| !g.bounds().intersects(area)),
            "a guest left out of the area's loop meets it"
        );
        conns
    }

    /// Mob events aimed at a guest, run as that guest (`guest_hit_by`).
    pub(super) fn lan_guest_mob_events(&mut self, events: &mut Vec<(u32, u32, MobEvent)>) {
        if events.is_empty() {
            return;
        }
        for (conn, mob, e) in super::creatures::RemainingActions::new(events) {
            self.guest_hit_by(conn, |g| g.guest_mob_event(mob, e));
        }
    }

    /// One mob event, with the guest swapped in. A hit knows the mob that
    /// swung, so nothing guesses it from where the hit came from.
    pub(super) fn guest_mob_event(&mut self, mob: u32, e: MobEvent) {
        if matches!(
            e,
            MobEvent::AttackPlayer(..)
                | MobEvent::AttackPlayerWithEffect { .. }
                // A roar, a ram, a laser: the mob that raised it caused it.
                | MobEvent::DamagePlayer { .. }
                | MobEvent::Sting {
                    target: Who::Player,
                    ..
                }
        ) {
            self.combat.melee_mob = Some(mob);
        }
        let _ = self.handle_mob_events(vec![e]);
        // Used up by the hit; a blow that hurt nobody leaves it to no other.
        self.combat.melee_mob = None;
    }

    /// The guests' boxes for the blocks entities trigger (pressure plates,
    /// tripwires, detector rails) and block-placement obstruction:
    /// `Entity.checkInsideBlocks`, `Level.getEntities`, and
    /// `EntityGetter.isUnobstructed` see every non-removed player in the level
    /// except spectators (`Entity.isIgnoringBlockTriggers`,
    /// `EntitySelector.NO_SPECTATORS`), including dead players during their 20
    /// death ticks until `LivingEntity.tickDeath` removes their body.
    pub(super) fn lan_block_trigger_boxes(&self) -> Vec<([f64; 3], [f64; 3])> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        guest_block_trigger_boxes(&host.hub.guests, &host.hub.config.dimension)
    }
    /// Everything `with_level_players` lists from the guests, in one pass over the
    /// simulation guests instead of one scan per list (a level call's guest lists
    /// otherwise cost four walks of every guest): the block-trigger boxes, the fire
    /// feet, the cast hooks and the container-menu positions, each in the guest
    /// order its own scan produced, with the same filters per list.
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
            if !host.hub.here(g) || g.spectator() {
                continue;
            }
            fire.push(g.position);
            if g.loaded && g.body_present() {
                let b = guest_bounds(g);
                let (lo, hi) = (b.min_position(), b.max_position());
                boxes.push(([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]));
            }
            if g.loaded
                && !g.dead
                && let Some(hook) = host.play.get(&g.conn).and_then(|play| play.hook.as_ref())
            {
                hooks.push((hook.bounds(), hook.applies_block_effects()));
            }
            if let Some(pos) = g.menu.as_ref().and_then(|m| m.pos) {
                containers.push(pos);
            }
        }
        (boxes, fire, hooks, containers)
    }
    /// The same guests' feet, whether they stand on the ground and their ids, for the
    /// blocks that also ask that (`BigDripleafBlock.canEntityTilt`).
    pub(super) fn lan_guest_feet(&self) -> Vec<([f64; 3], bool, u32)> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        host.hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g) && g.loaded && !g.dead && !g.spectator())
            .map(|g| (g.position, g.on_ground, g.entity_id as u32))
            .collect()
    }

    /// The guests a projectile can hit, under their entity ids.
    pub(super) fn lan_projectile_targets(&self) -> Vec<(Who, Aabb)> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        host.hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g) && g.loaded && !g.dead && !g.spectator())
            .map(|g| (Who::Mob(g.entity_id as u32), guest_bounds(g)))
            .collect()
    }

    /// Whether `lan_projectile_targets` lists any guest.
    pub(super) fn lan_has_projectile_targets(&self) -> bool {
        self.lan.as_ref().is_some_and(|host| {
            host.hub
                .guests
                .iter()
                .any(|g| host.hub.here(g) && g.loaded && !g.dead && !g.spectator())
        })
    }

    /// Whether `tick_projectiles_now` gathers the guests' boxes at the first projectile that asks for them
    /// (`lan_projectile_guest_cells`) instead of before its loop. Nothing in that loop writes a guest (its hits
    /// are handled after it) unless a mod hears the projectiles' section steps (`entity_section_scope`, the
    /// loop's only call out), so the boxes are the ones the loop started with. A pass whose projectiles ask for
    /// no player's box (stuck arrows, projectiles outside the ticking area) gathered every player's box and a
    /// grid of them for nothing.
    pub(super) fn lan_projectile_guests_lazy(&self) -> bool {
        #[cfg(test)]
        if EAGER_PROJECTILE_GUESTS.get() {
            return false;
        }
        self.entity_section_scope().is_none()
    }

    /// `targets` followed by the guests' boxes (`lan_projectile_targets`), and their cells: what a projectile
    /// that meets players is handed from.
    pub(super) fn lan_projectile_guest_cells(
        &self,
        targets: &[(Who, Aabb)],
    ) -> (
        Vec<(Who, Aabb)>,
        horizon_client::projectile_reach::TargetCells,
    ) {
        #[cfg(test)]
        PROJECTILE_GUESTS_GATHERED.set(PROJECTILE_GUESTS_GATHERED.get() + 1);
        let mut all = targets.to_vec();
        all.extend(self.lan_projectile_targets());
        let cells = horizon_client::projectile_reach::TargetCells::new(&all);
        (all, cells)
    }

    /// A projectile that hit a guest: its hit runs as theirs. False when
    /// `id` is not a guest.
    pub(super) fn lan_projectile_hit(&mut self, p: &Projectile, id: u32, at: Vec3) -> bool {
        let Some(host) = self.lan.as_ref() else {
            return false;
        };
        let conn = host
            .hub
            .guests
            .find_entity(id as i32, |_| true)
            .map(|g| g.conn);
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
}

impl Game<'_> {
    /// Hurt a guest: `f` runs as them, and the knockback it gave reaches
    /// their client. A hurt marks the velocity (Entity.markHurt), which goes
    /// out in the guest's tick with the velocity the hit gave it, before
    /// that travel decays it (`guest_server_tick`); a push with no hurt
    /// goes out at once.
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

    /// A player's melee hit on a guest (Player.causeExtraKnockback on a
    /// ServerPlayer): a hurt that marked the velocity sends it at once, and
    /// the server's copy goes back to the velocity it had before the hit.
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

    /// ClientboundSetEntityMotionPacket to a guest about themselves.
    pub(super) fn send_guest_motion(&self, conn: u32, velocity: Option<Vec3>) {
        if let (Some(v), Some(g)) = (
            velocity,
            self.lan.as_ref().and_then(|host| host.hub.guest(conn)),
        ) {
            g.send(&C::SetEntityMotion(play::SetEntityMotion {
                id: g.entity_id,
                velocity: [v.x, v.y, v.z],
            }));
        }
    }
}

/// A guest as the blocks that look for players see them
/// (`PlayerDetector`, `level.getPlayers`: the dead ones too).
pub(super) struct Present {
    pub uuid: [i32; 4],
    pub position: [f64; 3],
    pub eye: [f64; 3],
    pub height: f32,
    pub creative: bool,
    pub spectator: bool,
    pub adventure: bool,
    pub alive: bool,
    /// Trial Omen, else Bad Omen, among the guest's effects.
    pub omen: Option<horizon_client::mobs::trial_spawner::Omen>,
}

impl Game<'_> {
    /// Every guest in the world (`ServerLevel.getPlayers` past the host).
    pub(super) fn lan_present(&self) -> Vec<Present> {
        let guests = self
            .lan
            .iter()
            .flat_map(|h| h.hub.guests.simulation_iter().filter(|g| h.hub.here(g)));
        guests
            .filter(|g| g.loaded)
            .map(|g| {
                let [x, y, z] = g.position;
                // The acting guest's effects are on the game while their turn runs.
                let effects = if self.lan_acting == Some(g.conn) {
                    &self.potions.effects
                } else {
                    &g.effects
                };
                Present {
                    uuid: horizon_client::lan::playerdata::uuid_ints(g.uuid),
                    position: g.position,
                    eye: [x, y + g.eye_height(), z],
                    height: g.dimensions().height,
                    creative: g.creative(),
                    spectator: g.spectator(),
                    adventure: g.game_mode == horizon_core::game_mode::GameMode::Adventure.id(),
                    alive: !g.dead,
                    omen: omen_of(effects),
                }
            })
            .collect()
    }
    /// The UUID of the player acting: the guest `as_guest` runs, else the host.
    pub(super) fn acting_uuid(&self) -> [i32; 4] {
        self.lan_acting_uuid
            .map(horizon_client::lan::playerdata::uuid_ints)
            .or(self.level.player_uuid)
            .unwrap_or_default()
    }
}

/// `TrialSpawner.findPlayerWithOminousEffect`: Trial Omen first, then Bad Omen.
pub(super) fn omen_of(
    effects: &horizon_client::effects::PlayerEffects,
) -> Option<horizon_client::mobs::trial_spawner::Omen> {
    use horizon_client::mobs::trial_spawner::Omen;
    if effects.get("trial_omen").is_some() {
        Some(Omen::Trial)
    } else {
        effects.get("bad_omen").map(|_| Omen::Bad)
    }
}

/// A guest's bounding box, by its pose (`Avatar.POSES`).
pub(super) fn guest_bounds(g: &horizon_client::lan::guest::Guest) -> Aabb {
    g.bounds()
}

fn guest_block_trigger_boxes(
    guests: &horizon_client::lan::guest_list::GuestList,
    dimension: &str,
) -> Vec<([f64; 3], [f64; 3])> {
    guests
        .simulation_iter()
        .filter(|g| g.placed_in(dimension) && g.loaded && g.body_present() && !g.spectator())
        .map(|g| {
            let b = g.bounds();
            let (lo, hi) = (b.min_position(), b.max_position());
            ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_guests_view_keeps_who_hurt_them_and_who_they_hurt() {
        let mut v = view(0.0, false);
        v.hurt_by = Some((horizon_client::mobs::HurtWho::Mob(7), 90));
        v.last_hurt = Some((horizon_client::mobs::HurtWho::Mob(8), 95));
        let seen = guest_view(v, 5, [1.0, 0.0, 0.0], false);
        assert_eq!(
            seen.hurt_by,
            Some((horizon_client::mobs::HurtWho::Mob(7), 90))
        );
        assert_eq!(
            seen.last_hurt,
            Some((horizon_client::mobs::HurtWho::Mob(8), 95))
        );
        assert!(seen.remote);
        assert_eq!(seen.velocity, Vec3::new(1.0, 0.0, 0.0));
    }

    fn view(x: f64, creative: bool) -> PlayerView {
        PlayerView {
            position: Vec3::new(x, 64.0, 0.0),
            bounds: Aabb::new(Vec3::new(x, 64.0, 0.0), Vec3::new(x, 65.8, 0.0)),
            eye: [x, 65.62, 0.0],
            alive: true,
            health: 20.0,
            invulnerable: false,
            entity_invulnerable: false,
            creative,
            sneaking: false,
            swimming: false,
            look: [0.0; 3],
            main_hand: None,
            off_hand: None,
            head: None,
            chest: None,
            legs: None,
            feet: None,
            armor_cover: 0.0,
            invisible: false,
            spectator: false,
            hidden: false,
            on_climbable: false,
            gold_armor: false,
            hurt_by: None,
            last_hurt: None,
            team: None,
            velocity: Vec3::ZERO,
            yaw: 0.0,
            sprinting: false,
            riding: false,
            hero: false,
            knockback_resistance: 0.0,
            effects: Vec::new(),
            uuid: [0; 4],
            allies: Default::default(),
            remote: false,
            sleeping: false,
            sleep_timer: 0,
            passenger: false,
            riding_vehicle: None,
            vehicle: None,
        }
    }

    const MOB: Vec3 = Vec3::new(0.0, 64.0, 0.0);

    #[test]
    fn the_nearest_survival_player_is_seen() {
        let host = view(10.0, false);
        let guests = vec![(7, view(3.0, false)), (8, view(-5.0, false))];
        assert_eq!(
            choose(MOB, false, false, false, Some(&host), &guests, None).0,
            Some(7)
        );
        // A creative guest is passed over for the host further away.
        let guests = vec![(7, view(3.0, true))];
        assert_eq!(
            choose(MOB, false, false, false, Some(&host), &guests, None).0,
            None
        );
        // Nobody targetable: the nearest one is still seen.
        let host = view(10.0, true);
        assert_eq!(
            choose(MOB, false, false, false, Some(&host), &guests, None).0,
            Some(7)
        );
        assert_eq!(
            choose(MOB, false, false, false, None, &Vec::new(), None).0,
            None
        );
    }

    /// A goal's or sensor's choice of player holds for its next ticks, over a
    /// nearer one; not once that player stops being in play.
    #[test]
    fn a_held_player_stays_the_tick_player() {
        let host = view(1.0, false);
        let guests = vec![(7, view(12.0, false))];
        assert_eq!(
            choose(MOB, false, false, true, Some(&host), &guests, Some(7)),
            (Some(7), false)
        );
        let mut gone = view(12.0, false);
        gone.spectator = true;
        assert_eq!(
            choose(
                MOB,
                false,
                false,
                true,
                Some(&host),
                &vec![(7, gone)],
                Some(7)
            )
            .0,
            None
        );
    }

    #[test]
    fn a_targeted_guest_stays_the_target() {
        let host = view(1.0, false);
        let guests = vec![(7, view(12.0, false))];
        assert_eq!(
            choose(MOB, true, true, false, Some(&host), &guests, Some(7)).0,
            Some(7)
        );
        // Gone creative while only recently hurt by them: the mob looks again.
        let guests = vec![(7, view(12.0, true))];
        assert_eq!(
            choose(MOB, true, false, false, Some(&host), &guests, Some(7)).0,
            None
        );
        // Without a target the nearest player wins.
        let guests = vec![(7, view(12.0, false))];
        assert_eq!(
            choose(MOB, false, false, false, Some(&host), &guests, Some(7)).0,
            None
        );
    }

    /// A mob's target is one player: one that stops being a valid target is
    /// dropped by the mob's goals, never handed to a farther player.
    #[test]
    fn a_target_that_stops_being_valid_is_not_passed_to_another_player() {
        let guests = vec![(7, view(18.0, false))];
        for (alive, creative, spectator) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let mut host = view(2.0, creative);
            host.alive = alive;
            host.spectator = spectator;
            // The host it targets: kept, not swapped for the guest.
            assert_eq!(
                choose(MOB, true, true, false, Some(&host), &guests, None).0,
                None
            );
            // A targeted guest in the same state: kept too.
            let mut guest = host.clone();
            guest.position = Vec3::new(18.0, 64.0, 0.0);
            let near = view(2.0, false);
            assert_eq!(
                choose(
                    MOB,
                    true,
                    true,
                    false,
                    Some(&near),
                    &vec![(7, guest)],
                    Some(7)
                )
                .0,
                Some(7)
            );
        }
        // A targeted guest who left: the mob looks again.
        assert_eq!(
            choose(
                MOB,
                true,
                true,
                false,
                Some(&view(2.0, false)),
                &guests,
                Some(9)
            )
            .0,
            None
        );
    }

    #[test]
    fn hidden_guests_are_skipped_by_mob_player_selection() {
        let mut hidden_near = view(2.0, false);
        hidden_near.hidden = true;
        let visible_far = view(12.0, false);
        let creative_far = view(12.0, true);

        // Hidden survival guest closer than visible survival guest -> picks visible guest.
        let guests = vec![(7, hidden_near.clone()), (8, visible_far)];
        assert_eq!(choose(MOB, false, false, false, None, &guests, None).0, Some(8));

        // Hidden survival guest closer than visible creative guest -> fallback picks creative, not hidden.
        let guests = vec![(7, hidden_near.clone()), (8, creative_far)];
        assert_eq!(choose(MOB, false, false, false, None, &guests, None).0, Some(8));

        // Only hidden guest present on a server -> mob sees nobody.
        let guests = vec![(7, hidden_near.clone())];
        assert_eq!(choose(MOB, false, false, false, None, &guests, None).0, None);

        // Recently hurt by a guest who then vanished -> keeps bound to the hidden
        // attacker while revenge state remains so retaliation never transfers to a bystander.
        let host = view(10.0, false);
        assert_eq!(
            choose(MOB, true, false, false, Some(&host), &guests, Some(7)).0,
            Some(7)
        );

        // Actively aimed at a guest who then vanished -> keeps bound for the drop tick so the
        // mob's own target validation clears `Who::Player` instead of handing it to a bystander.
        assert_eq!(
            choose(MOB, true, true, false, Some(&host), &guests, Some(7)).0,
            Some(7)
        );
    }

    fn make_mob(species: Species, id: &str) -> Mob {
        let kind = std::sync::Arc::new(horizon_client::mobs::MobType {
            shadow: None,
            id: id.into(),
            species,
            width: 1.4,
            height: 2.7,
            eye_height: 2.2,
            category: "misc".into(),
            max_health: 100.0,
            speed: 0.25,
            flying_speed: 0.4,
            attack_damage: 15.0,
            attack_knockback: 1.0,
            follow_range: 16.0,
            step_height: 1.0,
            armor: 0.0,
            armor_toughness: 0.0,
            knockback_resistance: 1.0,
            jump_strength: 0.42,
            spawn_reinforcements: 0.0,
            attributes: std::sync::Arc::default(),
            item_stack_limits: Default::default(),
            attribute_bounds: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.5,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 75.0,
            ambient_interval: 120,
            flags: Default::default(),
            model: std::sync::Arc::new(horizon_client::mobs::Part {
                name: "root".into(),
                pose: [0.0; 9],
                polygons: Vec::new(),
                children: Vec::new(),
            }),
            layers: Default::default(),
            texture: String::new(),
            brain: horizon_client::mobs::Brain::Passive,
            anim: horizon_client::mobs::anim::Anim::Rabbit,
            sounds: [""; 3],
            sound_overrides: Default::default(),
            food: std::sync::Arc::default(),
            tempt: std::sync::Arc::default(),
            passenger_attachments: Vec::new(),
        });
        Mob::new(1, kind, MOB, 0.0)
    }

    #[test]
    fn combat_follows_the_attacker_across_reconnects() {
        let mut attacker = view(12.0, false);
        attacker.uuid = [1, 2, 3, 4];
        let bystander = view(1.0, false);
        for species in [
            Species::IronGolem,
            Species::Wolf,
            Species::ZombifiedPiglin,
            Species::Piglin,
            Species::Zombie,
        ] {
            let mut m = make_mob(species, "minecraft:test");
            m.ai.guest_identity = Some((7, attacker.uuid));
            m.ai.hurt_by(Who::Player, 1);
            m.age = 2;
            let mut guests = vec![(8, bystander.clone())];
            assert_eq!(player_for(&m, None, &guests, Some(7)).0, Some(7));
            guests.push((9, attacker.clone()));
            assert_eq!(player_for(&m, None, &guests, Some(7)).0, Some(9));
            assert_eq!(player_for(&m, None, &guests, Some(8)).0, Some(8));
            m.age = 200;
            assert_eq!(player_for(&m, None, &guests, Some(7)).0, Some(8));
            if species == Species::Piglin {
                m.extra.piglin.angry_at = Some(Who::Player);
                m.extra.anger = 300;
            } else if species == Species::Zombie {
                m.ai.target = Some(Who::Player);
            } else {
                m.extra.angry_at = Some(Who::Player);
            }
            assert_eq!(player_for(&m, None, &guests, Some(7)).0, Some(9));
            guests[1].1.creative = true;
            assert_eq!(player_for(&m, None, &guests, Some(9)).0, Some(9));
        }
    }

    #[test]
    fn hidden_attacker_retaliation_does_not_transfer_to_bystander() {
        let mut hidden_attacker = view(8.0, false);
        hidden_attacker.hidden = true;
        let visible_bystander = view(2.0, false);
        let guests = vec![(7, hidden_attacker.clone()), (8, visible_bystander.clone())];

        // Idle iron golem hit by guest 7 who then vanishes before the golem's next AI pass:
        // `target` is still None, only `last_hurt_by` is set. Must stay bound to guest 7 so
        // `HurtByTarget` rejects the hidden attacker instead of retaliating against guest 8.
        let mut golem = make_mob(Species::IronGolem, "minecraft:iron_golem");
        golem.age = 50;
        golem.ai.last_hurt_by = Some(Who::Player);
        golem.ai.last_hurt_by_time = 50;
        golem.ai.target = None;
        assert_eq!(player_for(&golem, None, &guests, Some(7)).0, Some(7));

        // Same if the host was the attacker (`bound = None`) and vanished: must not rebind to guest 8.
        assert_eq!(
            player_for(
                &golem,
                Some(&hidden_attacker),
                &vec![(8, visible_bystander.clone())],
                None
            )
            .0,
            None
        );

        // Once the 100-tick revenge window expires while anger still holds, keep the hidden attacker
        // until anger clears, then resume nearest-visible-player selection.
        golem.age = 200;
        golem.extra.angry_at = Some(Who::Player);
        assert_eq!(player_for(&golem, None, &guests, Some(7)).0, Some(7));
        golem.extra.angry_at = None;
        assert_eq!(player_for(&golem, None, &guests, Some(7)).0, Some(8));

        // Same protection for a wolf whose anger outlasts `last_hurt_by`.
        let mut wolf = make_mob(Species::Wolf, "minecraft:wolf");
        wolf.age = 200;
        wolf.extra.angry_at = Some(Who::Player);
        assert_eq!(player_for(&wolf, None, &guests, Some(7)).0, Some(7));
        wolf.extra.angry_at = None;
        assert_eq!(player_for(&wolf, None, &guests, Some(7)).0, Some(8));
    }

    /// arismoko/horizon#3806 cases 1 to 3: a mob's player target, host or guest, is kept tick
    /// after tick while it stays valid, however near the other players are,
    /// and the guests' order or a guest joining changes nothing. Each tick
    /// feeds the binding back in, as the mob loop does.
    #[test]
    fn a_valid_player_target_is_kept_across_ticks_and_guest_changes() {
        let ticks = |host: &PlayerView, rounds: &[GuestViews], start: Option<u32>| {
            let mut bound = start;
            for guests in rounds {
                bound = choose(MOB, true, true, false, Some(host), guests, bound).0;
                let order: Vec<u32> = guests.iter().map(|g| g.0).collect();
                assert_eq!(bound, start, "with guests {order:?}");
            }
        };
        let rounds = |a: f64, b: f64| {
            vec![
                vec![(7, view(a, false)), (8, view(b, false))],
                // The same guests in the other order.
                vec![(8, view(b, false)), (7, view(a, false))],
                // A third guest joins, nearer than anyone.
                vec![
                    (7, view(a, false)),
                    (9, view(0.5, false)),
                    (8, view(b, false)),
                ],
            ]
        };
        // 1. The host it targets, farther than both guests.
        ticks(&view(20.0, false), &rounds(2.0, 3.0), None);
        // 2. A guest it targets, farther than the host and the other guest.
        ticks(&view(2.0, false), &rounds(20.0, 3.0), Some(7));
    }

    #[test]
    #[ignore = "daily"]
    fn refused_command_and_blast_keep_the_guest_who_hurt_the_warden() {
        use crate::game::{commands::Target, explosion::BlockInteraction};
        use horizon_client::{
            chunk::Chunk,
            mobs::{Damage, warden},
            projectiles::ProjectileKind,
        };
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.world
                .chunks
                .insert((0, 0), std::sync::Arc::new(Chunk::empty(0, 0)));
            game.level.player_uuid = Some([77; 4]);
            let kind = game
                .res
                .mob_types()
                .get("minecraft:warden")
                .unwrap()
                .clone();
            let at = Vec3::new(9.5, 64.0, 8.5);
            let host = view(9.5, false);
            let guest = guest_view(view(28.0, false), 12, [0.0; 3], false);
            let guests = vec![
                (12, guest.clone()),
                (13, guest_view(view(8.0, false), 13, [0.0; 3], false)),
            ];
            for route in ["command", "blast", "melee", "arrow"] {
                game.mobs.clear();
                let mut m = Mob::new(42, kind.clone(), at, 0.0);
                warden::register(&mut m);
                m.age = 1;
                m.invulnerable = 20;
                m.last_hurt = 100.0;
                let health = m.health;
                game.mobs.push(m);
                game.as_guest(12, |game| match route {
                    "blast" => {
                        let allay = game.res.mob_types().get("minecraft:allay").unwrap().clone();
                        for (id, liked) in [(43, guest.uuid), (44, [77; 4])] {
                            let mut a = Mob::new(id, allay.clone(), at, 0.0);
                            a.extra.tame = true;
                            a.extra.owner = Some(liked);
                            game.mobs.push(a);
                        }
                        game.attribute_native_blast(12, Target::Player);
                        game.server_explode([8.5, 64.0, 8.5], 2.0, BlockInteraction::Keep, false)
                            .unwrap();
                        assert_eq!(game.mobs[1].health, 20.0, "liked guest's blast is refused");
                        assert!(
                            game.mobs[2].health < 20.0,
                            "a different allay takes the blast"
                        );
                    }
                    "command" => {
                        assert!(!game.hurt_target(
                            Target::Mob(42),
                            1.0,
                            "minecraft:generic",
                            Some(Target::Player),
                            None,
                            None
                        ));
                    }
                    "melee" => {
                        assert!(!game.hurt_by_player(0, 1.0, Damage::player([8.5, 64.0, 8.5])));
                    }
                    "arrow" => {
                        let mut arrow = Projectile::new(
                            ProjectileKind::Arrow {
                                base_damage: 1.0,
                                critical: false,
                                effect: None,
                            },
                            Vec3::new(8.5, 65.0, 8.5),
                            Some(Who::Player),
                        );
                        arrow.id = 912;
                        arrow.guest = Some(12);
                        arrow.velocity = Vec3::new(1.0, 0.0, 0.0);
                        game.projectile_hit(
                            &arrow,
                            Hit::Entity {
                                who: Who::Mob(42),
                                at,
                            },
                        )
                        .unwrap();
                    }
                    _ => unreachable!(),
                })
                .unwrap();
                let mut m = game.mobs.remove(0);
                assert_eq!(m.health, health, "route={route}");
                assert_eq!(
                    player_for(&m, Some(&host), &guests, None),
                    (Some(12), true),
                    "route={route}"
                );
                let mut w = game.mob_world_base(&[]);
                w.player = Some(guest.clone());
                let mut level = horizon_client::health::TestLevel::new(0);
                warden::server_ai_step(&mut m, &w, &mut level.level(), &mut Vec::new());
                assert_eq!(
                    m.extra.warden.as_ref().unwrap().anger.anger_of(Who::Player),
                    100,
                    "route={route}"
                );
                assert_eq!(
                    player_for(&m, Some(&host), &guests, None),
                    (Some(12), true),
                    "route={route}"
                );
            }
        });
    }

    #[test]
    fn a_leashed_mob_sees_its_holder_even_when_another_player_is_closer() {
        let Some(mut cow) = mob_of("minecraft:cow") else {
            return;
        };
        let mut holder = view(10.0, true);
        holder.uuid = [1, 2, 3, 4];
        let mut nearby = view(1.0, false);
        nearby.uuid = [5, 6, 7, 8];
        cow.extra.leash = Some(horizon_client::mobs::leash::Holder::Player);
        cow.extra.leash_player = Some(holder.uuid);
        let guests = vec![(7, holder.clone()), (8, nearby.clone())];
        assert_eq!(player_for(&cow, None, &guests, None).0, Some(7));
        assert_eq!(
            player_for(&cow, Some(&holder), &vec![(8, nearby)], None).0,
            None
        );
    }

    /// A warden with a guest's vibration travelling to it sees that guest,
    /// not the nearer bystander: the anger the vibration raises on arrival
    /// is read against the player the tick sees, so seeing the nearest would
    /// put it on the wrong guest.
    #[test]
    fn a_warden_sees_the_guest_its_vibration_came_from_not_the_nearest() {
        let Some(mut warden) = mob_of("minecraft:warden") else {
            return;
        };
        horizon_client::mobs::warden::register(&mut warden);
        let mut driver = view(20.0, false);
        driver.uuid = [1, 2, 3, 4];
        let mut nearby = view(2.0, false);
        nearby.uuid = [5, 6, 7, 8];
        let mut host = view(3.0, false);
        host.uuid = [9, 10, 11, 12];
        let guests = vec![(7, nearby.clone()), (8, driver.clone())];
        // No vibration on its way: the nearest player is seen.
        assert_eq!(player_for(&warden, Some(&host), &guests, None).0, Some(7));
        // The driver's splash is travelling to the warden.
        let info = horizon_client::sculk::Info {
            event: "minecraft:splash",
            distance: 4.0,
            pos: [20.0, 64.0, 0.0],
            source: Some(Who::Player.into()),
            owner: None,
            source_uuid: Some(driver.uuid),
            owner_uuid: None,
        };
        warden.extra.warden.as_mut().unwrap().vibration.current = Some(info);
        assert_eq!(player_for(&warden, Some(&host), &guests, None).0, Some(8));
        // From the host: the host is seen.
        let mut info = info;
        info.source_uuid = Some(host.uuid);
        warden.extra.warden.as_mut().unwrap().vibration.current = Some(info);
        assert_eq!(player_for(&warden, Some(&host), &guests, None).0, None);
        // The host's own splash names no UUID (only a guest's context
        // carries one): the host is still seen, not the nearer guest.
        info.source_uuid = None;
        warden.extra.warden.as_mut().unwrap().vibration.current = Some(info);
        assert_eq!(player_for(&warden, Some(&host), &guests, None).0, None);
        // A guest's landed arrow: the source is the projectile, the player
        // it names is the projectile's owner.
        let shot = horizon_client::sculk::Info {
            event: "minecraft:projectile_land",
            distance: 4.0,
            pos: [20.0, 64.0, 0.0],
            source: Some(Who::Mob(42).into()),
            owner: Some(Who::Player),
            source_uuid: None,
            owner_uuid: Some(driver.uuid),
        };
        warden.extra.warden.as_mut().unwrap().vibration.current = Some(shot);
        assert_eq!(player_for(&warden, Some(&host), &guests, None).0, Some(8));
        // The host shot it: the host is seen.
        let mut shot = shot;
        shot.owner_uuid = Some(host.uuid);
        warden.extra.warden.as_mut().unwrap().vibration.current = Some(shot);
        assert_eq!(player_for(&warden, Some(&host), &guests, None).0, None);
        // Saved and reloaded while travelling (`Info` from NBT): no live
        // source or owner survives, only the shooter's UUID, and it still
        // binds the warden to that guest, not the nearer bystander.
        let mut loaded = shot;
        loaded.source = None;
        loaded.owner = None;
        loaded.owner_uuid = Some(driver.uuid);
        warden.extra.warden.as_mut().unwrap().vibration.current = Some(loaded);
        assert_eq!(player_for(&warden, Some(&host), &guests, None).0, Some(8));
    }

    /// The mob of the prepared resources' type `kind` (None without them).
    fn mob_of(kind: &str) -> Option<Mob> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        let types = horizon_client::mobs::MobTypes::load(&root).ok()?;
        let t = std::sync::Arc::new(types.types.get(kind)?.clone());
        Some(Mob::new(1, t, MOB, 0.0))
    }

    /// #6781: a golem a guest hit stays angry for 400+ ticks but remembers
    /// its last attacker for 100. After that it must still see the guest it
    /// is angry at, not the bystander standing nearer.
    #[test]
    fn an_angry_golem_keeps_the_player_who_hit_it() {
        let Some(mut golem) = mob_of("minecraft:iron_golem") else {
            return;
        };
        golem.age = 500;
        golem.ai.last_hurt_by = Some(Who::Player);
        golem.ai.last_hurt_by_time = 100;
        golem.ai.target = None;
        golem.extra.anger = 300;
        golem.extra.angry_at = Some(Who::Player);
        // The attacker (conn 7) ran off; a bystander (conn 8) is nearer.
        let guests = vec![(7, view(30.0, false)), (8, view(3.0, false))];
        assert_eq!(player_for(&golem, None, &guests, Some(7)).0, Some(7));
        // Calm again (`stopBeingAngry`): the nearest player is seen.
        golem.extra.anger = 0;
        golem.extra.angry_at = None;
        assert_eq!(player_for(&golem, None, &guests, Some(7)).0, Some(8));
    }

    #[test]
    fn dead_lan_guests_remain_block_triggers_until_body_removal() {
        use horizon_client::lan::{
            Joined, PlayerSender,
            guest::{Guest, SPECTATOR},
            guest_list::GuestList,
        };
        use horizon_protocol::packets::configuration::ClientInformation;
        use std::sync::{Arc, atomic::AtomicI32, mpsc};

        let make_guest = |conn: u32, x: f64| {
            let (tx, _rx) = mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn,
                    uuid: conn as u128,
                    name: format!("Guest{conn}"),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                conn as i32,
                [x, 64.0, 0.5],
                0,
            );
            guest.placed = true;
            guest.loaded = true;
            guest
        };

        let mut guests = GuestList::default();
        // Alive non-spectator guest.
        guests.push(make_guest(1, 1.5));
        // Dead non-spectator guest at death tick 0 (body still present).
        let mut dying_start = make_guest(2, 10.5);
        dying_start.health = 0.0;
        dying_start.dead = true;
        dying_start.death_time = 0;
        guests.push(dying_start);
        // Dead non-spectator guest at death tick 19 (last tick before removal).
        let mut dying_last = make_guest(3, 20.5);
        dying_last.health = 0.0;
        dying_last.dead = true;
        dying_last.death_time = 19;
        guests.push(dying_last);
        // Dead non-spectator guest at death tick 20 (body removed).
        let mut removed = make_guest(4, 30.5);
        removed.health = 0.0;
        removed.dead = true;
        removed.death_time = 20;
        guests.push(removed);
        // Dead spectator guest at death tick 0 (spectators ignore block triggers).
        let mut dead_spectator = make_guest(5, 40.5);
        dead_spectator.health = 0.0;
        dead_spectator.dead = true;
        dead_spectator.death_time = 0;
        dead_spectator.game_mode = SPECTATOR;
        guests.push(dead_spectator);
        // Alive spectator guest.
        let mut alive_spectator = make_guest(6, 50.5);
        alive_spectator.game_mode = SPECTATOR;
        guests.push(alive_spectator);

        let boxes = guest_block_trigger_boxes(&guests, "minecraft:overworld");
        let centers: Vec<i32> = boxes
            .iter()
            .map(|(lo, hi)| ((lo[0] + hi[0]) * 0.5).floor() as i32)
            .collect();
        assert_eq!(centers, vec![1, 10, 20]);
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
thread_local! {
    /// Test only: the conditions to treat as met.
    pub(super) static SKIP: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Test only: every view through a turn, as it was.
    pub(super) static FULL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test only: for each view, the connection and whether the light path made it.
    pub(super) static VIEWS: std::cell::RefCell<Vec<(u32, bool)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Test only: set, this thread's projectile passes gather the guests' boxes before their loop (the
    /// reference the lazy gathering is compared with).
    pub(in crate::game) static EAGER_PROJECTILE_GUESTS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    /// Test only: how many times this thread's projectile passes gathered the guests' boxes.
    pub(in crate::game) static PROJECTILE_GUESTS_GATHERED: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[path = "tests/lan_mobs_views.rs"]
pub(crate) mod view_tests;
