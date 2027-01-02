use super::tests::row;
use super::tests::*;
use super::*;
use crate::{
    graphics_style as style,
    hud::HudBatch,
    settings_shell::{Columns, Hosted, Target},
};
use winit::keyboard::KeyCode as K;

#[test]
fn advanced_counts_only_changes_the_player_can_edit() {
    let mut s = Settings::default();
    s.horizon.entity_culling_precheck = 0;
    s.horizon.entity_culling = EntityCullingMode::Synchronous;
    assert_eq!(advanced_title(&s), "Advanced");
    s.horizon.entity_culling = EntityCullingMode::Asynchronous;
    assert_eq!(advanced_title(&s), "Advanced: 1 changed");
}

#[test]
fn advanced_counts_saved_changes_and_opens_from_its_narrated_tab() {
    use crate::widgets;
    let mut s = Settings::default();
    let mut ui = ui();
    let mut batch = HudBatch::scratch([1200, 1000]);
    let size = (batch.width, batch.height);
    let upload = Item::Horizon(H::UploadBudget);
    assert!(!ui.listed(&s, size).iter().any(|(_, id)| *id == upload));
    s.horizon.entity_culling = EntityCullingMode::Asynchronous;
    let mut tab = |s: &Settings, expected: &str| {
        widgets::set_narrating(true);
        widgets::begin_screen(|| widgets::ScreenInfo::new("video", "Video"));
        ui.draw_test_frame(
            s,
            &mut batch,
            &crate::hud::test_atlas(),
            (-1.0, -1.0),
            true,
            None,
            &mut |_, _| {},
        );
        widgets::end_frame(widgets::generation() + 1);
        let narration = widgets::take_last_narration();
        widgets::set_narrating(false);
        let button = narration
            .items
            .iter()
            .find(|n| {
                matches!(&n.what, widgets::What::Button { message, active: true }
                if message == expected)
            })
            .unwrap_or_else(|| panic!("missing narrated tab {expected}"));
        assert!(
            widgets::last_targets()
                .iter()
                .any(|t| t.rect == button.rect)
        );
        button.rect
    };
    tab(&s, "Advanced");
    s.horizon.entity_culling_precheck = 0;
    tab(&s, "Advanced: 1 changed");
    s.horizon.upload_budget_kib = 4096;
    let [x, y, ..] = tab(&s, "Advanced: 2 changed");
    assert_eq!(
        ui.click(&mut s, (x + 2.0, y + 2.0), size, false, false, false),
        [CLICK]
    );
    assert!(ui.listed(&s, size).contains(&(Page::Advanced, upload)));
    assert_eq!(s.horizon.upload_budget_kib, 4096);
}

#[test]
fn search_reveals_advanced_from_general() {
    let s = Settings::default();
    let mut ui = ui();
    ui.set_search("upload budget");
    assert_eq!(
        ui.listed(&s, SIZE),
        [(Page::Advanced, Item::Horizon(H::UploadBudget))]
    );
    assert_eq!(ui.current_page(&s, SIZE), Some(Page::Advanced));
}

#[test]
fn one_screen_holds_every_video_setting_once_with_a_short_description() {
    let all = items();
    for (i, (_, item)) in all.iter().enumerate() {
        assert!(!all[..i].iter().any(|(_, x)| x == item), "{item:?} twice");
    }
    // Vanilla's Video Settings options are here beside Horizon's.
    for opt in [
        Opt::RenderDistance,
        Opt::Vsync,
        Opt::GuiScale,
        Opt::Clouds,
        Opt::Mipmaps,
    ] {
        assert!(all.iter().any(|(_, i)| *i == Item::Vanilla(opt)), "{opt:?}");
    }
    // The benchmark is an optional live sheet, not a collection of settings.
    for page in Page::ALL
        .into_iter()
        .filter(|page| *page != Page::Benchmark)
    {
        assert!(all.iter().any(|(p, _)| *p == page), "{page:?} is empty");
    }
    for (_, groups) in rows() {
        for r in groups.into_iter().flat_map(|(_, rows)| rows) {
            assert!(!r.text.is_empty() && r.text.len() < 80, "{:?}", r.item);
        }
    }
}

