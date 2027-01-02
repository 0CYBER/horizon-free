use super::*;
use horizon_assets::resource_source::Resource;

#[test]
fn notes_after_a_sprites_metadata_keep_its_nine_slice() {
    // Gson stops reading after the first value, so vanilla keeps this nine slice
    // (CozyUI+'s highlighted button, #3046).
    let root = std::env::temp_dir().join(format!("horizon-ui-meta-{}", std::process::id()));
    let widget = root.join("assets/minecraft/textures/gui/sprites/widget");
    std::fs::create_dir_all(&widget).unwrap();
    std::fs::write(
        widget.join("button_highlighted.png.mcmeta"),
        "{\"gui\": {\"scaling\": {\"type\": \"nine_slice\", \"width\": 80, \"height\": 20,\n\
             \"border\": {\"left\": 34, \"top\": 8, \"right\": 34, \"bottom\": 8}}}}\n\n// 0  10\n// 1  8\n",
    )
    .unwrap();
    let metadata = read_metadata(&ResourceSource::directory(root.clone()));
    std::fs::remove_dir_all(&root).unwrap();
    let Some(Scaling::NineSlice(slice)) = metadata.0.get("gui/sprites/widget/button_highlighted")
    else {
        panic!("the button keeps its nine-slice metadata");
    };
    assert_eq!(
        (slice.width, slice.height, slice.border),
        (80, 20, [34, 8, 34, 8])
    );
}

/// The quads' destination rectangles and their UVs.
fn quads(batch: &HudBatch) -> Vec<([f32; 4], [f32; 4])> {
    batch
        .vertices
        .chunks(6)
        .map(|q| {
            let (a, c) = (q[0], q[2]);
            (
                [a.pos[0], a.pos[1], c.pos[0], c.pos[1]],
                [a.uv[0], a.uv[1], c.uv[0], c.uv[1]],
            )
        })
        .collect()
}
/// Destination and UV rectangles equal to within f32 rounding.
fn assert_quad(actual: ([f32; 4], [f32; 4]), expected: ([f32; 4], [f32; 4])) {
    let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
    assert!(
        close(actual.0, expected.0) && close(actual.1, expected.1),
        "{actual:?} != {expected:?}"
    );
}
/// A sprite filling the atlas, `w x h` texels as a 32x pack draws it.
fn sprite(w: u32, h: u32) -> Rect {
    Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        w,
        h,
    }
}
fn faithful(json: &str) -> NineSlice {
    parse_nine_slice(&serde_json::from_str(json).unwrap()).unwrap()
}
#[test]
fn centered_label_matches_vanilla_integer_center() {
    // Even box, odd text: (w - width) / 2 floors one pixel left of w/2 - width/2.
    assert_eq!(centered_left(0.0, 200.0, 9.0), 96.0);
    assert_eq!(centered_left(0.0, 200.0, 8.0), 96.0);
    assert_eq!(centered_left(10.0, 196.0, 9.0), 104.0);
    assert_eq!(centered_left(2.0, 196.0, 7.0), 97.0);
}
/// `defaultScrollingHelper`: one period every `max(overflow * 0.5, 3)`
/// seconds, a full sine: the label starts with its end showing, shows its
/// start half a period later, and never slides past either end.
#[test]
fn an_overflowing_label_slides_from_its_end_to_its_start_and_back() {
    let overflow = 40.0;
    // max(40 * 0.5, 3) = 20 s.
    assert!((scroll_offset(overflow, 0) - 40.0).abs() < 1.0e-9);
    assert!(scroll_offset(overflow, 10_000).abs() < 1.0e-9);
    assert!((scroll_offset(overflow, 20_000) - 40.0).abs() < 1.0e-9);
    // A label one pixel too wide waits the floor of three seconds.
    assert!(scroll_offset(1.0, 1_500).abs() < 1.0e-9);
    assert!((scroll_offset(1.0, 0) - 1.0).abs() < 1.0e-9);
    for ms in 0..40_000 {
        let offset = scroll_offset(overflow, ms);
        assert!((0.0..=40.0).contains(&offset), "{ms} ms: {offset}");
    }
}

use crate::hud::test_atlas as atlas;

/// `defaultScrollingHelper` draws an overflowing label from `left` less the
/// integer part of the slide, so it shows its end first and its start half
/// a period later, and it moves a whole pixel at a time.
#[test]
fn an_overflowing_label_is_drawn_left_less_the_integer_slide() {
    // max(40 * 0.5, 3) = 20 s: at 0 s the whole overflow is slid, at 10 s none.
    assert_eq!(scrolled_left(10.0, 40.0, 0), -30.0);
    assert_eq!(scrolled_left(10.0, 40.0, 10_000), 10.0);
    // A fractional slide is cut, not rounded.
    let offset = scroll_offset(40.0, 1_000) as i32 as f32;
    assert!(offset > 0.0);
    assert_eq!(scrolled_left(10.0, 40.0, 1_000), 10.0 - offset);
}

/// A controller reaches an icon button only through its target, and can't press a disabled one.
#[test]
fn an_active_icon_button_is_a_focus_target_and_a_disabled_one_is_not() {
    let atlas = atlas();
    let mut batch = HudBatch::scratch([640, 480]);
    // Whatever this thread drew before is the last frame's, then gone.
    crate::widgets::end_frame(u64::MAX - 1);
    button(
        &mut batch,
        &atlas,
        10.0,
        20.0,
        20.0,
        20.0,
        &Text::empty(),
        true,
        false,
    );
    button(
        &mut batch,
        &atlas,
        40.0,
        20.0,
        20.0,
        20.0,
        &Text::empty(),
        false,
        false,
    );
    crate::widgets::end_frame(u64::MAX);
    let targets: Vec<[f32; 4]> = crate::widgets::last_targets()
        .iter()
        .map(|t| t.rect)
        .collect();
    assert_eq!(targets, [[10.0, 20.0, 20.0, 20.0]]);
}

#[test]
fn a_glyph_leaves_a_label_that_fits_centred() {
    let atlas = atlas();
    crate::widgets::set_action_glyphs(true);
    let label = Text::literal("Done");
    let mut plain = HudBatch::scratch([640, 480]);
    button(
        &mut plain, &atlas, 10.0, 20.0, 150.0, 20.0, &label, true, false,
    );
    let mut declared = HudBatch::scratch([640, 480]);
    action_button(
        &mut declared,
        &atlas,
        crate::widgets::Action::Done,
        10.0,
        20.0,
        150.0,
        20.0,
        &label,
        true,
        false,
    );
    assert_eq!(quads(&plain), quads(&declared));
}

#[test]
fn a_label_wider_than_its_widget_stays_inside_it() {
    let atlas = atlas();
    let label = Text::literal("Graphics API: Prefer Vulkan (Experimental)");
    assert!(atlas.font.width_text(&label.resolved()) > 96.0);
    let mut batch = HudBatch::scratch([640, 480]);
    scrolling_text_at(
        &mut batch,
        &atlas,
        &label,
        10.0,
        106.0,
        20.0,
        40.0,
        26.0,
        0,
        u32::MAX,
    );
    assert!(!batch.vertices.is_empty());
    for v in &batch.vertices {
        assert!(
            (10.0..=106.0).contains(&v.pos[0]) && (20.0..=40.0).contains(&v.pos[1]),
            "{:?} outside the widget",
            v.pos
        );
    }
    // A label that fits is centred and not cut: every glyph is drawn.
    let mut batch = HudBatch::scratch([640, 480]);
    let short = Text::literal("Done");
    scrolling_text_at(
        &mut batch,
        &atlas,
        &short,
        10.0,
        106.0,
        20.0,
        40.0,
        26.0,
        0,
        u32::MAX,
    );
    let width = atlas.font.width_text(&short.resolved());
    let left = centered_left(10.0, 96.0, width);
    let lo = batch
        .vertices
        .iter()
        .map(|v| v.pos[0])
        .fold(f32::INFINITY, f32::min);
    let hi = batch
        .vertices
        .iter()
        .map(|v| v.pos[0])
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        (lo - left).abs() < 0.001,
        "centred at {left}, drawn from {lo}"
    );
    assert!(
        hi - lo >= width - 0.001,
        "the whole label is drawn: {lo}..{hi}, {width} wide"
    );
}

