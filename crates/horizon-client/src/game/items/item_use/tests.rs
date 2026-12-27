use super::{
    bow_release_power, consumes_at_once, count_down, duration_leaving, held, held_use_pose,
    release_parts, start_of, tick_left, ticks_left, use_counter_leaving, use_pose,
};
use horizon_client::first_person::ItemPose;
use horizon_core::use_animation::UseAnimation;
use mod_api::{Identifier, ItemPart, ItemStack, ModEntry, Mods, Registrar, UseAnimationV2Event};
use std::sync::{Arc, atomic::Ordering};

/// A mob's use counter is 1 on the tick it starts and a bow's use lasts
/// 72000 ticks: 71995 left is 5 ticks in, counter 6 (what releasing
/// reports back as 71995), and more than the whole use is no ticks in.
#[test]
fn a_mobs_use_counter_leaves_the_remaining_ticks() {
    for (own, remaining, counter) in [
        (72_000, 71_995, 6),
        (72_000, 72_000, 1),
        (72_000, 1, 72_000),
        (72_000, 0, 72_001),
        (32, 40, 1),
        (32, -3, 36),
        (i32::MAX, i32::MIN, i32::MAX),
        // The extremes a mod may set on a 72000 tick use, which
        // `spear_use`'s tick test runs on.
        (72_000, i32::MIN, i32::MAX),
        (72_000, i32::MAX, 1),
        (72_000, -5, 72_006),
        (i32::MIN, i32::MIN, 1),
        (i32::MIN, i32::MAX, 1),
    ] {
        let got = use_counter_leaving(own, remaining);
        assert_eq!(got, counter, "{own} {remaining}");
        if remaining <= own && got < i32::MAX {
            // Read back the way a use reads its ticks left.
            assert_eq!(ticks_left(own, got.unsigned_abs() - 1), remaining);
        }
        // Reading the ticks left back never overflows either.
        ticks_left(own, got.unsigned_abs() - 1);
    }
}

#[test]
#[ignore = "daily"]
fn patched_bow_keeps_vanilla_animation_without_listener() {
    super::super::native_entity_refs::tests::with_client_game(|game| {
        use UseAnimation::*;
        for (id, expected) in [
            ("minecraft:bread", Eat),
            ("minecraft:milk_bucket", Drink),
            ("minecraft:shield", Block),
            ("minecraft:bow", Bow),
            ("minecraft:crossbow", Crossbow),
            ("minecraft:trident", Trident),
            ("minecraft:spyglass", Spyglass),
            ("minecraft:goat_horn", TootHorn),
            ("minecraft:brush", Brush),
            ("minecraft:bundle", Bundle),
            ("minecraft:iron_spear", Spear),
            ("minecraft:stick", None),
        ] {
            assert_eq!(
                game.item_use_animation(&horizon_client::items::ItemStack::new(id, 1)),
                expected,
                "{id}"
            );
        }
        let mut bow = horizon_client::items::ItemStack::new("minecraft:bow", 1);
        bow.data_mut().set_other(
            "minecraft:consumable",
            Some(horizon_core::nbt::Tag::compound([(
                "animation",
                horizon_core::nbt::Tag::String("drink".into()),
            )])),
        );
        assert_eq!(game.item_use_animation(&bow), UseAnimation::Bow);
    });
}

#[test]
#[ignore = "daily"]
fn a_stacks_use_animation_carries_the_mods_answer_on_both_sides() {
    use mod_api::{Hooks, Host};

    struct StickDrink;
    #[mod_api::horizon_part]
    impl ItemPart for StickDrink {
        fn use_animation_v2(&self, _: &dyn Host, event: &mut UseAnimationV2Event<'_>) {
            *event.animation = UseAnimation::Drink;
        }
    }
    struct Mod;
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let stick = r.item_key("minecraft:stick");
            r.item_part(stick, StickDrink);
        }
    }

    let mods: Mods = vec![ModEntry::new("test_anim", Box::new(Mod))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let host: &dyn Host = game;
            let bow = ItemStack::of(
                host.item_key(&Identifier::parse("minecraft:bow").unwrap())
                    .unwrap(),
            );
            let stick = ItemStack::of(
                host.item_key(&Identifier::parse("minecraft:stick").unwrap())
                    .unwrap(),
            );
            assert_eq!(bow.use_animation(host), UseAnimation::Bow);
            assert_eq!(stick.use_animation(host), UseAnimation::Drink);
        });
    });
    crate::game::api_values::install_parts(&[]).unwrap();
}