#[test]
fn a_picked_page_shows_alone_in_its_groups_from_the_top() {
    let mut s = Settings::default();
    let mut ui = ui();
    let settings = |ui: &mut Ui, s: &Settings| {
        let (lines, _) = ui.lines_at(s, SIZE);
        assert!(
            lines[0].group.is_some(),
            "the list starts at a group's name"
        );
        ui.listed(s, SIZE)
    };
    // Upscaling shows only with TAA, off by default, the exclusive mode only in exclusive
    // fullscreen, and Target FPS and Upscaling Sharpness only with what they belong to.
    let on = |page| -> Vec<(Page, Item)> {
        items()
            .into_iter()
            .filter(|(p, i)| {
                let hidden = [
                    Item::Horizon(H::Upscaling),
                    Item::Horizon(H::UpscalingSharpness),
                    Item::Horizon(H::TargetFps),
                    Item::Vanilla(Opt::ExclusiveMode),
                ];
                *p == page && !hidden.contains(i)
            })
            .collect()
    };
    assert_eq!(settings(&mut ui, &s), on(Page::General));
    ui.scroll(&s, SIZE, -3.0);
    assert!(ui.scroll_amount() > 0.0);
    let [x, y, w, h] = Columns::of(SIZE.0, SIZE.1).page(1);
    assert_eq!(press(&mut ui, &mut s, (x + w / 2.0, y + h / 2.0)), [CLICK]);
    assert_eq!(settings(&mut ui, &s), on(Page::Display));
    assert_eq!(ui.scroll_amount(), 0.0);
    assert_eq!(ui.current_page(&s, SIZE), Some(Page::Display));
    // Groups sit apart: each name follows the gap under the panel before it.
    let (lines, _) = ui.lines_at(&s, SIZE);
    let names: Vec<_> = lines.iter().filter(|l| l.group.is_some()).collect();
    assert!(names.len() > 1);
    for pair in names.windows(2) {
        let (_, panel) = pair[0].group.unwrap();
        assert_eq!(
            pair[1].y,
            pair[0].y + style::GROUP_ROW + panel + style::GROUP_GAP
        );
    }
    // Opened at a page (Advanced..., the HDR key), it shows that page.
    let mut ui = Ui::default();
    ui.show(Page::Hdr);
    s.horizon.hdr = HdrMode::On;
    assert_eq!(settings(&mut ui, &s), on(Page::Hdr));
}

#[test]
fn a_720p_window_keeps_the_page_list_the_buttons_and_five_rows() {
    // 1280x720 at GUI scale 3.
    let size = (427.0, 240.0);
    let mut s = Settings::default();
    let mut ui = ui();
    ui.screen.benchmark = Some(
        BenchmarkView {
            can_start: true,
            ..BenchmarkView::default()
        }
        .into(),
    );
    let cols = Columns::of(size.0, size.1);
    assert!((cols.bottom - cols.top) / style::ROW >= 5.0);
    let [x, y, w, h] = cols.page(Page::ALL.len() - 1);
    assert!(y >= 0.0 && x + w <= size.0);
    // Done stays clear of the page list.
    assert!(cols.button(0)[1] >= y + h);
    ui.click(
        &mut s,
        (x + w / 2.0, y + h / 2.0),
        size,
        false,
        false,
        false,
    );
    assert_eq!(ui.current_page(&s, size), Some(Page::Benchmark));
    assert!(ui.listed(&s, size).contains(&(
        Page::Benchmark,
        Item::Benchmark(BenchmarkRow::Action(BenchmarkAction::Quick)),
    )));
}

#[test]
fn the_search_filters_as_you_type_and_drops_pages_left_empty() {
    let mut s = Settings::default();
    let mut ui = ui();
    let cols = Columns::of(SIZE.0, SIZE.1);
    let all = ui.listed(&s, SIZE);
    assert!(all.iter().all(|(page, _)| *page == Page::General));
    let [x, y, ..] = cols.search();
    press(&mut ui, &mut s, (x + 4.0, y + 4.0));
    assert!(ui.typing());
    for c in ["c", "l", "o", "u", "d"] {
        ui.key(&mut s, K::KeyA, Some(c), false, SIZE);
    }
    let found = ui.listed(&s, SIZE);
    assert_eq!(
        found,
        [
            (Page::Quality, Item::Vanilla(Opt::Clouds)),
            (Page::Quality, Item::Vanilla(Opt::CloudRange))
        ]
    );
    // Words of a description find it too.
    ui.set_search("tearing");
    let found = ui.listed(&s, SIZE);
    assert!(found.iter().any(|(_, i)| *i == Item::Vanilla(Opt::Vsync)));
    ui.set_search("preset");
    let found = ui.listed(&s, SIZE);
    let general = |item| (Page::General, item);
    assert!(found.contains(&general(Item::Horizon(H::Preset))));
    // The window choice answers what vanilla calls it.
    ui.set_search("fullscreen");
    assert_eq!(ui.listed(&s, SIZE), [general(Item::Horizon(H::Window))]);
    ui.set_search("hdr");
    let hdr = Page::ALL
        .iter()
        .position(|page| *page == Page::Hdr)
        .unwrap();
    let [x, y, w, h] = cols.page(hdr);
    press(&mut ui, &mut s, (x + w / 2.0, y + h / 2.0));
    assert_eq!(ui.current_page(&s, SIZE), Some(Page::Hdr));
    let [x, y, ..] = cols.clear();
    assert_eq!(press(&mut ui, &mut s, (x + 2.0, y + 2.0)), [CLICK]);
    // The clear button leaves the page picked meanwhile open, alone, from the top.
    let listed = ui.listed(&s, SIZE);
    assert!(listed.len() < items().len() && listed.iter().all(|(p, _)| *p == Page::Hdr));
    assert_eq!(ui.scroll_amount(), 0.0);
    assert_eq!(ui.current_page(&s, SIZE), Some(Page::Hdr));
}

