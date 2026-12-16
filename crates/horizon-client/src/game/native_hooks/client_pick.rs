use super::*;

impl Game<'_> {
    pub(in crate::game) fn native_client_pick(
        &mut self,
        block: &mut Option<BlockPos>,
        entity: &mut Option<EntityRef>,
        stack: &mut Option<ItemStack>,
        canceled: &mut bool,
    ) {
        self.fire_client_pick(block, entity, stack, canceled);
    }

    /// Whether a `client_pick` listener's final target may be picked: a block
    /// loaded and within the block reach plus one of the eyes
    /// (`handlePickItemFromBlock`), or an entity of the current level epoch
    /// within the entity interaction range plus three
    /// (`handlePickItemFromEntity`). A stale-epoch handle names nothing here,
    /// whatever entity now carries its id.
    pub(in crate::game) fn client_pick_target_ok(
        &self,
        block: Option<BlockPos>,
        entity: Option<EntityRef>,
    ) -> bool {
        if let Some(entity) = entity {
            return self.native_lifecycle.epoch() == Some(entity.epoch())
                && self.within_entity_range(entity.id() as i32);
        }
        let Some(block) = block else {
            return false;
        };
        if !self.world.loaded(block.x, block.z) {
            return false;
        }
        let Some(eye) = self.eye_position() else {
            return false;
        };
        let pos = [block.x, block.y, block.z];
        let d2: f64 = (0..3)
            .map(|a| {
                let lo = f64::from(pos[a]);
                (eye[a] - eye[a].clamp(lo, lo + 1.0)).powi(2)
            })
            .sum();
        let range = self.reach() + 1.0;
        d2 < range * range
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{ClientHost, ClientPickEvent, Flow, Hooks, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    };

    #[derive(Default)]
    struct State {
        mode: AtomicU8,
        seen: Mutex<Vec<Option<BlockPos>>>,
    }
    struct Observer(Arc<State>);
    #[mod_api::__subscriptions]
    impl Hooks for Observer {
        fn client_pick(&self, host: &mut dyn ClientHost, event: &mut ClientPickEvent<'_>) -> Flow {
            self.0.seen.lock().unwrap().push(*event.block);
            match self.0.mode.load(Ordering::Relaxed) {
                1 => Flow::Cancel,
                2 => {
                    *event.block = Some(BlockPos::new(9, 64, 9));
                    let stick = mod_api::Identifier::parse("minecraft:stick").unwrap();
                    *event.stack = host
                        .item_key(&stick)
                        .and_then(|key| mod_api::ItemStack::new(key, 1));
                    Flow::Continue
                }
                _ => Flow::Continue,
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn client_pick_observe_cancel_and_redirect() {
        let state = Arc::new(State::default());
        let mods: mod_api::Mods = vec![ModEntry::new(
            "pick_test",
            Box::new(Observer(state.clone())),
        )]
        .into();
        with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                game.options.execution_role = ExecutionRole::Client;
                let run = |game: &mut Game<'_>| {
                    let mut block = Some(BlockPos::new(1, 64, 2));
                    let mut entity = None;
                    let mut stack = None;
                    let mut canceled = false;
                    game.native_client_pick(&mut block, &mut entity, &mut stack, &mut canceled);
                    (block, stack, canceled)
                };
                let (block, stack, canceled) = run(game);
                assert_eq!(block, Some(BlockPos::new(1, 64, 2)));
                assert!(stack.is_none() && !canceled);
                state.mode.store(1, Ordering::Relaxed);
                assert!(run(game).2);
                state.mode.store(2, Ordering::Relaxed);
                let (block, stack, canceled) = run(game);
                assert_eq!(block, Some(BlockPos::new(9, 64, 9)));
                assert_eq!(
                    stack.map(|s| s.item.to_string()),
                    Some("minecraft:stick".into())
                );
                assert!(!canceled);
            });
        });
        assert_eq!(state.seen.lock().unwrap().len(), 3);
    }
}
