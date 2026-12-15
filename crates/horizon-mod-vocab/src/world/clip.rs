//! Typed outcomes, errors, and collision context for `LevelRef::clip_typed`.
use crate::{ClipHit, EntityRef};

/// Entity collision context for a level ray (`CollisionContext.empty()` /
/// `CollisionContext.of(Entity)`).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum CollisionContext {
    /// Empty context (`CollisionContext.empty()`): no entity height, sneaking state, or held item.
    Empty,
    /// Entity-aware context (`CollisionContext.of(entity)`): reads shapes as that entity sees
    /// them (such as scaffolding, powder snow, and entity-context block shapes).
    /// A stale or unknown entity handle falls back to an empty context.
    Entity(EntityRef),
}

/// Outcome of a block ray through a level (`LevelRef::clip_typed`).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, horizon_mod_api_macros::Wire)]
pub enum ClipOutcome {
    /// The ray struck a block shape (`hit.miss` is `false`).
    Hit(ClipHit),
    /// The ray reached `to` through loaded columns without hitting anything.
    Miss,
    /// The ray entered a column the level does not hold, stopping at `at` without loading it.
    Unloaded {
        /// The first block position the ray entered whose chunk column is not loaded.
        at: [i32; 3],
    },
}

/// Why a block ray could not be evaluated (`LevelRef::clip_typed`).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
pub enum ClipError {
    /// The level handle is stale, closed, or has no game backend.
    StaleLevel,
    /// Either `from` or `to` contains a `NaN` or infinite coordinate (or overflows during traversal).
    NonFiniteRay,
    /// A block shape could not be evaluated or the traversal could not finish.
    /// Unlike `ClipOutcome::Miss`, this does not establish a clear ray.
    EvaluationFailed,
}

impl crate::NoBackend for ClipError {
    fn no_backend() -> Self {
        Self::StaleLevel
    }
}