#[test]
fn a_slider_takes_a_press_on_its_track_and_its_click_plays_on_release() {
    let mut s = Settings::default();
    let mut ui = ui();
    s.horizon.chunk_updates = 16;
    let r = row(&mut ui, &s, Item::Horizon(H::ChunkUpdates));
    let (tx, tw) = Columns::of(SIZE.0, SIZE.1).track();
    // On its name: focused, unchanged.
    assert!(press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)).is_empty());
    assert_eq!(s.horizon.chunk_updates, 16);
    assert!(ui.changes_value());
    assert!(ui.release().is_none());
    // At the track's end: the most, then dragged to its start.
    assert_eq!(press(&mut ui, &mut s, (tx + tw, r[1] + 4.0)), [DRAGGED]);
    assert_eq!(H::ChunkUpdates.slider(&s), Some(1.0));
    assert_eq!(
        ui.click(&mut s, (-100.0, -100.0), SIZE, true, false, false),
        [DRAGGED]
    );
    assert_eq!(H::ChunkUpdates.slider(&s), Some(0.0));
    assert!(ui.release().is_some());
    assert!(ui.release().is_none());
}

#[test]
fn the_scrollbar_can_be_held_and_dragged() {
    // #3552: AbstractScrollArea.updateScrolling holds the scrollbar on a press over its
    // column, mouseDragged moves the list with the pointer, onRelease lets go.
    let mut s = Settings::default();
    let mut ui = ui();
    let cols = Columns::of(SIZE.0, SIZE.1);
    let (_, content) = ui.lines_at(&s, SIZE);
    let x = cols.bar_x() + 2.0;
    let drag =
        |ui: &mut Ui, s: &mut Settings, y, drag| ui.click(s, (x, y), SIZE, drag, false, false);
    assert!(drag(&mut ui, &mut s, cols.top + 5.0, false).is_empty());
    drag(&mut ui, &mut s, cols.top + 15.0, true);
    assert!(ui.scroll_amount() > 0.0);
    drag(&mut ui, &mut s, cols.bottom + 50.0, true);
    assert_eq!(ui.scroll_amount(), content - (cols.bottom - cols.top));
    drag(&mut ui, &mut s, cols.top - 50.0, true);
    assert_eq!(ui.scroll_amount(), 0.0);
    assert!(ui.release().is_none());
    drag(&mut ui, &mut s, cols.bottom + 50.0, true);
    assert_eq!(ui.scroll_amount(), 0.0);
}

#[test]
fn a_held_scroller_lets_go_when_the_window_gets_too_short_for_it() {
    let mut s = Settings::default();
    let mut ui = ui();
    let cols = Columns::of(SIZE.0, SIZE.1);
    let x = cols.bar_x() + 2.0;
    ui.click(&mut s, (x, cols.top + 5.0), SIZE, false, false, false);
    assert!(ui.scroller_held());
    // A 130-high GUI leaves the list under the 40 px the scroller's thumb needs.
    let short = (SIZE.0, 130.0);
    assert!(!Columns::of(short.0, short.1).scrolls());
    assert!(
        ui.click(&mut s, (x, 80.0), short, true, false, false)
            .is_empty()
    );
    assert!(!ui.scroller_held());
}

/// The rows only vanilla's Video Settings had work here as they do there: Max Anisotropy waits
/// for Anisotropic filtering.
#[test]
fn vanilla_video_rows_work_on_the_graphics_screen() {
    let mut s = Settings::default();
    let anisotropy = Item::Vanilla(Opt::MaxAnisotropy);
    let filtering = Item::Vanilla(Opt::TextureFiltering);
    while s.file.int("textureFiltering") == 2 {
        filtering.cycle(&mut s, false, FB, &NONE);
    }
    assert!(anisotropy.blocked(&s, &NONE).is_some());
    while s.file.int("textureFiltering") != 2 {
        filtering.cycle(&mut s, false, FB, &NONE);
    }
    assert!(anisotropy.blocked(&s, &NONE).is_none());
    // The graphics extras switch their own setting.
    let lights = Item::Extra(crate::extras::Item::DynamicLights);
    lights.cycle(&mut s, false, FB, &NONE);
    assert!(s.extras.dynamic_lights);
    assert_eq!(lights.switch(&s), Some(true));
}

