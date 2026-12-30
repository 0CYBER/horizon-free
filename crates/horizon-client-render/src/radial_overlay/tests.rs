use super::*;
use crate::gamepad::MenuJob;
use crate::hud_kit::icon::NoItems;
use crate::hud_kit::room::Keep;
use crate::pad_glyph::Glyphs;

/// The dial's own look: these tests pin Horizon's flat surfaces (`vanilla_set` tests the
/// look on vanilla's), whatever the look with no style given uses.
fn horizon(body: fn()) {
    crate::menu_style::with_surfaces(crate::menu_style::Surfaces::Flat, body)
}

#[test]
fn the_scaling_rule_gives_the_brief_s_numbers() {
    horizon(the_scaling_rule_gives_the_brief_s_numbers_body)
}

#[test]
fn the_ring_stays_off_the_status_rows_above_the_hotbar() {
    horizon(the_ring_stays_off_the_status_rows_above_the_hotbar_body)
}

#[test]
fn tiles_sit_on_true_45_degree_rays_clear_of_each_other_the_hub_and_the_tabs() {
    horizon(tiles_sit_on_true_45_degree_rays_clear_of_each_other_the_hub_and_the_tabs_body)
}

#[test]
fn chips_and_the_hint_stay_clear_of_the_tiles_and_inside_the_view() {
    horizon(chips_and_the_hint_stay_clear_of_the_tiles_and_inside_the_view_body)
}

#[test]
fn everything_drawn_stays_inside_the_view() {
    horizon(everything_drawn_stays_inside_the_view_body)
}

#[test]
fn an_action_that_can_t_run_is_slashed_and_the_hub_says_why() {
    horizon(an_action_that_can_t_run_is_slashed_and_the_hub_says_why_body)
}

#[test]
fn the_hub_s_text_stays_inside_the_hub() {
    horizon(the_hub_s_text_stays_inside_the_hub_body)
}

#[test]
fn a_missing_slot_shows_its_mark_and_the_hub_names_its_id() {
    horizon(a_missing_slot_shows_its_mark_and_the_hub_names_its_id_body)
}

#[test]
fn the_bumpers_sit_against_the_strip_and_only_those_that_turn_it() {
    horizon(the_bumpers_sit_against_the_strip_and_only_those_that_turn_it_body)
}

mod vanilla_set;

/// The dial eases on the design system's curves: its literal copies match them.
#[test]
fn the_dial_eases_on_the_design_systems_curves() {
    assert_eq!(QUICK, horizon_theme::QUICK.curve);
    assert_eq!(MOVE, horizon_theme::MOVE.curve);
}

/// A 1280x720 window (and 854x480, and a quarter of a 1708x960 one), GUI scale 4 on
/// 1280x720, a small view and a wide splitscreen half.
pub(super) const VIEWS: [(f32, f32); 4] = [
    (427.0, 240.0),
    (320.0, 180.0),
    (213.0, 120.0),
    (427.0, 120.0),
];
pub(super) const ALL: [bool; SLOTS] = [true; SLOTS];

pub(super) use crate::hud::test_atlas as atlas;

pub(super) fn rooms(w: f32, h: f32) -> Vec<Room> {
    let bar = |n: usize| {
        let bottom = crate::hud_overlays::boss_bars_bottom(h as i32, n) as f32;
        Room::new(w, h).with(Keep::BossBars, [(w - 182.0) / 2.0, 0.0, 182.0, bottom])
    };
    vec![Room::new(w, h), bar(1), bar(2)]
}

pub(super) fn inside(rect: [f32; 4], w: f32, h: f32) -> bool {
    rect[0] >= 0.0 && rect[1] >= 0.0 && rect[0] + rect[2] <= w && rect[1] + rect[3] <= h
}

fn the_scaling_rule_gives_the_brief_s_numbers_body() {
    let full = Layout::new(427.0, 240.0, &Room::new(427.0, 240.0));
    assert!(full.roomy && full.chips && full.cancel && full.big_icon);
    assert_eq!((full.tab_h, full.tile, full.r), (12.0, 26.0, 64.0));
    assert_eq!(full.lines, 3);
    let quarter = Layout::new(320.0, 180.0, &Room::new(320.0, 180.0));
    assert_eq!(quarter.tile, 19.0);
    assert!(quarter.roomy && !quarter.chips);
    let small = Layout::new(213.0, 120.0, &Room::new(213.0, 120.0));
    assert!(!small.roomy && !small.cancel && !small.chips);
    assert_eq!((small.tab_h, small.tile), (10.0, 18.0));
    assert_eq!(small.lines, 2);
}

