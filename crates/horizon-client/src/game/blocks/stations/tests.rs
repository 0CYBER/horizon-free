use mod_api::{ItemTooltipEvent, ModEntry, Mods};
use std::sync::{Arc, atomic::Ordering};

#[test]
#[ignore = "daily"]
fn anvil_subscriber_probe_and_answer_cache() {
    use mod_api::{self, AnvilUpdateEvent, Flow, HookId, Hooks, HostSide};
    use std::sync::atomic::AtomicUsize;

    struct DefaultMod;
    #[mod_api::__subscriptions]
    impl Hooks for DefaultMod {}
    struct Listener(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn anvil_update(&self, _: HostSide<'_>, event: &mut AnvilUpdateEvent<'_>) -> Flow {
            self.0.fetch_add(1, Ordering::Relaxed);
            event.update.xp_cost = -7;
            Flow::Continue
        }
    }
    let defaults = vec![ModEntry::new("default", Box::new(DefaultMod))].into();
    mod_platform::testing::with_mods(defaults, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let mut station = super::Station::new(super::Kind::Anvil, [0; 3]);
            station.inputs[0] = Some(super::ItemStack::new("minecraft:iron_sword", 1));
            assert!(!mod_api::__private::listened(HookId::AnvilUpdate));
            game.update_anvil_answer(&mut station, "first".into());
            assert!(station.anvil_answer.is_none());
            game.update_anvil_answer(&mut station, "second".into());
            assert!(station.anvil_answer.is_none());
        });
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let mods = vec![ModEntry::new("listener", Box::new(Listener(calls.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let mut station = super::Station::new(super::Kind::Anvil, [0; 3]);
            station.inputs[0] = Some(super::ItemStack::new("minecraft:iron_sword", 1));
            game.update_anvil_answer(&mut station, "first".into());
            assert_eq!(station.anvil.cost, -7);
            station.anvil.cost = 1;
            game.update_anvil_answer(&mut station, "first".into());
            assert_eq!(station.anvil.cost, -7, "cached listener answer is signed");
            game.update_anvil_answer(&mut station, "second".into());
            assert_eq!(station.anvil.cost, -7);
            assert_eq!(calls.load(Ordering::Relaxed), 2);
            assert!(mod_api::__private::listened(HookId::AnvilUpdate));
        });
    });
}

/// `AnvilScreen.slotChanged` calls `setFocused(name)`: when the input
/// slot changes, the rename box takes the focus and the recipe book's
/// search box loses it, so typed keys go to the rename box.
#[test]
#[ignore = "daily"]
fn a_changed_anvil_input_takes_focus_from_the_recipe_search() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let mut station = super::Station::new(super::Kind::Anvil, [0; 3]);
        station.rename.focused = false;
        station.inputs[0] = Some(super::ItemStack::new("minecraft:diamond_sword", 1));
        game.station = Some(station);
        let mut search = horizon_client::ui::EditBox::new(0.0, 0.0, 81.0, 14.0);
        search.focused = true;
        game.recipe_ui.search = Some(search);
        game.station_after_input();
        let station = game.station.as_ref().unwrap();
        assert!(station.rename.focused);
        assert!(!game.recipe_ui.search.as_ref().unwrap().focused);
    });
}

