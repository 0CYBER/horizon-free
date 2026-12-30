//! The ender dragon fight (`EnderDragonFight`, `EnderDragon`, its phases,
//! `EndCrystal`, `DragonFireball`): the fight state saved in the End's
//! `ender_dragon_fight.dat`, the dragon spawned over the island, the
//! holding pattern over the 24-node path graph, strafing with fireballs,
//! landing on the podium to breathe and charge, healing from the crystals on
//! the spikes, its parts (head and neck take full damage, the rest a quarter
//! plus one), wing knockback, block breaking, the death flight and rays, the
//! exit portal, the egg and the next gateway; and its rendering and boss bar.
#[path = "dragon/death.rs"]
mod death;
#[path = "dragon/path.rs"]
mod path;
#[path = "dragon/rays.rs"]
mod rays;
#[path = "dragon/residency.rs"]
mod residency;
#[path = "dragon/save_lending.rs"]
mod save_lending;
#[path = "dragon/sync.rs"]
mod sync;
#[path = "dragon/walls.rs"]
mod walls;
use super::api_values::TryIntoApi;
use super::commands::Target;
use super::entity::finite_velocity_add;
use super::{
    Game,
    creatures::{Finalized, SpawnSite},
    potions::{Victim, mob_can_be_affected},
};
use horizon_client::{
    health::{DamageContainer, DamageLevel, HurtSource, Reduction},
    hud::HudBatch,
    hud_layout, hud_overlays,
    mesher::Vertex,
    mobs::{Damage, DamageKind, Who},
    particles::{ParticleOptions, ParticleType},
    projectiles::Projectile,
    random_source,
    text::Text,
};
use horizon_client_core::nbt_value;
use horizon_core::nbt::Tag;
use horizon_core::position::BlockPos;
use horizon_core::{
    geometry::{Aabb, Vec3, trig},
    jmath,
    random::{LegacyRandom, RandomSource},
};
use horizon_protocol::entity_data::Value;
use mod_api::{DragonPhase, DragonRef};
use rays::dragon_rays;

/// `HealOrHarmMobEffect.applyInstantaneousEffect` at an `AreaEffectCloud`'s
/// 0.5 scale: `(int) (scale * (6 << amplifier) + 0.5)`.
fn harm_amount(amplifier: u32) -> f32 {
    (0.5 * f64::from(6u32 << amplifier) + 0.5) as i32 as f32
}

/// Whether a cloud at `at` (its floor) reaches a living entity: its box is
/// `radius * 2` wide and 0.5 tall, and the entity's position must lie within
/// the radius horizontally.
fn cloud_hits(at: [f64; 3], radius: f32, bounds: Aabb, pos: Vec3) -> bool {
    let r = f64::from(radius);
    let area = Aabb::new(
        Vec3::new(at[0] - r, at[1], at[2] - r),
        Vec3::new(at[0] + r, at[1] + 0.5, at[2] + r),
    );
    let (dx, dz) = (pos.x - at[0], pos.z - at[2]);
    bounds.intersects(area) && dx * dx + dz * dz <= f64::from(radius * radius)
}

/// `AreaEffectCloud.WAIT_TIME` default: the cloud is inert for its first 20
/// ticks (no radius growth, no effects).
const BREATH_WAIT: i32 = 20;

/// `AreaEffectCloud.serverTick`: discarded once `tickCount - waitTime >=
/// duration`, so the wait does not count against the duration.
pub(super) fn breath_expired(age: i32, duration: i32) -> bool {
    age - BREATH_WAIT >= duration
}

/// `AreaEffectCloud.serverTick` victims: every 5 ticks after the wait, drop
/// entries whose delay (`reapplicationDelay` 20) has passed, then return the
/// candidates not in the map, recording them until `age + 20`.
fn breath_victims<T: Copy + PartialEq>(
    age: i32,
    victims: &mut Vec<(T, i32)>,
    candidates: impl IntoIterator<Item = T>,
) -> Vec<T> {
    if age < BREATH_WAIT || age % 5 != 0 {
        return Vec::new();
    }
    victims.retain(|&(_, until)| age < until);
    let mut hit = Vec::new();
    for who in candidates {
        if !victims.iter().any(|&(v, _)| v == who) {
            victims.push((who, age + 20));
            hit.push(who);
        }
    }
    hit
}

/// `DragonStrafePlayerPhase.doServerTick`: narrow the normalized dot before
/// acos, and the degree result before applying the half-degree bias.
fn within_strafe_angle(yaw: f32, dx: f64, dz: f64) -> bool {
    let r = f64::from(yaw * trig::DEG_TO_RAD);
    let dir = Vec3::new(f64::from(trig::sin(r)), 0.0, f64::from(-trig::cos(r))).normalize();
    let aim = Vec3::new(dx, 0.0, dz).normalize();
    let dot = dir.dot(aim) as f32;
    let angle = horizon_world::view_direction::acos(f64::from(dot)) * f64::from(trig::RAD_TO_DEG);
    (0.0..10.0).contains(&(angle as f32 + 0.5))
}

/// `DragonFireball.onHit`: the cloud moves to the first living entity in the
/// fireball's box inflated by (4, 2, 4) that is within 4 blocks of it.
/// `feet` is the fireball's position (the bottom of its 1x1x1 box).
fn fireball_cloud_origin(feet: [f64; 3], targets: &[(Aabb, Vec3)]) -> [f64; 3] {
    let area = Aabb::new(
        Vec3::new(feet[0] - 4.5, feet[1] - 2.0, feet[2] - 4.5),
        Vec3::new(feet[0] + 4.5, feet[1] + 3.0, feet[2] + 4.5),
    );
    for (bounds, pos) in targets {
        let (dx, dy, dz) = (pos.x - feet[0], pos.y - feet[1], pos.z - feet[2]);
        if bounds.intersects(area) && dx * dx + dy * dy + dz * dz < 16.0 {
            return [pos.x, pos.y, pos.z];
        }
    }
    feet
}

/// Mob ids from here on are dragon parts (`SPECIAL + part`) and crystals
/// (`SPECIAL + 16 + crystal`), so projectiles can target them.
pub(super) const SPECIAL: u32 = u32::MAX - 4096;
pub(super) const CRYSTAL_IDS: u32 = SPECIAL + 16;
const FIGHT_FILE: &str = "data/minecraft/ender_dragon_fight.dat";
pub(super) const MAX_HEALTH: f32 = 200.0;
/// `Mob.getAmbientSoundInterval`.
const AMBIENT_INTERVAL: i32 = 80;

