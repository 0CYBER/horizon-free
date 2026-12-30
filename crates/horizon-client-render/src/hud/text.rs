use super::*;

/// `BakedSheetGlyph.buildEffect`: a line or a background starts at its bottom left corner, a
/// character at its top left one. A pack's shader sees it in `gl_VertexIndex` and in the UV.
pub(super) fn stamp_text_effect(vertices: &mut [HudVertex], effect: crate::font::PageGlyph) {
    let r = effect.glyph.rect.unwrap();
    let uv = [[r.u0, r.v0], [r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1]];
    for quad in vertices.as_chunks_mut::<6>().0 {
        // `HudBatch::quad` goes round from the top left.
        let corners = [quad[5], quad[0], quad[1], quad[2]];
        for (v, i) in quad.iter_mut().zip([0, 1, 2, 0, 2, 3]) {
            *v = corners[i];
            v.glint_uv = uv[i];
            v.set_font_page(effect.page);
        }
    }
}

impl HudBatch {
    pub fn text_width(atlas: &HudAtlas, text: &str) -> f32 {
        atlas.font.width(text)
    }
    /// Draw plain text (legacy `§` codes are honoured); returns the advance.
    pub fn text(
        &mut self,
        atlas: &HudAtlas,
        text: &str,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
    ) -> f32 {
        let mut scratch = HudGlyphScratch::new();
        self.text_with_scratch(atlas, text, x, y, color, shadow, &mut scratch)
    }
    /// [`Self::text`], reusing `scratch` for staged glyphs across draws.
    pub fn text_with_scratch(
        &mut self,
        atlas: &HudAtlas,
        text: &str,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        scratch: &mut HudGlyphScratch,
    ) -> f32 {
        if !crate::lang::bidirectional() && text.is_ascii() {
            scratch.0.clear();
            let cursor = prepare_glyphs_plain_ascii(
                &atlas.font,
                text,
                x,
                color,
                atlas.text_shaders.has_gui(),
                &mut scratch.0,
            );
            self.emit_prepared_glyphs(atlas, &scratch.0, y, shadow, false, None);
            scratch.0.clear();
            return cursor - x;
        }
        let t = if text.contains('§') {
            crate::text::Text::legacy(text)
        } else {
            crate::text::Text::literal(text)
        };
        self.text_styled_with_scratch(atlas, &t, x, y, color, shadow, scratch)
    }
    /// Font.drawInternal: styled glyphs, shadows first, with bold, italic,
    /// underline and strikethrough. `color` is the default colour and alpha.
    pub fn text_styled(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
    ) -> f32 {
        self.styled_text(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            false,
            None,
            atlas.text_shaders.has_gui(),
        )
    }
    /// [`Self::text_styled`] scaled by `scale` about `(x, y)`, as a pose scale
    /// about that point draws it: the glyphs and their shadow grow from the
    /// line's top left. Returns the drawn width, the unscaled advance times
    /// `scale`. A scale of 1.0 draws exactly as `text_styled` does; a scale
    /// that is not finite, zero or negative draws nothing and returns 0.
    pub fn text_styled_scaled(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        scale: f32,
    ) -> f32 {
        if !scale.is_finite() || scale <= 0.0 {
            return 0.0;
        }
        let start = self.vertices.len();
        let width = self.text_styled(atlas, text, x, y, color, shadow);
        if scale != 1.0 {
            self.scale_since(start, x, y, scale, scale);
        }
        width * scale
    }
    /// [`Self::text_styled`], reusing `scratch` for staged glyphs across draws.
    pub fn text_styled_with_scratch(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        scratch: &mut HudGlyphScratch,
    ) -> f32 {
        self.styled_text_into(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            false,
            None,
            atlas.text_shaders.has_gui(),
            scratch,
        )
    }
    /// `text_styled` for text drawn in the world (`TextRenderable.render`
    /// with `flat` false): each quad's `depth` is its z in text units, the
    /// glyphs `Font.SHADOW_DEPTH` in front of their shadow, a bold copy 0.001
    /// in front of its glyph and the lines 0.01 (`BakedSheetGlyph`), so they
    /// do not fight over the same pixels.
    pub fn text_styled_world(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
    ) -> f32 {
        self.styled_text(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            true,
            None,
            atlas.text_shaders.has_world(),
        )
    }
    /// `Font.prepare8xTextOutline`: eight glyph offsets in the outline color,
    /// then the original text. Returns (advance, first front-text vertex), so
    /// world rendering can use POLYGON_OFFSET for the front and NORMAL for
    /// its outline. Offsets use each glyph's own shadow offset (unihex: 0.5).
    pub fn text_styled_outline_world(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        outline: u32,
    ) -> (f32, usize) {
        let mut scratch = HudGlyphScratch::new();
        for dx in -1..=1 {
            for dy in -1..=1 {
                if dx != 0 || dy != 0 {
                    self.styled_text_into(
                        atlas,
                        text,
                        x,
                        y,
                        color,
                        false,
                        true,
                        Some((outline, [dx as f32, dy as f32])),
                        atlas.text_shaders.has_world(),
                        &mut scratch,
                    );
                }
            }
        }
        let front = self.vertices.len();
        (
            self.styled_text_into(
                atlas,
                text,
                x,
                y,
                color,
                false,
                true,
                None,
                atlas.text_shaders.has_world(),
                &mut scratch,
            ),
            front,
        )
    }
    pub(super) fn styled_text(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        world: bool,
        outline: Option<(u32, [f32; 2])>,
        use_pages: bool,
    ) -> f32 {
        let mut scratch = HudGlyphScratch::new();
        self.styled_text_into(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            world,
            outline,
            use_pages,
            &mut scratch,
        )
    }
    pub(super) fn styled_text_into(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        world: bool,
        outline: Option<(u32, [f32; 2])>,
        use_pages: bool,
        scratch: &mut HudGlyphScratch,
    ) -> f32 {
        scratch.0.clear();
        let cursor = if is_plain_ltr_ascii(text) {
            prepare_glyphs_ascii(
                &atlas.font,
                text,
                x,
                color,
                world,
                use_pages,
                &mut scratch.0,
            )
        } else {
            prepare_glyphs_general(
                &atlas.font,
                text,
                x,
                color,
                world,
                use_pages,
                &mut scratch.0,
                &mut self.inline_profiles,
            )
        };
        self.emit_prepared_glyphs(atlas, &scratch.0, y, shadow, world, outline);
        scratch.0.clear();
        cursor - x
    }