/// A setting shows under the one it belongs to while that is on; a search finds it either way.
#[test]
fn a_settings_own_settings_show_while_it_is_on_or_searched_for() {
    let mut s = Settings::default();
    let mut ui = ui();
    let mut listed = |s: &Settings, page, item, search: &str| {
        ui.show(page);
        ui.set_search(search);
        ui.listed(s, SIZE).contains(&(page, item))
    };
    let radius = Item::Vanilla(Opt::WeatherRadius);
    let target = Item::Horizon(H::TargetFps);
    let peak = Item::Horizon(H::HdrPeak);
    assert!(listed(&s, Page::Quality, radius, ""));
    assert!(!listed(&s, Page::Display, target, ""));
    assert!(!listed(&s, Page::Hdr, peak, ""));
    s.horizon.weather = false;
    s.horizon.dynamic_resolution = true;
    s.horizon.hdr = HdrMode::Auto;
    assert!(!listed(&s, Page::Quality, radius, ""));
    assert!(listed(&s, Page::Quality, radius, "rain"));
    assert!(listed(&s, Page::Display, target, ""));
    assert!(listed(&s, Page::Hdr, peak, ""));
}

/// One row steps through vanilla's two fullscreen switches, and shows the exclusive mode only
/// where it applies.
#[test]
fn the_window_row_sets_both_of_vanillas_fullscreen_options() {
    let mut s = Settings::default();
    let mode = Item::Vanilla(Opt::ExclusiveMode);
    let reads = |s: &Settings| (s.fullscreen, s.file.bool("exclusiveFullscreen"));
    for (fullscreen, exclusive) in [(true, false), (true, true), (false, true), (true, false)] {
        Item::Horizon(H::Window).cycle(&mut s, false, FB, &NONE);
        assert_eq!(reads(&s), (fullscreen, exclusive));
        assert_eq!(shown(mode, &s), fullscreen && exclusive);
    }
}

#[test]
fn a_press_on_a_preset_a_gui_scale_or_a_window_picks_it() {
    let atlas = crate::hud::test_atlas();
    let mut s = Settings::default();
    let mut ui = ui();
    let mut batch = HudBatch::scratch([2560, 960]);
    let size = (batch.width, batch.height);
    let mut widget = |ui: &mut Ui, s: &Settings, label: &str| {
        ui.draw_test_frame(
            s,
            &mut batch,
            &atlas,
            (0.0, 0.0),
            true,
            None,
            &mut |_, _| {},
        );
        crate::widgets::end_frame(crate::widgets::generation() + 1);
        let labelled = crate::widgets::last_labelled();
        let found = labelled.iter().find(|w| w.label == label);
        found.map(|w| (w.x + w.w / 2.0, w.y + w.h / 2.0))
    };
    let ultra = widget(&mut ui, &s, "Preset: Ultra").expect("every preset shows");
    let pressed = ui.click(&mut s, ultra, size, false, false, false);
    assert_eq!(pressed, [CLICK, CHANGED]);
    assert_eq!((s.horizon.preset, s.render_distance), (Preset::Ultra, 24));
    // 2560x960 has room for GUI scales up to 4 (240 GUI pixels high each).
    let scales = segments(Item::Vanilla(Opt::GuiScale), &s, [2560, 960], &NONE).unwrap();
    assert_eq!((scales.choices.len(), scales.picked), (5, Some(0)));
    ui.screen.pick(&mut s, Item::Vanilla(Opt::GuiScale), 3);
    assert_eq!((s.gui_scale, s.horizon.preset), (3, Preset::Ultra));
    ui.screen.pick(&mut s, Item::Horizon(H::Window), 1);
    assert!(s.fullscreen && !s.file.bool("exclusiveFullscreen"));
}

#[test]
fn the_wheel_scrolls_and_stops_at_both_ends_without_changing_values() {
    let mut s = Settings::default();
    let mut ui = ui();
    s.gamma = 0.25;
    let gamma = row(&mut ui, &s, Item::Vanilla(Opt::Gamma));
    // A slider being changed doesn't take the wheel either: a controller scrolls with it.
    press(&mut ui, &mut s, (gamma[0] + 4.0, gamma[1] + 4.0));
    assert!(ui.changes_value());
    let before = ui.scroll_amount();
    ui.scroll(&s, SIZE, -1.0);
    assert_eq!(ui.scroll_amount(), before + 18.0);
    assert_eq!(s.gamma, 0.25);
    let cols = Columns::of(SIZE.0, SIZE.1);
    let (_, content) = ui.lines_at(&s, SIZE);
    ui.scroll(&s, SIZE, -1000.0);
    assert_eq!(ui.scroll_amount(), content - (cols.bottom - cols.top));
    ui.scroll(&s, SIZE, 1000.0);
    assert_eq!(ui.scroll_amount(), 0.0);
}

#[test]
fn a_hovered_value_takes_the_wheel_only_with_the_extra_on() {
    let mut s = Settings::default();
    let mut ui = ui();
    let item = Item::Vanilla(Opt::AttackIndicator);
    let r = row(&mut ui, &s, item);
    let before = format!("{s:?}");
    let outputs = ui.wheel(&mut s, SIZE, (r[0] + 4.0, r[1] + 4.0), -1.0);
    assert_eq!(format!("{s:?}"), before, "the hovered value stays put");
    assert!(outputs.is_empty());

    s.extras.wheel_cycles_settings = true;
    let r = row(&mut ui, &s, item);
    let before = format!("{s:?}");
    let outputs = ui.wheel(&mut s, SIZE, (r[0] + 4.0, r[1] + 4.0), -1.0);
    assert_ne!(format!("{s:?}"), before, "the hovered value steps");
    assert_eq!(outputs, [CLICK, CHANGED]);
    // A tick box leaves it to scroll the list.
    let vsync = row(&mut ui, &s, Item::Vanilla(Opt::Vsync));
    let before = s.vsync;
    assert!(
        ui.wheel(&mut s, SIZE, (vsync[0] + 4.0, vsync[1] + 4.0), -1.0)
            .is_empty()
    );
    assert_eq!(s.vsync, before);
}