/// `MenuTabButton.renderLabel` on a 24 px tab: centred on the tab, its
/// text top at `(0 + 24 - 9) / 2 + 1 = 8` when selected and at
/// `(3 + 24 - 9) / 2 + 1 = 10` when not; white on an active tab, selected
/// or not, `0xA0A0A0` on an inactive one (`WithInactiveMessage`). The
/// Statistics tabs drew every label at 8 and an active unselected one gray.
#[test]
fn a_tab_label_sits_lower_on_an_unselected_tab_and_is_gray_only_when_inactive() {
    let atlas = atlas();
    let label = Text::literal("Items");
    let half = (atlas.font.width_text(&label.resolved()) / 2.0).floor();
    // A 124 px tab at x = 100: `(left + right) / 2 = (101 + 223) / 2 = 162`.
    let left = 162.0 - half;
    for (selected, active, y, color) in [
        (true, true, 8.0, u32::MAX),
        (false, true, 10.0, u32::MAX),
        (false, false, 10.0, 0xFFA0_A0A0),
    ] {
        let mut tab = HudBatch::scratch([640, 480]);
        menu_tab_label(
            &mut tab,
            &atlas,
            &label,
            (100.0, 0.0, 124.0, 24.0),
            selected,
            active,
            0,
        );
        let mut want = HudBatch::scratch([640, 480]);
        want.text_styled(&atlas, &label.resolved(), left, y, color, true);
        let glyphs = |b: &HudBatch| -> Vec<([u32; 2], u32)> {
            b.vertices
                .iter()
                .filter(|v| v.text == 1)
                .map(|v| ([v.pos[0].to_bits(), v.pos[1].to_bits()], v.color))
                .collect()
        };
        assert!(!glyphs(&want).is_empty());
        assert_eq!(
            glyphs(&tab),
            glyphs(&want),
            "selected {selected}, active {active}"
        );
    }
}

/// `AbstractSliderButton.getSprite`/`getHandleSprite`: a focused slider
/// whose value can't change lights its track, a hovered one or one whose
/// value can change (Tab or Enter, or the mouse's drag) lights its handle.
#[test]
fn slider_sprites_follow_focus_and_the_drag() {
    // Hovered, at rest: plain track, lit handle.
    let (track, handle) = slider_sprites(true, true, false);
    assert_eq!(track, "gui/sprites/widget/slider");
    assert_eq!(handle, "gui/sprites/widget/slider_handle_highlighted");
    // Dragged: still a plain track, lit handle.
    let (track, handle) = slider_sprites(true, true, true);
    assert_eq!(track, "gui/sprites/widget/slider");
    assert_eq!(handle, "gui/sprites/widget/slider_handle_highlighted");
    // Focused with the arrow keys: the value can't change, the track lights.
    let (track, handle) = slider_sprites_ext(false, true, true, false, false);
    assert_eq!(track, "gui/sprites/widget/slider_highlighted");
    assert_eq!(handle, "gui/sprites/widget/slider_handle");
    // Focused with Tab, or Enter pressed on it: the value can change, the handle lights.
    let (track, handle) = slider_sprites_ext(false, true, true, true, false);
    assert_eq!(track, "gui/sprites/widget/slider");
    assert_eq!(handle, "gui/sprites/widget/slider_handle_highlighted");
    // Focused while the mouse drags: the track stays plain.
    let (track, _) = slider_sprites_ext(true, true, true, false, true);
    assert_eq!(track, "gui/sprites/widget/slider");
    // Not hovered, not dragged: nothing is lit.
    let (track, handle) = slider_sprites(false, true, false);
    assert_eq!(track, "gui/sprites/widget/slider");
    assert_eq!(handle, "gui/sprites/widget/slider_handle");
    // An inactive slider highlights neither, even when focused.
    let (track, handle) = slider_sprites_ext(true, false, true, true, true);
    assert_eq!(track, "gui/sprites/widget/slider");
    assert_eq!(handle, "gui/sprites/widget/slider_handle");
}
#[test]
fn separator_tiles_sample_both_rows_and_clip_the_last_column() {
    let mut batch = HudBatch::scratch([640, 480]);
    tile(
        &mut batch,
        GuiQuad::native(sprite(32, 2)),
        [32.0, 2.0],
        [0.0, 0.0, 32.0, 2.0],
        [0.0, 5.0, 40.0, 2.0],
        u32::MAX,
    );
    let q = quads(&batch);
    assert_eq!(q.len(), 2);
    assert_quad(q[0], ([0.0, 5.0, 32.0, 7.0], [0.0, 0.0, 1.0, 1.0]));
    assert_quad(q[1], ([32.0, 5.0, 40.0, 7.0], [0.0, 0.0, 0.25, 1.0]));
}
#[test]
fn a_border_that_leaves_no_centre_slice_is_no_metadata() {
    // NineSlice.validate rejects 12 + 12 >= 20, so the sprite has none.
    let json = serde_json::json!({"gui": {"scaling": {
        "type": "nine_slice", "width": 20, "height": 20, "border": 12}}});
    assert!(parse_nine_slice(&json).is_none());
    // 9 + 9 < 20 still leaves a centre slice.
    let json = serde_json::json!({"gui": {"scaling": {
        "type": "nine_slice", "width": 20, "height": 20, "border": 9}}});
    assert_eq!(parse_nine_slice(&json).unwrap().border, [9; 4]);
}
#[test]
fn a_high_resolution_button_slices_in_its_gui_units() {
    // Faithful 32x's widget/button: 400x40 texels, gui.scaling 200x20.
    let n = faithful(
        r#"{"gui":{"scaling":{"type":"nine_slice","width":200,"height":20,
                "border":{"left":20,"top":4,"right":20,"bottom":4}}}}"#,
    );
    let mut batch = HudBatch::scratch([640, 480]);
    draw_nine_slice(
        &mut batch,
        GuiQuad::native(sprite(400, 40)),
        n,
        [10.0, 5.0, 150.0, 20.0],
        u32::MAX,
    );
    let q = quads(&batch);
    // Full height: left border, the centre tiled, right border
    // (blitNineSlicedSprite's height == nineSlice.height case).
    assert_quad(q[0], ([10.0, 5.0, 30.0, 25.0], [0.0, 0.0, 0.1, 1.0]));
    assert_quad(q[1], ([30.0, 5.0, 140.0, 25.0], [0.1, 0.0, 0.65, 1.0]));
    assert_quad(q[2], ([140.0, 5.0, 160.0, 25.0], [0.9, 0.0, 1.0, 1.0]));
    assert_eq!(q.len(), 3);
}
#[test]
fn nine_slice_corners_and_a_stretched_centre() {
    // Faithful 32x's tooltip/frame: 200x200 texels, 100x100, border 12, stretched.
    let n = faithful(
        r#"{"gui":{"scaling":{"type":"nine_slice","width":100,"height":100,"border":12,"stretch_inner":true}}}"#,
    );
    let mut batch = HudBatch::scratch([640, 480]);
    draw_nine_slice(
        &mut batch,
        GuiQuad::native(sprite(200, 200)),
        n,
        [0.0, 0.0, 300.0, 40.0],
        u32::MAX,
    );
    let q = quads(&batch);
    assert_eq!(q.len(), 9);
    // Top left corner: 12 GUI pixels, 12/100 of the sprite.
    assert_quad(q[0], ([0.0, 0.0, 12.0, 12.0], [0.0, 0.0, 0.12, 0.12]));
    // The centre is one stretched quad (blitNineSliceInnerSegment, stretch_inner).
    assert_quad(q[7], ([12.0, 12.0, 288.0, 28.0], [0.12, 0.12, 0.88, 0.88]));
    // Bottom right corner.
    assert_quad(q[5], ([288.0, 28.0, 300.0, 40.0], [0.88, 0.88, 1.0, 1.0]));
}
#[test]
fn a_sprite_drawn_at_its_own_size_is_one_quad() {
    let n = NineSlice {
        width: 50,
        height: 50,
        border: [10; 4],
        stretch_inner: false,
    };
    let mut batch = HudBatch::scratch([640, 480]);
    draw_nine_slice(
        &mut batch,
        GuiQuad::native(sprite(100, 100)),
        n,
        [4.0, 4.0, 50.0, 50.0],
        u32::MAX,
    );
    let q = quads(&batch);
    assert_eq!(q.len(), 1);
    assert_quad(q[0], ([4.0, 4.0, 54.0, 54.0], [0.0, 0.0, 1.0, 1.0]));
}
#[test]
fn blit_sprite_nine_slices_a_sprite_whose_metadata_says_so() {
    // Vanilla's tooltip/frame: 100x100, border 10, stretched centre.
    let n = faithful(
        r#"{"gui":{"scaling":{"type":"nine_slice","width":100,"height":100,"border":10,"stretch_inner":true}}}"#,
    );
    let mut batch = HudBatch::scratch([640, 480]);
    draw_scaling(
        &mut batch,
        GuiQuad::native(sprite(100, 100)),
        Scaling::NineSlice(n),
        [10.0, 10.0, 160.0, 26.0],
        u32::MAX,
    );
    let q = quads(&batch);
    assert_eq!(q.len(), 9);
    // The corners keep their 10 pixels instead of stretching with the box.
    assert_quad(q[0], ([10.0, 10.0, 20.0, 20.0], [0.0, 0.0, 0.1, 0.1]));
    assert_quad(q[5], ([160.0, 26.0, 170.0, 36.0], [0.9, 0.9, 1.0, 1.0]));
}
#[test]
fn blit_sprite_stretches_a_sprite_without_metadata() {
    let mut batch = HudBatch::scratch([640, 480]);
    draw_scaling(
        &mut batch,
        GuiQuad::native(sprite(9, 9)),
        Scaling::Stretch,
        [0.0, 0.0, 27.0, 18.0],
        u32::MAX,
    );
    let q = quads(&batch);
    assert_eq!(q.len(), 1);
    assert_quad(q[0], ([0.0, 0.0, 27.0, 18.0], [0.0, 0.0, 1.0, 1.0]));
}
#[test]
fn tile_scaling_reads_its_gui_size() {
    let json = serde_json::json!({"gui": {"scaling": {
        "type": "tile", "width": 16, "height": 8}}});
    assert_eq!(
        parse_tile(&json),
        Some(Scaling::Tile {
            width: 16,
            height: 8
        })
    );
    assert_eq!(parse_scaling(&json), parse_tile(&json));
    // `GuiSpriteScaling.Tile` uses `ExtraCodecs.POSITIVE_INT` for both
    // sides, so zero and out-of-range sizes are invalid metadata.
    for (width, height) in [(0, 8), (16, 0), (i32::MAX as u64 + 1, 8)] {
        let json = serde_json::json!({"gui": {"scaling": {
            "type": "tile", "width": width, "height": height}}});
        assert!(parse_tile(&json).is_none(), "{width} x {height}");
    }
    // A nine-slice is not a tile.
    let json = serde_json::json!({"gui": {"scaling": {
        "type": "nine_slice", "width": 16, "height": 16, "border": 2}}});
    assert!(parse_tile(&json).is_none());
}
#[test]
fn scaling_dispatch_tiles_the_whole_sprite() {
    let mut batch = HudBatch::scratch([640, 480]);
    draw_scaling(
        &mut batch,
        GuiQuad::native(sprite(16, 16)),
        Scaling::Tile {
            width: 16,
            height: 16,
        },
        [0.0, 0.0, 34.0, 18.0],
        u32::MAX,
    );
    let q = quads(&batch);
    assert_eq!(q.len(), 6);
    assert_quad(q[0], ([0.0, 0.0, 16.0, 16.0], [0.0, 0.0, 1.0, 1.0]));
    assert_quad(q[1], ([16.0, 0.0, 32.0, 16.0], [0.0, 0.0, 1.0, 1.0]));
    assert_quad(q[2], ([32.0, 0.0, 34.0, 16.0], [0.0, 0.0, 0.125, 1.0]));
    assert_quad(q[5], ([32.0, 16.0, 34.0, 18.0], [0.0, 0.0, 0.125, 0.125]));
}
#[test]
fn scaling_dispatch_keeps_widget_fallback_borders() {
    let rect = sprite(20, 20);
    assert_eq!(
        scaling("gui/sprites/widget/button", &rect, true),
        Scaling::NineSlice(NineSlice {
            width: 20,
            height: 20,
            border: [3; 4],
            stretch_inner: false,
        })
    );
    assert_eq!(
        scaling("gui/sprites/widget/button", &rect, false),
        Scaling::Stretch
    );
    assert_eq!(
        scaling("custom/sprite", &rect, true),
        Scaling::NineSlice(NineSlice {
            width: 20,
            height: 20,
            border: [1; 4],
            stretch_inner: false,
        })
    );
    assert_eq!(scaling("custom/sprite", &rect, false), Scaling::Stretch);
}
fn metadata_entry(path: &str, data: &[u8]) -> (String, Resource) {
    (path.to_owned(), Resource::bytes(data.to_vec()))
}

