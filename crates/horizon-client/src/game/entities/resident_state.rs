//! Game-owned residency state; no second membership directory.
use super::*;
use horizon_client::join_seq::{JoinSeq, Joined as _};
use std::collections::HashSet;

pub(super) struct ResidentEntities {
    pub table: Box<RefCell<horizon_client::join_seq::residency::table::EntityTable>>,
    pub local_player: horizon_client::join_seq::residency::member::Member,
    pub knots: horizon_client::join_seq::JoinList<leads::Knot>,
    /// The game's general entity rows (arismoko/horizon#792), beside the knots this store
    /// already keeps for the resident table's lookups.
    pub general: super::general::GeneralStore,
}

impl Default for ResidentEntities {
    fn default() -> Self {
        Self {
            table: Box::new(RefCell::new(
                horizon_client::join_seq::residency::table::EntityTable::new(Default::default()),
            )),
            local_player: Default::default(),
            knots: Default::default(),
            general: Default::default(),
        }
    }
}

/// A join number is assigned even to entities whose network id comes later. Bolts and
/// thrown potions have no join number, so their lists are checkpointed by length.
#[derive(Default)]
pub(super) struct JoinCheckpoint {
    mark: JoinSeq,
    bolts: usize,
    potions: usize,
}

impl Game<'_> {
    pub(super) fn join_checkpoint(&self) -> JoinCheckpoint {
        JoinCheckpoint {
            mark: JoinSeq::upcoming(),
            bolts: self.bolts.len(),
            potions: self.potions.thrown.len(),
        }
    }

    /// Silently discard new entities and their saved state, except for travellers that
    /// arrived from another level. Allocated ids stay spent.
    pub(super) fn discard_joined_since(
        &mut self,
        checkpoint: JoinCheckpoint,
        arrivals: &HashSet<u32>,
    ) {
        use super::entity::{Entity as _, with_entity};

        self.bolts.truncate(checkpoint.bolts);
        self.potions.thrown.truncate(checkpoint.potions);
        if JoinSeq::latest() < checkpoint.mark {
            return;
        }
        let added = |id: u32, join: JoinSeq| join >= checkpoint.mark && !arrivals.contains(&id);
        let mut gone = Vec::new();
        for handle in self.entity_handles_rev() {
            let (id, join) = with_entity!(self, handle, e => (e.id(), e.join_seq()));
            if added(id, join) {
                self.discard_entity(handle);
                gone.push(id);
            }
        }
        macro_rules! apart {
            ($($list:expr),* $(,)?) => {$(
                $list.retain(|e| {
                    let out = added(e.id, e.join_seq());
                    if out {
                        gone.push(e.id);
                    }
                    !out
                });
            )*};
        }
        apart!(
            self.crystals,
            self.cushions,
            self.paintings,
            self.item_frames,
            self.others,
            self.breath_clouds,
            self.fangs.list,
            self.ominous_spawners,
            self.resident_entities.knots,
        );
        let dragon_ids: Vec<_> = self
            .dragon
            .iter()
            .filter(|dragon| added(dragon.id, dragon.join_seq()))
            .map(|dragon| dragon.id)
            .collect();
        for id in dragon_ids {
            self.remove_resident_dragon(id);
            gone.push(id);
        }
        if let Some(id) = (self.hook.as_ref())
            .filter(|hook| added(hook.id(), hook.join_seq()))
            .map(|hook| hook.id())
        {
            self.hook.discard();
            gone.push(id);
        }
        (self.native_lifecycle.pending_item_spawns).retain(|spawn| !gone.contains(&spawn.0));
        for id in gone.into_iter().filter(|&id| id != 0) {
            self.forget_entity(id);
        }
    }

    /// `Player.drop(stack, false)`, as `ItemUtils.createFilledResult` drops what no longer fits
    /// in the inventory: thrown from the eyes, with no thrower or statistic. A mod may cancel it (`item_toss`).
    pub(super) fn drop_plain(&mut self, stack: ItemStack) -> Option<u32> {
        self.drop_stack_from_eyes(stack, false)
    }
}
