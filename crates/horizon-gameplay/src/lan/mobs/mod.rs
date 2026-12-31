//! Mobs and the guests of an open world: player selection (`player_for`),
//! guest queries over a [`Hub`], and passive-detector views (`Present`).
use horizon_client::{
    effects::PlayerEffects,
    lan::{guest::Guest, guest_list::GuestList, hub::Hub},
    mobs::{Mob, MobEvent, PlayerView, Species, Who, trial_spawner::Omen},
    projectile_reach::TargetCells,
};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_protocol::packets::play::{self, Clientbound as C};
use std::collections::HashMap;

/// The guests mobs can see this tick, by connection.
pub type GuestViews = Vec<(u32, PlayerView)>;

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
pub fn player_for(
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
    // from, not the nearest.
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
pub fn fights_player(m: &Mob) -> bool {
    m.ai.target == Some(Who::Player)
        || m.extra.angry_at == Some(Who::Player)
        || (m.extra.anger > 0 && m.extra.piglin.angry_at == Some(Who::Player))
        || (m.species() == Species::Bee
            && horizon_client::mobs::bee::get(m).and_then(|b| b.angry_at) == Some(Who::Player))
}

/// The player a mob's pending vibration names: the source player, or the
/// player who shot the projectile (`owner`).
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

enum VibrationPlayer {
    Host,
    Named([i32; 4]),
}

pub fn choose(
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
pub fn acts_on_player(e: &MobEvent) -> bool {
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

/// A guest's `player_view`, taken with their state swapped in, as the mobs see them.
pub fn guest_view(mut v: PlayerView, uuid: u128, moved: [f64; 3], hidden: bool) -> PlayerView {
    v.velocity = Vec3::new(moved[0], moved[1], moved[2]);
    v.uuid = horizon_client::lan::playerdata::uuid_ints(uuid);
    v.allies = Default::default();
    v.remote = true;
    v.hidden = hidden;
    v
}

/// Guests in play in this hub whose views mobs should build this tick.
pub fn collect_guest_conns_for_views(hub: &Hub) -> Vec<(u32, u128, [f64; 3], bool)> {
    hub.guests
        .iter()
        // `ServerPlayer.showEndCredits` takes the player out of the level.
        .filter(|g| hub.here(g) && g.loaded && !g.dead && !g.won_game && !g.is_fake())
        .map(|g| {
            let moved = [0, 1, 2].map(|k| g.position[k] - g.previous_position[k]);
            let hidden = hub.hidden.contains_key(&g.uuid);
            (g.conn, g.uuid, moved, hidden)
        })
        .collect()
}

/// Guests in play here, leaving out `except`.
pub fn collect_guest_conns_for_hit(hub: &Hub, except: Option<u32>) -> Vec<u32> {
    hub.guests
        .iter()
        .filter(|g| hub.here(g) && g.loaded && !g.dead && Some(g.conn) != except)
        .map(|g| g.conn)
        .collect()
}

/// The guest `conn`'s real identity — the uuid its lent view carries and its entity id —
/// returning `None` for fake guests.
pub fn guest_identity(hub: &Hub, conn: u32) -> Option<([i32; 4], u32)> {
    let guest = hub.guests.iter().find(|g| g.conn == conn)?;
    if guest.is_fake() {
        return None;
    }
    let uuid = horizon_client::lan::playerdata::uuid_ints(guest.uuid);
    let id = u32::try_from(guest.entity_id).ok()?;
    Some((uuid, id))
}

/// The entity id of the guest whose saved UUID `uuid` is. `identity` resolves a
/// guest's connection to its identity, so the host's override applies.
pub fn guest_entity_by_uuid(
    hub: &Hub,
    uuid: [i32; 4],
    identity: impl Fn(u32) -> Option<([i32; 4], u32)>,
) -> Option<u32> {
    for g in hub.guests.iter() {
        if let Some((u, id)) = identity(g.conn)
            && u == uuid
        {
            return Some(id);
        }
    }
    None
}

/// Decision for rebinding a mob's tracked attacker player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindAttackerDecision {
    /// Keep the existing bound guest (still present in this level).
    KeepExisting,
    /// Release absent anger before rebinding to the new attacker.
    ReleaseAbsentAndBind,
    /// Rebind directly to the new attacker.
    Bind,
}

pub fn bind_mob_attacker_decision<S: std::hash::BuildHasher>(
    hub: &Hub,
    mob_players: &HashMap<u32, u32, S>,
    mobs: &[Mob],
    id: u32,
    conn: Option<u32>,
) -> BindAttackerDecision {
    if let Some(bound) = mob_players.get(&id).copied()
        && Some(bound) != conn
        && mobs.iter().any(|m| {
            m.id == id && horizon_client::mobs::ai::brain_target(m).is_none() && fights_player(m)
        })
    {
        if hub.guest(bound).is_some_and(|g| hub.here(g)) {
            return BindAttackerDecision::KeepExisting;
        }
        return BindAttackerDecision::ReleaseAbsentAndBind;
    }
    BindAttackerDecision::Bind
}

/// Guests in hub order whose boxes may meet `area`. Always includes `acting`,
/// whose current body can differ from its indexed box.
pub fn guests_meeting_except(
    hub: &Hub,
    acting: Option<u32>,
    area: Aabb,
    except: Option<u32>,
) -> Vec<u32> {
    let guests = &hub.guests;
    let mut rows: Vec<usize> = Vec::new();
    guests.each_meeting(area, |i, _| rows.push(i));
    let acting_row = acting.and_then(|conn| guests.connection_index(conn));
    if let Some(i) = acting_row {
        rows.push(i);
    }
    rows.sort_unstable();
    rows.dedup();
    let enters = |g: &Guest| hub.here(g) && g.loaded && !g.dead && Some(g.conn) != except;
    let conns: Vec<u32> = rows
        .into_iter()
        .map(|i| &guests[i])
        .filter(|g| enters(g))
        .map(|g| g.conn)
        .collect();
    debug_assert!(
        guests
            .iter()
            .filter(|g| enters(g) && !conns.contains(&g.conn))
            .all(|g| !g.bounds().intersects(area)),
        "a guest left out of the area's loop meets it"
    );
    conns
}

/// The guests' feet, whether they stand on the ground and their ids, for blocks
/// like `BigDripleafBlock.canEntityTilt`.
pub fn guest_feet(hub: &Hub, vanished: impl Fn(u128) -> bool) -> Vec<([f64; 3], bool, u32)> {
    hub.guests
        .iter()
        .filter(|g| hub.here(g) && g.loaded && !g.dead && !g.spectator() && !vanished(g.uuid))
        .map(|g| (g.position, g.on_ground, g.entity_id as u32))
        .collect()
}

/// Omit vanished players before ray intersection, so projectiles continue past them.
pub fn projectile_guests(hub: &Hub) -> impl Iterator<Item = &Guest> {
    hub.guests.iter().filter(move |g| {
        hub.here(g) && g.loaded && !g.dead && !g.spectator() && !hub.hidden.contains_key(&g.uuid)
    })
}

/// The guests a projectile can hit, under their entity ids.
pub fn projectile_targets(hub: &Hub) -> Vec<(Who, Aabb)> {
    projectile_guests(hub)
        .map(|g| (Who::Mob(g.entity_id as u32), guest_bounds(g)))
        .collect()
}

/// Whether [`projectile_targets`] lists any guest.
pub fn has_projectile_targets(hub: &Hub) -> bool {
    projectile_guests(hub).next().is_some()
}

/// `targets` followed by the hub's projectile-targetable guests and their grid cells.
pub fn projectile_guest_cells(
    hub: Option<&Hub>,
    targets: &[(Who, Aabb)],
) -> (Vec<(Who, Aabb)>, TargetCells) {
    let mut all = targets.to_vec();
    if let Some(hub) = hub {
        all.extend(projectile_targets(hub));
    }
    let cells = TargetCells::new(&all);
    (all, cells)
}

/// Find the guest connection for an entity id struck by a projectile.
pub fn find_projectile_hit_guest(hub: &Hub, id: u32) -> Option<u32> {
    hub.guests.find_entity(id as i32, |_| true).map(|g| g.conn)
}

/// `ClientboundSetEntityMotionPacket` to a guest about themselves.
pub fn send_guest_motion(hub: &Hub, conn: u32, velocity: Option<Vec3>) {
    if let (Some(v), Some(g)) = (velocity, hub.guest(conn)) {
        g.send(&C::SetEntityMotion(play::SetEntityMotion {
            id: g.entity_id,
            velocity: [v.x, v.y, v.z],
        }));
    }
}

/// A guest as the blocks that look for players see them
/// (`PlayerDetector`, `level.getPlayers`: the dead ones too).
pub struct Present {
    pub uuid: [i32; 4],
    pub position: [f64; 3],
    pub eye: [f64; 3],
    pub height: f32,
    pub creative: bool,
    pub spectator: bool,
    pub adventure: bool,
    pub alive: bool,
    /// Trial Omen, else Bad Omen, among the guest's effects.
    pub omen: Option<Omen>,
}

/// Guests visible to passive detectors, including vaults, allays and trial spawners.
pub fn present_guests(
    hub: &Hub,
    acting: Option<u32>,
    acting_effects: &PlayerEffects,
    vanished: impl Fn(u128) -> bool,
) -> Vec<Present> {
    hub.guests
        .simulation_iter()
        .filter(|g| hub.here(g) && g.loaded && !vanished(g.uuid))
        .map(|g| {
            let [x, y, z] = g.position;
            let effects = if acting == Some(g.conn) {
                acting_effects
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
pub fn acting_uuid(lan_acting_uuid: Option<u128>, player_uuid: Option<[i32; 4]>) -> [i32; 4] {
    lan_acting_uuid
        .map(horizon_client::lan::playerdata::uuid_ints)
        .or(player_uuid)
        .unwrap_or_default()
}

/// `TrialSpawner.findPlayerWithOminousEffect`: Trial Omen first, then Bad Omen.
pub fn omen_of(effects: &PlayerEffects) -> Option<Omen> {
    if effects.get("trial_omen").is_some() {
        Some(Omen::Trial)
    } else {
        effects.get("bad_omen").map(|_| Omen::Bad)
    }
}

/// A guest's bounding box, by its pose (`Avatar.POSES`).
pub fn guest_bounds(g: &Guest) -> Aabb {
    g.bounds()
}

/// The guests' boxes for blocks entities trigger and block-placement obstruction.
pub fn guest_block_trigger_boxes(
    guests: &GuestList,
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
mod tests;
