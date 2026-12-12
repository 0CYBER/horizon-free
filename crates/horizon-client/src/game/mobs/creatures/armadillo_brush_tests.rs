//! A player's brush on an armadillo rolls `minecraft:brush/armadillo`
//! through `dropFromEntityInteractLootTable` (`ENTITY_INTERACT`): the
//! armadillo as TARGET_ENTITY and the brushing player as
//! INTERACTING_ENTITY, with no THIS_ENTITY and no ORIGIN.
use crate::game::{Game, InteractTarget, Screen};
use horizon_client::{chunk::Chunk, items::ItemStack, mobs::Mob, motion::PlayerMotion};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// A survival player at (0.5, 64, 0.5) in an empty chunk.
fn fixture(test: impl FnOnce(&mut Game<'_>)) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.screen = Screen::Playing;
        game.selected = 0;
        game.set_mode_id(0);
        test(game);
    });
}

/// The interact table: an entry per slot, plus the unconditional scute.
fn brush_tables() -> Arc<horizon_world::loot::LootTables> {
    let root = std::env::temp_dir().join(format!("player-brush-loot-{}", std::process::id()));
    let dir = root.join("data/minecraft/loot_table/brush");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("armadillo.json"),
        r#"{"pools":[
            {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald",
                "condition":{"type":"minecraft:entity_properties","entity":"target_entity","predicate":{
                    "minecraft:entity_type":"minecraft:armadillo"}}}]},
            {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond",
                "condition":{"type":"minecraft:entity_properties","entity":"interacting_entity","predicate":{
                    "minecraft:entity_type":"minecraft:player"}}}]},
            {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
                "condition":{"type":"minecraft:entity_properties","entity":"this","predicate":{
                    "minecraft:entity_type":"minecraft:armadillo"}}}]},
            {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:armadillo_scute"}]}
        ]}"#,
    )
    .unwrap();
    let tables =
        horizon_world::loot::shared_tables(&root, &horizon_world::loot::PackOverlay::NONE).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    tables
}

/// `Armadillo.mobInteract` with a brush: both `ENTITY_INTERACT` slots
/// bind (the armadillo and the player), `this` does not, the
/// unconditional scute still drops, and the brush loses 16.
#[test]
#[ignore = "daily"]
fn a_player_brush_binds_target_and_interacting_entities() {
    fixture(|game| {
        let mut items = game.items().clone();
        items.set_loot_tables(brush_tables());
        game.server_items = Some(Arc::new(items));
        let kind = game
            .res
            .mob_types()
            .get("minecraft:armadillo")
            .unwrap()
            .clone();
        let mut armadillo = Mob::new(77, kind, Vec3::new(2.5, 64.0, 2.5), 0.0);
        armadillo.no_ai = true;
        game.mobs.push(armadillo);
        game.inventory[0] = Some(ItemStack::new("minecraft:brush", 1));
        assert!(
            game.interact_mob(Some(InteractTarget {
                id: 77,
                location: [0.0, 0.0, 0.0],
            }))
            .unwrap()
        );
        let drops: Vec<&str> = game.dropped.iter().map(|d| &*d.stack.item).collect();
        assert_eq!(
            drops,
            [
                "minecraft:emerald",
                "minecraft:diamond",
                "minecraft:armadillo_scute"
            ],
            "target_entity and interacting_entity entries drop; the this entry fails"
        );
        assert_eq!(
            game.inventory[0].as_ref().map(|s| s.damage),
            Some(16),
            "the held brush loses its 16"
        );
    });
}
