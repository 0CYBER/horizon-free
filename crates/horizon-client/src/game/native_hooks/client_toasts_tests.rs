#![cfg(test)]
//! `ToastsClientHost::add_toast` (#21557): a mod's toast goes through
//! `toast_add` once, takes slots beside the game's toasts and waits for them
//! in order; a token replaces only its own mod's toast.
use super::client_toasts::ModToasts;
use horizon_client::hud::{HudAtlas, HudBatch};
use mod_api::{AddToastError, ClientHost, Flow, Hooks, ModEntry, ModToast, Text, ToastAddEvent};
use mod_platform::content::crash::{ModCall, enter_native_mod};

fn toast(title: &str) -> ModToast {
    ModToast::new(Text::literal(title))
}

fn atlas() -> HudAtlas {
    let resources =
        horizon_client::resource_source::ResourceSource::indexed(std::default::Default::default());
    HudAtlas::build(&resources).unwrap()
}

fn added_by(toasts: &mut ModToasts, id: &'static str, toast: ModToast) {
    let _call = enter_native_mod(ModCall {
        id,
        hook: "toast_test",
        part: None,
    });
    toasts.request(toast).unwrap();
    toasts.admit_all();
}

#[test]
fn a_token_replaces_only_its_own_mods_toast() {
    let mut toasts = ModToasts::default();
    added_by(&mut toasts, "alpha", toast("first").token("t"));
    added_by(&mut toasts, "beta", toast("other mod").token("t"));
    added_by(&mut toasts, "alpha", toast("no token"));
    added_by(&mut toasts, "alpha", toast("no token"));
    let replacement = toast("second")
        .description(Text::literal("line"))
        .display_time(9000)
        .token("t");
    added_by(&mut toasts, "alpha", replacement);
    assert_eq!(
        toasts.titles(),
        ["second", "other mod", "no token", "no token"]
    );
    assert_eq!(toasts.display_times(), [9000.0, 5000.0, 5000.0, 5000.0]);
}

#[test]
fn toasts_wait_in_order_for_free_slots() {
    let (mut toasts, atlas) = (ModToasts::default(), atlas());
    for title in ["a", "b", "c"] {
        added_by(&mut toasts, "alpha", toast(title));
    }
    // Every slot taken, as while a mod holds toasts.
    toasts.take_slots(0b11111, &atlas);
    assert_eq!(toasts.slots(), 0);
    // The game's toasts keep slots 0, 2 and 3.
    toasts.take_slots(0b01101, &atlas);
    assert_eq!(toasts.shown(), [Some(1), Some(4), None]);
    assert_eq!(toasts.slots(), 0b10010);
}

#[test]
fn a_tall_toast_takes_every_slot_it_covers() {
    let (mut toasts, atlas) = (ModToasts::default(), atlas());
    let lines = |n: usize| Text::literal(vec!["line"; n].join("\n"));
    // 20 + 3 rows of 12 is 56 GUI px: two slots.
    added_by(&mut toasts, "alpha", toast("tall").description(lines(3)));
    added_by(&mut toasts, "alpha", toast("short"));
    // Taller than the screen's five slots: it takes all of them.
    added_by(&mut toasts, "alpha", toast("huge").description(lines(40)));
    toasts.take_slots(0b00010, &atlas);
    assert_eq!(toasts.shown(), [Some(2), Some(0), None]);
    assert_eq!(toasts.slots(), 0b01101);
    let mut huge = ModToasts::default();
    added_by(&mut huge, "alpha", toast("huge").description(lines(40)));
    huge.take_slots(0, &atlas);
    assert_eq!(huge.slots(), 0b11111);
}

#[test]
fn a_taller_replacement_moves_instead_of_overlapping_its_neighbour() {
    let (mut toasts, atlas) = (ModToasts::default(), atlas());
    let lines = |n: usize| Text::literal(vec!["line"; n].join("\n"));
    added_by(&mut toasts, "alpha", toast("first").token("t"));
    added_by(&mut toasts, "alpha", toast("neighbour"));
    toasts.take_slots(0, &atlas);
    assert_eq!(toasts.shown(), [Some(0), Some(1)]);

    // Same-height replacement stays in place.
    added_by(&mut toasts, "alpha", toast("same").token("t"));
    toasts.take_slots(0, &atlas);
    assert_eq!(toasts.shown(), [Some(0), Some(1)]);

    // Growing to two slots cannot stay at slot 0 because slot 1 is occupied.
    added_by(
        &mut toasts,
        "alpha",
        toast("tall").description(lines(3)).token("t"),
    );
    toasts.take_slots(0, &atlas);
    assert_eq!(toasts.shown(), [Some(2), Some(1)]);
    assert_eq!(toasts.slots(), 0b01110);
}

