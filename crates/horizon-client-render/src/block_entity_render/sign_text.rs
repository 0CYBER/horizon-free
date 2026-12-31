use super::*;

/// `StringSplitter.findLineBreak`: first line, with styled advances.
pub(super) fn first_line(
    line: Text,
    max_width: f32,
    advance: impl Fn(char, &Style) -> f32,
) -> Text {
    let parts = line.spans.iter().map(|s| (&s.style, s.text.chars()));
    match Font::line_break(parts, max_width.max(1.0), advance) {
        Some((at, _)) => line.slice(0, at),
        None => line,
    }
}

/// `AbstractSignRenderer.isOutlineVisible`: a first-person camera looking through a
/// spyglass outlines the text, else the camera is within 16 blocks of its centre.
pub(super) fn sign_text_near(scene: &Scene, pos: [i32; 3]) -> bool {
    let centre = DVec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])) + 0.5;
    scene.spyglass_outline || centre.distance_squared(scene.camera) < 256.0
}

/// Only key the cache by distance for text whose outline can change. Glowing
/// text is always outlined if its dye colour resolves to black after pack overrides.
pub(super) fn sign_outline_near(scene: &Scene, pos: [i32; 3], data: &SignData) -> bool {
    let varies = |side: &SignText| side.glowing && side.text_color() != 0 && !side.is_empty();
    (varies(&data.front) || varies(&data.back)) && sign_text_near(scene, pos)
}

pub(super) fn sign_source(scene: &Scene, pos: [i32; 3]) -> Option<Box<SignSource>> {
    (scene.sign)(pos).map(|data| {
        Box::new(SignSource {
            data: data.clone(),
            revision: scene.sign_revision,
            glyphs: scene.glyphs,
        })
    })
}

/// `AbstractSignRenderer.submitSignText`: four centred lines, glowing text
/// full-bright with an 8x outline in the dark colour. The font colours each
/// glyph by its style (`Font.StringRenderOutput`): a line's own colour wins,
/// else the sign's. Keep style boundaries for glyphs and decoration effects.
pub(super) fn sign_text_calls(
    scene: &Scene,
    data: &SignData,
    text: &SignText,
    m: Mat4,
    packed: u8,
    near: bool,
) -> Vec<TextCall> {
    let line_height = data.line_height();
    let midpoint = (4.0 * line_height / 2.0).floor();
    let dark = 0xFF00_0000 | text.dark_color();
    let (color, outline, light, tier) = if text.glowing {
        let c = text.text_color();
        (
            0xFF00_0000 | c,
            if c == 0 || near { dark } else { 0 },
            240 | 240 << 8,
            crate::mesher::LOW,
        )
    } else {
        (dark, 0, vertex_light(packed), 0)
    };
    // GUI and world programs can be enabled independently. Clip and centre
    // with the same provider as draw_text, without baking the clipped tail.
    let paged = scene.font.is_some_and(Font::world_text_pages);
    let advance = |c: char, style: &Style| {
        let g = match scene.font {
            Some(font) if paged => font
                .page_metric(c, style)
                .unwrap_or_else(|| font.glyph_styled(c, style)),
            Some(font) => font.glyph_styled(c, style),
            None => (scene.glyph)(c),
        };
        g.advance + if style.is_bold() { g.offset } else { 0.0 }
    };
    let mut calls: Vec<TextCall> = Vec::with_capacity(text.lines.len());
    for i in 0..text.lines.len() {
        // The line that fits, in the order it is drawn (getVisualOrder).
        let line = first_line(text.line_text(i), data.max_line_width(), advance);
        let shown = line.resolved();
        let shown = visual(&shown);
        let width = shown
            .chars()
            .map(|(c, s)| advance(c, s))
            .sum::<f32>()
            .ceil();
        let x = -((width as i32) / 2) as f32;
        let y = i as f32 * line_height - midpoint;
        let first = calls.len();
        let mut pen = 0.0;
        for span in shown.spans.iter().filter(|s| !s.text.is_empty()) {
            let run = span
                .style
                .color
                .map_or(color, |rgb| 0xFF00_0000 | (rgb & 0xFF_FFFF));
            calls.push(TextCall {
                matrix: m,
                x: x + pen,
                y,
                text: span.text.clone(),
                style: span.style.clone(),
                color: run,
                outline,
                light,
                tier,
            });
            pen += span
                .text
                .chars()
                .map(|c| advance(c, &span.style))
                .sum::<f32>();
        }
        if calls.len() == first {
            // A line with no text is still a call, of no glyphs.
            calls.push(TextCall {
                matrix: m,
                x,
                y,
                text: String::new(),
                style: Style::default(),
                color,
                outline,
                light,
                tier,
            });
        }
    }
    calls
}

