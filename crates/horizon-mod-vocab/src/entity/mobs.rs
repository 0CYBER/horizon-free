//! Moved here from the game so mods can name it.
#[allow(unused_imports)]
use crate::*;
/// `PathComputationType`: what a path is computed for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum PathComputationType {
    Land,
    Water,
    Air,
}
impl PathComputationType {
    /// Every kind, in vanilla's order.
    pub const ALL: [Self; 3] = [Self::Land, Self::Water, Self::Air];
}
/// `PathType`: what a pathfinding node is for a mob, each with a default
/// malus a mob may override (`Mob.setPathfindingMalus`). Vanilla's set; 26.4 calls
/// `Trapdoor` `DROP_DOWN`, `StickyHoney` `STICKY` and `Cocoa` `AVOID_IN_AIR`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum PathType {
    Blocked,
    Open,
    Walkable,
    WalkableDoor,
    Trapdoor,
    PowderSnow,
    OnTopOfPowderSnow,
    Fence,
    Lava,
    Water,
    WaterBorder,
    Rail,
    UnpassableRail,
    FireInNeighbor,
    Fire,
    DamagingInNeighbor,
    Damaging,
    DoorOpen,
    DoorWoodClosed,
    DoorIronClosed,
    Breach,
    Leaves,
    StickyHoney,
    Cocoa,
    DamageCautious,
    OnTopOfTrapdoor,
    BigMobsCloseToDanger,
}
impl PathType {
    /// How many kinds there are: the length of a per-kind table.
    pub const COUNT: usize = 27;
    /// Every kind, in declaration order: `ALL[kind as usize] == kind`.
    pub const ALL: [Self; Self::COUNT] = [
        Self::Blocked,
        Self::Open,
        Self::Walkable,
        Self::WalkableDoor,
        Self::Trapdoor,
        Self::PowderSnow,
        Self::OnTopOfPowderSnow,
        Self::Fence,
        Self::Lava,
        Self::Water,
        Self::WaterBorder,
        Self::Rail,
        Self::UnpassableRail,
        Self::FireInNeighbor,
        Self::Fire,
        Self::DamagingInNeighbor,
        Self::Damaging,
        Self::DoorOpen,
        Self::DoorWoodClosed,
        Self::DoorIronClosed,
        Self::Breach,
        Self::Leaves,
        Self::StickyHoney,
        Self::Cocoa,
        Self::DamageCautious,
        Self::OnTopOfTrapdoor,
        Self::BigMobsCloseToDanger,
    ];
    /// The vanilla `PathType` constant `name` names, as the block data writes
    /// it (`"WATER"`); an unknown name is `Blocked`.
    pub fn from_name(name: &str) -> Self {
        match name {
            "OPEN" => Self::Open,
            "WALKABLE" => Self::Walkable,
            "WALKABLE_DOOR" => Self::WalkableDoor,
            // 26.4 renamed four constants; block data exported from an older version keeps the old names.
            "DROP_DOWN" | "TRAPDOOR" => Self::Trapdoor,
            "POWDER_SNOW" => Self::PowderSnow,
            "ON_TOP_OF_POWDER_SNOW" => Self::OnTopOfPowderSnow,
            "FENCE" => Self::Fence,
            "LAVA" => Self::Lava,
            "WATER" => Self::Water,
            "WATER_BORDER" => Self::WaterBorder,
            "RAIL" => Self::Rail,
            "UNPASSABLE_RAIL" => Self::UnpassableRail,
            "FIRE_IN_NEIGHBOR" => Self::FireInNeighbor,
            "FIRE" => Self::Fire,
            "DAMAGING_IN_NEIGHBOR" => Self::DamagingInNeighbor,
            "DAMAGING" => Self::Damaging,
            "DOOR_OPEN" => Self::DoorOpen,
            "DOOR_WOOD_CLOSED" => Self::DoorWoodClosed,
            "DOOR_IRON_CLOSED" => Self::DoorIronClosed,
            "BREACH" => Self::Breach,
            "LEAVES" => Self::Leaves,
            "STICKY" | "STICKY_HONEY" => Self::StickyHoney,
            "AVOID_IN_AIR" | "COCOA" => Self::Cocoa,
            "DAMAGE_CAUTIOUS" => Self::DamageCautious,
            "ON_TOP_OF_DROP_DOWN" | "ON_TOP_OF_TRAPDOOR" => Self::OnTopOfTrapdoor,
            "BIG_MOBS_CLOSE_TO_DANGER" => Self::BigMobsCloseToDanger,
            _ => Self::Blocked,
        }
    }
    /// PathType's default malus.
    pub fn malus(self) -> f32 {
        match self {
            Self::Blocked | Self::PowderSnow | Self::Fence | Self::Lava | Self::UnpassableRail => {
                -1.0
            }
            Self::Damaging | Self::DoorWoodClosed | Self::DoorIronClosed | Self::Leaves => -1.0,
            Self::Water
            | Self::WaterBorder
            | Self::FireInNeighbor
            | Self::DamagingInNeighbor
            | Self::StickyHoney => 8.0,
            Self::Fire => 16.0,
            Self::Breach | Self::BigMobsCloseToDanger => 4.0,
            _ => 0.0,
        }
    }
}
/// Why a path a mod computed was not taken ([`crate::MobRef::move_to_path`] and
/// [`crate::GoalContext::move_to_path`]). `NotFinite` and `Unavailable` leave
/// navigation unchanged; `Empty` leaves no path in progress. [`PathNode`]
/// coordinates are never refused for being large: extreme finite ones are
/// classified and followed with saturating block arithmetic, so only the
/// reasons below refuse a path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum MoveToPathError {
    /// A node coordinate or the speed is NaN or infinite.
    NotFinite,
    /// No mob stands behind the handle: a stale handle, one of another world
    /// or dimension, a player, the dragon (which flies by its phase and keeps
    /// no navigation), a mob taken out for ticking, or a client that does not
    /// know the entity. A goal tick's own mob is always there. This is the default refusal.
    #[default]
    Unavailable,
    /// The path had no node left to follow: an empty node list, or a path the
    /// trim cut at its first node.
    Empty,
}

