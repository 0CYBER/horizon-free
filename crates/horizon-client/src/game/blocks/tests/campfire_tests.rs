//! Campfire food placement's gate and criterion: `CampfireBlock.useItemOn`
//! reached through `ServerPlayerGameMode.useItemOn`, which skips the block
//! while sneaking with something in hand and then triggers
//! ITEM_USED_ON_BLOCK for the use it consumed.
use crate::game::game_tests::tests::server_game;
use crate::game::*;
use horizon_client::{
    advancements::{Advancement, Criterion, Rewards, Tree},
    held::Source,
    items::ItemStack,
    motion::PlayerMotion,
};
use horizon_core::geometry::Vec3;
use horizon_world::lazy_json::LazyJson;
use std::sync::Arc;
use winit::keyboard::KeyCode;

/// A server game with a campfire at `pos` (its block entity too) and beef in
/// the main hand, the click forced onto that block.
fn campfire_game<'a>(pos: [i32; 3], resources: &'a mut Option<Arc<Resources>>) -> Game<'a> {
    let mut game = server_game(resources);
    // A local player, not a dedicated server's silent world: criteria and
    // statistics apply to them.
    game.options.dedicated = None;
    let state = game
        .pack
        .assets
        .registry
        .default_state("minecraft:campfire")
        .unwrap();
    game.world.set(pos[0], pos[1], pos[2], state).unwrap();
    game.world.block_entities.insert(
        (pos[0], pos[1], pos[2]),
        BlockEntity::Campfire(Box::default()),
    );
    let mut player = PlayerMotion::new(
        game.motion,
        Vec3::new(
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]),
            f64::from(pos[2]) + 2.5,
        ),
    )
    .unwrap();
    // `Player.canEat`: hungry, so the beef's own use can start.
    player.health.food.food = 6;
    game.player = Some(player);
    game.creative = false;
    *game.held_mut() = Some(ItemStack::new("minecraft:beef", 4));
    game.forced_hit = Some(Hit {
        pos,
        inside: false,
        face: [0, 1, 0],
        point: [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 1.0,
            f64::from(pos[2]) + 0.5,
        ],
    });
    game
}

/// `CampfireBlockEntity.cookTick`: a finished item whose result the level
/// does not enable (`ItemStack.isItemEnabled`) is neither dropped nor
/// cleared — it stays cooking. Enabling the result's required feature
/// lets the next tick drop it.
#[test]
#[ignore = "daily"]
fn a_result_its_level_does_not_enable_stays_cooking() {
    const POS: [i32; 3] = [2, 4, 3];
    let mut resources = None;
    let mut game = campfire_game(POS, &mut resources);
    let mut items = game.items().clone();
    Arc::make_mut(&mut items.items)
        .get_mut("minecraft:cooked_beef")
        .unwrap()
        .required_features = vec!["minecraft:redstone_experiments".into()];
    game.server_items = Some(Arc::new(items));
    game.level.enabled_features = ["minecraft:vanilla".to_string()].into();
    if let Some(BlockEntity::Campfire(c)) =
        game.world.block_entities.get_mut(&(POS[0], POS[1], POS[2]))
    {
        c.items[0] = Some(ItemStack::new("minecraft:beef", 1));
        c.total[0] = 600;
        c.progress[0] = 599;
    } else {
        panic!("no campfire block entity at {POS:?}");
    }
    game.tick_campfire((POS[0], POS[1], POS[2])).unwrap();
    assert_eq!(slots(&game, POS), 1, "the beef is still cooking");
    assert_eq!(game.dropped.len(), 0, "nothing dropped");
    game.level.enabled_features = [
        "minecraft:vanilla".to_string(),
        "minecraft:redstone_experiments".to_string(),
    ]
    .into();
    game.tick_campfire((POS[0], POS[1], POS[2])).unwrap();
    assert_eq!(slots(&game, POS), 0, "the beef left the fire");
    assert_eq!(game.dropped.len(), 1);
    assert_eq!(
        game.dropped[0].stack,
        ItemStack::new("minecraft:cooked_beef", 1)
    );
}

/// The campfire's four cooking slots.
fn slots(game: &Game<'_>, pos: [i32; 3]) -> usize {
    match game.world.block_entities.get(&(pos[0], pos[1], pos[2])) {
        Some(BlockEntity::Campfire(c)) => c.items.iter().filter(|i| i.is_some()).count(),
        _ => panic!("no campfire block entity at {pos:?}"),
    }
}

