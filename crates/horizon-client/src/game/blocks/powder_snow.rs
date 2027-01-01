//! Powder snow around the player: its snowflakes, fire put out by it, and the
//! bucket that picks it up (`BucketItem.use` on a `BucketPickup` block). The
//! sinking, slowing, climbing and freezing are `PlayerMotion`'s
//! (`crate::motion`); placing it is the powder snow bucket's `BlockItem.place`.
use super::Game;
use horizon_client::{Result, cauldron, items::ItemStack, mobs::Who};
use horizon_core::{position::BlockPos, random::RandomSource};

/// The two ordered float draws of `Entity.playEntityOnFireExtinguishedSound`.
pub(super) fn extinguish_pitch(random: &mut impl RandomSource) -> f32 {
    1.6 + (random.next_float() - random.next_float()) * 0.4
}

impl Game<'_> {
    /// Entity.playEntityOnFireExtinguishedSound
    pub(super) fn extinguish_sound(&mut self, at: [f64; 3]) {
        let pitch = extinguish_pitch(self.particles.random());
        self.audio.play(
            "minecraft:entity.generic.extinguish_fire",
            Some(at),
            0.7,
            pitch,
        );
    }
    /// `Entity.applyEffectsFromBlocks`: a burning player in the rain
    /// (`isInRain`) has the fire put out (`clearFire`), with the extinguish
    /// sound that everyone near hears.
    pub(super) fn rain_extinguish_player(&mut self) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        let (at, top) = (player.position, player.bounds().max_position().y);
        if player.fire_ticks <= 0 || !self.in_rain(at, top) {
            return;
        }
        if let Some(player) = self.player.as_mut() {
            player.fire_ticks = 0;
        }
        self.extinguish_sound([at.x, at.y, at.z]);
    }
    /// `PowderSnowBlock.entityInside` (runBefore EXTINGUISH) for a burning
    /// player: `Level.destroyBlock(pos, false)`, which needs `mayInteract`.
    /// A client of a remote server leaves it to the server.
    pub(super) fn powder_snow_melt(&mut self, pos: BlockPos) {
        self.powder_snow_melt_for(pos, true);
    }
    /// The same for a burning non-player (a boat, an armor stand): vanilla's
    /// unconditional `Entity.mayInteract` is true, and `ServerLevel` restricts
    /// only players, so the world's border and spawn protection don't stop it.
    pub(super) fn powder_snow_melt_nonplayer(&mut self, pos: BlockPos) {
        self.powder_snow_melt_for(pos, false);
    }
    fn powder_snow_melt_for(&mut self, pos: BlockPos, player: bool) {
        let at = [pos.x, pos.y, pos.z];
        if self.remote.is_some()
            || !self.is_powder_snow(at)
            || (player && !self.may_interact_at(pos))
        {
            return;
        }
        self.with_level(|b, level, ticks| b.destroy_block(level, ticks, pos, false));
        let _ = self.process_level_events();
        self.world.mark_dirty((at[0] >> 4, at[2] >> 4));
    }
    /// Whether the block at `pos` is powder snow.
    pub(super) fn is_powder_snow(&self, pos: [i32; 3]) -> bool {
        &*self
            .res
            .facts()
            .get(self.world.block(pos[0], pos[1], pos[2]))
            .name
            == "minecraft:powder_snow"
    }
    /// `BucketItem.use` with an empty bucket on powder snow:
    /// `PowderSnowBlock.pickupBlock` (air, level event 2001), the used
    /// statistic, the fill sound, FLUID_PICKUP, `ItemUtils.createFilledResult`
    /// and the filled_bucket trigger.
    pub(super) fn pick_up_powder_snow(&mut self, pos: [i32; 3]) -> Result<()> {
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let creative = self.creative;
        let picked = self.with_level(|b, level, ticks| b.bucket_pickup(level, ticks, at, creative));
        self.process_level_events()?;
        let Some(filled) = picked else {
            return Ok(());
        };
        self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
        self.award_stat("used", "minecraft:bucket", 1);
        if let Some(eye) = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z])
        {
            self.audio.play(
                "minecraft:item.bucket.fill_powder_snow",
                Some(eye),
                1.0,
                1.0,
            );
            // `player.playSound(pickupSound)`: the actor's own client played
            // it from its prediction, so a guest actor is left out of the
            // resend (see `keep_guest_actor_sound`).
            self.keep_guest_actor_sound("minecraft:item.bucket.fill_powder_snow");
        }
        self.post_block_game_event("minecraft:fluid_pickup", pos, Some(Who::Player), None);
        self.bucket_filled(filled);
        self.swing_arm();
        Ok(())
    }
    /// The end of `BucketItem.use` with an empty bucket: `ItemUtils.createFilledResult`, then
    /// `filled_bucket` with the stack that `Inventory.add` may have emptied. A `bucket` that
    /// replaces the last empty one reaches the hand after the trigger
    /// (`ServerPlayerGameMode.useItem`), over whatever a reward function put there.
    pub(super) fn bucket_filled(&mut self, bucket: &str) {
        let slot = self.held_slot();
        let mut filled = ItemStack::new(bucket, 1);
        let last = !self.creative
            && self
                .stack_in_mut(slot)
                .as_ref()
                .is_none_or(|s| s.count <= 1);
        if last {
            *self.stack_in_mut(slot) = None;
        } else if self.filled_result_in(slot, filled.clone(), true) {
            filled = ItemStack::new("minecraft:air", 0);
        }
        self.trigger_item("minecraft:filled_bucket", &filled);
        if last {
            *self.stack_in_mut(slot) = Some(filled);
        }
    }
    /// `ItemUtils.createFilledResult(held, player, filled)` for the held stack.
    pub(super) fn filled_result(&mut self, filled: ItemStack) {
        self.filled_result_in(self.held_slot(), filled, true);
    }
    /// `ItemUtils.createFilledResult(held, player, filled, limit_creative)` for the stack in
    /// `slot` (`stack_in_mut`'s numbers).
    pub(super) fn filled_result_in(
        &mut self,
        slot: usize,
        filled: ItemStack,
        limit_creative: bool,
    ) -> bool {
        let mut held = HeldSlot {
            game: self,
            slot,
            dropper: None,
        };
        cauldron::create_filled_result(&mut held, filled, limit_creative)
    }
    /// `Inventory.add`, and `Player.drop(stack, false)` for what it refuses: thrown along the
    /// view, or gone in creative.
    pub(super) fn add_or_drop(&mut self, mut stack: ItemStack) {
        let slot = self.held_slot();
        let mut held = HeldSlot {
            game: self,
            slot,
            dropper: None,
        };
        if !cauldron::Player::add(&mut held, &mut stack) {
            cauldron::Player::drop_stack(&mut held, stack);
        }
    }
    /// `BeehiveBlock.useItemOn`'s glass-bottle branch, as the server copy
    /// runs it (`use_beehive`): the bottle shrinks unconditionally — vanilla
    /// inlines `itemStack.shrink(1)` with no creative branch — then the honey
    /// bottle takes the emptied hand or the inventory. Not `filled_result`:
    /// `createFilledResult`'s creative keep would leave the bottle in a
    /// creative hand and swallow the honey bottle. Overflow is not dropped
    /// locally: the server's copy drops it
    /// with its own entity id, and a local drop would stand beside it as a
    /// phantom second item.
    pub(super) fn beehive_bottle_result(&mut self) {
        self.edit_block_use_stack(|cell| {
            if let Some(s) = cell.as_mut() {
                s.count -= 1;
                if s.count == 0 {
                    *cell = None;
                }
            }
        });
        let bottle = ItemStack::new("minecraft:honey_bottle", 1);
        if self.held().is_none() {
            *self.held_mut() = Some(bottle);
        } else {
            let _ = self.add_stack_to_inventory(bottle);
        }
    }
}

