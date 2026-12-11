//! `EnchantCommand.enchant` on players other than the one in place (#20665).
use crate::game::native_guest_turn_tests::with_guests;
use horizon_client::items::ItemStack;

/// Every `ServerPlayer` is a `LivingEntity`: `/enchant` reaches another server
/// player's main hand, alone and among several targets, and leaves the
/// player who ran it alone.
#[test]
#[ignore = "daily"]
fn enchant_reaches_another_players_main_hand() {
    with_guests(|game| {
        let host_sword = Some(ItemStack::new("minecraft:diamond_sword", 1));
        let selected = game.selected;
        game.inventory[selected] = host_sword.clone();
        let dim = game.dim.id().to_owned();
        let hub = &mut game.lan.as_mut().unwrap().hub;
        for conn in [12, 13] {
            hub.update_guest(conn, |g| {
                g.dimension = dim.as_str().into();
                g.inventory[g.selected] = Some(ItemStack::new("minecraft:diamond_sword", 1));
            })
            .unwrap();
        }
        let level = |game: &crate::game::Game<'_>, conn: u32| {
            let g = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
            g.inventory[g.selected]
                .as_ref()
                .map_or(0, |s| s.enchantment_level("minecraft:sharpness"))
        };

        assert!(game.run_command("enchant guest12 minecraft:sharpness 2"));
        assert_eq!(level(game, 12), 2, "the named player's sword");
        assert_eq!(level(game, 13), 0, "a player the selector left out");
        assert_eq!(game.inventory[selected], host_sword, "the player in place");

        // Several targets: each player counts, not only the one in place.
        assert!(game.run_command("enchant @a[name=!guest12] minecraft:smite 1"));
        let smite = |game: &crate::game::Game<'_>, conn: u32| {
            let g = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
            g.inventory[g.selected]
                .as_ref()
                .map_or(0, |s| s.enchantment_level("minecraft:smite"))
        };
        assert_eq!(smite(game, 13), 1);
        // Smite and Sharpness exclude each other: guest12 is refused, alone.
        assert!(!game.run_command("enchant guest12 minecraft:smite 1"));
        assert_eq!(smite(game, 12), 0);
    });
}
