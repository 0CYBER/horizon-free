//! `ServerGamePacketListenerImpl.handlePlayerPositionChange` exempts a player from
//! `clientIsFloating` by `Abilities.mayfly`, whatever the game mode: a survival player a mod lets
//! fly hovers without being kicked for flying.
use super::ground_claim_tests::air_only;
use super::*;
use horizon_world::{
    block_collision::BlockCollisionRegistry, collision::CachedCollisionRegistry,
    registry::BlockStateId,
};
use std::sync::Arc;

#[test]
fn a_survival_guest_that_may_fly_is_not_floating() {
    let (registry, table) = air_only();
    let cached = CachedCollisionRegistry::from_nbt(&table, &registry).unwrap();
    let collision = BlockCollisionRegistry::new(Arc::new(cached)).unwrap();
    let mut world = World::new(BlockStateId(0), 0);
    for x in -1..=0 {
        for z in -1..=0 {
            world
                .chunks
                .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
        }
    }
    let (mut next_entity, border) = (2, crate::worldborder::WorldBorder::default());
    for may_fly in [false, true] {
        let (mut hub, _rx) = hub_with_a_guest();
        hub.guests.update(0, |g| {
            g.position = [0.5, 64.0, 0.5];
            g.abilities.may_fly = may_fly;
        });
        assert!(!hub.guests[0].creative(), "a survival guest");
        let ctx = TickCtx {
            sea_level: 63,
            world: &mut world,
            entities: &[],
            next_entity: &mut next_entity,
            spawn: [0.5, 64.0, 0.5],
            spawn_angle: [0.0; 2],
            spawn_dimension: "minecraft:overworld",
            difficulty: 2,
            difficulty_locked: false,
            clock_rate: 1.0,
            tick_rate: 20.0,
            tick_frozen: false,
            tick_steps: Default::default(),
            collision: Some(&collision),
            border: &border,
            streaming: None,
        };
        // Hovering in air: no step up, nothing to stand on, nothing around.
        let mut events = Vec::new();
        hub.position_change(
            0,
            [0.5, 64.0, 0.5],
            (0.0, 0.0),
            0,
            (true, true),
            Hearing::Heard,
            &ctx,
            &mut events,
        );
        assert_eq!(
            hub.guests[0].client_is_floating, !may_fly,
            "may_fly {may_fly}: floating only without mayfly"
        );
    }
}