#[test]
#[ignore = "daily"]
fn an_older_use_animation_part_answers_on_the_client_before_the_newer_hook() {
    use mod_api::{ClientHost, Hooks, Host, UseAnimationEvent};

    struct Older;
    #[mod_api::horizon_part]
    impl ItemPart for Older {
        fn use_animation(&self, _: &dyn ClientHost, event: &mut UseAnimationEvent<'_>) {
            *event.animation = UseAnimation::Drink;
        }
    }
    struct Newer;
    #[mod_api::horizon_part]
    impl ItemPart for Newer {
        fn use_animation_v2(&self, _: &dyn Host, event: &mut UseAnimationV2Event<'_>) {
            assert_eq!(*event.animation, UseAnimation::Drink);
            *event.animation = UseAnimation::Bow;
        }
    }
    struct Mod;
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let stick = r.item_key("minecraft:stick");
            r.item_part(stick, Older);
            let bone = r.item_key("minecraft:bone");
            r.item_part(bone, Newer);
            r.item_part(bone, Older);
        }
    }

    let mods: Mods = vec![ModEntry::new("test_older_anim", Box::new(Mod))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let host: &dyn Host = game;
            let stack = |id| ItemStack::of(host.item_key(&Identifier::parse(id).unwrap()).unwrap());
            assert_eq!(
                stack("minecraft:stick").use_animation(host),
                UseAnimation::Drink
            );
            assert_eq!(
                stack("minecraft:bone").use_animation(host),
                UseAnimation::Bow
            );
        });
    });
    crate::game::api_values::install_parts(&[]).unwrap();
}

#[test]
#[ignore = "daily"]
fn a_use_animation_read_inside_the_part_is_not_asked_again() {
    use mod_api::{Hooks, Host};
    use std::sync::atomic::AtomicUsize;

    struct Reentrant {
        calls: Arc<AtomicUsize>,
        inner: Arc<std::sync::Mutex<Option<UseAnimation>>>,
    }
    #[mod_api::horizon_part]
    impl ItemPart for Reentrant {
        fn can_perform_action(
            &self,
            host: &dyn Host,
            event: &mut mod_api::CanPerformActionEvent<'_>,
        ) {
            assert_eq!(event.stack.use_animation(host), UseAnimation::None);
        }

        fn use_animation_v2(&self, host: &dyn Host, event: &mut UseAnimationV2Event<'_>) {
            self.calls.fetch_add(1, Ordering::Relaxed);
            *self.inner.lock().unwrap() = Some(event.stack.use_animation(host));
            *event.animation = UseAnimation::Drink;
        }
    }
    struct Mod {
        calls: Arc<AtomicUsize>,
        inner: Arc<std::sync::Mutex<Option<UseAnimation>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            let stick = r.item_key("minecraft:stick");
            r.item_part(
                stick,
                Reentrant {
                    calls: self.calls.clone(),
                    inner: self.inner.clone(),
                },
            );
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let inner = Arc::new(std::sync::Mutex::new(None));
    let mods: Mods = vec![ModEntry::new(
        "test_anim_reentry",
        Box::new(Mod {
            calls: calls.clone(),
            inner: inner.clone(),
        }),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let host: &dyn Host = game;
            let stick = ItemStack::of(
                host.item_key(&Identifier::parse("minecraft:stick").unwrap())
                    .unwrap(),
            );
            assert_eq!(stick.use_animation(host), UseAnimation::Drink);
            assert_eq!(*inner.lock().unwrap(), Some(UseAnimation::None));
            assert_eq!(calls.load(Ordering::Relaxed), 1);
        });
    });
    crate::game::api_values::install_parts(&[]).unwrap();
}