#[test]
fn the_arrows_move_between_rows_in_view_and_over_to_the_page_list() {
    let mut s = Settings::default();
    let mut ui = ui();
    // General's last row, against the bottom of the view, then Up: the row over it.
    let last = Item::Vanilla(Opt::Vsync);
    row(&mut ui, &s, last);
    focus_on(&mut ui, last);
    key(&mut ui, &mut s, K::ArrowUp);
    let over = Item::Vanilla(Opt::MaxFps);
    assert_eq!(ui.focused_row(), Some(over));
    assert!(ui.in_view(&s, SIZE, over));
    // Left leaves the plate.
    key(&mut ui, &mut s, K::ArrowLeft);
    assert_eq!(ui.focused_row(), None, "{:?}", ui.focused());
    // Up from Done: the page list's last page.
    ui.set_focus(Some(Target::Done));
    key(&mut ui, &mut s, K::ArrowUp);
    assert_eq!(ui.focused(), Some(Target::Page(Page::Hdr)));
    // Its row wheeled far out of view: Down takes the first row in view, as it is.
    focus_on(&mut ui, Item::Horizon(H::Preset));
    ui.scroll(&s, SIZE, -1000.0);
    let before = ui.scroll_amount();
    assert!(before > 0.0);
    key(&mut ui, &mut s, K::ArrowDown);
    let item = ui.focused_row().unwrap();
    assert!(ui.in_view(&s, SIZE, item), "{item:?}");
    assert_eq!(ui.scroll_amount(), before);
}

#[test]
fn the_keyboard_tabs_through_settings_and_steps_sliders() {
    let mut s = Settings::default();
    let mut ui = ui();
    s.horizon.chunk_updates = 10;
    let tab_to = |ui: &mut Ui, s: &mut Settings, target| {
        (0..40).any(|_| {
            key(ui, s, K::Tab);
            ui.focused() == Some(target)
        })
    };
    // Tab reaches the page list; Enter opens Advanced and Tab goes on into it.
    assert!(tab_to(&mut ui, &mut s, Target::Page(Page::Advanced)));
    assert_eq!(key(&mut ui, &mut s, K::Enter), [CLICK]);
    let chunk_updates = Item::Horizon(H::ChunkUpdates);
    assert!(tab_to(&mut ui, &mut s, Target::Row(chunk_updates)) && ui.changes_value());
    // Tab scrolled its row into view.
    assert!(ui.in_view(&s, SIZE, chunk_updates));
    assert_eq!(key(&mut ui, &mut s, K::ArrowRight), [DRAGGED]);
    assert_eq!(s.horizon.chunk_updates, 11);
    key(&mut ui, &mut s, K::ArrowLeft);
    assert_eq!(s.horizon.chunk_updates, 10);
    // Space lets go of the value: the arrows move the focus again.
    key(&mut ui, &mut s, K::Space);
    assert!(!ui.changes_value());
    key(&mut ui, &mut s, K::ArrowDown);
    assert_eq!(ui.focused_row(), Some(Item::Horizon(H::UploadBudget)));
    // Enter presses a switch; Escape leaves.
    row(&mut ui, &s, Item::Horizon(H::Fog));
    focus_on(&mut ui, Item::Horizon(H::Fog));
    assert_eq!(key(&mut ui, &mut s, K::Enter), [CLICK, CHANGED]);
    assert!(!s.horizon.fog);
    assert_eq!(key(&mut ui, &mut s, K::Escape), [Output::Done]);
}

/// On another's server Fullbright's row is gone and the screen draws again; its choice is
/// kept for the next world that allows it (#3823).
#[test]
fn fullbright_row_is_hidden_while_held_and_keeps_its_choice() {
    let mut s = Settings::default();
    s.extras.fullbright = true;
    let screen = GraphicsScreen::default();
    let listed = |s: &Settings, item| {
        let sheets = screen.sheets(s);
        let groups = sheets.into_iter().flat_map(|sheet| sheet.groups);
        groups.flat_map(|group| group.rows).any(|r| r.id == item)
    };
    let fullbright = Item::Extra(crate::extras::Item::Fullbright);
    let lights = Item::Extra(crate::extras::Item::DynamicLights);
    assert!(listed(&s, fullbright));
    let free = screen.stamp(&s);
    s.fullbright_held = true;
    assert!(!listed(&s, fullbright));
    assert!(listed(&s, lights));
    assert_ne!(screen.stamp(&s), free);
    assert!(s.extras.fullbright);
    s.fullbright_held = false;
    assert!(listed(&s, fullbright));
}