    pub(super) fn emit_prepared_glyphs(
        &mut self,
        atlas: &HudAtlas,
        glyphs: &[PreparedGlyph],
        y: f32,
        shadow: bool,
        world: bool,
        outline: Option<(u32, [f32; 2])>,
    ) {
        let font = &atlas.font;
        self.patches.extend(font.take_patches());
        let white = font.white();
        let has_shadow = outline.is_none()
            && (shadow
                || glyphs
                    .iter()
                    .any(|glyph| glyph.custom_shadow.is_some_and(|color| color != 0)));
        let passes: &[bool] = if has_shadow { &[true, false] } else { &[false] };
        // ARGB.scaleRGB(color, 0.25): the default shadow colour.
        let shade = |c: u32| {
            let b = c.to_le_bytes();
            rgba(
                (f32::from(b[0]) * 0.25) as u8,
                (f32::from(b[1]) * 0.25) as u8,
                (f32::from(b[2]) * 0.25) as u8,
                b[3],
            )
        };
        for &is_shadow in passes {
            for prepared in glyphs {
                let gx = prepared.x;
                let native_rect = prepared.glyph.rect;
                let page = prepared.page;
                let effect = prepared.effect;
                let g = page.map_or(prepared.glyph, |p| p.glyph);
                let c = prepared.color;
                let custom_shadow = prepared.custom_shadow;
                let shadow_color = if let Some(argb) = custom_shadow {
                    let text_alpha = (c >> 24) as u8 as u16;
                    let shadow_alpha = (argb >> 24) as u8 as u16;
                    let alpha = (shadow_alpha * text_alpha / 255) as u8;
                    rgba((argb >> 16) as u8, (argb >> 8) as u8, argb as u8, alpha)
                } else {
                    shade(c)
                };
                let has_shadow = outline.is_none()
                    && (custom_shadow.is_some_and(|argb| argb != 0)
                        || custom_shadow.is_none() && shadow)
                    && !(world && shadow_color == 0);
                if is_shadow && !has_shadow {
                    continue;
                }
                let (dx, col) = if is_shadow {
                    (g.offset, shadow_color)
                } else {
                    (0.0, c)
                };
                let (px, py, col) = if let Some((color, [dx, dy])) = outline {
                    (gx + dx * g.offset, y + dy * g.offset, color)
                } else {
                    (gx + dx, y + dx, col)
                };
                if let Some(object) = &prepared.object {
                    // `PlainTextRenderable.render`: sprite glyphs use the same
                    // shadow colour and offset as text, with the front at SHADOW_DEPTH.
                    let start = self.vertices.len();
                    self.draw_inline_object(atlas, object, px, py - 1.0, col);
                    if world && matches!(object, crate::text::InlineObject::Atlas { .. }) {
                        for v in &mut self.vertices[start..] {
                            // A page's UV rides in `glint_uv`; `uv` stays for native drawing.
                            v.glint_uv = v.uv;
                            v.set_font_page(ATLAS_PAGE);
                        }
                    }
                    if world && has_shadow && !is_shadow {
                        for v in &mut self.vertices[start..] {
                            v.depth = 0.03;
                        }
                    }
                    continue;
                }
                let shear = |v: f32| if prepared.italic { 1.0 - 0.25 * v } else { 0.0 };
                let thick = if prepared.bold { 0.1 } else { 0.0 };
                let draw = |batch: &mut Self, ox: f32| match g.rect {
                    Some(r) => {
                        let (x0, x1, y0, y1) = (
                            px + ox + g.left,
                            px + ox + g.right,
                            py + g.top,
                            py + g.bottom,
                        );
                        batch.quad(
                            [
                                [x0 + shear(g.top) - thick, y0 - thick],
                                [x1 + shear(g.top) + thick, y0 - thick],
                                [x1 + shear(g.bottom) + thick, y1 + thick],
                                [x0 + shear(g.bottom) - thick, y1 + thick],
                            ],
                            [[r.u0, r.v0], [r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1]],
                            col,
                        );
                        if let Some(page) = page.filter(|p| p.page != 0) {
                            let vertices = &mut batch.vertices;
                            let start = vertices.len() - 6;
                            let stock = native_rect.unwrap_or(white);
                            for (v, (u, y)) in vertices[start..].iter_mut().zip([
                                (stock.u0, stock.v0),
                                (stock.u1, stock.v0),
                                (stock.u1, stock.v1),
                                (stock.u0, stock.v0),
                                (stock.u1, stock.v1),
                                (stock.u0, stock.v1),
                            ]) {
                                v.glint_uv = v.uv;
                                v.uv = [u, y];
                                v.set_font_page(page.page);
                            }
                        }
                    }
                    None if g.right > 0.0 => {
                        // SpecialGlyphs.MISSING: a 5x8 outline.
                        let (bx, by) = (px + ox, py);
                        for (fx, fy, fw, fh) in [
                            (0.0, 0.0, 5.0, 1.0),
                            (0.0, 7.0, 5.0, 1.0),
                            (0.0, 1.0, 1.0, 6.0),
                            (4.0, 1.0, 1.0, 6.0),
                        ] {
                            batch.rect_uv(bx + fx, by + fy, fw, fh, white, col);
                        }
                    }
                    None => {}
                };
                let base = if has_shadow && !is_shadow { 0.03 } else { 0.0 };
                let lift = |batch: &mut Self, start: usize, z: f32| {
                    if world {
                        for v in &mut batch.vertices[start..] {
                            v.depth = z;
                        }
                    }
                };
                let glyph_start = self.vertices.len();
                draw(self, 0.0);
                lift(self, glyph_start, base);
                if prepared.bold {
                    let start = self.vertices.len();
                    draw(self, g.offset);
                    lift(self, start, base + 0.001);
                }
                let x0 = if prepared.first { px - 1.0 } else { px };
                let start = self.vertices.len();
                if prepared.strike {
                    self.rect_uv(x0, py + 3.5, px + prepared.advance - x0, 1.0, white, col);
                }
                if prepared.underline {
                    self.rect_uv(x0, py + 8.0, px + prepared.advance - x0, 1.0, white, col);
                }
                lift(self, start, base + 0.01);
                if let Some(effect) = effect {
                    stamp_text_effect(&mut self.vertices[start..], effect);
                }
                if !world {
                    for v in &mut self.vertices[glyph_start..] {
                        if v.text == 0 {
                            v.text = NATIVE_HUD_TEXT;
                        }
                    }
                }
            }
        }
    }

