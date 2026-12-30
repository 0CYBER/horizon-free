use super::*;
use crate::game::api_values::block_state::block_listens;
use horizon_world::level::LevelEvent;
use mod_api::HookId;

/// Avoid building a level handle or inspecting an entity when no parts listen.
fn event_parts() -> bool {
    mod_api::__private::has_part_hook(HookId::BlockEvent)
        || mod_api::__private::has_part_hook(HookId::BlockEntityEvent)
}

/// Return the game borrow only for events whose block or block entity has a part.
fn event_part_at(level: &GameLevel<'_>, pos: BlockPos, state: BlockStateId) -> bool {
    if block_listens(HookId::BlockEvent, state) {
        return true;
    }
    if mod_api::__private::has_part_hook(HookId::BlockEntityEvent)
        && let Some(BlockEntity::Mod(entity)) =
            level.world.block_entities.get(&(pos.x, pos.y, pos.z))
    {
        return mod_api::__private::block_entity_part_hooked(
            HookId::BlockEntityEvent,
            "block_entity_event",
            entity.id(),
        );
    }
    false
}

impl Game<'_> {
    pub(in crate::game) fn native_block_event(&mut self, call: super::fire::BlockEventCall<'_>) {
        self.fire_block_event(call);
    }

    /// `ServerLevel.runBlockEvents`. Leave ordinary events in one level
    /// borrow. A part needs its full server host and can write blocks or
    /// queue more events before the next event is taken.
    pub(in crate::game) fn run_queued_block_events(&mut self) {
        if !event_parts() || !self.is_logical_server() {
            self.with_level(|b, level, ticks| b.run_block_events(level, ticks));
            return;
        }
        let mut deferred = Vec::new();
        while let Some((event, state)) = self.with_level(|b, level, ticks| {
            b.run_block_events_until(level, ticks, &mut deferred, event_part_at)
        }) {
            let p = event.pos;
            let pos = [p.x, p.y, p.z];
            let (a, b) = (event.param_a, event.param_b);
            let answer = self
                .level(self.dim.id())
                .and_then(|level| self.mod_block_event(level, pos, state, a, b));
            match answer {
                Some(true) => self.level_events.push(LevelEvent::BlockEntityEvent {
                    pos: p,
                    state,
                    a,
                    b,
                    run_local: false,
                }),
                Some(false) => {}
                None => {
                    // A part may have changed the state before passing.
                    let now = self.world.block(p.x, p.y, p.z);
                    if self.res.behaviours().block(now) == event.block {
                        self.with_level(|b, level, ticks| {
                            b.do_block_event(level, ticks, event, now)
                        });
                    }
                }
            }
        }
    }

    /// `ClientLevel.blockEvent`: replay on the block the client has now.
    /// Either answer replaces the built-in trigger. No event is queued.
    pub(in crate::game) fn client_mod_block_event(
        &mut self,
        receiving_level: impl FnOnce(&Self) -> Option<LevelRef>,
        packet: &horizon_protocol::packets::play::BlockEvent,
    ) -> bool {
        if !event_parts() || self.is_logical_server() {
            return false;
        }
        let Some(level) = receiving_level(self) else {
            return false;
        };
        let Some(world) = self.client_view_world(level) else {
            return false;
        };
        let [x, y, z] = packet.pos;
        if !world.is_loaded_at(x, y, z) {
            return false;
        }
        let state = world.block(x, y, z);
        self.mod_block_event(
            level,
            packet.pos,
            state,
            i32::from(packet.b0),
            i32::from(packet.b1),
        )
        .is_some()
    }

    /// `BlockState.triggerEvent` and the delegation in `BaseEntityBlock.triggerEvent`.
    fn mod_block_event(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        mut state: BlockStateId,
        a: i32,
        b: i32,
    ) -> Option<bool> {
        let mut handled = None;
        if block_listens(HookId::BlockEvent, state) {
            self.native_block_event(super::fire::BlockEventCall {
                level,
                pos,
                state,
                a,
                b,
                handled: &mut handled,
            });
            if handled.is_some() {
                return handled;
            }
            // Do not hand the old block's event to a replacement block.
            let [x, y, z] = pos;
            let now = self.native_level_view_world(level)?.block(x, y, z);
            let behaviours = self.res.behaviours();
            if behaviours.block(now) != behaviours.block(state) {
                return Some(false);
            }
            state = now;
        }
        if mod_api::__private::has_part_hook(HookId::BlockEntityEvent)
            && let Some(entity) = self.block_entity(level, pos)
            && let Some(id) = self.block_entity_kind(entity)
        {
            self.native_block_entity_event(super::fire::BlockEntityEventCall {
                id,
                entity,
                level,
                pos,
                state,
                a,
                b,
                handled: &mut handled,
            });
        }
        handled
    }
}
