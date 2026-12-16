//! Retained, pre-laid-out world text meshes for repeated mod draws.
use super::Game;
use glam::DVec3;
use horizon_client::{
    hud::{GuiScale, HudBatch, HudVertex},
    text::Text,
    world_geometry::WorldGeometry,
    world_primitives::text_unit,
};
use mod_api::__private::game::Fields;
use mod_api::{
    DrawError, PreparedWorldTextBounds, PreparedWorldTextError, PreparedWorldTextRef,
    WorldTextPlacement,
};

/// Maximum retained world text lines per mod.
const MAX_LINES_PER_MOD: usize = 1_024;
/// Maximum cached glyph/background quads across all retained lines of one mod.
const MAX_QUADS_PER_MOD: usize = 65_536;
/// Options.getBackgroundOpacity(0.25) black, as ARGB.color, matching `name_tag_quads`.
const BACKGROUND: u32 = 0x3F00_0000;
/// Standard single-line height in font pixels.
const LINE_HEIGHT: f32 = 9.0;

type TextEpoch = (u64, u64, u64);

struct PreparedWorldTextEntry {
    generation: u64,
    owner: Option<&'static str>,
    epoch: TextEpoch,
    behind: usize,
    vertices: Vec<HudVertex>,
    bounds: PreparedWorldTextBounds,
}

#[derive(Default)]
pub(super) struct PreparedWorldTextStorage {
    entries: Vec<Option<PreparedWorldTextEntry>>,
}

impl PreparedWorldTextStorage {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(super) fn retire_disabled(&mut self, disabled: &std::collections::BTreeSet<String>) {
        for slot in &mut self.entries {
            if slot
                .as_ref()
                .is_some_and(|e| e.owner.is_some_and(|id| disabled.contains(id)))
            {
                *slot = None;
            }
        }
    }

    fn purge_stale_epoch(&mut self, epoch: TextEpoch) {
        for slot in &mut self.entries {
            if slot.as_ref().is_some_and(|e| e.epoch != epoch) {
                *slot = None;
            }
        }
    }

    fn get(
        &self,
        handle: PreparedWorldTextRef,
        epoch: TextEpoch,
    ) -> Result<&PreparedWorldTextEntry, PreparedWorldTextError> {
        let fields = handle.fields();
        self.entries
            .get(fields.slot as usize)
            .and_then(Option::as_ref)
            .filter(|e| {
                e.owner == mod_api::content::crash::current_native_mod()
                    && e.generation == fields.generation
                    && e.epoch == epoch
            })
            .ok_or(PreparedWorldTextError::Stale)
    }

    fn destroy(
        &mut self,
        handle: PreparedWorldTextRef,
        epoch: TextEpoch,
    ) -> Result<(), PreparedWorldTextError> {
        let fields = handle.fields();
        let slot = self
            .entries
            .get_mut(fields.slot as usize)
            .ok_or(PreparedWorldTextError::Stale)?;
        let valid = slot.as_ref().is_some_and(|e| {
            e.owner == mod_api::content::crash::current_native_mod()
                && e.generation == fields.generation
                && e.epoch == epoch
        });
        if !valid {
            return Err(PreparedWorldTextError::Stale);
        }
        *slot = None;
        Ok(())
    }
}

fn compute_bounds(width: f32, vertices: &[HudVertex]) -> PreparedWorldTextBounds {
    let quads = (vertices.len() / 6) as u32;
    if vertices.is_empty() {
        return PreparedWorldTextBounds::new(width, LINE_HEIGHT, [0.0, 0.0], [0.0, 0.0], 0);
    }
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for v in vertices {
        min_x = min_x.min(v.pos[0]);
        min_y = min_y.min(v.pos[1]);
        max_x = max_x.max(v.pos[0]);
        max_y = max_y.max(v.pos[1]);
    }
    PreparedWorldTextBounds::new(width, LINE_HEIGHT, [min_x, min_y], [max_x, max_y], quads)
}

