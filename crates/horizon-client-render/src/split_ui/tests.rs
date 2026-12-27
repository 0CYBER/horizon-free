use super::*;
use crate::bundled_text::bundled;

const SIZE: (f32, f32) = (427.0, 300.0);

fn screen(players: usize) -> SplitUi {
    SplitUi {
        live: Some(Draft::everyone_here(
            players,
            Placement::Free(Some(([0, 0], [2000, 1200]))),
            0,
            0,
        )),
        monitors: vec![
            Monitor {
                name: "Built-in".into(),
                at: [0, 0],
                size: [3024, 1964],
                scale: 2.0,
            },
            Monitor {
                name: "TV".into(),
                at: [3024, 0],
                size: [1920, 1080],
                scale: 1.0,
            },
        ],
        main: "Built-in".into(),
        names: (1..=players).map(|n| format!("P{n}")).collect(),
        on: true,
        ..Default::default()
    }
}

fn labels(ui: &SplitUi) -> Vec<String> {
    ui.buttons(SIZE.0, SIZE.1)
        .into_iter()
        .map(|b| b.1)
        .collect()
}

#[test]
fn off_only_the_switch_and_done() {
    let mut ui = screen(2);
    ui.on = false;
    assert_eq!(labels(&ui), ["Splitscreen: Off", "Done"]);
    let r = rect(&ui, "Splitscreen: Off");
    assert!(matches!(
        ui.click((r[0] + 1.0, r[1] + 1.0), SIZE, false),
        Click::Switch
    ));
}

fn rect(ui: &SplitUi, label: &str) -> [f32; 4] {
    ui.buttons(SIZE.0, SIZE.1)
        .into_iter()
        .find(|(_, l, _, _)| l == label)
        .unwrap_or_else(|| panic!("no {label}"))
        .0
}

fn press(ui: &mut SplitUi, label: &str) {
    let r = rect(ui, label);
    ui.click((r[0] + 1.0, r[1] + 1.0), SIZE, false);
}

#[test]
fn move_a_player_then_apply() {
    let mut ui = screen(2);
    press(&mut ui, "P2");
    press(&mut ui, "Fill Monitor 2");
    // Nothing applied yet: the draft only.
    assert_eq!(ui.apply, None);
    assert_eq!(ui.live.as_ref().unwrap().players, [1, 1]);
    press(&mut ui, "Apply");
    let applied = ui.apply.take().unwrap();
    assert_eq!(applied.players, [1, 2]);
    assert_eq!(applied.windows[1].placement, Placement::Fill("TV".into()));
}

#[test]
fn revert_drops_the_draft() {
    let mut ui = screen(2);
    press(&mut ui, "P2");
    press(&mut ui, "New window");
    assert!(ui.edit.is_some());
    press(&mut ui, "Revert");
    assert!(ui.edit.is_none());
    // Done closes and forgets the selection.
    press(&mut ui, "Done");
    assert_eq!(ui.selected, None);
}

#[test]
fn tiles_split_the_window_on_the_map() {
    let ui = screen(2);
    let (monitors, windows, tiles) = ui.map(SIZE.0, SIZE.1);
    assert_eq!(monitors.len(), 2);
    assert_eq!(windows.len(), 1);
    // Two halves of Window 1, side by side.
    let (a, b) = (tiles[0].1, tiles[1].1);
    assert!((a[2] - b[2]).abs() < 0.01);
    assert!((a[0] + a[2] - b[0]).abs() < 0.01);
}

#[test]
fn a_window_over_another_takes_the_click() {
    let mut ui = screen(2);
    // P2 in a new window, opened over Window 1's corner.
    press(&mut ui, "P2");
    press(&mut ui, "New window");
    press(&mut ui, "Apply");
    ui.live = ui.apply.take();
    press(&mut ui, "P2");
    assert_eq!(ui.selected, Some(1));
}

