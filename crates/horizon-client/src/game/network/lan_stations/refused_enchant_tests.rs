//! A refused guest turn rolls a whole enchant back: `lan_enchant` runs its
//! XP debit/trigger turn first, and when that turn cannot start (the guest is
//! already active in a nested one) the item must not be replaced, lapis must
//! not be debited, the guest's XP seed must not be redrawn, and the offers
//! must not be refreshed.
use super::{GuestStation, StationKind};
use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::{
    items::ItemStack,
    menu::{Kind, Menu},
};

#[test]
#[ignore = "daily"]
fn a_refused_guest_turn_rolls_back_the_whole_enchant() {
    with_guests(|game| {
        let gi = game
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .position(|g| g.conn == 12)
            .unwrap();
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| {
                guest.xp_seed = 1234;
                guest.xp_level = 30;
            });
        let mut menu = Box::new(Menu::new(Kind::Enchanting));
        menu.load_slot(0, Some(ItemStack::new("minecraft:diamond_sword", 1)));
        menu.load_slot(
            1,
            Some(ItemStack::new("minecraft:lapis_lazuli", 3)),
        );
        let mut gs = GuestStation {
            window: 1,
            state: 0,
            kind: StationKind::Enchanting,
            pos: [0, 64, 0],
            menu,
            sent: Vec::new(),
            sent_carried: None,
            sent_data: Vec::new(),
            last_sound: u64::MAX,
        };
        game.lan_enchant_offers(gi, &mut gs);
        // The enchant must be otherwise able to happen, or the setup proves
        // nothing: a costed row whose result the table would make, for a
        // non-creative guest.
        let seed = game.lan.as_ref().unwrap().hub.guests[gi].xp_seed;
        assert!(!game.lan.as_ref().unwrap().hub.guests[gi].creative());
        let item = gs.menu.slot(0).cloned().unwrap();
        let button = (0..3)
            .find(|&row| {
                gs.menu.data[row] > 0
                    && game
                        .table_enchant(seed, row, gs.menu.data[row], &item)
                        .is_some()
            })
            .expect("an offer the table can apply");
        let data_before = gs.menu.data.clone();
        let slot0_before = gs.menu.slot(0).cloned();
        let slot1_before = gs.menu.slot(1).cloned();
        let guest_before = {
            let guest = &game.lan.as_ref().unwrap().hub.guests[gi];
            (guest.xp_seed, guest.xp_level, guest.xp_total)
        };

        // Inside guest 12's own turn a second turn for 12 is refused, so
        // lan_enchant's as_guest cannot start.
        game.as_guest(12, |game| {
            game.lan_enchant(gi, &mut gs, button);
        })
        .unwrap();

        assert_eq!(gs.menu.slot(0).cloned(), slot0_before);
        assert_eq!(gs.menu.slot(1).cloned(), slot1_before);
        assert_eq!(gs.menu.data, data_before);
        let guest = &game.lan.as_ref().unwrap().hub.guests[gi];
        assert_eq!(
            (guest.xp_seed, guest.xp_level, guest.xp_total),
            guest_before
        );
    });
}
