use super::*;
use crate::{
    bundled_text::bundled,
    graphics_style as style,
    hud::{HudAtlas, HudBatch},
    settings_shell::{Columns, Hosted, Shell, Target},
};
use winit::keyboard::KeyCode as K;

pub(super) const SIZE: (f32, f32) = (640.0, 360.0);
pub(super) const FB: [i32; 2] = [1920, 1080];
pub(super) const CLICK: Output = Output::Event(Event::ButtonClick);
pub(super) const CHANGED: Output = Output::Event(Event::Changed);
pub(super) const DRAGGED: Output = Output::Event(Event::SliderDrag);
/// A renderer whose destination offers nothing and whose display reports nothing.
pub(super) const NONE: EffectiveOutput = EffectiveOutput::NONE;

pub(super) type Ui = Shell<GraphicsScreen>;
pub(super) fn ui() -> Ui {
    let mut ui = Ui::default();
    ui.screen.framebuffer = FB;
    ui
}
/// What a window's renderer shows the screen when its display offers HDR output (`hdr`)
/// and reports `system` HDR, at 400/1000 nits.
pub(super) fn offering(hdr: bool, system: Option<bool>) -> EffectiveOutput {
    use crate::gfx::{HdrOutput, output::tests};
    let (caps, reading) = tests::window(hdr.then_some(HdrOutput::Pq), system);
    tests::snapshot(
        &crate::graphics::Graphics::default(),
        Default::default(),
        caps,
        reading,
    )
}
pub(super) fn items() -> Vec<(Page, Item)> {
    rows()
        .into_iter()
        .flat_map(|(page, groups)| {
            groups
                .into_iter()
                .flat_map(|(_, rows)| rows)
                .map(move |r| (page, r.item))
        })
        .collect()
}
/// Where `item`'s row is on screen now (its page open and the list scrolled to it first).
pub(super) fn row(ui: &mut Ui, s: &Settings, item: Item) -> [f32; 4] {
    ui.show(items().into_iter().find(|(_, i)| *i == item).unwrap().0);
    let (_, y) = ui.point_at(s, SIZE, item);
    let cols = Columns::of(SIZE.0, SIZE.1);
    [cols.list_x, y - style::ROW / 2.0, cols.list_w, style::ROW]
}
pub(super) fn press(ui: &mut Ui, s: &mut Settings, at: (f32, f32)) -> Vec<Output> {
    ui.click(s, at, SIZE, false, false, false)
}
pub(super) fn press_shift(
    ui: &mut Ui,
    s: &mut Settings,
    at: (f32, f32),
    shift: bool,
) -> Vec<Output> {
    ui.click(s, at, SIZE, false, false, shift)
}
pub(super) fn key(ui: &mut Ui, s: &mut Settings, key: K) -> Vec<Output> {
    ui.key(s, key, None, false, SIZE)
}
pub(super) fn focus_on(ui: &mut Ui, item: Item) {
    ui.set_focus(Some(Target::Row(item)));
}

pub(super) fn advanced_title(s: &Settings) -> String {
    GraphicsScreen::default()
        .sheets(s)
        .into_iter()
        .find(|page| page.id == Page::Advanced)
        .unwrap()
        .name
}

#[test]
fn presets_set_vanilla_and_horizon_options() {
    let mut s = Settings::default();
    // The anti-aliasing and the resolution are the player's: no preset sets them, and
    // changing them keeps the preset.
    (s.horizon.taa, s.horizon.upscaling) = (true, Upscaling::Quality);
    (s.horizon.resolution_scale, s.horizon.dynamic_resolution) = (85, true);
    Item::Horizon(H::Preset).cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.preset, Preset::FullPerformance);
    assert_eq!(s.render_distance, 6);
    assert_eq!(s.clouds, "false");
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);
    assert!(s.horizon.opaque_ice);
    // The next one puts back what only Full Performance lowers.
    Item::Horizon(H::Preset).cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.preset, Preset::Performance);
    assert_eq!(s.render_distance, 8);
    assert!(!s.horizon.opaque_ice);
    // Any quality change leaves the preset.
    Item::Vanilla(Opt::Clouds).cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.preset, Preset::Custom);
    // Display preferences keep it.
    Item::Horizon(H::Preset).cycle(&mut s, true, [854, 480], &NONE);
    Item::Vanilla(Opt::Vsync).cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.preset, Preset::Ultra);
    // Ultra keeps the optimizations that leave the picture as it is, and no others.
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);
    assert_eq!((s.horizon.lod_distance, s.horizon.opaque_ice), (128, false));
    let g = &s.horizon;
    assert_eq!((g.resolution_scale, g.dynamic_resolution), (85, true));
    assert_eq!(
        (g.fxaa, g.taa, g.upscaling),
        (false, true, Upscaling::Quality)
    );
    Item::Horizon(H::Antialiasing).cycle(&mut s, false, [854, 480], &NONE);
    Item::Horizon(H::ResolutionScale).set_slider(&mut s, 1.0, &NONE);
    assert_eq!(s.horizon.preset, Preset::Ultra);
}

