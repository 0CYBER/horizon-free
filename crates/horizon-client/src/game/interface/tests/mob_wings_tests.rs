//! `HumanoidMobRenderer` adds a `WingsLayer` (#20908): a zombie, skeleton or
//! piglin wearing an elytra draws its folded wings, on the baby elytra model
//! while it is a baby, with the armour glint when the elytra is enchanted.
//! `VillagerRenderer` has no `WingsLayer`, so a villager draws none.
//! Prepared resources only.
use super::Game;
use crate::game::{
    Audio, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
};
use horizon_client::{
    items::ItemStack,
    mobs::{Mob, render::ARMOR_GLINT},
};
use horizon_client_render::render_geometry::Vertex;
use horizon_core::geometry::Vec3;
use horizon_items::equipment::CHEST;

fn client_game() -> Game<'static> {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        ExecutionRole::Client,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = ExecutionRole::Client;
    let resources = Box::leak(Box::new(loaded.resources));
    Game::new(
        resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap()
}

/// A mob of `id` at the origin wearing `chest` in its chest slot.
fn wearing(game: &Game<'_>, id: &str, chest: Option<ItemStack>) -> Mob {
    let kind = game.res.mob_types().get(id).expect(id).clone();
    let mut mob = Mob::new(1, kind, Vec3::ZERO, 0.0);
    mob.extra.set_slot_stack(CHEST, chest);
    mob
}

/// The vertices `WingsLayer` adds for `mob`, seen from 5 blocks south.
fn wings(game: &Game<'_>, mob: &Mob) -> Vec<Vertex> {
    let mut out = Vec::new();
    let camera = glam::DVec3::new(0.0, 1.0, 5.0);
    game.humanoid_mob_wings_geometry(mob, camera, 1.0, 0xF0_00F0, &mut out);
    out
}

/// The height of the drawn wings, in blocks.
fn height(vertices: &[Vertex]) -> f32 {
    let ys = vertices.iter().map(|v| v.pos[1]);
    ys.clone().fold(f32::MIN, f32::max) - ys.fold(f32::MAX, f32::min)
}

#[test]
#[ignore = "daily"]
fn humanoid_mobs_draw_the_elytra_they_wear() {
    let game = client_game();
    let elytra = || Some(ItemStack::new("minecraft:elytra", 1));
    for id in [
        "minecraft:zombie",
        "minecraft:husk",
        "minecraft:drowned",
        "minecraft:zombie_villager",
        "minecraft:skeleton",
        "minecraft:stray",
        "minecraft:wither_skeleton",
        "minecraft:bogged",
        "minecraft:piglin",
        "minecraft:piglin_brute",
        "minecraft:zombified_piglin",
    ] {
        let drawn = wings(&game, &wearing(&game, id, elytra()));
        assert!(!drawn.is_empty(), "{id} draws its elytra");
        assert!(
            drawn.iter().all(|v| v.layer != ARMOR_GLINT),
            "{id}: a plain elytra has no glint"
        );
    }
    // Nothing or a chestplate in the chest slot: no wings layer.
    let zombie = wearing(&game, "minecraft:zombie", None);
    assert!(wings(&game, &zombie).is_empty());
    let plate = Some(ItemStack::new("minecraft:iron_chestplate", 1));
    assert!(wings(&game, &wearing(&game, "minecraft:zombie", plate)).is_empty());
    // VillagerRenderer adds no WingsLayer.
    let villager = wearing(&game, "minecraft:villager", elytra());
    assert!(wings(&game, &villager).is_empty());

    // A baby draws the half-size baby elytra model.
    let adult = wings(&game, &wearing(&game, "minecraft:zombie", elytra()));
    let mut baby = wearing(&game, "minecraft:zombie", elytra());
    baby.extra.age = -24000;
    assert!(baby.is_baby());
    let small = wings(&game, &baby);
    assert!(!small.is_empty());
    let ratio = height(&small) / height(&adult);
    assert!(
        (ratio - 0.5).abs() < 0.01,
        "baby wings are half size: {ratio}"
    );

    // An enchanted elytra draws the armour glint over the wings.
    let mut enchanted = ItemStack::new("minecraft:elytra", 1);
    enchanted.enchant("minecraft:unbreaking", 1);
    let glinting = wings(
        &game,
        &wearing(&game, "minecraft:skeleton", Some(enchanted)),
    );
    assert!(glinting.iter().any(|v| v.layer == ARMOR_GLINT));
}
