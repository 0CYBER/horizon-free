use super::*;
use mod_api::ClientHost;
use serde_json::json;

#[test]
fn item_despawn_in_counts_down_to_the_6000_tick_discard() {
    assert_eq!(item_despawn_in(0, 0.0), Some(6000.0));
    assert_eq!(item_despawn_in(5999, 0.5), Some(0.5));
    assert_eq!(item_despawn_in(6000, 0.0), Some(0.0));
    assert_eq!(item_despawn_in(7000, 0.0), Some(0.0));
    assert_eq!(item_despawn_in(-6000, 0.0), Some(12000.0));
    assert_eq!(item_despawn_in(-32768, 0.5), None);
}

/// The resolver skips a mod that leaves `item_model_property` at its default;
/// a mod that implements it is asked on every resolve.
#[test]
#[ignore = "daily"]
fn item_model_property_is_asked_only_while_a_mod_answers() {
    use mod_api::{self, HookId, Hooks, ItemModelPropertyEvent, ModEntry};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Quiet;
    #[mod_api::__subscriptions]
    impl Hooks for Quiet {}
    struct Charged(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl Hooks for Charged {
        fn item_model_property(&self, _: &dyn ClientHost, event: &mut ItemModelPropertyEvent<'_>) {
            self.0.fetch_add(1, Ordering::Relaxed);
            event.value = event.property == "example:charged";
        }
    }
    let stack = StackView::new("minecraft:stick", 1);

    let mods: mod_api::Mods = vec![ModEntry::new("quiet", Box::new(Quiet))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let env = Env { game };
            assert!(!mod_api::__private::listened(HookId::ItemModelProperty));
            assert!(!env.item_model_property("example:charged", &stack));
            assert!(!mod_api::__private::listened(HookId::ItemModelProperty));
            assert!(!env.item_model_property("example:charged", &stack));
        });
    });

    let calls = Arc::new(AtomicUsize::new(0));
    let mods: mod_api::Mods =
        vec![ModEntry::new("charged", Box::new(Charged(calls.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let env = Env { game };
            for _ in 0..3 {
                assert!(env.item_model_property("example:charged", &stack));
            }
            assert!(mod_api::__private::listened(HookId::ItemModelProperty));
        });
    });
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

struct Fill;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Fill {
    fn register_range_select_item_model_property(
        &self,
        _: &mod_api::RegistrationContext,
        event: &mut mod_api::RegisterRangeSelectItemModelPropertyEvent<'_>,
    ) {
        event.properties.push("example:fill".into());
    }
    fn item_model_range_property(
        &self,
        _: &dyn ClientHost,
        event: &mut mod_api::ItemModelRangePropertyEvent<'_>,
    ) {
        if event.property == "example:fill" {
            event.value = event.stack.count() as f32 / 64.0;
        }
    }
}

/// A mod registers its numeric property once at start.
#[test]
fn a_mod_registers_its_range_select_item_model_property() {
    use mod_api::__private::game::*;
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("fill", Box::new(Fill))].into();
    mod_platform::testing::with_mods(mods, || {
        let mut properties = Vec::new();
        Game::native_register_range_select_item_model_property(
            &mod_api::RegistrationContext::new(),
            &mut properties,
        );
        assert_eq!(properties, ["example:fill"]);
    });
}

/// The resolver reads a mod's number for its property, 0 for another's or with no mod.
#[test]
#[ignore = "daily"]
fn item_model_range_property_reads_the_mods_number() {
    let stack = StackView::new("minecraft:stick", 16);
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("fill", Box::new(Fill))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let env = Env { game };
            assert_eq!(env.item_model_range_property("example:fill", &stack), 0.25);
            assert_eq!(env.item_model_range_property("other:fill", &stack), 0.0);
        });
    });
    mod_platform::testing::with_mods(Vec::new().into(), || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let env = Env { game };
            assert_eq!(env.item_model_range_property("example:fill", &stack), 0.0);
        });
    });
}