fn the_ring_stays_off_the_status_rows_above_the_hotbar_body() {
    // Survival rows from their top down: hearts, food and armour; then absorption's second
    // row of hearts over that (vanilla: `h - 39`, rows 10 apart, armour above them).
    for (w, h) in [(427.0, 240.0), (320.0, 180.0)] {
        for top in [h - 49.0, h - 59.0] {
            let rows = [(w - 182.0) / 2.0, top, 182.0, h - top];
            let rooms = rooms(w, h)
                .into_iter()
                .map(|room| room.with(Keep::StatusRows, rows));
            for room in rooms {
                let lay = Layout::new(w, h, &room);
                let [_, outer] = lay.track();
                assert!(
                    lay.cy + outer <= top,
                    "{w}x{h}, rows from {top}: the ring reaches {}",
                    lay.cy + outer
                );
                for slot in 0..SLOTS {
                    let a = grown(lay.tile_rect(slot), GROW);
                    assert!(!overlaps(a, rows), "{w}x{h}: slot {slot} covers the rows");
                }
            }
        }
    }
}

fn tiles_sit_on_true_45_degree_rays_clear_of_each_other_the_hub_and_the_tabs_body() {
    for (w, h) in VIEWS {
        for room in rooms(w, h) {
            let lay = Layout::new(w, h, &room);
            let header = lay.header();
            // Only a view too short for the ring under them gives the bars' room up.
            assert!(
                header[1] >= room.top() || h < ROOMY_H,
                "{w}x{h}: the tabs under a boss bar"
            );
            for slot in 0..SLOTS {
                let a = grown(lay.tile_rect(slot), GROW);
                assert!(inside(a, w, h), "{w}x{h} slot {slot}: {a:?}");
                assert!(!overlaps(a, header), "{w}x{h}: slot {slot} meets the tabs");
                // The cardinal tiles stay off the hub; the diagonals' inner corners may
                // rest on its rim, as in the design, clear of its text (tested below).
                if slot % 2 == 0 {
                    assert!(
                        !meets_disc(a, [lay.cx, lay.cy], lay.hub),
                        "{w}x{h}: slot {slot} reaches into the hub"
                    );
                }
                for other in slot + 1..SLOTS {
                    let b = grown(lay.tile_rect(other), GROW);
                    assert!(!overlaps(a, b), "{w}x{h}: slots {slot} and {other} overlap");
                }
                // Where the stick points: the tile's middle on its ray.
                let [x, y, t, _] = lay.tile_rect(slot);
                let mid = [x + t / 2.0 - lay.cx, lay.cy - (y + t / 2.0)];
                let angle = mid[0].atan2(mid[1]).rem_euclid(TAU);
                let off = (angle - slot_angle(slot) + std::f32::consts::PI).rem_euclid(TAU)
                    - std::f32::consts::PI;
                assert!(off.abs().to_degrees() < 1.5, "{w}x{h}: slot {slot} {angle}");
                let distance = (mid[0] * mid[0] + mid[1] * mid[1]).sqrt();
                assert!(
                    (distance - lay.r).abs() <= 0.75,
                    "{w}x{h}: slot {slot} off the ring"
                );
            }
        }
    }
}

fn chips_and_the_hint_stay_clear_of_the_tiles_and_inside_the_view_body() {
    for (w, h) in [(427.0, 240.0), (640.0, 360.0), (854.0, 480.0)] {
        for room in rooms(w, h) {
            let lay = Layout::new(w, h, &room);
            for slot in 0..SLOTS {
                // The widest chip.
                if let Some(chip) = lay.chip(slot, CHIP_MAX) {
                    assert!(inside(chip, w, h), "{w}x{h} chip {slot}");
                    assert!(!meets_disc(chip, [lay.cx, lay.cy], lay.hub));
                    for other in 0..SLOTS {
                        let tile = grown(lay.tile_rect(other), GROW);
                        assert!(!overlaps(chip, tile), "{w}x{h}: chip {slot} on {other}");
                    }
                }
            }
            let hint = lay.hint(60.0, &[]).expect("a roomy view has the hint");
            assert!(inside(hint, w, h), "{w}x{h} hint {hint:?}");
            // With every chip at its widest, the hint moves or goes, never over one.
            let chips: Vec<[f32; 4]> = (0..SLOTS).filter_map(|s| lay.chip(s, CHIP_MAX)).collect();
            if let Some(hint) = lay.hint(60.0, &chips) {
                assert!(inside(hint, w, h), "{w}x{h} hint {hint:?}");
                for chip in &chips {
                    assert!(!overlaps(hint, *chip), "{w}x{h}: the hint on a chip");
                }
            }
        }
    }
    // The full size view has a chip under every cardinal tile.
    let lay = Layout::new(427.0, 240.0, &Room::new(427.0, 240.0));
    for slot in [0, 2, 4, 6] {
        assert!(lay.chip(slot, 40.0).is_some(), "no chip under {slot}");
    }
    assert!(
        Layout::new(213.0, 120.0, &Room::new(213.0, 120.0))
            .hint(60.0, &[])
            .is_none()
    );
}

