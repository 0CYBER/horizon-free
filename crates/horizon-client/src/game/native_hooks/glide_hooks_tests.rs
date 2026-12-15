#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::with_game;
    use crate::items::ItemStack;
    use mod_api::{Flow, Hooks, ItemPart, ModEntry, Registrar};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    /// Glide answers for one item: what `item_can_glide` says, whether
    /// `item_glide_tick` cancels the wear, and every ask it heard.
    #[derive(Clone)]
    struct Wings {
        item: &'static str,
        glide: Option<bool>,
        cancel: bool,
        seen: Arc<Mutex<Vec<String>>>,
    }
    #[mod_api::horizon_part]
    impl ItemPart for Wings {
        fn item_can_glide(
            &self,
            _host: &dyn mod_api::Host,
            event: &mut mod_api::ItemCanGlideEvent<'_>,
        ) -> Option<bool> {
            self.seen
                .lock()
                .unwrap()
                .push(format!("glide {}", event.can_glide));
            self.glide
        }
        fn item_glide_tick(
            &self,
            _host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::ItemGlideTickEvent<'_>,
        ) -> Flow {
            self.seen
                .lock()
                .unwrap()
                .push(format!("tick {}", event.ticks));
            if self.cancel {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }
    struct Glider(Wings);
    #[mod_api::__subscriptions]
    impl Hooks for Glider {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let item = r.item_key(self.0.item);
            r.item_part(item, self.0.clone());
        }
    }

    /// Runs `test` with `Wings` on `item` and the glide hooks installed.
    fn with_wings(
        item: &'static str,
        glide: Option<bool>,
        cancel: bool,
        test: impl FnOnce(&mut crate::game::Game<'_>, &Arc<Mutex<Vec<String>>>),
    ) {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let mods: mod_api::Mods = vec![ModEntry::new(
            "glider",
            Box::new(Glider(Wings {
                item,
                glide,
                cancel,
                seen: Arc::clone(&seen),
            })),
        )]
        .into();
        crate::entry::install_client_hooks();
        crate::game::api_values::install_parts(&mods).unwrap();
        with_mods(mods, || {
            with_game(|game| test(game, &seen));
        });
    }

    /// `item_can_glide` lets a stack glide that vanilla refuses (a chestplate
    /// with no `glider`), so a worn one counts as the player's glider.
    #[test]
    #[ignore = "daily"]
    fn a_part_lets_an_item_glide_that_vanilla_refuses() {
        with_wings(
            "minecraft:diamond_chestplate",
            Some(true),
            false,
            |game, seen| {
                game.armor[1] = Some(ItemStack::new("minecraft:diamond_chestplate", 1));
                assert!(game.glider_worn());
                assert_eq!(*seen.lock().unwrap(), ["glide false"]);
            },
        );
        // Without the part, the same chestplate glides for nobody.
        with_wings("minecraft:diamond_chestplate", None, false, |game, seen| {
            game.armor[1] = Some(ItemStack::new("minecraft:diamond_chestplate", 1));
            assert!(!game.glider_worn());
            assert_eq!(*seen.lock().unwrap(), ["glide false"]);
        });
    }

    /// `item_can_glide` stops a stack vanilla allows, and the ask arrives with
    /// vanilla's own answer.
    #[test]
    #[ignore = "daily"]
    fn a_part_can_refuse_a_glider_vanilla_allows() {
        with_wings("minecraft:elytra", Some(false), false, |game, seen| {
            game.armor[1] = Some(ItemStack::new("minecraft:elytra", 1));
            assert!(!game.glider_worn());
            assert_eq!(*seen.lock().unwrap(), ["glide true"]);
        });
    }

    /// `item_glide_tick` is asked on the wear tick with the glide's tick count,
    /// and cancelling it leaves the glider whole.
    #[test]
    #[ignore = "daily"]
    fn a_part_skips_the_wear_the_glide_lands() {
        with_wings("minecraft:elytra", None, true, |game, seen| {
            game.armor[1] = Some(ItemStack::new("minecraft:elytra", 1));
            game.wear_glider(1, 20);
            assert_eq!(game.armor[1].as_ref().unwrap().damage, 0);
            assert_eq!(*seen.lock().unwrap(), ["glide true", "tick 20"]);
        });
        // Without the cancel, the same wear lands: one point on the elytra.
        with_wings("minecraft:elytra", None, false, |game, _| {
            game.armor[1] = Some(ItemStack::new("minecraft:elytra", 1));
            game.wear_glider(1, 20);
            assert_eq!(game.armor[1].as_ref().unwrap().damage, 1);
        });
    }

    /// Runs `test` with `Wings` installed and conn 12 gliding in an elytra:
    /// the guest record and the damage its chest took.
    fn with_gliding_guest(cancel: bool, test: impl FnOnce(&Arc<Mutex<Vec<String>>>, u32)) {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let mods: mod_api::Mods = vec![ModEntry::new(
            "glider",
            Box::new(Glider(Wings {
                item: "minecraft:elytra",
                glide: None,
                cancel,
                seen: Arc::clone(&seen),
            })),
        )]
        .into();
        crate::entry::install_client_hooks();
        crate::game::api_values::install_parts(&mods).unwrap();
        with_mods(mods, || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let body = horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::new(3.0, 80.0, 5.0),
                )
                .unwrap();
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| {
                        g.game_mode = 0;
                        g.on_ground = false;
                        g.fall_flying = true;
                        g.motion = Some(Box::new(body));
                        g.armor = Default::default();
                        g.armor[1] = Some(ItemStack::new("minecraft:elytra", 1));
                    })
                    .unwrap();
                for _ in 0..20 {
                    game.guest_glide_tick(12, -1.0);
                }
                let damage = game
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(12)
                    .unwrap()
                    .armor[1]
                    .as_ref()
                    .unwrap()
                    .damage;
                test(&seen, damage);
            });
        });
    }

    /// Through the guest turn: 20 `guest_glide_tick`s bring `item_glide_tick`
    /// exactly one ask, at tick 20, and only the cancel decides the wear.
    #[test]
    #[ignore = "daily"]
    fn a_guest_glide_asks_the_tick_hook_once_at_tick_20() {
        with_gliding_guest(true, |seen, damage| {
            assert_eq!(damage, 0);
            let seen = seen.lock().unwrap();
            let ticks: Vec<&String> = seen
                .iter()
                .filter(|entry| entry.starts_with("tick"))
                .collect();
            assert_eq!(ticks, ["tick 20"]);
        });
        with_gliding_guest(false, |seen, damage| {
            assert_eq!(damage, 1);
            let seen = seen.lock().unwrap();
            let ticks: Vec<&String> = seen
                .iter()
                .filter(|entry| entry.starts_with("tick"))
                .collect();
            assert_eq!(ticks, ["tick 20"]);
        });
    }
}