#[test]
#[ignore = "daily"]
fn a_mods_anvil_menu_runs_the_anvil_update_listeners() {
    use mod_api::{
        self, AnvilUpdateEvent, AnvilUpdateInputs, Flow, Hooks, HostSide, ItemStack, PlayerRef,
    };
    use std::sync::{Mutex, atomic::AtomicBool};

    let api_stack = |id: &str, count: u32| -> ItemStack {
        crate::game::api_values::test_snapshot(&super::ItemStack::new(id, count))
    };

    struct FirstListener {
        target: Arc<Mutex<Option<PlayerRef>>>,
        cancel: Arc<AtomicBool>,
        seen: Arc<Mutex<Vec<(u128, i32, [i32; 3], Option<PlayerRef>)>>>,
        reentrant_returned_none: Arc<AtomicBool>,
        replacement: Arc<Mutex<Option<ItemStack>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for FirstListener {
        fn anvil_update(&self, mut host: HostSide<'_>, event: &mut AnvilUpdateEvent<'_>) -> Flow {
            let acting = match &host {
                HostSide::Server(server) => server.players().acting_player(),
                HostSide::Client(_) => None,
            };
            self.seen.lock().unwrap().push((
                event.player,
                event.player_entity_id,
                event.pos,
                acting,
            ));
            // Re-entrant call from inside an anvil_update listener must return None.
            if let Some(player) = *self.target.lock().unwrap() {
                let reentrant = AnvilUpdateInputs {
                    left: event.update.left.clone(),
                    right: event.update.right.clone(),
                    name: event.update.name.clone(),
                    output: event.update.output.clone(),
                    xp_cost: event.update.xp_cost,
                    material_cost: event.update.material_cost,
                };
                let inner = player.anvil_update(host.reborrow(), event.pos, &reentrant);
                self.reentrant_returned_none
                    .store(inner.is_none(), Ordering::Relaxed);
            }
            if self.cancel.load(Ordering::Relaxed) {
                return Flow::Cancel;
            }
            event.update.xp_cost *= 2;
            event.update.material_cost = 0;
            event.update.output = self.replacement.lock().unwrap().clone();
            Flow::Continue
        }
    }

    struct SecondListener {
        ran_after_first: Arc<AtomicBool>,
        expected: Arc<Mutex<Option<ItemStack>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for SecondListener {
        fn anvil_update(&self, _: HostSide<'_>, event: &mut AnvilUpdateEvent<'_>) -> Flow {
            assert_eq!(event.update.xp_cost, 6);
            assert_eq!(event.update.material_cost, 0);
            assert_eq!(event.update.output, *self.expected.lock().unwrap());
            event.update.xp_cost += 2;
            self.ran_after_first.store(true, Ordering::Relaxed);
            Flow::Continue
        }
    }

    let target = Arc::new(Mutex::new(None));
    let cancel = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let reentrant_returned_none = Arc::new(AtomicBool::new(false));
    let ran_after_first = Arc::new(AtomicBool::new(false));
    let replacement = Arc::new(Mutex::new(None));

    let mods = vec![
        ModEntry::new(
            "first",
            Box::new(FirstListener {
                target: target.clone(),
                cancel: cancel.clone(),
                seen: seen.clone(),
                reentrant_returned_none: reentrant_returned_none.clone(),
                replacement: replacement.clone(),
            }),
        ),
        ModEntry::new(
            "second",
            Box::new(SecondListener {
                ran_after_first: ran_after_first.clone(),
                expected: replacement.clone(),
            }),
        ),
    ]
    .into();

    let pos = [4, 65, -2];

    // Server side: fake player runs listeners in order in its turn, returns edits or None on cancel/stale.
    mod_platform::testing::with_mods(Arc::clone(&mods), || {
        super::super::native_guest_turn_tests::with_guests(|game| {
            let diamond_sword = api_stack("minecraft:diamond_sword", 1);
            *replacement.lock().unwrap() = Some(diamond_sword.clone());
            let inputs = AnvilUpdateInputs {
                left: api_stack("minecraft:iron_sword", 1),
                right: Some(api_stack("minecraft:iron_ingot", 2)),
                name: Some("Blade".into()),
                output: Some(api_stack("minecraft:iron_sword", 1)),
                xp_cost: 3,
                material_cost: 1,
            };
            let level = game.level(game.dim.id()).unwrap();
            let fake = game.fake_player(level, 0xA11CE, "anvil_bot").unwrap();
            *target.lock().unwrap() = Some(fake);

            let edited = fake
                .anvil_update(HostSide::Server(game), pos, &inputs)
                .expect("uncancelled listeners return edits");
            assert_eq!(edited.xp_cost, 8);
            assert_eq!(edited.material_cost, 0);
            assert_eq!(edited.output.as_ref(), Some(&diamond_sword));
            assert!(reentrant_returned_none.load(Ordering::Relaxed));
            assert!(ran_after_first.load(Ordering::Relaxed));
            assert_eq!(
                *seen.lock().unwrap(),
                vec![(fake.uuid(), fake.entity().id() as i32, pos, Some(fake))]
            );

            // Cancel returns None and stops later listeners.
            ran_after_first.store(false, Ordering::Relaxed);
            cancel.store(true, Ordering::Relaxed);
            assert!(
                fake.anvil_update(HostSide::Server(game), pos, &inputs)
                    .is_none()
            );
            assert!(!ran_after_first.load(Ordering::Relaxed));

            // Stale player handle returns None without calling listeners.
            cancel.store(false, Ordering::Relaxed);
            assert!(game.player_remove_fake(fake));
            assert!(
                fake.anvil_update(HostSide::Server(game), pos, &inputs)
                    .is_none()
            );
        });
    });

    // Client side: local player runs listeners in order on HostSide::Client.
    cancel.store(false, Ordering::Relaxed);
    ran_after_first.store(false, Ordering::Relaxed);
    reentrant_returned_none.store(false, Ordering::Relaxed);
    seen.lock().unwrap().clear();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let diamond_sword = api_stack("minecraft:diamond_sword", 1);
            *replacement.lock().unwrap() = Some(diamond_sword.clone());
            let inputs = AnvilUpdateInputs {
                left: api_stack("minecraft:iron_sword", 1),
                right: Some(api_stack("minecraft:iron_ingot", 2)),
                name: Some("Blade".into()),
                output: Some(api_stack("minecraft:iron_sword", 1)),
                xp_cost: 3,
                material_cost: 1,
            };
            let _server = crate::game::native_client_session::tests::logged_client(game);
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                )
                .unwrap(),
            );
            let local = game.local_player().unwrap();
            *target.lock().unwrap() = Some(local);

            let edited = local
                .anvil_update(HostSide::Client(game), pos, &inputs)
                .expect("client local player runs anvil_update listeners");
            assert_eq!(edited.xp_cost, 8);
            assert_eq!(edited.material_cost, 0);
            assert_eq!(edited.output.as_ref(), Some(&diamond_sword));
            assert!(reentrant_returned_none.load(Ordering::Relaxed));
            assert!(ran_after_first.load(Ordering::Relaxed));

            cancel.store(true, Ordering::Relaxed);
            assert!(
                local
                    .anvil_update(HostSide::Client(game), pos, &inputs)
                    .is_none()
            );
        });
    });
}
#[test]
#[ignore = "daily"]
fn hovered_plain_block_tracks_live_tooltip_inputs() {
    use horizon_client::lang::{Language, scoped};
    use horizon_client::options_file::V;
    use horizon_core::nbt::Tag;
    use mod_api::{ClientHost, Hooks};
    use std::sync::atomic::AtomicUsize;

    struct Listener(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl Hooks for Listener {
        fn item_tooltip(&self, _: &dyn ClientHost, event: &mut ItemTooltipEvent<'_>) {
            let frame = self.0.fetch_add(1, Ordering::Relaxed);
            event
                .lines
                .push((mod_api::Text::literal(frame.to_string()), u32::MAX));
        }
    }

    crate::game::native_entity_refs::tests::with_client_game(|game| {
        let stone = super::ItemStack::new("minecraft:stone", 1);
        game.settings
            .file
            .set("advancedItemTooltips", V::Bool(false));
        let compare = |game: &mut super::Game<'_>, stack: &super::ItemStack| {
            let expected = game.stack_tooltip(stack);
            assert_eq!(game.hovered_slot_lines(stack), expected);
            assert_eq!(game.hovered_slot_lines(stack), expected);
        };
        game.screen = super::Screen::Inventory;
        game.inventory[0] = Some(stone.clone());
        let batch = super::HudBatch::scratch([640, 480]);
        let (x, y) = game.inventory_origin(&batch);
        let (sx, sy) = game.slot_position(0);
        game.cursor = (x + sx + 8.0, y + sy + 8.0).into();
        // Compare the same stationary hover with a cold entry on every
        // draw and with one entry shared across the draws.
        for cold in [true, false] {
            game.hovered_tooltip = None;
            super::TOOLTIP_BUILDS.with(|n| n.set(0));
            for _ in 0..240 {
                if cold {
                    game.hovered_tooltip = None;
                }
                let mut batch = super::HudBatch::scratch([640, 480]);
                game.draw_slot_tooltip(&mut batch);
                assert!(!batch.vertices.is_empty());
            }
            let builds = super::TOOLTIP_BUILDS.with(|n| n.get());
            eprintln!("240 slot draws cold={cold} builds {builds}");
            assert_eq!(builds, if cold { 240 } else { 1 });
        }
        for label in ["Stone", "Pierre"] {
            let language = Language::of("en_us", [("block.minecraft.stone".into(), label.into())]);
            scoped(language, || compare(game, &stone));
        }
        compare(game, &stone);
        let mut custom = stone.clone();
        custom.data_mut().custom_name = Some(Tag::String("Named".into()));
        compare(game, &custom);
        custom.data_mut().set_other(
            "minecraft:tooltip_display",
            Some(Tag::compound([("hide_tooltip", Tag::Byte(1))])),
        );
        compare(game, &custom);
        game.level.enabled_features = ["example:only".into()].into();
        compare(game, &stone);
        game.level.enabled_features = Default::default();
        game.settings
            .file
            .set("advancedItemTooltips", V::Bool(true));
        compare(game, &stone);
        let mut map = super::ItemStack::new("minecraft:filled_map", 1);
        map.data_mut().map_id = Some(7);
        compare(game, &map);
        game.maps.data.insert(
            7,
            crate::game::maps::MapData::fresh(0.0, 0.0, 2, "minecraft:overworld"),
        );
        compare(game, &map);
        game.maps.data.get_mut(7).unwrap().locked = true;
        compare(game, &map);
        game.settings
            .file
            .set("advancedItemTooltips", V::Bool(false));
        compare(game, &stone);
        let calls = Arc::new(AtomicUsize::new(0));
        let mods = vec![ModEntry::new("hover", Box::new(Listener(calls.clone())))].into();
        let mut expected = game.stack_tooltip(&stone);
        mod_platform::testing::with_mods(mods, || {
            for frame in 0..3 {
                expected.push((super::Text::literal(frame.to_string()), u32::MAX));
                assert_eq!(game.hovered_slot_lines(&stone), expected);
                expected.pop();
            }
        });
        assert_eq!(calls.load(Ordering::Relaxed), 3);
    });
}

