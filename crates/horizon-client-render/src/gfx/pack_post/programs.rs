//! Layout of pack programs in build order. The same builder handles geometry and full-screen
//! passes: stage-local sampler releases and image usage carry across program boundaries.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

use horizon_shaders::{BUFFERS, BufferSize, Group, ModPostProgram, Post, PostProgram};

use super::{
    ColorLayout, Entities, ExtraPipeline, Geometry, ModDepths, Pass, Pipeline, Refused, Resources,
    ShadowLayout, Sky, Source, World, build_compute, build_pass, flip_carry, holds_floats,
    image_buffers, mod_bindings,
};
use crate::gfx::pack_entities::{self, PROGRAMS, PackEntities};
use crate::gfx::pack_hand::PackHand;
use crate::gfx::{mod_pipelines, pack_lines, pack_sky::PackSky, pack_textures};

/// Shared with `flip_carry` so a skipped program's flips count before the next program binds.
pub(super) struct BufferUsage {
    pub used: Cell<u16>,
    pub doubled: Cell<u16>,
    pub shadow_doubled: Cell<u16>,
}

impl BufferUsage {
    pub fn new(pre_flips: u16) -> Self {
        Self {
            used: Cell::new(1),
            // Only buffers written on the alt side or flipped get a B texture.
            doubled: Cell::new(pre_flips),
            shadow_doubled: Cell::new(0),
        }
    }
}

#[derive(Default)]
pub(super) struct ImageUsage {
    // Geometry and compute can observe a buffer before the first fullscreen overwrite.
    pub geometry_or_compute: u16,
    pub storage: u16,
    pub copied: u16,
    pub image_copied: u64,
    pub snapshotted: u64,
}

/// Entity shaders and their timing in `pack_entities` slot order, before and after GPU refusals.
pub(super) struct EntitySlots<T> {
    passes: [Option<T>; PROGRAMS],
    shadow: [Option<T>; 2],
    late: [bool; PROGRAMS],
    only: (bool, bool),
}

impl EntitySlots<PostProgram> {
    pub fn take(post: &mut Post) -> Self {
        Self {
            passes: [
                post.entities.take(),
                post.block.take(),
                post.entities_translucent.take(),
                post.particles.take(),
                post.damaged_block.take(),
                post.beacon_beam.take(),
                post.block_translucent.take(),
                post.particles_translucent.take(),
            ],
            late: [
                false,
                false,
                post.translucent_late,
                post.particles_late,
                false,
                true,
                post.translucent_late,
                true,
            ],
            only: (post.shadow_only_player, post.shadow_only_lit_blocks),
            shadow: [post.shadow_entities.take(), post.shadow_block.take()],
        }
    }

    pub fn vertices(&self, builder: &ProgramBuilder<'_>) -> Option<PackEntities> {
        self.passes
            .iter()
            .chain(&self.shadow)
            .any(Option::is_some)
            .then(|| PackEntities::new(builder.device, builder.draws))
    }
}

impl EntitySlots<Pass> {
    pub fn with_vertices(self, vertices: Option<PackEntities>) -> Option<Entities> {
        vertices
            .filter(|_| self.passes.iter().chain(&self.shadow).any(Option::is_some))
            .map(|geometry| Entities {
                geometry,
                passes: self.passes,
                late: self.late,
                shadow: self.shadow,
                only: self.only,
            })
    }
}

pub(super) struct Chains {
    pub passes: Vec<Pass>,
    pub shadow_comp: Vec<Pass>,
    pub mod_passes: Vec<mod_bindings::ModPass>,
    pub bound_mod_slots: Vec<usize>,
    pub image_usage: ImageUsage,
}

pub(super) struct ProgramBuilder<'a> {
    pub device: &'a wgpu::Device,
    pub screen: wgpu::TextureFormat,
    pub pack: &'a Resources<'a>,
    pub colors: &'a ColorLayout,
    pub shadow: &'a ShadowLayout,
    pub sizes: &'a [Option<BufferSize>; BUFFERS],
    pub custom_names: &'a [(String, String)],
    pub draws: &'a wgpu::BindGroupLayout,
    pub cancel: &'a AtomicBool,
    pub notes: &'a mut Vec<String>,
    pub buffers: &'a BufferUsage,
    pub images: ImageUsage,
    pub extra: ExtraPipeline,
}