pub(super) fn sign_text_animated(data: &SignData) -> bool {
    [&data.front, &data.back].into_iter().any(|side| {
        (0..side.lines.len()).any(|i| {
            // Without a saved component, line_text starts with the default
            // style. Only legacy formatting can then obfuscate a glyph.
            if side.saved[i].is_none() && !side.lines[i].contains('§') {
                return false;
            }
            side.line_text(i)
                .resolved()
                .chars()
                .any(|(c, s)| c != ' ' && s.obfuscated == Some(true))
        })
    })
}

/// How far the text of an outlined call sits in front of its outline, in
/// text units (`Font.DisplayMode.POLYGON_OFFSET`, see `draw_text`).
pub const TEXT_OVER_OUTLINE: f32 = 0.05;

/// Above the tier, material and ray bits. The shared-atlas path keeps its original
/// geometry, but a shader pack needs the fill's depth mode within the block span.
pub(crate) const SIGN_OFFSET: u32 = 1 << 30;

/// `TextFeatureRenderer.renderText`: NORMAL outline, POLYGON_OFFSET fill.
pub(super) fn draw_text(scene: &Scene, call: &TextCall, out: &mut Vec<Vertex>) {
    let paged = scene.font.is_some_and(Font::world_text_pages);
    let glyph = |c| {
        let Some(font) = scene.font else {
            return ((scene.glyph)(c), None);
        };
        let (mut g, page) = if call.style.obfuscated == Some(true) && c != ' ' {
            let source = if paged {
                font.page_metric(c, &call.style)
            } else {
                None
            };
            let advance = source
                .unwrap_or_else(|| font.glyph_styled(c, &call.style))
                .advance;
            font.obfuscated_glyphs(&call.style, advance, paged)
        } else {
            let page = if paged {
                font.page_glyph(c, &call.style)
            } else {
                None
            };
            (font.glyph_styled(c, &call.style), page)
        };
        if g.rect.is_none() && page.is_some_and(|p| p.glyph.rect.is_some()) {
            g.rect = font.native_missing_rect();
        }
        (g, page)
    };
    let white = scene
        .font
        .map(|font| (font.white(), if paged { font.page_white() } else { None }));
    emit_text(&glyph, white, &call.run(), true, out);
}

/// A native mod's block entity draws its text in the shared atlas (`native_draw_text`).
pub fn push_text(
    glyph: &dyn Fn(char) -> Glyph,
    white: Option<Rect>,
    call: &TextRun<'_>,
    out: &mut Vec<Vertex>,
) {
    emit_text(
        &|c| (glyph(c), None),
        white.map(|r| (r, None)),
        call,
        false,
        out,
    );
}