struct Mode;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Mode {
    fn register_select_item_model_property(
        &self,
        _: &mod_api::RegistrationContext,
        event: &mut mod_api::RegisterSelectItemModelPropertyEvent<'_>,
    ) {
        event.properties.push("example:mode".into());
    }
    fn item_model_select_property(
        &self,
        _: &dyn ClientHost,
        event: &mut mod_api::ItemModelSelectPropertyEvent<'_>,
    ) {
        if event.property == "example:mode" {
            *event.value = Some(
                if event.stack.count() > 1 {
                    "build"
                } else {
                    "dig"
                }
                .into(),
            );
        }
    }
}

/// A mod registers its categorical property once at start.
#[test]
fn a_mod_registers_its_select_item_model_property() {
    use mod_api::__private::game::*;
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("mode", Box::new(Mode))].into();
    mod_platform::testing::with_mods(mods, || {
        let mut properties = Vec::new();
        Game::native_register_select_item_model_property(
            &mod_api::RegistrationContext::new(),
            &mut properties,
        );
        assert_eq!(properties, ["example:mode"]);
    });
}

/// The resolver reads a mod's value for its property, none for another's or with no mod.
#[test]
#[ignore = "daily"]
fn item_model_select_property_reads_the_mods_value() {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("mode", Box::new(Mode))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let env = Env { game };
            let one = StackView::new("minecraft:stick", 1);
            let two = StackView::new("minecraft:stick", 2);
            assert_eq!(
                env.item_model_select_property("example:mode", &one)
                    .as_deref(),
                Some("dig")
            );
            assert_eq!(
                env.item_model_select_property("example:mode", &two)
                    .as_deref(),
                Some("build")
            );
            assert_eq!(env.item_model_select_property("other:mode", &one), None);
        });
    });
    mod_platform::testing::with_mods(Vec::new().into(), || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let env = Env { game };
            let one = StackView::new("minecraft:stick", 1);
            assert_eq!(env.item_model_select_property("example:mode", &one), None);
        });
    });
}

/// `BundleItem.getFullnessDisplay` over `BundleContents.weight`: a beehive
/// with bees is full (1), a nested bundle weighs its contents plus 1/16,
/// an empty nested bundle still weighs 1/16, and an overfull bundle keeps
/// its weight (2 for two bee-filled beehives) -- none of which a flat count/max sum sees.
#[test]
#[ignore = "daily"]
fn bundle_fullness_weighs_bees_nested_bundles_and_overfull() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let env = Env { game };
        let stack = StackView::new("minecraft:bundle", 1);
        let fullness = |contents: Value| {
            let mut components = Components::new();
            components.insert("minecraft:bundle_contents".into(), contents);
            env.bundle_fullness(&stack, &components)
        };
        let beehive = json!({
            "id": "minecraft:beehive",
            "count": 1,
            "components": {
                "minecraft:bees": [{
                    "entity_data": {"id": "minecraft:bee"},
                    "ticks_in_hive": 0,
                    "min_ticks_in_hive": 600
                }]
            }
        });
        assert_eq!(fullness(json!([])), 0.0);
        assert_eq!(
            fullness(json!([{"id": "minecraft:stone", "count": 16}])),
            0.25
        );
        assert_eq!(fullness(json!([beehive.clone()])), 1.0);
        assert_eq!(
            fullness(json!([{
                "id": "minecraft:bundle",
                "count": 1,
                "components": {
                    "minecraft:bundle_contents": [{"id": "minecraft:stone", "count": 32}]
                }
            }])),
            0.5 + 1.0 / 16.0
        );
        assert_eq!(
            fullness(json!([{"id": "minecraft:bundle", "count": 1}])),
            1.0 / 16.0
        );
        assert_eq!(
            fullness(json!([beehive, beehive])),
            2.0,
            "overfull stays unclamped"
        );
    });
}