#[test]
fn auto_explains_the_active_backend_after_a_graphics_crash_until_reselected() {
    let mut s = Settings::default();
    s.horizon.lost_drivers.push("Dx12 gpu".into());
    let mut output = NONE;
    output.api = Some(GraphicsApi::OpenGl);
    let setting = rows()
        .into_iter()
        .flat_map(|(_, groups)| groups)
        .flat_map(|(_, rows)| rows)
        .find(|r| r.item == Item::Horizon(H::GraphicsApi))
        .unwrap();
    lang::scoped(lang::Language::load(&[], "en_us"), || {
        assert_eq!(
            super::row(setting, &s, &output).chosen.as_deref(),
            Some("Horizon switched to OpenGL after graphics crashes.")
        );
        set_graphics_api(&mut s, GraphicsApi::Auto);
        assert!(super::row(setting, &s, &output).chosen.is_none());
    });
}

#[test]
fn inactive_video_switch_still_takes_focus_and_explains_itself() {
    use crate::widgets;
    let mut s = Settings::default();
    s.horizon.dynamic_resolution = true;
    let mut ui = ui();
    let item = Item::Horizon(H::DynamicResolution);
    row(&mut ui, &s, item);
    let mut batch = HudBatch::scratch([1280, 720]);
    let size = (batch.width, batch.height);
    let at = ui.point_at(&s, size, item);
    widgets::set_narrating(true);
    widgets::begin_screen(|| widgets::ScreenInfo::new("video", "Video"));
    ui.draw_test_frame(
        &s,
        &mut batch,
        &crate::hud::test_atlas(),
        at,
        true,
        None,
        &mut |_, _| {},
    );
    widgets::end_frame(widgets::generation() + 1);
    let narration = widgets::take_last_narration();
    widgets::set_narrating(false);
    let entry = narration
        .items
        .iter()
        .find(|n| n.hovered == Some(true))
        .unwrap();
    let hint = entry.hint.as_deref().unwrap();
    assert!(
        hint.contains("Inactive") && hint.contains("below 100%"),
        "{hint}"
    );
    assert!(widgets::last_targets().iter().any(|t| t.rect == entry.rect));
    ui.click(&mut s, at, size, false, false, false);
    assert!(!s.horizon.dynamic_resolution);
    assert!(ui.tab_reaches(&s, SIZE, item));
    focus_on(&mut ui, item);
    key(&mut ui, &mut s, K::Enter);
    assert!(s.horizon.dynamic_resolution);
}

fn video_row(s: &Settings, output: EffectiveOutput, item: Item) -> Row<Item> {
    GraphicsScreen {
        output,
        ..Default::default()
    }
    .sheets(s)
    .into_iter()
    .flat_map(|sheet| sheet.groups)
    .flat_map(|group| group.rows)
    .find(|row| row.id == item)
    .unwrap()
}

#[test]
fn unsupported_anisotropy_explains_the_limit_and_allows_switching_to_rgss() {
    let mut s = Settings::default();
    s.file
        .set("textureFiltering", crate::options_file::V::Int(2));
    let mut unsupported = NONE;
    unsupported.no_anisotropy = true;
    let filtering = Item::Vanilla(Opt::TextureFiltering);
    let slider = Item::Vanilla(Opt::MaxAnisotropy);
    for item in [filtering, slider] {
        let row = video_row(&s, unsupported, item);
        assert!(row.live);
        assert!(row.why.unwrap().contains("1x"));
        assert!(video_row(&s, NONE, item).why.is_none());
    }
    filtering.cycle(&mut s, true, FB, &unsupported);
    assert_eq!(s.file.int("textureFiltering"), 1);
    assert!(video_row(&s, unsupported, filtering).why.is_none());
    assert!(!video_row(&s, unsupported, slider).live);
}