/// `BakedSheetGlyph.renderChar` / `Font.PreparedTextBuilder.accept` / `Font.prepare8xTextOutline`:
/// glyph quads in the call's plane, one unit per font pixel, y down. Signs retain the
/// native UVs alongside the font-page UVs for a shader pack or a refused variant.
pub(super) fn emit_text(
    glyph: &dyn Fn(char) -> (Glyph, Option<crate::font::PageGlyph>),
    white: Option<(Rect, Option<crate::font::PageGlyph>)>,
    call: &TextRun<'_>,
    sign: bool,
    out: &mut Vec<Vertex>,
) {
    let bold = call.style.is_bold();
    let mut quad = |corners: [(f32, f32); 4],
                    (cell, page): (Rect, Option<crate::font::PageGlyph>),
                    z: f32,
                    argb: u32,
                    outline: bool| {
        let uvs = |r: Rect| [[r.u0, r.v1], [r.u1, r.v1], [r.u1, r.v0], [r.u0, r.v0]];
        let color = 0xFF00_0000 | (argb & 255) << 16 | (argb >> 8 & 255) << 8 | (argb >> 16 & 255);
        let mut layer = u32::from(call.tier) << 16;
        if page.is_some() {
            layer |= if outline {
                crate::gfx::WORLD_TEXT_OVERLAY
            } else {
                crate::gfx::WORLD_TEXT_POLYGON_OFFSET_OVERLAY
            };
        } else if sign && !outline {
            layer |= SIGN_OFFSET;
        }
        for (i, ((x, y), uv)) in corners.into_iter().zip(uvs(cell)).enumerate() {
            let pos = call.matrix.transform_point3(Vec3::new(x, y, z)).to_array();
            let mut vertex = crate::hud::HudVertex {
                pos: [x, y],
                uv,
                color,
                depth: z,
                glint_uv: [0.0; 2],
                cit_tint: u32::MAX,
                text: 0,
            };
            if let Some(page) = page
                && let Some(rect) = page.glyph.rect
            {
                vertex.glint_uv = uvs(rect)[i];
                vertex.set_font_page(page.page);
            }
            out.push(vertex.world_text_vertex(pos, layer, call.light));
        }
    };
    let mut emit = |dx: f32, dy: f32, z: f32, argb: u32, outline: bool| {
        let mut pen = call.x;
        for (i, ch) in call.text.chars().enumerate() {
            let (native, page) = glyph(ch);
            let g = page.map_or(native, |p| p.glyph);
            let x = pen + dx * g.offset;
            let y = call.y + dy * g.offset;
            let advance = g.advance + if bold { g.offset } else { 0.0 };
            if let Some(cell) = native.rect.filter(|_| g.rect.is_some()) {
                let thick = if bold { 0.1 } else { 0.0 };
                let shear = |v| {
                    if call.style.is_italic() {
                        1.0 - 0.25 * v
                    } else {
                        0.0
                    }
                };
                for copy in 0..=usize::from(bold) {
                    let x0 = x + copy as f32 * g.offset + g.left - thick;
                    let x1 = x + copy as f32 * g.offset + g.right + thick;
                    let top = y + g.top - thick;
                    let bottom = y + g.bottom + thick;
                    quad(
                        [
                            (x0 + shear(g.bottom), bottom),
                            (x1 + shear(g.bottom), bottom),
                            (x1 + shear(g.top), top),
                            (x0 + shear(g.top), top),
                        ],
                        (cell, page),
                        z + copy as f32 * 0.001,
                        argb,
                        outline,
                    );
                }
            }
            // `Font.prepare8xTextOutline` discards effects: only the front
            // text gets underline/strikethrough, including over spaces.
            if !outline && let Some(white) = white {
                let x0 = if i == 0 { x - 1.0 } else { x };
                for (enabled, top) in [
                    (call.style.strikethrough, 3.5),
                    (call.style.underlined, 8.0),
                ] {
                    if enabled == Some(true) {
                        quad(
                            [
                                (x0, y + top + 1.0),
                                (x + advance, y + top + 1.0),
                                (x + advance, y + top),
                                (x0, y + top),
                            ],
                            white,
                            z + 0.01,
                            argb,
                            false,
                        );
                    }
                }
            }
            pen += advance;
        }
    };
    if call.outline != 0 {
        for dx in -1..=1 {
            for dy in -1..=1 {
                if dx != 0 || dy != 0 {
                    emit(dx as f32, dy as f32, 0.0, call.outline, true);
                }
            }
        }
    }
    emit(
        0.0,
        0.0,
        if call.outline != 0 {
            TEXT_OVER_OUTLINE
        } else {
            0.0
        },
        call.color,
        false,
    );
}
