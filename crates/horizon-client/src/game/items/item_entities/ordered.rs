//! Dropped items share the ordered walk with TNT, falling blocks and orbs.
//! Keep adjacent item turns together so the usual case still uses one spatial
//! index and one batch of parallel moves. Never reorder the owning list:
//! its order decides ties in merge and pickup searches.
use super::*;
use horizon_client::entities::ObstacleGrid;
use horizon_client::join_seq::{JoinSeq, ListStamp};

#[derive(Clone, Copy)]
pub(super) struct Turn {
    key: JoinSeq,
    pub(super) join: JoinSeq,
    pub(super) id: u32,
}

#[derive(Default, Clone)]
pub(in crate::game) struct ItemTurns {
    pub(super) turns: Vec<Turn>,
    next: usize,
    /// The first key still waiting at the ordinary item pickup phase.
    late_cut: Option<JoinSeq>,
    late: bool,
    batch: Option<Box<ItemBatch>>,
}

/// Kept only between consecutive runs in the same part of a tick. The batch
/// Pre/Post hooks bracket those runs. A mod requesting per-item delivery
/// instead hears the pair around each item's own turn.
#[derive(Default, Clone)]
struct ItemBatch {
    round: native_ticks::TickRound,
    work: ItemWork,
}

#[derive(Default, Clone)]
pub(super) struct ItemWork {
    pub(super) cells_at: Option<ListStamp>,
    pub(super) removed: Vec<bool>,
    pub(super) may_remove: bool,
    pub(super) next_slot: usize,
    pub(super) moves: FxHashMap<u32, Option<Vec3>>,
    pub(super) destroyed: Vec<(ItemStack, Vec3)>,
    pub(super) gone: Vec<(horizon_core::provenance::Destroy, u32, ItemStack)>,
}

impl ItemTurns {
    pub(in crate::game) fn start(&mut self, game: &Game, born: JoinSeq, cut: JoinSeq) {
        self.turns.clear();
        if game.dropped.is_empty() && self.turns.capacity() > 4096 {
            self.turns.shrink_to_fit();
        }
        self.turns.extend(game.dropped.iter().filter_map(|item| {
            let key = game.ordered.tick_key(item.join);
            (key < born).then_some(Turn {
                key,
                join: item.join,
                id: item.id,
            })
        }));
        self.turns.sort_unstable_by_key(|turn| turn.key);
        self.next = 0;
        self.late_cut = self
            .turns
            .last()
            .is_some_and(|t| t.key >= cut)
            .then_some(cut);
        self.late = false;
        self.batch = None;
    }

    pub(in crate::game) fn due_before(&self, cut: JoinSeq) -> bool {
        self.turns.get(self.next).is_some_and(|turn| turn.key < cut)
    }
}

impl Game<'_> {
    /// An early item need not wait for an unrelated later item to reach its
    /// turn. Touch each once after movement, before the hopper's block tick.
    /// Spawns during the entity pass are outside the delayed set.
    pub(in crate::game) fn in_item_phase(&self, item: &ItemEntity) -> bool {
        if self.target_removed(&crate::game::commands::Target::Item(item.id)) {
            return false;
        }
        let items = &self.ordered.items;
        let Some(cut) = items.late_cut else {
            return true;
        };
        let key = self.ordered.tick_key(item.join);
        items.late == (cut..self.ordered.born).contains(&key)
    }

    /// Retire masked rows before other entities can observe or rearrange
    /// the item list. Plain movement leaves the slots and merge cells intact.
    pub(in crate::game) fn flush_ordered_item_removals(&mut self) {
        if let Some(mut batch) = self.ordered.items.batch.take() {
            self.compact_item_removals(&mut batch.work);
            self.ordered.items.batch = Some(batch);
        }
    }

    /// The ordered entities strictly before the next other kind. The list
    /// may have changed since we captured their joins, e.g. in an explosion.
    pub(in crate::game) fn tick_items_before(
        &mut self,
        cut: JoinSeq,
        obstacles: &mut Option<ObstacleGrid>,
    ) {
        if !self.ordered.items.due_before(cut) {
            return;
        }
        let items = &mut self.ordered.items;
        let turns = std::mem::take(&mut items.turns);
        let start = items.next;
        let end = start + turns[start..].partition_point(|t| t.key < cut);
        items.next = end;
        if start == 0 {
            self.native_item_sizes();
        }
        let mut batch = self.ordered.items.batch.take().unwrap_or_else(|| {
            Box::new(ItemBatch {
                round: self.item_update_round(),
                ..Default::default()
            })
        });
        // A mod can move an obstacle even from a canceling Pre. Otherwise
        // share the walk's spatial index across runs between other turns.
        let modded = !mod_api::__private::mods().is_empty();
        if modded {
            *obstacles = None;
        }
        horizon_client::spans::time("tick_items", || {
            let mut run = start;
            if self.remote.is_none() && !self.end.travel.travellers.is_empty() {
                // A teleport needs the live list. Finish earlier merges before
                // looking up the traveller and moving it to the loaded exit.
                for (offset, turn) in turns[start..end].iter().enumerate() {
                    let i = start + offset;
                    if !self.end.travel.travellers.contains_key(&turn.id) {
                        continue;
                    }
                    if run < i {
                        self.tick_item_run(
                            &turns[run..i],
                            &mut batch.round,
                            &mut batch.work,
                            obstacles,
                        );
                    }
                    self.compact_item_removals(&mut batch.work);
                    self.handle_item_gateway(turn.join);
                    run = i;
                }
            }
            self.tick_item_run(
                &turns[run..end],
                &mut batch.round,
                &mut batch.work,
                obstacles,
            );
            // A mod can inspect the items on any intervening turn. In an
            // unmodded pass the removal mask suffices until a landing,
            // explosion, gateway or the end of this ordered pass.
            if modded {
                self.compact_item_removals(&mut batch.work);
            }
        });
        if modded {
            *obstacles = None;
        }
        let key = turns[end - 1].key;
        self.ordered.done = Some(self.ordered.done.map_or(key, |d| d.max(key)));
        self.ordered.items.turns = turns;
        self.ordered.items.batch = Some(batch);
    }

    /// The first sweep stays at the usual item phase. Only the items due
    /// after a later family have a second sweep, before block entities tick.
    pub(in crate::game) fn finish_item_turns(&mut self, late: bool) {
        if late && !self.ordered.items.late {
            return;
        }
        let (mut work, round) = match self.ordered.items.batch.take() {
            Some(batch) => (batch.work, Some(batch.round)),
            None => (ItemWork::default(), None),
        };
        if self.dropped.is_empty() {
            self.item_cells_scratch.reset(&[]);
        }
        if round.is_some() || !self.dropped.is_empty() {
            self.finish_item_moves(&mut work);
        }
        self.drain_entity_inside();
        if let Some(round) = round {
            self.native_tick_post_batch(round);
        }
        if self.remote.is_none() {
            horizon_client::spans::time("hoppers_catch_items", || {
                self.hoppers_catch_items(&work.moves);
            });
        }
        let items = &mut self.ordered.items;
        if late {
            items.late_cut = None;
        }
        items.late = items.late_cut.is_some();
    }
}
