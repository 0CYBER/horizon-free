#![cfg(test)]
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::chunk::Chunk;
use mod_api::{BlockPart, Hooks, ModEntry, Registrar, SmokeySourceEvent};
use std::sync::Arc;

/// A block part and nothing else: `smokey_source` is `scope = "block"`, so the mod has no global
/// `Hooks` subscription for it.
struct Smoker;

#[mod_api::horizon_part]
impl BlockPart for Smoker {
    fn smokey_source(
        &self,
        _host: &dyn mod_api::Host,
        _event: &mut SmokeySourceEvent,
    ) -> Option<bool> {
        Some(true)
    }
}

struct Register;

#[mod_api::__subscriptions]
impl Hooks for Register {
    fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let block = r.block_key("minecraft:stone");
        r.block_part(block, Smoker);
    }
}

/// A mod that only attaches a `BlockPart` to its block gets `smokey_source` asked for that block
/// and no other; with no mod the answer is false.
#[test]
#[ignore = "daily"]
fn a_block_part_only_mod_makes_its_block_smoke_the_hive() {
    let mods = vec![ModEntry::new("smoker", Box::new(Register))];
    mod_platform::testing::with_mods(mods.into(), || {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let dirt = registry.default_state("minecraft:dirt").unwrap();
            game.world.set(1, 64, 1, stone).unwrap();
            game.world.set(2, 64, 1, dirt).unwrap();
            assert!(game.mod_smokey_source(1, 64, 1), "the part's block smokes");
            assert!(
                !game.mod_smokey_source(2, 64, 1),
                "another block is not asked"
            );
        });
    });
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(1, 64, 1, stone).unwrap();
            assert!(!game.mod_smokey_source(1, 64, 1), "no mod, no smoke");
        });
    });
}
