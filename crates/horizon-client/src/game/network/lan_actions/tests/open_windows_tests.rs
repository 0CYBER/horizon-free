//! `open_windows`, the list behind `guest_window_open` (a window-0 click or
//! recipe behind another window is ignored) and `guest_close_menus_and_tell`:
//! each of the windows a guest can have open counts, on plain host state with no
//! prepared resources.

use super::super::super::{
    lan_menus::GuestMenus, lan_mount_menu::GuestMount, lan_stations::GuestLectern,
    lan_stations::GuestStation, lan_trading::GuestMerchant,
};
use super::super::GuestPlay;
use super::open_windows;
use horizon_client::menu::{Kind, Menu};

#[test]
fn every_kind_of_window_counts_as_open() {
    assert_eq!(open_windows(None, None, None), Vec::<i32>::new());
    assert_eq!(
        open_windows(None, Some(&GuestMenus::default()), Some(&GuestPlay::default())),
        Vec::<i32>::new(),
        "nothing open"
    );
    // The hub's container, vehicle or mod menu.
    assert_eq!(open_windows(Some(3), None, None), [3]);
    // A crafting table, with no `GuestPlay` entry: its owner lives in `GuestMenus`.
    let mut table = GuestMenus::default();
    *table.crafting.table = Some((4, 0, Box::new(Menu::new(Kind::Crafting)), [0, 64, 0]));
    assert_eq!(open_windows(None, Some(&table), None), [4]);
    let mut station = GuestMenus::default();
    *station.station = Some(GuestStation::open_for_test(5));
    assert_eq!(open_windows(None, Some(&station), None), [5]);
    let lectern = GuestPlay {
        lectern: Some(GuestLectern::open_for_test(6)),
        ..GuestPlay::default()
    };
    assert_eq!(open_windows(None, None, Some(&lectern)), [6]);
    let trade = GuestPlay {
        merchant: Some(GuestMerchant::open_for_test(7)),
        ..GuestPlay::default()
    };
    assert_eq!(open_windows(None, None, Some(&trade)), [7]);
    let mount = GuestPlay {
        mount_window: Some(GuestMount::open_for_test(8, 40)),
        ..GuestPlay::default()
    };
    assert_eq!(open_windows(None, None, Some(&mount)), [8]);
}