    pub(super) fn draw_inline_object(
        &mut self,
        atlas: &HudAtlas,
        object: &crate::text::InlineObject,
        x: f32,
        y: f32,
        tint: u32,
    ) {
        use crate::text::InlineObject;
        match object {
            InlineObject::Player { profile, hat, .. } => {
                let id = crate::skins::parse_profile(profile).id;
                let name = inline_profile_name(profile);
                let by_id = atlas.object_skins.get(&format!("id:{id:032x}"));
                let by_name = name.and_then(|name| {
                    atlas
                        .object_skins
                        .get(&format!("name:{}", name.to_ascii_lowercase()))
                });
                let resolved = if profile.get("id").is_some() {
                    by_id.or(by_name)
                } else {
                    by_name.or(by_id)
                };
                let default = crate::tab_list::default_skin(id);
                let skin = resolved
                    .filter(|path| atlas.sprites.contains_key(*path))
                    .map_or(default, String::as_str);
                let Some(rect) = atlas.sprites.get(skin).copied() else {
                    return;
                };
                for u in [8.0, 40.0].into_iter().take(if *hat { 2 } else { 1 }) {
                    let du = (rect.u1 - rect.u0) / 64.0;
                    let dv = (rect.v1 - rect.v0) / 64.0;
                    self.rect_uv(
                        x,
                        y,
                        8.0,
                        8.0,
                        Rect {
                            u0: rect.u0 + du * u,
                            v0: rect.v0 + dv * 8.0,
                            u1: rect.u0 + du * (u + 8.0),
                            v1: rect.v0 + dv * 16.0,
                            w: 8,
                            h: 8,
                        },
                        tint,
                    );
                }
            }
            InlineObject::Atlas {
                atlas: atlas_name,
                sprite,
                ..
            } => {
                let dynamic = &atlas.dynamic_sprites;
                if !dynamic.is_empty()
                    && atlas_name.strip_prefix("minecraft:").unwrap_or(atlas_name) == "gui"
                    && let Some(&handle) = dynamic
                        .get(sprite.as_str())
                        .or_else(|| dynamic.get(&gui_sprite::atlas_key_of_gui_sprite(sprite)))
                {
                    let start = self.vertices.len();
                    self.rect_uv(
                        x,
                        y,
                        8.0,
                        8.0,
                        Rect {
                            u0: 0.0,
                            v0: 0.0,
                            u1: 1.0,
                            v1: 1.0,
                            w: 8,
                            h: 8,
                        },
                        tint,
                    );
                    self.blend_since(start, Blend::DynamicTexture(handle));
                } else if let Some(rect) = atlas.inline_object_sprite(object) {
                    self.rect_uv(x, y, 8.0, 8.0, rect, tint);
                }
            }
        }
    }

