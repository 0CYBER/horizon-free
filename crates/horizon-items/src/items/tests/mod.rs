use horizon_core::nbt::Tag;
use horizon_world::loot::{LootPlace, with_native_loot_place};

mod enchant_select_tests {
    include!("../../enchant_select_tests.rs");
}
use super::*;
use horizon_core::random::LegacyRandom;
use serde_json::json;

fn empty_loot_inputs() -> (Items, horizon_world::chunk::BlockProperties) {
    (
        Items::for_tests(HashMap::new()),
        horizon_world::chunk::BlockProperties::new(),
    )
}

include!("loader_tests.rs");
include!("loot_context_tests.rs");
include!("loot_modifiers_tests.rs");