#[test]
#[ignore = "daily"]
fn item_animation_dispatches_vanilla_parts_and_refuses_invalid_spears() {
    use mod_api::{Hooks, Host};
    use std::sync::atomic::AtomicUsize;

    #[derive(Clone)]
    struct Part(Arc<AtomicUsize>);
    #[mod_api::horizon_part]
    impl ItemPart for Part {
        fn use_animation_v2(&self, _: &dyn Host, event: &mut UseAnimationV2Event<'_>) {
            self.0.fetch_add(1, Ordering::Relaxed);
            let expected = match mod_api::__private::item_key_id(event.stack.item()).unwrap() {
                "minecraft:bow" => UseAnimation::Bow,
                "minecraft:crossbow" => UseAnimation::Crossbow,
                "minecraft:trident" => UseAnimation::Trident,
                "minecraft:brush" => UseAnimation::Brush,
                "minecraft:wooden_spear"
                    if event.stack.components().is_none_or(|d| {
                        d.as_nbt()
                            .get(&"!minecraft:kinetic_weapon".into())
                            .is_none()
                    }) =>
                {
                    UseAnimation::Spear
                }
                "minecraft:stick"
                    if event.stack.components().is_some_and(|d| {
                        d.as_nbt().get(&"minecraft:kinetic_weapon".into()).is_some()
                    }) =>
                {
                    UseAnimation::Spear
                }
                _ => UseAnimation::None,
            };
            assert_eq!(*event.animation, expected);
            *event.animation = if mod_api::__private::item_key_id(event.stack.item()).unwrap()
                == "minecraft:stick"
                || event.stack.components().is_some_and(|d| {
                    d.as_nbt()
                        .get(&"!minecraft:kinetic_weapon".into())
                        .is_some()
                }) {
                UseAnimation::Spear
            } else {
                UseAnimation::Drink
            };
        }
    }
    struct Mod(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
            for id in [
                "minecraft:bow",
                "minecraft:crossbow",
                "minecraft:trident",
                "minecraft:brush",
                "minecraft:wooden_spear",
                "minecraft:stick",
            ] {
                let item = r.item_key(id);
                r.item_part(item, Part(self.0.clone()));
            }
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mut overridden_geometry = None;
    let mods: Mods = vec![ModEntry::new("animation", Box::new(Mod(calls.clone())))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            for id in [
                "minecraft:bow",
                "minecraft:crossbow",
                "minecraft:trident",
                "minecraft:brush",
                "minecraft:wooden_spear",
            ] {
                assert_eq!(
                    game.item_use_animation(&horizon_client::items::ItemStack::new(id, 1)),
                    UseAnimation::Drink
                );
            }
            assert_eq!(
                game.item_use_animation(&horizon_client::items::ItemStack::new(
                    "minecraft:stick",
                    1
                )),
                UseAnimation::None
            );
            let mut patched = horizon_client::items::ItemStack::new("minecraft:bow", 1);
            patched.data_mut().set_other(
                "minecraft:consumable",
                Some(horizon_core::nbt::Tag::compound([(
                    "animation",
                    horizon_core::nbt::Tag::String("drink".into()),
                )])),
            );
            assert_eq!(game.item_use_animation(&patched), UseAnimation::Drink);
            use horizon_core::nbt::Tag;
            let mut kinetic_stick = horizon_client::items::ItemStack::new("minecraft:stick", 1);
            kinetic_stick.data_mut().set_other(
                "minecraft:kinetic_weapon",
                Some(Tag::compound([("delay_ticks", Tag::Int(30))])),
            );
            assert!(matches!(
                game.item_use_state(&kinetic_stick),
                super::ItemUseState::Spear(_)
            ));
            let mut removed = horizon_client::items::ItemStack::new("minecraft:wooden_spear", 1);
            removed.data_mut().set_other(
                "!minecraft:kinetic_weapon",
                Some(Tag::Compound(Default::default())),
            );
            assert_eq!(game.item_use_animation(&removed), UseAnimation::None);
            assert_eq!(calls.load(Ordering::Relaxed), 9);
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            game.inventory[game.selected] =
                Some(horizon_client::items::ItemStack::new("minecraft:bow", 1));
            game.using = Some((game.selected, 0));
            game.tick_player_model();
            assert_eq!(
                game.player_model.as_ref().unwrap().extra.use_animation,
                UseAnimation::Drink
            );
            assert_eq!(calls.load(Ordering::Relaxed), 10);
            game.visible_hands[0].1 = game.inventory[game.selected].clone();
            game.use_duration = 72_000;
            let (overridden, _) = game.hand_geometry(0.0);
            assert_eq!(calls.load(Ordering::Relaxed), 11);
            // A scoped spear override on a component-patched ordinary item
            // must reach hand geometry without the old whitelist panic.
            game.inventory[game.selected] = Some(kinetic_stick);
            game.visible_hands[0].1 = game.inventory[game.selected].clone();
            let (kinetic_geometry, _) = game.hand_geometry(0.0);
            assert!(!kinetic_geometry.is_empty());
            overridden_geometry = Some(overridden);
        });
    });
    // The unmodified comparison owns a new resource graph and Parts snapshot.
    crate::game::api_values::install_parts(&[]).unwrap();
    super::super::native_entity_refs::tests::with_client_game(|game| {
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::ZERO,
            )
            .unwrap(),
        );
        game.inventory[game.selected] =
            Some(horizon_client::items::ItemStack::new("minecraft:bow", 1));
        game.using = Some((game.selected, 0));
        game.tick_player_model();
        game.visible_hands[0].1 = game.inventory[game.selected].clone();
        game.use_duration = 72_000;
        let (vanilla, _) = game.hand_geometry(0.0);
        let overridden = overridden_geometry.unwrap();
        assert!(!overridden.is_empty());
        assert_eq!(overridden.len(), vanilla.len());
        assert!(overridden.iter().zip(&vanilla).any(|(a, b)| a.pos != b.pos));
    });
}

