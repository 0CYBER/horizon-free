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
    let fighting = fights_player(m);
    let hurt = m.ai.last_hurt_by == Some(Who::Player)
        && (m.age as i32).wrapping_sub(m.ai.last_hurt_by_time) <= 100;
    // The player who hit it last may not be the one it fought until now
    // (`HurtByTargetGoal` keeps its target): with that one gone, it is theirs.
    if hurt
        && !fighting
        && let Some(uuid) = m.ai.last_hurt_by_uuid
        && let Some((conn, _)) = guests.iter().find(|(_, v)| v.uuid == uuid)
    {
        return (Some(*conn), true);
    }
    let targeting = fighting || hurt;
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

/// Whether `Who::Player` is in the mob's target or its anger.
fn fights_player(m: &Mob) -> bool {
    m.ai.target == Some(Who::Player)
        || m.extra.angry_at == Some(Who::Player)
        || (m.extra.anger > 0 && m.extra.piglin.angry_at == Some(Who::Player))
        || (m.species() == Species::Bee
            && horizon_client::mobs::bee::get(m).and_then(|b| b.angry_at) == Some(Who::Player))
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
            | MobEvent::MaceHurtEnemyIfHit {
                target: Who::Player,
                ..
            }
            | MobEvent::PostPiercingAttack {
                player_target: true,
                ..
            }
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
            std::mem::swap(&mut self.equipment, &mut g.equipment);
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

    /// The mob now answers to the player who hit it (`None`: the host). One
    /// whose target goals choose (`HurtByTargetGoal`) keeps the guest it fights:
    /// that goal turns it to its attacker, or not. A brain reacts to the hit
    /// itself.
    pub(super) fn bind_mob_attacker(&mut self, id: u32, conn: Option<u32>) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        if let Some(bound) = host.mob_players.get(&id).copied()
            && Some(bound) != conn
            && self.mobs.iter().any(|m| {
                m.id == id
                    && horizon_client::mobs::ai::brain_target(m).is_none()
                    && fights_player(m)
            })
        {
            if host.hub.guest(bound).is_some_and(|g| host.hub.here(g)) {
                return;
            }
            // Gone since the last mob pass: the anger is theirs, not the hitter's.
            self.release_absent_anger();
        }
        if let Some(host) = self.lan.as_mut() {
            match conn {
                Some(conn) => host.mob_players.insert(id, conn),
                None => host.mob_players.remove(&id),
            };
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
        guest_block_trigger_boxes(&host.hub.guests, &host.hub.config.dimension, |uuid| {
            self.staff_vanished(uuid)
        })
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
    /// The same guests' feet, whether they stand on the ground and their ids, for the
    /// blocks that also ask that (`BigDripleafBlock.canEntityTilt`).
    pub(super) fn lan_guest_feet(&self) -> Vec<([f64; 3], bool, u32)> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        host.hub
            .guests
            .iter()
            .filter(|g| {
                host.hub.here(g)
                    && g.loaded
                    && !g.dead
                    && !g.spectator()
                    && !self.staff_vanished(g.uuid)
            })
            .map(|g| (g.position, g.on_ground, g.entity_id as u32))
            .collect()
    }

    /// Omit vanished players before ray intersection, so the projectile continues
    /// to the first real target instead of stopping at an invulnerable guest.
    fn projectile_guests(&self) -> impl Iterator<Item = &horizon_client::lan::guest::Guest> {
        self.lan.iter().flat_map(|host| {
            host.hub.guests.iter().filter(move |g| {
                host.hub.here(g)
                    && g.loaded
                    && !g.dead
                    && !g.spectator()
                    && !host.hub.hidden.contains_key(&g.uuid)
            })
        })
    }

    /// The guests a projectile can hit, under their entity ids.
    pub(super) fn lan_projectile_targets(&self) -> Vec<(Who, Aabb)> {
        self.projectile_guests()
            .map(|g| (Who::Mob(g.entity_id as u32), guest_bounds(g)))
            .collect()
    }

    /// Whether `lan_projectile_targets` lists any guest.
    pub(super) fn lan_has_projectile_targets(&self) -> bool {
        self.projectile_guests().next().is_some()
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
    /// Guests visible to passive detectors, including vaults, allays and trial spawners.
    pub(super) fn lan_present(&self) -> Vec<Present> {
        let guests = self
            .lan
            .iter()
            .flat_map(|h| h.hub.guests.simulation_iter().filter(|g| h.hub.here(g)));
        guests
            .filter(|g| g.loaded && !self.staff_vanished(g.uuid))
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
    vanished: impl Fn(u128) -> bool,
) -> Vec<([f64; 3], [f64; 3])> {
    guests
        .simulation_iter()
        .filter(|g| {
            g.placed_in(dimension)
                && g.loaded
                && g.body_present()
                && !g.spectator()
                && !vanished(g.uuid)
        })
        .map(|g| {
            let b = g.bounds();
            let (lo, hi) = (b.min_position(), b.max_position());
            ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z])
        })
        .collect()
}

#[cfg(test)]
#[path = "lan_mobs/tests.rs"]
mod tests;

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