impl ProgramBuilder<'_> {
    fn build(&mut self, mut p: PostProgram, geometry: Option<&Geometry<'_>>) -> Option<Pass> {
        // Not wanted any more: the rest is skipped and the build refused below.
        if self.cancel.load(Ordering::Relaxed) {
            return None;
        }
        let in_shadow = p.group.shadow();
        let mut compute = std::mem::take(&mut p.compute);
        if !self.pack.gpu.compute {
            compute.clear();
            p.program.as_ref()?;
        }
        let group = p.group;
        let pack = self.pack;
        let formats = if in_shadow {
            &self.shadow.space
        } else {
            &self.colors.formats
        };
        let stage = pack_textures::stage(group);
        if pack.released.get().0 != stage {
            pack.released.set((stage, 0));
        }
        let mut computes: Vec<Pass> = compute
            .into_iter()
            .filter_map(|(name, c)| {
                build_compute(
                    self.device,
                    name,
                    group,
                    c,
                    formats,
                    self.shadow.formats.as_ref(),
                    self.notes,
                    self.custom_names,
                    pack,
                )
            })
            .collect();
        let mut pass = if p.program.is_none() {
            // Compute stages only: the last is the pass, the others run before it.
            let mut last = computes.pop()?;
            last.compute = computes;
            computes = Vec::new();
            last
        } else {
            build_pass(
                self.device,
                p,
                formats,
                self.shadow.formats.as_ref(),
                self.screen,
                self.notes,
                geometry,
                self.custom_names,
                self.draws,
                pack,
                self.extra,
            )?
        };
        pass.compute.append(&mut computes);
        if !self.compatible_sizes(group, &pass) {
            self.notes.push(format!(
                "{}: writes buffers of different sizes (size.buffer); skipped",
                pass.name
            ));
            return None;
        }
        self.record(&pass, geometry);
        Some(pass)
    }

    fn compatible_sizes(&self, group: Group, pass: &Pass) -> bool {
        // A pass's attachments share a size: the depth buffer's, for the passes that draw
        // the world.
        let size = |b: usize| self.sizes[b].unwrap_or(BufferSize::Relative([1.0; 2]));
        let depth = matches!(group, Group::Gbuffers | Group::Translucent);
        let mut written = pass.writes.iter().map(|w| size(w.1));
        let first = if depth {
            Some(BufferSize::Relative([1.0; 2]))
        } else {
            written.next()
        };
        // Sizes of one kind that differ never meet. A size relative to the render size and
        // one in pixels can: the pass then draws while they resolve to one size
        // (`PackPost::sizes_differ`). Iris 1.11.7 drew a composite program writing
        // colortex2 at `0.25 0.25` and colortex3 at `320 180` at 1280×720 (#10454).
        let apart = |s: BufferSize| {
            first.is_some_and(|f| {
                f != s && (depth || std::mem::discriminant(&f) == std::mem::discriminant(&s))
            })
        };
        group.shadow() || group == Group::Final || !written.any(apart)
    }

    fn record(&mut self, pass: &Pass, geometry: Option<&Geometry<'_>>) {
        let BufferUsage {
            used,
            doubled,
            shadow_doubled,
        } = self.buffers;
        let in_shadow = pass.group.shadow();
        // Composite-style programs draw into the "alt" side of what they write; gbuffers,
        // shadow and `final` programs write in place, compute programs through images.
        let alt = if geometry.is_none()
            && pass.group != Group::Final
            && matches!(pass.pipeline, Pipeline::Render(_))
        {
            pass.written
        } else {
            0
        };
        if in_shadow {
            shadow_doubled.set(shadow_doubled.get() | alt);
        } else {
            doubled.set(doubled.get() | alt);
        }
        for p in std::iter::once(pass).chain(&pass.compute) {
            let (stage, flipped) = self.pack.released.get();
            self.pack.released.set((stage, flipped | p.flip));
            if in_shadow {
                shadow_doubled.set(shadow_doubled.get() | p.flip);
            } else {
                used.set(used.get() | p.reads | p.written | p.flip);
                doubled.set(doubled.get() | p.flip);
                if geometry.is_some() || matches!(p.pipeline, Pipeline::Compute { .. }) {
                    self.images.geometry_or_compute |= p.reads | p.written;
                }
            }
            self.images.storage |= image_buffers(&p.images);
            self.images.image_copied |= p.image_copies;
            self.images.snapshotted |= p.snapshots;
            self.images.copied |= p.copies;
        }
    }

    pub fn geometry(
        &mut self,
        program: Option<PostProgram>,
        geometry: Option<&Geometry<'_>>,
    ) -> Option<Pass> {
        let (p, g) = program.zip(geometry)?;
        self.build(p, Some(g))
    }

    /// If only the plain variant works, reword the refusal of the preferred variant in place.
    pub fn shadow_variant(
        &mut self,
        program: Option<PostProgram>,
        plain: &mut Option<PostProgram>,
        geometry: Option<&Geometry<'_>>,
        fallback: &str,
    ) -> Option<Pass> {
        let start = self.notes.len();
        let preferred = self.geometry(program, geometry);
        let end = self.notes.len();
        let plain = preferred.is_none().then(|| plain.take()).flatten();
        let name = plain.as_ref().map(|p| p.name.clone());
        let pass = preferred.or_else(|| self.geometry(plain, geometry));
        if pass.is_some()
            && let Some(name) = name
        {
            let skipped = format!("{name}: skipped: ");
            if let Some(n) = self.notes[start..end]
                .iter_mut()
                .rev()
                .find(|n| n.starts_with(&skipped))
            {
                *n = format!("{name}: {fallback} ({})", &n[skipped.len()..]);
            }
        }
        pass
    }

    pub fn sky(
        &mut self,
        basic: Option<PostProgram>,
        textured: Option<PostProgram>,
        world: &World<'_>,
    ) -> Option<Sky> {
        let sky = (basic.is_some() || textured.is_some()).then(|| {
            let geometry = PackSky::new(self.device);
            let disc = Geometry {
                buffers: &PackSky::buffers(),
                table: Some(&geometry.layout),
                depth_write: false,
                atlas: None,
                material_maps: false,
                ids: None,
                cull: false,
            };
            let basic = basic.and_then(|p| self.build(p, Some(&disc)));
            let celestial = Geometry {
                buffers: &PackSky::celestial_buffers(),
                table: None,
                depth_write: false,
                atlas: world.celestial.clone(),
                material_maps: false,
                ids: None,
                cull: false,
            };
            let textured = textured.and_then(|p| self.build(p, Some(&celestial)));
            Sky {
                geometry,
                basic,
                textured,
            }
        });
        sky.filter(|s| s.basic.is_some() || s.textured.is_some())
    }

    pub fn entities(
        &mut self,
        slots: EntitySlots<PostProgram>,
        entity_geometry: Option<&Geometry<'_>>,
    ) -> EntitySlots<Pass> {
        let EntitySlots {
            passes: programs,
            shadow: shadow_programs,
            mut late,
            only,
        } = slots;
        let mut kind = 0;
        let entity_passes = programs.map(|p| {
            // The entity program draws the boats, and their water patches (`Draw::water_mask`);
            // the beam program the beams' cores, and their glow (`Draw::no_depth_write`); the
            // block program block entities, and banner patterns after them.
            self.extra = match kind {
                pack_entities::ENTITY => ExtraPipeline::WaterMask,
                pack_entities::BLOCK => ExtraPipeline::TranslucentPart,
                pack_entities::BEAM => ExtraPipeline::NoDepthWrite,
                _ => ExtraPipeline::None,
            };
            kind += 1;
            p.zip(entity_geometry).and_then(|(p, g)| {
                if p.name == "gbuffers_damagedblock" {
                    let decal = Geometry {
                        buffers: g.buffers,
                        table: g.table,
                        depth_write: false,
                        atlas: g.atlas.clone(),
                        material_maps: g.material_maps,
                        ids: g.ids,
                        cull: false,
                    };
                    paged(self.build(p, Some(&decal)))
                } else {
                    paged(self.build(p, Some(g)))
                }
            })
        });
        // Translation alone is insufficient: a refused GPU pipeline must retain the
        // legacy single particle pass and its timing as well as its geometry grouping.
        if entity_passes[pack_entities::PARTICLE_TRANSLUCENT].is_some() {
            late[pack_entities::PARTICLE] = false;
        }
        self.extra = ExtraPipeline::None;
        let shadow_entities = shadow_programs.map(|p| {
            p.zip(entity_geometry)
                .and_then(|(p, g)| paged(self.build(p, Some(g))))
        });
        EntitySlots {
            passes: entity_passes,
            shadow: shadow_entities,
            late,
            only,
        }
    }

    pub fn hands(
        &mut self,
        hand: Option<PostProgram>,
        hand_water: Option<PostProgram>,
        world: &World<'_>,
        entity_buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
    ) -> (Option<(Pass, PackHand)>, Option<Pass>) {
        let hand_geometry = world.hand.then(|| PackHand::new(self.device, self.draws));
        let mut build = |p, geometry: &PackHand| {
            let g = Geometry::entity(entity_buffers, &geometry.layout, world);
            paged(self.build(p, Some(&g)))
        };
        let hand = hand
            .zip(hand_geometry)
            .and_then(|(p, geometry)| build(p, &geometry).map(|pass| (pass, geometry)));
        // Translucent held items, drawn from the hand's own buffer.
        let hand_water = hand_water.and_then(|p| build(p, &hand.as_ref()?.1));
        (hand, hand_water)
    }

    pub fn lines(&mut self, program: Option<PostProgram>) -> Option<Pass> {
        let line_buffers = [Some(pack_lines::layout())];
        let line_geometry = Geometry {
            buffers: &line_buffers,
            table: None,
            depth_write: false,
            atlas: None,
            material_maps: false,
            ids: None,
            cull: false,
        };
        program.and_then(|p| self.build(p, Some(&line_geometry)))
    }

    /// Post programs release textures before mod passes. Screen refusal precedes the shadow
    /// chain; cancellation is only reported after the last program has had a chance to skip.
    pub fn chains(
        mut self,
        programs: Vec<PostProgram>,
        mod_programs: Vec<ModPostProgram>,
        shadow_programs: &mut Vec<PostProgram>,
        world: &World<'_>,
        depths: &mut ModDepths,
    ) -> Result<Chains, Refused> {
        let usage = self.buffers;
        let pack = self.pack;
        let colors = self.colors;
        // Developers' aid: `HORIZON_SHADER_PACK_SKIP=composite,final` leaves programs out.
        let skip = std::env::var("HORIZON_SHADER_PACK_SKIP").unwrap_or_default();
        let passes = flip_carry::build_passes(
            programs,
            &skip,
            &usage.used,
            &usage.doubled,
            &pack.released,
            |p| self.build(p, None),
        );
        let (mod_passes, bound_mod_slots) = self.mods(mod_programs, world, depths);
        // The screen gets colortex0 through `final`, or else through Horizon's copy, which reads
        // floats: an integer colortex0 (`RGBA32UI`...) with no `final` left to draw can't reach
        // it (#9165).
        let shows = flip_carry::shows(&passes);
        if !shows && !holds_floats(colors.formats[0]) {
            return Err(Refused {
                reason: format!(
                    "colortex0 has an integer format ({:?}) and no `final` program draws it to \
                     the screen",
                    colors.formats[0]
                ),
                notes: std::mem::take(self.notes),
            });
        }
        let shadow_comp = flip_carry::build_shadow_passes(
            std::mem::take(shadow_programs),
            &skip,
            &usage.shadow_doubled,
            &pack.released,
            |p| self.build(p, None),
        );
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Refused::cancelled(std::mem::take(self.notes)));
        }
        Ok(Chains {
            passes,
            shadow_comp,
            mod_passes,
            bound_mod_slots,
            image_usage: self.images,
        })
    }

    fn mods(
        &mut self,
        programs: impl IntoIterator<Item = ModPostProgram>,
        world: &World<'_>,
        depths: &mut ModDepths,
    ) -> (Vec<mod_bindings::ModPass>, Vec<usize>) {
        let mod_vertex_attrs = wgpu::vertex_attr_array![0=>Float32x3, 1=>Float32x2, 2=>Unorm8x4];
        let mod_vertex_buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<mod_pipelines::PipelineVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &mod_vertex_attrs,
        })];
        let mut mod_passes = Vec::new();
        for mp in programs {
            // Shadow maps and frame-sized auxiliary depths have different extents.
            if mp.slot == horizon_shaders::ModPassSlot::Shadow
                && (self.shadow.formats.is_none() || mp.depth_target_id.is_some())
            {
                continue;
            }
            self.extra = ExtraPipeline::Mod {
                through_walls: mp.through_walls,
                bias: mp
                    .depth_bias
                    .map(|bias| mod_pipelines::DepthConvention::Pack.bias(bias)),
            };
            let aux_depth = mp.depth_target_id.as_deref().map(|id| depths.index(id));
            let geom = Geometry {
                buffers: &mod_vertex_buffers,
                table: None,
                depth_write: mp.write_depth,
                atlas: world.celestial.clone(),
                material_maps: false,
                ids: None,
                cull: false,
            };
            if let Some(pass) = self.build(mp.program, Some(&geom)) {
                if let Some(idx) = aux_depth
                    && pass
                        .samplers
                        .iter()
                        .any(|s| s.source == Source::ModDepth(idx))
                {
                    log::warn!("{}: mod program samples its own depth attachment", mp.id);
                    continue;
                }
                mod_passes.push(mod_bindings::ModPass {
                    pipeline_slot: mp.pipeline_slot,
                    slot: mp.slot,
                    pass,
                    aux_depth,
                });
            }
        }
        let mut bound_mod_slots: Vec<usize> = mod_passes.iter().map(|m| m.pipeline_slot).collect();
        bound_mod_slots.sort_unstable();
        bound_mod_slots.dedup();
        (mod_passes, bound_mod_slots)
    }
}

/// Programs drawing the shared atlas's geometry read its paged maps (`pack_entities::inputs`).
fn paged(pass: Option<Pass>) -> Option<Pass> {
    pass.map(|mut pass| {
        pass.paged = true;
        pass
    })
}