#[test]
fn screenshot_quality_cycles_1_2_4_8_and_keeps_the_preset() {
    let mut s = Settings::default();
    Item::Horizon(H::Preset).cycle(&mut s, false, [854, 480], &NONE);
    let mut seen = Vec::new();
    for _ in 0..4 {
        Item::Horizon(H::ScreenshotQuality).cycle(&mut s, false, [854, 480], &NONE);
        seen.push(s.horizon.screenshot_quality);
    }
    assert_eq!(seen, [2, 4, 8, 1]);
    Item::Horizon(H::ScreenshotQuality).cycle(&mut s, true, [854, 480], &NONE);
    assert_eq!(s.horizon.screenshot_quality, 8);
    assert_eq!(s.horizon.preset, Preset::FullPerformance);
}

#[test]
fn upload_budget_slider_steps() {
    let mut s = Settings::default();
    H::UploadBudget.set_slider(&mut s, 1.0);
    assert_eq!(s.horizon.upload_budget_kib, 16384);
    assert_eq!(H::UploadBudget.slider(&s), Some(1.0));
    H::UploadBudget.set_slider(&mut s, 0.0);
    assert_eq!(s.horizon.upload_budget_kib, 0);
}

#[test]
fn antialiasing_cycles_spatial_temporal_and_multisampled_modes() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::Antialiasing);
    let msaa = EffectiveOutput { msaa: true, ..NONE };
    for label in ["FXAA", "TAA", "4x MSAA", "Off"] {
        item.cycle(&mut s, false, [854, 480], &msaa);
        assert_eq!(
            item.label(&s, &msaa).plain(),
            format!("Anti-aliasing: {label}")
        );
    }
    item.cycle(&mut s, true, [854, 480], &msaa);
    assert_eq!(
        (s.horizon.fxaa, s.horizon.taa, s.horizon.msaa4x),
        (false, false, true)
    );

    // Upscaling needs TAA: a ratio turns it on, leaving TAA goes back to Native.
    s.horizon.taa = false;
    s.horizon.msaa4x = false;
    let upscaling = Item::Horizon(H::Upscaling);
    upscaling.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(upscaling.label(&s, &NONE).plain(), "Upscaling: Quality");
    assert!(s.horizon.taa);
    // A renderer that can't draw 4x MSAA goes from TAA to Off.
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.upscaling, Upscaling::Native);
    assert_eq!(item.label(&s, &NONE).plain(), "Anti-aliasing: Off");

    // The Upscaling row is only on the screen while TAA is on.
    assert!(!shown(upscaling, &s));
    s.horizon.taa = true;
    assert!(shown(upscaling, &s));
}

#[test]
fn entity_culling_modes_are_opt_in_and_cycle_from_its_row() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::EntityCulling);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
    assert_eq!(item.label(&s, &NONE).plain(), "Entity Culling: Off");
    let mut ui = ui();
    let r = row(&mut ui, &s, item);
    for mode in [
        EntityCullingMode::Synchronous,
        EntityCullingMode::Asynchronous,
    ] {
        s.horizon.preset = Preset::Balanced;
        assert_eq!(
            press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)),
            [CLICK, CHANGED]
        );
        assert_eq!(s.horizon.entity_culling, mode);
        assert_eq!(s.horizon.preset, Preset::Custom);
    }
    assert_eq!(
        item.label(&s, &NONE).plain(),
        "Entity Culling: Asynchronous"
    );
}

#[test]
fn particle_culling_modes_are_opt_in_and_cycle_from_its_row() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::ParticleCulling);
    assert_eq!(s.horizon.particle_culling, ParticleCullingMode::Off);
    assert_eq!(item.label(&s, &NONE).plain(), "Particle Culling: Off");
    for mode in ParticleCullingMode::ALL {
        s.horizon.particle_culling = mode;
        assert_eq!(
            crate::graphics::Graphics::parse(&s.horizon.serialize()).particle_culling,
            mode
        );
    }
    s.horizon.particle_culling = ParticleCullingMode::Off;
    let mut ui = ui();
    let r = row(&mut ui, &s, item);
    for (mode, label) in [
        (ParticleCullingMode::Synchronous, "Synchronous"),
        (ParticleCullingMode::Asynchronous, "Asynchronous"),
        (ParticleCullingMode::Off, "Off"),
    ] {
        s.horizon.preset = Preset::Balanced;
        assert_eq!(
            press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)),
            [CLICK, CHANGED]
        );
        assert_eq!(s.horizon.particle_culling, mode);
        assert_eq!(s.horizon.preset, Preset::Custom);
        assert_eq!(
            item.label(&s, &NONE).plain(),
            format!("Particle Culling: {label}")
        );
    }
}