#[test]
#[ignore = "daily"]
fn resource_tooltip_uses_inventory_lines_and_explicit_flags() {
    use mod_api::ItemResource;

    crate::game::native_entity_refs::tests::with_client_game(|game| {
        let stack = super::ItemStack::new("minecraft:iron_sword", 1);
        let resource = ItemResource::of(&crate::game::api_values::test_snapshot(&stack));
        let inventory: Vec<_> = game
            .stack_tooltip_lines(&stack, false, false)
            .into_iter()
            .map(|(text, color)| TooltipElement::Text(text.try_into_api().unwrap(), color))
            .collect();
        let advanced = game.options_advanced_tooltips();
        assert!(resource.tooltip(game, advanced, false).unwrap() == inventory);
        for advanced in [false, true] {
            let lines = resource.tooltip(game, advanced, false).unwrap();
            assert_eq!(
                lines.iter().any(|line| matches!(
                    line,
                    TooltipElement::Text(text, _) if *text == mod_api::Text::literal("minecraft:iron_sword")
                )),
                advanced
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn resource_tooltip_includes_mod_edits_and_falls_back_to_base_lines_reentrantly() {
    use mod_api::{
        self, ClientHost, Hooks, ItemPart, ItemResource, Registrar, TooltipAppendContext,
        TooltipAppender, TooltipEvent, TooltipPlacement,
    };
    use std::sync::Mutex;

    #[derive(Clone)]
    struct PartLine;
    #[mod_api::horizon_part]
    impl ItemPart for PartLine {
        fn tooltip(&self, _: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
            event
                .lines
                .push((mod_api::Text::literal("part-line"), u32::MAX));
        }
    }

    struct AppenderLine;
    impl TooltipAppender for AppenderLine {
        fn append(
            &self,
            _: &dyn ClientHost,
            _: &mod_api::ItemStack,
            _: &TooltipAppendContext,
            lines: &mut Vec<(mod_api::Text, u32)>,
        ) {
            lines.push((mod_api::Text::literal("appender-line"), u32::MAX));
        }
    }

    struct TooltipMod {
        nested_lines: Arc<Mutex<Vec<Vec<mod_api::Text>>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for TooltipMod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let stick = r.item_key("minecraft:stick");
            r.item_part(stick, PartLine);
            r.register_tooltip_appender(
                "minecraft:lore",
                TooltipPlacement::After("minecraft:lore".to_owned()),
                Arc::new(AppenderLine),
            );
        }
        fn item_tooltip(&self, host: &dyn ClientHost, event: &mut ItemTooltipEvent<'_>) {
            // Re-entrant query from inside a tooltip callback must return base lines only
            // without re-entering item parts, appenders or item_tooltip.
            let nested = ItemResource::of(event.stack)
                .tooltip(host, event.advanced, event.creative)
                .unwrap()
                .into_iter()
                .filter_map(|el| match el {
                    TooltipElement::Text(t, _) => Some(t),
                    _ => None,
                })
                .collect();
            self.nested_lines.lock().unwrap().push(nested);
            event
                .lines
                .push((mod_api::Text::literal("event-line"), u32::MAX));
        }
    }

    let nested_lines = Arc::new(Mutex::new(Vec::new()));
    let mods: Mods = vec![ModEntry::new(
        "tooltip_query",
        Box::new(TooltipMod {
            nested_lines: Arc::clone(&nested_lines),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        crate::game::api_values::install_parts(&mods).unwrap();
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let mut stick = super::ItemStack::new("minecraft:stick", 1);
            stick.data_mut().set_other(
                "minecraft:lore",
                Some(horizon_core::nbt::Tag::List(vec![
                    horizon_core::nbt::Tag::String("base-lore".into()),
                ])),
            );
            let resource = ItemResource::of(&crate::game::api_values::test_snapshot(&stick));
            let queried = resource.tooltip(game, false, false).unwrap();
            let inventory: Vec<_> = game
                .stack_tooltip_lines(&stick, false, false)
                .into_iter()
                .map(|(text, color)| TooltipElement::Text(text.try_into_api().unwrap(), color))
                .collect();
            assert!(queried == inventory);
            let texts: Vec<mod_api::Text> = queried
                .iter()
                .filter_map(|el| match el {
                    TooltipElement::Text(t, _) => Some(t.clone()),
                    _ => None,
                })
                .collect();
            assert!(texts.contains(&mod_api::Text::literal("part-line")));
            assert!(texts.contains(&mod_api::Text::literal("appender-line")));
            assert!(texts.contains(&mod_api::Text::literal("event-line")));

            let recorded = nested_lines.lock().unwrap();
            assert!(!recorded.is_empty());
            for nested in recorded.iter() {
                assert!(
                    !nested.contains(&mod_api::Text::literal("part-line"))
                        && !nested.contains(&mod_api::Text::literal("appender-line"))
                        && !nested.contains(&mod_api::Text::literal("event-line")),
                    "re-entrant query must return base lines only"
                );
            }
        });
    });
}

/// A stick's part adds its line where `Item.appendHoverText` does, after the name and before
/// the advanced id line; `item_tooltip` (`ItemTooltipEvent`) then gets the whole tooltip, with
/// its flags, and its changes are what shows. A stick whose tooltip is hidden asks neither,
/// and outside a creative tab its tooltip is empty.
#[test]
#[ignore = "daily"]
fn tooltip_part_lines_come_after_the_name_and_never_for_a_hidden_tooltip() {
    use mod_api::{self, ClientHost, Hooks, ItemPart, Registrar, TooltipEvent};

    #[derive(Clone)]
    struct Lore;
    #[mod_api::horizon_part]
    impl ItemPart for Lore {
        fn tooltip(&self, _: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
            assert!(event.lines.is_empty());
            event.lines.push((mod_api::Text::literal("part"), u32::MAX));
        }
    }
    struct Mod;
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let item = r.item_key("minecraft:stick");
            r.item_part(item, Lore);
        }
        fn item_tooltip(&self, _: &dyn ClientHost, event: &mut ItemTooltipEvent<'_>) {
            assert_eq!(
                event.lines[..3]
                    .iter()
                    .map(|(t, _)| t.clone())
                    .collect::<Vec<_>>(),
                ["Stick", "part", "minecraft:stick"].map(mod_api::Text::literal)
            );
            assert!(event.advanced);
            // Only the hidden stack is asked from a creative slot, where its
            // display hides every component's lines.
            assert_eq!(event.display.shows("minecraft:lore"), !event.creative);
            // Every line is the mod's to change: drop the count, add one at the end.
            event.lines.pop();
            event
                .lines
                .push((mod_api::Text::literal("event"), u32::MAX));
        }
    }
    let mods: Mods = vec![ModEntry::new("lore", Box::new(Mod))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.settings.file.set(
                "advancedItemTooltips",
                horizon_client::options_file::V::Bool(true),
            );
            let stick = super::ItemStack::new("minecraft:stick", 1);
            let lines: Vec<String> = game
                .stack_tooltip_lines(&stick, false, false)
                .iter()
                .map(|(text, _)| text.plain())
                .collect();
            assert_eq!(lines, ["Stick", "part", "minecraft:stick", "event"]);
            // `hide_tooltip` (`ItemStack.getTooltipLines`): no tooltip at all, not even
            // the advanced id and component count, and the part isn't asked.
            let hide = |stack: &super::ItemStack| {
                let mut hidden = stack.clone();
                hidden.data_mut().set_other(
                    "minecraft:tooltip_display",
                    Some(horizon_core::nbt::Tag::compound([(
                        "hide_tooltip",
                        horizon_core::nbt::Tag::Byte(1),
                    )])),
                );
                hidden
            };
            let hidden = hide(&stick);
            let lines: Vec<String> = game
                .stack_tooltip_lines(&hidden, false, false)
                .iter()
                .map(|(text, _)| text.plain())
                .collect();
            assert!(lines.is_empty(), "{lines:?}");
            // Nor a smithing template's `Item.appendHoverText` description.
            let template = hide(&super::ItemStack::new(
                "minecraft:netherite_upgrade_smithing_template",
                1,
            ));
            let lines: Vec<String> = game
                .stack_tooltip_lines(&template, false, false)
                .iter()
                .map(|(text, _)| text.plain())
                .collect();
            assert!(lines.is_empty(), "{lines:?}");
            // The creative screen's inventory and hotbar slots aren't creative
            // tab slots: still hidden there.
            game.set_screen(super::Screen::Creative);
            let inventory: Vec<String> = game
                .stack_tooltip_lines(&hidden, false, false)
                .iter()
                .map(|(text, _)| text.plain())
                .collect();
            assert!(!inventory.iter().any(|l| l == "Stick"), "{inventory:?}");
            // A creative tab's own slot (`TooltipFlag.isCreative`) shows it anyway.
            let creative: Vec<String> = game
                .stack_tooltip_lines(&hidden, false, true)
                .iter()
                .map(|(text, _)| text.plain())
                .collect();
            assert_eq!(creative[..2], ["Stick", "part"]);
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_mod_can_annotate_enchantments_by_their_description_key() {
    use mod_api::{ClientHost, Hooks, text::TextContent};

    struct DescriptionMod;
    #[mod_api::__subscriptions]
    impl Hooks for DescriptionMod {
        fn item_tooltip(&self, _: &dyn ClientHost, event: &mut ItemTooltipEvent<'_>) {
            let line = event.lines.iter().position(|(text, _)| {
                matches!(&text.content, TextContent::Translatable { key, .. }
                    if key == "enchantment.minecraft.sharpness")
            });
            if let Some(line) = line {
                event.lines.insert(
                    line + 1,
                    (mod_api::Text::literal("Test description"), u32::MAX),
                );
            }
        }
    }
    let mods: Mods = vec![ModEntry::new("description", Box::new(DescriptionMod))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            for item in ["minecraft:diamond_sword", "minecraft:enchanted_book"] {
                let mut stack = super::ItemStack::new(item, 1);
                stack.enchant("minecraft:sharpness", 3);
                let lines = game.stack_tooltip_lines(&stack, false, false);
                assert_eq!(lines[1].0.plain(), "Sharpness III", "{item}");
                assert_eq!(lines[1].1, super::rgba(170, 170, 170, 255));
                assert_eq!(lines[2].0.plain(), "Test description", "{item}");
            }
        });
    });
}

/// A helmet's armour lines go where `ItemStack.addAttributeTooltips` puts them; a mod's
/// `gather_skipped_attribute_tooltips` takes a slot group out, heading and all, and its
/// `add_attribute_tooltips` line lands right after what is left, with the local player
/// handed to both.
#[test]
#[ignore = "daily"]
fn attribute_tooltip_hooks_hide_modifiers_and_add_lines_after_them() {
    use mod_api::{
        self, AddAttributeTooltipsEvent, ClientHost, GatherSkippedAttributeTooltipsEvent, Hooks,
    };
    use std::sync::atomic::AtomicBool;

    static HIDE: AtomicBool = AtomicBool::new(false);
    struct Mod;
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn gather_skipped_attribute_tooltips(
            &self,
            _: &dyn ClientHost,
            event: &mut GatherSkippedAttributeTooltipsEvent<'_>,
        ) {
            assert!(event.player.is_some(), "the ordinary tooltip has a player");
            if HIDE.load(Ordering::Relaxed) {
                event.skipped_groups.push("head".into());
            }
        }
        fn add_attribute_tooltips(
            &self,
            _: &dyn ClientHost,
            event: &mut AddAttributeTooltipsEvent<'_>,
        ) {
            assert!(event.shown);
            event
                .lines
                .push((mod_api::Text::literal("Rune: warding"), u32::MAX));
        }
    }
    let mods: Mods = vec![ModEntry::new("runes", Box::new(Mod))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let helmet = super::ItemStack::new("minecraft:diamond_helmet", 1);
            let plain = |game: &super::Game<'_>| -> Vec<String> {
                game.stack_tooltip_lines(&helmet, false, false)
                    .iter()
                    .map(|(text, _)| text.plain())
                    .collect()
            };
            HIDE.store(false, Ordering::Relaxed);
            let shown = plain(game);
            let heading = shown
                .iter()
                .position(|l| l.contains("on Head"))
                .unwrap_or_else(|| panic!("{shown:?}"));
            let rune = shown.iter().position(|l| l == "Rune: warding").unwrap();
            assert!(rune > heading, "after the attribute lines: {shown:?}");
            HIDE.store(true, Ordering::Relaxed);
            let hidden = plain(game);
            assert!(!hidden.iter().any(|l| l.contains("on Head")), "{hidden:?}");
            assert!(!hidden.iter().any(|l| l.contains("Armor")), "{hidden:?}");
            assert!(hidden.iter().any(|l| l == "Rune: warding"), "{hidden:?}");
        });
    });
}
/// `render_tooltip_gather_components` gets the lines and the part's image as one list before
/// anything is wrapped or measured: unset, `max_width` leaves the lines alone; a mod that sets
/// it wraps them with `Font.split`, can add an image of its own, and a cancel draws nothing.
#[test]
#[ignore = "daily"]
fn gathered_tooltip_components_wrap_only_when_a_mod_sets_the_width() {
    use mod_api::{self, ClientHost, Hooks, RenderTooltipGatherComponentsEvent};
    use std::sync::atomic::AtomicU8;

    static MODE: AtomicU8 = AtomicU8::new(0);
    struct Mod;
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn render_tooltip_gather_components(
            &self,
            _: &dyn ClientHost,
            event: &mut RenderTooltipGatherComponentsEvent<'_>,
        ) -> mod_api::Flow {
            assert_eq!(
                mod_api::__private::item_key_id(event.stack.item()).unwrap(),
                "minecraft:stick"
            );
            assert_eq!((event.screen_width, event.screen_height), (320, 240));
            assert_eq!(event.max_width, -1);
            match MODE.load(Ordering::Relaxed) {
                1 => {
                    event.max_width = 40;
                    event.elements.insert(
                        1,
                        TooltipElement::Image(TooltipImage {
                            source: mod_api::TooltipImageSource::ItemPart(event.stack.clone()),
                            size: [16.0, 8.0],
                        }),
                    );
                    event.elements.push(TooltipElement::Image(TooltipImage {
                        source: mod_api::TooltipImageSource::ItemPart(event.stack.clone()),
                        size: [f32::NAN, 8.0],
                    }));
                }
                3 => {
                    *event.elements = vec![
                        TooltipElement::Text(mod_api::Text::literal("Name"), u32::MAX),
                        TooltipElement::Image(TooltipImage {
                            source: mod_api::TooltipImageSource::ItemPart(event.stack.clone()),
                            size: [12.0, 16.0],
                        }),
                        TooltipElement::Text(mod_api::Text::literal("Second"), u32::MAX),
                        TooltipElement::Text(mod_api::Text::literal("Third"), u32::MAX),
                    ];
                }
                2 => return mod_api::Flow::Cancel,
                _ => {}
            }
            mod_api::Flow::Continue
        }
    }
    let mods: Mods = vec![ModEntry::new("gather", Box::new(Mod))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let stick = super::ItemStack::new("minecraft:stick", 1);
            let long = Text::literal("one two three four five six seven eight");
            let lines = vec![(long.clone(), u32::MAX)];
            let gather = |game: &super::Game<'_>| {
                game.gather_tooltip_components(&stick, lines.clone(), Vec::new(), (320.0, 240.0))
            };
            MODE.store(0, Ordering::Relaxed);
            let plain = gather(game).unwrap();
            assert_eq!(plain.len(), 1);
            assert!(matches!(plain[0], tooltip::Element::Text(_, _)));
            MODE.store(1, Ordering::Relaxed);
            let elements = gather(game).unwrap();
            let wrapped: Vec<_> = elements
                .iter()
                .filter_map(|e| match e {
                    tooltip::Element::Text(t, c) => Some((t, c)),
                    _ => None,
                })
                .collect();
            let images: Vec<_> = elements
                .iter()
                .filter_map(|e| match e {
                    tooltip::Element::Image(i) => Some(i),
                    _ => None,
                })
                .collect();
            let font = &game.gui.atlas.font;
            let expected = font.split(&long, 40.0);
            assert!(expected.len() > 1);
            assert_eq!(
                wrapped.iter().map(|(t, _)| t.plain()).collect::<Vec<_>>(),
                expected.iter().map(Text::plain).collect::<Vec<_>>()
            );
            assert!(wrapped.iter().all(|(t, _)| font.width_text(t) <= 40.0));
            // The invalid image is dropped, the valid one stays.
            assert_eq!(images.len(), 1);
            assert_eq!(images[0].size, [16.0, 8.0]);
            // Wrapping expands text in place, never moving the image behind later text.
            assert!(matches!(elements.last(), Some(tooltip::Element::Image(_))));
            MODE.store(3, Ordering::Relaxed);
            let mixed = gather(game).unwrap();
            assert_eq!(mixed.len(), 4);
            assert!(matches!(mixed[0], tooltip::Element::Text(_, _)));
            assert!(matches!(mixed[1], tooltip::Element::Image(_)));
            assert!(matches!(mixed[2], tooltip::Element::Text(_, _)));
            assert!(matches!(mixed[3], tooltip::Element::Text(_, _)));
            MODE.store(2, Ordering::Relaxed);
            assert!(gather(game).is_none());
        });
    });
}
#[test]
fn measured_image_tooltips_position_the_whole_box() {
    use super::tooltip_position;
    assert_eq!(
        tooltip_position((50.0, 90.0), (200.0, 160.0), (40.0, 8.0)),
        (62.0, 78.0)
    );
    // A wide image makes the whole tooltip move to the other side.
    assert_eq!(
        tooltip_position((90.0, 90.0), (200.0, 160.0), (128.0, 42.0)),
        (4.0, 78.0)
    );
    // Its height participates in the existing bottom-edge adjustment too.
    assert_eq!(
        tooltip_position((90.0, 90.0), (200.0, 80.0), (128.0, 42.0)),
        (4.0, 35.0)
    );
}
#[test]
fn image_tooltip_measurements_are_finite_and_nonempty() {
    use super::tooltip_component_size;
    assert_eq!(tooltip_component_size(None), None);
    assert_eq!(
        tooltip_component_size(Some([128.0, 32.0])),
        Some([128.0, 32.0])
    );
    for size in [
        [0.0, 32.0],
        [32.0, -1.0],
        [f32::NAN, 32.0],
        [32.0, f32::INFINITY],
    ] {
        assert_eq!(tooltip_component_size(Some(size)), None);
    }
}
use super::*;