#[test]
fn one_window_button_cycles_through_the_windows() {
    let mut ui = screen(4);
    // P2, P3, P4 each in a new window: Windows 2, 3, 4.
    for p in ["P2", "P3", "P4"] {
        press(&mut ui, p);
        press(&mut ui, "New window");
    }
    press(&mut ui, "P2");
    let windows = |ui: &SplitUi| -> Vec<String> {
        labels(ui)
            .into_iter()
            .filter(|l| l.starts_with("Window "))
            .collect()
    };
    assert_eq!(windows(&ui), ["Window 3"]);
    press(&mut ui, "Window 3");
    assert_eq!(windows(&ui), ["Window 4"]);
    press(&mut ui, "Window 4");
    // Past the last: back to Window 1, then on.
    assert_eq!(windows(&ui), ["Window 1"]);
    press(&mut ui, "Window 1");
    assert_eq!(ui.edit.as_ref().unwrap().players[1], 1);
    assert!(labels(&ui).contains(&"New window".to_owned()));
}

#[test]
fn windows_hold_still_until_apply() {
    let mut ui = screen(3);
    // Playing now: P2 in Window 2, P3 in Window 3.
    let live = ui.live.as_mut().unwrap();
    live.place_player(1, Spot::New);
    live.place_player(2, Spot::New);
    let numbers = |ui: &SplitUi| -> Vec<u8> {
        ui.draft()
            .unwrap()
            .windows
            .iter()
            .map(|w| w.number)
            .collect()
    };
    let next = |ui: &SplitUi| {
        labels(ui)
            .into_iter()
            .find(|l| l.starts_with("Window "))
            .unwrap()
    };
    // P2 into Window 1: Window 2 is open now, so it stays (empty) until Apply, and the
    // window button's list holds still: from Window 1 on to 2, then 3.
    press(&mut ui, "P2");
    let to = next(&ui);
    press(&mut ui, &to);
    assert_eq!(ui.edit.as_ref().unwrap().players[1], 3);
    press(&mut ui, "Window 1");
    assert_eq!(
        (numbers(&ui), next(&ui)),
        (vec![1, 2, 3], "Window 2".to_owned())
    );
    // A window the draft adds goes as soon as nobody is in it: never open, nothing to close.
    press(&mut ui, "New window");
    assert_eq!(numbers(&ui), [1, 2, 3, 4]);
    let to = next(&ui); // Window 1
    press(&mut ui, &to);
    assert_eq!(numbers(&ui), [1, 2, 3]);
    // Apply closes the emptied one.
    press(&mut ui, "Apply");
    let applied = ui.apply.as_ref().unwrap();
    assert_eq!(
        applied.windows.iter().map(|w| w.number).collect::<Vec<_>>(),
        [1, 3]
    );
}

#[test]
fn names_says_what_the_game_shows_and_asks_it_to_change() {
    let mut ui = screen(2);
    ui.names_shown = true;
    assert!(labels(&ui).contains(&"Names: On".to_owned()));
    press(&mut ui, "Names: On");
    assert!(ui.toggle_names);
    // Nothing else changes: no draft.
    assert_eq!(ui.edit, None);
}

#[test]
fn dropped_on_a_player_in_another_window_it_joins_that_window() {
    // Adam (P1) in Window 1, Sam (P2) in Window 2: Sam dropped on Adam joins Window 1;
    // Adam stays there too (they used to swap).
    let mut ui = screen(2);
    ui.live.as_mut().unwrap().place_player(1, Spot::New);
    let (p2, p1) = (rect(&ui, "P2"), rect(&ui, "P1"));
    ui.click((p2[0] + 2.0, p2[1] + 2.0), SIZE, false);
    ui.click((p1[0] + 2.0, p1[1] + 2.0), SIZE, true);
    assert!(ui.release());
    let draft = ui.edit.as_ref().unwrap();
    assert_eq!(draft.players, [1, 1]);
    // Its first half: before Adam.
    assert_eq!(ordered(&draft.order, 2), [1, 0]);
}