#[test]
fn graphics_cycle_button_cycles_forward_and_shift_click_cycles_backward_with_wrapping() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::EntityCulling);
    let mut ui = ui();
    let r = row(&mut ui, &s, item);
    let at = (r[0] + 4.0, r[1] + 4.0);

    // 1. Feature without shift (normal click): cycles forward (+1)
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
    assert_eq!(press_shift(&mut ui, &mut s, at, false), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Synchronous);

    assert_eq!(press_shift(&mut ui, &mut s, at, false), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);

    // 3. Wrap-around forward (at max value, normal click wraps to min / 0)
    assert_eq!(press_shift(&mut ui, &mut s, at, false), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);

    // 4. Wrap-around backward (at min / 0, shift-click wraps to max)
    assert_eq!(press_shift(&mut ui, &mut s, at, true), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);

    // 2. Feature with shift: cycles backward (-1)
    assert_eq!(press_shift(&mut ui, &mut s, at, true), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Synchronous);

    assert_eq!(press_shift(&mut ui, &mut s, at, true), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
}

#[test]
fn left_and_right_step_a_focused_choice_back_and_on() {
    let mut s = Settings::default();
    let mut ui = ui();
    row(&mut ui, &s, Item::Horizon(H::EntityCulling));
    focus_on(&mut ui, Item::Horizon(H::EntityCulling));
    assert_eq!(key(&mut ui, &mut s, K::ArrowLeft), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);
    assert_eq!(key(&mut ui, &mut s, K::ArrowRight), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
    assert_eq!(ui.focused_row(), Some(Item::Horizon(H::EntityCulling)));
}

#[test]
fn entity_culling_precheck_slider_is_only_live_for_async() {
    let item = Item::Horizon(H::EntityCullingPrecheck);
    let mut s = Settings::default();
    let initial = s.horizon.entity_culling_precheck;

    for mode in [EntityCullingMode::Off, EntityCullingMode::Synchronous] {
        s.horizon.entity_culling = mode;
        assert_eq!(
            item.blocked(&s, &NONE),
            Some("Only applies to asynchronous entity culling.")
        );

        let mut ui = ui();
        let row_rect = row(&mut ui, &s, item);
        assert!(press(&mut ui, &mut s, (row_rect[0] + 4.0, row_rect[1] + 4.0)).is_empty());
        item.set_slider(&mut s, 1.0, &NONE);
        assert_eq!(s.horizon.entity_culling_precheck, initial);

        assert!(!ui.tab_reaches(&s, SIZE, item));
        focus_on(&mut ui, item);
        key(&mut ui, &mut s, K::Enter);
        assert!(!ui.changes_value());
        key(&mut ui, &mut s, K::ArrowRight);
        assert_eq!(s.horizon.entity_culling_precheck, initial);
    }

    let reason = "Only applies to asynchronous entity culling.";
    for code in [
        "en_us", "de_de", "es_es", "fr_fr", "pl_pl", "ru_ru", "tr_tr", "uk_ua", "zh_cn",
    ] {
        let (shown, missed) = lang::scoped(lang::Language::load(&[], code), || {
            lang::get(item.blocked(&s, &NONE).unwrap())
        });
        assert_eq!(shown, bundled(code, reason), "{code}");
        assert!(missed.is_empty(), "{code}: {missed:?}");
    }

    s.horizon.entity_culling = EntityCullingMode::Asynchronous;
    assert_eq!(item.blocked(&s, &NONE), None);
    let mut ui = ui();
    let row_rect = row(&mut ui, &s, item);
    let (track_x, track_w) = Columns::of(SIZE.0, SIZE.1).track();
    assert_eq!(
        press(
            &mut ui,
            &mut s,
            (track_x + track_w - 4.0, row_rect[1] + 4.0)
        ),
        [DRAGGED]
    );
    assert_eq!(s.horizon.entity_culling_precheck, 512);
}

#[test]
fn opaque_ice_toggles_and_round_trips() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::OpaqueIce);
    assert_eq!(item.switch(&s), Some(false));
    assert_eq!(item.label(&s, &NONE).plain(), "Opaque Ice: Off");
    item.cycle(&mut s, false, FB, &NONE);
    assert_eq!(item.label(&s, &NONE).plain(), "Opaque Ice: On");
    assert!(
        crate::graphics::Graphics::parse(&s.horizon.serialize()).opaque_ice,
        "the choice is saved"
    );
    item.cycle(&mut s, false, FB, &NONE);
    assert_eq!(item.switch(&s), Some(false));
    assert!(!crate::graphics::Graphics::parse(&s.horizon.serialize()).opaque_ice);

    // Opaque ice stays on Performance because it changes how ice looks.
    let group = rows()
        .into_iter()
        .flat_map(|(page, groups)| groups.into_iter().map(move |(_, b)| (page, b)))
        .find(|(_, b)| b.iter().any(|r| r.item == item))
        .unwrap();
    assert_eq!(group.0, Page::Performance);
    assert!(group.1.iter().any(|r| r.item == item));
}

