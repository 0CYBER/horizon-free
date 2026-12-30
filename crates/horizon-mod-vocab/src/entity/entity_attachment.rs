//! The named points of an entity's size, which
//! [`EntityRef::attachment_point`](crate::EntityRef::attachment_point) reads.

/// A named point of an entity's size (`EntityAttachment`): each type, and some poses, places
/// them where its model needs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: vanilla's own closed set of points; the engine answers each
#[derive(horizon_mod_api_macros::Wire)]
pub enum EntityAttachment {
    /// Where a rider's [`Vehicle`](Self::Vehicle) point goes (`PASSENGER`). A type with several
    /// seats has one for each, in the order its riders take them. The top of the box unless the
    /// type says otherwise.
    Passenger,
    /// The point of this entity that goes on its vehicle's seat (`VEHICLE`). Its feet unless
    /// the type says otherwise.
    Vehicle,
    /// Where the name tag hangs (`NAME_TAG`); the name is drawn half a block above it. The top
    /// of the box unless the type says otherwise.
    NameTag,
    /// Where a warden's sonic boom leaves it (`WARDEN_CHEST`). The middle of the box for
    /// every other type.
    WardenChest,
}
