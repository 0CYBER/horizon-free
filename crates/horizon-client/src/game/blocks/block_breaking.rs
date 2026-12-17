//! Breaking blocks: a held tool mining a block, `break_block` and the player's break with its drops
//! (`Block.popResource` for a broken block), the destroy-progress cracks shown to everyone, and a
//! bundle dropping its content.
use super::*;

impl Game<'_> {
    /// `ItemStack.mineBlock` for the held stack once a survival player has
    /// mined the block `name`: an item with a `tool` component counts as used
    /// and loses its `damage_per_block` on a block that doesn't break
    /// instantly (`ShearsItem`: on any block but fire).
    pub(super) fn mine_block_with_held(&mut self, name: &str, hardness: f32) {
        let Some(stack) = self.inventory[self.selected].clone() else {
            return;
        };
        let Some(per_block) = self.items().mining_damage(&stack) else {
            return;
        };
        let max = self.items().mining_damage_capacity(&stack);
        let wears = if self.stack_shears(&stack, super::item_abilities::ability::SHEARS_DIG) {
            !self.items().block_in_tag("minecraft:fire", name)
        } else {
            hardness != 0.0
        };
        if wears && per_block > 0 && max > 0 {
            self.damage_held(per_block);
        }
        self.award_stat("used", &stack.item, 1);
    }

    pub(super) fn break_block(&mut self, pos: [i32; 3]) -> Result<()> {
        self.with_player_block_edit(|g| g.carrier_break_block(pos))
    }

    /// The window's own player broke a block: the tutorial's counter and the pad's tick. It runs
    /// in the client half only, where the pad is: the server half breaks blocks for every player
    /// it serves, and their pads are other windows' (an Xbox One pad's impulse triggers buzz on
    /// the hand that swung).
    pub(super) fn player_broke_block(&mut self, state: horizon_world::registry::BlockStateId) {
        self.tutorial_destroy(state, 1.0);
        self.input_feedback(horizon_client::input_source::Feedback::BlockBroken);
    }

    /// `ServerPlayerGameMode.destroyBlock`: whether the block was removed.
    /// A break inside another (a mod breaking more blocks from its
    /// `native_destroy_block`) keeps the outer break's own events.
    pub(super) fn player_break_block(&mut self, pos: [i32; 3]) -> Result<bool> {
        // Quarantine keeps a held stack in the hand that digs, and in the block it lies in.
        if self
            .held()
            .is_some_and(|stack| self.quarantine_holds(stack))
            || self.quarantine_holds_in_block(pos)
        {
            if let Some(conn) = self.lan_acting
                && let Some(host) = self.lan.as_mut()
            {
                host.hub.send_block_correction(conn, &self.world, pos);
            }
            return Ok(false);
        }
        let provenance = self.provenance_block_departure(pos);
        let existing_dropped = provenance
            .as_ref()
            .map(|_| self.provenance_dropped_snapshot());
        let outer = self.lan_break_pos.replace(pos);
        let broken = self.with_player_actor(|game| game.break_block_as_player(pos));
        self.lan_break_pos = outer;
        if let (Some(before), Some(existing_dropped)) = (provenance, existing_dropped)
            && matches!(broken, Ok(true))
        {
            self.record_provenance_block_departure(&existing_dropped, &before);
        }
        if let Some(conn) = self.lan_acting
            && let Some(host) = self.lan.as_mut()
        {
            match broken {
                Ok(true) => {
                    host.hub
                        .reveal_terrain_after_break(conn, &mut self.world, pos);
                }
                Ok(false) => {
                    // ServerPlayerGameMode.destroyAndAck: tell the client the block stayed
                    // whenever destroyBlock refused or canceled the break.
                    host.hub.send_block_correction(conn, &self.world, pos);
                }
                Err(_) => {}
            }
        }
        broken
    }

    /// `BundleItem.dropContent`: `removeOneItemFromBundle` and `Player.drop`,
    /// then the drop sound and the used statistic.
    pub(super) fn drop_bundle_content(&mut self, slot: usize) {
        if self
            .stack_in(slot)
            .is_some_and(|stack| self.quarantine_holds(stack))
        {
            return;
        }
        let items = self.items();
        let Some(mut bundle) = self.stack_in(slot).cloned() else {
            return;
        };
        let Some(mut contents) = horizon_client::bundle::Contents::of(items, &bundle) else {
            return;
        };
        let Some(removed) = contents.remove_one(items) else {
            return;
        };
        contents.store(&mut bundle);
        let item = Arc::clone(&bundle.item);
        *self.stack_in_mut(slot) = Some(bundle);
        let Some(position) = self.player.as_ref().map(|p| p.position) else {
            return;
        };
        let at = [position.x, position.y, position.z];
        // playRemoveOneSound, then Player.drop and playDropContentsSound at
        // the player's block.
        let pitch = 0.8 + self.world.random.next_float() * 0.4;
        self.audio
            .play(horizon_client::bundle::REMOVE_ONE, Some(at), 0.8, pitch);
        self.player_drop(removed);
        let block = BlockPos::containing(position);
        let pitch = 0.8 + self.world.random.next_float() * 0.4;
        self.audio.play(
            horizon_client::bundle::DROP_CONTENTS,
            Some([block.x, block.y, block.z].map(|v| f64::from(v) + 0.5)),
            0.8,
            pitch,
        );
        self.award_stat("used", &item, 1);
    }

    /// `ServerPlayerGameMode.tick` while a player digs: level event 2020 every
    /// fourth tick since the START (the hit sound), else 2019 (the crack only),
    /// for everyone around, the digger included (`levelEvent(null, ...)`). A guest's delayed
    /// destroy takes the dig's place in that tick (`lan_dig_events_held`): no event.
    pub(super) fn destroy_progress_event(&mut self, pos: [i32; 3], face: [i32; 3], ticks: u32) {
        if self.lan_dig_events_held {
            return;
        }
        let id = if ticks.is_multiple_of(4) { 2020 } else { 2019 };
        let direction = horizon_core::geometry::Direction::ALL
            .iter()
            .position(|d| d.normal() == face)
            .unwrap_or(1);
        self.level_event_at(id, pos, direction as i32);
    }

    /// `LevelRenderer.destroyBlockProgress`: any stage outside 0..10 clears the breaker.
    pub(crate) fn destroy_block_progress(&mut self, breaker: i32, pos: [i32; 3], progress: i32) {
        if (0..10).contains(&progress) {
            self.destroying
                .insert(breaker, (pos, progress as u8, self.world.game_time));
        } else {
            self.destroying.remove(&breaker);
        }
    }
}