#[test]
fn leaf_culling_cycles_modes_beside_the_other_culling() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::LeafCulling);
    assert_eq!(item.switch(&s), None);
    assert_eq!(item.label(&s, &NONE).plain(), "Leaf Culling: Off");
    for label in ["Hidden Faces", "Solid", "Solid Aggressive", "Hollow", "Off"] {
        item.cycle(&mut s, false, FB, &NONE);
        assert_eq!(
            item.label(&s, &NONE).plain(),
            format!("Leaf Culling: {label}")
        );
        assert_eq!(
            crate::graphics::Graphics::parse(&s.horizon.serialize()).leaf_culling,
            s.horizon.leaf_culling
        );
    }
    item.cycle(&mut s, true, FB, &NONE);
    assert_eq!(s.horizon.leaf_culling, LeafCullingMode::Hollow);

    // The three culling settings share one group of the Performance page.
    let culling = rows()
        .into_iter()
        .flat_map(|(page, groups)| groups.into_iter().map(move |(_, b)| (page, b)))
        .find(|(_, b)| b.iter().any(|r| r.item == item))
        .unwrap();
    assert_eq!(culling.0, Page::Performance);
    let block: Vec<Item> = culling.1.iter().map(|r| r.item).collect();
    for h in [H::EntityCulling, H::ParticleCulling, H::LeafCulling] {
        assert!(block.contains(&Item::Horizon(h)), "{h:?}");
    }

    // The description names what the picked mode does.
    for mode in LeafCullingMode::ALL {
        s.horizon.leaf_culling = mode;
        let text = description(item, &s, &NONE, "fallback");
        assert_ne!(text, "fallback", "{mode:?}");
        assert!(text.len() < 80, "{mode:?}: {text}");
    }

    // A click cycles it and leaves the preset, as the other quality settings do.
    let mut ui = ui();
    s.horizon.preset = Preset::Balanced;
    s.horizon.leaf_culling = LeafCullingMode::Off;
    let r = row(&mut ui, &s, item);
    assert_eq!(
        press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)),
        [CLICK, CHANGED]
    );
    assert_eq!(s.horizon.leaf_culling, LeafCullingMode::Hidden);
    assert_eq!(s.horizon.preset, Preset::Custom);

    // A custom pack is held off until the loader has checked it.
    s.resource_packs = vec!["vanilla".into(), "faithful.zip".into()];
    assert_eq!(
        item.blocked(&s, &NONE),
        Some("horizon.graphics.leaves.unchecked")
    );
    let before_mode = s.horizon.leaf_culling;
    item.cycle(&mut s, false, FB, &NONE);
    assert_eq!(s.horizon.leaf_culling, before_mode);
    let leaf_row = |s: &Settings| {
        lang::scoped(lang::Language::load(&[], "en_us"), || {
            GraphicsScreen::default()
                .sheets(s)
                .into_iter()
                .flat_map(|sh| sh.groups)
                .flat_map(|g| g.rows)
                .find(|row| row.id == item)
                .unwrap()
        })
        .0
    };
    let screen_row = leaf_row(&s);
    assert!(!screen_row.live);
    assert_eq!(
        screen_row.why.as_deref(),
        Some("Waiting for the leaf checks on your resource packs.")
    );

    // A non-leaf custom pack unblocks leaf culling once inspected.
    s.leaf_culling_support = Some(LeafCullingSupport::Compatible);
    assert_eq!(item.blocked(&s, &NONE), None);

    // A leaf-overriding pack blocks leaf culling even if local ids look vanilla.
    s.resource_packs = vec!["vanilla".into()];
    s.leaf_culling_support = Some(LeafCullingSupport::Blocked {
        pack: "file/Autumn.zip".into(),
        reason: LeafOverride::Model,
    });
    let row = leaf_row(&s);
    assert!(!row.live);
    assert_eq!(
        row.why.as_deref(),
        Some("Autumn.zip changes leaf models or block states.")
    );

    s.leaf_culling_support = None;
    assert_eq!(item.blocked(&s, &NONE), None);
}