    /// SubmitNodeCollection.submitNameTag's text in its own space (x right,
    /// y down, in GUI pixels): centred at `-Font.width / 2`, drawn as
    /// Font.prepareText draws any text (styles, fonts and glyph boxes; no
    /// shadow), over `background` (RGBA) unless its alpha is 0. Returns how
    /// many vertices at the start of the batch are the background.
    pub fn name_tag(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        y: f32,
        color: u32,
        background: u32,
    ) -> usize {
        let x = -atlas.font.width_text(text) / 2.0;
        let start = self.vertices.len();
        let advance = self.styled_text(
            atlas,
            text,
            x,
            y,
            color,
            false,
            false,
            None,
            atlas.text_shaders.has_world(),
        );
        if background >> 24 == 0 {
            return 0;
        }
        // PreparedTextBuilder.markBackground: one pixel round the advances,
        // from a pixel above the line to 9 below its top.
        let glyphs = self.vertices.split_off(start);
        self.text_background(atlas, [x - 1.0, y - 1.0, advance + 1.0, 10.0], background);
        let behind = self.vertices.len() - start;
        self.vertices.extend(glyphs);
        behind
    }
}

/// True when `text` is pure ASCII in a left-to-right language: no legacy `§` codes
/// (U+00A7), no U+FFFC inline objects, and no directional/RTL characters (>= U+0590),
/// so `Text::resolved()` and `bidi::visual()` are exact no-ops.
pub(super) fn is_plain_ltr_ascii(text: &crate::text::Text) -> bool {
    !crate::lang::bidirectional() && text.spans.iter().all(|span| span.text.is_ascii())
}