/// `render_hand` draws in a hand that holds an item, where `render_arm`
/// never fires. What the mod drew is in the hand's vertices, in a run of
/// its own ahead of vanilla's, and it stays when the mod leaves vanilla's
/// hand out. The pose the mod sets moves vanilla's hand, not what it
/// drew. The empty off hand is asked too.
#[test]
#[ignore = "daily"]
fn a_mod_draws_in_a_hand_that_holds_an_item() {
    use mod_api::{ClientHost, Flow, Hand, Hooks, RenderHandEvent};
    use std::sync::{Mutex, atomic::AtomicBool};

    // One quad a block wide, a block in front of the eyes.
    const MARK: [[f32; 3]; 4] = [
        [0.0, 1.0, -1.0],
        [0.0, 0.0, -1.0],
        [1.0, 0.0, -1.0],
        [1.0, 1.0, -1.0],
    ];
    struct Mod {
        cancel: Arc<AtomicBool>,
        shift: Arc<AtomicBool>,
        asked: Arc<Mutex<Vec<(Hand, bool)>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn render_hand(&self, _: &dyn ClientHost, event: &mut RenderHandEvent<'_, '_>) -> Flow {
            let holds_an_item = event.render.stack.is_some();
            self.asked
                .lock()
                .unwrap()
                .push((event.render.hand, holds_an_item));
            if self.shift.load(Ordering::Relaxed) {
                event.render.translation[0] += 1.0;
            }
            // Draw in the hand that holds the sword only.
            if holds_an_item {
                let uv = [0.0, 0.0, 16.0, 16.0];
                assert!(event.draw.quad("block/stone", MARK, uv, 0xFF_FF_FF));
            }
            if self.cancel.load(Ordering::Relaxed) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }
    fn hold_a_sword(game: &mut crate::game::Game<'_>) {
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::ZERO,
            )
            .unwrap(),
        );
        game.inventory[game.selected] = Some(horizon_client::items::ItemStack::new(
            "minecraft:iron_sword",
            1,
        ));
        game.tick_player_model();
        game.visible_hands[0].1 = game.inventory[game.selected].clone();
    }

    let cancel = Arc::new(AtomicBool::new(false));
    let shift = Arc::new(AtomicBool::new(false));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let hooks = Mod {
        cancel: cancel.clone(),
        shift: shift.clone(),
        asked: asked.clone(),
    };
    let mods: Mods = vec![ModEntry::new("hand", Box::new(hooks))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    let mut drawn = None;
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            hold_a_sword(game);
            let kept = game.hand_geometry(0.0);
            shift.store(true, Ordering::Relaxed);
            let posed = game.hand_geometry(0.0).0;
            shift.store(false, Ordering::Relaxed);
            cancel.store(true, Ordering::Relaxed);
            drawn = Some((kept, posed, game.hand_geometry(0.0)));
        });
    });
    let ((kept, kept_runs), posed, (alone, alone_runs)) = drawn.unwrap();
    // Each frame both hands were asked, the empty off hand included.
    let frame = [(Hand::Main, true), (Hand::Off, false)];
    assert_eq!(*asked.lock().unwrap(), [frame, frame, frame].concat());
    // Cancelled: only the mod's quad, in a run with no rendered item id.
    assert!(!alone.is_empty());
    assert_eq!(alone_runs, [(0, 0)]);
    // The pose the mod set is not under its draw: the quad stays, and
    // vanilla's hand moves by the block asked along the view's x.
    assert_eq!(posed.len(), kept.len());
    let (quad, hand) = posed.split_at(alone.len());
    assert!(quad.iter().zip(&alone).all(|(a, b)| a.pos == b.pos));
    for (moved, still) in hand.iter().zip(&kept[alone.len()..]) {
        let by = (0..3)
            .map(|i| (moved.pos[i] - still.pos[i]).powi(2))
            .sum::<f32>()
            .sqrt();
        assert!((by - 1.0).abs() < 1e-4, "moved by {by}");
    }

    // The unmodified comparison owns a new resource graph and Parts snapshot.
    crate::game::api_values::install_parts(&[]).unwrap();
    super::super::native_entity_refs::tests::with_client_game(|game| {
        hold_a_sword(game);
        let (vanilla, vanilla_runs) = game.hand_geometry(0.0);
        assert!(!vanilla.is_empty());
        // Kept: the same quad first, then vanilla's hand exactly as without a mod.
        assert_eq!(kept.len(), alone.len() + vanilla.len());
        assert!(kept.iter().zip(&alone).all(|(a, b)| a.pos == b.pos));
        let hand = &kept[alone.len()..];
        assert!(hand.iter().zip(&vanilla).all(|(a, b)| a.pos == b.pos));
        let shifted = vanilla_runs
            .iter()
            .map(|&(start, id)| (start + alone.len() as u32, id));
        let runs = std::iter::once((0, 0)).chain(shifted).collect::<Vec<_>>();
        assert_eq!(kept_runs, runs);
    });
}