/// `EntityRenderer.shouldRender` culls with `getBoundingBoxForCulling(entity,
/// partialTick)`, which is `Entity.getInterpolatedBoundingBox(partialTick)`:
/// an item's 0.25 box at the position the frame draws, grown by 0.5. The box
/// was built from the tick's own position, so an item crossing the frustum
/// edge mid-tick disappeared for the frames before it got there.
#[test]
fn a_dropped_item_is_culled_at_the_frame_s_position() {
    let camera = glam::DVec3::ZERO;
    let previous = glam::DVec3::new(0.0, 64.0, 0.0);
    let position = glam::DVec3::new(1.0, 64.0, 0.0);
    let bounds = |alpha: f64| {
        let (lo, hi) = dropped_item_cull_box(previous.lerp(position, alpha), camera);
        (lo.to_array(), hi.to_array())
    };
    // The frame's start: the box stands at the item's previous position.
    assert_eq!(bounds(0.0), ([-0.625, 63.5, -0.625], [0.625, 64.75, 0.625]));
    // Halfway through the tick the box has travelled half the block.
    assert_eq!(bounds(0.5), ([-0.125, 63.5, -0.625], [1.125, 64.75, 0.625]));
    // And at its end it is where the old code put it on every frame.
    assert_eq!(bounds(1.0), ([0.375, 63.5, -0.625], [1.625, 64.75, 0.625]));
    // A falling item moves in y the same way: halfway down a 66 -> 65 drop
    // the box's floor is at 65.0, where the old code had the tick's 64.5.
    let (lo, hi) = dropped_item_cull_box(
        glam::DVec3::new(0.0, 66.0, 0.0).lerp(glam::DVec3::new(0.0, 65.0, 0.0), 0.5),
        camera,
    );
    assert!((lo.y - 65.0).abs() < 1e-6);
    assert!((hi.y - 66.25).abs() < 1e-6);
}

struct Charge;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Charge {
    fn register_item_tint_sources(
        &self,
        _: &mod_api::RegistrationContext,
        event: &mut mod_api::RegisterItemTintSourcesEvent<'_>,
    ) {
        event.sources.push("example:charge".into());
    }
    fn item_tint_source(&self, _: &dyn ClientHost, event: &mut mod_api::ItemTintSourceEvent<'_>) {
        if event.source == "example:charge" {
            event.color = match event.stack.count() {
                1 => {
                    (match event.config.get("low") {
                        Some(horizon_core::nbt::Tag::Long(v)) => *v,
                        _ => 0,
                    }) as u32
                }
                _ => 0xFF11_2233,
            };
        }
    }
}

/// A mod's item model type: a cell that draws `gui` in a screen and `ground` elsewhere, `full`
/// or `empty` by the stack, and reports the seed, the owner's type and the level it was told,
/// as names the test reads back.
struct Cell;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Cell {
    fn register_item_models(
        &self,
        _: &mod_api::RegistrationContext,
        event: &mut mod_api::RegisterItemModelsEvent<'_>,
    ) {
        event.models.push("cellmod:cell".into());
    }
    fn item_model_update(&self, _: &dyn ClientHost, event: &mut mod_api::ItemModelUpdateEvent<'_>) {
        if event.kind != "cellmod:cell" {
            return;
        }
        let place = match event.display {
            mod_api::ItemDisplayContext::Gui => "gui",
            _ => "ground",
        };
        let fill = if event.stack.count() > 1 {
            "full"
        } else {
            "empty"
        };
        event.models.push(format!("{place}/{fill}"));
        event.models.push(format!("seed {}", event.seed));
        if let Some(owner) = event.owner {
            event.models.push(format!("owner {}", owner.entity_type));
        }
        if let Some(level) = event.level {
            event.models.push(format!("level {}", level.dimension));
        }
    }
}