#[test]
fn inactive_video_rows_can_be_edited_before_they_take_effect() {
    let mut s = Settings::default();
    s.horizon.dynamic_resolution = true;
    s.horizon.shadow_cache = true;
    let find = |s: &Settings, item| video_row(s, NONE, item);
    let dynamic = Item::Horizon(H::DynamicResolution);
    let target = Item::Horizon(H::TargetFps);
    let sharp = Item::Horizon(H::UpscalingSharpness);
    let zoom = Item::Extra(crate::extras::Item::LodZoomDetail);
    let shadow = Item::Horizon(H::ShadowCache);
    for item in [
        dynamic,
        target,
        sharp,
        zoom,
        shadow,
        Item::Horizon(H::FarDetail),
    ] {
        let row = find(&s, item);
        assert!(row.live && row.why.is_some(), "{item:?}");
        if matches!(
            item,
            Item::Horizon(H::DynamicResolution | H::ShadowCache) | Item::Extra(_)
        ) {
            assert_eq!(row.value, Value::Switch(true));
            assert!(row.tag.is_some());
        }
    }
    assert!(find(&s, Item::Horizon(H::LodDiskCache)).why.is_none());
    shadow.cycle(&mut s, false, FB, &NONE);
    assert!(!s.horizon.shadow_cache);
    target.set_slider(&mut s, 1.0, &NONE);
    assert!(s.horizon.dynamic_resolution);
    assert_eq!(s.horizon.target_fps, 240);
    s.horizon.resolution_scale = 125;
    assert!(find(&s, dynamic).why.is_some());
    Item::Horizon(H::ResolutionScale).set_slider(&mut s, 0.0, &NONE);
    assert!(find(&s, dynamic).why.is_none() && find(&s, target).why.is_none());
    let mut untimed = NONE;
    untimed.no_gpu_timer = true;
    assert!(dynamic.inactive(&s, &untimed).is_some());
    assert!(target.inactive(&s, &untimed).is_some());
    dynamic.cycle(&mut s, false, FB, &NONE);
    assert!(find(&s, target).why.is_some());
    s.horizon.taa = true;
    assert!(find(&s, sharp).why.is_some());
    Item::Horizon(H::Upscaling).cycle(&mut s, false, FB, &NONE);
    assert!(find(&s, sharp).why.is_none());
    let mut pack = NONE.with_pack(true);
    assert!(sharp.inactive(&s, &pack).is_some());
    assert!(shadow.inactive(&s, &pack).is_some());
    pack.pack_sharpens = true;
    pack.cacheable_shadows = true;
    assert!(sharp.inactive(&s, &pack).is_none());
    assert!(shadow.inactive(&s, &pack).is_none());
    assert!(shadow.inactive(&s, &pack.shown(false)).is_some());
    // A `shaders/` pack's smaller picture is sharpened without TAA.
    let mut classic = NONE.with_pack(true);
    classic.pack_enlarges = true;
    let mut scaled = s.clone();
    scaled.horizon.taa = false;
    scaled.horizon.resolution_scale = 100;
    assert!(sharp.inactive(&scaled, &classic).is_some());
    assert!(video_row(&scaled, classic, sharp).folded);
    scaled.horizon.resolution_scale = 75;
    assert!(sharp.inactive(&scaled, &classic).is_none());
    assert!(!video_row(&scaled, classic, sharp).folded);
    // TAA's Upscaling makes the picture smaller too, until the scale makes up for it.
    scaled.horizon.taa = true;
    scaled.horizon.upscaling = Upscaling::Quality;
    for (scale, sharpens) in [(100, true), (145, true), (150, false)] {
        scaled.horizon.resolution_scale = scale;
        assert_eq!(
            sharp.inactive(&scaled, &classic).is_none(),
            sharpens,
            "{scale}%"
        );
    }
    scaled.horizon.taa = false;
    scaled.horizon.resolution_scale = 75;
    // A native pack's picture isn't, nor a `shaders/` pack's without a `final`.
    scaled.running_pack = Some("Sunny Day".into());
    assert!(video_row(&scaled, NONE.with_pack(true), sharp).folded);
    assert!(sharp.inactive(&scaled, &classic.shown(false)).is_some());
    Item::Horizon(H::LodDistance).set_slider(&mut s, 1.0, &NONE);
    for item in [zoom, Item::Horizon(H::FarDetail)] {
        assert!(find(&s, item).why.is_none());
    }
}

/// The strip says what a row does, what its chosen value does where that differs, and why a
/// greyed row can't be used; the search finds a row by what it does.
#[test]
fn rows_describe_their_value_their_cost_and_why_they_are_greyed() {
    let mut s = Settings::default();
    let rows_of = |s: &Settings| -> Vec<Row<Item>> {
        let sheets = GraphicsScreen::default().sheets(s);
        let groups = sheets.into_iter().flat_map(|sheet| sheet.groups);
        groups.flat_map(|group| group.rows).collect()
    };
    let find = |s: &Settings, item| rows_of(s).into_iter().find(|r| r.id == item).unwrap();
    let culling = find(&s, Item::Horizon(H::EntityCulling));
    assert_eq!(
        culling.chosen.as_deref(),
        Some("No entity occlusion culling.")
    );
    assert!(culling.cost.is_some() && culling.live);
    s.horizon.entity_culling = EntityCullingMode::Off;
    let precheck = find(&s, Item::Horizon(H::EntityCullingPrecheck));
    assert!(!precheck.live);
    assert_eq!(
        precheck.why.as_deref(),
        Some("Only applies to asynchronous entity culling. (Performance → Entity Culling)")
    );
    let calibrate = find(&s, Item::Horizon(H::HdrCalibrate));
    assert_eq!(calibrate.value, Value::Press);
}