#[test]
fn graphics_step_slider_matches_set_slider_for_all_options() {
    // HDR's sliders step only where the display offers HDR.
    let out = offering(true, None);
    let options = [
        H::ChunkUpdates,
        H::UploadBudget,
        H::Workers,
        H::ResolutionScale,
        H::TargetFps,
        H::UpscalingSharpness,
        H::HdrPaperWhite,
        H::HdrPeak,
        H::HdrBlackLevel,
        H::HdrUiBrightness,
        H::HdrColorBoost,
    ];
    for h in options {
        let item = Item::Horizon(h);
        let steps = h.slider_steps().expect("steps defined");
        for i in 0..steps {
            let pos = i as f32 / steps as f32;
            let mut s1 = Settings::default();
            let mut s2 = Settings::default();
            s1.horizon.hdr = HdrMode::On;
            s2.horizon.hdr = HdrMode::On;
            h.set_slider(&mut s1, pos);

            item.step_slider(&mut s1, true, 200.0, &out);
            let next_pos = (i + 1) as f32 / steps as f32;
            h.set_slider(&mut s2, next_pos);
            assert_eq!(
                item.slider(&s1),
                item.slider(&s2),
                "{h:?} step forward from {i}"
            );
        }
        for i in 1..=steps {
            let pos = i as f32 / steps as f32;
            let mut s1 = Settings::default();
            let mut s2 = Settings::default();
            s1.horizon.hdr = HdrMode::On;
            s2.horizon.hdr = HdrMode::On;
            h.set_slider(&mut s1, pos);

            item.step_slider(&mut s1, false, 200.0, &out);
            let prev_pos = (i - 1) as f32 / steps as f32;
            h.set_slider(&mut s2, prev_pos);
            assert_eq!(
                item.slider(&s1),
                item.slider(&s2),
                "{h:?} step backward from {i}"
            );
        }
    }
}
#[test]
#[ignore = "daily"]
fn hdr_sliders_step_through_every_value_they_can_be_set_to() {
    let out = offering(true, None);
    let value = |h: H, s: &Settings| match h {
        H::HdrPaperWhite => s.horizon.hdr_paper_white,
        H::HdrPeak => s.horizon.hdr_peak,
        H::HdrBlackLevel => s.horizon.hdr_black_level,
        H::HdrUiBrightness => s.horizon.hdr_ui_nits,
        _ => unreachable!(),
    };
    let fresh = || {
        let mut s = Settings::default();
        s.horizon.hdr = HdrMode::On;
        s
    };
    for h in [
        H::HdrPaperWhite,
        H::HdrPeak,
        H::HdrBlackLevel,
        H::HdrUiBrightness,
    ] {
        // Everything a drag can land on, each read back where the slider puts it.
        // `set_slider` overwrites only this slider's field, so both settings are reused.
        let mut set = std::collections::BTreeSet::new();
        let (mut s, mut again) = (fresh(), fresh());
        for i in 0..=10_000 {
            h.set_slider(&mut s, i as f32 / 10_000.0);
            let v = value(h, &s);
            set.insert(v);
            h.set_slider(&mut again, h.slider(&s).unwrap());
            assert_eq!(value(h, &again), v, "{h:?} round trip");
        }
        // Everything a key or the controller reaches, from the bottom to the top.
        let mut s = fresh();
        h.set_slider(&mut s, 0.0);
        let mut stepped = std::collections::BTreeSet::from([value(h, &s)]);
        for _ in 0..h.slider_steps().unwrap() {
            Item::Horizon(h).step_slider(&mut s, true, 200.0, &out);
            stepped.insert(value(h, &s));
        }
        assert_eq!(stepped, set, "{h:?}");
    }
    // Auto, then 10..480 by 10; Auto, then 200..2000 by 50 and 2500..10 000 by 500;
    // 0..1 nit by 0.01 with 0 no lift.
    let mut s = fresh();
    let reach = |h: H, s: &mut Settings| {
        h.set_slider(s, 0.0);
        let mut all = vec![value(h, s)];
        for _ in 0..h.slider_steps().unwrap() {
            Item::Horizon(h).step_slider(s, true, 200.0, &out);
            all.push(value(h, s));
        }
        all
    };
    let paper: Vec<u32> = std::iter::once(0).chain((10..=480).step_by(10)).collect();
    assert_eq!(reach(H::HdrPaperWhite, &mut s), paper);
    let peak: Vec<u32> = std::iter::once(0)
        .chain((200..=2000).step_by(50))
        .chain((2500..=10_000).step_by(500))
        .collect();
    assert_eq!(reach(H::HdrPeak, &mut s), peak);
    assert_eq!(
        reach(H::HdrBlackLevel, &mut s),
        (0..=100).collect::<Vec<u32>>()
    );
}
/// Horizon's graphics captions are English sentences that the language table keys by
/// themselves, so a caption, description or value that is not in `en_us.json` shows in
/// English in every language. Every text the screen shows, with each setting cycled
/// through its values (#1927).
#[test]
fn every_graphics_text_is_in_the_language_table() {
    let (_, missed) = lang::scoped(lang::Language::load(&[], "de_de"), || {
        for hdr in HdrMode::ALL {
            let mut s = Settings::default();
            s.horizon.hdr = hdr;
            s.horizon.taa = true;
            for _ in 0..8 {
                for (page, groups) in rows() {
                    lang::get(page.name());
                    lang::get(page.about());
                    for (group, rows) in groups {
                        lang::get(group);
                        for row in rows {
                            // Vanilla's captions are vanilla's keys, not loaded here.
                            if let Item::Horizon(_) = row.item {
                                row.item.label(&s, &NONE);
                            }
                            let text = description(row.item, &s, &NONE, row.text);
                            lang::get(text);
                            lang::get(row.cost.label());
                            if let Some(why) = row
                                .item
                                .blocked(&s, &NONE)
                                .or_else(|| row.item.inactive(&s, &NONE))
                            {
                                lang::get(why);
                            }
                            if let Item::Horizon(h) = row.item {
                                h.cycle(&mut s, false, &NONE);
                            }
                        }
                    }
                }
            }
        }
        for text in [
            "Search options",
            "Results for \"%s\"",
            "No settings match.",
            "Undo",
            "Done",
            "horizon.graphics.leaves.model",
            "horizon.graphics.leaves.texture",
            "horizon.graphics.leaves.filter",
            "horizon.graphics.leaves.connected",
            "horizon.graphics.leaves.unreadable",
            "horizon.graphics.leaves.unchecked",
            MESH_MEMORY,
            "%s changed",
        ] {
            lang::get(text);
        }
    });
    // `labelled` also looks up values that are already words in the language ("An") or
    // numbers with a unit ("12 chunks", "Auto (8)"); those are not keys, and "FSR 3.1" is
    // a name.
    let missed: Vec<_> = missed
        .into_iter()
        .filter(|m| !m.starts_with(|c: char| c.is_ascii_digit()) && !m.starts_with("Auto ("))
        .filter(|m| !["An", "Aus", "FSR 3.1", "key.keyboard.unknown"].contains(&m.as_str()))
        .collect();
    assert_eq!(missed, Vec::<String>::new());
}
/// Horizon's captions join label and value with the language's `options.generic_value` and
/// `options.percent_value`, as vanilla's beside them on the same page do (#6072). The
/// templates are 26.3's.
#[test]
fn horizon_captions_use_the_languages_separator() {
    struct Vanilla;
    impl lang::ResourceSource for Vanilla {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            let (generic, percent) = match path {
                "assets/minecraft/lang/en_us.json" => ("%s: %s", "%s: %s%%"),
                "assets/minecraft/lang/fr_fr.json" => ("%s : %s", "%s : %s %%"),
                "assets/minecraft/lang/zh_cn.json" => ("%s：%s", "%s：%s%%"),
                "assets/minecraft/lang/en_ud.json" => ("%2$s :%1$s", "%s: %s%%"),
                _ => return None,
            };
            serde_json::to_vec(&serde_json::json!({
                "options.generic_value": generic,
                "options.percent_value": percent,
            }))
            .ok()
        }
    }
    let mut s = Settings::default();
    s.horizon.leaf_culling = LeafCullingMode::Hollow;
    s.horizon.resolution_scale = 75;
    for (code, leaf, scale) in [
        ("en_us", "Leaf Culling: Hollow", "Resolution Scale: 75%"),
        // Value first.
        ("en_ud", "Hollow :Leaf Culling", "Resolution Scale: 75%"),
    ]
    .map(|(code, leaf, scale)| (code, leaf.to_owned(), scale.to_owned()))
    .into_iter()
    .chain(
        [("fr_fr", " : ", " %"), ("zh_cn", "：", "%")].map(|(code, colon, percent)| {
            let text = |key| bundled(code, key);
            (
                code,
                format!("{}{colon}{}", text("Leaf Culling"), text("Hollow")),
                format!("{}{colon}75{percent}", text("Resolution Scale")),
            )
        }),
    ) {
        let (shown, _) = lang::scoped(lang::Language::load(&[&Vanilla], code), || {
            (
                Item::Horizon(H::LeafCulling).label(&s, &NONE).plain(),
                Item::Horizon(H::ResolutionScale).label(&s, &NONE).plain(),
            )
        });
        assert_eq!(shown, (leaf, scale), "{code}");
    }
}
/// Leaf Culling, Frame Generation and Shadow Cache came with English captions only (#1927).
#[test]
fn newer_graphics_settings_are_translated() {
    let mut s = Settings::default();
    s.horizon.leaf_culling = LeafCullingMode::Hollow;
    s.horizon.entity_culling = EntityCullingMode::Asynchronous;
    s.horizon.particle_culling = ParticleCullingMode::Asynchronous;
    for code in ["de_de", "pl_pl", "uk_ua", "zh_cn", "fr_fr"] {
        let (shown, _) = lang::scoped(lang::Language::load(&[], code), || {
            let item = |h| Item::Horizon(h);
            (
                item(H::LeafCulling).label(&s, &NONE).plain(),
                item(H::EntityCulling).label(&s, &NONE).plain(),
                lang::get(description(item(H::LeafCulling), &s, &NONE, "")),
                item(H::ParticleCulling).label(&s, &NONE).plain(),
                lang::get(description(item(H::ParticleCulling), &s, &NONE, "")),
            )
        });
        let text = |key| bundled(code, key);
        let label = |name, value| format!("{}: {}", text(name), text(value));
        assert_eq!(
            shown,
            (
                label("Leaf Culling", "Hollow"),
                label("Entity Culling", "Asynchronous"),
                text("Drops faces between leaves: faster, but gaps look through."),
                label("Particle Culling", "Asynchronous"),
                text(
                    "Skips offscreen, subpixel and terrain-hidden particles with less render-thread work."
                ),
            ),
            "{code}"
        );
    }
}

