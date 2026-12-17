//! `menu_button_click` through the generated host/guest dispatch against the same part called
//! natively: both block-backed (`entity: Some(...)`) and blockless (`entity: None`, with or
//! without optional `pos`) round-trip identically.
use super::*;
use mod_api::{
    ItemStack, MenuButtonClickEvent, MenuPart, ModBlockEntity, ModBlockEntityView,
    item::menu::MenuButtonClickContext,
};

struct World;
impl mod_api::Host for World {}
mod_api::impl_host_areas!(World);
impl mod_api::ServerHost for World {}
mod_api::impl_server_host_areas!(World);

struct ButtonPart;
#[mod_api::horizon_part]
impl MenuPart for ButtonPart {
    fn menu_button_click(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut MenuButtonClickEvent<'_>,
    ) {
        if let Some(entity) = event.entity.as_mut() {
            entity.data.push(event.context.id);
        }
        let count = match (event.context.pos, event.entity.is_some()) {
            (Some(_), true) => 1,
            (Some(_), false) => 2,
            (None, false) => 3,
            (None, true) => 4,
        };
        *event.carried = Some(ItemStack::new(super::prepared_equip::helmet(), count).unwrap());
    }
}

#[test]
fn menu_button_click_optional_entity_and_pos_round_trip_through_wire() {
    install_counter();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let proxy = WasmHandler {
        index: guest::add_handler(vec![guest::view::<dyn MenuPart>(std::sync::Arc::new(
            ButtonPart,
        ))]),
        module: WasmMod {
            group: 0,
            subscribed: &[],
            listeners: &[],
            corrupt: false,
        },
    };

    // Block-backed menu: entity is Some, pos is Some.
    let ctx_block = MenuButtonClickContext::new(77, 11, Some([1, 64, 2]), 5);
    let mut native_entity = ModBlockEntity::new("test:machine".into(), Default::default());
    let mut wasm_entity = ModBlockEntity::new("test:machine".into(), Default::default());
    let mut native_carried = None;
    let mut wasm_carried = None;
    ButtonPart.menu_button_click(
        &mut World,
        &mut MenuButtonClickEvent {
            menu: "test:machine_menu",
            context: &ctx_block,
            entity: Some(ModBlockEntityView::new(&mut native_entity)),
            carried: &mut native_carried,
        },
    );
    proxy.menu_button_click(
        &mut World,
        &mut MenuButtonClickEvent {
            menu: "test:machine_menu",
            context: &ctx_block,
            entity: Some(ModBlockEntityView::new(&mut wasm_entity)),
            carried: &mut wasm_carried,
        },
    );
    assert_eq!(wasm_entity.data, native_entity.data);
    assert_eq!(wasm_entity.data, [5]);
    assert_eq!(wasm_carried, native_carried);
    assert_eq!(wasm_carried.as_ref().map(|s| s.count()), Some(1));

    // Blockless menu with no pos and with optional pos: entity stays None in both cases.
    for (pos, expected_count) in [(None, 3), (Some([3, 65, 4]), 2)] {
        let ctx = MenuButtonClickContext::new(77, 11, pos, 2);
        let mut native_carried = None;
        let mut wasm_carried = None;
        ButtonPart.menu_button_click(
            &mut World,
            &mut MenuButtonClickEvent {
                menu: "test:portable",
                context: &ctx,
                entity: None,
                carried: &mut native_carried,
            },
        );
        proxy.menu_button_click(
            &mut World,
            &mut MenuButtonClickEvent {
                menu: "test:portable",
                context: &ctx,
                entity: None,
                carried: &mut wasm_carried,
            },
        );
        assert_eq!(wasm_carried, native_carried);
        assert_eq!(
            wasm_carried.as_ref().map(|s| s.count()),
            Some(expected_count)
        );
    }
}
