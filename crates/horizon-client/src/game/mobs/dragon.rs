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
    pub(in crate::game) fn bounds(&self) -> Aabb {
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
/// `Entity.isSilent` from an entity's saved compound.
fn saved_silent(raw: Option<&Tag>) -> bool {
    raw.is_some_and(|tag| horizon_client::entity_nbt::flag(tag, "Silent"))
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
            map.insert("HurtTime".into(), Tag::Short(self.hurt_time as i16));
            map.insert("DragonPhase".into(), Tag::Int(self.phase.id()));
            map.insert("DragonDeathTime".into(), Tag::Int(self.death_time));
            // Mob.addAdditionalSaveData writes NoAI only when set, and the other two always.
            map.insert(
                "PersistenceRequired".into(),
                Tag::Byte(i8::from(self.persistent)),
            );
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
        let named = horizon_client::entity_nbt::with_attribute_ids(tag);
        d.live.load(named.get("attributes"), |_| true);
        // LivingEntity.readAdditionalSaveData reads Health through setHealth,
        // which clamps it to the live max health: the load in `persist` does
        // that clamp once the catalog is at hand.
        d.health = nbt_value::float(tag.get("Health")).map_or(d.health, |h| h as f32);
        if let Some(p) = nbt_value::number(tag.get("DragonPhase")) {
            d.phase = Phase::from_id(p as i32);
        }
        d.read_plain_fields(tag);
        Some(d)
    }
    /// The saved fields that `EnderDragon.readAdditionalSaveData` sets the same
    /// way for a load and a `/data` write. Vanilla's getFloatOr/getIntOr accept
    /// any numeric tag type.
    fn read_plain_fields(&mut self, tag: &Tag) {
        self.sitting_damage =
            nbt_value::float(tag.get("sitting_damage_received")).unwrap_or(0.0) as f32;
        self.death_time = nbt_value::number(tag.get("DragonDeathTime")).unwrap_or(0) as i32;
        self.hurt_time = tag
            .get("HurtTime")
            .and_then(horizon_client::nbt_path::short_value)
            .map_or(0, i32::from);
        self.persistent = horizon_client::entity_nbt::flag(tag, "PersistenceRequired");
        self.equipment = tag
            .get("equipment")
            .map(horizon_items::equipment::Equipment::read)
            .unwrap_or_default();
        self.no_ai = horizon_client::entity_nbt::flag(tag, "NoAI");
        self.left_handed = horizon_client::entity_nbt::flag(tag, "LeftHanded");
    }
}

impl Game<'_> {
    /// `EntityDataAccessor.setData` on a dragon: `Entity.load` and
    /// `EnderDragon.readAdditionalSaveData` on the resident entity. Its parts,
    /// flight history and the rest of its phase state are not saved data, so
    /// they stay. False when `tag` has no position.
    pub(super) fn reload_dragon(&mut self, id: u32, tag: &Tag) -> bool {
        let Some((position, velocity, _)) = horizon_client::entity_nbt::boat_from_nbt(tag) else {
            return false;
        };
        let catalog = self.motion.attributes.clone();
        let Some(d) = self.dragon.get_mut(id) else {
            return false;
        };
        (d.position, d.previous, d.velocity) = (position, position, velocity);
        d.yaw = horizon_client::entity_nbt::loaded_rotation_over(tag, [d.yaw, 0.0])[0];
        (d.previous_yaw, d.head_yaw, d.body_yaw) = (d.yaw, d.yaw, d.yaw);
        let mut incoming = horizon_client::living_attributes::LivingAttributes::default();
        incoming.load(tag.get("attributes"), |_| true);
        incoming.retain_supplier(&catalog, "minecraft:ender_dragon");
        match d
            .live
            .reloaded(&incoming, &catalog, "minecraft:ender_dragon", Vec::new)
        {
            Ok(Some(live)) => d.live = live,
            Ok(None) => d.live = incoming,
            Err(_) => return false,
        }
        let max = d.max_health(&catalog);
        d.health = nbt_value::float(tag.get("Health")).map_or(max, |h| (h as f32).clamp(0.0, max));
        d.read_plain_fields(tag);
        self.forget_loaded_record("minecraft:ender_dragon", id);
        // `EnderDragonPhaseManager.setPhase` keeps the phase it already holds, and leaves the
        // dying flight, which only a mod's hook may not (`change_dragon_phase`).
        if let Some(phase) = nbt_value::number(tag.get("DragonPhase")) {
            self.with_dragon(id, |game| {
                let phase = Phase::from_id(phase as i32);
                let Some(d) = game.dragon.as_mut() else {
                    return;
                };
                if matches!(d.phase, Phase::Dying { .. }) {
                    d.set_phase(phase);
                } else if d.phase.id() != phase.id() {
                    game.change_dragon_phase(phase);
                }
            });
            self.end_dragon_flame();
        }
        true
    }
}

include!("dragon/ai.rs");
include!("dragon/breath.rs");
include!("dragon/combat.rs");
include!("dragon/fight.rs");
include!("dragon/remote.rs");
include!("dragon/render.rs");
include!("dragon/respawn.rs");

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