impl crate::NoBackend for MoveToPathError {
    /// No game: no mob stands behind the handle.
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

/// One node of a path a mod computed, as [`crate::MobRef::move_to_path`] and
/// [`crate::GoalContext::move_to_path`] take it: the block position the mob
/// should walk to. Each coordinate is floored to its block, as vanilla's
/// `BlockPos.containing` does, and a coordinate outside the `i32` range
/// saturates there. The mod does not give the node's [`PathType`]: the engine
/// classifies it on submit. Coordinates only have to be finite; an unloaded
/// position or one outside the world is not refused or clamped, and an extreme
/// finite one is followed with saturating block arithmetic rather than
/// refused.
#[derive(Clone, Copy, Debug, Default, PartialEq, horizon_mod_api_macros::Wire)]
// exhaustive: plain coordinates a mod builds by struct literal; the engine adds nothing to it
pub struct PathNode {
    /// The node's X, in blocks.
    pub x: f64,
    /// The node's Y, in blocks.
    pub y: f64,
    /// The node's Z, in blocks.
    pub z: f64,
}

impl PathNode {
    /// A node at `at`.
    pub fn new(at: [f64; 3]) -> Self {
        Self {
            x: at[0],
            y: at[1],
            z: at[2],
        }
    }
}

/// A snapshot of a mob's navigation path. A path can end short of its target.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct MobPath {
    /// All nodes in walking order, including ones already passed. Coordinates
    /// are block positions, before applying the follower's width offset.
    pub nodes: Vec<PathNode>,
    /// Index of the next node. At or beyond the node count the path is done.
    pub next: usize,
    /// The search target after navigation adjusts it, or the end of a supplied path.
    pub target: [i32; 3],
    /// `Path.canReach()`. The search reached the requested Manhattan range.
    /// A supplied path counts as reachable by construction. This flag does
    /// not predict whether the mob will finish walking the path.
    pub can_reach: bool,
}

impl MobPath {
    /// A snapshot of a path with its current progress and original search result.
    pub fn new(nodes: Vec<PathNode>, next: usize, target: [i32; 3], can_reach: bool) -> Self {
        Self {
            nodes,
            next,
            target,
            can_reach,
        }
    }
}

/// Why a server could not answer a mob path query. An absent path is `Ok(None)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum PathQueryError {
    /// No live mob with a navigation in this server level and phase.
    Unavailable,
    /// The target is outside spawnable bounds or the requested reach is negative.
    InvalidTarget,
    /// The server has spent this tick's allowance of 16 mod searches.
    SearchLimit,
    /// The current path has more than 32,768 nodes. No partial snapshot is returned.
    TooLong,
}