#[test]
fn gui_scaling_metadata_reads_each_namespace_with_atlas_keys() {
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([
        metadata_entry(
            "assets/minecraft/textures/gui/sprites/widget/tile.png.mcmeta",
            br#"{"gui":{"scaling":{"type":"tile","width":16,"height":8}}}"#,
        ),
        metadata_entry(
            "assets/sunfall/textures/gui/sprites/panel/nine.png.mcmeta",
            br#"{"gui":{"scaling":{"type":"nine_slice","width":20,"height":20,"border":2}}}"#,
        ),
        // A sprite whose own path starts with `gui/sprites/` keeps its own
        // atlas key: it must not overwrite the first sprite's metadata.
        metadata_entry(
            "assets/minecraft/textures/gui/sprites/gui/sprites/widget/tile.png.mcmeta",
            br#"{"gui":{"scaling":{"type":"nine_slice","width":20,"height":20,"border":2}}}"#,
        ),
    ]));
    let metadata = read_metadata(&source);
    let tile = Scaling::Tile {
        width: 16,
        height: 8,
    };
    let nine = Scaling::NineSlice(NineSlice {
        width: 20,
        height: 20,
        border: [2; 4],
        stretch_inner: false,
    });
    assert_eq!(metadata.0.get("gui/sprites/widget/tile"), Some(&tile));
    assert_eq!(
        metadata.0.get("sunfall:gui/sprites/panel/nine"),
        Some(&nine)
    );
    assert_eq!(
        metadata.0.get("gui/sprites/gui/sprites/widget/tile"),
        Some(&nine)
    );
}
#[test]
fn borders_shrink_to_half_the_drawn_size() {
    let n = NineSlice {
        width: 20,
        height: 20,
        border: [8; 4],
        stretch_inner: true,
    };
    let mut batch = HudBatch::scratch([640, 480]);
    // 9 wide: borders of floor(9 / 2) = 4, as vanilla's integer division.
    draw_nine_slice(
        &mut batch,
        GuiQuad::native(sprite(20, 20)),
        n,
        [0.0, 0.0, 9.0, 30.0],
        u32::MAX,
    );
    let q = quads(&batch);
    assert_quad(q[0], ([0.0, 0.0, 4.0, 8.0], [0.0, 0.0, 0.2, 0.4]));
    assert_quad(q[2], ([5.0, 0.0, 9.0, 8.0], [0.8, 0.0, 1.0, 0.4]));
}
#[test]
fn append_fields_highlight_the_whole_value_and_blink_their_cursor() {
    use crate::hud::Blend;
    let atlas = crate::hud::test_atlas();
    let end = 10.0 + HudBatch::text_width(&atlas, "abc") + 1.0;
    let span = |b: &HudBatch, r: &std::ops::Range<u32>| {
        let v = &b.vertices[r.start as usize..r.end as usize];
        let xs = v.iter().map(|v| v.pos[0]);
        let ys = v.iter().map(|v| v.pos[1]);
        (
            xs.clone().fold(f32::MAX, f32::min),
            xs.fold(f32::MIN, f32::max),
            ys.clone().fold(f32::MAX, f32::min),
            ys.fold(f32::MIN, f32::max),
        )
    };
    // Select All in the creative search: inverted white, then blue added,
    // from one pixel before the text to the cursor, 11 high.
    let mut b = HudBatch::scratch([854, 480]);
    append_field(
        &mut b,
        &atlas,
        "abc",
        (10.0, 20.0, 80.0),
        (u32::MAX, true),
        50,
        true,
        true,
        0,
    );
    let blends: Vec<_> = b.blends.iter().map(|(_, blend)| *blend).collect();
    assert_eq!(blends, vec![Blend::Invert, Blend::Additive]);
    for (r, _) in &b.blends {
        assert_eq!(span(&b, r), (9.0, end, 19.0, 30.0));
    }
    // The anvil keeps its text colour; 300 ms later the cursor is hidden.
    let mut b = HudBatch::scratch([854, 480]);
    append_field(
        &mut b,
        &atlas,
        "abc",
        (10.0, 20.0, 103.0),
        (u32::MAX, true),
        50,
        true,
        false,
        300,
    );
    let blends: Vec<_> = b.blends.iter().map(|(_, blend)| *blend).collect();
    assert_eq!(blends, vec![Blend::Additive]);
    let quads = |ms| {
        let mut b = HudBatch::scratch([854, 480]);
        append_field(
            &mut b,
            &atlas,
            "abc",
            (10.0, 20.0, 103.0),
            (0, true),
            50,
            false,
            false,
            ms,
        );
        b.vertices.len()
    };
    assert!(quads(300) < quads(600));
    // A full field shows a bar on its last pixel instead of an underscore.
    let mut b = HudBatch::scratch([854, 480]);
    append_field(
        &mut b,
        &atlas,
        "abc",
        (10.0, 20.0, 80.0),
        (u32::MAX, true),
        3,
        false,
        true,
        0,
    );
    let bar = b.vertices.len() as u32 - 6..b.vertices.len() as u32;
    assert_eq!(span(&b, &bar), (end - 1.0, end, 19.0, 30.0));
}
#[test]
fn a_hovered_field_requests_its_cursor_and_an_unhovered_one_none() {
    use crate::widgets::{Cursor, take_cursor};
    let atlas = crate::hud::test_atlas();
    let mut edit = EditBox::new(10.0, 10.0, 100.0, 20.0);
    edit.set_value("abc");
    // Hover is the bounds, or the frame where the box is drawn in one.
    assert!(edit.hovered_at((15.0, 15.0)));
    assert!(!edit.hovered_at((5.0, 15.0)));
    edit.frame = Some([0.0, 0.0, 50.0, 10.0]);
    assert!(edit.hovered_at((40.0, 5.0)));
    assert!(!edit.hovered_at((60.0, 15.0)));
    edit.frame = None;
    let draw = |edit: &mut EditBox, hovered: bool| {
        let _ = take_cursor();
        edit.draw_hovered(&mut HudBatch::scratch([640, 480]), &atlas, None, hovered);
        take_cursor()
    };
    assert_eq!(draw(&mut edit, true), Cursor::Ibeam);
    assert_eq!(draw(&mut edit, false), Cursor::Arrow);
    // A read-only box asks for the forbidden sign instead.
    edit.editable = false;
    assert_eq!(draw(&mut edit, true), Cursor::NotAllowed);
    // The plain draw asks for nothing, hovered or not.
    let _ = take_cursor();
    edit.draw(&mut HudBatch::scratch([640, 480]), &atlas, None);
    assert_eq!(take_cursor(), Cursor::Arrow);
    // A field held by `Caret` (a screen keeping its value as a `String`)
    // asks through its hovered draw the same way.
    fn draw_caret(caret: &mut Caret, value: &str, atlas: &HudAtlas, hovered: bool) -> Cursor {
        let _ = take_cursor();
        caret.draw_hovered(
            &mut HudBatch::scratch([640, 480]),
            atlas,
            (("caret-test", 0), value, 50),
            [10.0, 10.0, 100.0, 20.0],
            true,
            Instant::now(),
            hovered,
        );
        take_cursor()
    }
    let mut caret = Caret::default();
    let mut value = "abc".to_owned();
    assert_eq!(draw_caret(&mut caret, &value, &atlas, true), Cursor::Ibeam);
    assert_eq!(draw_caret(&mut caret, &value, &atlas, false), Cursor::Arrow);
    caret.edit(("caret-test", 0), &mut value, 50, |e| e.editable = false);
    assert_eq!(
        draw_caret(&mut caret, &value, &atlas, true),
        Cursor::NotAllowed
    );
}
#[test]
fn formatted_edit_box_narrates_formatted_value() {
    let atlas = crate::hud::test_atlas();
    let mut edit = EditBox::new(10.0, 10.0, 100.0, 20.0);
    edit.message = "Password".into();
    edit.focused = true;
    edit.set_value("secret");
    let masked = Text::literal("******");

    crate::widgets::set_narrating(true);
    crate::widgets::begin_screen(|| crate::widgets::ScreenInfo::new("login", "Login"));
    edit.draw_hovered(
        &mut HudBatch::scratch([640, 480]),
        &atlas,
        Some(&masked),
        false,
    );
    crate::widgets::end_frame(1);
    let narration = crate::widgets::take_last_narration();
    crate::widgets::set_narrating(false);

    assert_eq!(narration.items.len(), 1);
    assert!(matches!(
        &narration.items[0].what,
        crate::widgets::What::EditBox { message, value, .. }
            if message == "Password" && value == "******"
    ));
}
#[test]
fn held_scrollbars_follow_the_pointer_and_stop_at_the_ends() {
    // A 100-pixel list holding 400: the thumb is 25 -> 32 high, so a
    // pixel of drag scrolls 300 / 68 pixels (AbstractScrollArea.mouseDragged).
    let (top, bottom, content) = (0.0, 100.0, 400.0);
    let mut s = Scroll::default();
    assert!(!s.press((50.0, 10.0), 100.0, top, bottom, content));
    assert!(s.press((103.0, 10.0), 100.0, top, bottom, content));
    s.drag(20.0, top, bottom, content);
    assert!((s.amount - 10.0 * 300.0 / 68.0).abs() < 1e-3);
    s.drag(150.0, top, bottom, content);
    assert_eq!(s.amount, 300.0);
    s.drag(-5.0, top, bottom, content);
    assert_eq!(s.amount, 0.0);
    s.release();
    s.drag(50.0, top, bottom, content);
    assert_eq!(s.amount, 0.0);
    // Nothing to scroll: the column doesn't take the press.
    assert!(!s.press((103.0, 10.0), 100.0, top, bottom, 90.0));
    s.wheel(-2.0, 18.0, top, bottom, content);
    assert_eq!(s.amount, 36.0);
}
#[test]
fn edit_box_clicks_place_the_cursor_and_select() {
    let atlas = crate::hud::test_atlas();
    let mut e = EditBox::new(10.0, 0.0, 200.0, 20.0);
    e.set_value("hello world");
    let at = |e: &EditBox, s: &str| e.text_x() + atlas.font.width(s);
    // findClickedPositionInText: the characters left of the pointer.
    e.click(&atlas, at(&e, "hello "), false, false);
    assert_eq!((e.cursor, e.highlight), (6, 6));
    // Shift extends the selection from the anchor.
    e.click(&atlas, at(&e, "hello wor"), true, false);
    assert_eq!(e.selected_text(), "wor");
    // selectWord: the word and the spaces after it.
    e.click(&atlas, at(&e, "he"), false, true);
    assert_eq!(e.selected_text(), "hello ");
    // onDrag from a click: left of the text is its start.
    e.click(&atlas, at(&e, "hello "), false, false);
    e.drag_to(&atlas, e.text_x() - 5.0);
    assert_eq!((e.cursor, e.highlight), (0, 6));
}
/// `EditBox.scrollTo`: a cursor on the first shown character steps back a field's width,
/// so replacing all of a scrolled text shows the new text, and walking left past the
/// shown start pages back.
#[test]
fn edit_box_steps_back_when_the_cursor_reaches_the_first_shown_character() {
    let atlas = crate::hud::test_atlas();
    let mut e = EditBox::new(0.0, 0.0, 60.0, 20.0);
    e.set_value("the quick brown fox jumps over");
    e.layout(&atlas);
    let scrolled = e.display;
    assert!(scrolled > 0);
    e.shortcut(
        crate::clipboard::EditShortcut::SelectAll,
        &mut crate::clipboard::MemoryClipboard::default(),
    );
    e.insert_text("a");
    e.layout(&atlas);
    assert_eq!((e.value.as_str(), e.cursor, e.display), ("a", 1, 0));
    e.set_value("the quick brown fox jumps over");
    e.layout(&atlas);
    e.set_cursor(scrolled, false);
    e.layout(&atlas);
    assert!(e.display < scrolled);
    assert!(e.cursor > e.display);
}
/// `InputWithModifiers.isSelectAll` goes by the layout's letter. Ctrl+Q on French AZERTY is
/// the key in the US place of A, and leaves the text alone.
#[test]
fn a_physical_a_is_no_select_all_in_an_edit_box() {
    let mut e = EditBox::new(0.0, 0.0, 100.0, 20.0);
    e.set_value("diamond");
    assert!(!e.key(winit::keyboard::KeyCode::KeyA, true, false));
    assert_eq!((e.selected_text().as_str(), e.cursor), ("", 7));
    e.insert_text("s");
    assert_eq!(e.value, "diamonds");
}
#[test]
fn edit_box_editing() {
    let mut e = EditBox::new(0.0, 0.0, 100.0, 20.0);
    e.max_length = 10;
    e.insert_text("hello world");
    assert_eq!(e.value, "hello worl");
    e.set_cursor(5, false);
    assert_eq!(e.word_position(-1), 0);
    assert_eq!(e.word_position(1), 6);
    e.delete_chars(-2);
    assert_eq!(e.value, "hel worl");
    e.set_cursor(0, false);
    e.set_cursor(3, true);
    assert_eq!(e.selected_text(), "hel");
    e.insert_text("é§x");
    assert_eq!(e.value, "éx worl");
    assert_eq!(e.cursor, 2);
}
#[test]
fn word_position_steps_over_a_word_and_its_spaces() {
    assert_eq!(word_position("hello world", -1, 11), 6);
    assert_eq!(word_position("hello world", -1, 6), 0);
    assert_eq!(word_position("hello   world", -1, 13), 8);
    assert_eq!(word_position("hello   world", 1, 5), 8);
    // From inside a word: back to its start, forward past it and its spaces.
    assert_eq!(word_position("hello world", -1, 8), 6);
    assert_eq!(word_position("hello world", 1, 2), 6);
    // The ends, and a position past the end.
    assert_eq!(word_position("hello", -1, 0), 0);
    assert_eq!(word_position("hello", 1, 5), 5);
    assert_eq!(word_position("hi", -1, 99), 0);
    assert_eq!(word_position("hi", 1, 99), 2);
}
#[test]
fn multiline_words_split_at_any_whitespace() {
    // Ctrl+Backspace at the end of `one\ntwo` deletes `two` only.
    assert_eq!(multiline_word_position("one\ntwo", -1, 7), 4);
    // From the end the search starts at the last character, as vanilla's does.
    assert_eq!(multiline_word_position("one\n", -1, 4), 0);
    assert_eq!(multiline_word_position("a b", -1, 3), 0);
    assert_eq!(multiline_word_position("one\n\ntwo", 1, 0), 5);
    assert_eq!(multiline_word_position("one\u{a0}two", 1, 0), 7);
    assert_eq!(multiline_word_position("", -1, 0), 0);
}
#[test]
fn delete_words_removes_the_word_before_the_end() {
    let mut v = "stone bricks".to_string();
    assert!(delete_words(&mut v, -1));
    assert_eq!(v, "stone ");
    assert!(delete_words(&mut v, -1));
    assert_eq!(v, "");
    assert!(!delete_words(&mut v, -1));
    // Characters, not bytes.
    let mut v = "a é§x".to_string();
    assert!(delete_words(&mut v, -1));
    assert_eq!(v, "a ");
    // Nothing after the end to delete.
    let mut v = "stone".to_string();
    assert!(!delete_words(&mut v, 1));
    assert_eq!(v, "stone");
}
/// `GuiGraphicsExtractor.tooltip` with `linesBeforeExtraSpace` 0: 10 from each line to the next,
/// and a height of 28 for three, which the bottom of the screen shows (240 - 28 - 3).
#[test]
fn a_widgets_tooltip_spaces_its_lines_evenly() {
    let atlas = crate::hud::test_atlas();
    let lines = vec![Text::literal("line"); 3];
    let line_tops = |cursor| {
        let mut batch = HudBatch::scratch([320, 240]);
        tooltip(&mut batch, &atlas, &lines, cursor);
        let a_line = batch.vertices.len() / 3;
        assert!(a_line > 0);
        [0, 1, 2].map(|i| batch.vertices[i * a_line].pos[1])
    };
    let [first, second, third] = line_tops((10.0, 100.0));
    assert_eq!([second - first, third - second], [10.0, 10.0]);
    let [lowest, ..] = line_tops((10.0, 239.0));
    assert_eq!(lowest - first, 209.0 - 88.0);
}