#[test]
#[ignore = "daily"]
fn both_held_hands_can_draw_the_resolved_player_skin() {
    use mod_api::prelude::DrawClientHost;
    use mod_api::{ClientHost, Flow, Hand, Hooks, ModelPart, RenderHandEvent};
    use std::sync::OnceLock;

    const ALEX: &str = "entity/player/slim/alex";
    const STEVE: &str = "entity/player/wide/steve";

    struct Mod(OnceLock<ModelPart>);
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn render_hand(&self, host: &dyn ClientHost, event: &mut RenderHandEvent<'_, '_>) -> Flow {
            assert!(event.render.stack.is_some());
            let (sprite, slim) = host.local_player_arm_skin().unwrap();
            assert!(slim, "an atlas fallback must not widen a slim arm");
            let model = self
                .0
                .get_or_init(|| host.bake_layer("minecraft:player_slim#main").unwrap());
            let arm_name = match event.render.hand {
                Hand::Main => "right_arm",
                Hand::Off => "left_arm",
            };
            let arm = model.get_child(arm_name).unwrap();
            assert!(event.draw.model_part(arm, sprite, 0xFFFFFF));
            Flow::Continue
        }
    }

    let mods: Mods = vec![ModEntry::new("hands", Box::new(Mod(OnceLock::new())))].into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            assert_eq!(DrawClientHost::local_player_arm_skin(game), None);
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::ZERO,
                )
                .unwrap(),
            );
            let stack = horizon_client::items::ItemStack::new("minecraft:iron_sword", 1);
            game.inventory[game.selected] = Some(stack.clone());
            game.offhand = Some(stack.clone());
            game.visible_hands[0].1 = Some(stack.clone());
            game.visible_hands[1].1 = Some(stack);
            game.tick_player_model();
            let model = game.player_model.as_mut().unwrap();
            model.skin = Some(ALEX.into());
            model.slim = true;

            for sprite in [ALEX, STEVE] {
                let rect = game.gui.atlas.sprites[sprite];
                assert_eq!(
                    DrawClientHost::local_player_arm_skin(game),
                    Some((sprite, true))
                );
                let (vertices, runs) = game.hand_geometry(0.0);
                let &[(main_arm, _), (main_item, _), (off_arm, _), (off_item, _)] = runs.as_slice()
                else {
                    panic!("expected two arm/item pairs, got {runs:?}");
                };
                assert!(main_arm < main_item && main_item < off_arm);
                assert!(off_arm < off_item && (off_item as usize) < vertices.len());
                for (start, end) in [(main_arm, main_item), (off_arm, off_item)] {
                    assert!(vertices[start as usize..end as usize].iter().all(|v| {
                        (rect.u0..=rect.u1).contains(&v.uv[0])
                            && (rect.v0..=rect.v1).contains(&v.uv[1])
                    }));
                }
                game.gui.atlas.sprites.remove(sprite);
            }
            assert_eq!(DrawClientHost::local_player_arm_skin(game), None);
        });
    });
}

