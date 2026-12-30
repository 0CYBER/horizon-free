//! Portal destination and exit query types for [`LevelRef::portal_destination`]
//! and [`LevelRef::find_or_create_portal_exit`].

use crate::{LevelRef, PortalShape};

/// How one rotation angle (yaw or pitch, in degrees) changes on arrival through a portal.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PortalAngle {
    /// Add these degrees to the entity's current angle.
    Turn(f32),
    /// Replace the entity's current angle with these degrees.
    Set(f32),
}

/// How a non-player entity's yaw and pitch change on arrival through a portal.
///
/// Callers clamp the resulting pitch to `[-90.0, 90.0]`, as vanilla dimension travel does.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PortalRotation {
    /// How the entity's yaw changes.
    pub yaw: PortalAngle,
    /// How the entity's pitch changes.
    pub pitch: PortalAngle,
}

impl PortalRotation {
    /// Build a portal rotation from its yaw and pitch rules.
    pub fn new(yaw: PortalAngle, pitch: PortalAngle) -> Self {
        Self { yaw, pitch }
    }
}

/// Where a non-player entity of a given box size arrives when going through a portal.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct PortalExit {
    /// The destination level.
    pub level: LevelRef,
    /// The entity's bottom-centre arrival position in `level`.
    pub pos: [f64; 3],
    /// How the entity's yaw and pitch change on arrival.
    pub rotation: PortalRotation,
    /// The exit portal's frame rectangle for a nether portal; `None` for an End
    /// portal or End gateway.
    pub exit_portal: Option<PortalShape>,
}

impl PortalExit {
    /// Build a portal exit result.
    pub fn new(
        level: LevelRef,
        pos: [f64; 3],
        rotation: PortalRotation,
        exit_portal: Option<PortalShape>,
    ) -> Self {
        Self {
            level,
            pos,
            rotation,
            exit_portal,
        }
    }
}

/// Where an End gateway points before its destination chunks are loaded.
/// Only [`Self::Exact`] gives the final landing position.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum EndGatewayTarget {
    /// The bottom centre of the saved exit block. The traveller lands here.
    Exact([f64; 3]),
    /// The bottom centre of the saved exit block. The landing search starts here.
    NearExit([f64; 3]),
    /// No saved exit yet. The End looks for an island starting at this point.
    SearchStart([f64; 3]),
}

/// Why a portal destination or End gateway target could not be read or created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PortalError {
    /// The block is not a portal of the kind the call accepts.
    NotAPortal,
    /// The source level handle is stale or closed.
    LevelMissing,
    /// Entering the destination dimension through a portal is not allowed
    /// (for example, `allow_entering_nether_using_portals` is false).
    EnteringNotAllowed,
    /// No exit portal exists (for `portal_destination`), none existed and none
    /// could be built (for `find_or_create_portal_exit`), or an End gateway has
    /// no stored exit.
    NoExit,
    /// A width or height in `size` is NaN, infinite, negative, or beyond `f32::MAX`.
    InvalidSize,
    /// `find_or_create_portal_exit` was called inside an open world transaction.
    InTransaction,
    /// The destination level is not open, or a chunk needed to read the portal,
    /// search for an exit, or place the entity is not loaded (or coordinates are
    /// at the ends of `i32`).
    ChunksNotLoaded,
    /// The call was made on a client or without a server backend.
    Unavailable,
}

impl crate::NoBackend for PortalError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DimensionKey, Host, ServerHost, WorldEpoch};

    struct NoBackendServer;
    impl Host for NoBackendServer {}
    crate::impl_host_areas!(NoBackendServer);
    impl ServerHost for NoBackendServer {}
    crate::impl_server_host_areas!(NoBackendServer);

    #[test]
    fn constructors_and_no_backend_defaults() {
        let level = LevelRef::new(WorldEpoch::new(1), DimensionKey::NETHER);
        let rot = PortalRotation::new(PortalAngle::Turn(90.0), PortalAngle::Turn(0.0));
        assert_eq!(rot.yaw, PortalAngle::Turn(90.0));
        assert_eq!(rot.pitch, PortalAngle::Turn(0.0));

        let end_rot = PortalRotation::new(PortalAngle::Set(90.0), PortalAngle::Turn(0.0));
        assert_eq!(end_rot.yaw, PortalAngle::Set(90.0));

        let shape = PortalShape::from(crate::__private::built::PortalShape {
            x_axis: true,
            bottom_left: [1, 64, 2],
            width: 2,
            height: 3,
        });
        let exit = PortalExit::new(level, [1.5, 64.0, 2.5], rot, Some(shape));
        assert_eq!(exit.level, level);
        assert_eq!(exit.pos, [1.5, 64.0, 2.5]);
        assert_eq!(exit.rotation, rot);
        assert_eq!(exit.exit_portal, Some(shape));

        let mut host = NoBackendServer;
        assert_eq!(
            level.portal_destination(&host, [0, 64, 0], [0.6, 1.8]),
            Err(PortalError::Unavailable)
        );
        assert_eq!(
            level.find_or_create_portal_exit(&mut host, [0, 64, 0], [0.6, 1.8]),
            Err(PortalError::Unavailable)
        );
    }
}