#[test]
fn a_keyboard_focused_tooltip_uses_vanillas_widget_edges() {
    let screen = (320, 240);
    assert_eq!(
        focused_tooltip_position(screen, [7, 160, 98, 20], (170, 40)),
        (10, 184)
    );
    // Exact fit below; one pixel taller goes above.
    assert_eq!(
        focused_tooltip_position(screen, [7, 160, 98, 20], (170, 53)),
        (10, 184)
    );
    assert_eq!(
        focused_tooltip_position(screen, [7, 160, 98, 20], (170, 54)),
        (10, 102)
    );
    // Right overflow aligns against the widget's right edge, not the screen's.
    assert_eq!(
        focused_tooltip_position(screen, [250, 100, 60, 20], (170, 40)),
        (137, 124)
    );
    assert_eq!(
        focused_tooltip_position((120, 240), [7, 160, 98, 20], (170, 40)),
        (4, 184)
    );
}

#[test]
fn a_pad_focused_tooltip_hangs_from_its_widgets_bottom_left() {
    let screen = (427.0, 240.0);
    let widget = [100.0, 100.0, 150.0, 20.0];
    // Frame at 100, 121: lines 4 further in.
    assert_eq!(
        tooltip_under_position(screen, widget, (80.0, 10.0)),
        (104.0, 125.0)
    );
    // The screen's right edge moves it left, its bottom puts it over the widget.
    assert_eq!(
        tooltip_under_position(screen, [400.0, 100.0, 20.0, 20.0], (80.0, 10.0)),
        (343.0, 125.0)
    );
    assert_eq!(
        tooltip_under_position(screen, [100.0, 215.0, 150.0, 20.0], (80.0, 10.0)),
        (104.0, 200.0)
    );
}
/// `MenuTooltipPositioner.positionTooltip`: the pointer's 12 px offset,
/// the 5 px screen margin, and the 3 to 5 px the tooltip keeps from the
/// widget's top or bottom edge.
#[test]
fn a_menu_tooltip_stays_by_its_widget() {
    let screen = (427, 240);
    let widget = [100, 100, 150, 20];
    let size = (80, 10);
    // Pointer at the widget's top edge: the tooltip drops 3 px to 103,
    // then `getOffset` adds round(lerp(3 / 20, 17, 5)) = round(15.2) = 15.
    assert_eq!(
        menu_tooltip_position(screen, (100, 100), widget, size),
        (112, 118)
    );
    // Near the right edge its left side mirrors to the pointer's left.
    assert_eq!(
        menu_tooltip_position(screen, (400, 100), widget, size),
        (308, 118)
    );
    // Halfway down the offset follows the pointer: 113 + round(9.2).
    assert_eq!(
        menu_tooltip_position(screen, (100, 110), widget, size),
        (112, 122)
    );
    // A whole widget height from the edge, the offset is 5.
    assert_eq!(
        menu_tooltip_position(screen, (100, 117), widget, size),
        (112, 125)
    );
    // A widget too close to the bottom: the tooltip goes above it,
    // 203 - (10 + 6) - round(lerp(17 / 20, 17, 5)) = 203 - 16 - 7.
    assert_eq!(
        menu_tooltip_position(screen, (100, 200), [100, 200, 150, 20], size),
        (112, 180)
    );
}
#[test]
fn nine_slice_metadata_reads_resolved_resource_names_without_files() {
    let source = ResourceSource::indexed(std::collections::BTreeMap::from([
        metadata_entry(
            "assets/minecraft/textures/gui/sprites/widget/button.png.mcmeta",
            br#"{"gui":{"scaling":{"type":"nine_slice","width":20,"height":12,"border":3}}}"#,
        ),
        metadata_entry(
            "assets/minecraft/textures/gui/sprites/broken.png.mcmeta",
            b"invalid",
        ),
        metadata_entry("assets/minecraft/textures/block/stone.png.mcmeta", b"{}"),
        metadata_entry(
            "assets/lobby/textures/gui/sprites/tooltip/gold_frame.png.mcmeta",
            br#"{"gui":{"scaling":{"type":"nine_slice","width":40,"height":40,"border":6}}}"#,
        ),
    ]));
    let metadata = read_metadata(&source);
    assert_eq!(metadata.0.len(), 2);
    let Some(Scaling::NineSlice(button)) = metadata.0.get("gui/sprites/widget/button") else {
        panic!("the button's nine-slice metadata");
    };
    assert_eq!(
        (button.width, button.height, button.border),
        (20, 12, [3; 4])
    );
    // Another namespace's sprite is named with it, as the GUI atlas packs it.
    let Some(Scaling::NineSlice(frame)) = metadata.0.get("lobby:gui/sprites/tooltip/gold_frame")
    else {
        panic!("the frame's nine-slice metadata");
    };
    assert_eq!((frame.width, frame.border), (40, [6; 4]));
}
#[test]
fn layered_metadata_overrides_the_base_directory() {
    // As packs::resources builds it: the index holds the base's files and the
    // pack's overrides, so a pack's .mcmeta wins over vanilla's (Faithful's
    // tooltip/frame border 12, vanilla's 10) and base-only sprites remain.
    let root = std::env::temp_dir().join(format!("horizon-ui-meta-layered-{}", std::process::id()));
    let sprites = root.join("assets/minecraft/textures/gui/sprites");
    std::fs::create_dir_all(sprites.join("tooltip")).unwrap();
    std::fs::create_dir_all(sprites.join("widget")).unwrap();
    std::fs::write(
        sprites.join("tooltip/frame.png.mcmeta"),
        r#"{"gui":{"scaling":{"type":"nine_slice","width":100,"height":100,"border":10,"stretch_inner":true}}}"#,
    )
    .unwrap();
    std::fs::write(
        sprites.join("widget/button.png.mcmeta"),
        r#"{"gui":{"scaling":{"type":"nine_slice","width":20,"height":12,"border":3}}}"#,
    )
    .unwrap();
    let base = ResourceSource::directory(root.clone());
    let mut index: std::collections::BTreeMap<String, Resource> = base
        .list("")
        .into_iter()
        .map(|name| (name.clone(), Resource::file(base.clone(), name)))
        .collect();
    index.insert(
        "assets/minecraft/textures/gui/sprites/tooltip/frame.png.mcmeta".to_owned(),
        Resource::bytes(
            br#"{"gui":{"scaling":{"type":"nine_slice","width":100,"height":100,"border":12,"stretch_inner":true}}}"#
                .to_vec(),
        ),
    );
    let layered = ResourceSource::layered(index, base);
    let metadata = read_metadata(&layered);
    std::fs::remove_dir_all(&root).unwrap();
    let Some(Scaling::NineSlice(frame)) = metadata.0.get("gui/sprites/tooltip/frame") else {
        panic!("the frame keeps its nine-slice metadata");
    };
    assert_eq!(
        (frame.width, frame.height, frame.border),
        (100, 100, [12; 4])
    );
    let Some(Scaling::NineSlice(button)) = metadata.0.get("gui/sprites/widget/button") else {
        panic!("the base-only button keeps its nine-slice metadata");
    };
    assert_eq!(
        (button.width, button.height, button.border),
        (20, 12, [3; 4])
    );
}