/// A mod registers its item model type once at start, and the game's resolver gives it what
/// `ItemModel.update` reads: the stack, where the item is drawn, its owner and level when it
/// has them, and the seed. Another type, or no mod, draws nothing.
#[test]
#[ignore = "daily"]
fn a_mods_item_model_type_answers_with_the_draws_context() {
    use horizon_assets::item_model::{Context, DisplayContext, LevelState, OwnerState};
    use mod_api::__private::game::*;
    let config =
        horizon_core::json_nbt::json_to_tag(&serde_json::json!({"type": "cellmod:cell"})).unwrap();
    let owner = OwnerState {
        entity_type: "minecraft:zombie".into(),
        ..OwnerState::default()
    };
    let level = LevelState {
        dimension: "minecraft:the_nether".into(),
        ..LevelState::default()
    };
    let in_screen = Context {
        display: DisplayContext::Gui,
        owner: None,
        level: None,
        seed: 7,
    };
    let on_ground = Context {
        display: DisplayContext::Ground,
        owner: Some(&owner),
        level: Some(&level),
        seed: 42,
    };
    let drawn = |env: &Env<'_, '_>, kind: &str, count: i32, ctx: &Context<'_>| {
        let mut models = Vec::new();
        env.item_model_update(
            kind,
            &config,
            &StackView::new("minecraft:stick", count),
            ctx,
            &mut models,
        );
        models
    };
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("cellmod", Box::new(Cell))].into();
    mod_platform::testing::with_mods(mods, || {
        let mut types = Vec::new();
        Game::native_register_item_models(&mod_api::RegistrationContext::new(), &mut types);
        assert_eq!(types, ["cellmod:cell"]);
        super::super::native_entity_refs::tests::with_game(|game| {
            let env = Env { game };
            assert_eq!(
                drawn(&env, "cellmod:cell", 1, &in_screen),
                ["gui/empty", "seed 7"]
            );
            assert_eq!(
                drawn(&env, "cellmod:cell", 2, &on_ground),
                [
                    "ground/full",
                    "seed 42",
                    "owner minecraft:zombie",
                    "level minecraft:the_nether"
                ]
            );
            assert!(drawn(&env, "othermod:cell", 2, &on_ground).is_empty());
        });
    });
    mod_platform::testing::with_mods(Vec::new().into(), || {
        super::super::native_entity_refs::tests::with_game(|game| {
            assert!(drawn(&Env { game }, "cellmod:cell", 2, &on_ground).is_empty());
        });
    });
}

/// A mod registers its item tint source once at start.
#[test]
fn a_mod_registers_its_item_tint_source() {
    use mod_api::__private::game::*;
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("charge", Box::new(Charge))].into();
    mod_platform::testing::with_mods(mods, || {
        let mut sources = Vec::new();
        Game::native_register_item_tint_sources(&mod_api::RegistrationContext::new(), &mut sources);
        assert_eq!(sources, ["example:charge"]);
    });
}

/// The resolver reads a mod's colour per stack, white for another's or with no mod.
#[test]
#[ignore = "daily"]
fn item_tint_source_reads_the_mods_colour() {
    let config = horizon_core::json_nbt::json_to_tag(
        &serde_json::json!({"type": "example:charge", "low": 0xFFAA_BBCC_u32}),
    )
    .unwrap();
    let one = StackView::new("minecraft:stick", 1);
    let two = StackView::new("minecraft:stick", 2);
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("charge", Box::new(Charge))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let env = Env { game };
            let color = |source, stack| env.item_tint_source(source, &config, stack) as u32;
            assert_eq!(color("example:charge", &one), 0xFFAA_BBCC);
            assert_eq!(color("example:charge", &two), 0xFF11_2233);
            assert_eq!(color("other:charge", &one), 0xFFFF_FFFF);
        });
    });
    mod_platform::testing::with_mods(Vec::new().into(), || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let env = Env { game };
            assert_eq!(env.item_tint_source("example:charge", &config, &one), -1);
        });
    });
}

