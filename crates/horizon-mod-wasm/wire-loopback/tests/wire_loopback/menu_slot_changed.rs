//! `menu_slot_changed` through the generated host/guest dispatch against the same part called
//! natively: batched `MenuSlotChange` entries and `MenuSlotContext` cross in, and collected
//! `MenuSlotWrite` outputs cross back identically.
use super::*;
use mod_api::{
    ItemStack, MenuContainer, MenuPart, MenuSlotChange, MenuSlotChangedEvent, MenuSlotContext,
    MenuSlotWrite,
};

struct ReadWorld;
impl mod_api::Host for ReadWorld {}
mod_api::impl_host_areas!(ReadWorld);

struct Processor;
#[mod_api::horizon_part]
impl MenuPart for Processor {
    fn menu_slot_changed(&self, _: &dyn mod_api::Host, event: &mut MenuSlotChangedEvent<'_>) {
        if event.menu != "test:processor" {
            return;
        }
        let total: u32 = event
            .changes
            .iter()
            .filter_map(|c| c.after.as_ref().map(ItemStack::count))
            .sum();
        if total > 0
            && let Some(stack) = event.context.slot(MenuContainer::Main, 0)
        {
            event.writes.push(MenuSlotWrite::new(
                2,
                Some(ItemStack::new(stack.item(), total).unwrap()),
            ));
        } else {
            event.writes.push(MenuSlotWrite::new(2, None));
        }
    }
}

#[test]
fn menu_slot_changed_writes_match_native_through_the_wire() {
    install_counter();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let proxy = WasmHandler {
        index: guest::add_handler(vec![guest::view::<dyn MenuPart>(Arc::new(Processor))]),
        module: WasmMod {
            group: 0,
            subscribed: &[],
            listeners: &[],
            corrupt: false,
        },
    };
    let key = super::prepared_equip::helmet();
    let three = ItemStack::new(key, 3).unwrap();
    let one = ItemStack::new(key, 1).unwrap();
    let changes = vec![
        MenuSlotChange::new(0, None, Some(three.clone())),
        MenuSlotChange::new(1, Some(one), None),
    ];
    let context = MenuSlotContext::new(Some(42), None, vec![vec![Some(three.clone()), None, None]]);
    let ask = |part: &dyn MenuPart, menu: &str| {
        let mut writes = Vec::new();
        let mut event = MenuSlotChangedEvent {
            menu,
            changes: &changes,
            context: &context,
            writes: &mut writes,
        };
        part.menu_slot_changed(&ReadWorld, &mut event);
        writes
    };
    for menu in ["test:processor", "test:other"] {
        let (wasm, direct) = (ask(&proxy, menu), ask(&Processor, menu));
        assert_eq!(wasm, direct, "menu={menu}");
    }
    assert_eq!(
        ask(&Processor, "test:processor"),
        vec![MenuSlotWrite::new(2, Some(three))]
    );
}