/// A tooltip style names its sprites as `TooltipRenderUtil` does, in the GUI atlas's names;
/// the box draws the background, then the frame, 12 pixels out from the contents, each
/// stretched when it has no `gui.scaling` (`GuiMetadataSection.DEFAULT`), and nothing
/// without either sprite.
#[test]
fn a_tooltip_style_draws_its_own_background_and_frame() {
    assert_eq!(
        tooltip_style_sprites("minecraft", "fancy"),
        [
            "gui/sprites/tooltip/fancy_background",
            "gui/sprites/tooltip/fancy_frame"
        ]
    );
    let [background, frame] = tooltip_style_sprites("lobby", "gold");
    assert_eq!(
        [background.as_str(), frame.as_str()],
        [
            "lobby:gui/sprites/tooltip/gold_background",
            "lobby:gui/sprites/tooltip/gold_frame"
        ]
    );
    let mut atlas = atlas();
    let mut batch = HudBatch::scratch([640, 480]);
    assert!(!tooltip_sprites(
        &mut batch,
        &atlas,
        [&background, &frame],
        [20.0, 20.0, 50.0, 8.0]
    ));
    assert!(batch.vertices.is_empty());
    // Two 16 × 16 sprites without metadata, in different places on the atlas.
    let region = |u0: f32| Rect {
        u0,
        v0: 0.0,
        u1: u0 + 0.25,
        v1: 0.25,
        w: 16,
        h: 16,
    };
    // A background without its frame would draw a box with no border.
    atlas.sprites.insert(background.clone(), region(0.0));
    assert!(!tooltip_sprites(
        &mut batch,
        &atlas,
        [&background, &frame],
        [20.0, 20.0, 50.0, 8.0]
    ));
    assert!(batch.vertices.is_empty());
    atlas.sprites.insert(frame.clone(), region(0.5));
    assert!(tooltip_sprites(
        &mut batch,
        &atlas,
        [&background, &frame],
        [20.0, 20.0, 50.0, 8.0]
    ));
    // Each is one stretched picture over the whole box, the background under the frame.
    let box_ = [8.0, 8.0, 82.0, 40.0];
    assert_eq!(
        quads(&batch),
        [
            (box_, [0.0, 0.0, 0.25, 0.25]),
            (box_, [0.5, 0.0, 0.75, 0.25])
        ]
    );
}