pub(super) fn dial<'a>(
    pages: &'a Pages,
    room: &'a Room,
    seen: Seen,
    available: [bool; SLOTS],
) -> Dial<'a> {
    let glyphs = Glyphs::default();
    Dial {
        pages,
        seen,
        available,
        why: [None; SLOTS],
        toggles: Toggles::default(),
        page_keys: [MenuJob::PagePrev, MenuJob::PageNext].map(|j| Some(Glyph::menu(j, glyphs))),
        cancel: Glyph::menu(MenuJob::Back, glyphs),
        backing: 204,
        room,
    }
}

pub(super) fn draw(size: [u32; 2], dial: &Dial, look: &Look) -> HudBatch {
    let mut batch = HudBatch::scratch(size);
    let clock = Clock::new(Instant::now(), true);
    draw_overlay(&mut batch, &atlas(), &NoItems, dial, look, clock);
    batch
}

fn selection(page: usize, slot: usize) -> Seen {
    Seen {
        page,
        selected: Some(slot),
        waiting: false,
    }
}

pub(super) fn shown(seen: Seen) -> Look {
    let mut look = Look::default();
    look.observe(Some(seen), Instant::now());
    look
}

fn everything_drawn_stays_inside_the_view_body() {
    let pages = Pages::default();
    for size in [
        [1280, 720],
        [854, 480],
        [640, 360],
        [427, 240],
        [213, 120],
        [427, 120],
    ] {
        let (w, h) = (size[0] as f32, size[1] as f32);
        let room = Room::new(w, h);
        let seen = selection(1, 2);
        let batch = draw(size, &dial(&pages, &room, seen, ALL), &shown(seen));
        // The dark fills (the vignette's rim) may run past the view's edge, where nothing draws;
        // the tiles, the text, the header and the hint may not.
        let dark = |c: u32| c & 0x00FF_FFFF == colour(dark(), 0);
        for v in batch.vertices.iter().filter(|v| !dark(v.color)) {
            let [x, y] = v.pos;
            assert!(
                (-0.01..=batch.width + 0.01).contains(&x)
                    && (-0.01..=batch.height + 0.01).contains(&y),
                "{size:?}: a vertex at {x} {y}"
            );
        }
    }
}

/// The colours drawn in a tile's square.
pub(super) fn colours_in(batch: &HudBatch, [x, y, w, h]: [f32; 4]) -> Vec<u32> {
    batch
        .vertices
        .iter()
        .filter(|v| (x..=x + w).contains(&v.pos[0]) && (y..=y + h).contains(&v.pos[1]))
        .map(|v| v.color)
        .collect()
}

fn an_action_that_can_t_run_is_slashed_and_the_hub_says_why_body() {
    let pages = Pages::default();
    let page = pages.page(0);
    let slot = (0..SLOTS).find(|i| !page.slot(*i).is_empty()).unwrap();
    let room = Room::new(427.0, 240.0);
    let seen = selection(0, slot);
    let mut available = ALL;
    let live = draw(
        [427, 240],
        &dial(&pages, &room, seen, available),
        &shown(seen),
    );
    available[slot] = false;
    let mut blocked = dial(&pages, &room, seen, available);
    blocked.why[slot] = Some("horizon.radial.why.cosmetics");
    let dimmed = draw([427, 240], &blocked, &shown(seen));
    let lay = Layout::new(427.0, 240.0, &room);
    let rect = lay.tile_rect(slot);
    assert!(!colours_in(&live, rect).contains(&SLASH));
    assert!(colours_in(&dimmed, rect).contains(&SLASH));
    // The hub's second line is the reason, in the muted colour.
    let (lines, _) = hub_lines(&atlas(), 60.0, &blocked, page);
    assert_eq!(
        lines[1],
        (lang::get("horizon.radial.why.cosmetics"), muted())
    );
}