impl crate::NoBackend for PathQueryError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl crate::AccessRefusal for PathQueryError {
    fn access_refused() -> Self {
        Self::Unavailable
    }
}

/// `Pose`: the stance a living entity's box follows (`Entity.setPose`),
/// vanilla 26.3's set. A species' own box reads its state where its
/// `getDefaultDimensions` does; a stance a species never takes answers its
/// standing box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: a closed set the game matches without a wildcard
#[derive(horizon_mod_api_macros::Wire)]
pub enum Pose {
    Standing,
    FallFlying,
    Sleeping,
    Swimming,
    SpinAttack,
    Crouching,
    LongJumping,
    Dying,
    Croaking,
    UsingTongue,
    Sitting,
    Roaring,
    Sniffing,
    Emerging,
    Digging,
    Sliding,
    Shooting,
    Inhaling,
}
impl Pose {
    /// The pose the network id (`Pose.id`) names; an unknown id is standing
    /// (`ByIdMap`'s out-of-bounds strategy).
    pub fn from_id(id: i32) -> Self {
        match id {
            1 => Self::FallFlying,
            2 => Self::Sleeping,
            3 => Self::Swimming,
            4 => Self::SpinAttack,
            5 => Self::Crouching,
            6 => Self::LongJumping,
            7 => Self::Dying,
            8 => Self::Croaking,
            9 => Self::UsingTongue,
            10 => Self::Sitting,
            11 => Self::Roaring,
            12 => Self::Sniffing,
            13 => Self::Emerging,
            14 => Self::Digging,
            15 => Self::Sliding,
            16 => Self::Shooting,
            17 => Self::Inhaling,
            _ => Self::Standing,
        }
    }

    /// The network id (`Pose.id`) for this pose, the inverse of [`Self::from_id`].
    pub fn id(self) -> i32 {
        match self {
            Self::Standing => 0,
            Self::FallFlying => 1,
            Self::Sleeping => 2,
            Self::Swimming => 3,
            Self::SpinAttack => 4,
            Self::Crouching => 5,
            Self::LongJumping => 6,
            Self::Dying => 7,
            Self::Croaking => 8,
            Self::UsingTongue => 9,
            Self::Sitting => 10,
            Self::Roaring => 11,
            Self::Sniffing => 12,
            Self::Emerging => 13,
            Self::Digging => 14,
            Self::Sliding => 15,
            Self::Shooting => 16,
            Self::Inhaling => 17,
        }
    }
}

#[cfg(test)]
mod path_type_tests {
    use super::PathType;

    /// Vanilla 26.4.1's `PathType` constants in id order, with their default malus. The block data
    /// names a state's kind by these, so one that isn't known here would silently block mobs.
    const VANILLA: [(&str, f32); PathType::COUNT] = [
        ("BLOCKED", -1.0),
        ("OPEN", 0.0),
        ("WALKABLE", 0.0),
        ("WALKABLE_DOOR", 0.0),
        ("DROP_DOWN", 0.0),
        ("POWDER_SNOW", -1.0),
        ("ON_TOP_OF_POWDER_SNOW", 0.0),
        ("FENCE", -1.0),
        ("LAVA", -1.0),
        ("WATER", 8.0),
        ("WATER_BORDER", 8.0),
        ("RAIL", 0.0),
        ("UNPASSABLE_RAIL", -1.0),
        ("FIRE_IN_NEIGHBOR", 8.0),
        ("FIRE", 16.0),
        ("DAMAGING_IN_NEIGHBOR", 8.0),
        ("DAMAGING", -1.0),
        ("DOOR_OPEN", 0.0),
        ("DOOR_WOOD_CLOSED", -1.0),
        ("DOOR_IRON_CLOSED", -1.0),
        ("BREACH", 4.0),
        ("LEAVES", -1.0),
        ("STICKY", 8.0),
        ("AVOID_IN_AIR", 0.0),
        ("DAMAGE_CAUTIOUS", 0.0),
        ("ON_TOP_OF_DROP_DOWN", 0.0),
        ("BIG_MOBS_CLOSE_TO_DANGER", 4.0),
    ];

    #[test]
    fn every_vanilla_path_type_name_is_known() {
        for (kind, (name, malus)) in PathType::ALL.into_iter().zip(VANILLA) {
            assert_eq!(PathType::from_name(name), kind, "{name}");
            assert_eq!(kind.malus(), malus, "{name}");
        }
    }
}