/// `ServerPlayerGameMode.useItemOn`: with something in hand, sneaking skips
/// `state.useItemOn` entirely (`suppressUsingBlock`), so the beef is neither
/// placed nor consumed; the item's own use, eating, starts instead. Without
/// the sneak the campfire takes the beef, and the use it consumed triggers
/// ITEM_USED_ON_BLOCK with the stack before the use.
#[test]
#[ignore = "daily"]
fn a_sneak_keeps_the_food_and_placing_it_fires_item_used_on_block() {
    const POS: [i32; 3] = [2, 4, 3];
    let mut resources = None;
    let mut game = campfire_game(POS, &mut resources);
    // The tree a data pack with one `item_used_on_block` criterion on this
    // campfire would be indexed into.
    let mut tree = Tree::default();
    tree.list.push(Advancement {
        id: "horizon:test/campfire".into(),
        parent: None,
        display: None,
        criteria: vec![Criterion {
            name: "food".into(),
            trigger: "minecraft:item_used_on_block".into(),
            conditions: LazyJson::from(serde_json::json!({
                "location": {
                    "type": "minecraft:location_check",
                    "predicate": {"block": {"blocks": "minecraft:campfire"}}
                }
            })),
        }],
        requirements: vec![vec!["food".into()]],
        rewards: Rewards::default(),
    });
    tree.by_id.insert("horizon:test/campfire".into(), 0);
    tree.by_trigger
        .insert("minecraft:item_used_on_block".into(), vec![(0, 0)]);
    game.adv.tree = Arc::new(tree);
    let hit = game.forced_hit.unwrap();
    game.keys.press(KeyCode::ShiftLeft, Source::Keyboard);
    assert!(game.use_hand(Some(&hit)).unwrap());
    assert_eq!(slots(&game, POS), 0, "the sneak put no beef on the fire");
    assert_eq!(game.held().unwrap().count, 4, "the beef stayed in hand");
    assert!(game.using.is_some(), "the beef is being eaten");
    assert!(
        !game.adv.progress.has("horizon:test/campfire", "food"),
        "the skipped block use triggers nothing"
    );
    // Stop eating, let go of the sneak: the same click now feeds the fire.
    game.using = None;
    game.keys.release(&KeyCode::ShiftLeft, Source::Keyboard);
    assert!(game.use_hand(Some(&hit)).unwrap());
    assert_eq!(slots(&game, POS), 1, "the beef went on the fire");
    assert_eq!(game.held().unwrap().count, 3, "one beef was used");
    assert!(game.using.is_none(), "the click was consumed");
    assert!(
        game.adv.progress.has("horizon:test/campfire", "food"),
        "the placed food fired item_used_on_block"
    );
}

/// Pouring a water bucket on a lit campfire puts it out
/// (`CampfireBlock.placeLiquid`) and draws the twenty douse puffs of
/// `CampfireBlock.douse` on this (the pouring player's) client:
/// `makeParticles` with `smoking = true`, cosy smoke and plain smoke alike.
#[test]
#[ignore = "daily"]
fn pouring_water_on_a_lit_campfire_draws_the_douse_puffs() {
    use horizon_client::particles::ParticleType;
    const POS: [i32; 3] = [2, 4, 3];
    let mut resources = None;
    let mut game = campfire_game(POS, &mut resources);
    *game.held_mut() = Some(ItemStack::new("minecraft:water_bucket", 1));
    game.particles.particle_level = 0;
    game.particles.camera = [
        f64::from(POS[0]) + 0.5,
        f64::from(POS[1]) + 1.0,
        f64::from(POS[2]) + 0.5,
    ];
    game.particles.created_requests = Some(Vec::new());
    let hit = game.forced_hit.unwrap();
    assert!(game.use_hand(Some(&hit)).unwrap(), "the bucket emptied");
    let state = game
        .pack
        .assets
        .registry
        .state(game.world.block(POS[0], POS[1], POS[2]))
        .unwrap();
    assert_eq!(&*state.name, "minecraft:campfire");
    assert_eq!(
        state.properties.get("waterlogged").map(String::as_str),
        Some("true"),
        "waterlogged"
    );
    assert_eq!(
        state.properties.get("lit").map(String::as_str),
        Some("false"),
        "put out"
    );
    let made = game.particles.created_requests.take().unwrap();
    let count = |ty| made.iter().filter(|(o, ..)| o.ty == ty).count();
    assert_eq!(count(ParticleType::CampfireCosySmoke), 20, "cosy puffs");
    assert_eq!(count(ParticleType::Smoke), 20, "plain puffs");
}

/// A lit campfire that is already waterlogged (set by hand): vanilla's
/// `placeLiquid` requires `!waterlogged`, so pouring water puts nothing
/// out and draws no douse puffs; the campfire stays lit.
#[test]
#[ignore = "daily"]
fn pouring_water_on_a_lit_waterlogged_campfire_draws_no_douse_puffs() {
    use horizon_client::particles::ParticleType;
    const POS: [i32; 3] = [2, 4, 3];
    let mut resources = None;
    let mut game = campfire_game(POS, &mut resources);
    let registry = &game.pack.assets.registry;
    let mut variant = registry
        .state(registry.default_state("minecraft:campfire").unwrap())
        .unwrap()
        .clone();
    variant
        .properties
        .insert("waterlogged".into(), "true".into());
    let waterlogged_lit = registry.resolve(&variant).unwrap();
    game.world
        .set(POS[0], POS[1], POS[2], waterlogged_lit)
        .unwrap();
    assert_eq!(
        game.lit_campfire_signal(POS),
        None,
        "a waterlogged campfire is no douse target"
    );
    *game.held_mut() = Some(ItemStack::new("minecraft:water_bucket", 1));
    game.particles.particle_level = 0;
    game.particles.camera = [
        f64::from(POS[0]) + 0.5,
        f64::from(POS[1]) + 1.0,
        f64::from(POS[2]) + 0.5,
    ];
    game.particles.created_requests = Some(Vec::new());
    let hit = game.forced_hit.unwrap();
    assert!(game.use_hand(Some(&hit)).unwrap(), "the bucket emptied");
    let state = game
        .pack
        .assets
        .registry
        .state(game.world.block(POS[0], POS[1], POS[2]))
        .unwrap();
    assert_eq!(
        state.properties.get("lit").map(String::as_str),
        Some("true"),
        "still lit"
    );
    assert_eq!(
        state.properties.get("waterlogged").map(String::as_str),
        Some("true"),
        "still waterlogged"
    );
    let made = game.particles.created_requests.take().unwrap();
    let count = |ty| made.iter().filter(|(o, ..)| o.ty == ty).count();
    assert_eq!(count(ParticleType::CampfireCosySmoke), 0, "cosy puffs");
    assert_eq!(count(ParticleType::Smoke), 0, "plain puffs");
}
