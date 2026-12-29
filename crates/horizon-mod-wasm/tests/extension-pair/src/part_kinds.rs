//! A wasm add-on for the native library and a library in its own right.
use mod_api::{PartHolder, PartKind, PartScope, PartTarget, Registrar, ServerHost};
use std::ops::ControlFlow;

#[mod_api::extension]
pub trait Filter: Send + Sync {
    fn apply(&self, host: &mut dyn ServerHost, amount: u32) -> u32;
}

const CHEM: PartKind<dyn Filter> =
    PartKind::new("extension_native:chem", PartScope::BlockEntityType);
const HEAT: PartKind<dyn Filter> = PartKind::new("extension_wasm:heat", PartScope::BlockEntityType);

struct Triple;
impl Filter for Triple {
    fn apply(&self, _: &mut dyn ServerHost, amount: u32) -> u32 {
        amount * 3
    }
}

struct Base;
impl Filter for Base {
    fn apply(&self, _: &mut dyn ServerHost, amount: u32) -> u32 {
        amount + 4
    }
}

pub(super) fn register(r: &mut dyn Registrar) {
    r.attach_part(&CHEM, PartTarget::id("test:chem_box"), Triple);
    r.declare_part_kind(&HEAT);
    r.attach_part(&HEAT, PartTarget::id("test:heat_box"), Base);
}

pub(super) fn filter(host: &mut dyn ServerHost) -> u32 {
    let level = host.level("minecraft:overworld").unwrap();
    let key = host
        .block_entity(level, super::HEAT_BOX)
        .unwrap()
        .kind(host)
        .unwrap();
    let mut total = 2;
    HEAT.visit(host, PartHolder::BlockEntityType(key), |host, filter| {
        total = filter.apply(host, total);
        ControlFlow::Continue(())
    });
    total
}
