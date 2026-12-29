//! Native library and native dependent on the other side of a wasm library.
use mod_api::{
    Hooks, PartHolder, PartKind, PartScope, PartTarget, Registrar, RegistrationContext, ServerHost,
};
use std::ops::ControlFlow;

#[mod_api::extension]
pub trait Filter: Send + Sync {
    fn apply(&self, host: &mut dyn ServerHost, amount: u32) -> u32;
}

const CHEM: PartKind<dyn Filter> =
    PartKind::new("extension_native:chem", PartScope::BlockEntityType);
const HEAT: PartKind<dyn Filter> = PartKind::new("extension_wasm:heat", PartScope::BlockEntityType);

struct Base;
impl Filter for Base {
    fn apply(&self, _: &mut dyn ServerHost, amount: u32) -> u32 {
        amount + 1
    }
}

pub(super) fn register(r: &mut dyn Registrar) {
    r.declare_part_kind(&CHEM);
    r.attach_part(&CHEM, PartTarget::id("test:chem_box"), Base);
}

pub(super) struct AddOn;

#[mod_api::__subscriptions]
impl Hooks for AddOn {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.attach_part(&HEAT, PartTarget::id("test:heat_box"), AddOn);
    }
}

impl Filter for AddOn {
    fn apply(&self, _: &mut dyn ServerHost, amount: u32) -> u32 {
        amount * 5
    }
}

pub(super) fn filter(host: &mut dyn ServerHost) -> u32 {
    let level = host.level("minecraft:overworld").unwrap();
    let key = host
        .block_entity(level, super::CHEM_BOX)
        .unwrap()
        .kind(host)
        .unwrap();
    let mut total = 2;
    CHEM.visit(host, PartHolder::BlockEntityType(key), |host, filter| {
        total = filter.apply(host, total);
        ControlFlow::Continue(())
    });
    total
}

pub(super) fn check_both_directions() {
    mod_api::__private::resolve_parts(
        &Default::default(),
        &Default::default(),
        mod_api::__private::KnownIds {
            block: &|_| false,
            item: &|_| false,
        },
    )
    .unwrap();
    // Native library first adds one, then its wasm add-on triples the amount.
    assert_eq!(super::chat("filter_native"), ["extension_native: 9"]);
    // Wasm library first adds four in its own group, then the native add-on
    // multiplies the amount by five.
    assert_eq!(super::chat("filter_wasm"), ["extension_wasm: 30"]);
    assert!(mod_api::__private::set_mod_enabled("filter_addon", false));
    assert_eq!(super::chat("filter_wasm"), ["extension_wasm: 6"]);
    assert!(mod_api::__private::set_mod_enabled("filter_addon", true));
    assert_eq!(super::chat("filter_wasm"), ["extension_wasm: 30"]);
}