#[test]
fn a_component_that_does_not_convert_is_refused() {
    let mut deep = Text::literal("deep");
    for _ in 0..mod_api::text::MAX_TEXT_DEPTH + 100 {
        let mut outer = Text::literal("");
        outer.children.push(deep);
        deep = outer;
    }
    let toasts = ModToasts::default();
    let answer = toasts.request(toast("title").description(deep.clone()));
    assert!(matches!(answer, Err(AddToastError::Text(_))), "{answer:?}");
    assert!(toasts.request(ModToast::new(deep)).is_err());
    assert_eq!(toasts.pending_count(), 0);
}

/// Cancels or edits the `Mod` toasts it hears of, and adds one more for "again".
struct Listener;
#[mod_api::__subscriptions]
impl Hooks for Listener {
    fn toast_add(&self, host: &dyn ClientHost, event: &mut ToastAddEvent<'_>) -> Flow {
        assert_eq!(event.kind, mod_api::ToastKind::Mod);
        if *event.title == Text::literal("cancel") {
            return Flow::Cancel;
        }
        if *event.title == Text::literal("again") {
            host.add_toast(toast("from the hook")).unwrap();
        }
        if *event.title == Text::literal("edit") {
            *event.title = Text::literal("edited");
        }
        Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn a_mods_toast_is_admitted_next_frame_and_a_server_has_none() {
    use crate::game::execution_role::ExecutionRole;
    let mods: mod_api::Mods = vec![ModEntry::new("toasts", Box::new(Listener))].into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let add = |game: &crate::game::Game, title: &str| {
                let host: &dyn ClientHost = game;
                host.add_toast(toast(title))
            };
            game.options.execution_role = ExecutionRole::IntegratedServer;
            assert_eq!(add(game, "server"), Err(AddToastError::Unavailable));
            game.options.execution_role = ExecutionRole::Client;
            for title in ["cancel", "edit", "again"] {
                add(game, title).unwrap();
            }
            assert!(game.mod_toasts.titles().is_empty(), "only queued");
            let mut batch = HudBatch::scratch([1000, 500]);
            game.draw_mod_toasts(&mut batch);
            assert_eq!(game.mod_toasts.titles(), ["edited", "again"]);
            assert_eq!(game.mod_toasts.shown(), [Some(0), Some(1)]);
            assert_eq!(game.toast_slots_used(), 0b11);
            // Added inside `toast_add`: the frame after.
            game.draw_mod_toasts(&mut batch);
            assert_eq!(
                game.mod_toasts.titles(),
                ["edited", "again", "from the hook"]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_mod_turned_off_loses_the_toasts_not_on_screen_yet() {
    struct Quiet;
    #[mod_api::__subscriptions]
    impl Hooks for Quiet {}
    use crate::game::execution_role::ExecutionRole;
    let mods: mod_api::Mods = vec![ModEntry::new("quiet", Box::new(Quiet))].into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.execution_role = ExecutionRole::Client;
            let mut batch = HudBatch::scratch([1000, 500]);
            let add = |game: &crate::game::Game, title: &str| {
                let _call = enter_native_mod(ModCall {
                    id: "quiet",
                    hook: "toast_test",
                    part: None,
                });
                game.add_mod_toast(toast(title)).unwrap();
            };
            for title in ["0", "1", "2", "3", "4", "waiting"] {
                add(game, title);
            }
            game.draw_mod_toasts(&mut batch);
            assert_eq!(game.mod_toasts.titles().len(), 6);
            add(game, "pending");
            assert!(mod_api::__private::set_mod_enabled("quiet", false));
            game.draw_mod_toasts(&mut batch);
            assert_eq!(game.mod_toasts.titles(), ["0", "1", "2", "3", "4"]);
        });
    });
}