pub(super) fn prepare_glyphs_plain_ascii(
    font: &crate::font::Font,
    text: &str,
    x: f32,
    color: u32,
    use_pages: bool,
    glyphs: &mut Vec<PreparedGlyph>,
) -> f32 {
    let default_style = crate::text::Style::default();
    let mut cursor = x;
    for byte in text.bytes() {
        let ch = char::from(byte);
        let mut g = font.glyph(ch);
        let page = if use_pages {
            font.page_glyph(ch, &default_style)
        } else {
            None
        };
        if g.rect.is_none() && page.is_some_and(|p| p.glyph.rect.is_some()) {
            g.rect = font.native_missing_rect();
        }
        let advance = page.map_or(g.advance, |p| p.glyph.advance);
        glyphs.push(PreparedGlyph {
            x: cursor,
            glyph: g,
            page,
            effect: None,
            color,
            custom_shadow: None,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            first: glyphs.is_empty(),
            advance,
            object: None,
        });
        cursor += advance;
    }
    cursor
}

pub(super) fn prepare_glyphs_ascii(
    font: &crate::font::Font,
    text: &crate::text::Text,
    x: f32,
    color: u32,
    world: bool,
    use_pages: bool,
    glyphs: &mut Vec<PreparedGlyph>,
) -> f32 {
    let alpha = (color >> 24) as u8;
    let mut cursor = x;
    let mut previous = None;
    for span in &text.spans {
        if span.text.is_empty() {
            continue;
        }
        let style = &span.style;
        let style_changed = world && previous != Some(style);
        previous = Some(style);
        let c = style.color.map_or(color, |rgb| {
            rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, alpha)
        });
        let bold = style.is_bold();
        let italic = style.is_italic();
        let underline = style.underlined == Some(true);
        let strike = style.strikethrough == Some(true);
        let obfuscated = style.obfuscated == Some(true);
        let effect = if use_pages && (underline || strike) {
            font.page_white()
        } else {
            None
        };
        for (j, byte) in span.text.bytes().enumerate() {
            let ch = char::from(byte);
            let first = glyphs.is_empty() || (j == 0 && style_changed);
            let mut g = font.glyph_styled(ch, style);
            let page;
            if obfuscated && ch != ' ' {
                let source_advance = if use_pages {
                    font.page_metric(ch, style).map_or(g.advance, |m| m.advance)
                } else {
                    g.advance
                };
                (g, page) = font.obfuscated_glyphs(style, source_advance, use_pages);
            } else {
                page = if use_pages {
                    font.page_glyph(ch, style)
                } else {
                    None
                };
            }
            if g.rect.is_none() && page.is_some_and(|p| p.glyph.rect.is_some()) {
                g.rect = font.native_missing_rect();
            }
            let drawn_glyph = page.map_or(g, |p| p.glyph);
            let advance = drawn_glyph.advance + if bold { drawn_glyph.offset } else { 0.0 };
            glyphs.push(PreparedGlyph {
                x: cursor,
                glyph: g,
                page,
                effect,
                color: c,
                custom_shadow: style.shadow_color,
                bold,
                italic,
                underline,
                strike,
                first,
                advance,
                object: None,
            });
            cursor += advance;
        }
    }
    cursor
}