/// `PotionContents.getColorOptional` over `getAllEffects`: a held potion's
/// tint mixes its potion's effects and its visible custom effects alike.
#[test]
#[ignore = "daily"]
fn the_held_potion_tint_mixes_custom_effects() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let env = Env { game };
        let glowing = |extra: serde_json::Value| {
            let mut effect = json!({"id": "minecraft:glowing", "amplifier": 1});
            effect.as_object_mut().unwrap().extend(
                extra
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
            effect
        };
        // Water has no effects of its own: the custom glowing alone tints (0x94A061).
        let contents = json!({"potion": "minecraft:water", "custom_effects": [glowing(json!({}))]});
        assert_eq!(
            env.potion_effect_color(&contents),
            Some(0xFF94_A061_u32 as i32)
        );
        // Strong poison (poison II, 0x87A363) mixed with glowing II by amplifier+1 weights.
        let contents =
            json!({"potion": "minecraft:strong_poison", "custom_effects": [glowing(json!({}))]});
        assert_eq!(
            env.potion_effect_color(&contents),
            Some(0xFF8D_A162_u32 as i32)
        );
        // A hidden custom effect contributes nothing.
        let hidden = glowing(json!({"show_particles": false}));
        let contents =
            json!({"potion": "minecraft:strong_poison", "custom_effects": [hidden.clone()]});
        assert_eq!(
            env.potion_effect_color(&contents),
            Some(0xFF87_A363_u32 as i32)
        );
        let contents = json!({"potion": "minecraft:water", "custom_effects": [hidden]});
        assert_eq!(env.potion_effect_color(&contents), None);
        assert_eq!(env.potion_effect_color(&json!({})), None);
    });
}

#[test]
fn civil_dates_follow_the_gregorian_calendar() {
    assert_eq!(civil(0), (1970, 1, 1));
    assert_eq!(civil(19_716), (2023, 12, 25));
    assert_eq!(civil(11_016), (2000, 2, 29));
}

#[test]
fn a_shield_is_used_for_the_vanilla_s_time() {
    // Item.getUseDuration: an item with `blocks_attacks` (a shield) is
    // used for 72000 ticks, so its use animation (the arm held up)
    // runs instead of ending at once (arismoko/horizon#2289).
    let mut shield = Components::new();
    shield.insert("minecraft:blocks_attacks".into(), json!({}));
    assert_eq!(use_duration(ComponentsView::of(&shield)), 72_000);
    // Food is used for as long as it takes to eat it.
    let mut food = Components::new();
    food.insert(
        "minecraft:consumable".into(),
        json!({"consume_seconds": 1.6}),
    );
    assert_eq!(use_duration(ComponentsView::of(&food)), 32);
    // The bow keeps its own use time.
    let mut bow = Components::new();
    bow.insert("minecraft:item_model".into(), json!("minecraft:bow"));
    assert_eq!(use_duration(ComponentsView::of(&bow)), 72_000);
    // Anything else is not used at all.
    assert_eq!(use_duration(ComponentsView::of(&Components::new())), 0);
}

/// `GuiGraphicsExtractor.item`'s catch details: in force while the
/// item draws (so a panic's report names it), restored after, a panic
/// included.
#[test]
fn a_crash_report_names_the_item_only_while_it_draws() {
    use horizon_client::crash::{DrawnItem, drawn_item_details};
    let stack = ItemStack::new("minecraft:diamond", 5);
    let expected = [
        ("Item Type", "minecraft:diamond"),
        ("Item Components", "{}"),
        ("Item Foil", "true"),
    ]
    .map(|(key, value)| (key.to_owned(), value.to_owned()));
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _outer = DrawnItem::enter(&stack, Some(true));
        {
            let _inner = DrawnItem::enter(&ItemStack::new("minecraft:stick", 1), None);
            assert_eq!(drawn_item_details()[0].1, "minecraft:stick");
        }
        assert_eq!(drawn_item_details(), expected);
        let report = horizon_client::crash::system_details("client");
        assert!(expected.iter().all(|detail| report.contains(detail)));
        panic!("item draw panic");
    }));
    let payload = panicked.expect_err("the draw panicked");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"item draw panic"));
    assert!(drawn_item_details().is_empty(), "restored after the draw");
}