#[test]
fn terrain_pipeline_setting_reflects_offer_and_autotune_pick() {
    use crate::graphics::{
        MeshPipelineAutoPick, MeshPipelineOffer, offer_flat_pipeline, offer_mesh_pipeline,
        set_mesh_pipeline_auto_pick,
    };

    let mut s = Settings::default();
    s.horizon.preset = Preset::Balanced;
    let item = Item::Horizon(H::TerrainPipeline);

    // Even without mesh shaders, Auto/MDI/Flat remain available (Mesh falls back to MDI label).
    offer_mesh_pipeline(MeshPipelineOffer::Unsupported);
    offer_flat_pipeline(true);
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Unknown);
    assert!(item.blocked(&s, &NONE).is_none());
    s.horizon.terrain_pipeline = TerrainPipelineMode::Mesh;
    assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: MDI");
    // Cycling from an unavailable saved Mesh choice starts from the displayed MDI value.
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Flat);
    assert_eq!(s.horizon.preset, Preset::Balanced);
    s.horizon.terrain_pipeline = TerrainPipelineMode::Mesh;
    item.cycle(&mut s, true, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Auto);
    assert_eq!(s.horizon.preset, Preset::Balanced);
    // When Flat is also unavailable, saved Flat displays MDI and cycles only Auto <-> MDI.
    offer_flat_pipeline(false);
    s.horizon.terrain_pipeline = TerrainPipelineMode::Flat;
    assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: MDI");
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Auto);
    offer_flat_pipeline(true);

    s.horizon.terrain_pipeline = TerrainPipelineMode::Auto;
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Flat);
    assert_eq!(
        item.label(&s, &NONE).plain(),
        "Terrain Pipeline: Auto (Flat)"
    );
    // Cycling without mesh shaders visits Auto -> MDI -> Flat -> Auto.
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Mdi);
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Flat);
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Auto);

    // When mesh shaders are offered, Auto displays any measured pick and cycles all 4 modes.
    offer_mesh_pipeline(MeshPipelineOffer::Offered);
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Unknown);
    assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: Auto");
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Mdi);
    assert_eq!(
        item.label(&s, &NONE).plain(),
        "Terrain Pipeline: Auto (MDI)"
    );
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Mesh);
    assert_eq!(
        item.label(&s, &NONE).plain(),
        "Terrain Pipeline: Auto (Mesh)"
    );

    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Mdi);
    assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: MDI");

    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Flat);
    assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: Flat");

    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Mesh);
    assert_eq!(
        item.label(&s, &NONE).plain(),
        "Terrain Pipeline: Mesh Shaders"
    );

    // Restore clean global state.
    offer_mesh_pipeline(MeshPipelineOffer::Unsupported);
    offer_flat_pipeline(true);
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Unknown);
}