#[test]
fn a_use_runs_out_on_its_last_tick() {
    // a 32 tick food: ticks 0 to 30 go on, the 32nd tick finishes it.
    assert_eq!(count_down(0, 32), Some(1));
    assert_eq!(count_down(30, 32), Some(31));
    assert_eq!(count_down(31, 32), None);
    // a one tick use finishes on its first tick.
    assert_eq!(count_down(0, 1), None);
    // no time, or one below what was used, waits for the release.
    assert_eq!(count_down(0, 0), Some(1));
    assert_eq!(count_down(10, 4), Some(11));
    assert_eq!(count_down(5, 72_000), Some(6));
}

#[test]
fn a_started_use_finishes_after_its_duration() {
    // start at 0 ticks, count down each tick, finish when it runs out.
    for duration in [1, 16, 32, 40] {
        let (mut ticks, mut ticked) = (0, 0);
        while let Some(next) = count_down(ticks, duration) {
            ticks = next;
            ticked += 1;
        }
        assert_eq!(ticked + 1, duration);
    }
}

#[test]
fn a_start_below_0_refuses_the_use_and_a_mods_0_runs_out() {
    // a cancel or a time below 0 refuses it.
    assert_eq!(start_of(32, 32, true), None);
    assert_eq!(start_of(32, -1, false), None);
    assert_eq!(start_of(0, -1, false), None);
    // a mod's 0 starts it, and its first tick runs it out.
    assert_eq!(start_of(32, 0, false), Some(true));
    let (left, set) = tick_left(0, 0, false, true);
    assert!(!(left > 0 || !set));
    // an item's own 0 (an eye of ender) goes on, as a changed time does.
    assert_eq!(start_of(0, 0, false), Some(false));
    let (left, set) = tick_left(0, 0, false, false);
    assert!(left > 0 || !set);
    assert_eq!(start_of(32, 64, false), Some(false));
}

#[test]
fn a_tick_moves_the_end_of_a_use() {
    // a 32 tick use, 10 ticks in: 22 left.
    assert_eq!(ticks_left(32, 10), 22);
    // a mod leaves 1 tick: the next tick finishes it.
    let duration = duration_leaving(10, 1);
    assert_eq!(count_down(10, duration), None);
    // or 30 more: it goes on to tick 40.
    let duration = duration_leaving(10, 30);
    assert_eq!(duration, 40);
    assert_eq!(count_down(38, duration), Some(39));
    assert_eq!(count_down(39, duration), None);
    // left as it was, nothing moves.
    assert_eq!(duration_leaving(10, ticks_left(32, 10)), 32);
}