#[test]
fn enchanting_book_opens_with_offers_and_turns_for_a_new_item() {
    let mut book = EnchantBook::new(LegacyRandom::new(0));
    // No offers: the book stays shut and on its page.
    book.tick(None, [0; 3]);
    assert_eq!(book.at(1.0), (0.0, 0.0));
    // An item with offers: it opens 0.2 a tick and picks a page
    // more than one away to turn to.
    let sword = ItemStack::new("minecraft:diamond_sword", 1);
    book.tick(Some(&sword), [3, 10, 30]);
    assert!((book.open - 0.2).abs() < 1e-6);
    assert!((book.flip_t - book.flip).abs() > 1.0 - 0.2);
    let target = book.flip_t;
    for _ in 0..60 {
        book.tick(Some(&sword), [3, 10, 30]);
    }
    assert_eq!(book.open, 1.0);
    assert!(
        (book.flip - target).abs() < 0.05,
        "{} {}",
        book.flip,
        target
    );
    // The same item keeps the page; taking it out closes the book.
    assert_eq!(book.flip_t, target);
    for _ in 0..6 {
        book.tick(None, [0; 3]);
    }
    assert_eq!(book.open, 0.0);
    assert_ne!(book.flip_t, target);
    let (open, _) = book.at(0.5);
    assert!(open < 1e-6);
}

