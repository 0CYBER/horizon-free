use super::*;

impl Game<'_> {
    /// Before a footstep sound plays for `entity` (`kind`, the block `state` at `pos` below it):
    /// a mod may cancel it and play its own. `sound`, `volume` and `pitch` are what would
    /// play. Client-side.
    pub(in crate::game) fn native_entity_footstep(
        &self,
        call: mod_api::__private::EntityFootstepCall<'_>,
    ) {
        self.fire_entity_footstep(call);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_client_game;
    use mod_api::{ClientHost, EntityFootstepEvent, Flow, Hooks, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    type Log = Arc<Mutex<Vec<(u32, String, [i32; 3], String, f32, bool, bool, bool)>>>;

    /// Cancels the steps on stone and records what it was told.
    struct Footsteps(Log);

    #[mod_api::__subscriptions]
    impl Hooks for Footsteps {
        fn entity_footstep(&self, _: &dyn ClientHost, event: &mut EntityFootstepEvent<'_>) -> Flow {
            self.0.lock().unwrap().push((
                event.entity,
                event.kind.to_owned(),
                [event.pos.x, event.pos.y, event.pos.z],
                event.sound.to_owned(),
                event.volume,
                event.muffled,
                event.sneaking,
                event.swimming,
            ));
            if event.sound.contains("stone") {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    /// A mod hears the step's entity, block, sound, volume and flags, and cancels the ones on stone.
    #[test]
    #[ignore = "daily"]
    fn a_mod_cancels_a_footstep() {
        let log: Log = Arc::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("footsteps", Box::new(Footsteps(log.clone())))].into();
        with_mods(mods, || {
            with_client_game(|game| {
                let step = |game: &Game<'_>, sound: &str, sneaking: bool| {
                    let mut canceled = false;
                    game.native_entity_footstep(mod_api::__private::EntityFootstepCall {
                        entity: 5,
                        kind: "minecraft:player",
                        pos: BlockPos::new(1, 64, 2),
                        state: mod_api::BlockStateId(1),
                        sound,
                        volume: 0.15,
                        pitch: 1.0,
                        muffled: false,
                        sneaking,
                        swimming: false,
                        canceled: &mut canceled,
                    });
                    canceled
                };
                assert!(
                    step(game, "minecraft:block.stone.step", false),
                    "stone is taken over"
                );
                assert!(
                    !step(game, "minecraft:block.grass.step", true),
                    "grass stays vanilla"
                );
                let log = log.lock().unwrap();
                assert_eq!(log.len(), 2);
                assert_eq!(
                    log[1],
                    (
                        5,
                        "minecraft:player".into(),
                        [1, 64, 2],
                        "minecraft:block.grass.step".into(),
                        0.15,
                        false,
                        true,
                        false
                    )
                );
            });
        });
    }
}