/// `EditBox.maxLength` counts Java `String.length()`: UTF-16 code units.
/// A pasted emoji takes two of them and is never split (vanilla's
/// `Character.isHighSurrogate` guard drops the half it would keep).
#[test]
fn an_edit_box_maximum_counts_utf16_units() {
    assert_eq!(utf16_len("ab😀"), 4);
    assert_eq!(utf16_prefix("ab😀", 3), "ab");
    assert_eq!(utf16_prefix("ab😀", 4), "ab😀");
    let mut edit = EditBox::new(0.0, 0.0, 200.0, 20.0);
    edit.max_length = 3;
    edit.insert_text("ab😀");
    assert_eq!(edit.value, "ab", "three units: a, b and one of the emoji's");
    edit.set_value("");
    edit.max_length = 4;
    edit.insert_text("ab😀");
    assert_eq!(edit.value, "ab😀", "four units, both of the emoji's");
    // The selection's own units give their room back: with "ab"
    // selected there are two units left, enough for the emoji, not
    // for the emoji and the x.
    edit.set_cursor(0, false);
    edit.set_cursor(2, true);
    edit.insert_text("😀x");
    assert_eq!(edit.value, "😀😀");
}

/// `EditBox.setInvertHighlightedTextColor`: a selection inverts its text
/// unless the box asks it not to (the anvil's rename box).
#[test]
fn a_selection_inverts_its_text_unless_the_box_says_not_to() {
    let mut edit = EditBox::new(0.0, 0.0, 100.0, 20.0);
    assert!(edit.invert_highlighted_text_color);
    edit.invert_highlighted_text_color = false;
    edit.set_value("name");
    edit.set_cursor(0, false);
    edit.set_cursor(4, true);
    assert_eq!(edit.selected_text(), "name");
    assert!(!edit.invert_highlighted_text_color);
}