#[test]
fn set_key_runs_the_graphics_screen_side_effects() {
    let mut s = Settings::default();
    // Preset applies its table (vanilla and Horizon settings) just like cycling Preset.
    set_key(&mut s, "preset", "performance").unwrap();
    assert_eq!(s.horizon.preset, Preset::Performance);
    let mut expected = Settings::default();
    crate::graphics::apply_preset(Preset::Performance, &mut expected);
    assert_eq!(s.render_distance, expected.render_distance);
    assert_eq!(s.horizon.lod_distance, expected.horizon.lod_distance);

    // Changing a presetless setting keeps the preset; a preset-controlled one marks Custom.
    set_key(&mut s, "shadowCache", "false").unwrap();
    assert!(!s.horizon.shadow_cache);
    set_key(&mut s, "simpleDistantDecorations", "16").unwrap();
    assert_eq!(s.horizon.simple_distant_decorations, 16);
    assert_eq!(s.horizon.preset, Preset::Performance);
    set_key(&mut s, "fog", "false").unwrap();
    assert!(!s.horizon.fog);
    assert_eq!(s.horizon.preset, Preset::Custom);

    // Upscaling turns TAA on and clears FXAA/MSAA; turning TAA off resets upscaling.
    set_key(&mut s, "msaa4x", "true").unwrap();
    assert!(s.horizon.msaa4x && !s.horizon.fxaa && !s.horizon.taa);
    set_key(&mut s, "upscaling", "quality").unwrap();
    assert_eq!(s.horizon.upscaling, Upscaling::Quality);
    assert!(s.horizon.taa && !s.horizon.fxaa && !s.horizon.msaa4x);
    set_key(&mut s, "fxaa", "true").unwrap();
    assert!(s.horizon.fxaa && !s.horizon.taa && !s.horizon.msaa4x);
    assert_eq!(s.horizon.upscaling, Upscaling::Native);

    // HDR and GraphicsApi clear their startup/watchdog holds, and GraphicsApi syncs options.txt.
    s.horizon.hdr_failed_start = Some("driver".into());
    s.horizon.safe_start = Some("driver".into());
    set_key(&mut s, "hdr", "auto").unwrap();
    assert_eq!(s.horizon.hdr, HdrMode::Auto);
    assert!(s.horizon.hdr_failed_start.is_none());
    assert!(s.horizon.safe_start.is_none());

    s.horizon.lost_drivers.push("driver".into());
    s.horizon.watchdog_api = Some(GraphicsApi::OpenGl);
    s.horizon.watchdog_driver = Some("driver".into());
    set_key(&mut s, "graphicsApi", "vulkan").unwrap();
    assert_eq!(s.horizon.api, GraphicsApi::Vulkan);
    assert!(s.horizon.lost_drivers.is_empty());
    assert!(s.horizon.watchdog_api.is_none());
    assert!(s.horizon.watchdog_driver.is_none());
    assert_eq!(s.file.name("preferredGraphicsBackend"), "vulkan");

    // Unknown keys, invalid values, and internal hold keys are rejected.
    assert!(set_key(&mut s, "notAKey", "true").is_err());
    assert!(set_key(&mut s, "fog", "maybe").is_err());
    assert!(set_key(&mut s, "watchdogApi", "vulkan").is_err());
    assert!(set_key(&mut s, "pickedShaderPack", "pack.zip").is_err());
    // Nor through a `:` in the key, which would make the line another key's.
    assert!(set_key(&mut s, "safeStart:x", "y").is_err());
    assert!(set_key(&mut s, "pickedShaderPack:horizon", "x").is_err());
    assert!(s.horizon.safe_start.is_none());

    // One option set leaves the others as they are, a Workers value past the file's 64
    // (the screen's slider goes to the machine's threads) too.
    s.horizon.workers = 128;
    set_key(&mut s, "fog", "true").unwrap();
    assert!(s.horizon.fog);
    assert_eq!(s.horizon.workers, 128);
}