#[test]
fn a_step_leaves_the_visible_rows_only_from_the_end_one() {
    let rows = [[10.0, 0.0, 10.0, 10.0], [10.0, 10.0, 10.0, 10.0]];
    assert!(off_visible_rows(&rows, (15.0, 15.0), false));
    assert!(!off_visible_rows(&rows, (15.0, 15.0), true));
    assert!(off_visible_rows(&rows, (15.0, 5.0), true));
    assert!(!off_visible_rows(&rows, (15.0, 5.0), false));
    assert!(!off_visible_rows(&rows, (50.0, 5.0), false));
}

#[test]
fn stonecutter_scroller_rows() {
    // 26 recipes = 7 rows, 4 below the grid.
    assert_eq!(stonecutter_offscreen_rows(26), 4);
    assert_eq!(stonecutter_start(26, 0.0), 0);
    assert_eq!(stonecutter_start(26, 0.5), 8);
    assert_eq!(stonecutter_start(26, 0.6), 8);
    assert_eq!(stonecutter_start(26, 0.65), 12);
    assert_eq!(stonecutter_start(26, 1.0), 16);
}
#[test]
fn stonecutter_drag_follows_the_cursor() {
    // The scroller's middle sits under the cursor, within its track.
    assert_eq!(stonecutter_drag_offs(0.0), 0.0);
    assert_eq!(stonecutter_drag_offs(21.5), 0.0);
    assert_eq!(stonecutter_drag_offs(21.5 + 39.0 / 2.0), 0.5);
    assert_eq!(stonecutter_drag_offs(21.5 + 39.0), 1.0);
    assert_eq!(stonecutter_drag_offs(200.0), 1.0);
}
#[test]
fn stonecutter_wheel_moves_one_row() {
    let mut s = Station::new(Kind::Stonecutter, [0, 0, 0]);
    s.inputs[0] = Some(ItemStack::new("minecraft:stone", 1));
    let cut = horizon_client::stations::Stonecutting {
        id: String::new(),
        input: horizon_client::crafting::Ingredient::of(Vec::new()),
        result: ItemStack::new("minecraft:stone", 1),
        waiting: false,
    };
    s.stone.recipes = std::iter::repeat_n(cut.clone(), 26).collect();
    assert!(s.stonecutter_scrolls());
    s.stonecutter_scroll_to(s.scroll + 1.0 / 4.0);
    assert_eq!(s.start, 4);
    s.stonecutter_scroll_to(s.scroll + 5.0);
    assert_eq!((s.scroll, s.start), (1.0, 16));
    s.stone.recipes = std::iter::repeat_n(cut, 12).collect();
    assert!(!s.stonecutter_scrolls());
}