/// `Inventory.add`'s answer once `give`, its passes until one adds nothing, left `rest` of
/// `stack`: true when all of it went in. Otherwise the last pass added nothing, so it is false
/// with the rest left in `stack` for the caller to drop, except in creative, where the rest is
/// cleared and it is true.
fn added(stack: &mut ItemStack, rest: Option<ItemStack>, creative: bool) -> bool {
    stack.count = rest.map_or(0, |rest| rest.count);
    if stack.count > 0 && creative {
        stack.count = 0;
    }
    stack.count == 0
}

/// The player acting, holding the stack in `slot` (`stack_in_mut`'s numbers), as
/// `ItemUtils.createFilledResult` and the cauldron see them.
pub(super) struct HeldSlot<'g, 'a> {
    pub(super) game: &'g mut Game<'a>,
    pub(super) slot: usize,
    /// The UUID of the player a mod's write acts as: what doesn't fit waits for the root
    /// commit of an open transaction. None for the game's own use.
    pub(super) dropper: Option<u128>,
}
impl cauldron::Player for HeldSlot<'_, '_> {
    fn creative(&self) -> bool {
        self.game.creative
    }
    fn hand(&mut self) -> &mut Option<ItemStack> {
        self.game.stack_in_mut(self.slot)
    }
    fn add(&mut self, stack: &mut ItemStack) -> bool {
        if stack.count == 0 {
            return false;
        }
        let rest = self.game.add_stack_to_inventory(stack.clone());
        added(stack, rest, self.game.creative)
    }
    /// `Inventory.contains`, which looks at the offhand and the armour too.
    fn contains(&self, stack: &ItemStack) -> bool {
        self.game
            .inventory
            .iter()
            .chain([&self.game.offhand])
            .chain(&self.game.armor)
            .flatten()
            .any(|have| have.same_item_same_components(stack))
    }
    fn drop_stack(&mut self, stack: ItemStack) {
        match self.dropper {
            Some(uuid) => self.game.drop_after_commit(uuid, stack),
            None => {
                self.game.drop_plain(stack);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use horizon_client::items::ItemStack;

    /// An inventory with room for 3 more arrows: one stack of 61 and stone everywhere else.
    fn room_for_three() -> Vec<Option<ItemStack>> {
        let mut inventory = vec![Some(ItemStack::new("minecraft:stone", 64)); 36];
        inventory[0] = Some(ItemStack::new("minecraft:arrow", 61));
        inventory
    }

    #[test]
    fn a_partial_add_leaves_the_rest_to_drop_in_survival_and_clears_it_in_creative() {
        for creative in [false, true] {
            let (mut inventory, mut offhand) = (room_for_three(), None);
            let mut arrows = ItemStack::new("minecraft:arrow", 5);
            let mut hotbar_pop = [0; 10];
            let left = super::super::inventory_add(
                &mut inventory,
                &mut offhand,
                0,
                64,
                false,
                false,
                &mut hotbar_pop,
                &mut arrows,
            );
            let rest = left.then(|| arrows.clone());
            assert_eq!(inventory[0].as_ref().map(|s| s.count), Some(64));
            let added = super::added(&mut arrows, rest, creative);
            // Survival: false, with the 2 that found no slot left for `createFilledResult` to
            // drop. Creative: they are cleared, and it is true.
            assert_eq!(
                (added, arrows.count),
                if creative { (true, 0) } else { (false, 2) }
            );
        }
        let mut arrows = ItemStack::new("minecraft:arrow", 2);
        assert!(super::added(&mut arrows, None, false));
        assert_eq!(arrows.count, 0);
    }
}
