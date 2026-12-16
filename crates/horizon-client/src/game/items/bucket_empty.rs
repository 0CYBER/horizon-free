//! Emptying a filled bucket from a player's hand: the `empty_contents` Part's say, the guest's
//! sounds and the client's prediction.
use super::{Game, Hit};
use horizon_client::first_person::UseResult;
use horizon_client::items::ItemStack;
use horizon_core::{geometry::Direction, position::BlockPos};
use horizon_world::level::BucketContent;
use mod_api::{HostTransaction, SoundSource};

#[cfg(test)]
#[path = "tests/guest_sound_source_tests.rs"]
mod guest_sound_source_tests;

impl Game<'_> {
    /// `BucketItem.use`'s `emptyContents` for the acting player's `stack`,
    /// poured at `target` from the clicked `hit`: the use's result when the
    /// item's `empty_contents` Part answered, `None` for vanilla's pour. The
    /// Part is asked in a transaction with the use's apply: one that changed
    /// the hand it was asked about is refused and undone, never re-decided.
    pub(in crate::game) fn player_empty_contents(
        &mut self,
        stack: &ItemStack,
        target: [i32; 3],
        hit: &Hit,
    ) -> Option<UseResult> {
        let face = match hit.face {
            [0, 1, 0] => Direction::Up,
            [0, -1, 0] => Direction::Down,
            [0, 0, -1] => Direction::North,
            [0, 0, 1] => Direction::South,
            [-1, 0, 0] => Direction::West,
            _ => Direction::East,
        };
        let clicked = BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]);
        let pos = BlockPos::new(target[0], target[1], target[2]);
        if !self.empty_contents_listens(&stack.item) {
            return None;
        }
        // The decision's preconditions: the hand's slot and its whole stack.
        let slot = self.held_slot();
        let held = self.stack_in(slot).cloned();
        let used = self.transaction(|game, _| {
            match game.native_empty_contents_event(pos, Some((clicked, face)), stack) {
                None => return Ok(None),
                Some(false) => return Ok(Some(UseResult::Fail)),
                Some(true) => {}
            }
            if game.held_slot() != slot || game.stack_in(slot) != held.as_ref() {
                return Err(());
            }
            game.trigger_block("minecraft:placed_block", target, stack);
            // `BucketItem.getEmptySuccessItem`: the empty bucket, kept full in creative.
            if !game.creative {
                *game.held_mut() = Some(ItemStack::new("minecraft:bucket", 1));
            }
            Ok(Some(UseResult::Success { swing: true }))
        });
        used.unwrap_or(Some(UseResult::Fail))
    }

    /// `BucketItem.emptyContents` plays `playSound(player, …)`: a guest's own client already
    /// played the empty or evaporate `sound` from its prediction (arismoko/horizon#4684), so those go to the
    /// guest's own list instead of being sent back to them. Each keeps its vanilla
    /// category ([`Self::bucket_sound_source`]), not the one its name suggests: `item.*` is
    /// not a player's sound here.
    pub(in crate::game) fn keep_guest_bucket_sounds(&mut self, sound: &str, mob: bool) {
        let acting = self.lan_acting.is_some();
        let Some(capture) = self.audio.capture.as_mut() else {
            return;
        };
        let mut keep = Vec::with_capacity(capture.len());
        for mut entry in capture.drain(..) {
            let Some(source) = Self::bucket_sound_source(&entry.event, sound, mob) else {
                keep.push(entry);
                continue;
            };
            if acting {
                self.guest_level_sounds.push((
                    entry.event,
                    entry.position,
                    entry.volume,
                    entry.pitch,
                    source,
                ));
            } else {
                entry.source = source.index();
                keep.push(entry);
            }
        }
        *capture = keep;
    }

    /// A fill sound this guest's client already played from its prediction
    /// (`BucketItem.use`'s pickup sound, `BeehiveBlock.useItemOn`'s bottle
    /// fill: `level.playSound(player, ...)`) leaves the capture for the
    /// guest's own list, so the others hear it and the guest is not sent it
    /// back. The sound keeps the category it was captured with. Only the
    /// entry this action just played leaves: the capture is shared across
    /// the tick's guest turns (it broadcasts once, after every guest), so
    /// an earlier guest's same-named fill from this tick stays in it for
    /// that guest's own resend instead of being stolen by this drain. This
    /// action's play appended its entry last, so the last same-named entry
    /// is this guest's.
    pub(in crate::game) fn keep_guest_actor_sound(&mut self, name: &str) {
        if self.lan_acting.is_none() {
            return;
        }
        let Some(capture) = self.audio.capture.as_mut() else {
            return;
        };
        let Some(at) = capture.iter().rposition(|entry| entry.event == name) else {
            return;
        };
        let entry = capture.remove(at);
        let source = SoundSource::ALL
            .get(entry.source)
            .copied()
            .unwrap_or(SoundSource::Master);
        self.guest_level_sounds.push((
            entry.event,
            entry.position,
            entry.volume,
            entry.pitch,
            source,
        ));
    }

    /// `bucket_contents` for the pour a server's client predicts: none for an
    /// item whose `empty_contents` Part answers on the server, whose result
    /// stands.
    pub(in crate::game) fn predicted_bucket_contents<'s>(
        &self,
        stack: &'s ItemStack,
    ) -> Option<(BucketContent, &'s str, Option<&'s str>)> {
        if self.empty_contents_listens(&stack.item) {
            return None;
        }
        horizon_client::items::bucket_contents(&stack.item)
    }

    /// The `SoundSource` of `event` when it is one of the sounds `BucketItem.emptyContents` plays
    /// for a bucket whose empty sound is `empty` (`None` for any other sound): a mob bucket's
    /// empty sound is `MobBucketItem.playEmptySound`'s NEUTRAL; a fluid or powder snow bucket's
    /// (`BucketItem.playEmptySound`, `SolidBucketItem.emptyContents`) and the Nether's
    /// `FIRE_EXTINGUISH` hiss are BLOCKS.
    pub(in crate::game) fn bucket_sound_source(
        event: &str,
        empty: &str,
        mob: bool,
    ) -> Option<SoundSource> {
        let name = event.trim_start_matches("minecraft:");
        if name == "block.fire.extinguish" {
            Some(SoundSource::Blocks)
        } else if name == empty.trim_start_matches("minecraft:") {
            Some(if mob {
                SoundSource::Neutral
            } else {
                SoundSource::Blocks
            })
        } else {
            None
        }
    }
}