#[test]
fn any_move_and_its_reverse_leave_nothing_to_apply() {
    // A fixed pseudo-random walk: layouts of 2 to 5 players over up to 3 windows, then one
    // player moved anywhere (another window, a place among its players, a new window) and
    // moved back to its window and its place there.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for case in 0..2000 {
        let players = 2 + next(4);
        let mut ui = screen(players);
        let live = ui.live.as_mut().unwrap();
        for i in 1..players {
            match next(3) {
                0 => live.place_player(i, Spot::New),
                1 => {
                    let n = live.windows[next(live.windows.len())].number;
                    live.place_player(i, Spot::Window(n));
                }
                _ => {}
            }
            let n = live.players[i];
            let k = next(live.sharing(i, n).len() + 1);
            live.put_at(i, k);
        }
        let i = next(players);
        let live = ui.live.clone().unwrap();
        let home = live.players[i];
        // Its place: how many of its window's players come before it.
        let place = ordered(&live.order, players)
            .into_iter()
            .filter(|&p| live.players[p] == home)
            .position(|p| p == i)
            .unwrap();
        let to = match next(3) {
            0 => Drop::At(Spot::New),
            1 => {
                let n = live.windows[next(live.windows.len())].number;
                let k = next(live.sharing(i, n).len() + 1);
                Drop::Place(n, k)
            }
            _ => Drop::At(Spot::Window(live.windows[next(live.windows.len())].number)),
        };
        match to.clone() {
            Drop::At(spot) => ui.place(i, spot),
            Drop::Place(n, k) => ui.place_at(i, n, k),
        }
        ui.place_at(i, home, place);
        assert!(
            !ui.changed(),
            "case {case}: {players} players, P{} to {to:?} and back\nlive {live:?}\nedit {:?}",
            i + 1,
            ui.edit
        );
    }
}

#[test]
fn the_switch_turns_off_only_once_p1_plays_alone() {
    let mut ui = screen(2);
    ui.on = true;
    let switch = |ui: &SplitUi| {
        ui.buttons(SIZE.0, SIZE.1)
            .into_iter()
            .find(|b| b.2 == Target::Switch)
            .unwrap()
            .3
    };
    assert!(!switch(&ui), "two players: off is greyed");
    ui.names.truncate(1);
    assert!(switch(&ui));
}