#[test]
fn a_toggle_shows_its_state_and_next_and_the_waiting_hub_says_let_go() {
    let mut pages = Pages::default();
    pages.set_slot(0, 0, Slot::Action(RadialAction::SmoothCamera));
    let room = Room::new(427.0, 240.0);
    let seen = selection(0, 0);
    let mut d = dial(&pages, &room, seen, ALL);
    let (lines, picture) = hub_lines(&atlas(), 60.0, &d, pages.page(0));
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1].0, lang::get("horizon.radial.state.off"));
    assert_eq!(
        lines[2].0,
        lang::tr(NEXT, &[&lang::get("horizon.radial.state.on")])
    );
    assert_eq!(picture, Some((Icon::Item("minecraft:feather"), 1.0)));
    d.toggles.cinematic = true;
    assert_eq!(
        hub_lines(&atlas(), 60.0, &d, pages.page(0)).0[1].0,
        lang::get("horizon.radial.state.on")
    );
    d.seen.waiting = true;
    let (lines, picture) = hub_lines(&atlas(), 60.0, &d, pages.page(0));
    assert_eq!(
        lines
            .iter()
            .map(|l| l.0.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        lang::get(RELEASE_STICK)
    );
    assert!(picture.is_none());
}

fn the_hub_s_text_stays_inside_the_hub_body() {
    let english = lang::Language::load(&[], "en_us");
    let mut pages = Pages::default();
    pages.set_slot(0, 0, Slot::Action(RadialAction::Advancements));
    pages.set_slot(0, 2, Slot::Action(RadialAction::TogglePerspective));
    let ((), _) = lang::scoped(english, || {
        for (w, h) in VIEWS {
            let room = Room::new(w, h);
            let lay = Layout::new(w, h, &room);
            for slot in [0, 2] {
                let seen = selection(0, slot);
                let batch = draw(
                    [w as u32 * 3, h as u32 * 3],
                    &dial(&pages, &room, seen, ALL),
                    &shown(seen),
                );
                // Text only, and nowhere near a tile's chip: inside the hub's disc.
                let inner = lay.hub + 1.0;
                for v in batch.vertices.iter().filter(|v| v.text != 0) {
                    let d = ((v.pos[0] - lay.cx).powi(2) + (v.pos[1] - lay.cy).powi(2)).sqrt();
                    let on_tile = (0..SLOTS).any(|t| {
                        let [x, y, w, h] = grown(lay.tile_rect(t), GROW);
                        (x..=x + w).contains(&v.pos[0]) && (y..=y + h).contains(&v.pos[1])
                    });
                    if d < lay.r - lay.tile / 2.0 {
                        assert!(!on_tile || d > lay.hub, "{w}x{h}: hub text under a tile");

                        assert!(
                            d <= inner,
                            "{w}x{h} slot {slot}: hub text at {d} of {inner}"
                        );
                    }
                }
            }
        }
    });
}

#[test]
fn perspective_cycles_through_its_three_views() {
    let t = |view| {
        toggle_state(
            RadialAction::TogglePerspective,
            Toggles {
                view,
                ..Toggles::default()
            },
        )
    };
    assert_eq!(
        t(View::FirstPerson).unwrap().1,
        t(View::ThirdPersonBack).unwrap().0
    );
    assert_eq!(
        t(View::ThirdPersonBack).unwrap().1,
        t(View::ThirdPersonFront).unwrap().0
    );
    assert_eq!(
        t(View::ThirdPersonFront).unwrap().1,
        t(View::FirstPerson).unwrap().0
    );
    assert_eq!(toggle_state(RadialAction::Chat, Toggles::default()), None);
}