/// `EditBox.setEditable(false)`: the box keeps the focus, the caret keys
/// and copy, but `charTyped`/paste/Backspace/Delete do nothing, and Cut
/// copies without taking the text out. A value and the caret still show,
/// in `textColorUneditable`.
#[test]
fn a_read_only_edit_box_keeps_the_caret_and_copy_but_refuses_editing() {
    use crate::clipboard::{EditShortcut, MemoryClipboard};
    let mut edit = EditBox::new(0.0, 0.0, 100.0, 20.0);
    edit.set_value("name");
    edit.editable = false;
    let mut clipboard = MemoryClipboard("pasted".into());
    // The caret keys still work.
    assert!(edit.key(winit::keyboard::KeyCode::ArrowLeft, false, false));
    assert_eq!(edit.cursor, 3);
    assert!(edit.key(winit::keyboard::KeyCode::Home, false, false));
    assert_eq!(edit.cursor, 0);
    // Backspace and Delete are consumed but change nothing.
    assert!(edit.key(winit::keyboard::KeyCode::Backspace, false, false));
    assert!(edit.key(winit::keyboard::KeyCode::Delete, false, false));
    assert_eq!(edit.value, "name");
    // Typed text (and an IME commit) goes through insert_text: refused.
    edit.insert_text("typed");
    assert_eq!(edit.value, "name");
    edit.delete_chars(-1);
    assert_eq!(edit.value, "name");
    // Paste changes nothing; Cut copies and keeps the text; Copy copies.
    edit.set_cursor(0, false);
    edit.set_cursor(4, true);
    assert!(!edit.shortcut(EditShortcut::Paste, &mut clipboard));
    assert_eq!(edit.value, "name");
    assert!(!edit.shortcut(EditShortcut::Cut, &mut clipboard));
    assert_eq!(edit.value, "name");
    assert_eq!(clipboard.0, "name");
    edit.set_cursor(0, false);
    edit.set_cursor(4, true);
    assert!(!edit.shortcut(EditShortcut::Copy, &mut clipboard));
    assert_eq!(clipboard.0, "name");
    // An editable box does all of it again. (Set the caret past the
    // selection first: insertion replaces a selection.)
    edit.editable = true;
    edit.set_cursor(4, false);
    edit.insert_text("x");
    assert_eq!(edit.value, "namex");
    assert!(edit.key(winit::keyboard::KeyCode::Backspace, false, false));
    assert_eq!(edit.value, "name");
}

/// `EditBox.setCentered` (`BookSignScreen`'s title box): with the flag the
/// text starts `(width - text width) / 2` in, which is also where a click
/// maps; without it the text starts at the box's left edge.
#[test]
fn a_centred_box_starts_its_text_in_the_middle() {
    let mut edit = EditBox::new(10.0, 0.0, 114.0, 9.0);
    edit.bordered = false;
    assert_eq!(edit.text_start_x(0.0), 10.0);
    edit.centered = true;
    assert_eq!(edit.text_start_x(0.0), 67.0);
    assert_eq!(edit.text_start_x(18.0), 58.0);
    // (114 - 5) / 2 = 54.5, rounded down.
    assert_eq!(edit.text_start_x(5.0), 64.0);
}
/// A list shorter than the scroller minimum keeps the Java clamp: 20 px of
/// list holding 40 px of content has a 12 px thumb, not a panic.
#[test]
fn a_short_list_keeps_a_whole_scroller() {
    assert_eq!(scrollbar_thumb(10.0, 30.0, 40.0, 0.0), Some((10.0, 12.0)));
    assert_eq!(scrollbar_thumb(10.0, 30.0, 40.0, 10.0), Some((14.0, 12.0)));
    assert_eq!(scrollbar_thumb(10.0, 30.0, 40.0, 20.0), Some((18.0, 12.0)));
    let mut scroll = Scroll::default();
    assert!(scroll.press((0.0, 10.0), 0.0, 10.0, 30.0, 40.0));
    scroll.drag(20.0, 10.0, 30.0, 40.0);
    assert_eq!(scroll.amount, 20.0);
}

/// With a pack's `position_tex_color`, the menu background is vanilla's one blit over the
/// whole area (`blit(GUI_TEXTURED, ..., 0, 0, w, h, 32, 32)`) after its native tiles.
#[test]
fn a_packs_position_tex_color_gets_the_menu_background_as_one_quad() {
    let root = tempfile::tempdir().unwrap();
    let gui = root.path().join("assets/minecraft/textures/gui");
    std::fs::create_dir_all(&gui).unwrap();
    let mut png = png::Encoder::new(
        std::fs::File::create(gui.join("menu_background.png")).unwrap(),
        1,
        1,
    );
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()
        .unwrap()
        .write_image_data(&[1, 2, 3, 255])
        .unwrap();
    let mut atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.path().to_owned(),
    ))
    .unwrap();
    let draw = |atlas: &HudAtlas| {
        let mut batch = HudBatch::scratch([160, 80]);
        menu_background(&mut batch, atlas, 0.0, 0.0, 80.0, 40.0, false);
        batch
    };
    let native = draw(&atlas);
    assert!(native.blends.is_empty());
    let mut tiles = HudBatch::scratch([160, 80]);
    tiled(
        &mut tiles,
        &atlas,
        "gui/menu_background",
        0.0,
        0.0,
        80.0,
        40.0,
        32.0,
        u32::MAX,
    );
    let corners = |b: &HudBatch| -> Vec<_> { b.vertices.iter().map(|v| (v.pos, v.uv)).collect() };
    assert_eq!(
        corners(&native),
        corners(&tiles),
        "without the shader nothing changes"
    );
    let program = crate::core_shader::CoreProgram {
        vertex: naga::Module::default(),
        fragment: naga::Module::default(),
        other: Vec::new(),
    };
    atlas.blit_shader = Some(std::sync::Arc::new(program));
    let pack = draw(&atlas);
    let tiles = native.vertices.len() as u32;
    use crate::hud::Blend;
    let Some((_, Blend::PackBlit(id))) = pack.blends.last().cloned() else {
        panic!("{:?}", pack.blends);
    };
    assert_eq!(
        pack.blends,
        [
            (0..tiles, Blend::PackBlitNative(id)),
            (tiles..tiles + 6, Blend::PackBlit(id))
        ]
    );
    let quad = &pack.vertices[tiles as usize..];
    let corners: Vec<_> = quad.iter().map(|v| (v.pos, v.uv)).collect();
    assert!(corners.contains(&([0.0, 0.0], [0.0, 0.0])));
    assert!(corners.contains(&([80.0, 40.0], [2.5, 1.25])));
}