#[derive(Default)]
pub(super) struct Fight {
    pub(super) loaded: bool,
    needs_scan: bool,
    pub killed: bool,
    pub previously_killed: bool,
    /// `dragonUUID`: the fight's own dragon. Only its death wins the fight
    /// (`setDragonKilled`); a dragon summoned after the fight is won is not it.
    pub(in crate::game) dragon_uuid: Option<[i32; 4]>,
    /// `ticksSinceDragonSeen`: ticks since the fight's dragon last ticked
    /// (`updateDragon`); at 1200 the fight looks for another one.
    dragon_unseen: i32,
    gateways: Vec<i32>,
    exit_portal: Option<[i32; 3]>,
    pub(super) alive_crystals: i32,
    crystal_scan: i32,
    /// `ticksSinceLastPlayerScan`, and whether the last scan found a player
    /// for the fight (`dragonEvent.getPlayers()` is not empty).
    player_scan: i32,
    players: bool,
    /// The respawn sequence (`DragonRespawnStage`) and its tick count.
    respawn: Option<(Respawn, i32)>,
    /// `respawnCrystals`: the crystals on the exit portal driving the
    /// respawn, as `EntityReference`s (their UUIDs).
    respawn_crystals: Vec<RespawnCrystal>,
    /// The player behind the blast under way, whose `explosion` damage
    /// source names them: a crystal's (`EndCrystal.hurtServer`) or a large
    /// fireball's (`Explosion.getIndirectSourceEntity`, its owner).
    blast_by: Option<FightWho>,
    /// The last hit the dragon took (`die(source)`'s source, for the
    /// `player_killed_entity` trigger's `killing_blow`): its damage type and
    /// whether a player was behind it.
    last_blow: Option<(DamageKind, bool)>,
    /// The saved compound of the projectile that dealt `last_blow`
    /// ([`horizon_client::health::Attack::direct_nbt`]).
    last_blow_nbt: Option<std::sync::Arc<horizon_core::nbt::Tag>>,
    /// The direct entity's type `/damage ... by` named for `last_blow`
    /// (`DamageSource.getDirectEntity`; `Some(None)`: an explicit source with
    /// none), which the damage type cannot name. `None`: derive it from the
    /// damage kind, as for a natural hit.
    last_blow_direct: Option<(Option<String>, Option<[f64; 3]>)>,
    /// The same, with the command's source position, while a `/damage`
    /// command is hurting the dragon.
    pub(super) command_direct: Option<(Option<String>, Option<[f64; 3]>)>,
    pub(super) dirty: bool,
    /// With regions on (game/runtime/region_level_data.rs): another game of the server holds the End's fight (the
    /// region that owns the island, or the server's), so this one neither reads, ticks nor writes one.
    elsewhere: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Respawn {
    Start,
    Preparing,
    Pillars,
    Summoning,
}
impl Respawn {
    fn to_mod_api(self) -> mod_api::DragonRespawnStage {
        match self {
            Self::Start => mod_api::DragonRespawnStage::Start,
            Self::Preparing => mod_api::DragonRespawnStage::PreparingToSummonPillars,
            Self::Pillars => mod_api::DragonRespawnStage::SummoningPillars,
            Self::Summoning => mod_api::DragonRespawnStage::SummoningDragon,
        }
    }
}
impl Fight {
    pub(super) fn respawn_stage(&self) -> Option<mod_api::DragonRespawnStage> {
        self.respawn.map(|(s, _)| s.to_mod_api())
    }
}
/// One of `EnderDragonFight.respawnCrystals`: an `EntityReference` to an end
/// crystal, by its UUID. Files older Horizon builds wrote kept the crystal's
/// block under `horizon_respawn_crystals` instead: such an entry is matched by
/// position, and saved by the UUID of the crystal it finds there.
#[derive(Clone, Copy, Debug, PartialEq)]
enum RespawnCrystal {
    Uuid([i32; 4]),
    At(Vec3),
}
impl RespawnCrystal {
    /// `EntityReference.getEntity`'s match: `uuid` is the crystal's own.
    fn is(&self, c: &Crystal, uuid: Option<[i32; 4]>) -> bool {
        match self {
            Self::Uuid(u) => uuid == Some(*u),
            Self::At(p) => p.distance_squared(c.position) < 0.01,
        }
    }
}
/// `EnderDragonFight.CODEC`'s `respawn_crystals` (`EntityReference.codec()`:
/// each a UUID as 4 ints), then the blocks older Horizon builds saved under
/// `horizon_respawn_crystals`.
fn respawn_crystals_from_nbt(data: Option<&Tag>) -> Vec<RespawnCrystal> {
    let mut list = Vec::new();
    if let Some(Tag::List(v)) = data.and_then(|d| d.get("respawn_crystals")) {
        list.extend(v.iter().filter_map(|t| match t {
            Tag::IntArray(u) if u.len() == 4 => {
                Some(RespawnCrystal::Uuid([u[0], u[1], u[2], u[3]]))
            }
            _ => None,
        }));
    }
    if let Some(Tag::IntArray(v)) = data.and_then(|d| d.get("horizon_respawn_crystals")) {
        list.extend(v.as_chunks::<3>().0.iter().map(|b| {
            RespawnCrystal::At(Vec3::new(
                f64::from(b[0]) + 0.5,
                f64::from(b[1]),
                f64::from(b[2]) + 0.5,
            ))
        }));
    }
    list
}
/// The fight's keys for its respawn crystals: `respawn_crystals` as
/// `EnderDragonFight.CODEC` writes it (`optionalFieldOf(.., List.of())`
/// leaves an empty list out), and the older blocks no loaded crystal stands
/// on yet under `horizon_respawn_crystals`.
fn respawn_crystals_to_nbt(list: &[RespawnCrystal]) -> Vec<(&'static str, Tag)> {
    let uuids: Vec<Tag> = list
        .iter()
        .filter_map(|r| match r {
            RespawnCrystal::Uuid(u) => Some(Tag::IntArray(u.to_vec())),
            RespawnCrystal::At(_) => None,
        })
        .collect();
    let blocks: Vec<i32> = list
        .iter()
        .filter_map(|r| match r {
            RespawnCrystal::At(p) => Some(p.components().map(jmath::floor_i32)),
            RespawnCrystal::Uuid(_) => None,
        })
        .flatten()
        .collect();
    let mut out = Vec::new();
    if !uuids.is_empty() {
        out.push(("respawn_crystals", Tag::List(uuids)));
    }
    if !blocks.is_empty() {
        out.push(("horizon_respawn_crystals", Tag::IntArray(blocks)));
    }
    out
}
impl Fight {
    /// The fight of a game that does not hold the End's: another game of the server does.
    pub(super) fn elsewhere() -> Self {
        Self {
            loaded: true,
            elsewhere: true,
            ..Self::default()
        }
    }
    /// Another game of the server holds the End's fight.
    pub(super) fn is_elsewhere(&self) -> bool {
        self.elsewhere
    }
    /// Whether the fight needs its arena whole in one region: the dragon is alive, or a respawn is under way.
    pub(super) fn keeps_arena_whole(&self) -> bool {
        self.loaded && !self.elsewhere && (!self.killed || self.respawn.is_some())
    }
    /// `EnderDragonFight.tick`'s ticket condition: the fight's boss bar has a
    /// player (`dragonEvent.getPlayers()` is not empty), which holds the
    /// arena's `TicketType.DRAGON` ticket. The bar is scanned every 20 ticks,
    /// as `updatePlayers` is.
    pub(super) fn arena_watched(&self) -> bool {
        self.players
    }
}
impl Respawn {
    fn name(self) -> &'static str {
        match self {
            Respawn::Start => "start",
            Respawn::Preparing => "preparing_to_summon_pillars",
            Respawn::Pillars => "summoning_pillars",
            Respawn::Summoning => "summoning_dragon",
        }
    }
    fn from_name(name: &str) -> Option<Self> {
        [
            Respawn::Start,
            Respawn::Preparing,
            Respawn::Pillars,
            Respawn::Summoning,
        ]
        .into_iter()
        .find(|r| r.name() == name)
    }
}
#[derive(Clone, Debug)]
pub(super) struct Crystal {
    /// Entity-owned registration metadata; content clones are detached.
    pub(super) attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub join: horizon_client::join_seq::JoinSeq,
    /// The entity id a server tracks it by (0 until it is tracked).
    pub id: u32,
    pub position: Vec3,
    pub show_bottom: bool,
    /// EndCrystal.time (the bob and spin), starting random.
    pub time: i32,
    pub beam: Option<[i32; 3]>,
    /// `setPermanentlyInvulnerable` (respawned spike crystals).
    pub invulnerable: bool,
    /// `Entity.remainingFireTicks`, saved as `Fire` (`Tag::Short`).
    pub fire_ticks: i32,
    /// `onGround` and `fallDistance`: a crystal never moves itself. Its block
    /// effects can still reset its fall on landing or inside a block.
    pub fall: (bool, f64),
    /// `Motion` and `Rotation`, as loaded: `EndCrystal.tick` never moves or turns it.
    pub motion: Vec3,
    pub rotation: [f32; 2],
}
horizon_client::impl_joined!(Crystal);
horizon_mod_runtime::impl_attachment_lifetime!(Crystal);
impl Crystal {
    /// `EntityType.END_CRYSTAL`: 2 x 2.
    pub(super) fn bounds(&self) -> Aabb {
        let p = self.position;
        Aabb::new(
            Vec3::new(p.x - 1.0, p.y, p.z - 1.0),
            Vec3::new(p.x + 1.0, p.y + 2.0, p.z + 1.0),
        )
    }
}
#[derive(Clone, Debug, Default)]
struct Path {
    nodes: Vec<[i32; 3]>,
    next: usize,
}
impl Path {
    fn done(&self) -> bool {
        self.next >= self.nodes.len()
    }
    fn advance(&mut self) {
        self.next += 1;
    }
    fn next_pos(&self) -> [i32; 3] {
        self.nodes[self.next]
    }
}
#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Holding {
        path: Option<PathBox>,
        target: Option<Vec3>,
        clockwise: bool,
    },
    Strafe {
        charge: i32,
        path: Option<PathBox>,
        target: Option<Vec3>,
        clockwise: bool,
        /// `attackTarget`: the player it strafes.
        player: Option<FightWho>,
    },
    LandingApproach {
        path: Option<PathBox>,
        target: Option<Vec3>,
    },
    Landing {
        target: Option<Vec3>,
    },
    Takeoff {
        first: bool,
        path: Option<PathBox>,
        target: Option<Vec3>,
    },
    Scanning {
        time: i32,
    },
    Attacking {
        ticks: i32,
    },
    Flaming {
        ticks: i32,
    },
    Charging {
        target: Option<Vec3>,
        since: i32,
    },
    Dying {
        target: Option<Vec3>,
        time: i32,
    },
    Hover {
        target: Option<Vec3>,
    },
}
/// A path compared by identity only (phases compare by kind).
#[derive(Clone, Debug)]
struct PathBox(Path);
impl PartialEq for PathBox {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Phase {
    /// `EnderDragonPhase` ids.
    fn id(&self) -> i32 {
        match self {
            Self::Holding { .. } => 0,
            Self::Strafe { .. } => 1,
            Self::LandingApproach { .. } => 2,
            Self::Landing { .. } => 3,
            Self::Takeoff { .. } => 4,
            Self::Flaming { .. } => 5,
            Self::Scanning { .. } => 6,
            Self::Attacking { .. } => 7,
            Self::Charging { .. } => 8,
            Self::Dying { .. } => 9,
            Self::Hover { .. } => 10,
        }
    }
    fn from_id(id: i32) -> Self {
        match id {
            1 => Self::Strafe {
                charge: 0,
                path: None,
                target: None,
                clockwise: false,
                player: None,
            },
            2 => Self::LandingApproach {
                path: None,
                target: None,
            },
            3 => Self::Landing { target: None },
            4 => Self::Takeoff {
                first: true,
                path: None,
                target: None,
            },
            5 => Self::Flaming { ticks: 0 },
            6 => Self::Scanning { time: 0 },
            7 => Self::Attacking { ticks: 0 },
            8 => Self::Charging {
                target: None,
                since: 0,
            },
            9 => Self::Dying {
                target: None,
                time: 0,
            },
            10 => Self::Hover { target: None },
            _ => Self::Holding {
                path: None,
                target: None,
                clockwise: false,
            },
        }
    }
    /// `AbstractDragonSittingPhase`: the three perched phases, whose `onHurt` shrugs
    /// off `#cannot_hurt_perching_ender_dragon`. `DragonHoverPhase` sits (`isSitting`) but
    /// keeps the base `onHurt`, so a hovering dragon is hurt by arrows.
    fn perched(&self) -> bool {
        matches!(
            self,
            Self::Scanning { .. } | Self::Attacking { .. } | Self::Flaming { .. }
        )
    }
    fn sitting(&self) -> bool {
        matches!(
            self,
            Self::Scanning { .. }
                | Self::Attacking { .. }
                | Self::Flaming { .. }
                | Self::Hover { .. }
        )
    }
    fn target(&self) -> Option<Vec3> {
        match self {
            Self::Holding { target, .. }
            | Self::Strafe { target, .. }
            | Self::LandingApproach { target, .. }
            | Self::Landing { target }
            | Self::Takeoff { target, .. }
            | Self::Charging { target, .. }
            | Self::Dying { target, .. }
            | Self::Hover { target } => *target,
            _ => None,
        }
    }
    fn fly_speed(&self) -> f32 {
        match self {
            Self::Landing { .. } => 1.5,
            Self::Charging { .. } | Self::Dying { .. } => 3.0,
            // DragonHoverPhase.getFlySpeed.
            Self::Hover { .. } => 1.0,
            _ => 0.6,
        }
    }
}
pub(in crate::game) struct Dragon {
    pub(super) residency: residency::DragonResidency,
    pub join: horizon_client::join_seq::JoinSeq,
    /// `Entity.id` once tracked to guests (0 before); its parts take the
    /// eight ids after it (`EnderDragon`'s constructor reserves them).
    pub id: u32,
    pub position: Vec3,
    pub previous: Vec3,
    pub(super) velocity: Vec3,
    pub yaw: f32,
    pub previous_yaw: f32,
    /// Server living-entity state. The remote dragon is drawn from its flight history.
    pub body_yaw: f32,
    pub previous_body_yaw: f32,
    pub head_yaw: f32,
    pub previous_head_yaw: f32,
    body_last_stable_head: f32,
    body_head_stable_time: i32,
    yaw_accel: f32,
    pub health: f32,
    pub hurt_time: i32,
    /// `LivingEntity.damageCooldownTime` and `lastHurt`: within the window
    /// only damage above the last hit lands, and only the excess.
    invulnerable: i32,
    last_hurt: f32,
    /// `lastHurtByPlayer` with its 100 tick memory: the player credited with
    /// the kill, and the dragon tick of their last hit.
    hurt_by_player: Option<(FightWho, i32)>,
    pub last_source: Option<(&'static str, Option<i32>, Option<i32>)>,
    pub death_time: i32,
    pub flap: f32,
    pub old_flap: f32,
    in_wall: bool,
    phase: Phase,
    /// `Mob.isAggressive` (the synced mob flag), `persistenceRequired` and
    /// the target a mod set (`Mob.target`): kept for native mods, the
    /// dragon's own flight never reads them.
    pub(super) aggressive: bool,
    pub(super) persistent: bool,
    pub(super) target: Option<u32>,
    /// The phase left was `Flaming` (`DragonSittingFlamingPhase.end`) and its
    /// cloud is still to be discarded.
    pub(super) flame_ended: bool,
    /// The entity id of its burning flame cloud (`DragonSittingFlamingPhase.flame`).
    flame: Option<u32>,
    flame_count: i32,
    sitting_damage: f32,
    /// Phases a hit asked for (the dying flight, taking off from the fountain): there is no
    /// hook host inside a hit, so the game asks mods and applies them as soon as the hit
    /// is over ([`Game::settle_dragon_phases`]).
    phase_requests: Vec<Phase>,
    /// True from the moment `dragon_change_phase` listeners are asked until the change
    /// commits: a change asked meanwhile is not asked of the hook again.
    changing_phase: bool,
    /// `LivingEntity.equipment`: nothing in the fight reads it; it is kept
    /// for mods and saves.
    pub equipment: horizon_items::equipment::Equipment,
    /// The live attribute map (`AttributeMap`), built when an item with
    /// attribute modifiers is worn or it is read.
    pub live: horizon_client::living_attributes::LivingAttributes,
    growl: i32,
    /// `Mob.ambientSoundTime`.
    ambient_time: i32,
    pub(super) ticks: i32,
    /// DragonFlightHistory: (y, yRot) samples, newest at `head`.
    history: [(f64, f32); 64],
    head: usize,
    /// head, neck, body, tail1-3, wing1-2.
    pub parts: [residency::DragonPart; 8],
    nodes: Option<[[i32; 3]; 24]>,
    /// By its join: a crystal's place in the list changes as others go.
    nearest_crystal: Option<horizon_client::join_seq::JoinSeq>,
    /// The player a crystal destroyed while it held its pattern sends it
    /// after (`strafe_after_crystal`), taken on its next tick.
    strafe_request: Option<FightWho>,
    /// `Mob.isNoAi` (`NoAI`): it flaps in place, with no phase or flight.
    pub(super) no_ai: bool,
    /// `Mob.isLeftHanded` (`LeftHanded`, bit 1 of `Mob.DATA_MOB_FLAGS_ID`).
    pub(super) left_handed: bool,
    /// `Entity.isSilent` as a server sent it (`Entity.DATA_SILENT`): the
    /// client copy's, which keeps its flaps and growls quiet. The server's
    /// dragon reads its saved `Silent` instead (`Game::dragon_silent`).
    pub(super) silent: bool,
    pub(super) random: LegacyRandom,
    /// The client copy's own random (`EnderDragon` on a client is a second
    /// entity with its own stream): the integrated dragon's client-only
    /// draws (the dying puff's offsets) come from here, so they never shift
    /// the server stream's rolls.
    client_random: LegacyRandom,
}
/// A player in the fight: the window's own player, or a guest by
/// connection (a LAN or server player).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FightWho {
    Host,
    Guest(u32),
}
/// A player in the End as the dragon sees it.
#[derive(Clone, Copy, Debug)]
pub(super) struct FightPlayer {
    pub(super) who: FightWho,
    pub(super) position: Vec3,
    pub(super) bounds: Aabb,
    pub(super) alive: bool,
    creative: bool,
    pub(super) spectator: bool,
    /// `LivingEntity.getVisibilityPercent(level, dragon)`: how far into a
    /// targeting range the dragon notices the player.
    visibility: f64,
}
impl FightPlayer {
    /// `Player.canBeSeenAsEnemy`: alive, neither creative nor spectator.
    pub(super) fn enemy(&self) -> bool {
        self.alive && !self.creative && !self.spectator
    }
}
/// `LivingEntity.getVisibilityPercent(level, dragon)`: 0.8 while sneaking
/// (`isDiscrete`), and 0.7 times the armour cover (at least 0.1) while
/// invisible, times the `mob_visibility` of what the player wears, before
/// `Game::dragon_visibility`'s hook and clamp.
fn visibility_percent(
    sneaking: bool,
    invisible: bool,
    armor_cover: f32,
    worn: &horizon_client::mobs::visibility::Worn,
) -> f64 {
    let mut visibility = 1.0;
    if sneaking {
        visibility *= 0.8;
    }
    if invisible {
        visibility *= 0.7 * f64::from(armor_cover.max(0.1));
    }
    visibility * horizon_client::mobs::visibility::worn_visibility(worn, "minecraft:ender_dragon")
}
/// The share of a player's armour slots filled (`getArmorCoverPercentage`).
fn armor_cover<T>(armor: &[Option<T>; 4]) -> f32 {
    armor.iter().filter(|a| a.is_some()).count() as f32 / 4.0
}
/// `Level.getNearestPlayer(conditions, dragon, x, y, z)` with the dragon's
/// `TargetingConditions.forCombat`: the enemy nearest `at` among `players`,
/// passing `selector` and, with a `range`, within it of the dragon at `from`.
/// With the dragon as targeter `TargetingConditions.test` takes
/// `EnderDragon.canAttack` (`canBeSeenAsEnemy`, no Peaceful test) and scales
/// the range by the player's visibility, to no less than 2 blocks.
fn nearest_enemy(
    players: &[FightPlayer],
    at: Vec3,
    range: Option<(Vec3, f64)>,
    selector: impl Fn(&FightPlayer) -> bool,
) -> Option<FightPlayer> {
    players
        .iter()
        .filter(|p| p.enemy() && selector(p))
        .filter(|p| {
            range.is_none_or(|(from, r)| {
                let reach = (r * p.visibility).max(2.0);
                p.position.distance_squared(from) <= reach * reach
            })
        })
        .min_by(|a, b| {
            a.position
                .distance_squared(at)
                .total_cmp(&b.position.distance_squared(at))
        })
        .copied()
}
/// Whether `EndCrystal.hurtServer` creates a blast before notifying the fight.
#[derive(Clone, Copy, PartialEq)]
enum CrystalDamage {
    Direct,
    Explosion,
}
/// What `EnderDragon.hurt` made of a hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Hurt {
    /// It returned true; `full` when it was a new hit, not just the excess
    /// over the last one (the hurt sound and animation).
    Landed { full: bool },
    /// It returned false (dying, too little damage, fire on a part).
    Refused,
    /// A perched dragon's `onHurt` took a projectile's damage away (and set
    /// it alight for a second).
    Shrugged,
}
/// The dragon's body among its parts (head, neck, body, ...).
const BODY: usize = 2;
struct DragonHitOrigin {
    entity_id: Option<i32>,
    from: Option<Vec3>,
    invulnerability_checked: bool,
}
/// `#minecraft:cannot_hurt_perching_ender_dragon`, which a perched dragon shrugs off
/// (`AbstractDragonSittingPhase.onHurt`). Since 26.4 the damage type decides, not the
/// projectile: a snowball, an ice ball and a breeze's wind charge count too.
fn shrugs(kind: DamageKind) -> bool {
    matches!(
        horizon_client::health::damage_type(kind, true),
        "minecraft:arrow" | "minecraft:thrown" | "minecraft:trident" | "minecraft:wind_charge"
    )
}
/// `#minecraft:no_knockback` by the damage type's id: `dealDefaultKnockback` skips these.
fn is_no_knockback_type(ty: &str) -> bool {
    matches!(
        ty.trim_start_matches("minecraft:"),
        "explosion"
            | "player_explosion"
            | "bad_respawn_point"
            | "in_fire"
            | "lightning_bolt"
            | "on_fire"
            | "lava"
            | "hot_floor"
            | "sulfur_cube_hot"
            | "in_wall"
            | "cramming"
            | "drown"
            | "starve"
            | "cactus"
            | "fall"
            | "ender_pearl"
            | "fly_into_wall"
            | "out_of_world"
            | "generic"
            | "magic"
            | "wither"
            | "dragon_breath"
            | "dry_out"
            | "sweet_berry_bush"
            | "freeze"
            | "stalagmite"
            | "outside_border"
            | "generic_kill"
            | "campfire"
            | "spear"
    )
}
/// `#minecraft:is_explosion` by the damage type's id.
fn is_explosion_type(ty: &str) -> bool {
    matches!(
        ty.trim_start_matches("minecraft:"),
        "fireworks" | "explosion" | "player_explosion" | "bad_respawn_point"
    )
}
/// `Vec3.normalize`: zero under a length of `1.0E-5F`.
fn vanilla_normalize(v: glam::DVec3) -> glam::DVec3 {
    let len = v.length();
    if len < f64::from(1.0e-5_f32) {
        glam::DVec3::ZERO
    } else {
        v / len
    }
}
/// `#minecraft:is_fire`, which the dragon's parts and the crystals refuse
/// (`isInvulnerableToBase`: both types are fire immune).
fn is_fire(kind: DamageKind) -> bool {
    let source = Damage {
        kind,
        attacker: None,
        from: None,
        attacker_species: None,
        direct: false,
        direct_on_fire: false,
    };
    source.is_fire()
}
const PART_SIZES: [(f64, f64); 8] = [
    (1.0, 1.0),
    (3.0, 3.0),
    (5.0, 3.0),
    (2.0, 2.0),
    (2.0, 2.0),
    (2.0, 2.0),
    (4.0, 2.0),
    (4.0, 2.0),
];
const ADJACENCY: [u32; 24] = [
    6146, 8197, 8202, 16404, 32808, 32848, 65696, 131392, 131712, 263424, 526848, 525313, 1581057,
    3166214, 2138120, 6373424, 4358208, 12910976, 9044480, 9706496, 15216640, 13688832, 11763712,
    8257536,
];
impl Dragon {
    /// Its entity id and its parts'.
    pub(in crate::game) fn entity_ids(&self) -> impl Iterator<Item = u32> + use<> {
        self.id..=self.id.saturating_add(8)
    }
    /// The index of its part with entity id `id` (`getSubEntities` order).
    pub(in crate::game) fn part_index(&self, id: u32) -> Option<usize> {
        let part = id.checked_sub(self.id.checked_add(1)?)?;
        (self.id != 0 && part < 8).then_some(part as usize)
    }
    /// `Entity.teleportSetPosition` with the command's relative motion flags.
    pub(super) fn teleport_motion(&mut self, relative: [bool; 3]) {
        self.velocity = super::commands::teleport_velocity(self.velocity, relative, false);
    }
    /// `EnderDragon`'s constructor: full health, hovering (`EnderDragonPhase.HOVERING`). Only
    /// `EnderDragonFight.createNewDragon` sets the holding pattern; a dragon from `/summon`, a
    /// spawn egg or a save without `DragonPhase` keeps hovering where it was put.
    pub(super) fn new(position: Vec3, yaw: f32, seed: i64) -> Self {
        Self {
            residency: Default::default(),
            join: Default::default(),
            id: 0,
            position,
            previous: position,
            velocity: Vec3::ZERO,
            yaw,
            previous_yaw: yaw,
            body_yaw: 0.0,
            previous_body_yaw: 0.0,
            head_yaw: 0.0,
            previous_head_yaw: 0.0,
            body_last_stable_head: 0.0,
            body_head_stable_time: 0,
            yaw_accel: 0.0,
            health: MAX_HEALTH,
            hurt_time: 0,
            invulnerable: 0,
            last_hurt: 0.0,
            hurt_by_player: None,
            last_source: None,
            death_time: 0,
            flap: 0.0,
            old_flap: 0.0,
            in_wall: false,
            phase: Phase::Hover { target: None },
            aggressive: false,
            persistent: false,
            target: None,
            flame_ended: false,
            flame: None,
            flame_count: 0,
            sitting_damage: 0.0,
            phase_requests: Vec::new(),
            changing_phase: false,
            equipment: Default::default(),
            live: Default::default(),
            growl: 100,
            ambient_time: 0,
            ticks: 0,
            history: [(position.y, yaw); 64],
            head: 0,
            // The parts are entities of their own, at the origin until the first
            // `aiStep` places them (`tickPart`).
            parts: std::array::from_fn(|_| Default::default()),
            nodes: None,
            nearest_crystal: None,
            strafe_request: None,
            no_ai: false,
            left_handed: false,
            silent: false,
            random: LegacyRandom::new(seed),
            client_random: LegacyRandom::new(seed.wrapping_add(1)),
        }
    }
    /// Inherited `Mob.tickHeadTurn` (`BodyRotationControl.clientTick`) with
    /// `Mob.getMaxHeadYRot()` = 75 degrees.
    /// Dragons do not model a mob in the first passenger seat here.
    fn tick_body_rotation(&mut self) {
        const ARRIVED: f64 = 2.500_000_3e-7;
        const MAX_HEAD_Y_ROT: f32 = 75.0;
        let dx = self.position.x - self.previous.x;
        let dz = self.position.z - self.previous.z;
        if dx * dx + dz * dz > ARRIVED {
            self.body_yaw = self.yaw;
            self.head_yaw = horizon_client::mobs::control::rotate_if_necessary(
                self.head_yaw,
                self.body_yaw,
                MAX_HEAD_Y_ROT,
            );
            self.body_last_stable_head = self.head_yaw;
            self.body_head_stable_time = 0;
        } else if (self.head_yaw - self.body_last_stable_head).abs() > 15.0 {
            self.body_head_stable_time = 0;
            self.body_last_stable_head = self.head_yaw;
            self.body_yaw = horizon_client::mobs::control::rotate_if_necessary(
                self.body_yaw,
                self.head_yaw,
                MAX_HEAD_Y_ROT,
            );
        } else {
            self.body_head_stable_time += 1;
            if self.body_head_stable_time > 10 {
                let t = self.body_head_stable_time - 10;
                let fraction = (t as f32 / 10.0).clamp(0.0, 1.0);
                self.body_yaw = horizon_client::mobs::control::rotate_if_necessary(
                    self.body_yaw,
                    self.head_yaw,
                    MAX_HEAD_Y_ROT * (1.0 - fraction),
                );
            }
        }
    }
    /// DragonFlightHistory.record.
    fn record(&mut self) {
        self.head = (self.head + 1) & 63;
        self.history[self.head] = (self.position.y, self.yaw);
    }
    /// DragonFlightHistory.get(delay).
    fn sample(&self, delay: usize) -> (f64, f32) {
        self.history[(self.head + 64 - (delay & 63)) & 63]
    }
    /// `DragonFlightHistory.get(delay, partial)`, with
    /// `EnderDragonRenderer.extractRenderState`'s frozen history on death.
    fn sample_lerp(&self, delay: usize, partial: f32) -> (f64, f32) {
        let partial = if self.alive() { partial } else { 0.0 };
        let a = self.sample(delay);
        let b = self.sample(delay + 1);
        let yaw = b.1 + wrap(a.1 - b.1) * partial;
        (b.0 + (a.0 - b.0) * f64::from(partial), yaw)
    }
    pub fn alive(&self) -> bool {
        self.health > 0.0
    }
    /// `LivingEntity.getMaxHealth`: the live `minecraft:max_health` value
    /// (the type's 200 unless a saved entry or a modifier moved it), not the
    /// base constant.
    pub(super) fn max_health(
        &self,
        catalog: &std::sync::Arc<horizon_world::attributes::entity::Catalog>,
    ) -> f32 {
        const NAME: &str = "minecraft:max_health";
        // The type's supplier base, as a computed read of an unbuilt map
        // would give it: a mod's `modify_entity_attributes` addition moved
        // it in the catalog, so the fast path below must not bypass it with
        // the constant (only a missing row or attribute falls back to it).
        let supplier = catalog
            .id(NAME)
            .and_then(|id| catalog.default_base("minecraft:ender_dragon", id))
            .map_or(MAX_HEALTH as f64, |base| {
                catalog.definition(NAME).map_or(base, |d| d.sanitize(base))
            }) as f32;
        if self.live.built().is_none() && !self.live.unbuilt_names(NAME) {
            return supplier;
        }
        self.live
            .read(
                catalog,
                "minecraft:ender_dragon",
                NAME,
                horizon_world::attribute_map::ValueKind::Computed,
                Vec::new,
            )
            .map_or(supplier, |v| v as f32)
    }
    /// `EnderDragon.isFlapping`: a wing beat between `oFlapTime` and `flapTime`
    /// (`Mth.cos(t * 6.2831855F)` crossing -0.3 upwards).
    fn flapping(&self) -> bool {
        let was = trig::cos(f64::from(self.old_flap * std::f32::consts::TAU));
        let now = trig::cos(f64::from(self.flap * std::f32::consts::TAU));
        was <= -0.3 && now >= -0.3
    }
    /// `isDeadOrDying` for the killing blow: the dying flight, or no health.
    fn down(&self) -> bool {
        matches!(self.phase, Phase::Dying { .. }) || !self.alive()
    }
    /// Where part `i` stands and its box.
    pub(super) fn part_geometry(&self, i: usize) -> (Vec3, Aabb) {
        (self.parts[i].0, self.part_box(i))
    }
    /// Every part's box while the dragon is present, dying included
    /// (`EnderDragonPart.isPickable` is unconditional): the boat eye guard's
    /// pickable enumeration, where `special_targets`' alive gate (the
    /// crosshair model) does not apply.
    pub(in crate::game) fn part_boxes(&self) -> [Aabb; 8] {
        std::array::from_fn(|i| self.part_box(i))
    }
    fn part_box(&self, i: usize) -> Aabb {
        let (w, h) = PART_SIZES[i];
        let p = self.parts[i].0;
        Aabb::new(
            Vec3::new(p.x - w / 2.0, p.y, p.z - w / 2.0),
            Vec3::new(p.x + w / 2.0, p.y + h, p.z + w / 2.0),
        )
    }
    /// The parts' boxes at a partial tick, as `EntityHitboxDebugRenderer.showHitboxes`
    /// draws each `EnderDragonPart`: `getBoundingBox().move(getPosition(pt) - position())`,
    /// from where `EnderDragon.aiStep` left the part last tick (`xo`) to where it is now.
    pub(in crate::game) fn part_boxes_at(&self, alpha: f32) -> [Aabb; 8] {
        std::array::from_fn(|i| {
            let (now, old) = (self.parts[i].0, self.parts[i].1);
            self.part_box(i)
                .move_by(old.lerp(now, f64::from(alpha)).subtract(now))
        })
    }
    /// `EnderDragonPart.hurtServer`: `isInvulnerableToBase` refuses fire
    /// (the dragon's type is fire immune) before `EnderDragon.hurt`.
    /// Gameplay calls `hurt_part_with`; this is the no-attacker form the
    /// tests use.
    #[cfg(test)]
    fn hurt_part(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource<'_>>,
        kind: DamageKind,
    ) -> Hurt {
        self.hurt_part_from(level, part, damage, counts, kind, None, false)
    }
    /// `hurt_part` with the melee attacker's position (`DamageSource.getSourcePosition`,
    /// the direct entity's feet). `None` for a hit that is not a player's melee.
    #[cfg(test)]
    fn hurt_part_from(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource<'_>>,
        kind: DamageKind,
        from: Option<Vec3>,
        invulnerability_checked: bool,
    ) -> Hurt {
        self.hurt_part_with(
            level,
            part,
            damage,
            counts,
            kind,
            from,
            invulnerability_checked,
            true,
        )
    }
    /// `hurt_part_from` with `apply_killing_blow` deferred to `Game` when running
    /// `LivingEntity.die` hooks (`living_death`, `mob_died`, `living_death_post`).
    fn hurt_part_with(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource<'_>>,
        kind: DamageKind,
        from: Option<Vec3>,
        invulnerability_checked: bool,
        apply_killing_blow: bool,
    ) -> Hurt {
        // The game-level invulnerability hook includes the part's fire immunity in
        // vanilla's answer. Only the standalone test adapter still needs this guard.
        if is_fire(kind) && !invulnerability_checked {
            return Hurt::Refused;
        }
        self.hurt_from_with(
            level,
            part,
            damage,
            counts,
            shrugs(kind),
            from,
            invulnerability_checked,
            apply_killing_blow,
        )
    }
    /// `EnderDragon.hurt(part, source, damage)`: whether the hit landed
    /// (an arrow is spent, else it turns back). `counts` is the source
    /// `reallyHurt` takes when `source.getEntity() instanceof Player` or its
    /// type always hurts dragons (explosions), and none otherwise; `shrugged`
    /// a type a perched dragon shrugs off ([`shrugs`]).
    #[cfg(test)]
    fn hurt(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource>,
        shrugged: bool,
    ) -> Hurt {
        self.hurt_from(level, part, damage, counts, shrugged, None, false)
    }
    /// Whether the phase, part scaling and source guards reach LivingEntity.
    fn reaches_base_check(&self, part: usize, damage: f32, counts: bool, shrugged: bool) -> bool {
        let damage = if part != 0 && part != 1 {
            damage / 4.0 + damage.min(1.0)
        } else {
            damage
        };
        self.alive()
            && !matches!(self.phase, Phase::Dying { .. })
            && !(shrugged && self.phase.perched())
            && damage >= 0.01
            && counts
    }
    fn hurt_from(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource>,
        shrugged: bool,
        from: Option<Vec3>,
        invulnerability_checked: bool,
    ) -> Hurt {
        self.hurt_from_with(
            level,
            part,
            damage,
            counts,
            shrugged,
            from,
            invulnerability_checked,
            true,
        )
    }
    /// `EnderDragon.handleKillingBlow`: a non-sitting dragon flies its dying
    /// flight at health 1; a sitting dragon stays at 0 health for `tickDeath`.
    fn handle_killing_blow(&mut self) {
        if self.phase.sitting() {
            self.health = 0.0;
        } else {
            self.health = 1.0;
            self.request_phase(Phase::Dying {
                target: None,
                time: 0,
            });
        }
    }
    fn hurt_from_with(
        &mut self,
        level: &mut DamageLevel<'_>,
        part: usize,
        damage: f32,
        counts: Option<HurtSource>,
        shrugged: bool,
        from: Option<Vec3>,
        invulnerability_checked: bool,
        apply_killing_blow: bool,
    ) -> Hurt {
        if matches!(self.phase, Phase::Dying { .. }) || !self.alive() {
            return Hurt::Refused;
        }
        if shrugged && self.phase.perched() {
            return Hurt::Shrugged;
        }
        let mut damage = damage;
        if part != 0 && part != 1 {
            damage = damage / 4.0 + damage.min(1.0);
        }
        if damage < 0.01 {
            return Hurt::Refused;
        }
        let Some(source) = counts else {
            return Hurt::Landed { full: false };
        };
        if !invulnerability_checked
            && level.invulnerability_check(
                horizon_client::health::Hurting::Dragon(self.id as i32, source),
                false,
            )
        {
            return Hurt::Landed { full: false };
        }
        let before = self.health;
        // reallyHurt: LivingEntity.hurtServer, past its guards: the hit's damage sequence
        // starts, and `LivingIncomingDamageEvent` may change or cancel it. A canceled hit
        // still returns true.
        let mut container = DamageContainer::new(damage);
        let hurting = horizon_client::health::Hurting::Dragon(self.id as i32, source);
        // The dragon's head turns with its body and never pitches.
        let view = horizon_world::view_direction::view_vector(0.0, self.yaw);
        let victim = mod_api::entity::health::Victim {
            position: [self.position.x, self.position.y, self.position.z],
            view: [view.x, view.y, view.z],
        };
        let max_health = level
            .attributes()
            .map_or(MAX_HEALTH, |catalog| self.max_health(catalog));
        // The level does not own the dragon, so its hit hands the incoming hook the hurt
        // entity's snapshot itself.
        let mut hit_level = level.reborrow().with_victim(self.living_body(max_health));
        if hit_level.hears_incoming_damage() {
            hit_level.set_hit_entity(mod_api::HitEntity::new(
                self.id as i32,
                self.position,
                self.health,
                max_health,
                0.0,
                self.alive(),
            ));
        }
        let canceled = hit_level.incoming_canceled(hurting, victim, &mut container);
        // A hook that cancels the hit may still push. What it wrote to others waits for the game
        // (`Game::hurt_dragon_part_at`).
        level.apply_own_hit_writes(self.id, &mut self.velocity, None);
        if canceled {
            return Hurt::Landed { full: false };
        }
        damage = container.new_damage();
        if damage < 0.0 {
            damage = 0.0;
        }
        // LivingEntity.applyItemBlocking: the dragon raises nothing, but a native
        // mod may block for it.
        if damage > 0.0 {
            let hurting = horizon_client::health::Hurting::Dragon(self.id as i32, source);
            let block = horizon_client::health::no_block(damage);
            let blocked = level
                .shield_block(hurting, damage, block)
                .map_or(0.0, |b| b.blocked_damage);
            level.apply_own_hit_writes(self.id, &mut self.velocity, None);
            damage -= blocked;
            container.record_block(blocked);
        }
        if !damage.is_finite() {
            damage = f32::MAX;
        }
        // LivingEntity.hurtServer: within the cooldown only what exceeds the last hit.
        let window = self.invulnerable > 10;
        container.record_should_cause_side_effects(!window);
        let mut dealt = if window {
            if damage <= self.last_hurt {
                return Hurt::Landed { full: false };
            }
            container.reduce(
                Reduction::Invulnerability,
                damage,
                self.last_hurt,
                damage - self.last_hurt,
                true,
            )
        } else {
            damage
        };
        if window {
            container.set_post_attack_invulnerability_ticks(self.invulnerable);
        }
        // LivingEntity.actuallyHurt: the dragon wears no armor and takes no effects, so
        // nothing reduces the hit before Pre.
        let hurting = horizon_client::health::Hurting::Dragon(self.id as i32, source);
        container.enter_pre(dealt);
        level
            .reborrow()
            .with_victim(self.living_body(max_health))
            .damage_pre(hurting, &mut container);
        level.apply_own_hit_writes(self.id, &mut self.velocity, None);
        dealt = container.capture_inflicted();
        self.health -= dealt;
        container.record_health_damage(dealt);
        self.last_hurt = damage + container.pre_change();
        self.invulnerable = container.post_attack_invulnerability_ticks();
        if !window {
            self.hurt_time = 10;
        }
        let full = !window;
        if self.health <= 0.0 {
            if apply_killing_blow {
                self.handle_killing_blow();
            } else {
                // `LivingEntity.setHealth` clamps at 0 before `LivingEntity.die`.
                self.health = 0.0;
            }
        }
        // `LivingEntity.hurtServer` calls `dealDefaultKnockback` (strength
        // `0.4F`) on a full hit, before `EnderDragon.hurt` adds sitting damage
        // and maybe takes off. `from` is the attacker's feet for a player's
        // melee hit. Explosions are `#no_knockback`; their push is
        // `explosion_knockback`.
        if full && let Some(from) = from {
            self.knockback(
                level,
                f64::from(0.4_f32),
                from.x - self.position.x,
                from.z - self.position.z,
                source,
            );
        }
        // The last of `LivingEntity.hurtServer` (`reallyHurt`'s `super.hurtServer`):
        // `LivingDamageEvent.Post`, health taken or not.
        let hurting = horizon_client::health::Hurting::Dragon(self.id as i32, source);
        level
            .reborrow()
            .with_victim(self.living_body(max_health))
            .damage_post(hurting, &container);
        level.apply_own_hit_writes(self.id, &mut self.velocity, None);
        if self.phase.sitting() {
            self.sitting_damage += before - self.health.max(0.0);
            if self.sitting_damage > 0.25 * MAX_HEALTH {
                self.sitting_damage = 0.0;
                self.request_phase(Phase::Takeoff {
                    first: true,
                    path: None,
                    target: None,
                });
            }
        }
        Hurt::Landed { full }
    }
    fn living_body(&self, max_health: f32) -> horizon_client::health::LivingBody<'_> {
        horizon_client::health::LivingBody::Dragon(horizon_client::health::SimpleBody {
            entity_id: self.id as i32,
            health: self.health,
            max_health,
            no_ai: self.no_ai,
            live: &self.live,
            equipment: &self.equipment,
            attachments: None,
        })
    }
    /// `EnderDragon.knockback`: `LivingEntity.knockback` only when the phase
    /// is not sitting. `(xd, zd)` points at the hit (`dealDefaultKnockback`:
    /// the source position minus this position). Knockback resistance is the
    /// mob default, 0. `noPhysics` never sets `onGround`, so the vertical
    /// component stays.
    fn knockback(
        &mut self,
        level: &mut DamageLevel<'_>,
        power: f64,
        xd: f64,
        zd: f64,
        source: HurtSource<'_>,
    ) {
        if self.phase.sitting() {
            return;
        }
        let mut knock = horizon_client::health::Knock {
            strength: power,
            x: xd,
            z: zd,
        };
        if level.knockback_canceled(
            horizon_client::health::Hurting::Dragon(self.id as i32, source),
            &mut knock,
        ) {
            return;
        }
        let horizon_client::health::Knock {
            strength: power,
            x: mut xd,
            z: mut zd,
        } = knock;
        if power <= 0.0 {
            return;
        }
        while xd * xd + zd * zd < f64::from(1.0e-5_f32) {
            xd = (self.random.next_double() - self.random.next_double()) * 0.01;
            zd = (self.random.next_double() - self.random.next_double()) * 0.01;
        }
        let len = (xd * xd + zd * zd).sqrt();
        let (kx, kz) = (xd / len * power, zd / len * power);
        let v = self.velocity;
        self.velocity = Vec3::new(v.x / 2.0 - kx, v.y, v.z / 2.0 - kz);
    }
    /// `ServerExplosion.hurtEntities` on the dragon: the dragon itself (its
    /// body takes it), then each part, in `Level.getEntities` order, each by
    /// its distance and how much of its box the blast sees (`exposure`).
    fn explosion_hits(
        &self,
        center: [f64; 3],
        radius: f32,
        exposure: impl Fn(Aabb) -> f32,
    ) -> Vec<(usize, f32)> {
        let diameter = f64::from(radius * 2.0);
        let dist = |p: Vec3| {
            ((p.x - center[0]).powi(2) + (p.y - center[1]).powi(2) + (p.z - center[2]).powi(2))
                .sqrt()
                / diameter
        };
        let p = self.position;
        let whole = Aabb::new(
            Vec3::new(p.x - 8.0, p.y, p.z - 8.0),
            Vec3::new(p.x + 8.0, p.y + 8.0, p.z + 8.0),
        );
        std::iter::once((2, p, whole))
            .chain((0..8).map(|i| (i, self.parts[i].0, self.part_box(i))))
            .filter_map(|(part, at, b)| {
                let d = dist(at);
                (d <= 1.0).then(|| {
                    let pow = (1.0 - d) * f64::from(exposure(b));
                    (
                        part,
                        ((pow * pow + pow) / 2.0 * 7.0 * diameter + 1.0) as f32,
                    )
                })
            })
            .collect()
    }
    /// `ServerExplosion.hurtEntities` knockback on the dragon itself:
    /// `pushFromExplosion` adds `(1 - dist) * exposure` along the blast to
    /// its eye to the motion (`Entity.push`); the parts are not pushed.
    pub(super) fn whole_box(&self) -> Aabb {
        let p = self.position;
        Aabb::new(
            Vec3::new(p.x - 8.0, p.y, p.z - 8.0),
            Vec3::new(p.x + 8.0, p.y + 8.0, p.z + 8.0),
        )
    }
    pub(super) fn explosion_knockback(
        &self,
        center: [f64; 3],
        radius: f32,
        exposure: f32,
    ) -> Option<[f64; 3]> {
        let diameter = f64::from(radius * 2.0);
        let p = self.position;
        let at = |y: f64| [p.x - center[0], y - center[1], p.z - center[2]];
        let len = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        let dist = len(at(p.y)) / diameter;
        if dist > 1.0 {
            return None;
        }
        // The dragon's eye is 0.85 of its 8 block height, in floats.
        let away = at(p.y + f64::from(8.0f32 * 0.85f32));
        let l = len(away);
        // `Vec3.normalize` gives zero below 1.0E-5F, then `scale(power)`.
        if l < 9.999_999_747_378_752e-6 {
            return Some([0.0; 3]);
        }
        let power = (1.0 - dist) * f64::from(exposure);
        Some(away.map(|d| d / l * power))
    }
    /// `DragonHoldingPatternPhase.onCrystalDestroyed`: strafe `player` if
    /// the dragon can attack them (`EnderDragon.canAttack`, on Peaceful too).
    /// The first such crystal wins: the dragon strafes from then on, and
    /// `onCrystalDestroyed` does nothing in that phase.
    fn strafe_after_crystal(&mut self, player: Option<&FightPlayer>) {
        if let Some(p) = player
            && p.enemy()
            && matches!(self.phase, Phase::Holding { .. })
            && self.strafe_request.is_none()
        {
            self.strafe_request = Some(p.who);
        }
    }
    /// The phase as a native mod sees it.
    pub(super) fn native_phase(&self) -> DragonPhase {
        DragonPhase::from_id(self.phase.id()).expect("the phases are the vanilla ones")
    }
    /// `EnderDragonPhaseManager.setPhase`: nothing when it is the phase it
    /// holds (a strafing dragon too), else the new phase begins fresh. No mod is asked:
    /// the game goes through `Game::change_dragon_phase_to`; the tests set up with this.
    pub(super) fn set_native_phase(&mut self, phase: DragonPhase) {
        if phase != self.native_phase() {
            self.set_phase(Phase::from_id(phase.id()));
        }
    }
    /// Asks for a phase from inside a hit; see `phase_requests`.
    fn request_phase(&mut self, phase: Phase) {
        self.phase_requests.push(phase);
    }
    /// Applies the requested phases at once, asking no mod (the tests' hits).
    #[cfg(test)]
    fn settle_phases(&mut self) {
        for phase in std::mem::take(&mut self.phase_requests) {
            self.set_phase(phase);
        }
    }
    fn set_phase(&mut self, phase: Phase) {
        if self.phase.id() == phase.id() && phase.id() != 1 {
            return;
        }
        // `EnderDragonPhaseManager.setPhase`: the outgoing `end()` first.
        if matches!(self.phase, Phase::Flaming { .. }) {
            self.flame_ended = true;
        }
        if let Phase::Flaming { .. } = phase {
            self.flame_count += 1;
        }
        self.phase = phase;
    }
}
/// The source `reallyHurt` takes from a hit `by` the player of that entity
/// id: `DamageSources.explosion(crystal, player)` is `player_explosion` with
/// a player behind it, who is the causing entity, and the direct one of a
/// melee hit. A projectile is the direct entity only when the damage type
/// names one; `magic()` (an ownerless wither skull) does not.
fn hurt_source(kind: DamageKind, by: Option<i32>, direct: Option<i32>) -> HurtSource<'static> {
    let causing = by.unwrap_or(0);
    let damage_type = super::creatures::damage_type(kind, by.is_some());
    let projectile = direct.filter(|_| horizon_client::health::names_its_projectile(damage_type));
    HurtSource {
        damage_type,
        causing,
        direct: projectile.unwrap_or(if super::creatures::melee(kind) {
            causing
        } else {
            0
        }),
        position: None,
    }
}
/// `Mth.wrapDegrees(float)`: Java's `%` (truncating, as Rust's), then one step of 360.
fn wrap(d: f32) -> f32 {
    let mut r = d % 360.0;
    if r >= 180.0 {
        r -= 360.0;
    }
    if r < -180.0 {
        r += 360.0;
    }
    r
}
/// `Mth.wrapDegrees(double)`.
pub(super) fn wrap64(d: f64) -> f64 {
    let mut r = d % 360.0;
    if r >= 180.0 {
        r -= 360.0;
    }
    if r < -180.0 {
        r += 360.0;
    }
    r
}
/// The `x`/`z` of node `i` in `findClosestNode`: the float angle widened to a
/// double for `Mth.cos`/`Mth.sin`, whose table rounds differently from `cosf`.
fn dragon_node_column(i: usize) -> (i32, i32) {
    let (r, step, base) = if i < 12 {
        (60.0f32, std::f32::consts::PI / 12.0, i)
    } else if i < 20 {
        (40.0, std::f32::consts::PI / 8.0, i - 12)
    } else {
        (20.0, std::f32::consts::PI / 4.0, i - 20)
    };
    let a = 2.0 * (-std::f32::consts::PI + step * base as f32);
    (
        (r * trig::cos(f64::from(a))).floor() as i32,
        (r * trig::sin(f64::from(a))).floor() as i32,
    )
}
impl Game<'_> {
    pub(super) fn fight_path(&self) -> std::path::PathBuf {
        horizon_client::save::dimension_dir(&self.world_root, "minecraft:the_end").join(FIGHT_FILE)
    }
    /// The saved fight, or `createDefault` with the gateways shuffled by the seed.
    pub(super) fn load_fight(&mut self) {
        if self.fight.loaded {
            return;
        }
        let tag = horizon_client::save::read_saved_dat(&self.fight_path());
        let data = tag.as_ref().and_then(|t| t.get("data"));
        let flag = |k: &str, default: bool| match data.and_then(|d| d.get(k)) {
            Some(Tag::Byte(v)) => *v != 0,
            _ => default,
        };
        let mut fight = Fight {
            loaded: true,
            needs_scan: flag("needs_state_scanning", true),
            killed: flag("dragon_killed", false),
            previously_killed: flag("previously_killed", false),
            gateways: match data.and_then(|d| d.get("gateways")) {
                Some(Tag::IntArray(v)) => v.clone(),
                Some(Tag::List(v)) => v
                    .iter()
                    .filter_map(|t| match t {
                        Tag::Int(i) => Some(*i),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            },
            respawn: match data.and_then(|d| d.get("respawn_stage")) {
                Some(Tag::String(name)) => {
                    Respawn::from_name(&name.to_string().unwrap_or_default()).map(|r| {
                        let time = match data.and_then(|d| d.get("respawn_time")) {
                            Some(Tag::Int(t)) => *t,
                            _ => 0,
                        };
                        (r, time)
                    })
                }
                _ => None,
            },
            respawn_crystals: respawn_crystals_from_nbt(data),
            exit_portal: match data.and_then(|d| d.get("exit_portal_location")) {
                Some(Tag::IntArray(v)) if v.len() == 3 => Some([v[0], v[1], v[2]]),
                _ => None,
            },
            dragon_uuid: match data.and_then(|d| d.get("dragon_uuid")) {
                Some(Tag::IntArray(v)) if v.len() == 4 => Some([v[0], v[1], v[2], v[3]]),
                _ => None,
            },
            // The first tick scans for players.
            player_scan: 21,
            ..Default::default()
        };
        if fight.gateways.is_empty() {
            // Util.shuffle(0..20, RandomSource.create(seed)).
            let mut gateways: Vec<i32> = (0..20).collect();
            let mut random = LegacyRandom::new(self.level.seed);
            for i in (2..=gateways.len()).rev() {
                let j = random.next_int_bound(i as i32).unwrap_or(0) as usize;
                gateways.swap(i - 1, j);
            }
            fight.gateways = gateways;
            fight.dirty = true;
        }
        // A world from before this fight existed: one with an active portal
        // already won it.
        if tag.is_none() && self.end_portal_active() {
            fight.killed = true;
            fight.previously_killed = true;
            fight.needs_scan = false;
        }
        if let Some(Tag::IntArray(v)) = data.and_then(|d| d.get("horizon_pending_gateways")) {
            self.end.pending_gateways = v
                .as_chunks::<3>()
                .0
                .iter()
                .map(|b| [b[0], b[1], b[2]])
                .collect();
        }
        self.fight = fight;
    }
    fn end_portal_active(&self) -> bool {
        (0..256).any(|y| {
            &*self.res.facts().get(self.world.block(0, y, 0)).name == "minecraft:bedrock"
                && (-3..=3).any(|d| {
                    &*self.res.facts().get(self.world.block(d, y, 0)).name == "minecraft:end_portal"
                })
        })
    }
    pub(super) fn save_fight(&mut self) {
        if !self.fight.loaded
            || !self.fight.dirty
            || self.fight.elsewhere
            || !self.region_write_allowed()
        {
            return;
        }
        // A crystal found where an older file put one is saved by its UUID.
        for i in 0..self.fight.respawn_crystals.len() {
            if let RespawnCrystal::At(p) = self.fight.respawn_crystals[i]
                && let Some(id) = self
                    .crystals
                    .iter()
                    .find(|c| c.position.distance_squared(p) < 0.01)
                    .map(|c| c.id)
            {
                self.fight.respawn_crystals[i] = RespawnCrystal::Uuid(self.uuid_for(id));
            }
        }
        let f = &self.fight;
        let b = |v: bool| Tag::Byte(i8::from(v));
        let mut data = vec![
            ("needs_state_scanning", b(f.needs_scan)),
            ("dragon_killed", b(f.killed)),
            ("previously_killed", b(f.previously_killed)),
            ("respawn_time", Tag::Int(f.respawn.map_or(0, |r| r.1))),
            ("gateways", Tag::IntArray(f.gateways.clone())),
        ];
        if let Some(p) = f.exit_portal {
            data.push(("exit_portal_location", Tag::IntArray(p.to_vec())));
        }
        if !self.end.pending_gateways.is_empty() {
            data.push((
                "horizon_pending_gateways",
                Tag::IntArray(
                    self.end
                        .pending_gateways
                        .iter()
                        .flat_map(|p| [p[0], p[1], p[2]])
                        .collect(),
                ),
            ));
        }
        if let Some(u) = f.dragon_uuid {
            data.push(("dragon_uuid", Tag::IntArray(u.to_vec())));
        }
        if let Some((stage, _)) = f.respawn {
            data.push(("respawn_stage", Tag::String(stage.name().into())));
        }
        data.extend(respawn_crystals_to_nbt(&f.respawn_crystals));
        let tag = Tag::compound([
            ("data", Tag::compound(data)),
            ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
        ]);
        let path = self.fight_path();
        let ok = if self.shares_level_data() {
            self.write_shared_fight(&path, tag)
        } else {
            self.region_write_allowed() && horizon_client::save::write_dat(&path, tag).is_ok()
        };
        if ok {
            self.fight.dirty = false;
        }
    }
    /// The island's centre chunks are lit (the arena is "loaded").
    fn arena_loaded(&self) -> bool {
        (-2..=1).all(|cz| (-2..=1).all(|cx| self.streaming.is_lit(cx, cz)))
    }
    /// A player's entity id: the acting player's body has it, another
    /// player's comes from the hub (0 when no such player is available).
    fn fight_entity(&self, who: FightWho) -> i32 {
        if who == self.acting_player() {
            return self.player.as_ref().map_or(0, |p| p.entity_id);
        }
        let host = self.lan.as_ref();
        match who {
            FightWho::Host => 0,
            FightWho::Guest(conn) => host
                .and_then(|h| h.hub.guest(conn))
                .map_or(0, |g| g.entity_id),
        }
    }
    /// The player acting now: the guest whose turn it is, else the host.
    pub(super) fn acting_player(&self) -> FightWho {
        self.lan_acting.map_or(FightWho::Host, FightWho::Guest)
    }
    /// The causing player shared by the crystal/deflected-fireball blast.
    pub(super) fn crystal_blast_player(&self) -> Option<super::commands::Target> {
        self.fight.blast_by.map(|who| match who {
            FightWho::Host => super::commands::Target::Player,
            FightWho::Guest(conn) => super::commands::Target::Guest(conn),
        })
    }
    /// Names the acting player behind the blast about to go off (a large
    /// fireball they shot), or no one, for the dragon's kill credit.
    pub(super) fn set_blast_by_player(&mut self, by_player: bool) {
        self.fight.blast_by = by_player.then(|| self.acting_player());
    }
    /// The players in the level the dragon sees (`level.players()`): the
    /// window's own, then every guest in the level.
    /// The window's own player, as a combat recording names them; nothing on a dedicated server.
    fn recorded_host(&self) -> (Option<u128>, Option<i32>) {
        let uuid = self
            .level
            .player_uuid
            .map(horizon_client::lan::playerdata::ints_uuid);
        let entity = uuid.and(self.player.as_ref()).map(|p| p.entity_id);
        (uuid, entity)
    }

    /// The living of [`Self::fight_players`] whose box meets `area`, in its order, without what
    /// it works out for each player (how visible each one's armor and effects leave it).
    pub(super) fn fight_players_in(&self, area: Aabb) -> Vec<FightWho> {
        let host = self.player.as_ref().filter(|p| {
            p.bounds().intersects(area)
                && !p.health.dead_or_dying()
                && !self.current_staff_vanished()
        });
        let guests = self.lan.iter().flat_map(|h| {
            h.hub.guests.iter().filter(move |g| {
                super::lan_mobs::guest_bounds(g).intersects(area)
                    && !g.dead
                    && h.hub.here(g)
                    && g.loaded
                    && !h.staff_vanished(g.uuid)
            })
        });
        host.map(|_| FightWho::Host)
            .into_iter()
            .chain(guests.map(|g| FightWho::Guest(g.conn)))
            .collect()
    }

    pub(super) fn fight_players(&self) -> Vec<FightPlayer> {
        let mut out = Vec::new();
        if let Some(p) = self.player.as_ref()
            && !self.current_staff_vanished()
        {
            out.push(FightPlayer {
                who: FightWho::Host,
                position: p.position,
                bounds: p.bounds(),
                alive: !p.health.dead_or_dying(),
                creative: self.creative,
                spectator: self.spectator(),
                visibility: self.dragon_visibility(
                    horizon_client::lan::playerdata::ints_uuid(self.acting_uuid()),
                    visibility_percent(
                        self.keys.held(horizon_client::actions::Action::Sneak),
                        self.potions.effects.get("invisibility").is_some(),
                        armor_cover(&self.armor),
                        &horizon_client::mobs::visibility::player_worn(
                            self.items(),
                            self.inventory.get(self.selected).and_then(Option::as_ref),
                            self.offhand.as_ref(),
                            &self.armor,
                            &self.equipment,
                        ),
                    ),
                ),
            });
        }
        if let Some(h) = self.lan.as_ref() {
            for g in h
                .hub
                .guests
                .iter()
                .filter(|g| h.hub.here(g) && g.loaded && !h.staff_vanished(g.uuid))
            {
                let [x, y, z] = g.position;
                out.push(FightPlayer {
                    who: FightWho::Guest(g.conn),
                    position: Vec3::new(x, y, z),
                    bounds: super::lan_mobs::guest_bounds(g),
                    alive: !g.dead,
                    creative: g.creative(),
                    spectator: g.spectator(),
                    visibility: self.dragon_visibility(
                        g.uuid,
                        visibility_percent(
                            g.sneaking,
                            g.effects.get("invisibility").is_some(),
                            armor_cover(&g.armor),
                            &horizon_client::mobs::visibility::player_worn(
                                self.items(),
                                g.inventory.get(g.selected).and_then(Option::as_ref),
                                g.offhand.as_ref(),
                                &g.armor,
                                &g.equipment,
                            ),
                        ),
                    ),
                });
            }
        }
        out
    }
    /// The end of `LivingEntity.getVisibilityPercent(level, dragon)` for the
    /// player `uuid`: a mod's `living_visibility` scales it, then it clamps to
    /// 0..=10 as vanilla's does.
    fn dragon_visibility(&self, uuid: u128, visibility: f64) -> f64 {
        let scaled = match (self.dragon.as_ref(), self.player(uuid)) {
            (Some(d), Some(player)) => {
                self.scaled_visibility(|_| player.entity(), d.id, visibility)
            }
            _ => visibility,
        };
        scaled.clamp(0.0, 10.0)
    }
    /// Run `f` as the fight's player `who` (a guest's turn, its knockback
    /// sent to its client).
    pub(super) fn as_fight_player(&mut self, who: FightWho, f: impl FnOnce(&mut Self)) {
        match who {
            FightWho::Host => f(self),
            FightWho::Guest(conn) => {
                self.guest_hit_by(conn, f);
            }
        }
    }
    /// `EnderDragonFight.validPlayer`: the players alive within 192 blocks of
    /// (0, 128, 0), the host and the guests in the level alike.
    fn fight_has_players(&self) -> bool {
        let near =
            |p: [f64; 3]| p[0].powi(2) + (p[1] - 128.0).powi(2) + p[2].powi(2) <= 192.0 * 192.0;
        let host = self.player.as_ref().is_some_and(|p| {
            !self.current_staff_vanished()
                && !p.health.dead_or_dying()
                && near([p.position.x, p.position.y, p.position.z])
        });
        host || self.lan.as_ref().is_some_and(|h| {
            // A view-only guest must not hold the arena's independent DRAGON ticket.
            h.hub.guests.iter().any(|g| {
                h.hub.here(g)
                    && g.loaded
                    && !g.dead
                    && near(g.position)
                    && !h.staff_vanished(g.uuid)
            })
        })
    }
    /// `EnderDragonFight.tick` and the fight's entities, while the End is
    /// ticked (in place for its player, or on a server with players in it).
    pub(super) fn tick_fight(&mut self) {
        // A dragon outside the End (`/summon`) has no fight: `ServerLevel.getDragonFight` is
        // null there, but `EnderDragon.aiStep` still flies it.
        if !self.dimension_type().has_ender_dragon_fight {
            self.each_dragon(None, |game, _| game.tick_dragon());
            return;
        }
        // Another game holds the End's fight (regions on): the region that owns the island ticks it.
        // Only the fight's own dragon goes with it.
        if self.fight.elsewhere {
            self.each_dragon(None, |game, _| game.tick_dragon());
            return;
        }
        self.load_fight();
        let mut canceled = false;
        if mod_api::__private::listened(mod_api::HookId::DragonFightTick)
            && let Some(level) = self.native_level_here()
        {
            self.native_dragon_fight_tick(level, &mut canceled);
        }
        if !canceled {
            // updatePlayers, every 20 ticks.
            self.fight.player_scan += 1;
            if self.fight.player_scan >= 20 {
                self.fight.player_scan = 0;
                self.fight.players = self.fight_has_players();
            }
            if !self.arena_loaded() {
                // The fight waits for its arena; a dragon that is not its own does not.
                let own = self.fight_dragon_id();
                self.each_dragon(own, |game, _| game.tick_dragon());
                return;
            }
            // The spikes' crystals are not placed here: `EndSpikeFeature.placeSpike`
            // adds them once, as fresh entities of the generating chunk, so a
            // destroyed one stays destroyed.
            if self.fight.players {
                if self.fight.needs_scan {
                    self.scan_state();
                    self.fight.needs_scan = false;
                    self.fight.dirty = true;
                }
                if self.fight.respawn.is_some() {
                    self.tick_respawn();
                }
                if !self.fight.killed {
                    // Without a dragon of its own, or 1200 ticks after it last
                    // ticked, the fight takes the End's dragon or makes one
                    // (`findOrCreateDragon`).
                    let look = match self.fight.dragon_uuid {
                        None => true,
                        Some(_) => {
                            self.fight.dragon_unseen += 1;
                            self.fight.dragon_unseen >= 1200
                        }
                    };
                    if look {
                        self.find_or_create_dragon();
                        self.fight.dragon_unseen = 0;
                    }
                    self.fight.crystal_scan += 1;
                    if self.fight.crystal_scan >= 100 {
                        self.count_crystals();
                    }
                }
            }
        }
        self.assign_dragon_and_crystal_ids();
        // updateDragon runs when the fight dragon ticks or dies, but not with NoAI.
        let ticks = self
            .fight_dragon_id()
            .and_then(|id| self.dragon.get(id))
            .is_some_and(|d| !d.alive() || !d.no_ai);
        if ticks {
            self.fight.dragon_unseen = 0;
        }
        self.each_dragon(None, |game, _| game.tick_dragon());
    }

    pub(super) fn assign_dragon_and_crystal_ids(&mut self) {
        // EnderDragon's constructor takes its id and its parts' from the
        // entity counter (a dragon loaded from the save gets them here too).
        let pending: Vec<_> = self
            .dragon
            .iter()
            .filter(|d| d.id == 0)
            .map(|d| d.join)
            .collect();
        for join in pending {
            let id = self.next_entity + 1;
            self.next_entity += 9;
            if let Some(d) = self.dragon.get_mut_join(join) {
                d.id = id;
            }
            self.dragon.id_assigned();
        }
        // The spikes' crystals too (EndCrystal's constructor): an id whether
        // or not a client has tracked them yet, to be aimed at by it.
        self.assign_resident_crystal_ids();
    }
    /// `updateCrystalCount`: crystals on the spike tops.
    fn count_crystals(&mut self) {
        self.fight.crystal_scan = 0;
        let spikes = horizon_world::worldgen::end_spike::spikes_for_seed(self.level.seed);
        self.fight.alive_crystals = self
            .crystals
            .iter()
            .filter(|c| {
                spikes.iter().any(|s| {
                    (c.position.x - f64::from(s.center_x) - 0.5).abs() <= f64::from(s.radius)
                        && (c.position.z - f64::from(s.center_z) - 0.5).abs() <= f64::from(s.radius)
                        && c.position.y >= f64::from(s.height)
                })
            })
            .count() as i32;
    }
    /// `EndCrystal.tick` in every dimension: the time (the spin and bob),
    /// the portal it stands in, and fire at its block where there is a dragon
    /// fight (the End).
    pub(super) fn tick_crystals(&mut self) {
        let fire = (self.dimension_type().has_ender_dragon_fight)
            .then(|| self.pack.assets.registry.default_state("minecraft:fire"))
            .flatten();
        let ticking = self.entity_ticking_area();
        let mut leaving = Vec::new();
        for i in 0..self.crystals.len() {
            // The spin and bob are the client's `time`: `ClientLevel.tickEntities`
            // ticks every crystal in a chunk it has loaded.
            self.crystals[i].time += 1;
            // ServerLevel.tick: the server ticks one only in an entity-ticking chunk.
            let at = self.crystals[i].position;
            if !ticking(at.x.floor() as i32, at.z.floor() as i32) {
                continue;
            }
            self.crystal_block_effects(i);
            let entry = self.crystal_portal(i);
            leaving.extend(entry.map(|entry| (self.crystals[i].id, entry)));
            let p = self.crystals[i].position;
            let b = p.components().map(jmath::floor_i32);
            if let Some(fire) = fire
                && self.res.facts().is_air(self.world.block(b[0], b[1], b[2]))
                && self.world.loaded(b[0], b[2])
            {
                let _ = self.level_set(b, fire);
            }
        }
        for (id, entry) in leaving {
            self.send_through_portal(id, entry);
        }
    }
    /// `EndCrystal.hurtServer`: remove it, blast only for non-explosion damage,
    /// then notify the dragon fight even when no blast was created.
    fn destroy_crystal(&mut self, index: usize, by: Option<FightWho>, damage: CrystalDamage) {
        if index >= self.crystals.len() || self.crystals[index].invulnerable {
            return;
        }
        let c = self.crystals.remove(index);
        if self.lan.as_ref().is_some_and(|h| h.hub.recorder_active()) {
            let cpos = c.position.components();
            let focus = cpos.map(jmath::floor_i32);
            let actor_conn = match by {
                Some(FightWho::Guest(conn)) => Some(conn),
                _ => None,
            };
            let (host_uuid, host_entity) = self.recorded_host();
            if let Some(host) = self.lan.as_mut() {
                let (actor_uuid, actor_entity, actor_part) = actor_conn
                    .and_then(|conn| host.hub.guest(conn))
                    .map(|g| {
                        (
                            Some(g.uuid),
                            Some(g.entity_id),
                            Some(horizon_client::lan::prediction::window::Participant {
                                uuid: g.uuid,
                                name: g.name.clone(),
                                entity_id: g.entity_id,
                            }),
                        )
                    })
                    .unwrap_or((None, None, None));
                let (actor_uuid, actor_entity) = if by == Some(FightWho::Host) {
                    (host_uuid, host_entity)
                } else {
                    (actor_uuid, actor_entity)
                };
                let dim = host.hub.config.dimension.clone();
                let targets: Vec<u32> = host
                    .hub
                    .guests
                    .iter()
                    .filter(|g| {
                        Some(g.conn) == actor_conn
                            || (g.placed && !g.spectator() && g.dimension == dim && {
                                let dx = g.position[0] - cpos[0];
                                let dy = g.position[1] - cpos[1];
                                let dz = g.position[2] - cpos[2];
                                dx * dx + dy * dy + dz * dz <= 24.0 * 24.0
                            })
                    })
                    .map(|g| g.conn)
                    .collect();
                for conn in targets {
                    let other = if Some(conn) == actor_conn {
                        None
                    } else {
                        actor_part.clone()
                    };
                    host.hub.record_combat_event(
                        conn,
                        horizon_client::lan::prediction::window::CombatEventKind::CrystalDetonate {
                            crystal_id: c.id,
                            pos: cpos,
                            direct_blast: damage == CrystalDamage::Direct,
                            actor_uuid,
                            actor_entity,
                        },
                        Some(focus),
                        other,
                    );
                }
            }
        }
        let has_fight = self.dimension_type().has_ender_dragon_fight;
        // Read before the blast, which can take other respawn crystals.
        let respawn_crystal =
            has_fight && self.fight.respawn.is_some() && self.is_respawn_crystal(&c);
        if damage == CrystalDamage::Direct {
            let at = [c.position.x, c.position.y, c.position.z];
            // The blast's damage source carries the player, so the dragon
            // remembers them before the blast can kill it.
            self.fight.blast_by = by;
            // EndCrystal.hurtServer: ExplosionInteraction.BLOCK.
            let interaction =
                self.destroy_type(horizon_client::gamerules::vanilla::BLOCK_EXPLOSION_DROP_DECAY);
            // EndCrystal is 2 by 2 blocks: its box decides `isInWater`.
            let (x, y, z) = (c.position.x, c.position.y, c.position.z);
            self.combat.explosion_in_water = self.bounds_in_water(Aabb::new(
                Vec3::new(x - 1.0, y, z - 1.0),
                Vec3::new(x + 1.0, y + 2.0, z + 1.0),
            ));
            self.combat.explosion_direct = Some(c.id);
            // `EndCrystal.hurtServer`: the blast's damage source is
            // `explosion(this, source.getEntity())`, so the player who
            // destroyed the crystal carries its blast.
            let cause = by.and_then(|who| match who {
                FightWho::Host => Some(super::explosion::ExplosionCause {
                    entity: (self.own_entity_id() as u32, self.player_display_text()),
                    player: true,
                    guest: None,
                    species: None,
                }),
                FightWho::Guest(conn) => self.player_attacker(Some(conn)).map(|entity| {
                    super::explosion::ExplosionCause {
                        entity,
                        player: true,
                        guest: Some(conn),
                        species: None,
                    }
                }),
            });
            // `level.explode(this, ...)`: the crystal is the blast's source.
            let _ = self.server_explode_from_cause(
                at,
                6.0,
                interaction,
                false,
                super::explosion::ExplosionSource::default()
                    .with_entity(c.id, "minecraft:end_crystal"),
                cause.map(Some),
            );
            self.combat.explosion_direct = None;
            self.combat.explosion_in_water = false;
            self.fight.blast_by = None;
        }
        if has_fight {
            self.crystal_destroyed(&c, by, respawn_crystal);
        }
    }
    /// `EndCrystal.onDestroyedBy`: also called before removal by EndCrystal.kill.
    fn crystal_destroyed(&mut self, c: &Crystal, by: Option<FightWho>, respawn_crystal: bool) {
        if !self.dimension_type().has_ender_dragon_fight {
            return;
        }
        if respawn_crystal {
            self.abort_respawn();
            self.fire_end_crystal_destroyed_hook(c, true);
            return;
        }
        // EnderDragonFight.onCrystalDestroyed.
        self.count_crystals();
        // EnderDragon.onCrystalDestroyed: the player behind the damage, else
        // the one nearest the crystal's block (`CRYSTAL_DESTROY_TARGETING`).
        // Its search has no targeter, so `TargetingConditions.test` skips the
        // range and refuses everyone on Peaceful.
        let player = by.or_else(|| {
            if self.ui.difficulty == 0 {
                return None;
            }
            let p = c.position;
            let at = Vec3::new(p.x.floor(), p.y.floor(), p.z.floor());
            nearest_enemy(&self.fight_players(), at, None, |_| true).map(|p| p.who)
        });
        if let Some(dragon_id) = self.fight_dragon_id() {
            self.with_dragon(dragon_id, |game| {
                let healing = game
                    .dragon
                    .as_ref()
                    .is_some_and(|d| d.nearest_crystal == Some(c.join));
                if healing {
                    game.hurt_dragon(0, 10.0, true, player, DamageKind::Explosion);
                }
                let target =
                    player.and_then(|who| game.fight_players().into_iter().find(|p| p.who == who));
                if let Some(d) = game.dragon.as_mut() {
                    if healing {
                        d.nearest_crystal = None;
                    }
                    d.strafe_after_crystal(target.as_ref());
                }
            });
        }
        self.fire_end_crystal_destroyed_hook(c, false);
    }
    fn fire_end_crystal_destroyed_hook(&mut self, c: &Crystal, respawn_crystal: bool) {
        if !mod_api::__private::listened(mod_api::HookId::EndCrystalDestroyed) {
            return;
        }
        let Some(level) = self.native_level_here() else {
            return;
        };
        let pos = [c.position.x, c.position.y, c.position.z];
        self.native_end_crystal_destroyed(level, pos, respawn_crystal);
    }
    fn fire_dragon_respawn_stage_hook(&mut self, stage: mod_api::DragonRespawnStage) {
        if !mod_api::__private::listened(mod_api::HookId::DragonRespawnStage) {
            return;
        }
        let Some(level) = self.native_level_here() else {
            return;
        };
        self.native_dragon_respawn_stage(level, stage);
    }
    /// Targets for projectiles: the first dragon keeps the reserved local ids;
    /// extra dragons use their real part entity ids.
    pub(in crate::game) fn special_targets(&self) -> Vec<(u32, Aabb)> {
        let mut out = Vec::new();
        for (index, d) in self.dragon.iter().enumerate().filter(|(_, d)| d.alive()) {
            let base = if index == 0 {
                SPECIAL
            } else {
                d.id.saturating_add(1)
            };
            for i in 0..8 {
                out.push((base + i as u32, d.part_box(i)));
            }
        }
        for (i, c) in self.crystals.iter().enumerate() {
            let p = c.position;
            out.push((
                CRYSTAL_IDS + i as u32,
                Aabb::new(
                    Vec3::new(p.x - 1.0, p.y, p.z - 1.0),
                    Vec3::new(p.x + 1.0, p.y + 2.0, p.z + 1.0),
                ),
            ));
        }
        out
    }
    /// `ServerLevel.dragonParts`: where the part with that entity id is
    /// and its box.
    pub(super) fn dragon_part(&self, id: u32) -> Option<(Vec3, Aabb)> {
        let (d, i) = self.resident_dragon_part(id)?;
        d.alive().then(|| d.part_geometry(i))
    }
    /// The dragon the level holds and the index (`getSubEntities` order) of
    /// its part with that entity id, while the dragon is there, dying or
    /// not: a part is an entity for as long as its parent is.
    pub(super) fn resident_dragon_part(&self, id: u32) -> Option<(&Dragon, usize)> {
        self.resident_dragon_part_source(id)
    }
    /// Damage to a special id (from projectiles and melee): what the
    /// dragon part or crystal made of it. `direct` is the projectile that hit.
    pub(super) fn hit_special(
        &mut self,
        id: u32,
        amount: f32,
        by_player: bool,
        kind: DamageKind,
        direct: Option<&Projectile>,
    ) -> Hurt {
        if id >= CRYSTAL_IDS {
            // EndCrystal.hurtServer: false while invulnerable and for fire
            // (its type is fire immune), else it blows up.
            let index = (id - CRYSTAL_IDS) as usize;
            let Some(crystal) = self.crystals.get(index) else {
                return Hurt::Refused;
            };
            let crystal_id = crystal.id;
            let causing = if by_player { self.own_entity_id() } else { 0 };
            let damage_type = super::creatures::damage_type(kind, by_player);
            let vanilla = is_fire(kind) || (crystal.invulnerable && !(by_player && self.creative));
            let source = HurtSource {
                damage_type,
                causing,
                direct: direct.map_or(causing, |projectile| projectile.id as i32),
                position: direct.map(|projectile| {
                    [
                        projectile.position.x,
                        projectile.position.y,
                        projectile.position.z,
                    ]
                }),
            };
            if self.native_nonliving_invulnerable(
                crystal_id,
                "minecraft:end_crystal",
                source,
                vanilla,
            ) {
                return Hurt::Refused;
            }
            let by = by_player.then(|| self.acting_player());
            // A listener may allow a hit on an otherwise invulnerable crystal.
            self.crystals[index].invulnerable = false;
            self.destroy_crystal(index, by, CrystalDamage::Direct);
            Hurt::Landed { full: true }
        } else if let Some((dragon, part)) = self.hit_dragon_part(id).map(|(d, i)| (d.id, i)) {
            let by = by_player.then(|| self.acting_player());
            self.with_dragon(dragon, |game| {
                game.hurt_dragon_part(part, amount, by_player, by, kind, direct)
            })
            .unwrap_or(Hurt::Refused)
        } else {
            Hurt::Refused
        }
    }
    /// The player behind a command's damage source (`source.getEntity() instanceof Player`).
    fn command_player(&self, cause: Option<Target>) -> Option<FightWho> {
        match cause {
            Some(Target::Player) => Some(self.acting_player()),
            Some(Target::Guest(conn)) => Some(FightWho::Guest(conn)),
            _ => None,
        }
    }
    /// `DamageCommand` on the dragon: `EnderDragon.hurtServer` is `hurt(body, ...)`, so a
    /// quarter plus up to 1. `reallyHurt` runs only with a player behind the source or an
    /// `#is_explosion` type, and its `LivingEntity.hurtServer` refuses fire (the dragon is fire
    /// immune); `hurt` succeeds either way unless the dragon is dying or the hit is under 0.01.
    /// `by` is the direct entity, `cause` the causing one (`by` without `from`), and `from`
    /// the source position (`at`, else the direct entity's), which `dealDefaultKnockback`
    /// pushes away from for a type not in `#no_knockback`.
    pub(in crate::game) fn command_damage_dragon(
        &mut self,
        id: u32,
        amount: f32,
        ty: &str,
        kind: DamageKind,
        (by, cause, from): (Option<Target>, Option<Target>, Option<Vec3>),
    ) -> bool {
        self.with_dragon(id, |game| {
            game.command_damage_dragon_acted_on(id, amount, ty, kind, (by, cause, from))
        })
        .unwrap_or(false)
    }

    fn command_damage_dragon_acted_on(
        &mut self,
        id: u32,
        amount: f32,
        ty: &str,
        kind: DamageKind,
        (by, cause, from): (Option<Target>, Option<Target>, Option<Vec3>),
    ) -> bool {
        let player = self.command_player(cause);
        // `Entity.isInvulnerableToBase` over the saved flag and window
        // (arismoko/horizon#916), with the attacker's creative mode as `isCreativePlayer`,
        // before the dragon's own borrow of the game.
        let creative = self.creative_source_of(cause.or(by));
        let saved = self.saved_refuses_damage(id, ty, creative);
        let vanilla = saved || is_fire(kind);
        if self.dragon.get(id).is_none() {
            return false;
        }
        let causing = player.map_or(0, |p| self.fight_entity(p));
        let direct_entity = match by {
            Some(Target::Projectile(id) | Target::Trident(id)) => id as i32,
            _ => causing,
        };
        let source = HurtSource {
            damage_type: ty,
            causing,
            direct: direct_entity,
            position: from.map(|p| [p.x, p.y, p.z]),
        };
        let level = super::entity::damage_level_of!(self, scoped);
        let reaches_base = self.dragon.get(id).is_some_and(|d| {
            d.reaches_base_check(
                BODY,
                amount,
                player.is_some() || is_explosion_type(ty),
                shrugs(kind),
            )
        });
        if reaches_base
            && level.invulnerability_check(
                horizon_client::health::Hurting::Dragon(id as i32, source),
                vanilla,
            )
        {
            // Before the hook, this command treated an otherwise valid fire
            // hit as accepted while the dragon's fire immunity absorbed it.
            if is_fire(kind) && !saved {
                let Some(d) = self.dragon.get_mut(id) else {
                    return false;
                };
                let level = super::entity::damage_level_of!(self, scoped);
                let landed = matches!(
                    d.hurt_from(level, BODY, amount, None, shrugs(kind), None, true),
                    Hurt::Landed { .. }
                );
                // `hurt_from` only queues the phases the hit asked for.
                self.settle_dragon_phases();
                return landed;
            }
            return false;
        }
        let Some(d) = self.dragon.get_mut(id) else {
            return false;
        };
        let counts = player.is_some() || is_explosion_type(ty);
        // With no source position the push has no direction (knockback(0.4, 0, 0)).
        let knock = (!is_no_knockback_type(ty)).then(|| from.unwrap_or(d.position));
        let entity_id = match by {
            Some(Target::Projectile(id) | Target::Trident(id)) => Some(id as i32),
            _ => None,
        };
        let hurt = self.hurt_dragon_part_at(
            BODY,
            amount,
            counts,
            player,
            kind,
            DragonHitOrigin {
                entity_id,
                from: knock,
                invulnerability_checked: true,
            },
        );
        // A shrugged-off arrow is `onHurt`'s 0: under 0.01, refused.
        matches!(hurt, Hurt::Landed { .. })
    }
    /// `DamageCommand` on an End crystal: `EndCrystal.hurtServer`. `isInvulnerableToBase`
    /// refuses an `Invulnerable` crystal unless the type bypasses it or a creative player is
    /// behind it, and fire; the dragon's own damage is refused too. Else the crystal is removed,
    /// and blows up unless the damage is an explosion.
    pub(super) fn command_damage_crystal(
        &mut self,
        id: u32,
        ty: &str,
        kind: DamageKind,
        direct: Option<Target>,
        cause: Option<Target>,
        position: Option<[f64; 3]>,
    ) -> bool {
        let Some(index) = self.crystals.iter().position(|c| c.id == id) else {
            return false;
        };
        let creative = cause
            .filter(|t| matches!(t, Target::Player | Target::Guest(_)))
            .and_then(|t| self.for_player(t, |g| g.creative))
            .unwrap_or(false);
        let bypass = matches!(
            ty.trim_start_matches("minecraft:"),
            "out_of_world" | "generic_kill"
        ) || creative;
        let vanilla = (self.crystals[index].invulnerable && !bypass) || is_fire(kind);
        let entity_id = |target| match target {
            Some(Target::Player) => self.own_entity_id(),
            Some(Target::Guest(conn)) => self.command_guest(conn).map_or(0, |g| g.entity_id),
            Some(target) => {
                crate::game::native_entities::target_id(target).map_or(0, |id| id as i32)
            }
            None => 0,
        };
        let source = HurtSource {
            damage_type: ty,
            causing: entity_id(cause),
            direct: entity_id(direct),
            position,
        };
        if self.native_nonliving_invulnerable(id, "minecraft:end_crystal", source, vanilla)
            || matches!(cause, Some(Target::Dragon(_)))
        {
            return false;
        }
        // destroy_crystal keeps a crystal invulnerable to everything else.
        self.crystals[index].invulnerable = false;
        let damage = if is_explosion_type(ty) {
            CrystalDamage::Explosion
        } else {
            CrystalDamage::Direct
        };
        let player = self.command_player(cause);
        self.destroy_crystal(index, player, damage);
        true
    }
    /// `hurt_dragon_part` with no projectile behind the hit.
    fn hurt_dragon(
        &mut self,
        part: usize,
        damage: f32,
        counts: bool,
        by: Option<FightWho>,
        kind: DamageKind,
    ) -> Hurt {
        self.hurt_dragon_part(part, damage, counts, by, kind, None)
    }
    /// `EnderDragonPart.hurtServer` on the dragon in the level. `by` is the
    /// player behind the hit, remembered for the kill credit.
    fn hurt_dragon_part(
        &mut self,
        part: usize,
        damage: f32,
        counts: bool,
        by: Option<FightWho>,
        kind: DamageKind,
        direct: Option<&Projectile>,
    ) -> Hurt {
        // `dealDefaultKnockback` for a player's melee: away from the attacker's
        // feet. The scope names that player to the knockback hook. A spear's
        // damage is `#no_knockback`.
        let from = (matches!(
            kind,
            DamageKind::PlayerAttack | DamageKind::MaceSmash | DamageKind::Thorns
        ))
        .then(|| self.player.as_ref().map(|p| p.position))
        .flatten();
        let taken = |g: &Self| {
            g.dragon
                .as_ref()
                .map(|d| (d.id, d.invulnerable, d.last_hurt))
        };
        let before = taken(self);
        let hurt = self.hurt_dragon_part_at(
            part,
            damage,
            counts,
            by,
            kind,
            DragonHitOrigin {
                entity_id: direct.map(|p| p.id as i32),
                from,
                invulnerability_checked: false,
            },
        );
        // The end of `LivingEntity.hurtServer`: PLAYER_HURT_ENTITY with the part's
        // damage, whole also when the damage cooldown let only its excess through.
        // A hit that returned early left the cooldown as it was.
        if let Some((id, _, amount)) = taken(self).filter(|now| Some(*now) != before)
            && by == Some(self.acting_player())
            && (direct.is_some() || super::creatures::melee(kind))
        {
            let victim = self.entity_view_of(Target::Dragon(id));
            let direct = direct.map(|p| {
                self.projectile_view(p.entity_type(), p.position, |g| g.projectile_nbt(p))
            });
            self.player_hit(
                &victim,
                super::creatures::damage_type(kind, true),
                direct,
                amount,
            );
        }
        hurt
    }
    /// The parts a player's spear can hit (`PiercingWeapon.canHitEntity`), with
    /// their ids for `hit_special`: all of a dragon's, unless it is the player's
    /// root vehicle.
    pub(super) fn stabbable_dragon_parts(&self) -> Vec<(u32, Aabb)> {
        // Before `special_targets`, which also lists every End crystal.
        if self.dragon.is_none() {
            return Vec::new();
        }
        let own = (self.own_entity_id() as u32, self.riding);
        let mut parts = self.special_targets();
        parts.retain(|(id, _)| {
            *id < CRYSTAL_IDS
                && self.hit_dragon_part(*id).is_some_and(|(d, _)| {
                    !super::spear::shares_root_vehicle(&self.mobs, own, (d.id, None))
                })
        });
        parts
    }
    /// The id for `hit_special` of the body of the dragon `id`, which
    /// `EnderDragon.hurtServer` hurts.
    pub(super) fn dragon_body_id(&self, id: u32) -> Option<u32> {
        let index = self.dragon.iter().position(|d| d.id == id)?;
        let first = if index == 0 { SPECIAL } else { id + 1 };
        Some(first + BODY as u32)
    }
    /// `Player.causeExtraKnockback` on the dragon `id` itself, from a stab of
    /// the acting player: a push of `strength` against `(xd, zd)`.
    pub(super) fn stab_push_dragon(&mut self, id: u32, strength: f32, (xd, zd): (f64, f64)) {
        let source = hurt_source(DamageKind::Spear, Some(self.own_entity_id()), None);
        self.with_dragon(id, |game| {
            let level = super::entity::damage_level_of!(game, scoped);
            if let Some(d) = game.dragon.as_mut() {
                d.knockback(level, f64::from(strength), xd, zd, source);
            }
        });
    }
    /// `hurt_dragon_part` with the position a full hit's knockback pushes away from.
    fn hurt_dragon_part_at(
        &mut self,
        part: usize,
        damage: f32,
        counts: bool,
        by: Option<FightWho>,
        kind: DamageKind,
        origin: DragonHitOrigin,
    ) -> Hurt {
        let by_id = by.map(|who| self.fight_entity(who));
        let hit_source = hurt_source(kind, by_id, origin.entity_id);
        let source = counts.then_some(hit_source);
        // Part fire immunity is independent of LivingEntity's base check.
        // Commands call the dragon itself and have already checked that base.
        if is_fire(kind) && !origin.invulnerability_checked {
            return Hurt::Refused;
        }
        if !origin.invulnerability_checked
            && self
                .dragon
                .as_ref()
                .is_some_and(|d| d.reaches_base_check(part, damage, counts, shrugs(kind)))
        {
            let Some(id) = self.dragon.as_ref().map(|d| d.id) else {
                return Hurt::Refused;
            };
            let attacker = by.map(|who| match who {
                FightWho::Host => Target::Player,
                FightWho::Guest(conn) => Target::Guest(conn),
            });
            let creative = self.creative_source_of(attacker);
            let vanilla =
                self.saved_refuses_damage(id, hit_source.damage_type, creative) || is_fire(kind);
            let level = super::entity::damage_level_of!(self, scoped);
            if level.invulnerability_check(
                horizon_client::health::Hurting::Dragon(id as i32, hit_source),
                vanilla,
            ) {
                return Hurt::Refused;
            }
        }
        let Some(d) = self.dragon.as_mut() else {
            return Hurt::Refused;
        };
        let was_down = d.down();
        let (cooldown, last_hurt) = (d.invulnerable, d.last_hurt);
        let level = super::entity::damage_level_of!(self, scoped);
        let hurt = d.hurt_part_with(level, part, damage, source, kind, origin.from, true, false);
        for write in level.take_hit_writes() {
            self.apply_hit_write(write);
        }
        let Some(d) = self.dragon.as_mut() else {
            return hurt;
        };
        // LivingEntity.hurtServer: damage that is applied sets lastHurtByPlayer
        // (100 ticks); a hit the damage cooldown absorbs returns before that.
        if counts
            && matches!(hurt, Hurt::Landed { .. })
            && (d.invulnerable != cooldown || d.last_hurt != last_hurt)
            && let Some(who) = by
        {
            d.hurt_by_player = Some((who, d.ticks));
        }
        let killing_blow = !was_down && !d.alive();
        let dragon_id = d.id;
        if killing_blow {
            self.finish_dragon_killing_blow(dragon_id, hit_source, kind, by);
        } else {
            self.settle_dragon_phases();
        }
        let silent = self.dragon_silent();
        let play_hurt = self
            .combat
            .attack()
            .plays_hurt_sound(Some(self.items()), hit_source.damage_type);
        let Some(d) = self.dragon.as_mut() else {
            return hurt;
        };
        if hurt == (Hurt::Landed { full: true }) {
            // Mob.playHurtSound: the ambient sound clock starts again.
            d.ambient_time = -AMBIENT_INTERVAL;
            let at = [d.position.x, d.position.y, d.position.z];
            // LivingEntity.getHurtSoundForDamage precedes makeSound's pitch
            // draw. A silent entity still draws it for an untagged hit.
            if play_hurt {
                let pitch = 0.8 + self.world.random.next_float() * 0.3;
                if !silent {
                    self.audio
                        .play("minecraft:entity.ender_dragon.hurt", Some(at), 5.0, pitch);
                }
            }
            if kind == DamageKind::Thorns {
                self.audio
                    .play("minecraft:enchant.thorns.hit", Some(at), 1.0, 1.0);
            }
            if let Some(s) = source {
                d.last_source = Some((
                    s.damage_type,
                    (s.causing != 0).then_some(s.causing),
                    (s.direct != 0).then_some(s.direct),
                ));
            } else {
                d.last_source = Some(("minecraft:generic", None, None));
            }
        }
        hurt
    }
    /// `LivingEntity.die` for the ender dragon: fires `living_death` (and
    /// `mob_died` if not cancelled) before kill credit and `handleKillingBlow`,
    /// then `living_death_post` at the end. Cancelling skips credit, the dying
    /// flight and `living_death_post`.
    fn finish_dragon_killing_blow(
        &mut self,
        dragon_id: u32,
        hit_source: HurtSource<'_>,
        kind: DamageKind,
        by: Option<FightWho>,
    ) {
        let mut cancel = false;
        if crate::game::native_hooks::death_listened() {
            let weapon = self
                .combat
                .attack()
                .weapon_of(hit_source.direct)
                .cloned()
                .or_else(|| {
                    self.attack_of(hit_source.causing)
                        .weapon_of(hit_source.direct)
                        .cloned()
                })
                .and_then(|stack| stack.try_into_api().ok());
            self.native_living_death(
                dragon_id,
                "minecraft:ender_dragon",
                &hit_source,
                weapon.as_ref(),
                &mut cancel,
            );
        }
        if cancel {
            self.settle_dragon_phases();
            return;
        }
        self.fight.last_blow = Some((kind, by.is_some()));
        self.fight.last_blow_nbt = self.combat.attack().direct_nbt.clone();
        self.fight.last_blow_direct = self.fight.command_direct.clone();
        self.credit_dragon_kill();
        if let Some(d) = self.dragon.as_mut() {
            d.handle_killing_blow();
        }
        self.settle_dragon_phases();
        if mod_api::__private::listened(mod_api::HookId::LivingDeathPost) {
            let attacker = u32::try_from(hit_source.causing).unwrap_or(0);
            self.native_living_death_post(dragon_id, hit_source.damage_type, attacker);
        }
    }
    /// `LivingEntity.die`: `getKillCredit().awardKillScore`, for the player
    /// who hurt the dragon within the last 100 ticks. A guest's kill is
    /// theirs: their statistics, scores and advancements.
    fn credit_dragon_kill(&mut self) {
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let Some((who, _)) = d.hurt_by_player.filter(|(_, hit)| d.ticks - hit <= 100) else {
            return;
        };
        let view = horizon_client::advancements::EntityView {
            kind: "minecraft:ender_dragon".to_owned(),
            position: [d.position.x, d.position.y, d.position.z],
            ..Default::default()
        };
        let id = d.id;
        let blow = self.fight.last_blow.take();
        let nbt = self.fight.last_blow_nbt.take();
        let direct = self.fight.last_blow_direct.take();
        let guest = match who {
            // Another guest than the one acting: their state, as for a mob's kill.
            FightWho::Guest(conn) if self.lan_acting != Some(conn) => Some(conn),
            _ => None,
        };
        let credited = guest.is_some_and(|conn| {
            self.as_guest(conn, |g| {
                g.award_dragon_kill(id, &view, blow, nbt.clone(), direct.clone())
            })
            .is_some()
        });
        if !credited {
            self.award_dragon_kill(id, &view, blow, nbt, direct);
        }
    }
    /// `ServerPlayer.awardKillScore` for the dragon, on the killer's state.
    fn award_dragon_kill(
        &mut self,
        id: u32,
        view: &horizon_client::advancements::EntityView,
        blow: Option<(DamageKind, bool)>,
        nbt: Option<std::sync::Arc<horizon_core::nbt::Tag>>,
        direct: Option<(Option<String>, Option<[f64; 3]>)>,
    ) {
        self.award_stat("killed", "minecraft:ender_dragon", 1);
        self.award_custom_stat("mob_kills", 1);
        self.score_player_killed(super::commands::Target::Mob(id));
        // KilledTrigger: the damage source `die` was given.
        let blow = blow.map(|(kind, by_player)| {
            let mut view = self.damage_view(Damage {
                kind,
                attacker: by_player.then_some(Who::Player),
                from: None,
                attacker_species: None,
                direct: false,
                direct_on_fire: false,
            });
            // `damageSources().explosion(crystal, player)`: the crystal is the direct entity.
            if kind == DamageKind::Explosion {
                view.direct = Some(horizon_client::advancements::EntityView {
                    kind: "minecraft:end_crystal".to_owned(),
                    ..Default::default()
                });
                view.is_direct = false;
            }
            if let Some(explicit) = &direct {
                // `/damage ... by`: the source names the actual direct entity; it is
                // the causing one only when their types agree (`DamageSource.isDirect`).
                match &explicit.0 {
                    Some(ty) => {
                        let same = view.source.as_ref().is_some_and(|s| s.kind == *ty);
                        view.direct = if same {
                            view.source.clone()
                        } else {
                            Some(horizon_client::advancements::EntityView {
                                kind: ty.clone(),
                                position: explicit.1.unwrap_or_default(),
                                nbt: nbt.as_deref().cloned(),
                                ..Default::default()
                            })
                        };
                        view.is_direct = same;
                    }
                    None => {
                        view.direct = None;
                        view.is_direct = view.source.is_none();
                    }
                }
            } else if super::creatures::projectile_entity(kind).is_some()
                // The projectile that dealt the blow, as it hit.
                && let Some(direct) = view.direct.as_mut()
            {
                direct.nbt = nbt.as_deref().cloned();
            }
            view
        });
        self.trigger_killed(view, blow.as_ref());
    }
    /// Player melee on the dragon's parts or a crystal under the crosshair.
    /// The dragon part under the crosshair within reach: its id and distance.
    pub(super) fn dragon_hit(&self) -> Option<(u32, f64)> {
        let (eye, dir) = self.aim()?;
        let reach: f64 = self.entity_interaction_range();
        let mut best: Option<(u32, f64)> = None;
        for (id, b) in self.special_targets() {
            // A mod's answer names the entity itself, not its reserved id here.
            let entity = match id.checked_sub(CRYSTAL_IDS) {
                Some(i) => self.crystals.get(i as usize).map(|c| c.id),
                None => (self.hit_dragon_part(id)).map(|(d, part)| d.id + 1 + part as u32),
            };
            if self.crosshair_skips(entity.unwrap_or(id)) {
                continue;
            }
            let (lo, hi) = (b.min_position(), b.max_position());
            let (lo, hi) = ([lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
            let (mut t0, mut t1) = (0.0f64, reach);
            let mut hit = true;
            for a in 0..3 {
                if dir[a].abs() < 1e-9 {
                    hit &= eye[a] >= lo[a] && eye[a] <= hi[a];
                    continue;
                }
                let (mut ta, mut tb) = ((lo[a] - eye[a]) / dir[a], (hi[a] - eye[a]) / dir[a]);
                if ta > tb {
                    std::mem::swap(&mut ta, &mut tb);
                }
                t0 = t0.max(ta);
                t1 = t1.min(tb);
            }
            if hit && t0 <= t1 && best.is_none_or(|b| t0 < b.1) {
                best = Some((id, t0));
            }
        }
        best
    }

    /// The 24 nodes (`findClosestNode` builds them on first use).
    fn dragon_nodes(&mut self) -> [[i32; 3]; 24] {
        if let Some(n) = self.dragon.as_ref().and_then(|d| d.nodes) {
            return n;
        }
        let mut nodes = [[0; 3]; 24];
        for (i, node) in nodes.iter_mut().enumerate() {
            let (x, z) = dragon_node_column(i);
            let add = if (12..20).contains(&i) { 15 } else { 5 };
            let y = (self.motion_blocking_no_leaves(x, z) + add).max(73);
            *node = [x, y, z];
        }
        if let Some(d) = self.dragon.as_mut() {
            d.nodes = Some(nodes);
        }
        nodes
    }
    /// `getHeightmapPos(MOTION_BLOCKING_NO_LEAVES)`.
    pub(super) fn motion_blocking_no_leaves(&self, x: i32, z: i32) -> i32 {
        use horizon_world::{heightmap::HeightmapType, worldgen::terrain::TerrainBlockStates};
        let properties = &self.pack.assets.properties;
        (self.world.bottom_y()..self.world.top_y())
            .rev()
            .find(|&y| {
                HeightmapType::MotionBlockingNoLeaves
                    .is_opaque(properties.heightmap_state(self.world.block(x, y, z)))
            })
            .map_or(self.world.bottom_y(), |y| y + 1)
    }
    fn podium_top(&self) -> Vec3 {
        Vec3::new(0.5, f64::from(self.motion_blocking_no_leaves(0, 0)), 0.5)
    }
    /// `EnderDragon.getDragonFight().aliveCrystals()`: the fight's crystal
    /// count for the fight's own dragon, `None` for any other dragon (its
    /// `dragonFight` is null).
    fn own_fight_crystals(&mut self) -> Option<i32> {
        self.is_fight_dragon().then_some(self.fight.alive_crystals)
    }
    /// `EnderDragon.findClosestNode(x, y, z)`: only the middle and inner
    /// rings unless this is the fight's dragon and crystals still stand.
    fn closest_node(&mut self, x: f64, y: f64, z: f64) -> usize {
        let nodes = self.dragon_nodes();
        let start = if self.own_fight_crystals().is_none_or(|c| c == 0) {
            12
        } else {
            0
        };
        let p = [x, y, z].map(jmath::floor_i32);
        let mut best = (10_000.0f32, 0);
        for (i, n) in nodes.iter().enumerate().skip(start) {
            let d = ((n[0] - p[0]).pow(2) + (n[1] - p[1]).pow(2) + (n[2] - p[2]).pow(2)) as f32;
            if d < best.0 {
                best = (d, i);
            }
        }
        best.1
    }
    /// `findPath` (A* over the adjacency masks), optionally ending at `last`.
    fn dragon_path(&mut self, from: usize, to: usize, last: Option<[i32; 3]>) -> Option<Path> {
        let nodes = self.dragon_nodes();
        let min = if self.own_fight_crystals().is_none_or(|c| c == 0) {
            12
        } else {
            0
        };
        path::find_dragon_path(&nodes, min, from, to, last)
    }
    fn next_target(&mut self, path: &mut Option<PathBox>) -> Option<Vec3> {
        let p = path.as_mut()?;
        if p.0.done() {
            return None;
        }
        let c = p.0.next_pos();
        p.0.advance();
        let d = self.dragon.as_mut()?;
        let y = loop {
            let y = f64::from(c[1]) + f64::from(d.random.next_float() * 20.0);
            if y >= f64::from(c[1]) {
                break y;
            }
        };
        Some(Vec3::new(f64::from(c[0]), y, f64::from(c[2])))
    }
    /// `DragonHoldingPatternPhase.findNewTarget` (`holding`) and
    /// `DragonStrafePlayerPhase.findNewTarget`: the next node around a ring.
    /// The fight's dragon aims at the outer (pillar) ring while crystals
    /// stand; in the holding pattern it does even with none left (vanilla
    /// tests `aliveCrystals() >= 0` there, `> 0` in strafe), and then
    /// `findPath` can't reach the node: it stops at the reachable node
    /// nearest it, or gives no path when that is where the dragon is. Any
    /// other dragon keeps to the middle ring.
    fn ring_path(&mut self, clockwise: &mut bool, holding: bool) -> Option<Path> {
        let d = self.dragon.as_mut()?;
        let flip = d.random.next_int_bound(8).unwrap_or(1) == 0;
        let current = {
            let p = d.position;
            self.closest_node(p.x, p.y, p.z)
        };
        let mut target = current as i32;
        if flip {
            *clockwise = !*clockwise;
            target += 6;
        }
        target += if *clockwise { 1 } else { -1 };
        let outer = self
            .own_fight_crystals()
            .is_some_and(|c| if holding { c >= 0 } else { c > 0 });
        if outer {
            target = target.rem_euclid(12);
        } else {
            target = ((target - 12) & 7) + 12;
        }
        let mut path = self.dragon_path(current, target as usize, None)?;
        path.advance();
        Some(path)
    }
    /// `DragonStrafePlayerPhase.setTarget`: a path to the player at `p`.
    fn strafe_begin(&mut self, p: Vec3) {
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let dp = d.position;
        let current = self.closest_node(dp.x, dp.y, dp.z);
        let target = self.closest_node(p.x, p.y, p.z);
        let (fx, fz) = (p.x.floor() as i32, p.z.floor() as i32);
        let sd = Vec3::new(f64::from(fx), dp.y, f64::from(fz))
            .subtract(dp)
            .horizontal_distance();
        let ho = (f64::from(0.4_f32) + sd / 80.0 - 1.0).min(10.0);
        let last = [fx, (p.y + ho).floor() as i32, fz];
        let mut path = self.dragon_path(current, target, Some(last));
        if let Some(path) = path.as_mut() {
            path.advance();
        }
        let mut boxed = path.map(PathBox);
        let target = self.next_target(&mut boxed);
        if let Some(Dragon {
            phase: Phase::Strafe {
                path, target: t, ..
            },
            ..
        }) = self.dragon.as_mut()
        {
            *path = boxed;
            *t = target;
        }
    }
    /// One phase server tick (`doServerTick`).
    fn tick_phase(&mut self) {
        let players = self.fight_players();
        // A crystal destroyed since: strafe the player it named.
        if let Some(d) = self.dragon.as_mut()
            && let Some(who) = d.strafe_request.take()
            && matches!(d.phase, Phase::Holding { .. })
        {
            let target = players.iter().find(|p| p.who == who).copied();
            if let Some(t) = target
                && self.change_dragon_phase(Phase::Strafe {
                    charge: 0,
                    path: None,
                    target: None,
                    clockwise: false,
                    player: Some(t.who),
                })
            {
                self.strafe_begin(t.position);
            }
        }
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let pos = d.position;
        let mut phase = d.phase.clone();
        let collided = false;
        let far = |t: Option<Vec3>| {
            t.map_or(0.0, |t| {
                (t.x - pos.x).powi(2) + (t.y - pos.y).powi(2) + (t.z - pos.z).powi(2)
            })
        };
        let podium = self.podium_top();
        // The egg's place (`getHeightmapPos` at the podium) and its centre.
        let egg = Vec3::new(0.0, podium.y, 0.0);
        let egg_centre = Vec3::new(0.5, podium.y + 0.5, 0.5);
        let mut next: Option<Phase> = None;
        // Where the player a new strafe goes after stands.
        let mut strafe_at: Option<Vec3> = None;
        match &mut phase {
            Phase::Holding {
                path,
                target,
                clockwise,
            } => {
                let dt = far(*target);
                if dt < 100.0 || dt > 22500.0 || collided {
                    let done = path.as_ref().is_some_and(|p| p.0.done());
                    let mut chosen = false;
                    if done {
                        let crystals = self.own_fight_crystals().unwrap_or(0);
                        let r = &mut self.dragon.as_mut().expect("dragon").random;
                        if r.next_int_bound(crystals + 3).unwrap_or(1) == 0 {
                            next = Some(Phase::LandingApproach {
                                path: None,
                                target: None,
                            });
                            chosen = true;
                        } else if let Some(nearest) = nearest_enemy(&players, egg, None, |_| true) {
                            let dist = nearest.position.distance_squared(egg_centre) / 512.0;
                            let r = &mut self.dragon.as_mut().expect("dragon").random;
                            if r.next_int_bound((dist + 2.0) as i32).unwrap_or(1) == 0
                                || r.next_int_bound(crystals + 2).unwrap_or(1) == 0
                            {
                                next = Some(Phase::Strafe {
                                    charge: 0,
                                    path: None,
                                    target: None,
                                    clockwise: false,
                                    player: Some(nearest.who),
                                });
                                strafe_at = Some(nearest.position);
                                chosen = true;
                            }
                        }
                    }
                    if !chosen {
                        if path.as_ref().is_none_or(|p| p.0.done()) {
                            *path = self.ring_path(clockwise, true).map(PathBox);
                        }
                        if let Some(t) = self.next_target(path) {
                            *target = Some(t);
                        }
                    }
                }
            }
            Phase::Strafe {
                charge,
                path,
                target,
                clockwise,
                player,
            } => {
                // Its target as it is now, whatever became of it; gone from
                // the level, or never found: back to the holding pattern.
                let tracked = player.and_then(|who| players.iter().find(|p| p.who == who));
                let Some(pp) = tracked.map(|p| p.position) else {
                    next = Some(Phase::Holding {
                        path: None,
                        target: None,
                        clockwise: false,
                    });
                    self.dragon.as_mut().expect("dragon").phase = phase;
                    if let Some(n) = next {
                        self.change_dragon_phase(n);
                    }
                    return;
                };
                if path.as_ref().is_some_and(|p| p.0.done()) {
                    let dist = pp.subtract(pos).horizontal_distance();
                    let ho = (f64::from(0.4_f32) + dist / 80.0 - 1.0).min(10.0);
                    *target = Some(Vec3::new(pp.x, pp.y + ho, pp.z));
                }
                let dt = far(*target);
                if dt < 100.0 || dt > 22500.0 {
                    if path.as_ref().is_none_or(|p| p.0.done()) {
                        *path = self.ring_path(clockwise, false).map(PathBox);
                    }
                    if let Some(t) = self.next_target(path) {
                        *target = Some(t);
                    }
                }
                let d2 = (pp.x - pos.x).powi(2) + (pp.y - pos.y).powi(2) + (pp.z - pos.z).powi(2);
                // Entity.hasLineOfSight: eye to eye (the dragon's eye is 0.85 of
                // its 8 block height), blocks only.
                let sees = d2 < 4096.0 && {
                    let eye = Vec3::new(pos.x, pos.y + 6.8, pos.z);
                    let target_eye =
                        tracked.map_or(pp.y + 1.62, |p| p.bounds.max_position().y - 0.18);
                    self.mob_world_base(&[])
                        .line_of_sight(eye, Vec3::new(pp.x, target_eye, pp.z))
                };
                if sees {
                    *charge += 1;
                    let d = self.dragon.as_ref().expect("dragon");
                    if *charge >= 5 && within_strafe_angle(d.yaw, pp.x - pos.x, pp.z - pos.z) {
                        // From the head, one block back along the view vector.
                        let head = d.parts[0].0;
                        let view = super::pick_view_vector(d.yaw, 0.0);
                        let start =
                            Vec3::new(head.x - view[0], head.y + 0.5 + 0.5, head.z - view[2]);
                        let to = Vec3::new(pp.x - start.x, pp.y + 0.9 - start.y, pp.z - start.z);
                        self.spawn_dragon_fireball(start, to);
                        *charge = 0;
                        next = Some(Phase::Holding {
                            path: None,
                            target: None,
                            clockwise: false,
                        });
                    }
                } else if *charge > 0 {
                    *charge -= 1;
                }
            }
            Phase::LandingApproach { path, target } => {
                let dt = far(*target);
                if dt < 100.0 || dt > 22500.0 || collided {
                    if path.as_ref().is_none_or(|p| p.0.done()) {
                        let current = self.closest_node(pos.x, pos.y, pos.z);
                        // NEAR_EGG_TARGETING: the enemy nearest the egg.
                        let near_egg = nearest_enemy(&players, egg, None, |_| true);
                        let target_node = match near_egg.map(|p| p.position) {
                            Some(pp) => {
                                let aim = glam::DVec2::new(pp.x, pp.z).normalize_or_zero();
                                self.closest_node(-aim.x * 40.0, 105.0, -aim.y * 40.0)
                            }
                            None => self.closest_node(40.0, podium.y, 0.0),
                        };
                        let last = [
                            podium.x.floor() as i32,
                            podium.y as i32,
                            podium.z.floor() as i32,
                        ];
                        let mut p = self.dragon_path(current, target_node, Some(last));
                        if let Some(p) = p.as_mut() {
                            p.advance();
                        }
                        *path = p.map(PathBox);
                    }
                    if let Some(t) = self.next_target(path) {
                        *target = Some(t);
                    }
                    if path.as_ref().is_some_and(|p| p.0.done()) {
                        next = Some(Phase::Landing { target: None });
                    }
                }
            }
            Phase::Landing { target } => {
                let t = *target.get_or_insert(podium);
                if (t.x - pos.x).powi(2) + (t.y - pos.y).powi(2) + (t.z - pos.z).powi(2) < 1.0 {
                    self.dragon.as_mut().expect("dragon").flame_count = 0;
                    next = Some(Phase::Scanning { time: 0 });
                }
            }
            Phase::Takeoff {
                first,
                path,
                target,
            } => {
                if !*first && path.is_some() {
                    if (podium.x - pos.x).powi(2)
                        + (podium.y - pos.y).powi(2)
                        + (podium.z - pos.z).powi(2)
                        >= 100.0
                    {
                        next = Some(Phase::Holding {
                            path: None,
                            target: None,
                            clockwise: false,
                        });
                    }
                } else {
                    *first = false;
                    let current = self.closest_node(pos.x, pos.y, pos.z);
                    let look = self.dragon_look();
                    let mut t = self.closest_node(-look[0] * 40.0, 105.0, -look[2] * 40.0) as i32;
                    // DragonTakeoffPhase.findNewTarget: `aliveCrystals() > 0`.
                    if self.own_fight_crystals().is_some_and(|c| c > 0) {
                        t = t.rem_euclid(12);
                    } else {
                        t = ((t - 12) & 7) + 12;
                    }
                    let mut p = self.dragon_path(current, t as usize, None).map(PathBox);
                    if let Some(pb) = p.as_mut() {
                        pb.0.advance();
                    }
                    if let Some(t) = self.next_target(&mut p) {
                        *target = Some(t);
                    }
                    *path = p.or(Some(PathBox(Path::default())));
                }
            }
            Phase::Scanning { time } => {
                *time += 1;
                // scanTargeting: within 20 blocks, at most 10 above or below.
                let near = nearest_enemy(&players, pos, Some((pos, 20.0)), |p| {
                    (p.position.y - pos.y).abs() <= 10.0
                })
                .map(|p| p.position);
                if let Some(pp) = near {
                    if *time > 25 {
                        next = Some(Phase::Attacking { ticks: 0 });
                    } else {
                        let d = self.dragon.as_mut().expect("dragon");
                        // It turns only while the player is more than 10 degrees off its
                        // heading (`Math.acos` of the float dot, in degrees, plus 0.5).
                        let aim = vanilla_normalize(glam::DVec3::new(
                            pp.x - d.position.x,
                            0.0,
                            pp.z - d.position.z,
                        ));
                        let r = f64::from(d.yaw * trig::DEG_TO_RAD);
                        let dir = vanilla_normalize(glam::DVec3::new(
                            f64::from(trig::sin(r)),
                            0.0,
                            f64::from(-trig::cos(r)),
                        ));
                        let dot = dir.dot(aim) as f32;
                        let angle =
                            (f64::from(dot).acos() * f64::from(trig::RAD_TO_DEG)) as f32 + 0.5;
                        if angle < 0.0 || angle > 10.0 {
                            let head = d.parts[0].0;
                            let (xd, zd) = (pp.x - head.x, pp.z - head.z);
                            let delta = wrap64(
                                180.0
                                    - trig::atan2(xd, zd) * f64::from(trig::RAD_TO_DEG)
                                    - f64::from(d.yaw),
                            )
                            .clamp(-100.0, 100.0);
                            d.yaw_accel *= 0.8;
                            let dist = ((xd * xd + zd * zd).sqrt() as f32 + 1.0).min(40.0);
                            d.yaw_accel += delta as f32 * (0.7 / dist / dist);
                            d.yaw += d.yaw_accel;
                        }
                    }
                } else if *time >= 100 {
                    // CHARGE_TARGETING: within 150 blocks.
                    let charge = nearest_enemy(&players, pos, Some((pos, 150.0)), |_| true);
                    next = Some(match charge {
                        Some(p) => Phase::Charging {
                            target: Some(p.position),
                            since: 0,
                        },
                        None => Phase::Takeoff {
                            first: true,
                            path: None,
                            target: None,
                        },
                    });
                }
            }
            Phase::Attacking { ticks } => {
                // The growl is `doClientTick`'s (`remote_dragon_phase_tick`).
                *ticks += 1;
                if *ticks > 40 {
                    next = Some(Phase::Flaming { ticks: 0 });
                }
            }
            Phase::Flaming { ticks } => {
                *ticks += 1;
                if *ticks >= 200 {
                    let count = self.dragon.as_ref().map_or(0, |d| d.flame_count);
                    next = Some(if count >= 4 {
                        Phase::Takeoff {
                            first: true,
                            path: None,
                            target: None,
                        }
                    } else {
                        Phase::Scanning { time: 0 }
                    });
                } else if *ticks == 10 {
                    let d = self.dragon.as_ref().expect("dragon");
                    let head = d.parts[0].0;
                    let look = glam::DVec2::new(head.x - pos.x, head.z - pos.z).normalize_or_zero();
                    let (x, z) = (head.x + look.x * 2.5, head.z + look.y * 2.5);
                    let mut y = head.y + 0.5;
                    let (xi, zi) = (x.floor() as i32, z.floor() as i32);
                    while y > 0.0
                        && self
                            .res
                            .facts()
                            .is_air(self.world.block(xi, y.floor() as i32, zi))
                    {
                        y -= 1.0;
                    }
                    let id = self.take_entity_id();
                    self.breath_clouds.push(Breath {
                        attachment_lifetime: Default::default(),
                        join: Default::default(),
                        id,
                        at: [x, y.floor() + 1.0, z],
                        motion: [0.0; 3],
                        radius: 5.0,
                        age: 0,
                        duration: 200,
                        from_dragon: true,
                        victims: Vec::new(),
                        potion: None,
                    });
                    if let Some(d) = self.dragon.as_mut() {
                        d.flame = Some(id);
                    }
                }
            }
            Phase::Charging { target, since } => {
                if target.is_none() || charge_tick(since, far(*target), collided) {
                    next = Some(Phase::Holding {
                        path: None,
                        target: None,
                        clockwise: false,
                    });
                }
            }
            Phase::Dying { target, time } => {
                // `DragonDeathPhase.doClientTick` on the integrated dragon's
                // client copy: `time++ % 10` (the `dup_x1` bytecode leaves
                // the old time for the test), so an explosion puff on the
                // first dying tick and every ten after, through the whole
                // dying flight. The remote copy draws the same puff in
                // `remote_dragon_phase_tick`.
                if *time % 10 == 0 {
                    let o = {
                        let d = self.dragon.as_mut().expect("dragon");
                        dying_puff_offset(&mut d.client_random)
                    };
                    self.particles.add(
                        &ParticleOptions::simple(ParticleType::ExplosionEmitter),
                        [pos.x + o[0], pos.y + 2.0 + o[1], pos.z + o[2]],
                        [0.0; 3],
                    );
                }
                *time += 1;
                let t = *target.get_or_insert(Vec3::new(
                    0.5,
                    f64::from(self.motion_blocking_no_leaves(0, 0)),
                    0.5,
                ));
                let dt = (t.x - pos.x).powi(2) + (t.y - pos.y).powi(2) + (t.z - pos.z).powi(2);
                let d = self.dragon.as_mut().expect("dragon");
                d.health = if !(100.0..=22500.0).contains(&dt) {
                    0.0
                } else {
                    1.0
                };
            }
            Phase::Hover { target } => {
                target.get_or_insert(pos);
            }
        }
        let d = self.dragon.as_mut().expect("dragon");
        d.phase = phase;
        if let Some(n) = next
            && self.change_dragon_phase(n)
            && let Some(at) = strafe_at
        {
            self.strafe_begin(at);
        }
    }
    /// `EnderDragon.getHeadLookVector`.
    fn dragon_look(&self) -> [f64; 3] {
        let Some(d) = self.dragon.as_ref() else {
            return [0.0; 3];
        };
        let pitch = match d.phase {
            Phase::Landing { .. } | Phase::Takeoff { .. } => {
                let p = self.podium_top();
                let dist = ((p.x - d.position.x).powi(2)
                    + (p.y - d.position.y).powi(2)
                    + (p.z - d.position.z).powi(2))
                .sqrt() as f32
                    / 4.0;
                -6.0 / dist.max(1.0) * 1.5 * 5.0
            }
            _ if d.phase.sitting() => -45.0,
            _ => 0.0,
        };
        super::pick_view_vector(d.yaw, pitch)
    }
    /// `getHeadLookVector(1).normalize()`, which the phases' `doClientTick`s
    /// take (a look the dragon has never turned from stays the zero vector).
    fn dragon_look_normalised(&self) -> [f64; 3] {
        let look = self.dragon_look();
        let norm = (look[0] * look[0] + look[1] * look[1] + look[2] * look[2]).sqrt();
        if norm < 1.0e-5 {
            [0.0; 3]
        } else {
            [look[0] / norm, look[1] / norm, look[2] / norm]
        }
    }
    /// `EnderDragon.aiStep` (and `tickDeath`) for the dragon.
    fn tick_dragon(&mut self) {
        // Entity.baseTick: the saved invulnerability window counts down
        // (arismoko/horizon#916), before the dragon's own borrow of the game.
        if let Some(id) = self.dragon.as_ref().map(|d| d.id) {
            self.tick_saved_invulnerable_time(id);
        }
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        // Entity.processFlappingMovement, first in aiStep (a dying dragon's
        // too): last tick's wing beat posts FLAP from where the dragon is now,
        // before this tick's flap step. The dragon's movement emission is ALL.
        if d.flapping() {
            let (id, p) = (d.id, d.position);
            self.post_dragon_event("minecraft:flap", id, [p.x, p.y, p.z]);
        }
        // A mod's game-event hook may have removed it.
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        d.previous = d.position;
        d.previous_yaw = d.yaw;
        d.previous_body_yaw = d.body_yaw;
        d.previous_head_yaw = d.head_yaw;
        d.old_flap = d.flap;
        d.ticks += 1;
        d.hurt_time = (d.hurt_time - 1).max(0);
        d.invulnerable = (d.invulnerable - 1).max(0);
        for part in &mut d.parts {
            part.1 = part.0;
        }
        if !d.alive() {
            self.tick_dragon_death();
            return;
        }
        let silent = self.dragon_silent();
        let d = self.dragon.as_mut().expect("dragon");
        // Mob.baseTick: the ambient sound, rarer right after one.
        let roll = d.random.next_int_bound(1000).unwrap_or(999);
        let waited = d.ambient_time;
        d.ambient_time += 1;
        if roll < waited {
            d.ambient_time = -AMBIENT_INTERVAL;
            let at = [d.position.x, d.position.y, d.position.z];
            // LivingEntity.makeSound draws getVoicePitch from the dragon's own
            // random, then Entity.playSound plays nothing for a silent dragon.
            let r = &mut d.random;
            let pitch = (r.next_float() - r.next_float()) * 0.2 + 1.0;
            if !silent {
                self.audio.play(
                    "minecraft:entity.ender_dragon.ambient",
                    Some(at),
                    5.0,
                    pitch,
                );
            }
        }
        let d = self.dragon.as_mut().expect("dragon");
        // processFlappingMovement: the wing beats. Their sound (`onFlap`,
        // `SoundEvents.ENDER_DRAGON_FLAP`) and the growl (`ENDER_DRAGON_GROWL`)
        // are the client's (`level().isClientSide()`): each player's copy
        // plays them (`tick_remote_dragon`), so the server sends neither.
        // flapSpeed's `(float) Math.pow(2.0, movement.y)`.
        let v = d.velocity;
        let mut flap_speed = 0.2 / (((v.x * v.x + v.z * v.z).sqrt() as f32) * 10.0 + 1.0);
        flap_speed *= 2f64.powf(v.y) as f32;
        d.flap += if d.phase.sitting() {
            0.1
        } else if d.in_wall {
            flap_speed * 0.5
        } else {
            flap_speed
        };
        // checkCrystals: heal 1 every 10 ticks from the nearest crystal, found
        // among those touching the dragon's box grown by 32.
        let crystals = &self.crystals;
        let d = self.dragon.as_mut().expect("dragon");
        // `EndCrystal.isRemoved`.
        d.nearest_crystal = d.nearest_crystal.filter(|&c| crystals.locate(c).is_some());
        if d.nearest_crystal.is_some() && d.ticks % 10 == 0 && d.health < MAX_HEALTH {
            // LivingEntity.setHealth clamps to the maximum.
            d.health = (d.health + 1.0).min(MAX_HEALTH);
        }
        if d.random.next_int_bound(10).unwrap_or(1) == 0 {
            let p = d.position;
            let nearest = self.nearest_crystal_to(p);
            self.dragon.as_mut().expect("dragon").nearest_crystal = nearest;
        }
        let d = self.dragon.as_mut().expect("dragon");
        d.yaw = wrap(d.yaw);
        // EnderDragon.aiStep with isNoAi: the flap stops half way, and nothing
        // else moves it (no flight history, phase, steering or parts), but
        // LivingEntity.tick still runs the inherited Mob.tickHeadTurn after aiStep.
        if d.no_ai {
            d.flap = 0.5;
            d.tick_body_rotation();
            return;
        }
        d.record();
        self.tick_phase();
        // Steering towards the phase's fly target.
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        if let Some(t) = d.phase.target() {
            let (xd, mut yd, zd) = (t.x - d.position.x, t.y - d.position.y, t.z - d.position.z);
            let dist2 = xd * xd + yd * yd + zd * zd;
            let max = f64::from(d.phase.fly_speed());
            let horizontal = (xd * xd + zd * zd).sqrt();
            if horizontal > 0.0 {
                yd = (yd / horizontal).clamp(-max, max);
            }
            d.velocity.y += yd * 0.1;
            d.yaw = wrap(d.yaw);
            // Mth.sin / Mth.cos (the table) and Mth.atan2, as vanilla computes them: a hovering
            // dragon's target is a hair away, where the exact functions turn it another way.
            let aim = vanilla_normalize(glam::DVec3::new(xd, t.y - d.position.y, zd));
            let r = f64::from(d.yaw * trig::DEG_TO_RAD);
            let dir = vanilla_normalize(glam::DVec3::new(
                f64::from(trig::sin(r)),
                d.velocity.y,
                f64::from(-trig::cos(r)),
            ));
            let dot = ((dir.dot(aim) as f32 + 0.5) / 1.5).max(0.0);
            if xd.abs() > f64::from(1.0e-5_f32) || zd.abs() > f64::from(1.0e-5_f32) {
                let rot =
                    (d.velocity.x * d.velocity.x + d.velocity.z * d.velocity.z).sqrt() as f32 + 1.0;
                let turn = match d.phase {
                    Phase::Landing { .. } => rot.min(40.0) / rot,
                    _ => 0.7 / rot.min(40.0) / rot,
                };
                let delta = wrap(180.0 - trig::atan2(xd, zd) as f32 * trig::RAD_TO_DEG - d.yaw)
                    .clamp(-50.0, 50.0);
                d.yaw_accel *= 0.8;
                d.yaw_accel += delta * turn;
                d.yaw += d.yaw_accel * 0.1;
            }
            let span = (2.0 / (dist2 + 1.0)) as f32;
            let speed = 0.06 * (dot * span + (1.0 - span));
            // moveRelative(speed, (0, 0, -1)): getInputVector in doubles, Mth's sine.
            let r = f64::from(d.yaw * trig::DEG_TO_RAD);
            d.velocity.x += f64::from(speed) * f64::from(trig::sin(r));
            d.velocity.z += -f64::from(speed) * f64::from(trig::cos(r));
            let step = if d.in_wall { 0.800000011920929 } else { 1.0 };
            // The dragon's Entity.move is this physics-less step (arismoko/horizon#2414): it
            // goes through the move gate like every other move, self cause,
            // before the position is written.
            let gate = horizon_client::move_gate::armed(
                &self.loop_context,
                d.id,
                "minecraft:ender_dragon",
                horizon_world::entity_move::MoverType::SelfMovement,
                Vec3::new(
                    d.velocity.x * step,
                    d.velocity.y * step,
                    d.velocity.z * step,
                ),
            );
            if !gate.skipped() {
                let moved = gate.delta();
                d.position = Vec3::new(
                    d.position.x + moved.x,
                    d.position.y + moved.y,
                    d.position.z + moved.z,
                );
            }
            let actual =
                vanilla_normalize(glam::DVec3::new(d.velocity.x, d.velocity.y, d.velocity.z));
            let slide = 0.8 + 0.15 * (actual.dot(dir) + 1.0) / 2.0;
            d.velocity = Vec3::new(
                d.velocity.x * slide,
                d.velocity.y * 0.9100000262260437,
                d.velocity.z * slide,
            );
        }
        self.place_dragon_parts();
        self.dragon_contacts();
        // The chunks the dragon passes through re-save their entity lists.
        if let Some(d) = self.dragon.as_ref() {
            for p in [d.previous, d.position] {
                self.world
                    .modified
                    .insert((p.x.floor() as i32 >> 4, p.z.floor() as i32 >> 4));
            }
        }
    }
    /// The part positions from the yaw and the flight history.
    fn place_dragon_parts(&mut self) {
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        // Mth.sin / Mth.cos on floats, as EnderDragon.aiStep places them.
        let msin = |a: f32| trig::sin(f64::from(a));
        let mcos = |a: f32| trig::cos(f64::from(a));
        let tilt = (d.sample(5).0 - d.sample(10).0) as f32 * 10.0 * trig::DEG_TO_RAD;
        let (ct, st) = (mcos(tilt), msin(tilt));
        let r1 = d.yaw * trig::DEG_TO_RAD;
        let (s1, c1) = (msin(r1), mcos(r1));
        let p = d.position;
        let set = |d: &mut Dragon, i: usize, x: f32, y: f64, z: f32| {
            d.parts[i].0 = Vec3::new(p.x + f64::from(x), p.y + y, p.z + f64::from(z));
        };
        set(d, 2, s1 * 0.5, 0.0, -c1 * 0.5);
        set(d, 6, c1 * 4.5, 2.0, s1 * 4.5);
        set(d, 7, c1 * -4.5, 2.0, s1 * -4.5);
        let r2 = d.yaw * trig::DEG_TO_RAD - d.yaw_accel * 0.01;
        let (s2, c2) = (msin(r2), mcos(r2));
        let y_off = if d.phase.sitting() {
            -1.0
        } else {
            d.sample(5).0 - d.sample(0).0
        } as f32;
        set(
            d,
            0,
            s2 * 6.5 * ct,
            f64::from(y_off + st * 6.5),
            -c2 * 6.5 * ct,
        );
        set(
            d,
            1,
            s2 * 5.5 * ct,
            f64::from(y_off + st * 5.5),
            -c2 * 5.5 * ct,
        );
        let p1 = d.sample(5);
        for i in 0..3 {
            let p0 = d.sample(12 + i * 2);
            let rot = d.yaw * trig::DEG_TO_RAD + wrap(p0.1 - p1.1) * trig::DEG_TO_RAD;
            let (ss, cc) = (msin(rot), mcos(rot));
            let dd = (i as f32 + 1.0) * 2.0;
            let x = -(s1 * 1.5 + ss * dd) * ct;
            let y = p0.0 - p1.0 - f64::from((dd + 1.5) * st) + 1.5;
            let z = (c1 * 1.5 + cc * dd) * ct;
            set(d, 3 + i, x, y, z);
        }
        d.tick_body_rotation();
    }
    /// `Level.getEntity`: revenge goals must resolve a dragon too.
    pub(super) fn dragon_targets(&self) -> Vec<(u32, horizon_client::mobs::TargetInfo)> {
        let target = |d: &Dragon| {
            let p = d.position;
            let bounds = Aabb::new(
                Vec3::new(p.x - 8.0, p.y, p.z - 8.0),
                Vec3::new(p.x + 8.0, p.y + 8.0, p.z + 8.0),
            );
            (
                d.id,
                horizon_client::mobs::TargetInfo {
                    position: p,
                    eye_y: p.y + 6.8,
                    bounds,
                    hitbox: bounds,
                    alive: true,
                    can_be_seen_as_enemy: true,
                    is_player: false,
                    creative: false,
                    passenger: false,
                },
            )
        };
        self.dragon
            .iter()
            .filter(|d| d.alive())
            .map(target)
            .collect()
    }
    /// Wing knockback, head and neck damage, and breaking blocks in the way.
    fn dragon_contacts(&mut self) {
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let sitting = d.phase.sitting();
        let recently_hurt = d.hurt_time > 0;
        let body = d.part_box(2);
        let (bc, bz) = (
            (body.min_position().x + body.max_position().x) / 2.0,
            (body.min_position().z + body.max_position().z) / 2.0,
        );
        let wings = [d.part_box(6), d.part_box(7)];
        let heads = [d.part_box(0), d.part_box(1)];
        if !recently_hurt {
            // EntitySelector.NO_CREATIVE_OR_SPECTATOR, every player alike.
            let players: Vec<FightPlayer> = self
                .fight_players()
                .into_iter()
                .filter(|p| p.alive && !p.creative && !p.spectator)
                .collect();
            // `Entity.doTeamsAllowDamage` of the dragon against each player,
            // as the mob loop below asks it: wings still push a protected
            // teammate, but neither wing nor head damage lands.
            let dragon_team = self.mob_team(d.id);
            let allowed: Vec<bool> = players
                .iter()
                .map(|p| {
                    let theirs = match p.who {
                        FightWho::Host => self.player_team(),
                        FightWho::Guest(conn) => self
                            .lan
                            .as_ref()
                            .and_then(|h| h.hub.guest(conn))
                            .and_then(|g| self.score.board.players_team(&g.name)),
                    };
                    horizon_client::scoreboard::teams_allow_damage(dragon_team, theirs)
                })
                .collect();
            for (p, &allowed) in players.iter().zip(&allowed) {
                // knockBack, once for each wing whose zone holds them.
                for w in wings {
                    let zone = w
                        .inflate(Vec3::new(4.0, 2.0, 4.0))
                        .move_by(Vec3::new(0.0, -2.0, 0.0));
                    if zone.intersects(p.bounds) {
                        let (xd, zd) = (p.position.x - bc, p.position.z - bz);
                        let dd = (xd * xd + zd * zd).max(0.1);
                        let push = Vec3::new(xd / dd * 4.0, f64::from(0.2_f32), zd / dd * 4.0);
                        self.as_fight_player(p.who, |g| {
                            g.dragon_wing_knock_back(push, sitting, allowed)
                        });
                    }
                }
                // hurt: the head and the neck.
                if allowed {
                    for h in heads {
                        if h.inflate(Vec3::new(1.0, 1.0, 1.0)).intersects(p.bounds) {
                            self.as_fight_player(p.who, |g| {
                                g.dragon_hurts_player("minecraft:mob_attack", 10.0);
                            });
                        }
                    }
                }
            }
        }
        // EnderDragon.aiStep queries living entities, not only players.
        if let Some(d) = self.dragon.as_ref() {
            let frame = horizon_client::mobs::dragon_contacts::Frame {
                dragon_id: d.id,
                origin: d.position,
                center: (bc, bz),
                wings: wings.map(|w| {
                    w.inflate(Vec3::new(4.0, 2.0, 4.0))
                        .move_by(Vec3::new(0.0, -2.0, 0.0))
                }),
                heads: heads.map(|h| h.inflate(Vec3::new(1.0, 1.0, 1.0))),
                sitting,
                recently_hurt,
            };
            // Keep team lookup in Game (including tamed pets' owner teams).
            let allowed: Vec<bool> = self
                .mobs
                .iter()
                .map(|m| {
                    horizon_client::scoreboard::teams_allow_damage(
                        self.mob_team(d.id),
                        self.mob_team_of(m),
                    )
                })
                .collect();
            // knockBack(wing1), knockBack(wing2), hurt(head), hurt(neck): each
            // part's list in turn, so Thorns' level and dragon draws follow it.
            for part in 0..4 {
                for (index, &allowed) in allowed.iter().enumerate() {
                    if horizon_client::mobs::dragon_contacts::contact_part(
                        crate::game::entity::damage_level_of!(self),
                        &mut self.mobs[index],
                        &frame,
                        allowed,
                        part,
                    ) {
                        let id = self.mobs[index].id;
                        self.mob_post_attack(
                            id,
                            Some(horizon_client::mobs::Who::Mob(frame.dragon_id)),
                            Some("minecraft:ender_dragon"),
                            Some("minecraft:mob_attack"),
                        );
                    }
                }
            }
        }
        self.dragon_check_walls();
    }
    /// `Entity.isSilent` of the dragon: its `Silent`, kept with the fields
    /// Horizon models nowhere (`remember_tags`: `/summon`, a load).
    fn dragon_silent(&self) -> bool {
        let raw = self
            .dragon
            .as_ref()
            .filter(|d| d.id != 0)
            .and_then(|d| self.persist.raw.get(&d.id));
        saved_silent(raw)
    }

    /// `EnderDragonFight.setDragonKilled`.
    fn dragon_killed(&mut self) {
        match self.activate_exit_portal() {
            Err(error) => log::error!("End fight: exit portal activation failed: {error}"),
            Ok(()) if !self.end_portal_active() => {
                log::error!(
                    "End fight: fountain inactive after placement at {:?}",
                    self.fight.exit_portal
                );
            }
            Ok(()) => log::info!(
                "End fight: exit portal active at {:?}",
                self.fight.exit_portal
            ),
        }
        if let Some(g) = self.fight.gateways.pop() {
            let a = 2.0 * (-std::f64::consts::PI + std::f64::consts::PI / 20.0 * f64::from(g));
            let pos = [
                (96.0 * jmath::cos(a)).floor() as i32,
                75,
                (96.0 * jmath::sin(a)).floor() as i32,
            ];
            self.level_event_at(3000, pos, 0);
            let _ = self.place_gateway_at(pos);
        }
        if let Some(egg) = self
            .pack
            .assets
            .registry
            .default_state("minecraft:dragon_egg")
        {
            // `getHeightmapPos(MOTION_BLOCKING, getPodiumLocation(origin))`: one above the
            // column's top block in `blocks_motion_in_heightmap` or holding a fluid.
            let pos =
                self.with_level(|b, level, _| b.motion_blocking_top(level, BlockPos::new(0, 0, 0)));
            let y = pos.y;
            let won_before = self.fight.previously_killed;
            let allowed = self.with_level(|_, level, _| {
                // Vanilla's egg, on the first win only, which `dragon_egg_form` may cancel;
                // then `dragon_fight_won`, asked on every win, may place one or leave it.
                let mut forms = !won_before;
                if level.native_authoritative {
                    if forms {
                        let mut cancel = false;
                        level.native_dragon_egg_form(level.dimension, pos, &mut cancel);
                        forms = !cancel;
                    }
                    let mut egg = None;
                    level.native_dragon_fight_won(
                        level.dimension,
                        pos,
                        won_before,
                        forms,
                        &mut egg,
                    );
                    forms = egg.unwrap_or(forms);
                }
                forms
            });
            if allowed {
                let _ = self.level_set([0, y, 0], egg);
            }
        }
        self.fight.previously_killed = true;
        self.fight.killed = true;
        self.fight.dirty = true;
        self.save_fight();
    }
    /// `DragonStrafePlayerPhase`'s shot: `new DragonFireball(level, dragon,
    /// direction.normalize())`, whose `AbstractHurtingProjectile` constructor
    /// takes the dragon as its owner and `assignDirectionalMovement`s the
    /// direction normalized again times `accelerationPower` (0.1), then
    /// `snapTo` the start with the angles (0, 0), which undoes the
    /// constructor's `setRot(dragon)`: unlike a blaze's, ghast's or wither's,
    /// it does not start at its shooter's rotation. It joins the level's other
    /// projectiles.
    fn spawn_dragon_fireball(&mut self, at: Vec3, dir: Vec3) {
        // Vec3.normalize: a vector shorter than 1e-5 is zero.
        let normalize = |v: Vec3| {
            let l = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
            if l < 1.0e-5 {
                Vec3::new(0.0, 0.0, 0.0)
            } else {
                Vec3::new(v.x / l, v.y / l, v.z / l)
            }
        };
        let n = normalize(normalize(dir));
        self.audio.play(
            "minecraft:entity.ender_dragon.shoot",
            Some([at.x, at.y, at.z]),
            10.0,
            1.0,
        );
        let owner = self.dragon.as_ref().map(|d| Who::Mob(d.id));
        let mut p = horizon_client::projectiles::Projectile::new(
            horizon_client::projectiles::ProjectileKind::DragonFireball,
            at,
            owner,
        );
        p.acceleration = 0.1;
        p.velocity = Vec3::new(n.x * 0.1, n.y * 0.1, n.z * 0.1);
        self.add_projectile(p);
    }
    /// `DragonFireball.onHit` where it burst (`next`): the dragon's breath
    /// cloud and level event 2006, as the fireballs of the dragon's own list
    /// burst before they joined the other projectiles.
    pub(super) fn dragon_fireball_on_hit(&mut self, next: Vec3) {
        let snap_targets: Vec<(Aabb, Vec3)> = self
            .fight_players()
            .iter()
            .filter(|p| p.alive)
            .map(|p| (p.bounds, p.position))
            .chain(
                self.mobs
                    .iter()
                    .filter(|m| m.alive())
                    .map(|m| (m.bounds(), m.position)),
            )
            .collect();
        let id = self.take_entity_id();
        // `next` is the projectile box's bottom (its position), already the
        // hit location vanilla uses; the old -0.5 was for a box-center position.
        let feet = next.components();
        let at = fireball_cloud_origin(feet, &snap_targets);
        self.breath_clouds.push(Breath {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            at,
            motion: [0.0; 3],
            radius: 3.0,
            age: 0,
            duration: 600,
            from_dragon: false,
            victims: Vec::new(),
            potion: None,
        });
        self.level_event_at(2006, feet.map(jmath::floor_i32), 1);
    }
    /// The dragon's breath clouds (`AreaEffectCloud` with instant damage at
    /// a quarter duration scale): shrinking, puffing particles, harming players and mobs.
    /// `DragonSittingFlamingPhase.end`: the flame cloud goes once the
    /// phase is left.
    /// `EnderDragonPhaseManager.setPhase`, with mods asked first (`dragon_change_phase`):
    /// they may cancel the change or begin another phase instead. A phase the dragon
    /// already holds is no change and is not asked about (`set_phase` keeps its rule for
    /// it). The dying flight is never offered: it always happens, and a listener's
    /// replacement with `Dying` is refused (the asked phase stays). A change asked while the
    /// hook runs for this dragon (a listener hurting it, say) is applied at once without
    /// asking again, so a listener cannot recurse; the guard holds until the outer change
    /// commits. A mod's own `set_phase` never comes here. True when the dragon now begins a
    /// phase.
    fn change_dragon_phase(&mut self, wanted: Phase) -> bool {
        let Some(d) = self.dragon.as_mut() else {
            return false;
        };
        if d.phase.id() == wanted.id() || d.changing_phase || matches!(wanted, Phase::Dying { .. })
        {
            d.set_phase(wanted);
            return true;
        }
        let (id, current) = (d.id, d.native_phase());
        let asked = DragonPhase::from_id(wanted.id()).expect("the phases are the vanilla ones");
        let (mut new_phase, mut cancel) = (asked, false);
        if self.native_authoritative()
            && mod_api::__private::listened(mod_api::HookId::DragonChangePhase)
            && let Some(epoch) = self.native_lifecycle.epoch()
        {
            let dragon = DragonRef::new(mod_api::EntityRef::new(epoch, id));
            if let Some(d) = self.dragon.as_mut() {
                d.changing_phase = true;
            }
            self.native_dragon_change_phase(dragon, current, &mut new_phase, &mut cancel);
            if let Some(d) = self.dragon.as_mut() {
                d.changing_phase = false;
            }
        }
        if new_phase == DragonPhase::Dying {
            new_phase = asked;
        }
        // A listener cannot remove the dragon, but it may have hurt it dead meanwhile.
        let Some(d) = self.dragon.as_mut() else {
            return false;
        };
        // Nor may the outer change overwrite the dying flight a nested hit began.
        if cancel || matches!(d.phase, Phase::Dying { .. }) || new_phase == d.native_phase() {
            return false;
        }
        d.set_phase(if new_phase == asked {
            wanted
        } else {
            Phase::from_id(new_phase.id())
        });
        true
    }
    /// Asks mods about, then applies, the phases a hit requested (`Dragon::request_phase`).
    fn settle_dragon_phases(&mut self) {
        let requests = self
            .dragon
            .as_mut()
            .map(|d| std::mem::take(&mut d.phase_requests))
            .unwrap_or_default();
        for phase in requests {
            self.change_dragon_phase(phase);
        }
    }
    pub(super) fn end_dragon_flame(&mut self) {
        let mut ended = false;
        let mut burning = Vec::new();
        for d in self.dragon.iter_mut() {
            if std::mem::take(&mut d.flame_ended) {
                d.flame = None;
                ended = true;
            }
            burning.extend(d.flame);
        }
        if ended {
            // Another dragon's flame burns on.
            self.retain_breath_clouds(|c| !c.from_dragon || burning.contains(&c.id));
        }
    }
    /// `AreaEffectCloud.tick` for dragon breath. Lingering potions tick separately.
    pub(super) fn tick_breath(&mut self) {
        self.end_dragon_flame();
        // `ServerLevel.tick`: a cloud created during the entity pass (by
        // a fireball impact or a flaming dragon) first ticks next pass.
        let born = self.ordered.born;
        let due = |c: &Breath| c.potion.is_none() && c.join < born;
        if !self.breath_clouds.iter().any(due) {
            return;
        }
        // What instant damage reaches: neither creative nor spectator players.
        let players: Vec<FightPlayer> = self
            .fight_players()
            .into_iter()
            .filter(|p| p.alive && !p.creative && !p.spectator)
            .collect();
        // `AreaEffectCloud.serverTick`: the mobs instant damage can affect too.
        let mobs: Vec<(u32, Aabb, Vec3)> = {
            let tags = &self.stations().enchantments.entity_tags;
            self.mobs
                .iter()
                .filter(|m| m.alive() && mob_can_be_affected(tags, &m.kind.id, "instant_damage"))
                .map(|m| (m.id, m.bounds(), m.position))
                .collect()
        };
        let mut harmed: Vec<(FightWho, f32)> = Vec::new();
        let mut harmed_mobs: Vec<(u32, i32, [f64; 3])> = Vec::new();
        let ticking = self.entity_ticking_area();
        let mut clouds = self.breath_clouds.lift();
        #[cfg(test)]
        super::entity::taken_pass_tests::after_take(self);
        clouds.retain_mut(|c| {
            if !due(c) || !ticking(c.at[0].floor() as i32, c.at[2].floor() as i32) {
                return true;
            }
            // `Entity.baseTick`: fire-immune even when `/data` set Fire, and the
            // loaded `PortalCooldown` counts down.
            if let Some(raw) = self.persist.raw.get_mut(&c.id) {
                horizon_client::entity_nbt::count_down_portal_cooldown(raw);
                horizon_client::entity_nbt::clear_positive_fire(raw);
            }
            c.age += 1;
            if breath_expired(c.age, c.duration) {
                return self.forget_expired_cloud(c.id);
            }
            if !c.from_dragon && c.age >= BREATH_WAIT {
                // DragonFireball's cloud: radius per tick (7 - 3) / duration.
                c.radius += (7.0 - 3.0) / c.duration as f32;
            }
            let r = c.radius;
            for _ in 0..((std::f32::consts::PI * r * r) as i32).min(40) {
                let a = self.world.random.next_float() * std::f32::consts::TAU;
                let d = self.world.random.next_float().sqrt() * r;
                let at = [
                    c.at[0] + f64::from(a.cos() * d),
                    c.at[1],
                    c.at[2] + f64::from(a.sin() * d),
                ];
                self.particles.add_with(
                    &ParticleOptions::simple(ParticleType::DragonBreath),
                    at,
                    [0.0, 0.0, 0.0],
                    false,
                    true,
                );
            }
            // AreaEffectCloud: after its wait, each entity every 20 ticks.
            // Instant damage I from the flame cloud, II from a fireball's,
            // both at the cloud's 0.5 scale.
            let amount = harm_amount(u32::from(!c.from_dragon));
            let inside = players
                .iter()
                .filter(|p| cloud_hits(c.at, r, p.bounds, p.position))
                .map(|p| Victim::Player(p.who))
                .chain(
                    mobs.iter()
                        .filter(|m| cloud_hits(c.at, r, m.1, m.2))
                        .map(|m| Victim::Mob(m.0)),
                );
            for victim in breath_victims(c.age, &mut c.victims, inside) {
                match victim {
                    Victim::Player(who) => harmed.push((who, amount)),
                    Victim::Mob(id) => harmed_mobs.push((id, i32::from(!c.from_dragon), c.at)),
                }
            }
            true
        });
        self.breath_clouds
            .restore(clouds, horizon_client::join_seq::RestoreOrder::SpawnsFirst);
        for (who, amount) in harmed {
            self.as_fight_player(who, |g| {
                g.dragon_hurts_player("minecraft:indirect_magic", amount);
            });
        }
        for (id, amplifier, at) in harmed_mobs {
            self.breath_affect_mob(id, amplifier, at);
        }
    }
    /// `EnderDragon.knockBack` on the player in a wing's zone: pushed away
    /// from the body, and hurt for 5 unless the dragon is perched
    /// (`isSitting`), their teams forbid the damage
    /// (`Entity.doTeamsAllowDamage`), or a mob hurt the player within the
    /// last 2 ticks (`getLastHurtByMobTimestamp() < tickCount - 2`). The
    /// post-attack effects (Thorns) follow the same gate as the damage.
    fn dragon_wing_knock_back(&mut self, push: Vec3, sitting: bool, teams_allow: bool) {
        let now = self.world.game_time;
        let hurt_lately = self.player_hurt_by().is_some_and(|(_, at)| at >= now - 2);
        let hurts = teams_allow && !sitting && !hurt_lately && !self.creative;
        if hurts {
            self.note_dragon_attacker("minecraft:mob_attack");
        }
        let before = self.player.as_mut().map(|p| {
            let before = (p.velocity, std::mem::take(&mut p.health.sync_velocity));
            p.velocity = p.velocity.add_vector(push);
            before
        });
        if hurts {
            let origin = self
                .dragon
                .as_ref()
                .map(|d| [d.position.x, d.position.y, d.position.z]);
            let blocking = self.player_blocking(origin, "minecraft:mob_attack", false);
            let attack = self.current_attack();
            let causing = self.dragon.as_ref().map_or(0, |d| d.id as i32);
            let events_before = self.player.as_ref().map_or(0, |p| p.events.len());
            if let Some(id) = self.health_resources.damage.id("minecraft:mob_attack")
                && let Ok(outcome) = self
                    .hurt_player_equipment(id, 5.0, blocking, false, causing, false, &attack, None)
            {
                let recorded = self.player.as_ref().is_some_and(|p| {
                    super::combat::hit_recorded(p.events.get(events_before..), Some(id))
                });
                self.combat.finish_hit("minecraft:mob_attack", recorded);
                self.after_block(
                    outcome,
                    (self.dragon.as_ref().map(|d| d.id), false),
                    HurtSource {
                        damage_type: "minecraft:mob_attack",
                        causing,
                        direct: causing,
                        position: origin,
                    },
                    &attack,
                );
            }
        }
        if let Some((velocity, marked)) = before
            && let Some(p) = self.player.as_mut()
        {
            // The push is tentative only for a damage refusal the teams
            // gate did not cause: vanilla pushes before that gate, so a
            // team-protected player keeps it (a guest's goes out at once).
            if !p.health.sync_velocity && teams_allow {
                p.velocity = velocity;
            }
            p.health.sync_velocity |= marked;
        }
        if teams_allow
            && !sitting
            && !hurt_lately
            && let Some(id) = self.dragon.as_ref().map(|d| d.id)
        {
            self.thorns(id);
        }
    }
    /// `DamageEntity.apply`: the dragon's own random, including when the
    /// wearer's mob source cannot take health from it.
    pub(super) fn dragon_effect_random(&mut self, id: u32) -> Option<f32> {
        self.dragon.get_mut(id).map(|d| d.random.next_float())
    }
    /// `EnderDragon.hurtServer`: Thorns hits the body part, so damage is
    /// quartered plus at most one, with the player as its causing entity.
    pub(super) fn dragon_thorns(&mut self, attacker: u32, min: f32, max: f32) {
        let Some(d) = self.dragon.get_mut(attacker) else {
            return;
        };
        let damage = d.random.next_float() * (max - min) + min;
        let by = Some(self.acting_player());
        self.with_dragon(attacker, |game| {
            game.hurt_dragon(2, damage, true, by, DamageKind::Thorns)
        });
    }
    /// Damage from the dragon, which is its causing entity
    /// (`DamageSources.mobAttack(dragon)`, `indirectMagic(cloud, dragon)`): the
    /// death message names it, or the cloud once the dragon is gone.
    fn dragon_hurts_player(&mut self, damage_type: &str, amount: f32) {
        self.note_dragon_attacker(damage_type);
        self.hurt_player_by(damage_type, amount);
        // EnderDragon.hurt(List) runs effects even when hurtServer refused.
        // The breath cloud's indirect magic never runs them.
        if damage_type == "minecraft:mob_attack"
            && let Some(id) = self.dragon.as_ref().map(|d| d.id)
        {
            self.thorns(id);
        }
    }
    /// The causing entity of the dragon's next `damage_type` damage, for the
    /// death message.
    fn note_dragon_attacker(&mut self, damage_type: &str) {
        if let Some(id) = self.dragon.as_ref().map(|d| d.id) {
            let name = Text::translate("entity.minecraft.ender_dragon", &[]);
            self.note_named_attacker(damage_type, id, name);
        } else if damage_type == "minecraft:indirect_magic" {
            let name = Text::translate("entity.minecraft.area_effect_cloud", &[]);
            self.note_direct_entity(damage_type, name);
        }
    }
    /// `BossHealthOverlay.extractRenderState`: whatever `publish_boss_bars`
    /// (or a server's packets) put on this client's overlay.
    pub(super) fn draw_boss_bars(&self, batch: &mut HudBatch) {
        let draws = self.boss_bar_draws(batch.width as i32, batch.height as i32);
        hud_layout::paint(batch, &self.gui.atlas, &draws);
    }
    /// The boss bars' draws on a `w` x `h` GUI.
    pub(super) fn boss_bar_draws(&self, w: i32, h: i32) -> Vec<hud_layout::GuiDraw> {
        let now = horizon_client::boss_overlay::now_millis();
        let mut bars = self.boss_overlay.bars(now);
        if mod_api::__private::listened(mod_api::HookId::DrawnText) {
            for bar in &mut bars {
                bar.name = bar.name.resolve_legacy();
                self.drawn_text(mod_api::DrawnTextKind::BossBarName, &mut bar.name);
            }
        }
        // NeoForge's `CustomizeGuiOverlayEvent.BossEventProgress`, asked per
        // bar only while a mod listens.
        let customized = mod_api::__private::listened(mod_api::HookId::CustomizeBossEventProgress);
        hud_overlays::boss_overlay(w, h, &bars, &self.gui.atlas.font, |index, at| {
            let Some(bar) = customized
                .then(|| self.boss_overlay.mod_bar(index, now))
                .flatten()
            else {
                return true;
            };
            let bar = bar.try_into_api().unwrap();
            let mut cancel = false;
            self.native_customize_boss_event_progress(
                &bar,
                &mut at.x,
                &mut at.y,
                &mut at.increment,
                &mut cancel,
            );
            !cancel
        })
    }
    /// The dragon fight's bar for a player at `at`
    /// (`EnderDragonFight.dragonEvent`, visible while the fight is not won
    /// and the player is alive within 192 blocks of (0, 128, 0)).
    pub(super) fn dragon_boss_progress(&self, at: [f64; 3], alive: bool) -> Option<f32> {
        if !self.dimension_type().has_ender_dragon_fight
            || !alive
            || !self.fight.loaded
            || self.fight.killed
        {
            return None;
        }
        let near = at[0].powi(2) + (at[1] - 128.0).powi(2) + at[2].powi(2) <= 192.0 * 192.0;
        if !near {
            return None;
        }
        // `updateDragon` takes the health of the fight's own dragon alone.
        let own = self.fight_dragon_id().and_then(|id| self.dragon.get(id));
        Some(own.map_or(1.0, |d| {
            (d.health / d.max_health(&self.motion.attributes)).clamp(0.0, 1.0)
        }))
    }
    /// `BossHealthOverlay.shouldPlayMusic`.
    pub(super) fn boss_music(&self) -> bool {
        self.boss_overlay.should_play_music()
    }
}

/// `DragonDeathPhase.doClientTick`'s puff offset from the dragon: three of
/// its draws widened from the float rolls, `(nextFloat() - 0.5) * 8`,
/// `* 4` and `* 8`.
fn dying_puff_offset(random: &mut LegacyRandom) -> [f64; 3] {
    [
        f64::from((random.next_float() - 0.5) * 8.0),
        f64::from((random.next_float() - 0.5) * 4.0),
        f64::from((random.next_float() - 0.5) * 8.0),
    ]
}

/// `DragonLandingPhase.doClientTick` and `DragonSittingFlamingPhase.doClientTick`:
/// the dragon-breath particles one tick of `doClientTick` spawns at the head, as
/// (position, velocity) pairs. `look` is `EnderDragon.getHeadLookVector(1)`
/// normalised, `head` the head part's centre (`getY(0.5)`), `motion` the
/// dragon's `getDeltaMovement`, and `random` the stream the jitter comes from.
/// Both phases rotate `look` by a quarter turn and throw the result away, so
/// every puff of a fan leaves along the same line; a flaming dragon walks down
/// that line in six steps.
fn breath_puffs(
    phase: &Phase,
    look: [f64; 3],
    head: [f64; 3],
    motion: [f64; 3],
    random: &mut LegacyRandom,
) -> Vec<([f64; 3], [f64; 3])> {
    // A puff's start: the head's centre jittered by `nextGaussian() / 2`.
    let jitter = |random: &mut LegacyRandom| {
        [
            head[0] + random.next_gaussian() / 2.0,
            head[1] + random.next_gaussian() / 2.0,
            head[2] + random.next_gaussian() / 2.0,
        ]
    };
    match phase {
        // Eight a tick, along `-look * 0.08F` (0.3 for the vertical part) plus
        // the dragon's own motion.
        Phase::Landing { .. } => (0..8)
            .map(|_| {
                (
                    jitter(random),
                    [
                        -look[0] * f64::from(0.08_f32) + motion[0],
                        -look[1] * f64::from(0.3_f32) + motion[1],
                        -look[2] * f64::from(0.08_f32) + motion[2],
                    ],
                )
            })
            .collect(),
        // Every second tick of the first ten: eight starts, each a fan of six
        // puffs down the look line, the vertical part of the speed once.
        Phase::Flaming { ticks } if ticks % 2 == 0 && *ticks < 10 => {
            let mut puffs = Vec::with_capacity(48);
            for _ in 0..8 {
                let at = jitter(random);
                for j in 0..6 {
                    let j = f64::from(j);
                    puffs.push((
                        at,
                        [
                            -look[0] * f64::from(0.08_f32) * j,
                            -look[1] * f64::from(0.6_f32),
                            -look[2] * f64::from(0.08_f32) * j,
                        ],
                    ));
                }
            }
            puffs
        }
        _ => Vec::new(),
    }
}
pub(super) struct Breath {
    /// Entity-owned registration metadata; content clones are detached.
    pub(super) attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub(in crate::game) join: horizon_client::join_seq::JoinSeq,
    /// Its entity id once a server's players track it (0 until then).
    pub(super) id: u32,
    pub(super) at: [f64; 3],
    pub(super) motion: [f64; 3],
    pub(super) radius: f32,
    pub(super) age: i32,
    pub(super) duration: i32,
    pub(super) from_dragon: bool,
    /// Who it hit and until which age (`AreaEffectCloud.victims`).
    pub(super) victims: Vec<(Victim, i32)>,
    /// A lingering potion's cloud (`ThrownLingeringPotion`): what it applies.
    pub(super) potion: Option<super::potions::PotionCloud>,
}

horizon_client::impl_joined!(Breath, Dragon);
horizon_mod_runtime::impl_attachment_lifetime!(Breath);

impl Breath {
    /// `AreaEffectCloud.isWaiting`: before its wait time (20 ticks, 10 for a
    /// lingering potion's).
    pub(super) fn waiting(&self) -> bool {
        self.age < self.potion.as_ref().map_or(20, |p| p.settings.wait_time)
    }
}
impl Game<'_> {
    /// The dragon and part a hit on `id` lands on: the projectiles' reserved
    /// part ids ([`Self::special_targets`]) or a part's own entity id.
    pub(super) fn hit_dragon_part(&self, id: u32) -> Option<(&Dragon, usize)> {
        if (SPECIAL..SPECIAL + 8).contains(&id) {
            return Some((self.dragon.iter().next()?, (id - SPECIAL) as usize));
        }
        self.dragon.part_source(id)
    }
    pub(super) fn dragon_part_owner_id(&self, id: u32) -> Option<u32> {
        self.hit_dragon_part(id).map(|(dragon, _)| dragon.id)
    }
    /// Run `f` with the dragon `id` as the one the methods without an id act on
    /// (`self.dragon.as_ref()`). None, without running it, when it is not there.
    pub(super) fn with_dragon<R>(&mut self, id: u32, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let join = self.dragon.get(id)?.join;
        let outer = self.dragon.set_active(Some(join));
        let result = f(self);
        self.dragon.set_active(outer);
        Some(result)
    }
    /// Run `f` for each dragon here now, in join order, except `skip`.
    pub(super) fn each_dragon(&mut self, skip: Option<u32>, mut f: impl FnMut(&mut Self, u32)) {
        let ids: Vec<_> = self.dragon.iter().map(|dragon| dragon.id).collect();
        for id in ids.into_iter().filter(|id| Some(*id) != skip) {
            self.with_dragon(id, |game| f(game, id));
        }
    }
    /// The End fight's own dragon, if it is here: the one whose UUID is the
    /// fight's (`EnderDragonFight.dragonUUID`).
    pub(super) fn fight_dragon_id(&self) -> Option<u32> {
        let uuid = self.fight.dragon_uuid?;
        if !self.dimension_type().has_ender_dragon_fight {
            return None;
        }
        self.dragon
            .iter()
            .find(|dragon| {
                dragon.id != 0 && self.persist.uuids.get(&dragon.id).copied() == Some(uuid)
            })
            .map(|dragon| dragon.id)
    }

    /// `EnderDragonRenderer` and `EnderDragonModel.setupAnim`.
    pub(super) fn dragon_geometry(
        &self,
        d: &Dragon,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
        additive: &mut Vec<Vertex>,
    ) {
        let Some(model) = self.dragon_model.as_ref() else {
            return;
        };
        let a = alpha as f32;
        let sprite = |n: &str| {
            self.gui
                .atlas
                .sprites
                .get(n)
                .map(|r| [r.u0, r.v0, r.u1, r.v1])
        };
        let (Some(skin), Some(eyes)) = (
            sprite("entity/enderdragon/dragon"),
            sprite("entity/enderdragon/dragon_eyes"),
        ) else {
            return;
        };
        let p = d.previous.lerp(d.position, alpha);
        let pos = glam::DVec3::new(p.x, p.y, p.z);
        let h = |delay: usize| d.sample_lerp(delay, a);
        let yr = h(7).1;
        let rot2 = (h(5).0 - h(10).0) as f32;
        let mut base = glam::Mat4::from_translation((pos - camera).as_vec3())
            * glam::Mat4::from_rotation_y((-yr).to_radians())
            * glam::Mat4::from_rotation_x((rot2 * 10.0).to_radians())
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0, 1.0))
            * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));
        let rays_base = base * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.0, -2.0));
        // setupAnim.
        let flap = (d.old_flap + (d.flap - d.old_flap) * a) * std::f32::consts::TAU;
        let mut bounce = (flap - 1.0).sin() + 1.0;
        bounce = (bounce * bounce + bounce * 2.0) * 0.05;
        base *=
            glam::Mat4::from_translation(glam::Vec3::new(0.0, (bounce - 2.0) * 16.0, -48.0) / 16.0)
                * glam::Mat4::from_rotation_x((bounce * 2.0).to_radians());
        let mut poses = horizon_client::mobs::anim::Poses::pooled();
        poses.reset(model);
        poses.get("jaw")[3] = (flap.sin() + 1.0) * 0.2;
        let sitting = d.phase.sitting();
        let landing = matches!(d.phase, Phase::Landing { .. } | Phase::Takeoff { .. });
        let egg_dist = {
            let p = self.podium_top();
            ((p.x - d.position.x).powi(2)
                + (p.y - d.position.y).powi(2)
                + (p.z - d.position.z).powi(2))
            .sqrt()
        };
        let head_offset = |part: usize, start: (f64, f32), point: (f64, f32)| -> f32 {
            if landing {
                part as f32 / (egg_dist / 4.0).max(1.0) as f32
            } else if sitting {
                part as f32
            } else if part == 6 {
                0.0
            } else {
                (point.0 - start.0) as f32
            }
        };
        let start = h(6);
        let rot2y = wrap(h(5).1 - h(10).1);
        let rot = wrap(h(5).1 + rot2y / 2.0);
        let deg = std::f32::consts::PI / 180.0;
        let (mut xx, mut yy, mut zz) = (0.0f32, 20.0f32, -12.0f32);
        for i in 0..5 {
            let point = h(5 - i);
            let pose = poses.get(&format!("neck{i}"));
            let neck_x = (i as f32 * 0.45 + flap).cos() * 0.15;
            pose[4] = wrap(point.1 - start.1) * deg * 1.5;
            pose[3] = neck_x + head_offset(i, start, point) * deg * 1.5 * 5.0;
            pose[5] = -wrap(point.1 - rot) * deg * 1.5;
            pose[0] = xx;
            pose[1] = yy;
            pose[2] = zz;
            let (xr, yrr) = (pose[3], pose[4]);
            xx -= yrr.sin() * xr.cos() * 10.0;
            yy += xr.sin() * 10.0;
            zz -= yrr.cos() * xr.cos() * 10.0;
        }
        let current = h(0);
        let head = poses.get("head");
        head[0] = xx;
        head[1] = yy;
        head[2] = zz;
        head[4] = wrap(current.1 - start.1) * deg;
        head[3] = wrap(head_offset(6, start, current)) * deg * 1.5 * 5.0;
        head[5] = -wrap(current.1 - rot) * deg;
        poses.get("body")[5] = -rot2y * 1.5 * deg;
        let lw = [0.125 - flap.cos() * 0.2, -0.25, -(flap.sin() + 0.125) * 0.8];
        let lt = ((flap + 2.0).sin() + 0.5) * 0.75;
        {
            let p = poses.get("left_wing");
            (p[3], p[4], p[5]) = (lw[0], lw[1], lw[2]);
        }
        poses.get("left_wing_tip")[5] = lt;
        {
            let p = poses.get("right_wing");
            (p[3], p[4], p[5]) = (lw[0], -lw[1], -lw[2]);
        }
        poses.get("right_wing_tip")[5] = -lt;
        for side in ["left", "right"] {
            poses.get(&format!("{side}_hind_leg"))[3] = 1.0 + bounce * 0.1;
            poses.get(&format!("{side}_hind_leg_tip"))[3] = 0.5 + bounce * 0.1;
            poses.get(&format!("{side}_hind_foot"))[3] = 0.75 + bounce * 0.1;
            poses.get(&format!("{side}_front_leg"))[3] = 1.3 + bounce * 0.1;
            poses.get(&format!("{side}_front_leg_tip"))[3] = -0.5 - bounce * 0.1;
            poses.get(&format!("{side}_front_foot"))[3] = 0.75 + bounce * 0.1;
        }
        let mut tail_x = 0.0f32;
        let (mut xx, mut yy, mut zz) = (0.0f32, 10.0f32, 60.0f32);
        let start = h(11);
        for i in 0..12 {
            let point = h(12 + i);
            tail_x += (i as f32 * 0.45 + flap).sin() * 0.05;
            let p = poses.get(&format!("tail{i}"));
            p[4] = (wrap(point.1 - start.1) * 1.5 + 180.0) * deg;
            p[3] = tail_x + (point.0 - start.0) as f32 * deg * 1.5 * 5.0;
            p[5] = wrap(point.1 - rot) * deg * 1.5;
            p[0] = xx;
            p[1] = yy;
            p[2] = zz;
            let (xr, yrr) = (p[3], p[4]);
            yy += xr.sin() * 10.0;
            zz -= yrr.cos() * xr.cos() * 10.0;
            xx -= yrr.sin() * xr.cos() * 10.0;
        }
        let [x, y, z] = d.position.components().map(jmath::floor_i32);
        let l = self.world.light(x, y, z);
        let light = (u32::from(l >> 4) * 16) | ((u32::from(l & 15) * 16) << 8);
        let death = if d.death_time > 0 {
            d.death_time as f32 + a
        } else {
            0.0
        };
        // Dying: DYING_RENDER_TYPE, `entityCutoutDissolve` of the skin with dragon_exploding as
        // the mask, white at `ARGB.white(1 - deathTime / 200)` and no overlay.
        let mask = sprite("entity/enderdragon/dragon_exploding").filter(|_| death > 0.0);
        let (color, overlay) = if mask.is_some() {
            (dissolve_color(death), horizon_client::gfx::DISSOLVE_OVERLAY)
        } else {
            (0xFFFF_FFFF, u32::from(d.hurt_time > 0))
        };
        let first = out.len();
        horizon_client::mobs::render::draw(model, base, &poses, skin, color, light, overlay, out);
        if let Some(mask) = mask {
            dissolve_mask(&mut out[first..], skin, mask);
        }
        // The skin's OptiFine emissive overlay, full bright.
        let glow = self
            .res
            .mob_data()
            .emissive
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .overlay("entity/enderdragon/dragon")
            .and_then(sprite);
        if let Some(glow) = glow.filter(|_| mask.is_none()) {
            let full = horizon_client::mobs::render::FULL_BRIGHT;
            horizon_client::mobs::render::draw(model, base, &poses, glow, color, full, 0, out);
        }
        // RenderTypes.eyes: the glowing eyes, added on top.
        let eyes_start = additive.len();
        horizon_client::mobs::render::draw(
            model,
            base,
            &poses,
            eyes,
            0xFFFF_FFFF,
            240 | 240 << 8,
            0,
            additive,
        );
        // `RenderTypes.eyes` has an `OitPipelineSet`: improved transparency
        // moves the tagged quads into its stages (the HDR tier is the eyes'
        // shine, `mobs::render::EYES_TIER`).
        for v in &mut additive[eyes_start..] {
            v.layer = 2
                | horizon_client::gfx::OIT_ENTITY
                | u32::from(horizon_client::mesher::BRIGHT) << 16;
            // rendertype_eyes has no face shading: normal w 0 keeps the colour as it is.
            v.normal = [0; 4];
        }
        self.lit_entity(first..out.len());
        if death > 0.0 {
            let rays = additive.len();
            self.dragon_rays(rays_base, death / 200.0, additive);
            for v in &mut additive[rays..] {
                v.layer |= u32::from(horizon_client::mesher::VERY_BRIGHT) << 16;
            }
        }
        // The healing beam to the nearest crystal.
        if let Some(c) = d
            .nearest_crystal
            .and_then(|c| self.crystals.get(self.crystals.locate(c)?))
        {
            let bob = f64::from(horizon_client::end_crystal::y(c.time as f32 + a));
            let to = glam::DVec3::new(c.position.x, c.position.y + bob, c.position.z);
            self.crystal_beam(pos, to - pos, self.visual_ticks() as f32 + a, camera, out);
        }
    }
    /// `EnderDragonRenderer.submitRays`: untextured, additive death rays.
    fn dragon_rays(&self, base: glam::Mat4, t: f32, out: &mut Vec<Vertex>) {
        dragon_rays(base, t, self.gui.atlas.font.white(), out);
    }
    /// `submitCrystalBeams`: an eight-sided tube from `from` (+2 up) along
    /// `delta`, the beam texture scrolling along it.
    pub(super) fn crystal_beam(
        &self,
        from: glam::DVec3,
        delta: glam::DVec3,
        time: f32,
        camera: glam::DVec3,
        out: &mut Vec<Vertex>,
    ) {
        let Some(s) = self
            .gui
            .atlas
            .sprites
            .get("entity/end_crystal/end_crystal_beam")
            .copied()
        else {
            return;
        };
        // `EnderDragonRenderer.submitCrystalBeams`: a separate surface from
        // the owner, with endpoints that do not follow its rigid motion.
        self.mark_motion(out.len(), 0);
        self.mark_entity(out.len(), "minecraft:end_crystal_beam");
        let q = |v: f32| (v * 65535.0).round().clamp(0.0, 65535.0) as u32;
        let wrap_light = q(s.v0) | q(s.v1 - s.v0) << 16;
        let (dx, dy, dz) = (delta.x as f32, delta.y as f32, delta.z as f32);
        let horizontal = (dx * dx + dz * dz).sqrt();
        let length = (dx * dx + dy * dy + dz * dz).sqrt();
        let m = glam::Mat4::from_translation(
            (from - camera).as_vec3() + glam::Vec3::new(0.0, 2.0, 0.0),
        ) * glam::Mat4::from_rotation_y(-dz.atan2(dx) - std::f32::consts::FRAC_PI_2)
            * glam::Mat4::from_rotation_x(-horizontal.atan2(dy) - std::f32::consts::FRAC_PI_2);
        let (v0, v1) = (-time * 0.01, length / 32.0 - time * 0.01);
        let (mut last_sin, mut last_cos, mut last_u) = (0.0f32, 0.75f32, 0.0f32);
        let u = |x: f32| s.u0 + (s.u1 - s.u0) * x;
        for i in 1..=8 {
            let a = i as f32 * std::f32::consts::TAU / 8.0;
            let (sin, cos) = (a.sin() * 0.75, a.cos() * 0.75);
            let uu = i as f32 / 8.0;
            for (p, uv, c) in [
                (
                    glam::Vec3::new(last_sin * 0.2, last_cos * 0.2, 0.0),
                    [u(last_u), v0],
                    0xFF00_0000,
                ),
                (
                    glam::Vec3::new(last_sin, last_cos, length),
                    [u(last_u), v1],
                    0xFFFF_FFFF,
                ),
                (glam::Vec3::new(sin, cos, length), [u(uu), v1], 0xFFFF_FFFF),
                (
                    glam::Vec3::new(sin * 0.2, cos * 0.2, 0.0),
                    [u(uu), v0],
                    0xFF00_0000,
                ),
            ] {
                out.push(Vertex {
                    normal: [0; 4],
                    pos: m.transform_point3(p).to_array(),
                    uv,
                    // HDR output: the healing beam shines (entity.wgsl hdr_entity_mark).
                    layer: 6 | u32::from(horizon_client::mesher::BRIGHT) << 16,
                    color: c,
                    light: wrap_light,

                    glint_uv: [0.0, 0.0],
                });
            }
            (last_sin, last_cos, last_u) = (sin, cos, uu);
        }
    }
    /// Dragon fireballs as the dragon_fireball sprite facing the camera.
    pub(super) fn dragon_fireball_geometry(&self) -> impl Fn(glam::DVec3, &mut Vec<Vertex>) + '_ {
        let sprite = self
            .gui
            .atlas
            .sprites
            .get("entity/enderdragon/dragon_fireball")
            .copied();
        let forward = glam::DVec3::from_array(super::view_vector(self.yaw, self.pitch));
        let right = forward.cross(glam::DVec3::Y).normalize_or_zero();
        let up = right.cross(forward).normalize_or_zero();
        move |p, out| {
            let Some(s) = sprite else { return };
            // DragonFireballRenderer: scale 2, full bright.
            let h = 1.0;
            for (c, uv) in [
                (p - right * h - up * h, [s.u0, s.v1]),
                (p + right * h - up * h, [s.u1, s.v1]),
                (p + right * h + up * h, [s.u1, s.v0]),
                (p - right * h + up * h, [s.u0, s.v0]),
            ] {
                out.push(Vertex {
                    normal: [0; 4],
                    pos: c.as_vec3().to_array(),
                    uv,
                    layer: 0,
                    color: 0xFFFF_FFFF,
                    light: 240 | 240 << 8,

                    glint_uv: [0.0, 0.0],
                });
            }
        }
    }
    pub(super) fn fight_ready(&mut self) -> bool {
        self.load_fight();
        // spawnExitPortal runs from scanState and the dragon's death, both
        // only with players in the fight.
        self.fight.loaded && self.fight.players
    }
    pub(super) fn exit_portal(&self) -> Option<[i32; 3]> {
        self.fight.exit_portal
    }
    pub(super) fn set_exit_portal(&mut self, origin: [i32; 3]) {
        if self.fight.exit_portal.is_none() {
            self.fight.exit_portal = Some(origin);
            self.fight.dirty = true;
        }
    }
}
/// `Entity.isSilent` from an entity's saved compound: `Silent`, written only
/// when set.
fn saved_silent(raw: Option<&Tag>) -> bool {
    matches!(raw.and_then(|t| t.get("Silent")), Some(Tag::Byte(b)) if *b != 0)
}
/// Saving and loading the dragon and the crystals as chunk entities.
impl Dragon {
    /// `Entity.firstTick`: no tick has run yet.
    pub(super) fn first_tick(&self) -> bool {
        self.ticks == 0
    }
    pub(super) fn to_nbt(&self, uuid: [i32; 4], raw: Option<&Tag>) -> Tag {
        let mut tag = horizon_client::entity_nbt::vehicle_to_nbt(
            "minecraft:ender_dragon",
            self.position,
            self.velocity,
            [self.yaw, 0.0],
            (false, 0.0),
            uuid,
            raw,
        );
        if let Tag::Compound(map) = &mut tag {
            map.insert("Health".into(), Tag::Float(self.health.to_bits()));
            map.insert("DragonPhase".into(), Tag::Int(self.phase.id()));
            map.insert("DragonDeathTime".into(), Tag::Int(self.death_time));
            if self.persistent {
                map.insert("PersistenceRequired".into(), Tag::Byte(1));
            }
            // Mob.addAdditionalSaveData always writes LeftHanded and writes NoAI only when set.
            map.insert("LeftHanded".into(), Tag::Byte(i8::from(self.left_handed)));
            if self.no_ai {
                map.insert("NoAI".into(), Tag::Byte(1));
            }
            map.insert(
                "sitting_damage_received".into(),
                Tag::Float(self.sitting_damage.to_bits()),
            );
            self.equipment.store(map);
            horizon_client::entity_nbt::put_live_attributes(map, &self.live);
        }
        tag
    }
    pub(super) fn from_nbt(tag: &Tag, seed: i64) -> Option<Self> {
        let (position, velocity, yaw) = horizon_client::entity_nbt::boat_from_nbt(tag)?;
        let mut d = Self::new(position, yaw, seed);
        d.velocity = velocity;
        d.live.load(tag.get("attributes"), |_| true);
        // Vanilla getFloatOr/getIntOr accept any numeric tag type.
        // LivingEntity.readAdditionalSaveData reads Health through setHealth,
        // which clamps it to the live max health: the load in `persist` does
        // that clamp once the catalog is at hand.
        d.health = nbt_value::float(tag.get("Health")).map_or(d.health, |h| h as f32);
        d.sitting_damage =
            nbt_value::float(tag.get("sitting_damage_received")).unwrap_or(0.0) as f32;
        if let Some(p) = nbt_value::number(tag.get("DragonPhase")) {
            d.phase = Phase::from_id(p as i32);
        }
        if let Some(t) = nbt_value::number(tag.get("DragonDeathTime")) {
            d.death_time = t as i32;
        }
        d.persistent = horizon_client::entity_nbt::flag(tag, "PersistenceRequired");
        if let Some(equipment) = tag.get("equipment") {
            d.equipment = horizon_items::equipment::Equipment::read(equipment);
        }
        d.no_ai = matches!(tag.get("NoAI"), Some(Tag::Byte(b)) if *b != 0);
        d.left_handed = horizon_client::entity_nbt::flag(tag, "LeftHanded");
        Some(d)
    }
}
impl Game<'_> {
    /// `FireworkRocketEntity.dealExplosionDamage` on the dragon acted on: a living
    /// entity in the rocket's `inflate(5)` box and within 5 blocks, seen at its
    /// feet or middle, takes `EnderDragon.hurtServer` (`hurt(body, ...)`).
    pub(super) fn rocket_blast_dragon(
        &mut self,
        from: Vec3,
        damage: f32,
        reach: Aabb,
        by: Option<FightWho>,
    ) {
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let p = d.position;
        let d2 = (p.x - from.x).powi(2) + (p.y - from.y).powi(2) + (p.z - from.z).powi(2);
        if d2 > 25.0 || !d.whole_box().intersects(reach) {
            return;
        }
        let world = self.mob_world_base(&[]);
        let sees = (0..2).any(|step| {
            let to = Vec3::new(p.x, p.y + 8.0 * 0.5 * f64::from(step), p.z);
            world.clear_between(from, to, false)
        });
        if !sees {
            return;
        }
        let amount = super::fireworks::blast_damage(damage, from, p);
        self.hurt_dragon(2, amount, true, by, DamageKind::Fireworks);
    }
    /// `ServerExplosion.hurtEntities`: crystals in reach are removed without another
    /// blast; explosions always hurt dragons, except one `explosion_detonate` spared.
    pub(super) fn explosion_hits_special(
        &mut self,
        center: [f64; 3],
        radius: f32,
        blocks: &[[i32; 3]],
        damage_type: &str,
    ) {
        let diameter = f64::from(radius * 2.0);
        let in_reach = |p: Vec3| {
            ((p.x - center[0]).powi(2) + (p.y - center[1]).powi(2) + (p.z - center[2]).powi(2))
                .sqrt()
                / diameter
                <= 1.0
        };
        let crystals: Vec<Vec3> = self
            .crystals
            .iter()
            .filter(|c| in_reach(c.position) && self.combat.visits(c.id))
            .map(|c| c.position)
            .collect();
        // The blast's source carries the player who set it off, if any.
        let by = self.fight.blast_by;
        for at in crystals {
            // Look up the current index after each removal.
            if let Some(i) = self.crystals.iter().position(|c| c.position == at) {
                let id = self.crystals[i].id;
                let causing = self.blast_attacker().map_or(0, |(id, _)| id as i32);
                let vanilla =
                    self.crystals[i].invulnerable && !self.creative_damage_source_id(causing);
                let source = HurtSource {
                    damage_type,
                    causing,
                    direct: self
                        .combat
                        .explosion_direct
                        .or(self.combat.explosion_source)
                        .map_or(0, |id| id as i32),
                    position: Some(center),
                };
                if self.native_nonliving_invulnerable(id, "minecraft:end_crystal", source, vanilla)
                {
                    continue;
                }
                self.crystals[i].invulnerable = false;
                self.destroy_crystal(i, by, CrystalDamage::Explosion);
            }
        }
        self.each_dragon(None, |game, id| {
            if game.combat.visits(id) {
                game.explosion_hits_dragon(center, radius, blocks, by);
            }
        });
    }
    /// `ServerExplosion.hurtEntities` on one dragon: each part's damage, then the blast's push.
    fn explosion_hits_dragon(
        &mut self,
        center: [f64; 3],
        radius: f32,
        blocks: &[[i32; 3]],
        by: Option<FightWho>,
    ) {
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let hits = d.explosion_hits(center, radius, |b| {
            let (lo, hi) = (b.min_position(), b.max_position());
            self.seen_percent(center, [lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z])
        });
        let whole = d.whole_box();
        let (lo, hi) = (whole.min_position(), whole.max_position());
        let exposure = self.seen_percent(center, [lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
        for (part, amount) in hits {
            self.hurt_dragon(part, amount, true, by, DamageKind::Explosion);
        }
        let Some((id, mut push)) = self
            .dragon
            .as_ref()
            .and_then(|d| Some((d.id, d.explosion_knockback(center, radius, exposure)?)))
        else {
            return;
        };
        self.native_explosion_knockback(self.dim.id(), center, blocks, Some(id), &mut push);
        // The dragon is stored apart from the mobs, so the blast walk's
        // `push_from_explosion` never reaches it: the same finite gate here,
        // applied whole or not at all.
        if let Some(d) = self.dragon.as_mut()
            && let Some(summed) =
                finite_velocity_add(d.velocity, Vec3::new(push[0], push[1], push[2]))
        {
            d.velocity = summed;
        }
    }
}
impl Game<'_> {
    /// The dragons with an id above `after` as guests track them
    /// (`EnderDragon.getAddEntityPacket` and the synched data that differs from
    /// the defaults: its health, defined as 1, and `DATA_PHASE`, defined as
    /// hovering). Vanilla pairs it with no attribute instances.
    pub(super) fn lan_dragon_states(
        &self,
        after: u32,
    ) -> impl Iterator<Item = horizon_client::lan::entity::EntityState> + '_ {
        self.dragon
            .iter()
            .filter(move |d| d.id != 0 && d.id > after)
            .map(|d| self.lan_dragon_state(d))
    }
    fn lan_dragon_state(&self, d: &Dragon) -> horizon_client::lan::entity::EntityState {
        use horizon_protocol::entity_data::serializer;
        let meta = d.lan_meta(self.entity_silent(d.id));
        horizon_client::lan::entity::EntityState {
            id: d.id as i32,
            uuid: super::lan::entity_uuid(d.id),
            kind: "minecraft:ender_dragon".to_owned(),
            position: [d.position.x, d.position.y, d.position.z],
            yaw: d.yaw,
            pitch: 0.0,
            head_yaw: d.yaw,
            on_ground: false,
            velocity: [d.velocity.x, d.velocity.y, d.velocity.z],
            acceleration_power: None,
            minecart_steps: None,
            data: 0,
            meta,
            forced_meta: [0; 4],
            // Back at their defaults the values leave `meta`, and the clients
            // still hold the old ones.
            defaults: vec![
                (4, serializer::BOOLEAN, Value::Bool(false)),
                (9, serializer::FLOAT, Value::Float(1.0)),
                (15, serializer::BYTE, Value::Byte(0)),
                (16, serializer::INT, Value::Int(10)),
            ],
            equipment: Vec::new(),
            attributes: Vec::new(),
            precise: false,
            vertical_collision: false,
            horizontal_collision: false,
            needs_sync: false,
            sync_position: false,
            stepped: true,
            idle: false,
            bare: false,
            ..Default::default()
        }
    }
}
impl Game<'_> {
    /// The dragon and fight for `horizon-ctl status`.
    pub(super) fn dragon_status(&self) -> serde_json::Value {
        serde_json::json!({
            "dragon": self.dragon.as_ref().map(|d| serde_json::json!({
                "id": d.id,
                "position": [d.position.x, d.position.y, d.position.z],
                "health": d.health,
                "phase": d.phase.id(),
                "death_time": d.death_time,
                // The player it strafes: "host", or the guest's entity id.
                "strafing": match &d.phase {
                    Phase::Strafe { player: Some(FightWho::Host), .. } => serde_json::json!("host"),
                    Phase::Strafe { player: Some(FightWho::Guest(conn)), .. } => serde_json::json!(
                        self.lan.as_ref().and_then(|h| h.hub.guest(*conn)).map(|g| g.entity_id)
                    ),
                    _ => serde_json::Value::Null,
                },
            })),
            "players": self.fight.players,
            "crystals": self.crystals.len(),
            // The tracked id (0 until tracked) and position of each crystal.
            "crystal_list": self.crystals.iter().map(|c| serde_json::json!({
                "id": c.id,
                "position": [c.position.x, c.position.y, c.position.z],
            })).collect::<Vec<_>>(),
            "alive_crystals": self.fight.alive_crystals,
            "killed": self.fight.killed,
            "exit_portal": self.fight.exit_portal,
            "respawn": self.fight.respawn.map(|(s, t)| format!("{} {t}", s.name())),
        })
    }
}
/// Respawning the dragon with end crystals on the exit portal
/// (`EndCrystalItem.useOn`, `EnderDragonFight.tryRespawn`, `DragonRespawnStage`).
impl Game<'_> {
    /// `EndCrystalItem.useOn`'s checks, which are the same on a client level:
    /// obsidian or bedrock clicked, air above it, and no entity in the 1x2x1 room.
    /// SUCCESS when they hold, FAIL otherwise.
    pub(super) fn end_crystal_fits(&self, hit: &super::Hit) -> bool {
        let name = &self
            .res
            .facts()
            .get(self.world.block(hit.pos[0], hit.pos[1], hit.pos[2]))
            .name;
        if !matches!(&**name, "minecraft:obsidian" | "minecraft:bedrock") {
            return false;
        }
        let above = [hit.pos[0], hit.pos[1] + 1, hit.pos[2]];
        if !self
            .res
            .facts()
            .is_air(self.world.block(above[0], above[1], above[2]))
        {
            return false;
        }
        let (x, y, z) = (
            f64::from(above[0]),
            f64::from(above[1]),
            f64::from(above[2]),
        );
        let room = Aabb::new(Vec3::new(x, y, z), Vec3::new(x + 1.0, y + 2.0, z + 1.0));
        !self.entity_in(room)
    }
    /// `EndCrystalItem.useOn`: on obsidian or bedrock with a free cell above
    /// holding no entity (its FAIL is a `false`).
    pub(super) fn place_end_crystal(
        &mut self,
        hit: &super::Hit,
        stack: &horizon_client::items::ItemStack,
    ) -> bool {
        if &*stack.item != "minecraft:end_crystal" || !self.end_crystal_fits(hit) {
            return false;
        }
        let above = [hit.pos[0], hit.pos[1] + 1, hit.pos[2]];
        let (x, y, z) = (
            f64::from(above[0]),
            f64::from(above[1]),
            f64::from(above[2]),
        );
        let at = Vec3::new(x + 0.5, y, z + 0.5);
        let time = Crystal::initial_time(at, self.clock.still());
        // EndCrystal's constructor takes an id from the entity counter, so
        // the crystal is an entity a command can name (`@e[type=end_crystal]`).
        self.next_entity += 1;
        let crystal_id = self.next_entity;
        self.crystals.push(Crystal {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: crystal_id,
            position: at,
            show_bottom: false,
            time,
            beam: None,
            invulnerable: false,
            fire_ticks: 0,
            fall: (false, 0.0),
            motion: Vec3::ZERO,
            rotation: [0.0, 0.0],
        });
        if self.lan.as_ref().is_some_and(|h| h.hub.recorder_active()) {
            let cpos = at.components();
            let placer_conn = self.lan_acting;
            let (host_uuid, host_entity) = self.recorded_host();
            if let Some(host) = self.lan.as_mut() {
                let (placer_uuid, placer_entity, placer_part) = placer_conn
                    .and_then(|conn| host.hub.guest(conn))
                    .map(|g| {
                        (
                            Some(g.uuid),
                            Some(g.entity_id),
                            Some(horizon_client::lan::prediction::window::Participant {
                                uuid: g.uuid,
                                name: g.name.clone(),
                                entity_id: g.entity_id,
                            }),
                        )
                    })
                    .unwrap_or((None, None, None));
                let (placer_uuid, placer_entity) = if placer_conn.is_none() {
                    (host_uuid, host_entity)
                } else {
                    (placer_uuid, placer_entity)
                };
                let dim = host.hub.config.dimension.clone();
                let targets: Vec<u32> = host
                    .hub
                    .guests
                    .iter()
                    .filter(|g| {
                        Some(g.conn) == placer_conn
                            || (g.placed && !g.spectator() && g.dimension == dim && {
                                let dx = g.position[0] - cpos[0];
                                let dy = g.position[1] - cpos[1];
                                let dz = g.position[2] - cpos[2];
                                dx * dx + dy * dy + dz * dz <= 24.0 * 24.0
                            })
                    })
                    .map(|g| g.conn)
                    .collect();
                for conn in targets {
                    let other = if Some(conn) == placer_conn {
                        None
                    } else {
                        placer_part.clone()
                    };
                    host.hub.record_combat_event(
                        conn,
                        horizon_client::lan::prediction::window::CombatEventKind::CrystalPlace {
                            crystal_id,
                            pos: cpos,
                            support: hit.pos,
                            placer_uuid,
                            placer_entity,
                        },
                        Some(hit.pos),
                        other,
                    );
                }
            }
        }
        // EndCrystalItem.useOn: ENTITY_PLACE at the block above, by the player.
        self.post_block_game_event("minecraft:entity_place", above, self.sculk_actor(), None);
        self.world.mark_dirty((above[0] >> 4, above[2] >> 4));
        if self.dimension_type().has_ender_dragon_fight {
            self.try_respawn();
        }
        if !self.creative {
            self.consume_held();
        }
        // ItemStack.useOn counts the use.
        self.award_stat("used", &stack.item, 1);
        self.swing_arm();
        true
    }
    /// `EndCrystal.kill` (`/kill`): the crystal is removed, without a blast
    /// (`Entity.kill` does not hurt it).
    pub(super) fn kill_crystal(&mut self, id: u32) {
        if let Some(i) = self.crystals.iter().position(|c| c.id == id) {
            let c = self.crystals[i].clone();
            let has_fight = self.dimension_type().has_ender_dragon_fight;
            let respawn = has_fight && self.fight.respawn.is_some() && self.is_respawn_crystal(&c);
            if has_fight {
                self.crystal_destroyed(&c, None, respawn);
            }
            self.crystals.retain(|crystal| crystal.id != id);
            self.entity_killed_event([c.position.x, c.position.y, c.position.z], false);
        }
    }
    /// Any entity touching `room` (`Level.getEntities(null, box)`): every kind,
    /// no spectators, none removed (`Entity.setRemoved` leaves the level at once).
    pub(super) fn entity_in(&self, room: Aabb) -> bool {
        use super::entity::{Entity as _, with_entity};
        let touches = |b: Aabb| b.intersects(room);
        let extents = |(lo, hi): ([f64; 3], [f64; 3])| {
            Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )
        };
        self.fight_players().iter().any(|p| !p.spectator && touches(p.bounds))
            || self.crystals.iter().any(|c| touches(c.bounds()))
            // Level.getEntities also checks each dragon and each dragon part.
            || self.dragon.iter().any(|d| {
                touches(d.whole_box()) || (0..8).any(|i| touches(d.part_box(i)))
            })
            || self.paintings.iter().any(|p| touches(extents(p.bounds())))
            || self.item_frames.iter().any(|f| touches(extents(f.bounds())))
            || self.cushions.iter().any(|c| touches(extents(c.bounds())))
            || self.entity_handles().any(|h| {
                with_entity!(self, h, e => !e.is_removed()
                    // Another player on a connected client is one of the mobs.
                    && !e.is_spectator()
                    && !self.dragon.iter().any(|d| d.id == e.id())
                    && touches(e.bounds()))
            })
            || self.unlisted_entity_in(room)
    }
    /// [`Self::entity_in`] for the kinds outside the entity lists, and a connected client's
    /// own copies of the ones it keeps apart. The sizes are `EntityType`'s; a cloud's is
    /// `AreaEffectCloud.getDimensions`.
    fn unlisted_entity_in(&self, room: Aabb) -> bool {
        let meets = |at: [f64; 3], width: f32, height: f32| {
            let at = Vec3::new(at[0], at[1], at[2]);
            super::entity_sizes::make_bounding_box(at, width, height).intersects(room)
        };
        let knot = |fence: [i32; 3]| {
            let at = horizon_client::mobs::leash::knot_state(fence);
            meets(at.position.components(), 0.375, 0.5)
        };
        // Gone at once (`Entity.setRemoved`), before its list drops it.
        let here = |target: Target| !self.target_removed(&target);
        self.fishing_hooks_here()
            .any(|(h, _)| h.bounds().intersects(room) && here(Target::Hook(h.id())))
            || self
                .remote_hooks
                .iter()
                .any(|h| h.bounds().intersects(room))
            || self
                .resident_entities
                .knots
                .iter()
                .any(|k| knot(k.fence) && here(Target::Knot(k.id)))
            || self.remote_knots.values().any(|&fence| knot(fence))
            || self
                .fangs
                .list
                .iter()
                .any(|f| meets(f.pos, 0.5, 0.8) && here(Target::Fangs(f.id)))
            || self
                .breath_clouds
                .iter()
                .any(|c| meets(c.at, c.radius * 2.0, 0.5) && here(Target::Cloud(c.id)))
            || self
                .potions
                .clouds
                .iter()
                .any(|c| meets(c.at, c.radius * 2.0, 0.5))
            || self
                .ominous_spawners
                .iter()
                .any(|s| meets(s.position, 0.25, 0.25) && here(Target::Spawner(s.id)))
            || self
                .potions
                .thrown
                .iter()
                .any(|t| meets(t.position.components(), 0.25, 0.25))
            || self
                .end
                .eye_motions()
                .any(|(_, _, at)| meets(at.to_array(), 0.25, 0.25))
            || self.bolts.iter().any(|b| meets(b.at, 0.0, 0.0))
            || self.interactions.iter().any(|(&id, i)| {
                self.client_interaction_bounds(id as u32, i)
                    .intersects(room)
            })
            || self
                .text_displays
                .values()
                .any(|d| meets(d.position().to_array(), 0.0, 0.0))
            || self.others.iter().any(|o| {
                let there = match &o.interaction {
                    Some(i) => i.bounds(o.position).intersects(room),
                    None => {
                        let size = self.registered_entity_dimensions(&o.kind);
                        let [w, h] = size.unwrap_or_default();
                        meets(o.position.components(), w, h)
                    }
                };
                there && here(Target::Other(o.id))
            })
    }
    /// `EnderDragonFight.tryRespawn`: a crystal on each side of the portal.
    pub(super) fn try_respawn(&mut self) -> bool {
        self.load_fight();
        if !self.fight.killed || self.fight.respawn.is_some() {
            return false;
        }
        let origin = match self.fight.exit_portal {
            Some(o) => o,
            None => {
                let _ = self.activate_exit_portal();
                match self.fight.exit_portal {
                    Some(o) => o,
                    None => return false,
                }
            }
        };
        let mut found = Vec::new();
        for d in [[0, -1], [0, 1], [-1, 0], [1, 0]] {
            // new AABB(center.relative(direction, 3)): the block cube.
            let cell = [origin[0] + d[0] * 3, origin[1] + 1, origin[2] + d[1] * 3];
            let lo = Vec3::new(f64::from(cell[0]), f64::from(cell[1]), f64::from(cell[2]));
            let hits: Vec<u32> = self
                .crystals
                .iter()
                .filter(|c| {
                    let p = c.position;
                    p.x + 1.0 > lo.x
                        && p.x - 1.0 < lo.x + 1.0
                        && p.y + 2.0 > lo.y
                        && p.y < lo.y + 1.0
                        && p.z + 1.0 > lo.z
                        && p.z - 1.0 < lo.z + 1.0
                })
                .map(|c| c.id)
                .collect();
            if hits.is_empty() {
                return false;
            }
            found.extend(hits);
        }
        // respawnDragon: the podium goes back to end stone, then inactive.
        for y in origin[1] - 1..=origin[1] + 3 {
            for z in origin[2] - 3..=origin[2] + 3 {
                for x in origin[0] - 3..=origin[0] + 3 {
                    let name = self.block_name_at([x, y, z]);
                    if matches!(&*name, "minecraft:bedrock" | "minecraft:end_portal") {
                        let _ = self.set_state_named([x, y, z], "minecraft:end_stone", &[]);
                    }
                }
            }
        }
        let _ = self.place_podium(origin, false);
        self.fight.respawn = Some((Respawn::Start, 0));
        // `EntityReference.of(crystal)`: each crystal by its UUID.
        self.fight.respawn_crystals = found
            .into_iter()
            .map(|id| RespawnCrystal::Uuid(self.uuid_for(id)))
            .collect();
        self.fight.dirty = true;
        self.fire_dragon_respawn_stage_hook(mod_api::DragonRespawnStage::Start);
        true
    }
    fn block_name_at(&self, p: [i32; 3]) -> std::sync::Arc<str> {
        self.res
            .facts()
            .get(self.world.block(p[0], p[1], p[2]))
            .name
            .clone()
    }
    /// `respawnCrystals.contains(EntityReference.of(crystal))`.
    fn is_respawn_crystal(&self, c: &Crystal) -> bool {
        let uuid = self.persist.uuids.get(&c.id).copied();
        self.fight.respawn_crystals.iter().any(|r| r.is(c, uuid))
    }
    fn respawn_beams(&mut self, target: Option<[i32; 3]>) {
        let ids: Vec<u32> = self
            .crystals
            .iter()
            .filter(|c| self.is_respawn_crystal(c))
            .map(|c| c.id)
            .collect();
        for c in &mut self.crystals {
            if ids.contains(&c.id) {
                c.beam = target;
            }
        }
    }
    /// `LevelEvent 3001`: the dragon's growl over the island.
    fn respawn_growl(&mut self) {
        let pitch = 0.8 + self.world.random.next_float() * 0.3;
        self.audio.play(
            "minecraft:entity.ender_dragon.growl",
            Some([0.5, 128.5, 0.5]),
            64.0,
            pitch,
        );
    }
    fn set_respawn(&mut self, stage: Option<Respawn>) {
        self.fight.respawn = stage.map(|s| (s, 0));
        self.fight.dirty = true;
        if let Some(stage) = stage {
            self.fire_dragon_respawn_stage_hook(stage.to_mod_api());
        }
    }
    /// `EnderDragonFight.tick` with a respawn in progress.
    fn tick_respawn(&mut self) {
        let Some((stage, time)) = self.fight.respawn else {
            return;
        };
        // The references that still find their crystal.
        let alive = self.crystals.iter().any(|c| self.is_respawn_crystal(c));
        if !alive {
            self.abort_respawn();
            return;
        }
        if let Some(r) = self.fight.respawn.as_mut() {
            r.1 += 1;
        }
        const CENTER: [i32; 3] = [0, 128, 0];
        match stage {
            Respawn::Start => {
                self.respawn_beams(Some(CENTER));
                self.set_respawn(Some(Respawn::Preparing));
            }
            Respawn::Preparing => {
                if time < 100 {
                    if matches!(time, 0 | 50..=52) || time >= 95 {
                        self.respawn_growl();
                    }
                } else {
                    self.set_respawn(Some(Respawn::Pillars));
                }
            }
            Respawn::Pillars => {
                let (start, end) = (time % 40 == 0, time % 40 == 39);
                if !(start || end) {
                    return;
                }
                let spikes = horizon_world::worldgen::end_spike::spikes_for_seed(self.level.seed);
                let index = (time / 40) as usize;
                if let Some(spike) = spikes.get(index) {
                    if start {
                        self.respawn_beams(Some([
                            spike.center_x,
                            spike.height + 1,
                            spike.center_z,
                        ]));
                    } else {
                        self.rebuild_spike(spike);
                    }
                } else if start {
                    self.set_respawn(Some(Respawn::Summoning));
                }
            }
            Respawn::Summoning => {
                if time >= 100 {
                    self.finish_respawn();
                } else if time >= 80 || (1..5).contains(&time) {
                    self.respawn_growl();
                } else if time == 0 {
                    self.respawn_beams(Some(CENTER));
                }
            }
        }
    }
    /// SUMMONING_PILLARS at the end of a beam: the spike is cleared, blown up
    /// and grown again with a guarded crystal.
    fn rebuild_spike(&mut self, spike: &horizon_world::worldgen::end_spike::EndSpike) {
        let (cx, cz, h) = (spike.center_x, spike.center_z, spike.height);
        let air = self.pack.assets.registry.default_state("minecraft:air");
        let Some(air) = air else {
            return;
        };
        for y in h - 10..=h + 10 {
            for z in cz - 10..=cz + 10 {
                for x in cx - 10..=cx + 10 {
                    if !self.res.facts().is_air(self.world.block(x, y, z)) {
                        let _ = self.level_set([x, y, z], air);
                    }
                }
            }
        }
        // DragonRespawnStage.SUMMONING_PILLARS: ExplosionInteraction.BLOCK.
        let interaction =
            self.destroy_type(horizon_client::gamerules::vanilla::BLOCK_EXPLOSION_DROP_DECAY);
        let _ = self.server_explode(
            [f64::from(cx) + 0.5, f64::from(h), f64::from(cz) + 0.5],
            5.0,
            interaction,
            false,
        );
        // EndSpikeFeature.placeSpike with crystal_invulnerable and the beam.
        let r = spike.radius;
        for z in cz - r..=cz + r {
            for y in 0..=h + 10 {
                for x in cx - r..=cx + r {
                    let (dx, dz) = (f64::from(x - cx), f64::from(z - cz));
                    if dx * dx + dz * dz <= f64::from(r * r + 1) && y < h {
                        if &*self.block_name_at([x, y, z]) != "minecraft:obsidian" {
                            let _ = self.set_state_named([x, y, z], "minecraft:obsidian", &[]);
                        }
                    } else if y > 65 && !self.res.facts().is_air(self.world.block(x, y, z)) {
                        let _ = self.level_set([x, y, z], air);
                    }
                }
            }
        }
        if spike.guarded {
            for dx in -2i32..=2 {
                for dz in -2i32..=2 {
                    for dy in 0..=3 {
                        let top = dy == 3;
                        if !(dx.abs() == 2 || dz.abs() == 2 || top) {
                            continue;
                        }
                        let x_edge = dx.abs() == 2 || top;
                        let z_edge = dz.abs() == 2 || top;
                        self.set_bars(
                            [cx + dx, h + dy, cz + dz],
                            [
                                x_edge && dz != -2,
                                x_edge && dz != 2,
                                z_edge && dx != -2,
                                z_edge && dx != 2,
                            ],
                        );
                    }
                }
            }
        }
        let at = Vec3::new(f64::from(cx) + 0.5, f64::from(h + 1), f64::from(cz) + 0.5);
        self.crystals
            .retain(|c| c.position.distance_squared(at) > 0.01);
        let time = Crystal::initial_time(at, self.clock.still());
        self.crystals.push(Crystal {
            beam: Some([0, 128, 0]),
            invulnerable: true,
            ..Crystal::new(0, at, true, time)
        });
        let _ = self.set_state_named([cx, h, cz], "minecraft:bedrock", &[]);
        let _ = self.set_state_named([cx, h + 1, cz], "minecraft:fire", &[]);
        self.world.mark_dirty((cx >> 4, cz >> 4));
    }
    /// Iron bars connected north, south, west and east.
    fn set_bars(&mut self, pos: [i32; 3], sides: [bool; 4]) {
        let registry = &self.pack.assets.registry;
        let Some(mut state) = registry
            .default_state("minecraft:iron_bars")
            .and_then(|d| registry.state(d).cloned())
        else {
            return;
        };
        for (name, on) in ["north", "south", "west", "east"].into_iter().zip(sides) {
            state
                .properties
                .insert(name.into(), if on { "true" } else { "false" }.into());
        }
        if let Ok(id) = registry.resolve(&state) {
            let _ = self.level_set(pos, id);
        }
    }
    /// `resetSpikeCrystals`: spike crystals lose their beams and protection.
    pub(super) fn reset_spike_crystals(&mut self) {
        let spikes = horizon_world::worldgen::end_spike::spikes_for_seed(self.level.seed);
        for c in &mut self.crystals {
            let on_spike = spikes.iter().any(|s| {
                (c.position.x - f64::from(s.center_x) - 0.5).abs() <= f64::from(s.radius)
                    && (c.position.z - f64::from(s.center_z) - 0.5).abs() <= f64::from(s.radius)
                    && c.position.y >= f64::from(s.height)
            });
            if on_spike {
                c.invulnerable = false;
                c.beam = None;
            }
        }
    }
    /// `EnderDragonFight.createNewDragon`: over the podium, holding pattern, a random yaw.
    /// It becomes the fight's dragon (`dragonUUID = dragon.getUUID()`).
    fn create_new_dragon(&mut self) -> u32 {
        let yaw = self.world.random.next_float() * 360.0;
        let seed = random_source::unique_seed();
        let mut dragon = Dragon::new(Vec3::new(0.0, 128.0, 0.0), yaw, seed);
        dragon.join = horizon_client::join_seq::JoinSeq::next();
        dragon.id = self.next_entity + 1;
        dragon.phase = Phase::Holding {
            path: None,
            target: None,
            clockwise: false,
        };
        self.next_entity += 9;
        let id = dragon.id;
        self.dragon.push(dragon);
        self.fight.dragon_uuid = Some(self.uuid_for(id));
        self.fight.dirty = true;
        id
    }
    /// `EnderDragonFight.findOrCreateDragon`: the End's first living dragon
    /// becomes the fight's, or a new one is made.
    fn find_or_create_dragon(&mut self) {
        match self.dragon.iter().find(|d| d.alive()).map(|d| d.id) {
            Some(id) => {
                self.fight.dragon_uuid = Some(self.uuid_for(id));
                self.fight.dirty = true;
            }
            None => {
                if self.fight.dragon_uuid.is_some() {
                    log::warn!(
                        "End fight: replacing missing dragon after {} unseen ticks",
                        self.fight.dragon_unseen
                    );
                }
                self.create_new_dragon();
            }
        }
    }
    /// `EnderDragonFight.scanState`, for a world from before the fight was
    /// saved: an active exit portal means the dragon was killed before. A
    /// living dragon there (the first one) is the fight's, unless there is no active portal:
    /// then it is removed for a new one.
    fn scan_state(&mut self) {
        let active = self.end_portal_active();
        self.fight.previously_killed = active;
        match self.dragon.iter().find(|d| d.alive()).map(|d| d.id) {
            Some(id) => {
                self.fight.dragon_uuid = Some(self.uuid_for(id));
                self.fight.killed = false;
                if !active {
                    self.remove_resident_dragon(id);
                    self.fight.dragon_uuid = None;
                }
            }
            None => self.fight.killed = true,
        }
        if !self.fight.previously_killed && self.fight.killed {
            self.fight.killed = false;
        }
    }
    /// The dragon acted on is the End fight's own (`EnderDragon.dragonFight`,
    /// set only for the dragon whose UUID is the fight's `dragonUUID`).
    pub(super) fn is_fight_dragon(&self) -> bool {
        self.dragon
            .as_ref()
            .is_some_and(|d| self.fight_dragon_id() == Some(d.id))
    }
    /// The END stage: the portal crystals blow up (no block damage) and a
    /// new dragon takes over.
    fn finish_respawn(&mut self) {
        // Portal crystals are not on spikes; clear their revival beams before
        // the spike reset and before they are removed (vanilla resetEndCrystals).
        self.respawn_beams(None);
        self.reset_spike_crystals();
        self.fight.respawn = None;
        let list = std::mem::take(&mut self.fight.respawn_crystals);
        for r in list {
            if let Some(i) = self
                .crystals
                .iter()
                .position(|c| r.is(c, self.persist.uuids.get(&c.id).copied()))
            {
                let c = self.crystals.remove(i);
                self.world.mark_dirty((
                    c.position.x.floor() as i32 >> 4,
                    c.position.z.floor() as i32 >> 4,
                ));
                let _ = self.server_explode_from(
                    [c.position.x, c.position.y, c.position.z],
                    6.0,
                    super::explosion::BlockInteraction::Keep,
                    false,
                    super::explosion::ExplosionSource::default()
                        .with_silence(self.entity_silent(c.id))
                        .with_entity(c.id, "minecraft:end_crystal"),
                );
            }
        }
        self.fight.killed = false;
        // setRespawnStage(END): the new dragon is summoned for every player
        // of the fight (the boss bar's players: alive within 192 blocks).
        let id = self.create_new_dragon();
        let view = self
            .dragon
            .get(id)
            .map(|d| horizon_client::advancements::EntityView {
                kind: "minecraft:ender_dragon".to_owned(),
                position: [d.position.x, d.position.y, d.position.z],
                ..Default::default()
            });
        if let Some(view) = view {
            self.for_each_player(|g| {
                let near = g.player.as_ref().is_some_and(|p| {
                    !p.health.dead_or_dying()
                        && p.position.x.powi(2)
                            + (p.position.y - 128.0).powi(2)
                            + p.position.z.powi(2)
                            <= 192.0 * 192.0
                });
                if near {
                    g.trigger_entity("minecraft:summoned_entity", "entity", &view);
                }
            });
        }
        self.fight.dirty = true;
        self.count_crystals();
        self.fire_dragon_respawn_stage_hook(mod_api::DragonRespawnStage::End);
    }
    /// `EnderDragonFight.abortRespawnSequence`. Only spike crystals are reset
    /// (`resetSpikeCrystals`): the portal crystals still alive keep the beam
    /// the last stage gave them, as vanilla clears it only on success.
    fn abort_respawn(&mut self) {
        self.fight.respawn = None;
        self.fight.respawn_crystals.clear();
        self.reset_spike_crystals();
        let _ = self.activate_exit_portal();
        self.fight.dirty = true;
    }
    /// Run the healing-beam search without waiting for a random tick.
    #[cfg(test)]
    pub(super) fn choose_test_healing_crystal(&mut self) {
        let at = self.dragon.as_ref().unwrap().position;
        self.dragon.as_mut().unwrap().nearest_crystal = self.nearest_crystal_to(at);
    }

    /// `EnderDragon.checkCrystals`' search: the nearest crystal whose box
    /// meets the dragon's box grown by 32.
    fn nearest_crystal_to(&self, p: Vec3) -> Option<horizon_client::join_seq::JoinSeq> {
        // The dragon's 16 by 8 box.
        let reach = Aabb::new(
            Vec3::new(p.x - 8.0, p.y, p.z - 8.0),
            Vec3::new(p.x + 8.0, p.y + 8.0, p.z + 8.0),
        )
        .inflate(Vec3::new(32.0, 32.0, 32.0));
        self.crystals
            .iter()
            .filter(|c| {
                // An end crystal's 2 by 2 box.
                reach.intersects(Aabb::new(
                    Vec3::new(c.position.x - 1.0, c.position.y, c.position.z - 1.0),
                    Vec3::new(c.position.x + 1.0, c.position.y + 2.0, c.position.z + 1.0),
                ))
            })
            .min_by(|a, b| {
                let da = (a.position.x - p.x).powi(2)
                    + (a.position.y - p.y).powi(2)
                    + (a.position.z - p.z).powi(2);
                let db = (b.position.x - p.x).powi(2)
                    + (b.position.y - p.y).powi(2)
                    + (b.position.z - p.z).powi(2);
                da.total_cmp(&db)
            })
            .map(|c| c.join)
    }
}