fn a_missing_slot_shows_its_mark_and_the_hub_names_its_id_body() {
    let pages = Pages::parse([("radial_0_slots", "mymod:dash,,,,,,,")].into_iter()).unwrap();
    let room = Room::new(427.0, 240.0);
    let seen = selection(0, 0);
    let mut available = ALL;
    available[0] = false;
    let d = dial(&pages, &room, seen, available);
    let english = lang::Language::load(&[], "en_us");
    let ((lines, _), _) = lang::scoped(english, || hub_lines(&atlas(), 60.0, &d, pages.page(0)));
    let lines: Vec<&str> = lines.iter().map(|l| l.0.as_str()).collect();
    assert_eq!(lines, ["Missing", "Unknown action", "mymod:dash"]);
    let batch = draw([427, 240], &d, &shown(seen));
    let lay = Layout::new(427.0, 240.0, &room);
    let rect = lay.tile_rect(0);
    // Its mark, not the slash of an action that can't run, and no chip under it.
    let colours = colours_in(&batch, rect);
    assert!(!colours.contains(&SLASH), "a slash on a missing slot");
    assert!(colours.contains(&muted()), "no mark in the missing slot");
    assert!(
        !batch.vertices.iter().any(|v| v.color == chip_fill()),
        "a chip under it"
    );
}

fn the_bumpers_sit_against_the_strip_and_only_those_that_turn_it_body() {
    let atlas = atlas();
    let room = Room::new(427.0, 240.0);
    let lay = Layout::new(427.0, 240.0, &room);
    // The header alone: how far it reaches left and right.
    let reach = |pages: &Pages, keys: [bool; 2]| {
        let seen = Seen::default();
        let mut d = dial(pages, &room, seen, ALL);
        for (key, on) in d.page_keys.iter_mut().zip(keys) {
            if !on {
                *key = None;
            }
        }
        let mut batch = HudBatch::scratch([427, 240]);
        draw_header(
            &mut batch,
            &atlas,
            &lay,
            &d,
            &shown(seen),
            Clock::new(Instant::now(), true),
        );
        batch
            .vertices
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), v| {
                (lo.min(v.pos[0]), hi.max(v.pos[0]))
            })
    };
    let two = Pages::default();
    let names: Vec<String> = (0..two.len()).map(|i| page_label(two.page(i))).collect();
    let span = tabs::span(&atlas, &names);
    let (strip_l, strip_r) = (
        ((427.0 - span) / 2.0).floor(),
        ((427.0 - span) / 2.0).floor() + span,
    );
    let glyph_w = pad_glyph::width(&atlas, Glyph::menu(MenuJob::PagePrev, Glyphs::default()));
    // Both bumpers, against the strip's ends rather than the view's corners.
    let (lo, hi) = reach(&two, [true, true]);
    assert!(
        (lo - (strip_l - GLYPH_GAP - glyph_w)).abs() <= 3.0,
        "LB at {lo}, strip at {strip_l}"
    );
    assert!(
        (hi - (strip_r + GLYPH_GAP + glyph_w)).abs() <= 3.0,
        "RB to {hi}, strip to {strip_r}"
    );
    // A bumper opener: only the other.
    let (lo, hi) = reach(&two, [false, true]);
    assert!(lo >= strip_l - 1.0 && hi > strip_r + GLYPH_GAP, "{lo} {hi}");
    // One page: none.
    let mut one = Pages::default();
    one.remove(1);
    let names = vec![page_label(one.page(0))];
    let span = tabs::span(&atlas, &names);
    let (lo, hi) = reach(&one, [true, true]);
    assert!(
        lo >= ((427.0 - span) / 2.0).floor() - 1.0 && hi <= (427.0 + span) / 2.0 + 1.0,
        "{lo} {hi}"
    );
}