pub(super) fn prepare_glyphs_general(
    font: &crate::font::Font,
    text: &crate::text::Text,
    x: f32,
    color: u32,
    world: bool,
    use_pages: bool,
    glyphs: &mut Vec<PreparedGlyph>,
    inline_profiles: &mut Vec<std::sync::Arc<serde_json::Value>>,
) -> f32 {
    // StringDecomposer.iterateFormatted inside Font.drawInternal:
    // `§` codes inside a span restyle what follows and are not drawn.
    let text = text.resolved();
    // Language.getVisualOrder: shaped and reordered for right-to-left text.
    let text = crate::bidi::visual(&text);
    let alpha = (color >> 24) as u8;
    let mut cursor = x;
    let mut previous = None;
    for (i, (ch, style)) in text.chars().enumerate() {
        let object = (ch == '\u{fffc}')
            .then_some(style.inline_object.as_ref())
            .flatten();
        if let Some(crate::text::InlineObject::Player { profile, .. }) = object
            && inline_profiles.len() < 256
            && !inline_profiles.contains(profile)
        {
            inline_profiles.push(profile.clone());
        }
        // Font.PreparedTextBuilder.accept: lines start 1 left of a
        // sequence's first character. Language.getVisualOrder makes a
        // sequence of each run of one style, which world text has.
        let first = i == 0 || world && previous != Some(style);
        previous = Some(style);
        // The style's font (`Style.getFont`), the default one unless set.
        let mut g = if object.is_some() {
            crate::font::Glyph {
                rect: None,
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 8.0,
                advance: 8.0,
                offset: 1.0,
            }
        } else {
            font.glyph_styled(ch, style)
        };
        // Font.StringRenderOutput.accept: obfuscated characters draw a
        // random glyph of the same width each frame.
        let page;
        if object.is_none() && style.obfuscated == Some(true) && ch != ' ' {
            let source_advance = if use_pages {
                font.page_metric(ch, style).map_or(g.advance, |m| m.advance)
            } else {
                g.advance
            };
            (g, page) = font.obfuscated_glyphs(style, source_advance, use_pages);
        } else {
            page = if use_pages && object.is_none() {
                font.page_glyph(ch, style)
            } else {
                None
            };
        }
        if g.rect.is_none() && page.is_some_and(|p| p.glyph.rect.is_some()) {
            g.rect = font.native_missing_rect();
        }
        let effect =
            if use_pages && (style.underlined == Some(true) || style.strikethrough == Some(true)) {
                font.page_white()
            } else {
                None
            };
        let c = style.color.map_or(color, |rgb| {
            rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, alpha)
        });
        let bold = object.is_none() && style.is_bold();
        let drawn_glyph = page.map_or(g, |p| p.glyph);
        let advance = drawn_glyph.advance + if bold { drawn_glyph.offset } else { 0.0 };
        glyphs.push(PreparedGlyph {
            x: cursor,
            glyph: g,
            page,
            effect,
            color: c,
            custom_shadow: style.shadow_color,
            bold,
            italic: style.is_italic(),
            underline: style.underlined == Some(true),
            strike: style.strikethrough == Some(true),
            first,
            advance,
            object: object.cloned(),
        });
        cursor += advance;
    }
    cursor
}

pub(super) fn inline_profile_name(profile: &serde_json::Value) -> Option<&str> {
    profile
        .as_str()
        .or_else(|| profile.get("name").and_then(serde_json::Value::as_str))
}
