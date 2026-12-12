//! Who an action came from or is aimed at: the player or a mob by id.

/// Who caused damage or is being targeted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Who {
    Player,
    Mob(u32),
}

/// Who a player's hurt record names: a mob by id, or a player by UUID.
///
/// `Who::Player` alone cannot tell the player a record names from any other
/// player in the level, so a record that must name one (`LivingEntity.
/// getLastHurtByMob`, `getLastHurtMob`) carries the UUID instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HurtWho {
    /// A player, by UUID.
    Player([i32; 4]),
    /// A mob, by id.
    Mob(u32),
}

impl HurtWho {
    /// The targeting form: a player record targets as `Who::Player`.
    pub fn who(self) -> Who {
        match self {
            Self::Player(_) => Who::Player,
            Self::Mob(id) => Who::Mob(id),
        }
    }
}

/// A game event can originate from any entity, including non-living ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EventSource {
    Player,
    Mob(u32),
    Entity(u32),
}

impl EventSource {
    /// Only players and mobs can participate in living-entity targeting.
    pub fn actor(self) -> Option<Who> {
        match self {
            Self::Player => Some(Who::Player),
            Self::Mob(id) => Some(Who::Mob(id)),
            Self::Entity(_) => None,
        }
    }
}

impl From<Who> for EventSource {
    fn from(who: Who) -> Self {
        match who {
            Who::Player => Self::Player,
            Who::Mob(id) => Self::Mob(id),
        }
    }
}