#[test]
fn the_look_follows_open_selection_turn_and_close() {
    let t0 = Instant::now();
    let ms = Duration::from_millis;
    let mut look = Look::default();
    let seen = |selected| {
        Some(Seen {
            page: 0,
            selected,
            waiting: false,
        })
    };
    look.observe(seen(None), t0);
    assert!(look.open());
    // Half way through opening: faded and small.
    let (alpha, scale) = look.presence(Clock::new(t0 + ms(45), false));
    assert!(alpha < 1.0 && (OPEN_SCALE..1.0).contains(&scale));
    // A first selection sweeps open; the next eases from it.
    look.observe(seen(Some(2)), t0 + ms(100));
    let (angle, share) = look.sector(Clock::new(t0 + ms(100), false), 2);
    assert_eq!((angle, share), (slot_angle(2), SWEEP_FROM));
    look.observe(seen(Some(3)), t0 + ms(200));
    let (angle, _) = look.sector(Clock::new(t0 + ms(200), false), 3);
    assert_eq!(angle, slot_angle(2));
    let (angle, _) = look.sector(Clock::new(t0 + ms(400), false), 3);
    assert!((angle - slot_angle(3)).abs() < 1e-4);
    // A turn back slides the tiles in from the left.
    look.turned(false);
    look.observe(
        Some(Seen {
            page: 1,
            selected: None,
            waiting: false,
        }),
        t0 + ms(500),
    );
    assert_eq!(look.slide(Clock::new(t0 + ms(500), false)), -TURN_SLIDE);
    assert_eq!(look.slide(Clock::new(t0 + ms(1000), false)), 0.0);
    // A commit flashes its slot, then fades; it shows what it showed until then.
    look.observe(Some(selection(1, 5)), t0 + ms(600));
    look.ran(5);
    look.observe(None, t0 + ms(700));
    assert!(!look.open());
    let at = |n| Clock::new(t0 + ms(n), false);
    assert_eq!(look.flash(at(700)), Some((5, 1.0)));
    assert_eq!(look.showing(at(750)).unwrap().selected, Some(5));
    assert_eq!(look.presence(at(790)).0, 1.0, "fading during the flash");
    assert!(look.showing(at(700 + 100 + 79)).is_some());
    assert!(look.showing(at(700 + 100 + 80)).is_none());
    // A cancel only fades.
    look.observe(seen(Some(1)), t0 + ms(2000));
    look.observe(None, t0 + ms(2100));
    assert_eq!(look.flash(at(2100)), None);
    assert!(look.showing(at(2100 + 80)).is_none());
    // A still clock shows the end of every motion: closed at once.
    look.observe(seen(Some(1)), t0 + ms(3000));
    look.observe(None, t0 + ms(3100));
    assert!(look.showing(Clock::new(t0 + ms(3100), true)).is_none());
    // A commit that took the view (a screen, a screenshot) goes at once, flash and all.
    look.observe(seen(Some(1)), t0 + ms(4000));
    look.ran(1);
    look.cut();
    look.observe(None, t0 + ms(4010));
    assert!(look.showing(at(4010)).is_none() && look.flash(at(4010)).is_none());
}

#[test]
#[ignore = "daily"]
fn every_action_has_an_icon_and_every_string_a_horizon_key() {
    let english = lang::Language::load(&[], "en_us");
    let ((), missed) = lang::scoped(english, || {
        let mut pages = Pages::default();
        pages.set_slot(0, 1, Slot::Missing("mymod:dash".to_owned()));
        for (i, action) in [
            RadialAction::TogglePerspective,
            RadialAction::ToggleGui,
            RadialAction::SmoothCamera,
        ]
        .into_iter()
        .enumerate()
        {
            pages.set_slot(1, i + 3, Slot::Action(action));
        }
        let room = Room::new(427.0, 240.0);
        for page in 0..pages.len() {
            for selected in (0..SLOTS).map(Some).chain([None]) {
                for waiting in [false, true] {
                    let seen = Seen {
                        page,
                        selected,
                        waiting,
                    };
                    let mut d = dial(&pages, &room, seen, ALL);
                    d.available[1] = false;
                    d.why[1] = Some("horizon.radial.why.cosmetics");
                    for view in [
                        View::FirstPerson,
                        View::ThirdPersonBack,
                        View::ThirdPersonFront,
                    ] {
                        d.toggles.view = view;
                        draw([854, 480], &d, &shown(seen));
                    }
                }
            }
        }
        for why in [
            "horizon.radial.why.cosmetics",
            "horizon.radial.why.quick_actions",
            "horizon.radial.why.social",
        ] {
            lang::get(why);
        }
    });
    let missed: Vec<_> = missed
        .iter()
        .filter(|key| key.starts_with("horizon."))
        .collect();
    assert!(missed.is_empty(), "no text for {missed:?}");
    for action in RadialAction::ALL {
        // Every picture is the player's own: an item, a vanilla GUI sprite or their face.
        match icon(action) {
            Icon::Item(id) => assert!(id.starts_with("minecraft:"), "{action:?}"),
            Icon::Sprite(name) => assert!(!name.starts_with("horizon"), "{action:?}"),
            Icon::PlayerFace => assert_eq!(action, RadialAction::Emote),
            Icon::Glyph(_) => panic!("{action:?} drawn as a glyph"),
        }
    }
}
