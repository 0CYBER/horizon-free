//! Minecarts (`AbstractMinecart` with `OldMinecartBehavior`): following
//! rails and slopes, powered and activator rails, coming off the track,
//! riding with the rider's push, pushing by players and other carts,
//! `MinecartItem` placement, `VehicleEntity` breaking, the chest, hopper,
//! furnace and TNT variants, saving, and `AbstractMinecartRenderer`'s old
//! rail-following render with the display block.

use super::{Game, Hit, InteractTarget, Keys, entity::Entity};
use horizon_client::actions::Action;
use horizon_client::entity_rules::EntityRules;
use horizon_client::mobs::seen_grid::SeenGrid;
use horizon_client::{
    containers::BlockEntity,
    items::ItemStack,
    mesher::Vertex,
    mobs::{Species, Who, anim::Poses, riders},
    particles::{ParticleOptions, ParticleType},
    pose::{Dimensions, Pose},
    random_source,
    scoreboard::pushable_by,
    sound_engine::{BLOCKS, CartSound, PlayResult, SoundInstance, Sounds},
};
use horizon_core::{
    geometry::{Aabb, Vec3, trig},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::registry::BlockStateId;
#[cfg(test)]
use std::sync::Arc;

/// With more carts than this the players are not prefiltered (`player_may_meet_a_cart` asks each cart):
/// the walk over every player is the way it was.
const CART_PREFILTER_MAX: usize = 32;

#[cfg(test)]
thread_local! {
    /// A test sets this to push the carts without the prefilter, the reference it is compared with.
    static CART_PREFILTER_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a player standing at `at` could have a cart among the candidates of its box
/// (`SeenGrid::candidates`): a box as wide as the widest a player can have (0.6 blocks at the largest scale
/// of 16 is under 10, so under 5 each side) round the place stands for it, and a cart is a candidate of a box
/// when its column is among those that box's columns hold, which the bigger box's columns include. True when
/// the grid cannot say (a place that is no number, a box over more columns than the grid indexes).
fn player_may_meet_a_cart(cells: &SeenGrid, carts: u32, at: [f64; 3]) -> bool {
    const REACH: f64 = 5.0;
    let wide = Aabb::new(
        Vec3::new(at[0] - REACH, at[1], at[2] - REACH),
        Vec3::new(at[0] + REACH, at[1] + 2.0, at[2] + REACH),
    );
    match cells.admission(wide) {
        None => true,
        Some(columns) => (0..carts).any(|cart| cells.in_columns(cart, columns)),
    }
}

#[path = "minecarts/block_effects.rs"]
mod block_effects;
#[path = "minecarts/cells.rs"]
mod cells;
#[path = "minecarts/fire.rs"]
mod fire;
#[path = "minecarts/hit.rs"]
mod hit;
pub(super) use hit::CartHit;
// The cart state and its pure rules live in horizon-gameplay; the old paths keep working.
pub(in crate::game) use horizon_gameplay::minecarts::*;

include!("minecarts/physics.rs");
include!("minecarts/tick.rs");
include!("minecarts/riding.rs");
include!("minecarts/render.rs");

#[cfg(test)]
#[path = "minecarts/dismount_tests.rs"]
mod dismount_tests;
#[cfg(test)]
#[path = "minecarts/lifetime_tests.rs"]
mod lifetime_tests;
#[cfg(test)]
#[path = "minecarts/minecart_tnt_tests.rs"]
mod minecart_tnt_tests;
#[cfg(test)]
#[path = "minecarts/near_carts.rs"]
mod near_carts;
#[cfg(test)]
#[path = "minecarts/passenger_tick_tests.rs"]
mod passenger_tick_tests;
#[cfg(test)]
#[path = "minecarts/push_walk_tests.rs"]
mod push_walk_tests;
#[path = "minecarts/save_lending.rs"]
mod save_lending;
#[path = "minecarts/section_steps.rs"]
mod section_steps;

#[cfg(test)]
#[path = "minecarts/furnace_fuel_tests.rs"]
mod furnace_fuel_tests;

#[cfg(test)]
#[path = "minecarts/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "minecarts/tnt_impact_tests.rs"]
mod tnt_impact_tests;

#[cfg(test)]
#[path = "minecarts/cart_push_tests.rs"]
mod cart_push_tests;

#[cfg(test)]
#[path = "minecarts/container_drop_tests.rs"]
mod container_drop_tests;

#[cfg(test)]
#[path = "minecarts/rejected_passenger_tests.rs"]
mod rejected_passenger_tests;

#[cfg(test)]
#[path = "minecarts/hook_mutation_regressions.rs"]
mod hook_mutation_regressions;

#[cfg(test)]
#[path = "minecarts/tnt_cart_power_tests.rs"]
mod tnt_cart_power_tests;

#[cfg(test)]
#[path = "minecarts/default_on_rails_tests.rs"]
mod default_on_rails_tests;

#[cfg(test)]
#[path = "minecarts/cart_cost_bench.rs"]
mod cart_cost_bench;

#[cfg(test)]
#[path = "minecarts/minecart_riders_tests.rs"]
mod minecart_riders_tests;

#[cfg(test)]
#[path = "minecarts/rider_fall_tests.rs"]
mod rider_fall_tests;
