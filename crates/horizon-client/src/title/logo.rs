use super::*;

// Cap live 208 KB atlas uploads to ~60 Hz on high-refresh monitors.
pub(super) const LIVE_UPLOAD_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);

pub(super) fn edition_rect(w: f32) -> [f32; 4] {
    [(w / 2.0).floor() - 64.0, 30.0 + 44.0 - 7.0, 128.0, 14.0]
}

pub(super) fn draw_minecraft_logo(atlas: &HudAtlas, batch: &mut HudBatch, w: f32) {
    batch.texture_blit(
        atlas,
        "gui/title/minecraft",
        [(w / 2.0).floor() - 128.0, 30.0, 256.0, 44.0],
        [0.0; 2],
        [256.0, 64.0],
    );
}

pub(super) fn draw_static_edition(atlas: &HudAtlas, batch: &mut HudBatch, rect: [f32; 4]) {
    // The edition banner is generated in the atlas for Horizon's branding.
    batch.sprite_region(atlas, crate::title_edition::SPRITE, rect, 128.0, 16.0);
}

/// `LogoRenderer.extractRenderState`: the logo's top 44 of 64 rows, then the
/// edition banner's top 14 of 16 rows overlapping its bottom by 7.
pub(super) fn draw_logo(atlas: &HudAtlas, batch: &mut HudBatch, w: f32) {
    draw_minecraft_logo(atlas, batch, w);
    draw_static_edition(atlas, batch, edition_rect(w));
}

/// Multiplies the alpha of every vertex drawn since `from` by `alpha`
/// (`Screen.fadeWidgets`' per-widget alpha, applied to the drawn quads).
pub(super) fn fade_vertices_since(batch: &mut HudBatch, from: usize, alpha: f32) {
    if alpha >= 1.0 {
        return;
    }
    for vertex in &mut batch.vertices[from..] {
        let a = (f32::from((vertex.color >> 24) as u8) * alpha).round() as u32;
        vertex.color = vertex.color & 0x00FF_FFFF | a << 24;
    }
}

impl Title {
    /// Gate idle 3D title banner tilt/oxidation on the off-by-default `titleBannerMode` Extra.
    pub fn set_title_banner_mode(&self, mode: crate::extras::TitleBannerMode) {
        self.title_banner_mode.set(mode);
    }

    pub(super) fn pause_edition_timer(&self) {
        self.edition_3d.borrow_mut().last_frame = None;
    }

    pub(super) fn draw_main_logo(
        &self,
        atlas: &HudAtlas,
        batch: &mut HudBatch,
        w: f32,
        h: f32,
        cursor: (f32, f32),
    ) {
        draw_minecraft_logo(atlas, batch, w);
        let rect = edition_rect(w);
        let Some((palette, live_rect)) = atlas.edition_palette.zip(
            atlas
                .sprites
                .get(crate::title_edition::LIVE_SPRITE)
                .copied(),
        ) else {
            draw_static_edition(atlas, batch, rect);
            return;
        };
        let mut state = self.edition_3d.borrow_mut();
        let now = std::time::Instant::now();
        let raw_dt = state
            .last_frame
            .replace(now)
            .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32());
        if raw_dt > 0.5 {
            // Returning from another screen or pause forces a fresh live upload
            // without counting away-time toward the main-screen idle ramp.
            state.uploaded = None;
        } else {
            state.main_secs += raw_dt;
        }
        let dt = raw_dt.min(0.1);
        let mode = self.title_banner_mode.get();
        let strength = if mode.tilt() {
            crate::title_edition::reactivity(state.main_secs)
        } else {
            0.0
        };
        let rust = if mode.oxidation() {
            crate::title_edition::oxidation(state.main_secs)
        } else {
            0.0
        };
        let cx = rect[0] + rect[2] * 0.5;
        let cy = rect[1] + rect[3] * 0.5;
        let nx = ((cursor.0 - cx) / (w * 0.5).max(1.0)).clamp(-1.0, 1.0);
        let ny = ((cursor.1 - cy) / (h * 0.5).max(1.0)).clamp(-1.0, 1.0);
        let target_yaw = nx * crate::title_edition::MAX_YAW_DEG * strength;
        let target_pitch = ny * crate::title_edition::MAX_PITCH_DEG * strength;
        if dt > 0.0 {
            let alpha = 1.0 - (-dt * 8.0).exp();
            state.yaw_deg += (target_yaw - state.yaw_deg) * alpha;
            state.pitch_deg += (target_pitch - state.pitch_deg) * alpha;
        }
        if strength == 0.0 && state.yaw_deg.abs() < 0.002 && state.pitch_deg.abs() < 0.002 {
            state.yaw_deg = 0.0;
            state.pitch_deg = 0.0;
        }
        if state.yaw_deg.abs() < 0.002 && state.pitch_deg.abs() < 0.002 && rust <= 0.0 {
            draw_static_edition(atlas, batch, rect);
            return;
        }
        let epoch = crate::title_edition::live_upload_epoch();
        let tex_stale = state
            .rust_texture
            .as_ref()
            .is_none_or(|(rev, _)| *rev != atlas.revision);
        if rust > 0.0 && tex_stale {
            let seed = state.rust_seed;
            state.rust_texture = Some((
                atlas.revision,
                crate::title_edition::RustTexture::generate(palette, seed),
            ));
        }
        let needs_upload = match state.uploaded {
            None => true,
            Some((rev, prev_epoch, _, _, _)) if rev != atlas.revision || prev_epoch != epoch => {
                true
            }
            Some((_, _, _, _, prev_rust)) if rust >= 1.0 && prev_rust < 1.0 => true,
            Some((_, _, prev_yaw, prev_pitch, prev_rust)) => {
                let changed = (prev_yaw - state.yaw_deg).abs() > 0.008
                    || (prev_pitch - state.pitch_deg).abs() > 0.008
                    || (prev_rust - rust).abs() > 0.005;
                changed
                    && state
                        .last_upload
                        .is_none_or(|t| now.saturating_duration_since(t) >= LIVE_UPLOAD_INTERVAL)
            }
        };
        if needs_upload {
            let (yaw, pitch) = (state.yaw_deg, state.pitch_deg);
            let state_ref = &mut *state;
            let tex = (rust > 0.0)
                .then(|| state_ref.rust_texture.as_ref().map(|(_, t)| t))
                .flatten();
            let rgba = crate::title_edition::render_live_pose_oxidized(
                palette,
                yaw,
                pitch,
                rust,
                tex,
                &mut state_ref.scratch,
            );
            batch.patches.push(crate::font::Patch {
                x: (live_rect.u0 * atlas.width as f32).round() as u32,
                y: (live_rect.v0 * atlas.height as f32).round() as u32,
                width: crate::title_edition::LIVE_WIDTH as u32,
                height: crate::title_edition::LIVE_HEIGHT as u32,
                rgba,
            });
            state.uploaded = Some((atlas.revision, epoch, yaw, pitch, rust));
            state.last_upload = Some(now);
        }
        // Atlas texels are 4x GUI px; shifting by -LIVE_PAD/4 keeps neutral aligned with SPRITE.
        let pad_gui = crate::title_edition::LIVE_PAD as f32 / 4.0;
        batch.sprite_scaled(
            atlas,
            crate::title_edition::LIVE_SPRITE,
            rect[0] - pad_gui,
            rect[1] - pad_gui,
            crate::title_edition::LIVE_WIDTH as f32 / 4.0,
            crate::title_edition::LIVE_HEIGHT as f32 / 4.0,
            u32::MAX,
        );
    }
}