#[test]
fn three_in_a_window_dragged_and_back_nothing_changed() {
    let mut ui = screen(3);
    let centre = |r: [f32; 4]| (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    // Pressed, P3 is selected and the map makes room for the move row: measure after.
    ui.click(centre(rect(&ui, "P3")), SIZE, false);
    let (p3, p1) = (rect(&ui, "P3"), rect(&ui, "P1"));
    // P3 to where P1's view is: it takes that place.
    ui.click(centre(p1), SIZE, true);
    assert!(ui.release());
    assert_eq!(ordered(&ui.edit.as_ref().unwrap().order, 3)[0], 2);
    assert!(rect(&ui, "P3") != p3, "it moved on the map");
    // Back to where its view was: as it was.
    let now = rect(&ui, "P3");
    ui.click(centre(now), SIZE, false);
    ui.click(centre(p3), SIZE, true);
    assert!(ui.release());
    assert!(!ui.changed(), "{:?}", ui.edit);
}

#[test]
fn dragged_back_where_it_was_nothing_changed() {
    let mut ui = screen(2);
    ui.live.as_mut().unwrap().place_player(1, Spot::New);
    let window2 = ui
        .map(SIZE.0, SIZE.1)
        .1
        .iter()
        .find(|(n, _)| *n == 2)
        .unwrap()
        .1;
    let (p2, p1) = (rect(&ui, "P2"), rect(&ui, "P1"));
    ui.click((p2[0] + 2.0, p2[1] + 2.0), SIZE, false);
    ui.click((p1[0] + 2.0, p1[1] + 2.0), SIZE, true);
    assert!(ui.release());
    // Back into Window 2, emptied in the draft: where it was, so nothing to apply.
    let p2 = rect(&ui, "P2");
    ui.click((p2[0] + 2.0, p2[1] + 2.0), SIZE, false);
    ui.click(
        (window2[0] + window2[2] / 2.0, window2[1] + window2[3] / 2.0),
        SIZE,
        true,
    );
    assert!(ui.release(), "dropped into Window 2");
    assert_eq!(ui.draft().unwrap().players, [1, 2]);
    assert!(!ui.changed());
}

#[test]
fn a_tile_under_a_window_is_pressed_where_it_shows() {
    // P3 in a new window over the middle of Window 1: P2's tile, partly under it, still
    // answers at the middle of what shows of it.
    let mut ui = screen(3);
    press(&mut ui, "P3");
    press(&mut ui, "New window");
    press(&mut ui, "Apply");
    ui.live = ui.apply.take();
    let [x, y, w, h] = rect(&ui, "P2");
    ui.click((x + w / 2.0, y + h / 2.0), SIZE, false);
    assert_eq!(ui.selected, Some(1));
}

/// Wayland: Window 1's place is unknown, and P2's window is to fill the monitor the map shows
/// it on (`Fill Monitor 1`), before and after Apply.
#[test]
fn p1_is_still_picked_with_a_window_filling_the_first_monitor() {
    let mut ui = screen(2);
    ui.main = String::new();
    ui.unplaced = true;
    press(&mut ui, "P2");
    press(&mut ui, "Fill Monitor 1");
    press(&mut ui, "P1");
    assert_eq!(ui.selected, Some(0));
    press(&mut ui, "Apply");
    ui.live = ui.apply.take();
    press(&mut ui, "P2");
    press(&mut ui, "P1");
    assert_eq!(ui.selected, Some(0));
    press(&mut ui, "Window 2");
    assert_eq!(ui.draft().unwrap().players, [2, 2]);
}

/// Windows on one another, as a desktop that reports places can have them: each player's
/// button is its own, for a click and for a controller.
#[test]
fn players_in_windows_on_the_same_place_are_each_picked() {
    for n in [2, 4, 16] {
        let mut ui = screen(n);
        let window = |number| crate::split_layout::Window {
            number,
            placement: Placement::Free(Some(([0, 0], [1000, 600]))),
        };
        let draft = ui.live.as_mut().unwrap();
        draft.windows = (1..=n as u8).map(window).collect();
        draft.players = (1..=n as u8).collect();
        for i in 0..n {
            let (x, y) = centre(&ui, &format!("P{}", i + 1));
            ui.click((x, y), SIZE, false);
            assert_eq!(ui.selected, Some(i), "{n} players");
            ui.release();
            assert!(ui.pad_pick_up((x, y)));
            assert_eq!(ui.held.as_ref().map(|h| h.player), Some(i), "{n} players");
            ui.held = None;
        }
    }
}

/// A covered player's button can stand outside its own tile: pressed, nudged within the
/// button and let go, the player stays where it is (no new window drafted).
#[test]
fn a_raised_button_nudged_and_let_go_moves_nobody() {
    for n in [2, 3, 4, 16] {
        let mut ui = screen(n);
        let window = |number| crate::split_layout::Window {
            number,
            placement: Placement::Free(Some(([0, 0], [1000, 600]))),
        };
        let draft = ui.live.as_mut().unwrap();
        draft.windows = (1..=n as u8).map(window).collect();
        draft.players = (1..=n as u8).collect();
        for i in 0..n {
            let (x, y) = centre(&ui, &format!("P{}", i + 1));
            ui.click((x, y), SIZE, false);
            ui.click((x + 1.0, y), SIZE, true);
            assert!(!ui.release(), "{n} players, P{}", i + 1);
            assert!(!ui.changed(), "{n} players, P{}: {:?}", i + 1, ui.edit);
        }
    }
}

#[test]
fn drag_a_player_onto_a_monitor() {
    let mut ui = screen(3);
    let (monitors, _, _) = ui.map(SIZE.0, SIZE.1);
    let tv = monitors[1];
    let p3 = rect(&ui, "P3");
    ui.click((p3[0] + 2.0, p3[1] + 2.0), SIZE, false);
    ui.click((tv[0] + 5.0, tv[1] + 5.0), SIZE, true);
    assert!(ui.release());
    assert_eq!(ui.edit.as_ref().unwrap().players, [1, 1, 2]);
    // P2 dropped on P3 (its tile fills that window): it joins P3 there, nobody swaps.
    let p2 = rect(&ui, "P2");
    ui.click((p2[0] + 2.0, p2[1] + 2.0), SIZE, false);
    ui.click((tv[0] + 5.0, tv[1] + 5.0), SIZE, true);
    assert!(ui.release());
    assert_eq!(ui.edit.as_ref().unwrap().players, [1, 2, 2]);
    // A click without moving only selects.
    let p1 = rect(&ui, "P1");
    ui.click((p1[0] + 2.0, p1[1] + 2.0), SIZE, false);
    assert!(!ui.release());
}

#[test]
fn layout_squares_show_while_a_window_has_that_many() {
    let labels = |ui: &SplitUi| labels(ui).into_iter().filter(|l| l.contains("sharing"));
    // Three in Window 1: only the 3's square, drawn as its panes.
    let mut ui = screen(3);
    assert_eq!(
        labels(&ui).collect::<Vec<_>>(),
        ["3 sharing: One wide on top"]
    );
    press(&mut ui, "3 sharing: One wide on top");
    assert_eq!(ui.edit.as_ref().unwrap().three, 1);
    assert!(matches!(layout_glyph(true, 1), Glyph::Panes(p) if p.len() == 3));
    // Two: only the 2's, Auto a letter, explained under the pointer.
    let ui = screen(2);
    assert_eq!(labels(&ui).collect::<Vec<_>>(), ["2 sharing: Auto"]);
    assert!(matches!(layout_glyph(false, 0), Glyph::Auto));
    let buttons = ui.buttons(SIZE.0, SIZE.1);
    let two = buttons.iter().find(|b| b.2 == Target::Two).unwrap();
    assert_eq!(
        ui.help(two).as_deref(),
        Some("2 sharing: Auto (side by side when the window is wide). Press to change.")
    );
    // Alone: neither.
    assert_eq!(labels(&screen(1)).count(), 0);
}

fn centre(ui: &SplitUi, label: &str) -> (f32, f32) {
    let [x, y, w, h] = rect(ui, label);
    (x + w / 2.0, y + h / 2.0)
}

#[test]
fn a_controller_picks_a_player_up_moves_it_and_drops_it() {
    let mut ui = screen(2);
    ui.size = SIZE;
    assert!(ui.pad_pick_up(centre(&ui, "P2")));
    // Nothing moves until the bumpers do; then the map shows it there: the places in Window 1
    // first, then a new window.
    assert_eq!(ui.draft().unwrap().players, [1, 1]);
    for _ in 0..3 {
        assert!(ui.pad_button(PadButton::RightBumper));
    }
    assert_eq!(ui.draft().unwrap().players, [1, 2]);
    assert_eq!(ui.edit, None);
    // Right again: filling the TV; A drops it there, into the draft.
    assert!(ui.pad_button(PadButton::RightBumper));
    assert!(ui.pad_button(PadButton::South));
    let draft = ui.edit.as_ref().unwrap();
    assert_eq!(draft.players, [1, 2]);
    assert_eq!(draft.windows[1].placement, Placement::Fill("TV".into()));
    // Not held any more: the buttons go back to the menu.
    assert!(!ui.pad_button(PadButton::RightBumper));
}

#[test]
fn a_controller_moves_a_player_to_a_place_among_the_others() {
    let mut ui = screen(2);
    ui.size = SIZE;
    assert!(ui.pad_pick_up(centre(&ui, "P2")));
    let stops: Vec<String> = ui
        .held
        .as_ref()
        .unwrap()
        .spots
        .iter()
        .map(|s| s.0.clone())
        .collect();
    assert_eq!(
        &stops[..3],
        ["Window 1 (1 of 2)", "Window 1 (2 of 2)", "New window"]
    );
    assert!(
        !stops.iter().any(|s| s.starts_with("Swap")),
        "no swaps: it joins"
    );
    // RB to the first place: before P1.
    assert!(ui.pad_button(PadButton::RightBumper));
    assert!(ui.pad_button(PadButton::South));
    assert_eq!(ui.edit.as_ref().unwrap().order, [1, 0]);
}

#[test]
fn idle_replaces_preview_but_keeps_the_switch_and_pad_handoff() {
    let mut ui = screen(1);
    ui.on = true;
    ui.idle = true;
    ui.p1_pad = true;
    assert_eq!(ui.status_lines().unwrap()[0], "Splitscreen idle");
    assert!(ui.map(SIZE.0, SIZE.1).2.is_empty());
    let buttons = ui.buttons(SIZE.0, SIZE.1);
    assert!(buttons.iter().any(|b| b.2 == Target::GiveUpPad));
    assert!(
        !buttons
            .iter()
            .any(|b| matches!(b.2, Target::Player(_) | Target::Apply | Target::Revert))
    );
    press(&mut ui, "Give Up Pad");
    assert!(ui.give_up_pad);
    ui.idle = false;
    assert!(ui.status_lines().is_none());
    assert_eq!(ui.map(SIZE.0, SIZE.1).2.len(), 1);
    ui.on = false;
    assert_eq!(ui.status_lines().unwrap()[0], "Splitscreen is off.");
}

#[test]
fn give_up_pad_shows_only_while_p1_has_one() {
    let mut ui = screen(1);
    ui.on = true;
    let shown = |ui: &SplitUi| {
        ui.buttons(SIZE.0, SIZE.1)
            .iter()
            .any(|b| b.2 == Target::GiveUpPad)
    };
    assert!(!shown(&ui));
    ui.p1_pad = true;
    assert!(shown(&ui));
    press(&mut ui, "Give Up Pad");
    assert!(ui.give_up_pad);
}

#[test]
fn done_is_declared_off_while_a_player_is_held() {
    use crate::widgets::{Action, end_frame, last_actions, set_action_screen};
    let atlas = crate::hud::test_atlas();
    let mut ui = screen(2);
    ui.size = SIZE;
    let done = |ui: &SplitUi, frame: u64| {
        let mut batch = HudBatch::scratch([427, 300]);
        ui.draw_contents(&mut batch, &atlas, (0.0, 0.0));
        set_action_screen(9);
        end_frame(frame);
        last_actions(9)
            .into_iter()
            .find(|a| a.action == Action::Done)
            .map(|a| a.enabled)
    };
    assert_eq!(done(&ui, 9001), Some(true));
    assert!(ui.pad_pick_up(centre(&ui, "P2")));
    assert_eq!(done(&ui, 9002), Some(false));
    assert!(ui.pad_button(PadButton::East));
    assert_eq!(done(&ui, 9003), Some(true));
}

#[test]
fn b_puts_a_held_player_back() {
    let mut ui = screen(2);
    ui.size = SIZE;
    assert!(ui.pad_pick_up(centre(&ui, "P2")));
    ui.pad_button(PadButton::RightBumper);
    assert!(ui.pad_button(PadButton::East));
    assert_eq!(ui.edit, None);
    assert_eq!(ui.draft().unwrap().players, [1, 1]);
}

#[test]
fn dropped_or_put_back_one_highlight_and_the_focus_follows() {
    let mut ui = screen(2);
    ui.size = SIZE;
    assert!(ui.pad_pick_up(centre(&ui, "P2")));
    assert!(ui.pad_button(PadButton::RightBumper)); // to a new window
    assert!(ui.pad_button(PadButton::South));
    // Not selected (the focus is its highlight), and the focus goes to its new tile.
    assert_eq!(ui.selected, None);
    assert_eq!(ui.take_refocus(), Some(rect(&ui, "P2")));
    assert_eq!(ui.take_refocus(), None);
    // Put back: the same.
    assert!(ui.pad_pick_up(centre(&ui, "P2")));
    assert!(ui.pad_button(PadButton::East));
    assert_eq!(
        (ui.selected, ui.take_refocus()),
        (None, Some(rect(&ui, "P2")))
    );
}

#[test]
#[ignore = "daily"]
fn locale_switch_and_pack_overrides_keep_the_same_draft() {
    // The language table is process-wide. Run this test alone in a child so
    // other UI tests cannot observe its temporary French language.
    const CHILD: &str = "HORIZON_TEST_SPLIT_SETUP_LOCALE";
    if std::env::var_os(CHILD).is_none() {
        let module = module_path!().split_once("::").unwrap().1;
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                &format!("{module}::locale_switch_and_pack_overrides_keep_the_same_draft"),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
            "locale child test did not run: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    struct Pack;
    impl lang::ResourceSource for Pack {
        fn namespaces(&self) -> Vec<String> {
            vec!["horizon".into()]
        }
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            (path == "assets/horizon/lang/fr_fr.json").then(|| {
                serde_json::to_vec(&serde_json::json!({
                    "horizon.splitscreen.setup.new_window": "Créer une fenêtre",
                    "horizon.splitscreen.setup.monitor": "Écran personnalisé %s",
                    "horizon.splitscreen.setup.fill_monitor": "Occuper %s",
                    "horizon.splitscreen.setup.warning.empty_main": "Fenêtre principale masquée"
                }))
                .unwrap()
            })
        }
    }
    let mut ui = screen(2);
    ui.names[1] = "Élodie %s".into();
    lang::scoped(lang::Language::load(&[], "en_us"), || {
        press(&mut ui, "Élodie %s");
        assert!(labels(&ui).contains(&"New window".to_owned()));
    });
    // Proofreaders change the bundled texts at any time, so the file says what to expect.
    let fr = |key: &str| bundled("fr_fr", &format!("horizon.splitscreen.setup.{key}"));
    let switched = |name: &str, value: &str| {
        fr("switch")
            .replacen("%s", name, 1)
            .replacen("%s", value, 1)
    };
    let draft = lang::scoped(lang::Language::load(&[], "fr_fr"), || {
        assert!(labels(&ui).contains(&fr("new_window")));
        assert!(labels(&ui).contains(&fr("apply")));
        assert!(labels(&ui).contains(&switched(&fr("names"), &fr("off"))));
        assert!(labels(&ui).contains(&fr("layout.two").replace("%s", &fr("layout.two.0"))));
        assert!(
            labels(&ui).contains(&"Élodie %s".to_owned()),
            "player names remain literal"
        );
        press(&mut ui, &fr("new_window"));
        let draft = ui.edit.clone().unwrap();
        assert_eq!(draft.players, [1, 2]);
        draft
    })
    .0;
    lang::scoped(lang::Language::load(&[&Pack], "fr_fr"), || {
        let translated = labels(&ui);
        assert!(translated.contains(&"Créer une fenêtre".to_owned()));
        assert!(translated.contains(&"Occuper Écran personnalisé 2".to_owned()));
        assert_eq!(
            ui.edit,
            Some(draft),
            "a language change must not reset the arrangement"
        );
        ui.place(0, Spot::Window(2));
        assert!(
            ui.warnings()
                .contains(&"Fenêtre principale masquée".to_owned())
        );
        press(&mut ui, &fr("apply"));
        assert_eq!(ui.apply.take().unwrap().players, [2, 2]);
        ui.on = false;
        assert_eq!(
            ui.status(),
            "off",
            "agent protocol states stay language independent"
        );
        assert_eq!(ui.status_lines().unwrap()[0], fr("status.off"));
        assert!(labels(&ui).contains(&switched(
            &bundled("fr_fr", "horizon.extras.splitscreen"),
            &fr("off")
        )));
    });
    lang::scoped(lang::Language::load(&[], "de_de"), || {
        assert_eq!(
            ui.status_lines().unwrap()[0],
            bundled("de_de", "horizon.splitscreen.setup.status.off"),
            "German translation"
        );
    });
}
