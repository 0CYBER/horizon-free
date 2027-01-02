//! `LevelRef::use_item_on_block`: an item used on a block with no player (WorldEdit's
//! `World.useItem`). It runs the path a player's right click takes
//! (`ServerGamePacketListenerImpl.handleUseItemOn`: reach, protection, the block's use, then the
//! item's `useOn`, hooks included) for a connectionless actor that exists for this one call, so
//! every item does what it does in a hand and none is listed here.
use super::Game;
use horizon_core::geometry::Direction;
use horizon_items::items::ItemStack;
use mod_api::{
    ActionOutcome, BlockHit, Hand, InteractionResult, LevelRef, PlayerAction, PlayerActionSetup,
    UseRefusal,
};

/// The actor's UUID and name: one fixed identity, so a leftover is found and not duplicated.
const ACTOR_UUID: u128 = 0x686f_7269_7a6f_6e55_7365_4974_656d_0001;
const ACTOR_NAME: &str = "HorizonUseItem";

impl Game<'_> {
    /// Use `item` on the block at `pos` from `face` as a survival player standing beside that
    /// face would, by a connectionless actor removed again afterwards. Refusals are checked in
    /// order and named by [`UseRefusal`]. A position the level locks or does not hold, a click
    /// the player path refuses (reach, protection, the border) or an effect an actor cannot take
    /// part in (a menu, sleep, a ride) is `Fail`; `Success` when the click was consumed, `Pass`
    /// when nothing in it took the item.
    pub(super) fn level_use_item_on_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        item: ItemStack,
        face: Direction,
    ) -> Result<InteractionResult, UseRefusal> {
        if !self.is_logical_server() {
            return Err(UseRefusal::Client);
        }
        if !self.level_handle_current(level) {
            return Err(UseRefusal::Stale);
        }
        if self.dim.key() != level.dimension() {
            return Err(UseRefusal::NotInPlace);
        }
        if item.count == 0
            || &*item.item == "minecraft:air"
            || self.items().get(&item.item).is_none()
        {
            return Err(UseRefusal::UnknownItem);
        }
        use super::api_values::TryIntoApi;
        let stack = item.try_into_api().map_err(|_| UseRefusal::UnknownItem)?;
        if !self.native_level_write_allowed(level, pos) {
            return Ok(InteractionResult::Fail);
        }
        let Some(actor) = self.fake_player(level, ACTOR_UUID, ACTOR_NAME) else {
            return Ok(InteractionResult::Fail);
        };
        let normal = face.normal();
        let [x, y, z] = pos.map(f64::from);
        // Looking back at the clicked face from where the actor's own body (0.6 wide, 1.8 high,
        // eyes at 1.62) leaves the cell before that face free: a block placed there would be
        // refused otherwise (`Level.isUnobstructed`).
        let out = match face {
            Direction::Up => 3.25,
            _ => 2.0,
        };
        let eye = [
            x + 0.5 + f64::from(normal[0]) * out,
            y + 0.5 + f64::from(normal[1]) * out,
            z + 0.5 + f64::from(normal[2]) * out,
        ];
        let yaw = match face {
            Direction::Up | Direction::Down => 0.0,
            _ => f64::from(normal[0])
                .atan2(-f64::from(normal[2]))
                .to_degrees() as f32,
        };
        let pitch = match face {
            Direction::Up => 90.0,
            Direction::Down => -90.0,
            _ => 0.0,
        };
        let action = PlayerAction::UseOn {
            hand: Hand::Main,
            pos,
            hit: BlockHit::new(
                [
                    x + 0.5 + f64::from(normal[0]) * 0.5,
                    y + 0.5 + f64::from(normal[1]) * 0.5,
                    z + 0.5 + f64::from(normal[2]) * 0.5,
                ],
                normal,
                false,
            ),
        };
        let setup = PlayerActionSetup::new(Some(stack), eye, yaw, pitch, false);
        let outcome = self.player_perform_action_scoped(actor, action, setup);
        self.player_remove_fake(actor);
        Ok(match outcome.map(|result| result.outcome) {
            Ok(ActionOutcome::Consumed) => InteractionResult::Success,
            Ok(ActionOutcome::Passed) => InteractionResult::Pass,
            _ => InteractionResult::Fail,
        })
    }
}
