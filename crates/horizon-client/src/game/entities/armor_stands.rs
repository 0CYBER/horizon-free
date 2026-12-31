//! Armor stands: `ArmorStandItem.useOn` placement (snapped to 45 degrees),
//! falling, `interactAt` equipment swaps by clicked height, the two-hit break
//! of `hurtServer` (creative breaks at once), and `ArmorStandRenderer` with
//! the default pose, the hit wobble and humanoid armor layers.
use super::entity::Entity;
use super::{Game, InteractTarget};
use horizon_assets::resource_source::ResourceSource;
use horizon_client::{
    Result,
    cit::{Hand, Kind, Rule},
    cit_armor,
    entities::ArmorStand,
    items::ItemStack,
    mesher::Vertex,
    mobs::{Mob, Part, Species, Who, anim::Poses, skin::Retained},
    trims::{TrimOverride, TrimRegistry, TrimTexture},
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::attributes::{Modifier, Operation};
use mod_api::HiddenParts;
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    sync::Arc,
};
pub(super) const TYPE_ID: &str = "minecraft:armor_stand";
/// `ArmorStand.handleEntityEvent` 32: a first hit, which wobbles the stand and
/// plays its hit sound on each client.
pub(super) const ARMOR_STAND_HIT_EVENT: i8 = 32;

include!("armor_stands/combat.rs");
include!("armor_stands/equipment.rs");
include!("armor_stands/render.rs");
include!("armor_stands/tick.rs");

#[cfg(test)]
#[path = "armor_stands/burn_drop_tests.rs"]
mod burn_drop_tests;
#[cfg(test)]
#[path = "armor_stands/death_time_tests.rs"]
mod death_time_tests;
#[cfg(test)]
#[path = "armor_stands/hit_event_tests.rs"]
mod hit_event_tests;
#[cfg(test)]
#[path = "armor_stands/living_counters_tests.rs"]
mod living_counters_tests;
#[cfg(test)]
#[path = "armor_stands/mount_body_armor_tests.rs"]
mod mount_body_armor_tests;
#[cfg(test)]
#[path = "armor_stands/swap_tests.rs"]
mod swap_tests;

#[cfg(test)]
#[path = "armor_stands/dismount_tests.rs"]
mod dismount_tests;

#[cfg(test)]
#[path = "armor_stands/riding_tests.rs"]
mod riding_tests;

#[cfg(test)]
#[path = "armor_stands/glow_tests.rs"]
mod glow_tests;

#[cfg(test)]
#[path = "armor_stands/worn_move_tests.rs"]
mod worn_move_tests;

#[cfg(test)]
#[path = "armor_stands/death_loot_tests.rs"]
mod death_loot_tests;
#[cfg(test)]
#[path = "armor_stands/layer_color_tests.rs"]
mod layer_color_tests;
#[cfg(test)]
#[path = "armor_stands/postbaseline_lodestone_controls.rs"]
mod postbaseline_lodestone_controls;
#[cfg(test)]
#[path = "armor_stands/pumpkin_equippable_use_tests.rs"]
mod pumpkin_equippable_use_tests;
#[cfg(test)]
#[path = "armor_stands/push_tests.rs"]
mod push_tests;
#[cfg(test)]
#[path = "armor_stands/stack_equip_tests.rs"]
mod stack_equip_tests;
#[cfg(test)]
#[path = "armor_stands/stand_lodestone_inventory_tick_tests.rs"]
mod stand_lodestone_inventory_tick_tests;
#[cfg(test)]
#[path = "armor_stands/stand_shulker_join_order_tests.rs"]
mod stand_shulker_join_order_tests;
#[cfg(test)]
#[path = "armor_stands/stand_stuck_tests.rs"]
mod stand_stuck_tests;
#[cfg(test)]
#[path = "armor_stands/stand_water_fall_tests.rs"]
mod stand_water_fall_tests;
#[cfg(test)]
#[path = "armor_stands/worn_equipment_tests.rs"]
mod worn_equipment_tests;

#[cfg(test)]
fn loaded_stand_game<'a>(
    resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
) -> crate::game::Game<'a> {
    use horizon_client::motion::PlayerMotion;

    let mut game = crate::game::game_tests::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(14.5, 200.0, 14.5)).unwrap());
    game.block_ticks
        .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    game
}
