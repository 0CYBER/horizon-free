//! `block_changed_by`: the cause the change's scope names (`horizon_world::level::change_cause`),
//! as the mod API reads it, and the scopes the game opens around what changes blocks.

use super::{Game, GameLevel};
use horizon_core::nbt::Compound;
use horizon_world::level::change_cause::{self, ChangeCause};
use horizon_world::registry::BlockStateId;

thread_local! {
    /// The block entity a command cleared just before its write, which `block_changed_by` hands
    /// over as the one the write took away (`place_state` clears it first, as vanilla does).
    static CLEARED: std::cell::RefCell<Option<((i32, i32, i32), Compound)>> =
        const { std::cell::RefCell::new(None) };
}

/// Keeps the saved data of the block entity about to be cleared at `pos` for the next write there.
pub(in crate::game) fn stash_cleared(pos: (i32, i32, i32), data: Option<Compound>) {
    CLEARED.with(|cleared| *cleared.borrow_mut() = data.map(|data| (pos, data)));
}

/// The stashed block entity of `pos`, taken.
fn take_cleared(pos: (i32, i32, i32)) -> Option<Compound> {
    CLEARED.with(|cleared| {
        let mut cleared = cleared.borrow_mut();
        match cleared.take() {
            Some((at, data)) if at == pos => Some(data),
            other => {
                *cleared = other;
                None
            }
        }
    })
}

/// The cause as the mod API names it; no scope is `Unknown`.
pub(in crate::game) fn api_cause(cause: Option<ChangeCause>) -> mod_api::BlockChangeCause {
    use mod_api::BlockChangeCause as Api;
    match cause {
        None => Api::Unknown,
        Some(ChangeCause::Player(uuid)) => Api::Player { uuid },
        Some(ChangeCause::Entity { kind, uuid }) => Api::Entity { kind, uuid },
        Some(ChangeCause::Explosion { kind, uuid }) => Api::Explosion { kind, uuid },
        Some(ChangeCause::Fire) => Api::Fire,
        Some(ChangeCause::Fluid) => Api::Fluid,
        Some(ChangeCause::Piston) => Api::Piston,
        Some(ChangeCause::Natural) => Api::Natural,
        Some(ChangeCause::Command) => Api::Command,
        Some(ChangeCause::Mod(id)) => Api::Mod { id },
    }
}

/// Whether a mod hears `block_changed_by`, as the server's tick last saw it
/// (`sync_block_change_causes`): the scopes record causes only then. One thread-local read, so
/// a block write with no listener pays nothing more.
pub(in crate::game) fn heard() -> bool {
    change_cause::active()
}

/// The calling mod's cause, for its writes through the host.
pub(in crate::game) fn mod_cause() -> ChangeCause {
    ChangeCause::Mod(
        mod_api::content::crash::current_native_mod()
            .unwrap_or("unknown")
            .to_owned(),
    )
}

impl GameLevel<'_> {
    /// `block_changed_by` for one write of the setBlock funnel, when a mod listens.
    pub(in crate::game) fn block_changed_by(
        &self,
        pos: horizon_core::position::BlockPos,
        old: BlockStateId,
        new: BlockStateId,
    ) {
        let cause = api_cause(change_cause::current());
        let old_block_entity = self.replaced_block_entity(pos, old, new);
        self.native_block_changed_by(self.dimension, pos, old, new, &cause, old_block_entity);
    }

    /// The saved data of the block entity at `pos` that the write of `new` over `old` takes away:
    /// one is there and the block is another (a chest broken, a sign replaced). A state change of
    /// the same block keeps its entity.
    fn replaced_block_entity(
        &self,
        pos: horizon_core::position::BlockPos,
        old: BlockStateId,
        new: BlockStateId,
    ) -> Option<Compound> {
        let was = &self.registry.state(old)?.name;
        if self.registry.state(new).is_some_and(|now| &now.name == was) {
            return None;
        }
        let key = (pos.x, pos.y, pos.z);
        if let Some(cleared) = take_cleared(key) {
            return Some(cleared);
        }
        let entity = self.world.block_entities.get(&key)?;
        super::native_block_entity_refs::save_without_metadata(self.world, key, entity, was)
    }
}

impl Game<'_> {
    /// Turns the cause scopes on while a mod hears `block_changed_by`; the server's tick asks.
    pub(in crate::game) fn sync_block_change_causes() {
        change_cause::set_active(mod_api::__private::listened(
            mod_api::HookId::BlockChangedBy,
        ));
    }

    /// The cause naming entity `id`, when it is a mob the server holds: its type and UUID.
    pub(in crate::game) fn mob_change_cause(&mut self, id: u32) -> Option<ChangeCause> {
        let kind = self
            .mobs
            .iter()
            .find(|mob| mob.id == id)?
            .kind
            .id
            .to_string();
        let words = self.uuid_for(id);
        let uuid = words
            .iter()
            .fold(0u128, |uuid, w| (uuid << 32) | u128::from(*w as u32));
        Some(ChangeCause::Entity { kind, uuid })
    }
}

/// The mob whose block change a mob event is, when the event names one: an enderman taking or
/// leaving a block, a ravager, a wither, a silverfish or a zombie breaking one, a villager's
/// harvest, a sheep turning grass to dirt, a rabbit raiding carrots, a snow golem's trail.
pub(in crate::game) fn mob_event_mob(event: &horizon_client::mobs::MobEvent) -> Option<u32> {
    use horizon_client::mobs::MobEvent as E;
    match event {
        E::EndermanPlaceBlock { mob, .. }
        | E::PlaceBlock { mob, .. }
        | E::BreakDoor { mob, .. }
        | E::TakeBlock { mob, .. }
        | E::CropRaided { mob, .. } => Some(*mob),
        E::BreakBlock { by, breaker, .. } => by.or(*breaker),
        E::Infest { poof, .. } => *poof,
        E::SetBlockName { mob, .. } => *mob,
        _ => None,
    }
}