impl Game<'_> {
    fn prepared_world_text_epoch(&self) -> TextEpoch {
        (
            self.gui.atlas.revision,
            self.gui.atlas.font.epoch(),
            horizon_client::lang::generation(),
        )
    }

    pub(super) fn prepare_world_text(
        &self,
        text: &str,
        color: u32,
        background: bool,
    ) -> Result<PreparedWorldTextRef, PreparedWorldTextError> {
        let epoch = self.prepared_world_text_epoch();
        let owner = mod_api::content::crash::current_native_mod();
        let mut storage = self.prepared_world_texts.borrow_mut();
        storage.purge_stale_epoch(epoch);

        let mut mod_lines = 0usize;
        let mut mod_quads = 0usize;
        for entry in storage.entries.iter().flatten() {
            if entry.owner == owner {
                mod_lines += 1;
                mod_quads += entry.bounds.quads as usize;
            }
        }
        // Bound transient shaping work even for strings that produce no visible glyphs.
        if mod_lines >= MAX_LINES_PER_MOD || text.len() > MAX_QUADS_PER_MOD * 4 {
            return Err(PreparedWorldTextError::CapacityExceeded);
        }

        let styled = Text::colored(text, color & 0xFF_FFFF);
        let y0 = if styled.eq_plain("deadmau5") {
            -10.0
        } else {
            0.0
        };
        let width = self.gui.atlas.font.width_text(&styled);
        let mut batch = HudBatch::new(
            [1, 1],
            GuiScale {
                requested: 1,
                unicode: false,
            },
        );
        let text_alpha = color >> 24;
        let behind = batch.name_tag(
            &self.gui.atlas,
            &styled,
            y0,
            text_alpha << 24 | 0xFF_FFFF,
            if background { BACKGROUND } else { 0 },
        );
        // Glyphs new to the atlas upload with this frame (`Game::text_patches`), accepted or not:
        // the glyph cache already counts them as uploaded.
        self.text_patches.borrow_mut().extend(batch.patches);

        let bounds = compute_bounds(width, &batch.vertices);
        if mod_quads + bounds.quads as usize > MAX_QUADS_PER_MOD {
            return Err(PreparedWorldTextError::CapacityExceeded);
        }

        // Split-screen games have independent slot arrays but share native mod state.
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let generation = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("prepared world text generation exhausted");
        let entry = PreparedWorldTextEntry {
            generation,
            owner,
            epoch,
            behind,
            vertices: batch.vertices,
            bounds,
        };
        let index = storage
            .entries
            .iter()
            .position(Option::is_none)
            .unwrap_or(storage.entries.len());
        let handle = mod_api::__private::built::prepared_world_text_ref(generation, index as u32);
        if index == storage.entries.len() {
            storage.entries.push(Some(entry));
        } else {
            storage.entries[index] = Some(entry);
        }
        Ok(handle)
    }

    pub(super) fn prepared_world_text_bounds(
        &self,
        handle: PreparedWorldTextRef,
    ) -> Result<PreparedWorldTextBounds, PreparedWorldTextError> {
        let epoch = self.prepared_world_text_epoch();
        let storage = self.prepared_world_texts.borrow();
        Ok(storage.get(handle, epoch)?.bounds)
    }

    pub(super) fn destroy_prepared_world_text(
        &self,
        handle: PreparedWorldTextRef,
    ) -> Result<(), PreparedWorldTextError> {
        let epoch = self.prepared_world_text_epoch();
        self.prepared_world_texts
            .borrow_mut()
            .destroy(handle, epoch)
    }

    pub(super) fn native_world_draw_prepared_text(
        &self,
        draw: &mut WorldGeometry,
        handle: PreparedWorldTextRef,
        placement: &WorldTextPlacement,
    ) -> Result<(), PreparedWorldTextError> {
        let epoch = self.prepared_world_text_epoch();
        let storage = self.prepared_world_texts.borrow();
        let entry = storage.get(handle, epoch)?;

        let offset = DVec3::from(placement.at) - DVec3::from(draw.camera());
        if !offset.is_finite() || !offset.as_vec3().is_finite() || !placement.scale.is_finite() {
            return Err(PreparedWorldTextError::Draw(DrawError::NonFinite));
        }
        if placement.scale <= 0.0 {
            return Err(PreparedWorldTextError::Draw(DrawError::InvalidWidth));
        }
        let unit = text_unit(
            placement.scale,
            placement.scale_with_distance,
            offset.length(),
        );
        if !unit.is_finite() {
            return Err(PreparedWorldTextError::Draw(DrawError::NonFinite));
        }

        let mut quads = Vec::with_capacity(entry.bounds.quads as usize * 4);
        self.project_name_tag_quads(
            offset,
            f64::from(unit * 4.5),
            unit,
            &entry.vertices,
            entry.behind,
            &mut quads,
        );
        draw.atlas_quads(placement.depth, &quads)
            .map_err(PreparedWorldTextError::Draw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;
    use mod_api::{WorldDepth, WorldDrawContext, WorldText};

    #[test]
    fn storage_lifecycle_enforces_epoch_owner_and_retirement() {
        let mut storage = PreparedWorldTextStorage::default();
        let epoch1 = (1, 1, 1);
        let epoch2 = (2, 1, 1);
        let bounds = PreparedWorldTextBounds::new(24.0, 9.0, [-12.0, 0.0], [12.0, 9.0], 4);

        storage.entries.push(Some(PreparedWorldTextEntry {
            generation: 1,
            owner: None,
            epoch: epoch1,
            behind: 0,
            vertices: Vec::new(),
            bounds,
        }));
        let handle = mod_api::__private::built::prepared_world_text_ref(1, 0);

        assert_eq!(storage.get(handle, epoch1).unwrap().bounds, bounds);
        assert_eq!(
            storage.get(handle, epoch2).err(),
            Some(PreparedWorldTextError::Stale)
        );
        // Destroy fails when epoch already changed.
        assert_eq!(
            storage.destroy(handle, epoch2),
            Err(PreparedWorldTextError::Stale)
        );
        // Destroy succeeds at matching epoch, and cannot be repeated.
        assert_eq!(storage.destroy(handle, epoch1), Ok(()));
        assert_eq!(
            storage.destroy(handle, epoch1),
            Err(PreparedWorldTextError::Stale)
        );
        assert_eq!(
            storage.get(handle, epoch1).err(),
            Some(PreparedWorldTextError::Stale)
        );
    }

    #[test]
    fn storage_retire_disabled_drops_only_disabled_mod_entries() {
        let mut storage = PreparedWorldTextStorage::default();
        let epoch = (1, 1, 1);
        let bounds = PreparedWorldTextBounds::new(10.0, 9.0, [-5.0, 0.0], [5.0, 9.0], 1);
        storage.entries.push(Some(PreparedWorldTextEntry {
            generation: 1,
            owner: Some("alpha"),
            epoch,
            behind: 0,
            vertices: Vec::new(),
            bounds,
        }));
        storage.entries.push(Some(PreparedWorldTextEntry {
            generation: 2,
            owner: Some("beta"),
            epoch,
            behind: 0,
            vertices: Vec::new(),
            bounds,
        }));

        let disabled = std::collections::BTreeSet::from(["alpha".to_owned()]);
        storage.retire_disabled(&disabled);
        assert!(storage.entries[0].is_none());
        assert!(storage.entries[1].is_some());
    }

    #[test]
    fn compute_bounds_tracks_empty_and_non_empty_quads() {
        assert_eq!(
            compute_bounds(0.0, &[]),
            PreparedWorldTextBounds::new(0.0, 9.0, [0.0, 0.0], [0.0, 0.0], 0)
        );
        let v = |x, y| HudVertex {
            pos: [x, y],
            uv: [0.0, 0.0],
            color: 0xFFFF_FFFF,
            depth: 0.0,
            glint_uv: [0.0, 0.0],
            cit_tint: u32::MAX,
            text: 1,
        };
        let verts = [
            v(-10.0, -1.0),
            v(-10.0, 9.0),
            v(11.0, 9.0),
            v(-10.0, -1.0),
            v(11.0, 9.0),
            v(11.0, -1.0),
        ];
        assert_eq!(
            compute_bounds(20.0, &verts),
            PreparedWorldTextBounds::new(20.0, 9.0, [-10.0, -1.0], [11.0, 9.0], 1)
        );
    }

    /// Prepared world text emits the exact same quads and vertex data as immediate `WorldText`,
    /// reports matching bounds, and invalidates cleanly on destroy and resource/font reload.
    #[test]
    #[ignore = "daily"]
    fn prepared_world_text_matches_immediate_quads_bounds_and_invalidation() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let at = [2.5, 64.0, 5.0];
            let cases = [
                WorldText::new(at, "Home", 0xFFFF_FFFF, WorldDepth::ThroughWalls),
                WorldText::new(at, "Waypoint", 0xC080_E0FF, WorldDepth::Tested)
                    .scale(1.5)
                    .background(),
                WorldText::new(
                    [0.0, 70.0, 20.0],
                    "Far Label",
                    0xFFAA_BBCC,
                    WorldDepth::Tested,
                )
                .scale(2.0)
                .scale_with_distance()
                .background(),
                WorldText::new(at, "deadmau5", 0xFFFF_FFFF, WorldDepth::Tested),
                WorldText::new(at, "", 0xFFFF_FFFF, WorldDepth::Tested),
            ];

            fn draw_ctx<'a, 'g>(
                game: &'a Game<'g>,
                surface: &'a mut WorldGeometry,
            ) -> super::super::host::draw::GameWorldDrawContext<'a, 'g> {
                super::super::host::draw::GameWorldDrawContext::new(game, surface)
            }

            for spec in &cases {
                let mut immediate = WorldGeometry::default();
                immediate.reset([1.0, 62.0, -3.0], Mat4::IDENTITY, [0.0; 2]);
                draw_ctx(game, &mut immediate).text(spec).unwrap();

                let handle = game
                    .prepare_world_text(&spec.text, spec.color, spec.background)
                    .unwrap();
                let bounds = handle.bounds(game).unwrap();
                assert_eq!(bounds.quads, immediate.usage().quads);
                let expected_width = game
                    .gui
                    .atlas
                    .font
                    .width_text(&Text::colored(spec.text.as_str(), spec.color & 0xFF_FFFF));
                assert_eq!(bounds.width, expected_width);
                assert_eq!(bounds.height, 9.0);
                if bounds.quads > 0 {
                    assert!(bounds.min[0] <= bounds.max[0]);
                    assert!(bounds.min[1] <= bounds.max[1]);
                }

                let mut prepared = WorldGeometry::default();
                prepared.reset([1.0, 62.0, -3.0], Mat4::IDENTITY, [0.0; 2]);
                draw_ctx(game, &mut prepared)
                    .prepared_text(handle, &spec.placement())
                    .unwrap();

                assert_eq!(prepared.usage(), immediate.usage());
                assert_eq!(
                    bytemuck::cast_slice::<horizon_client::mesher::Vertex, u8>(
                        prepared.batch().quads
                    ),
                    bytemuck::cast_slice::<horizon_client::mesher::Vertex, u8>(
                        immediate.batch().quads
                    )
                );
                assert_eq!(
                    bytemuck::cast_slice::<horizon_client::mesher::Vertex, u8>(
                        prepared.batch().quads_through
                    ),
                    bytemuck::cast_slice::<horizon_client::mesher::Vertex, u8>(
                        immediate.batch().quads_through
                    )
                );

                // Reuse the same prepared handle at a second placement in the same view.
                let moved = spec.placement().scale(2.0);
                draw_ctx(game, &mut prepared)
                    .prepared_text(handle, &moved)
                    .unwrap();
                assert_eq!(prepared.usage().quads, immediate.usage().quads * 2);

                // Bad placement leaves the view unchanged.
                let before = prepared.usage();
                assert_eq!(
                    draw_ctx(game, &mut prepared)
                        .prepared_text(handle, &spec.placement().scale(0.0)),
                    Err(PreparedWorldTextError::Draw(DrawError::InvalidWidth))
                );
                assert_eq!(
                    draw_ctx(game, &mut prepared)
                        .prepared_text(handle, &spec.placement().scale(f32::NAN)),
                    Err(PreparedWorldTextError::Draw(DrawError::NonFinite))
                );
                assert_eq!(prepared.usage(), before);

                // Destroy retires the handle cleanly.
                handle.destroy(game).unwrap();
                assert_eq!(handle.bounds(game), Err(PreparedWorldTextError::Stale));
                assert_eq!(handle.destroy(game), Err(PreparedWorldTextError::Stale));
                assert_eq!(
                    draw_ctx(game, &mut prepared).prepared_text(handle, &spec.placement()),
                    Err(PreparedWorldTextError::Stale)
                );
            }

            // Resource reload invalidates live handles and allows preparing fresh ones.
            let handle = game
                .prepare_world_text("Reload me", 0xFFFF_FFFF, true)
                .unwrap();
            game.prepared_world_texts.borrow_mut().clear();
            let mut draw = WorldGeometry::default();
            draw.reset([0.0; 3], Mat4::IDENTITY, [0.0; 2]);
            let mut ctx = super::super::host::draw::GameWorldDrawContext::new(game, &mut draw);
            assert_eq!(
                ctx.prepared_text(handle, &WorldTextPlacement::new(at, WorldDepth::Tested)),
                Err(PreparedWorldTextError::Stale)
            );
            assert_eq!(handle.bounds(game), Err(PreparedWorldTextError::Stale));

            // A fresh handle allocated in the same slot gets a new generation and cannot revive the old handle.
            let fresh = game
                .prepare_world_text("Reload me", 0xFFFF_FFFF, true)
                .unwrap();
            assert_ne!(fresh, handle);
            assert_eq!(handle.bounds(game), Err(PreparedWorldTextError::Stale));
            assert!(fresh.bounds(game).is_ok());
            let original = game.prepared_world_texts.take();
            let guest = game
                .prepare_world_text("Guest", 0xFFFF_FFFF, false)
                .unwrap();
            assert_eq!(fresh.bounds(game), Err(PreparedWorldTextError::Stale));
            game.prepared_world_texts.replace(original);
            assert_eq!(guest.destroy(game), Err(PreparedWorldTextError::Stale));
            fresh.destroy(game).unwrap();

            use horizon_client::lang::{Language, scoped};
            scoped(Language::of("en_us", []), || {
                let line = game
                    .prepare_world_text("Hello", 0xFFFF_FFFF, false)
                    .unwrap();
                assert!(line.bounds(game).is_ok());
                scoped(Language::of("fr_fr", []), || {
                    assert_eq!(line.bounds(game), Err(PreparedWorldTextError::Stale));
                    assert_eq!(
                        draw_ctx(game, &mut draw)
                            .prepared_text(line, &WorldTextPlacement::new(at, WorldDepth::Tested)),
                        Err(PreparedWorldTextError::Stale)
                    );
                });
            });
        });
    }
}
