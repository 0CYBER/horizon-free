//! An older client's stonecutter button is refused while its input is one the client is shown as a
//! stand-in: the client lists the recipes of the item it is shown, the game those of the item that is
//! there, so the button would pick another recipe than the one shown. The input is read when the
//! button is applied, so a swap the client made just before its click counts, whatever the client
//! was last sent.
use super::{GuestStation, StationKind};
use horizon_client::{
    items::ItemStack,
    menu::{Kind, Menu},
};
use horizon_protocol::adapter::ServerVersion;

fn station(kind: Kind, station: StationKind) -> GuestStation {
    GuestStation {
        window: 1,
        state: 0,
        kind: station,
        pos: [0, 64, 0],
        menu: Box::new(Menu::new(kind)),
        sent: Vec::new(),
        sent_carried: None,
        sent_data: Vec::new(),
        last_sound: u64::MAX,
    }
}

/// Pinned (26.4) item ids: oak planks the older clients have, poplar planks (new in 26.3) they are
/// shown as birch.
fn id(item: &std::sync::Arc<str>) -> i32 {
    match &**item {
        "minecraft:oak_planks" => 75,
        "minecraft:poplar_planks" => 84,
        other => panic!("{other}"),
    }
}

#[test]
fn a_stonecutter_button_is_judged_by_the_input_swapped_in_before_it() {
    let older = Some(ServerVersion::V1_21_8);
    let mut s = station(Kind::Stonecutter, StationKind::Stonecutter);
    s.menu
        .load_slot(0, Some(ItemStack::new("minecraft:oak_planks", 1)));
    assert!(!s.stonecutter_input_is_stand_in(older, id));
    // The client swaps poplar planks in and clicks before the new contents reach it.
    s.menu
        .load_slot(0, Some(ItemStack::new("minecraft:poplar_planks", 1)));
    assert!(s.stonecutter_input_is_stand_in(older, id));
    // A 26.4 client is shown poplar planks as themselves.
    assert!(!s.stonecutter_input_is_stand_in(None, id));
    s.menu.load_slot(0, None);
    assert!(!s.stonecutter_input_is_stand_in(older, id));
    // Another station's buttons are no stonecutter's.
    let mut loom = station(Kind::Loom, StationKind::Loom);
    loom.menu
        .load_slot(0, Some(ItemStack::new("minecraft:poplar_planks", 1)));
    assert!(!loom.stonecutter_input_is_stand_in(older, id));
}
