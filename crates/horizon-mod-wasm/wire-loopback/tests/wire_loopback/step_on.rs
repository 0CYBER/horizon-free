//! A truncated step reply cannot commit a valid prefix of its edits.
use super::*;
use horizon_core::geometry::Vec3;
use mod_api::{BlockPart, StepOnEvent};

struct Step;
#[mod_api::horizon_part]
impl BlockPart for Step {
    fn step_on(&self, event: &mut StepOnEvent<'_>) {
        assert_eq!(event.dimension, "minecraft:overworld");
        assert_eq!(event.entity.id(), 7);
        assert_eq!(event.entity.epoch().get(), 23);
        assert_eq!(event.kind, "minecraft:player");
        assert_eq!(event.pos, mod_api::BlockPos::new(3, 63, 5));
        assert_eq!(event.body.position, [3.5, 64.0, 5.5]);
        assert!(event.body.living && event.body.shift_key_down);
        event.velocity[0] *= 0.5;
        event.stuck[1] = 0.125;
        event.damage = if event.client_side { 1.0 } else { 2.0 };
    }
}

#[test]
fn wire_loopback_step_on_returns_all_edits_or_none() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    install_counter();
    let index = guest::add_handler(vec![guest::view::<dyn BlockPart>(Arc::new(Step))]);
    for client_side in [true, false] {
        for corrupt in [false, true] {
            let proxy = WasmHandler {
                index,
                module: WasmMod {
                    corrupt,
                    ..Default::default()
                },
            };
            let mut velocity = [1.0, 0.0, -0.5];
            let mut stuck = [0.5; 3];
            let mut event = StepOnEvent {
                dimension: "minecraft:overworld",
                client_side,
                entity: mod_api::EntityRef::new(mod_api::WorldEpoch::new(23), 7),
                kind: "minecraft:player",
                state: mod_api::BlockStateRecord::new(REGISTERED_BLOCK.get().unwrap(), 0).into(),
                pos: mod_api::BlockPos::new(3, 63, 5),
                body: mod_api::SweptEntity::new(
                    Vec3::new(3.5, 64.0, 5.5),
                    Vec3::new(2.5, 64.0, 6.0),
                    Vec3::new(1.0, 0.0, -0.5),
                    false,
                    true,
                    0.0,
                    true,
                ),
                velocity: &mut velocity,
                stuck: &mut stuck,
                damage: 0.0,
            };
            proxy.step_on(&mut event);
            if corrupt {
                assert_eq!(*event.velocity, [1.0, 0.0, -0.5]);
                assert_eq!(*event.stuck, [0.5; 3]);
                assert_eq!(event.damage, 0.0);
            } else {
                assert_eq!(*event.velocity, [0.5, 0.0, -0.5]);
                assert_eq!(*event.stuck, [0.5, 0.125, 0.5]);
                assert_eq!(event.damage, if client_side { 1.0 } else { 2.0 });
            }
        }
    }
}