/// A relist when the server's table is complete (#21322) lists from the
/// input the server set, even one above this client's stack limit, and
/// leaves that input as it is.
#[test]
fn a_relist_leaves_the_servers_input_as_it_is() {
    use horizon_client::{
        banner::Banners,
        brewing::Brewing,
        crafting::Recipes,
        menu::Env,
        stations::{StationRecipes, Stonecutting},
    };
    let root = std::env::temp_dir().join(format!("horizon-relist-{}", std::process::id()));
    std::fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
    let none = &horizon_world::loot::PackOverlay::NONE;
    let items = horizon_client::items::Items::for_tests(Default::default());
    let load = crate::game::test_server_load();
    let recipes = Recipes::load(&root, &items, none, &load).unwrap();
    let brewing = Brewing::load(&root, &items, none);
    let _ = std::fs::remove_dir_all(&root);
    let (banners, station_recipes) = (Banners::default(), StationRecipes::default());
    let (enchantments, names) = (Default::default(), Default::default());
    let table: std::sync::Arc<[Stonecutting]> = [Stonecutting {
        id: String::new(),
        input: horizon_client::crafting::Ingredient::of(vec!["minecraft:stone".into()]),
        result: ItemStack::new("minecraft:stone_bricks", 1),
        waiting: false,
    }]
    .into();
    let context = load.loop_context(horizon_world::native_load_context::LoopSide::Client, []);
    let env = Env {
        crafting_remainder: None,
        player: None,
        player_entity_id: None,
        loop_context: &context,
        can_equip: None,
        items: &items,
        recipes: &recipes,
        brewing: &brewing,
        banners: &banners,
        station_recipes: &station_recipes,
        stonecutting: Some(&table),
        enchantments: &enchantments,
        names: &names,
        trade: None,
        maps: None,
        limited_crafting: false,
        known_recipes: None,
        slot_rules: None,
        item_names: None,
    };
    let mut s = Station::new(Kind::Stonecutter, [0, 0, 0]);
    let input = ItemStack::new("minecraft:stone", 99);
    s.inputs[0] = Some(input.clone());
    s.relist_stonecutter(&env);
    assert_eq!(s.inputs[0], Some(input));
    let listed: Vec<_> = s
        .stone
        .recipes
        .iter()
        .map(|r| r.result.item.to_string())
        .collect();
    assert_eq!(listed, ["minecraft:stone_bricks"]);
}