#[test]
fn a_tick_of_no_time_left_runs_the_use_out() {
    let goes_on = |(left, set): (i32, bool)| left > 0 || !set;
    // untouched, a use goes on, even one of no time (an eye of ender).
    assert_eq!(tick_left(20, 20, false, false), (20, false));
    assert!(goes_on(tick_left(-3, -3, false, false)));
    // a mod's ticks left go on while above 0.
    assert_eq!(tick_left(20, 5, false, false), (5, true));
    assert!(goes_on(tick_left(20, 5, false, false)));
    // a cancel is -1 left, and it or 0 or less set runs the use out.
    assert_eq!(tick_left(20, 20, true, false), (-1, true));
    assert!(!goes_on(tick_left(20, 0, false, false)));
    assert!(!goes_on(tick_left(20, -1, false, false)));
    // a use a mod ran out stays out on the next ticks (a crossbow frozen).
    assert!(!goes_on(tick_left(-1, -1, false, true)));
    // and goes on again if a mod gives it ticks back.
    assert!(goes_on(tick_left(-1, 10, false, true)));
}

#[test]
fn a_release_runs_what_vanilla_runs() {
    // let go: the item's release and the spyglass's sound.
    assert_eq!(release_parts(false, false), (true, true));
    // a mod's Stop canceled: neither.
    assert_eq!(release_parts(true, false), (false, false));
    // another item in the hand: no release (Horizon still lowers a spyglass).
    assert_eq!(release_parts(false, true), (false, true));
}

#[test]
fn bow_release_respects_charge_cancel_and_ammo() {
    assert_eq!(bow_release_power(true, 20, false), Some(1.0));
    assert_eq!(bow_release_power(true, 10, false), Some(5.0 / 12.0));
    assert_eq!(bow_release_power(true, 0, false), None);
    assert_eq!(bow_release_power(true, -1, false), None);
    assert_eq!(bow_release_power(true, 20, true), None);
    assert_eq!(bow_release_power(false, 20, false), None);
}

#[test]
fn a_moved_end_moves_the_charge() {
    // a bow held 10 ticks of 72000: 10, as vanilla's.
    assert_eq!(held(72_000, ticks_left(72_000, 10)), 10);
    // a mod's Tick leaves 71000 at tick 10: it counts as held 1000.
    assert_eq!(
        held(72_000, ticks_left(duration_leaving(10, 71_000), 10)),
        1000
    );
    // more ticks left than the item's own time: not held at all.
    assert_eq!(held(72_000, 80_000), 0);
}

#[test]
fn a_release_tells_how_long_the_item_was_held() {
    // a bow-like item held 25 ticks of 72000: the time left gives the charge back.
    let left = ticks_left(72_000, 25);
    assert_eq!(left, 71_975);
    assert_eq!(72_000 - left, 25);
    // released at once.
    assert_eq!(ticks_left(72_000, 0), 72_000);
}

#[test]
fn a_food_of_no_time_is_eaten_at_once() {
    assert!(consumes_at_once(0));
    assert!(consumes_at_once(-3));
    assert!(!consumes_at_once(1));
    assert!(!consumes_at_once(32));
}

#[test]
fn a_use_animation_picks_the_hand_pose() {
    let pose = |animation| use_pose(animation, 12.0, 32.0, 0.5);
    assert!(matches!(
        pose(UseAnimation::Drink),
        ItemPose::Eat { remaining, duration, partial }
            if (remaining, duration, partial) == (12.0, 32.0, 0.5)
    ));
    // ticks used: 32 - (12 - 0.5 + 1).
    assert!(matches!(pose(UseAnimation::Bow), ItemPose::Bow { ticks_used } if ticks_used == 19.5));
    assert!(matches!(
        pose(UseAnimation::Trident),
        ItemPose::Trident { ticks_used } if ticks_used == 19.5
    ));
    assert!(matches!(
        pose(UseAnimation::Brush),
        ItemPose::Brush { remaining, partial } if (remaining, partial) == (12.0, 0.5)
    ));
    for animation in [
        UseAnimation::None,
        UseAnimation::Block,
        UseAnimation::Spyglass,
    ] {
        assert!(matches!(pose(animation), ItemPose::Using));
    }
    // BLOCK turns a sword across the body but leaves a `ShieldItem` as it is.
    assert!(matches!(
        held_use_pose(UseAnimation::Block, false, 12.0, 32.0, 0.5),
        ItemPose::Block
    ));
    assert!(matches!(
        held_use_pose(UseAnimation::Block, true, 12.0, 32.0, 0.5),
        ItemPose::Using
    ));
}
