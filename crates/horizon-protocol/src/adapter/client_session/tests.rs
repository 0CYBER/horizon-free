use super::*;
use crate::{
    adapter::pinned_ids::{entity_type as entity, item::BARRIER, particle_type},
    entity_data::Particle,
    item::{Slot, Stack, Template, component},
};
use horizon_core::nbt::Tag;

use super::layouts::down;

fn body(id: i32, payload: &[u8]) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(id);
    w.bytes(payload);
    w.data
}

fn in_play() -> ClientSession {
    ClientSession::in_play(ServerVersion::V26_2)
}

include!("tests/versions.rs");
include!("tests/recipes_and_registries.rs");
include!("tests/actions.rs");
include!("tests/equipment.rs");
include!("tests/substitutions.rs");