/// Every change a press or a slide makes, the stamp reads (`read`: the rows are built again).
#[test]
fn every_change_a_row_makes_is_stamped() {
    let mut screen = GraphicsScreen {
        framebuffer: FB,
        output: NONE,
        benchmark: None,
    };
    let default = Settings::default();
    for (_, item) in items() {
        let mut s = default.clone();
        if item.blocked(&s, &NONE).is_some() {
            continue;
        }
        match item.slider(&s) {
            Some(position) => {
                item.set_slider(&mut s, if position < 0.5 { 1.0 } else { 0.0 }, &NONE)
            }
            None => {
                screen.press(&mut s, item, false);
            }
        }
        if format!("{s:?}") == format!("{default:?}") {
            continue;
        }
        // `read` and not the stamp, which also reads what other tests offer meanwhile.
        let reads = |s: &Settings| format!("{:?}", read(s));
        assert_ne!(reads(&s), reads(&default), "{item:?}");
    }
}

#[test]
fn rows_split_vanilla_labels_into_name_and_value() {
    let s = Settings::default();
    let (name, value) = parts(Item::Horizon(H::LodDistance), &s, &NONE);
    assert_eq!(
        (name.as_str(), value.as_deref()),
        ("LOD Distance", Some("Off"))
    );
    let (name, value) = parts(Item::Horizon(H::HdrCalibrate), &s, &NONE);
    assert!(!name.is_empty() && value.is_none());
}

#[test]
fn lod_distance_slides_after_render_distance_without_changing_it() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::LodDistance);
    let near = s.render_distance;
    assert_eq!(item.label(&s, &NONE).plain(), "LOD Distance: Off");
    assert_eq!(item.slider(&s), Some(0.0));
    let items: Vec<_> = items().into_iter().map(|(_, i)| i).collect();
    let render = items
        .iter()
        .position(|i| *i == Item::Vanilla(Opt::RenderDistance))
        .unwrap();
    assert_eq!(items[render + 1], item);
    // Every stop is reachable and reads back as the same position.
    for (i, &distance) in LOD_STEPS.iter().enumerate() {
        let at = i as f32 / (LOD_STEPS.len() - 1) as f32;
        item.set_slider(&mut s, at, &NONE);
        assert_eq!(s.horizon.lod_distance, distance);
        assert_eq!(item.slider(&s), Some(at));
        assert_eq!(s.render_distance, near);
    }
    // The ends are off and the whole world, which the far terrain plans.
    item.set_slider(&mut s, 0.0, &NONE);
    assert_eq!(s.horizon.lod_distance, 0);
    item.set_slider(&mut s, 1.0, &NONE);
    assert_eq!(s.horizon.lod_distance, crate::lod::MAX_CHUNKS);
    assert_eq!(
        item.label(&s, &NONE).plain(),
        format!("LOD Distance: {} chunks", crate::lod::MAX_CHUNKS)
    );
    item.set_slider(&mut s, 11.0 / 23.0, &NONE);
    assert_eq!(s.horizon.lod_distance, 1024);
    assert_eq!(item.label(&s, &NONE).plain(), "LOD Distance: 1024 chunks");
    // The fine stops: a ring of far terrain just past a small render
    // distance, which the doubling steps skipped (#9694).
    item.set_slider(&mut s, 1.0 / 23.0, &NONE);
    assert_eq!(s.horizon.lod_distance, 16);
    assert_eq!(item.label(&s, &NONE).plain(), "LOD Distance: 16 chunks");
    item.set_slider(&mut s, 2.0 / 23.0, &NONE);
    assert_eq!(s.horizon.lod_distance, 24);
    // A distance between stops (from the file) sits on the next one.
    s.horizon.lod_distance = 3000;
    assert_eq!(item.slider(&s), Some(13.0 / 23.0));
    s.horizon.lod_distance = 12;
    assert_eq!(item.slider(&s), Some(1.0 / 23.0));
}

/// With far terrain on, Render Distance reads "Full Detail Distance" but keeps vanilla's
/// `options.chunks` value: it was Horizon's "%s chunks", so "12 Chunks" became "12 chunks"
/// (#14880).
#[test]
fn full_detail_distance_keeps_the_vanilla_chunk_count() {
    struct Vanilla;
    impl lang::ResourceSource for Vanilla {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            (path == "assets/minecraft/lang/en_us.json").then(|| {
                serde_json::to_vec(&serde_json::json!({
                    "options.renderDistance": "Render Distance",
                    "options.chunks": "%s Chunks",
                    "options.generic_value": "%s: %s"
                }))
                .unwrap()
            })
        }
    }
    let mut s = Settings::default();
    let near = s.render_distance;
    let render = Item::Vanilla(Opt::RenderDistance);
    let ((off, on), _) = lang::scoped(lang::Language::load(&[&Vanilla], "en_us"), || {
        let off = render.label(&s, &NONE).plain();
        s.horizon.lod_distance = 256;
        (off, render.label(&s, &NONE).plain())
    });
    assert_eq!(off, format!("Render Distance: {near} Chunks"));
    assert_eq!(on, format!("Full Detail Distance: {near} Chunks"));
}