/// The dragon on a server's client (`ClientPacketListener.handleAddEntity`
/// and the client side of `EnderDragon.aiStep`): the server flies it and
/// sends its moves, health and phase; the client flaps its wings, keeps
/// its flight history and places its parts, so it can be drawn and hit.
impl Game<'_> {
    /// `Mob.playAmbientSound` when EntityType.spawn places a dragon.
    pub(super) fn dragon_spawn_ambient(&mut self, id: u32) -> bool {
        let Some(d) = self.dragon.get_mut(id) else {
            return false;
        };
        let at = [d.position.x, d.position.y, d.position.z];
        let pitch = (d.random.next_float() - d.random.next_float()) * 0.2 + 1.0;
        self.audio.play(
            "minecraft:entity.ender_dragon.ambient",
            Some(at),
            5.0,
            pitch,
        );
        true
    }

    /// `EntityType.create` for an egg dragon, or `SummonCommand.createEntity` without NBT.
    /// Unlike the End fight's dragon, this
    /// one is not the fight's (`EnderDragon.aiStep` adopts it only when its UUID is the fight's),
    /// so it can be spawned in any dimension, beside any other dragon.
    pub(super) fn spawn_dragon_spawned(&mut self, at: [f64; 3], site: SpawnSite) -> Option<u32> {
        let position = Vec3::new(at[0], at[1], at[2]);
        // SummonCommand loads absent Rotation as zero before finalization. Only
        // EntityType.create's egg placement draws a random snapTo yaw.
        // Diverges from upstream: shared mod finalization also admits command dragons.
        let yaw = match site {
            SpawnSite::Finalizing(horizon_client::mobs::spawn_rules::Reason::Command) => 0.0,
            _ => horizon_client::camera::wrap_degrees(self.world.random.next_float() * 360.0),
        };
        let finalized = match site {
            SpawnSite::Finalizing(reason) => {
                self.finalize_spawn_at("minecraft:ender_dragon", at, reason, None)
                    .0
            }
            SpawnSite::Plain | SpawnSite::Raw => Finalized::Done,
        };
        let left_handed = match finalized {
            Finalized::Cancelled => return None,
            Finalized::Skipped => false,
            Finalized::Done => Dragon::finalize_spawn_left_handed(&mut self.world.random),
        };
        // The dragon's own random (`Entity.random`), not the level's.
        let seed = random_source::unique_seed();
        let mut dragon = Dragon::new(position, yaw, seed);
        dragon.left_handed = left_handed;
        dragon.join = horizon_client::join_seq::JoinSeq::next();
        dragon.id = self.next_entity + 1;
        self.next_entity += 9;
        let id = dragon.id;
        self.dragon.push(dragon);
        self.with_dragon(id, |game| game.place_dragon_parts());
        self.native_joins_flush(false, id).then_some(id)
    }

    /// `handleAddEntity` for `minecraft:ender_dragon`. Its constructor
    /// sets the full health and the hovering phase until the server's
    /// synched data says otherwise.
    pub(super) fn spawn_remote_dragon(&mut self, id: i32, position: [f64; 3], yaw: f32) {
        let at = Vec3::new(position[0], position[1], position[2]);
        let mut d = Dragon::new(at, yaw, i64::from(id));
        d.id = id as u32;
        d.phase = Phase::from_id(10);
        d.join = horizon_client::join_seq::JoinSeq::next();
        // `ClientLevel.addEntity` first removes an entity that has the id.
        self.remove_resident_dragon(d.id);
        self.dragon.push(d);
        self.with_dragon(id as u32, |game| {
            game.place_dragon_parts();
            if let Some(d) = game.dragon.as_mut() {
                for part in &mut d.parts {
                    part.1 = part.0;
                }
            }
        });
    }
    /// The remote dragon, if `id` is it or one of its parts.
    fn remote_dragon_mut(&mut self, id: i32) -> Option<&mut Dragon> {
        let uid = u32::try_from(id).ok()?;
        let owner = self
            .dragon
            .get(uid)
            .map(|dragon| dragon.id)
            .or_else(|| self.dragon.part_source(uid).map(|(dragon, _)| dragon.id))?;
        self.dragon.get_mut(owner)
    }
    /// `ClientPacketListener.handleSetEntityData`: Entity.DATA_SILENT,
    /// LivingEntity.DATA_HEALTH_ID and EnderDragon.DATA_PHASE
    /// (`onSyncedDataUpdated` sets the phase).
    pub(super) fn remote_dragon_data(&mut self, id: i32, values: &[(u8, i32, Value)]) {
        if let Some(d) = self.remote_dragon_mut(id) {
            d.apply_remote_data(values);
        }
    }
    /// `handleSetEntityMotion`: the velocity its wings flap by.
    pub(super) fn remote_dragon_motion(&mut self, id: i32, velocity: [f64; 3]) {
        if let Some(d) = self.remote_dragon_mut(id) {
            d.velocity = Vec3::new(velocity[0], velocity[1], velocity[2]);
        }
    }
    /// `handleHurtAnimation` and `handleDamageEvent`: the red flash.
    pub(super) fn remote_dragon_hurt(&mut self, id: i32) {
        if let Some(d) = self.remote_dragon_mut(id) {
            // `LivingEntity.handleDamageEvent`: the red flash. Its sound is the
            // server's (`playHurtSound`); a client plays one only for its own player.
            d.hurt_time = 10;
        }
    }
    /// `handleRemoveEntities`.
    pub(super) fn remove_remote_dragon(&mut self, id: i32) {
        if let Ok(id) = u32::try_from(id) {
            self.remove_resident_dragon(id);
        }
    }
    /// One client tick of the dragon. `lerp`: the step toward its last
    /// sent position and yaw (LivingEntity's interpolation), and the
    /// steps left including this one.
    pub(super) fn tick_remote_dragon(&mut self, lerp: Option<([f64; 3], Option<f32>, u32)>) {
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        d.previous = d.position;
        d.previous_yaw = d.yaw;
        d.previous_body_yaw = d.body_yaw;
        d.previous_head_yaw = d.head_yaw;
        d.old_flap = d.flap;
        d.ticks += 1;
        d.hurt_time = (d.hurt_time - 1).max(0);
        for part in &mut d.parts {
            part.1 = part.0;
        }
        if let Some((target, yaw, steps)) = lerp {
            let n = f64::from(steps.max(1));
            d.position = Vec3::new(
                d.position.x + (target[0] - d.position.x) / n,
                d.position.y + (target[1] - d.position.y) / n,
                d.position.z + (target[2] - d.position.z) / n,
            );
            if let Some(yaw) = yaw {
                d.yaw += wrap(yaw - d.yaw) / steps.max(1) as f32;
            }
        }
        if !d.alive() {
            // EnderDragon.tickDeath on a client: it rises, and bursts
            // from tick 180 to 200; the server removes it.
            d.death_time += 1;
            let (t, p) = (d.death_time, d.position);
            // `EnderDragon.aiStep` still growls when the phase is not sitting.
            let sitting = d.phase.sitting();
            if (180..=200).contains(&t) {
                let r = &mut d.random;
                let o = [
                    f64::from((r.next_float() - 0.5) * 8.0),
                    f64::from((r.next_float() - 0.5) * 4.0),
                    f64::from((r.next_float() - 0.5) * 8.0),
                ];
                self.particles.add(
                    &ParticleOptions::simple(ParticleType::ExplosionEmitter),
                    [p.x + o[0], p.y + 2.0 + o[1], p.z + o[2]],
                    [0.0; 3],
                );
            }
            if let Some(d) = self.dragon.as_mut() {
                // deathMove is new Vec3(0.0, 0.1F, 0.0): the float widened.
                let rise = f64::from(0.1_f32);
                d.position.y += rise;
                for part in &mut d.parts {
                    part.0.y += rise;
                }
            }
            // `EnderDragon.aiStep` after `tickDeath`: the client growl is
            // before the `isDeadOrDying` branch, then a dead dragon adds
            // `ParticleTypes.EXPLOSION` every tick. Both use the risen spot.
            // `!isSilent() && !isSitting() && --growlTime < 0`: a silent
            // dragon doesn't count down.
            let mut growl = None;
            if let Some(d) = self.dragon.as_mut()
                && !d.silent
                && !sitting
            {
                d.growl -= 1;
                if d.growl < 0 {
                    // `this.random`: pitch, then `nextInt(200)`, before the puff.
                    let pitch = 0.8 + d.random.next_float() * 0.3;
                    d.growl = 200 + d.random.next_int_bound(200).unwrap_or(0);
                    growl = Some(([d.position.x, d.position.y, d.position.z], pitch));
                }
            }
            if let Some((at, pitch)) = growl {
                self.audio
                    .play("minecraft:entity.ender_dragon.growl", Some(at), 2.5, pitch);
            }
            let Some(d) = self.dragon.as_mut() else {
                return;
            };
            let p = d.position;
            let r = &mut d.random;
            let o = [
                f64::from((r.next_float() - 0.5) * 8.0),
                f64::from((r.next_float() - 0.5) * 4.0),
                f64::from((r.next_float() - 0.5) * 8.0),
            ];
            self.particles.add(
                &ParticleOptions::simple(ParticleType::Explosion),
                [p.x + o[0], p.y + 2.0 + o[1], p.z + o[2]],
                [0.0; 3],
            );
            return;
        }
        // processFlappingMovement and onFlap: its wing beats, and their sound
        // (`!isSilent()`, before the pitch's draw).
        // Mth.cos(flapTime * 6.2831855F); flapSpeed's `(float) Math.pow(2.0, movement.y)`.
        let flap_was = trig::cos(f64::from(d.old_flap * std::f32::consts::TAU));
        let v = d.velocity;
        let mut flap_speed = 0.2 / (((v.x * v.x + v.z * v.z).sqrt() as f32) * 10.0 + 1.0);
        flap_speed *= 2f64.powf(v.y) as f32;
        d.flap += if d.phase.sitting() { 0.1 } else { flap_speed };
        let flap_now = trig::cos(f64::from(d.flap * std::f32::consts::TAU));
        let at = [d.position.x, d.position.y, d.position.z];
        if !d.silent && flap_was <= -0.3 && flap_now >= -0.3 {
            let pitch = 0.8 + self.world.random.next_float() * 0.3;
            self.audio
                .play("minecraft:entity.ender_dragon.flap", Some(at), 5.0, pitch);
        }
        let d = self.dragon.as_mut().expect("dragon");
        // aiStep: `!isSilent() && !isSitting() && --growlTime < 0`.
        if !d.silent && !d.phase.sitting() {
            d.growl -= 1;
            if d.growl < 0 {
                d.growl = 200 + d.random.next_int_bound(200).unwrap_or(0);
                let pitch = 0.8 + self.world.random.next_float() * 0.3;
                self.audio
                    .play("minecraft:entity.ender_dragon.growl", Some(at), 2.5, pitch);
            }
        }
        // checkCrystals' search runs on a client too (the healing beam).
        let d = self.dragon.as_mut().expect("dragon");
        if d.random.next_int_bound(10).unwrap_or(1) == 0 {
            let p = d.position;
            let nearest = self.nearest_crystal_to(p);
            self.dragon.as_mut().expect("dragon").nearest_crystal = nearest;
        }
        let d = self.dragon.as_mut().expect("dragon");
        d.yaw = wrap(d.yaw);
        // EnderDragon.aiStep on a client with isNoAi, as on the server.
        if d.no_ai {
            d.flap = 0.5;
            return;
        }
        d.record();
        self.remote_dragon_phase_tick();
        self.place_dragon_parts();
    }
    /// `DragonLandingPhase.doClientTick`, `DragonSittingFlamingPhase.doClientTick`,
    /// `DragonDeathPhase.doClientTick` and `DragonSittingAttackingPhase.doClientTick`,
    /// which `EnderDragon.aiStep` runs on a client. The first two breathe
    /// dragon breath from the head (their `look.yRot(...)` results are thrown
    /// away in vanilla, so every puff leaves along the same line), the third
    /// puffs an explosion every 10 ticks and the last growls on every tick.
    fn remote_dragon_phase_tick(&mut self) {
        let look = self.dragon_look_normalised();
        let Some(d) = self.dragon.as_mut() else {
            return;
        };
        let head = d.parts[0].0;
        let head_y = head.y + PART_SIZES[0].1 * 0.5;
        let motion = d.velocity;
        let at = [d.position.x, d.position.y, d.position.z];
        // `flameTicks`: the client copy's own counter, advanced before it is read.
        if let Phase::Flaming { ticks } = &mut d.phase {
            *ticks += 1;
        }
        let puffs = breath_puffs(
            &d.phase,
            look,
            [head.x, head_y, head.z],
            [motion.x, motion.y, motion.z],
            &mut d.random,
        );
        let mut emitter = None;
        let mut growl = None;
        match &mut d.phase {
            Phase::Dying { time, .. } => {
                // `DragonDeathPhase.doClientTick`: `time++ % 10` (old time
                // tested), so a puff on the first dying tick and every ten.
                if *time % 10 == 0 {
                    let o = dying_puff_offset(&mut d.random);
                    emitter = Some([at[0] + o[0], at[1] + 2.0 + o[1], at[2] + o[2]]);
                }
                *time += 1;
            }
            Phase::Attacking { .. } => {
                growl = Some(0.8 + d.random.next_float() * 0.3);
            }
            _ => {}
        }
        let breath = ParticleOptions::simple(ParticleType::DragonBreath);
        for (p, v) in puffs {
            self.particles.add(&breath, p, v);
        }
        if let Some(p) = emitter {
            self.particles.add(
                &ParticleOptions::simple(ParticleType::ExplosionEmitter),
                p,
                [0.0; 3],
            );
        }
        if let Some(pitch) = growl {
            self.audio
                .play("minecraft:entity.ender_dragon.growl", Some(at), 2.5, pitch);
        }
    }
    /// The dragon's parts as a server's client attacks them: the server's
    /// ids for `EnderDragonPart`s follow the dragon's.
    pub(super) fn remote_dragon_part_hit(
        &self,
        eye: [f64; 3],
        dir: [f64; 3],
        reach: f64,
    ) -> Option<(i32, f64, [f64; 3])> {
        self.dragon
            .iter()
            .filter(|d| d.alive() && d.id != 0)
            .filter_map(|d| {
                d.parts
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !self.crosshair_skips(d.id + 1 + *i as u32))
                    .filter_map(|(i, part)| {
                        let b = d.part_box(i);
                        super::ray_box(eye, dir, reach, b).map(|t| {
                            (
                                (d.id + 1 + i as u32) as i32,
                                t,
                                [part.0.x, part.0.y, part.0.z],
                            )
                        })
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }
}

#[path = "dragon/crystal.rs"]
mod crystal;
#[path = "dragon/death_render.rs"]
mod death_render;

#[cfg(test)]
mod body_rotation_tests {
    use super::Dragon;
    use horizon_core::geometry::Vec3;

    #[test]
    fn stationary_no_ai_dragon_runs_body_rotation_control() {
        let mut dragon = Dragon::new(Vec3::new(0.0, 128.0, 0.0), 120.0, 1);
        dragon.no_ai = true;
        // A fight-spawned dragon starts with zero body and head yaw.
        assert_eq!(dragon.body_yaw, 0.0);
        assert_eq!(dragon.head_yaw, 0.0);
        // Jump head yaw past 75°: body_yaw clamps within 75° of head_yaw.
        dragon.head_yaw = 100.0;
        dragon.tick_body_rotation();
        assert_eq!(dragon.body_yaw, 25.0);
        // After 10 stable ticks, body_yaw eases all the way to head_yaw.
        for _ in 0..20 {
            dragon.tick_body_rotation();
        }
        assert_eq!(dragon.body_yaw, 100.0);
    }
}
use death_render::{dissolve_color, dissolve_mask};

/// `DragonChargePlayerPhase.doServerTick` once a target is set: true when the
/// charge ends (back to `HOLDING_PATTERN`). Once counting, the post-increment
/// tests the old value against 10; when that fails the distance test still
/// runs and steps the counter again, so near the point it climbs by 2 a tick:
/// the charge ends 6 ticks after reaching the point if the dragon stays within
/// 10 blocks, 10 if it leaves at once.
fn charge_tick(since: &mut i32, dist_sq: f64, collided: bool) -> bool {
    if *since > 0 {
        let old = *since;
        *since += 1;
        if old >= 10 {
            return true;
        }
    }
    if dist_sq < 100.0 || dist_sq > 22500.0 || collided {
        *since += 1;
    }
    false
}

#[cfg(test)]
#[path = "dragon/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "dragon/egg_tests.rs"]
mod egg_tests;
#[cfg(test)]
#[path = "dragon/fight_hooks_tests.rs"]
mod fight_hooks_tests;

#[cfg(test)]
#[path = "dragon/gateway_tests.rs"]
mod gateway_tests;
#[cfg(test)]
#[path = "dragon/residency_tests.rs"]
mod residency_tests;
#[cfg(test)]
#[path = "dragon/several_dragons_tests.rs"]
mod several_dragons_tests;
#[cfg(test)]
#[path = "dragon/spike_crystal_tests.rs"]
mod spike_crystal_tests;
#[cfg(test)]
#[path = "dragon/thorns_tests.rs"]
mod thorns_tests;
#[cfg(test)]
#[path = "dragon/walls_tests.rs"]
mod walls_tests;

#[cfg(test)]
mod dragon_fireball_spawn_tests {
    include!("dragon/fireball_spawn_tests.rs");
}
#[cfg(test)]
#[path = "dragon/death_hooks_tests.rs"]
mod death_hooks_tests;
#[cfg(test)]
#[path = "dragon/flap_event_tests.rs"]
mod flap_event_tests;
#[cfg(test)]
#[path = "dragon/left_handed_tests.rs"]
mod left_handed_tests;
#[cfg(test)]
#[path = "dragon/wing_push_tests.rs"]
mod wing_push_tests;