#[test]
fn render_distance_warns_about_mesh_memory_past_48_chunks() {
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        "/nonexistent".into(),
    ))
    .unwrap();
    let mut ui = ui();
    let mut s = Settings::default();
    let mut strip = |distance, lod| {
        s.render_distance = distance;
        s.horizon.lod_distance = lod;
        let mut batch = HudBatch::scratch([1708, 960]);
        let size = (batch.width, batch.height);
        let at = ui.point_at(&s, size, Item::Vanilla(Opt::RenderDistance));
        ui.draw_test_frame(&s, &mut batch, &atlas, at, false, None, &mut |_, _| {});
        crate::widgets::end_frame(crate::widgets::generation() + 1);
        let dock = Columns::of(size.0, size.1).dock;
        let note = crate::widgets::last_labelled()
            .into_iter()
            .find(|w| [w.x, w.y, w.w, w.h] == dock)
            .unwrap()
            .label;
        let lines = atlas.font.split(&Text::literal(&note), dock[2] - 24.0);
        assert!(lines.len() <= 2, "truncated description: {note}");
        note
    };
    lang::scoped(lang::Language::load(&[], "en_us"), || {
        let normal = strip(48, 0);
        assert!(normal.starts_with("Full-detail terrain range."));
        let warning = strip(49, 0);
        assert!(warning.contains("~2 GB"), "{warning}");
        assert!(warning.contains("LOD Distance"), "{warning}");
        let far = strip(128, 256);
        assert!(far.contains("~16 GB"), "{far}");
        assert_eq!(strip(32, 256), normal);
    });
    lang::scoped(lang::Language::load(&[], "de_de"), || {
        let warning = strip(64, 0);
        assert!(warning.contains("~4 GB"), "{warning}");
        assert!(warning.contains("LOD-Weite"), "{warning}");
    });
}

#[test]
fn lod_zoom_detail_is_in_distant_terrain_settings_not_extras_page() {
    let distant = rows()
        .into_iter()
        .find(|(page, _)| *page == Page::Performance)
        .and_then(|(_, groups)| {
            groups
                .into_iter()
                .find(|(name, _)| *name == "Distant terrain")
                .map(|(_, items)| items)
        })
        .expect("Distant terrain group on Performance page");
    assert!(
        distant
            .iter()
            .any(|s| s.item == Item::Extra(crate::extras::Item::LodZoomDetail))
    );
    assert!(
        !crate::extras::rows()
            .into_iter()
            .any(|r| r == Ok(crate::extras::Item::LodZoomDetail))
    );
}

#[test]
fn lod_disk_cache_is_in_advanced_chunk_loading() {
    let loading = rows()
        .into_iter()
        .find(|(page, _)| *page == Page::Advanced)
        .and_then(|(_, groups)| {
            groups
                .into_iter()
                .find(|(name, _)| *name == "Chunk loading")
                .map(|(_, items)| items)
        })
        .expect("Chunk loading group on Advanced page");
    assert!(
        loading
            .iter()
            .any(|s| s.item == Item::Horizon(H::LodDiskCache))
    );
    assert_eq!(graphics_key_item("lodDiskCacheMiB"), Some(H::LodDiskCache));
    let mut forced = Settings::default();
    set_key(&mut forced, "forceGpuCulling", "false").unwrap();
    set_key(&mut forced, "forceGpuCulling", "auto").unwrap();
    assert_eq!(
        forced.horizon.gpu_culling,
        Settings::default().horizon.gpu_culling
    );
    // `options-set` takes every choice, the default too.
    let mut s = Settings::default();
    for (value, mib) in [
        ("2048", 2048),
        ("512", 512),
        ("0", 0),
        ("unlimited", u32::MAX),
    ] {
        set_key(&mut s, "lodDiskCacheMiB", value).expect(value);
        assert_eq!(s.horizon.lod_disk_cache_mib, mib);
    }
}