#[test]
fn button_custom_sprites_select_per_state_and_fall_back_to_normal_or_vanilla() {
    let mut atlas = atlas();
    let make_rect = |u0: f32, v0: f32| Rect {
        u0,
        v0,
        u1: u0 + 0.1,
        v1: v0 + 0.1,
        w: 20,
        h: 20,
    };
    let vanilla_normal = make_rect(0.0, 0.0);
    let vanilla_highlighted = make_rect(0.1, 0.0);
    let vanilla_disabled = make_rect(0.2, 0.0);
    let custom_normal = make_rect(0.3, 0.0);
    let custom_highlighted = make_rect(0.4, 0.0);
    let custom_disabled = make_rect(0.5, 0.0);

    atlas
        .sprites
        .insert("gui/sprites/widget/button".into(), vanilla_normal);
    atlas.sprites.insert(
        "gui/sprites/widget/button_highlighted".into(),
        vanilla_highlighted,
    );
    atlas.sprites.insert(
        "gui/sprites/widget/button_disabled".into(),
        vanilla_disabled,
    );
    atlas
        .sprites
        .insert("mymod:btn_normal".into(), custom_normal);
    atlas
        .sprites
        .insert("mymod:btn_highlighted".into(), custom_highlighted);
    atlas
        .sprites
        .insert("mymod:btn_disabled".into(), custom_disabled);

    let rect = [10.0, 20.0, 100.0, 20.0];
    let empty = Text::empty();
    let draw_one = |active: bool, hover: bool, sprites: Option<CustomButtonSprites<'_>>| {
        let mut batch = HudBatch::scratch([320, 240]);
        button_with_sprites(&mut batch, &atlas, rect, &empty, active, hover, sprites);
        quads(&batch)
    };

    // 1. Custom sprites stretch as one quad for each state (inactive wins over hover).
    let full = CustomButtonSprites {
        normal: "mymod:btn_normal",
        highlighted: Some("mymod:btn_highlighted"),
        disabled: Some("mymod:btn_disabled"),
        label_offset: [0.0, 0.0],
    };
    for ((active, hover), expected_uv) in [
        ((true, false), custom_normal),
        ((true, true), custom_highlighted),
        ((false, false), custom_disabled),
        ((false, true), custom_disabled),
    ] {
        let qs = draw_one(active, hover, Some(full));
        assert_eq!(qs.len(), 1, "custom sprite must stretch as a single quad");
        assert_quad(
            qs[0],
            (
                [10.0, 20.0, 110.0, 40.0],
                [
                    expected_uv.u0,
                    expected_uv.v0,
                    expected_uv.u1,
                    expected_uv.v1,
                ],
            ),
        );
    }

    // 2. Even a sprite with nine-slice metadata stretches as one quad when passed as custom.
    let vanilla_as_custom = CustomButtonSprites {
        normal: "gui/sprites/widget/button",
        highlighted: None,
        disabled: None,
        label_offset: [0.0, 0.0],
    };
    let stretched = draw_one(true, false, Some(vanilla_as_custom));
    assert_eq!(stretched.len(), 1);
    assert_quad(
        stretched[0],
        (
            [10.0, 20.0, 110.0, 40.0],
            [
                vanilla_normal.u0,
                vanilla_normal.v0,
                vanilla_normal.u1,
                vanilla_normal.v1,
            ],
        ),
    );

    // 3. Absent or unknown highlighted/disabled overrides fall back to custom normal.
    let absent = CustomButtonSprites {
        normal: "mymod:btn_normal",
        highlighted: None,
        disabled: None,
        label_offset: [0.0, 0.0],
    };
    let unknown_states = CustomButtonSprites {
        normal: "mymod:btn_normal",
        highlighted: Some("mymod:missing_hl"),
        disabled: Some("mymod:missing_dis"),
        label_offset: [0.0, 0.0],
    };
    for sprites in [absent, unknown_states] {
        for (active, hover) in [(true, true), (false, false), (false, true)] {
            let qs = draw_one(active, hover, Some(sprites));
            assert_eq!(qs.len(), 1);
            assert_quad(
                qs[0],
                (
                    [10.0, 20.0, 110.0, 40.0],
                    [
                        custom_normal.u0,
                        custom_normal.v0,
                        custom_normal.u1,
                        custom_normal.v1,
                    ],
                ),
            );
        }
    }

    // 4. Unknown custom normal falls back to exact vanilla nine-slice geometry per state.
    let unknown_normal = CustomButtonSprites {
        normal: "mymod:missing_normal",
        highlighted: Some("mymod:missing_hl"),
        disabled: Some("mymod:missing_dis"),
        label_offset: [0.0, 0.0],
    };
    for (active, hover) in [(true, false), (true, true), (false, false), (false, true)] {
        let fallback = draw_one(active, hover, Some(unknown_normal));
        let vanilla = draw_one(active, hover, None);
        assert!(
            fallback.len() > 1,
            "vanilla fallback should emit nine-slice geometry"
        );
        assert_eq!(fallback.len(), vanilla.len());
        for (actual, expected) in fallback.into_iter().zip(vanilla) {
            assert_quad(actual, expected);
        }
    }
}

#[test]
fn button_label_offset_moves_label_only_and_ignores_non_finite() {
    let mut atlas = atlas();
    let bg = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 0.1,
        v1: 0.1,
        w: 20,
        h: 20,
    };
    atlas.sprites.insert("mymod:btn".into(), bg);

    let draw_at = |rect: [f32; 4], label: &Text, offset: [f32; 2], now_ms: i64| {
        let mut batch = HudBatch::scratch([320, 240]);
        button_with_room_and_sprites(
            &mut batch,
            &atlas,
            rect,
            label,
            true,
            false,
            false,
            0.0,
            None,
            Some(CustomButtonSprites {
                normal: "mymod:btn",
                highlighted: None,
                disabled: None,
                label_offset: offset,
            }),
            now_ms,
            |r| crate::widgets::Narratable::button(label.plain(), r, true),
        );
        quads(&batch)
    };

    // 1. Fitting label: finite offset shifts label quads by [dx, dy] without moving the button quad.
    let rect = [10.0, 20.0, 100.0, 20.0];
    let short = Text::literal("OK");
    let base = draw_at(rect, &short, [0.0, 0.0], 0);
    let shifted = draw_at(rect, &short, [5.0, -3.0], 0);
    assert!(base.len() > 1, "label should emit glyph quads");
    assert_eq!(base.len(), shifted.len());
    assert_quad(shifted[0], base[0]);
    for (s, b) in shifted[1..].iter().zip(&base[1..]) {
        assert_quad(
            *s,
            (
                [b.0[0] + 5.0, b.0[1] - 3.0, b.0[2] + 5.0, b.0[3] - 3.0],
                b.1,
            ),
        );
    }

    // 2. Non-finite coordinates ignore the entire offset.
    for bad in [
        [f32::NAN, 4.0],
        [4.0, f32::INFINITY],
        [f32::NEG_INFINITY, -2.0],
    ] {
        let actual = draw_at(rect, &short, bad, 0);
        assert_eq!(actual.len(), base.len());
        for (a, b) in actual.into_iter().zip(&base) {
            assert_quad(a, *b);
        }
    }

    // 3. Overflowing label: pinned clock moves glyph by offset while preserving both clip axes.
    let narrow = [10.0, 20.0, 30.0, 20.0];
    let long = Text::literal("ABCDEFGHIJKLMNOPQRSTUVWXYZ");
    let clip_left = narrow[0] + 2.0;
    let clip_right = narrow[0] + narrow[2] - 2.0;
    let clip_top = narrow[1];
    let clip_bottom = narrow[1] + narrow[3];

    // At now_ms = 10_000 (half-period for small overflow or exact start), compare y and x shift.
    let over_base = draw_at(narrow, &long, [0.0, 0.0], 10_000);
    let over_shifted = draw_at(narrow, &long, [3.0, 10.0], 10_000);
    assert!(over_base.len() > 1 && over_shifted.len() > 1);
    assert_quad(over_shifted[0], over_base[0]);
    for (pos, _) in &over_shifted[1..] {
        assert!(
            pos[0] >= clip_left - 1e-5,
            "x0 {} < clip_left {}",
            pos[0],
            clip_left
        );
        assert!(
            pos[2] <= clip_right + 1e-5,
            "x1 {} > clip_right {}",
            pos[2],
            clip_right
        );
        assert!(
            pos[1] >= clip_top - 1e-5,
            "y0 {} < clip_top {}",
            pos[1],
            clip_top
        );
        assert!(
            pos[3] <= clip_bottom + 1e-5,
            "y1 {} > clip_bottom {}",
            pos[3],
            clip_bottom
        );
    }
    // The first unclipped glyph quad's y0 is shifted by +10.0 (clipped at bottom if it overflows).
    assert!(
        (over_shifted[1].0[1] - (over_base[1].0[1] + 10.0)).abs() < 1e-5,
        "overflowing label should shift vertically by dy: shifted={:?}, base={:?}",
        over_shifted[1].0,
        over_base[1].0
    );
}
