//! Refusals when accessing a mod block entity's internal item slots.

/// Why a mod block entity's internal item slot could not be read or written.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum BlockEntityItemError {
    /// The handle no longer identifies a loaded entity in the requested level.
    Stale,
    /// The entity is vanilla, not a configured mod holder, or not writable here.
    Unavailable,
    /// The index is outside the current container's declared slots.
    SlotOutOfBounds {
        /// Submitted index.
        slot: u32,
        /// Current declared slot count.
        slots: u32,
    },
    /// The incoming stack has an unregistered item, air or zero count.
    /// Use None to clear a slot.
    InvalidStack,
    /// The incoming count exceeds the registered or component-overridden limit.
    StackTooLarge {
        /// Submitted count, without clamping.
        count: u32,
        /// Maximum count for this stack.
        limit: u32,
    },
    /// The game's item conversion boundary refused the supplied stack.
    StackRejected(crate::StackWriteError),
}

impl From<crate::StackWriteError> for BlockEntityItemError {
    fn from(error: crate::StackWriteError) -> Self {
        Self::StackRejected(error)
    }
}

impl crate::NoBackend for BlockEntityItemError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

/// One end of [`transfer_block_items`](crate::transfer_block_items). Use the stack read from
/// [`BlockEntityRef::item_slot`](crate::BlockEntityRef::item_slot) as `expected`, including its
/// count and components. `None` means an empty slot in either field.
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct BlockSlotChange {
    /// The loaded mod block entity that owns this internal slot.
    pub holder: crate::BlockEntityRef,
    /// Index in its declared inventory.
    pub slot: u32,
    /// What must still be there at the transfer.
    pub expected: Option<crate::ItemStack>,
    /// What to store if the other slot and the local charge also succeed.
    pub replacement: Option<crate::ItemStack>,
}

impl BlockSlotChange {
    /// Plan a change without writing either holder.
    pub fn new(
        holder: crate::BlockEntityRef,
        slot: u32,
        expected: Option<crate::ItemStack>,
        replacement: Option<crate::ItemStack>,
    ) -> Self {
        Self {
            holder,
            slot,
            expected,
            replacement,
        }
    }
}

/// Why [`transfer_block_items`](crate::transfer_block_items) left the transfer uncommitted.
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum BlockTransferError {
    /// The operation needs its own root transaction.
    Busy,
    /// Supply a holder in the acting level first and one in another open level second.
    WrongLevels,
    /// The local holder or its replacement stack was refused.
    Local(BlockEntityItemError),
    /// The other holder or its replacement stack was refused.
    Remote(BlockEntityItemError),
    /// A slot no longer holds the stack the caller read.
    Changed,
    /// The changes do not move one kind of item or update a storage cell.
    InvalidTransfer,
    /// The local charge or a menu listener refused the transfer.
    Refused,
    /// The server has no game backend.
    Unavailable,
}

impl crate::NoBackend for BlockTransferError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}
