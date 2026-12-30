//! The sections on the GPU: uploading, fading, compacting and releasing their meshes.

use super::*;

impl Renderer {
    pub fn has_section(&self, key: SectionKey) -> bool {
        self.sections.contains(key)
    }
    /// `LevelRenderer.isSectionCompiledAndVisible`: whether the section
    /// containing block `pos` has been compiled and accepted (including an
    /// empty section) and its fade-in visibility has reached
    /// `CHUNK_VISIBILITY_THRESHOLD` (`0.3`).
    pub fn is_section_compiled_and_visible(&self, pos: [i32; 3], fade_seconds: f32) -> bool {
        let Some(sy) = self.layout.section_index(pos[1]) else {
            return false;
        };
        let key = (pos[0] >> 4, sy as i32, pos[2] >> 4);
        let compiled = self.has_mesh(key);
        let fade_ms = self.chunk_fade_millis(fade_seconds);
        let now = std::time::Instant::now();
        section_fade::section_compiled_and_visible(
            compiled,
            self.section_uploaded.get(&key),
            fade_ms,
            now,
        )
    }
    /// `SectionOcclusionGraph.runUpdates`: the section holding block `pos`, all air in a loaded
    /// chunk, counts as compiled from now on without waiting for its neighbours, unless it was
    /// already. Its own mesh replaces this one as any later mesh would.
    pub fn compile_air_section(&mut self, pos: [i32; 3]) {
        let Some(sy) = self.layout.section_index(pos[1]) else {
            return;
        };
        let key = (pos[0] >> 4, sy as i32, pos[2] >> 4);
        if !self.has_mesh(key) {
            self.upload(key, &SectionMesh::default());
        }
    }
    /// Whether the section at `key` has its mesh (`set_detail`), an empty one too.
    fn has_mesh(&self, key: SectionKey) -> bool {
        self.detail_columns
            .get(&(key.0, key.2))
            .is_some_and(|mask| mask.contains(key.1 as usize))
    }
    /// Bring the cave culling graph up to date for `camera` without waiting:
    /// a search this starts runs on its worker while the frame is prepared,
    /// and `render` takes it if it has finished.
    pub fn start_occlusion(&mut self, camera: DVec3, distance: f32) {
        self.occlusion.update(camera, (distance / 16.0) as i32 + 2);
    }
    /// Whether the camera's current section graph knows this section is
    /// reachable. `None` means the graph cannot safely answer for this camera
    /// or section, so callers should keep the geometry.
    pub fn section_occlusion_visible(
        &self,
        key: SectionKey,
        camera_section: SectionKey,
    ) -> Option<bool> {
        self.occlusion.visible_for_camera(key, camera_section)
    }
    /// Section `key`'s quads in, from `mesh`; whether the section has them now, a section
    /// with no quads counting (there is nothing to draw). False when the arena had no room
    /// for them: the mesh is gone once the game frees it, so the section is remembered here
    /// (`queue_upload_retries`) and meshed again once memory allows.
    pub fn upload(&mut self, key: SectionKey, mesh: &SectionMesh) -> bool {
        if let Some(copies) = &mut self.capture_copies {
            copies.section(key, mesh);
        }
        let facts = MeshFacts::of(mesh);
        let had_upload_time = self.section_uploaded.contains_key(&key);
        let fading = self.before_mesh(key, &facts);
        let mut section = self.upload_mesh(mesh, crate::mesher::UV_STEPS as u16);
        // `before_mesh` stamped a first mesh's upload time; with no room in the arena nothing
        // was uploaded, so the stamp goes: a later upload fades in from its own time, and
        // `is_section_compiled_and_visible` does not read a fade that never began.
        if section.is_none() && !facts.empty && !had_upload_time {
            self.section_uploaded.remove(&key);
        }
        if let Some(s) = section.as_mut().filter(|_| self.ray_looks) {
            s.ray_looks = [&mesh.solid_looks, &mesh.translucent_looks].map(|l| l[..].into());
        }
        if let (Some(mesh_terrain), Some(s)) = (&mut self.mesh_terrain, section.as_ref())
            && s.solid > 0
        {
            mesh_terrain.insert_section_mesh(
                s.page,
                s.solid_base(),
                [key.0, key.1, key.2],
                s.packed,
                &s.sides,
                mesh,
            );
        }
        let drawn = section.is_some() || facts.empty;
        if drawn {
            self.upload_retries.uploaded(key);
        } else {
            let quads = ((mesh.solid.len() + mesh.translucent.len()) / 4) as u32;
            self.upload_retries.refused(key, Instant::now(), quads);
        }
        self.after_mesh(key, &facts, section, fading);
        drawn
    }
    /// Puts the sections whose retry is due (`upload`) back in the mesh queue `dirty`
    /// (`World::dirty_sections`), as an edit puts a changed section there: the game meshes
    /// them again, and the next upload of them finds out whether the arena takes their
    /// quads. How many went back.
    pub fn queue_upload_retries(
        &mut self,
        dirty: &mut crate::world::DirtySections,
        now: Instant,
    ) -> usize {
        self.upload_retries.queue_due(dirty, now)
    }
    /// Section `key`'s new mesh drawn from now on, its quads uploaded (`section`: none when it
    /// has none, or the arena had no room).
    fn after_mesh(
        &mut self,
        key: SectionKey,
        mesh: &MeshFacts,
        section: Option<SectionGpu>,
        fading: Option<Instant>,
    ) {
        self.ray_mark(key);
        let section = section.map(|section| SectionGpu {
            uploaded: self.section_uploaded.get(&key).copied(),
            fading,
            ..section
        });
        // A deferred section's say waits for the graph (`take_reached_sections`).
        if mesh.deferred {
            self.deferred_sections
                .add(key, self.occlusion.search_with_edits());
        } else {
            self.deferred_sections.remove(key);
            self.set_detail(key, section.is_some() || mesh.empty);
        }
        if let Some(mut section) = section {
            let sections = self.layout.sections();
            if let Some(gpu) = &mut self.gpu_culling
                && section.gpu_recorded(key, sections)
            {
                // A fade starts with its section: flagged from the first frame that
                // draws it, once a frame has decided the flags (`mark_fades`).
                if let Some(fade_ms) = gpu.fades.fade_ms {
                    let f = FadeInputs {
                        now: Instant::now(),
                        fade_ms,
                        uploaded: &self.section_uploaded,
                        retiring: &self.lod_retiring,
                    };
                    section.gpu_fading = decide_fade(&section, key, &mut gpu.fades, f);
                }
                section.gpu_id = Some(gpu.records.insert(section.record(key, mesh.bounds)));
            }
            let marked = section.listed(key, sections);
            self.sections
                .insert_marked(key, section, mesh.bounds, marked);
        }
    }
    /// Moves the pages whose larger buffer a worker finished (`arena::Ahead`).
    pub(super) fn grow_arenas_ahead(&mut self) {
        let arenas = [
            Some(&mut self.arena),
            self.translucent_arena.as_mut(),
            Some(&mut self.sorted_indices),
        ];
        for arena in arenas.into_iter().flatten() {
            if arena.ahead_ready() {
                let encoder = self.section_copies.get_or_insert_with(|| {
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("Section uploads"),
                        })
                });
                arena.grow_ahead(&self.device, encoder);
            }
        }
    }
    pub(super) fn upload_mesh(&mut self, mesh: &SectionMesh, uv_steps: u16) -> Option<SectionGpu> {
        let solid = (mesh.solid.len() / 4) as u32;
        let translucent = (mesh.translucent.len() / 4) as u32;
        if solid + translucent == 0 {
            return None;
        }
        let max = solid.max(translucent);
        // A device that would not take the bigger buffer leaves the section undrawn, as
        // one out of video memory does; `render` reports the loss that causes it.
        if max > self.index_quads {
            let quads = max.next_power_of_two();
            self.indices = Self::quad_indices(&self.device, quads)?;
            self.index_quads = quads;
        }
        let pack_sources = self.pack_needs_solid_sources();
        let encoder = self.section_copies.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Section uploads"),
                })
        });
        // The solid quads, and the translucent ones after them unless they have
        // an arena of their own. With video and system memory both full, the
        // section is not drawn. The solid ones in the compact layout where the
        // mesher made it and the passes read it (`packed_quads`).
        // A narrow layout meshed before the renderer left it goes up as vertices. So does a
        // layout without the sources a pack reads (`narrow::source_quads`).
        // One still building draws these sections too: nothing uploads them again for it.
        let pack =
            self.pack_post.as_ref().is_some_and(|p| p.1.is_some()) || self.pack_loading.is_some();
        let narrow_ok = if mesh.packed_far {
            self.far_narrow_quads && !self.terrain_looks
        } else {
            self.narrow_quads
                && (!self.terrain_looks || mesh.narrow_looks.len() == mesh.packed.len())
        };
        let packed = self.packed_quads
            && !mesh.packed.is_empty()
            && solid > 0
            && (!mesh.narrow || narrow_ok)
            && (!pack_sources || mesh.narrow_sourced || mesh.packed_far);
        let solid_slots = if packed {
            mesh.packed.len() as u64
        } else {
            mesh.solid.len() as u64
        };
        // A mesh finished during a pack switch can still lack the new pack's sources.
        let translucent_packed = self.water_records
            && !mesh.translucent_packed.is_empty()
            && (!pack || self.pack_terrain_flat && !mesh.translucent_sources.is_empty());
        let translucent_slots = if translucent_packed {
            mesh.translucent_packed.len() as u64
        } else {
            mesh.translucent.len() as u64
        };
        let split = self.translucent_arena.is_some();
        let main = if split {
            solid_slots
        } else {
            solid_slots + translucent_slots
        };
        let (page, start) = if main > 0 {
            self.arena.alloc(&self.device, encoder, main)?
        } else {
            (0, 0)
        };
        let release_main = |arena: &mut arena::Arena| {
            if main > 0 {
                arena.release(page, start, main);
            }
        };
        let translucent_at = match &mut self.translucent_arena {
            Some(arena) if translucent > 0 => {
                match arena.alloc(&self.device, encoder, translucent_slots) {
                    Some(at) => at,
                    None => {
                        release_main(&mut self.arena);
                        return None;
                    }
                }
            }
            _ => (page, start + solid_slots),
        };
        let sort =
            translucency::SortState::from_quads(mesh.translucent.as_chunks::<4>().0, |v| v.pos);
        let sorted_indices = if needs_sorted_indices(translucent, &sort) {
            let indices =
                self.sorted_indices
                    .alloc(&self.device, encoder, u64::from(translucent) * 6);
            if indices.is_none() {
                release_main(&mut self.arena);
                if let Some(arena) = &mut self.translucent_arena {
                    arena.release(translucent_at.0, translucent_at.1, translucent_slots);
                }
                return None;
            }
            indices
        } else {
            if translucent > 0 {
                share_quads(
                    &mut self.shared_quads,
                    &mut self.sorted_indices,
                    &mut self.section_uploads,
                    &self.device,
                    encoder,
                );
            }
            None
        };
        // Flat draws name the blocks of its ranges by its id: its range in `arena` and,
        // split, its translucent quads' in `translucent_arena` (`flat::TRANSLUCENT_KEYS`).
        let translucent_key = (split && translucent > 0)
            .then(|| (translucent_at.0 + flat::TRANSLUCENT_KEYS, translucent_at.1));
        let flat_id = self.flat.as_mut().and_then(|f| {
            let ranges = [(main > 0).then_some((page, start, main))]
                .into_iter()
                .chain([translucent_key.map(|(key, first)| (key, first, translucent_slots))]);
            let mut id = None;
            for (key, first, vertices) in ranges.flatten() {
                let uploads = &mut self.section_uploads;
                match id {
                    None => id = Some(f.add(&self.device, encoder, uploads, key, first, vertices)),
                    Some(id) => f.place(&self.device, encoder, uploads, id, key, first, vertices),
                }
            }
            id
        });
        let stride = std::mem::size_of::<TerrainVertex>() as u64;
        let attributes = self
            .pack_post
            .as_ref()
            .and_then(|(_, p)| p.as_ref()?.attribute_ids.as_deref());
        if let Some(ids) = attributes {
            debug_assert!(!packed);
            for (arena, (p, first), vertices, sources) in [
                (&self.arena, (page, start), &mesh.solid, &mesh.solid_sources),
                (
                    self.translucent_arena.as_ref().unwrap_or(&self.arena),
                    translucent_at,
                    &mesh.translucent,
                    &mesh.translucent_sources,
                ),
            ] {
                if !vertices.is_empty() {
                    let bytes = vertices.len() as u64 * pack_atlas::Face::STRIDE;
                    self.uploaded_bytes += bytes;
                    self.section_copy_bytes += bytes;
                    pack_atlas::Face::upload(
                        &mut self.section_uploads,
                        encoder,
                        arena.sources(p).expect("attribute page"),
                        first,
                        vertices,
                        sources,
                        ids,
                        uv_steps,
                    );
                }
            }
        } else if solid_slots > 0 {
            // Narrow records carry theirs.
            let solid_sources: &[_] = if packed || !pack {
                &[]
            } else {
                &mesh.solid_sources
            };
            self.arena.write_sources(
                &self.device,
                encoder,
                &mut self.section_uploads,
                page,
                start,
                solid_slots,
                solid_sources,
            );
        }
        if attributes.is_none() && translucent_slots > 0 {
            // The records carry their sources, as narrow ones do.
            let sources: &[_] = if translucent_packed || !pack {
                &[]
            } else {
                &mesh.translucent_sources
            };
            self.translucent_arena
                .as_mut()
                .unwrap_or(&mut self.arena)
                .write_sources(
                    &self.device,
                    encoder,
                    &mut self.section_uploads,
                    translucent_at.0,
                    translucent_at.1,
                    translucent_slots,
                    sources,
                );
        }
        if self.terrain_looks {
            let slots = looks::per_slot;
            let uploads = &mut self.section_uploads;
            let looks = if packed && mesh.narrow {
                &mesh.narrow_looks
            } else {
                &slots(&mesh.solid_looks, packed, solid_slots)
            };
            (self.arena).write_looks(encoder, uploads, page, start, solid_slots, looks);
            let looks = slots(&mesh.translucent_looks, false, translucent_slots);
            let (at_page, at) = translucent_at;
            (self.translucent_arena.as_ref().unwrap_or(&self.arena)).write_looks(
                encoder,
                uploads,
                at_page,
                at,
                translucent_slots,
                &looks,
            );
        }
        let translucent_arena = self.translucent_arena.as_ref().unwrap_or(&self.arena);
        let solid_bytes: &[u8] = if packed {
            bytemuck::cast_slice(&mesh.packed)
        } else {
            bytemuck::cast_slice(&mesh.solid)
        };
        let translucent_bytes: &[u8] = if translucent_packed {
            bytemuck::cast_slice(&mesh.translucent_packed)
        } else {
            bytemuck::cast_slice(&mesh.translucent)
        };
        for (bytes, arena, (part_page, first)) in [
            (solid_bytes, &self.arena, (page, start)),
            (translucent_bytes, translucent_arena, translucent_at),
        ] {
            if !bytes.is_empty() {
                self.uploaded_bytes += bytes.len() as u64;
                self.section_copy_bytes += bytes.len() as u64;
                self.section_uploads.buffer(
                    encoder,
                    arena.buffer(part_page),
                    first * stride,
                    bytes,
                );
            }
        }
        if self.section_copy_bytes >= SECTION_COPY_LIMIT
            && let Some(copies) = self.take_section_copies()
        {
            self.queue.submit([copies]);
        }
        let has_opaque_translucent = mesh.translucent.as_chunks::<4>().0.iter().any(|q| {
            let layer = (q[0].layer & 0x7fff) as usize;
            self.sprite_has_opaque_alpha
                .get(layer)
                .copied()
                .unwrap_or(true)
        });
        let animated_layers =
            collect_animated_layers(mesh, |layer| self.animations.is_animated(layer));
        Some(SectionGpu {
            page,
            start,
            translucent_at,
            translucent_slots,
            translucent_packed,
            solid,
            solid_slots,
            packed,
            packed_far: packed && mesh.packed_far,
            narrow: packed && mesh.narrow,
            sides: if mesh.sides.quads() == solid {
                mesh.sides
            } else {
                Sides::unsorted(solid)
            },
            translucent,
            has_opaque_translucent,
            sort,
            sorted_indices,
            flat_id,
            gpu_id: None,
            gpu_fading: false,
            uploaded: None,
            fading: None,
            leaving: None,
            animated_layers,
            ray_looks: Default::default(),
        })
    }
    /// The section copies recorded since the last submission, closed.
    pub(super) fn take_section_copies(&mut self) -> Option<wgpu::CommandBuffer> {
        let encoder = self.section_copies.take()?;
        self.section_copy_bytes = 0;
        self.section_uploads.finish(&encoder);
        Some(encoder.finish())
    }
    /// Draws `count` section draws from `first` with the arenas and section origins bound
    /// (`draw_sections_from`), through the solid pipelines that read the arena page
    /// themselves (`vs_section`): each page's group is bound as their group 1. `indirect`
    /// holds the list's draws from `base`. Leaves the quad indices bound, as the draws
    /// after it expect.
    pub(super) fn draw_solid_sections(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indirect: &wgpu::Buffer,
        base: u32,
        first: u32,
        count: u32,
    ) {
        self.draw_sections_from(pass, indirect, base, first, count, self.flat.is_some());
    }
    /// Whether `translucent` reads the arena page itself (`vs_section`): its draws then
    /// bind each page's group, as `draw_solid_sections` does.
    pub(super) fn translucent_pulled(&self) -> bool {
        self.flat.is_some()
    }
    pub(super) fn draw_sections_from(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indirect: &wgpu::Buffer,
        base: u32,
        first: u32,
        count: u32,
        pulled: bool,
    ) {
        let lists = SectionLists {
            draws: &self.draws,
            pages: &self.draw_pages,
            arena: &self.arena,
            translucent_arena: self.translucent_arena.as_ref(),
            sorted_indices: &self.sorted_indices,
            indices: &self.indices,
            flat: self.flat.as_ref(),
            multi_draw: self.multi_draw,
            looks: self.look_groups.as_ref(),
        };
        lists.draw(pass, indirect, base, first, count, pulled);
    }
    pub(super) fn release_section(&mut self, key: SectionKey) {
        if let Some(s) = self.sections.remove(key) {
            self.release_mesh(s);
        }
    }
    pub(super) fn release_mesh(&mut self, s: SectionGpu) {
        if let (Some(flat), Some(id)) = (&mut self.flat, s.flat_id) {
            flat.remove(id);
        }
        if let (Some(gpu), Some(id)) = (&mut self.gpu_culling, s.gpu_id) {
            gpu.records.remove(id);
        }
        if let Some(mesh_terrain) = &mut self.mesh_terrain
            && s.solid > 0
        {
            mesh_terrain.store.remove_section(s.page, s.solid_base());
        }
        if let Some((page, start)) = s.sorted_indices {
            self.sorted_indices
                .release(page, start, u64::from(s.translucent) * 6);
        }
        let (main, translucent) = s.vertex_ranges(self.translucent_arena.is_some());
        if let Some((page, start, vertices)) = main {
            self.arena.release(page, start, vertices);
        }
        if let (Some(arena), Some((page, start, vertices))) =
            (&mut self.translucent_arena, translucent)
        {
            arena.release(page, start, vertices);
        }
    }
    /// Reclaims video memory held by partly used section pages: moves meshes
    /// off one page at a time, a few MiB a frame, and `Arena::trim` returns the
    /// page once it is empty. While terrain is loading, compact only when at
    /// least half of the arena is free; after it settles, also reclaim a page
    /// whose ranges fit in the free space elsewhere, or else move a page travel
    /// grew far past its ranges into a new one of their size (#24131). The large
    /// pages of the translucent arena and sorted indices are `shrink_translucent`'s.
    /// Returns what is left of the frame's `COMPACT_BUDGET`.
    pub(super) fn compact_arena(&mut self) -> u64 {
        let mut budget = COMPACT_BUDGET;
        if self.arena.closing().is_none() {
            let now = Instant::now();
            let settled = self.shrink_gate.may_start(now, budget);
            let page = if settled {
                self.arena
                    .sparsest_after_settle()
                    .or_else(|| self.arena.sparsest())
            } else {
                self.arena.sparsest()
            };
            if let Some(page) = page {
                self.arena.close(page);
            } else if settled {
                let meshes = self
                    .sections
                    .values_mut()
                    .chain(self.lods.values_mut().flat_map(|tile| tile.meshes_mut()));
                let split = self.translucent_arena.is_some();
                let part = Part::Section { split };
                let pick = arena::Arena::settled_oversized;
                let shrink = begin_shrink(&mut self.arena, &self.device, meshes, part, None, pick);
                if shrink == Some(false) {
                    // No video memory for the new page: try again later, not every frame.
                    self.shrink_gate.wait(now, SHRINK_RETRY);
                }
            }
        }
        let Some(page) = self.arena.closing() else {
            return budget;
        };
        let encoder = self.section_copies.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Section uploads"),
                })
        });
        let meshes = self
            .sections
            .values_mut()
            .chain(self.lods.values_mut().flat_map(|tile| tile.meshes_mut()));
        let flat = self
            .flat
            .as_mut()
            .map(|f| (f, &self.device, &mut self.section_uploads));
        // GPU culling's records move with the sections.
        let gpu = self.gpu_culling.as_mut().map(|g| &mut g.records);
        let meshlets = self.mesh_terrain.as_mut().map(|m| &mut m.store);
        let split = self.translucent_arena.is_some();
        let (arena, part) = (&mut self.arena, Part::Section { split });
        if !off_page::move_off_page_with_meshlets(
            arena,
            encoder,
            flat,
            gpu,
            meshlets,
            meshes,
            page,
            part,
            &mut budget,
        ) {
            // The other pages have no room after all.
            arena.reopen();
        }
        // With every mesh moved off, the page stays closed so this frame's
        // uploads can't refill it: `trim` returns it and clears `closing`.
        budget
    }
    /// Shrinks the large pages of the translucent arena and the sorted indices
    /// once terrain has settled (`set_terrain_loading`): one far larger than what
    /// it holds moves into a new page of their size (`begin_shrink`), through
    /// `move_off_page` with what `compact_arena` left of the frame's budget
    /// (`left`), and `trim` returns it once empty. One page at a time, vertices
    /// first; only starts wait, a move under way finishes even if terrain comes
    /// again (stopped, the page would stay closed while the new one fills).
    pub(super) fn shrink_translucent(&mut self, left: u64) {
        let Some(vertices) = self.translucent_arena.as_mut() else {
            return; // split off: nothing to shrink
        };
        let now = Instant::now();
        let mut arenas = [
            (vertices, Part::Translucent),
            (&mut self.sorted_indices, Part::Indices),
        ];
        if arenas.iter().all(|(arena, _)| arena.closing().is_none()) {
            if !self.shrink_gate.may_start(now, left) {
                return;
            }
            // The next start in a second, or `SHRINK_RETRY` after a try found no room.
            let mut wait = SHRINK_SETTLE;
            for (arena, part) in &mut arenas {
                let meshes = self
                    .sections
                    .values_mut()
                    .chain(self.lods.values_mut().flat_map(|tile| tile.meshes_mut()));
                let loose = match part {
                    Part::Indices => self
                        .shared_quads
                        .map(|(page, _)| (page, u64::from(SHARED_QUADS) * 6)),
                    _ => None,
                };
                let pick = arena::Arena::oversized;
                match begin_shrink(arena, &self.device, meshes, *part, loose, pick) {
                    Some(true) => break,
                    Some(false) => wait = SHRINK_RETRY, // the other arena may still go
                    None => {}
                }
            }
            self.shrink_gate.wait(now, wait);
        }
        let Some((arena, part, page)) = arenas.into_iter().find_map(|(arena, part)| {
            let page = arena.closing()?;
            Some((arena, part, page))
        }) else {
            return;
        };
        let encoder = self.section_copies.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Section uploads"),
                })
        });
        let meshes = self
            .sections
            .values_mut()
            .chain(self.lods.values_mut().flat_map(|tile| tile.meshes_mut()));
        // The shared quad indices are no mesh's to move: a page being emptied gives them
        // up, and they go to another.
        if let Part::Indices = part
            && let Some((_, start)) = self.shared_quads.take_if(|&mut (p, _)| p == page)
        {
            arena.release(page, start, u64::from(SHARED_QUADS) * 6);
            share_quads(
                &mut self.shared_quads,
                arena,
                &mut self.section_uploads,
                &self.device,
                encoder,
            );
        }
        // As many quads a frame either way: a quad's indices are a quarter of its bytes.
        let cap = match part {
            Part::Indices => COMPACT_BUDGET / 4,
            _ => COMPACT_BUDGET,
        };
        let mut budget = left.min(cap);
        // Flat draws name translucent quads' blocks by their section's id; indices have none.
        let flat = match part {
            Part::Translucent => self.flat.as_mut(),
            _ => None,
        }
        .map(|f| (f, &self.device, &mut self.section_uploads));
        // GPU culling's records follow the section arena alone.
        if !move_off_page(arena, encoder, flat, None, meshes, page, part, &mut budget) {
            // New ranges took the room: both pages stay, drawn, until a later try.
            arena.reopen();
            self.shrink_gate.wait(now, SHRINK_RETRY);
        }
    }
    /// Block-entity blocks of every meshed section (see `SectionMesh::block_entities`).
    pub fn block_entities(&self) -> impl Iterator<Item = &([i32; 3], u32)> {
        self.block_entities.values().flatten()
    }
    /// `block_entities` of the sections far enough into their fade-in to draw them
    /// (`LevelExtractor.extractVisibleBlockEntities`: `getVisibility(now, fade) >= 0.3`).
    pub fn visible_block_entities(
        &self,
        fade_seconds: f32,
    ) -> impl Iterator<Item = &([i32; 3], u32)> {
        let fade = self.chunk_fade_millis(fade_seconds);
        let now = std::time::Instant::now();
        let all = !self.sections_fading_in(fade, now);
        self.block_entities
            .iter()
            .filter(move |(key, _)| {
                all || chunk_visibility(self.section_elapsed_ms(**key, now), fade)
                    >= CHUNK_VISIBILITY_THRESHOLD
            })
            .flat_map(|(_, blocks)| blocks)
    }
    pub(super) fn chunk_fade_millis(&self, fade_seconds: f32) -> u64 {
        // Uploads follow worker timing. During export, newly resident
        // sections and their block entities become visible together.
        if self.frame_export.is_some() {
            0
        } else {
            fade_millis(fade_seconds)
        }
    }
    /// Whether a section may still be fading in over `fade_ms` (vanilla's chunk fade): one was
    /// uploaded more recently than that. Otherwise every section is whole.
    pub(super) fn sections_fading_in(&self, fade_ms: u64, now: std::time::Instant) -> bool {
        fade_ms > 0
            && self
                .newest_upload
                .is_some_and(|t| (now.saturating_duration_since(t).as_millis() as u64) < fade_ms)
    }
    /// Whether a section may be fading in or out over far terrain (`SectionGpu::fade`):
    /// otherwise every section's code is 0.
    pub(super) fn sections_fading_over_lods(&self, now: std::time::Instant) -> bool {
        !self.lod_retiring.is_empty()
            || !self.lod_leaving.is_empty()
            || self
                .newest_lod_fade
                .is_some_and(|t| now.saturating_duration_since(t) < lod::FADE)
    }
    /// Block entities in sections which can intersect the camera frustum.
    /// The section bounds include the same one-block margin as the per-block
    /// check in the game. Sections wholly inside the frustum skip that finer
    /// check; sections outside it are kept only when a renderer needs to draw
    /// geometry extending beyond its block (beacon beams, gateways, outlines).
    ///
    /// `marks` holds each state's flags: 1, drawn off screen (a section holding one is kept
    /// wherever it is); 2, drawn as far as 256 blocks (a section holding one is kept that far).
    /// States past its end have none. An empty or absent table keeps nothing for either.
    /// The cache retains the immutable allocation, so editing with `Arc::make_mut` or replacing
    /// the table always changes its identity; a dropped table's address cannot be reused.
    pub fn visible_block_entities_in_frustum<'a>(
        &'a self,
        fade_seconds: f32,
        camera: DVec3,
        frustum: Option<JoinedFrusta>,
        marks: Option<&'a Arc<[u8]>>,
    ) -> impl Iterator<Item = (&'a ([i32; 3], u32), bool)> + 'a {
        self.block_entity_sections(fade_seconds, camera, frustum, marks, false)
            .flat_map(camera_section_blocks)
    }

    /// [`Self::block_entities_for_gpu_cache`] with the still heads sorted out: `still` takes
    /// each section's block entities and gives back those left to draw one by one. `hidden`
    /// says whether the terrain hides the heads of the section with that lowest block.
    pub fn block_entities_around_still_skulls(
        &self,
        fade_seconds: f32,
        camera: DVec3,
        frustum: Option<JoinedFrusta>,
        marks: &Arc<[u8]>,
        live: impl Fn([i32; 3], u32) -> bool,
        hidden: impl Fn([i32; 3]) -> bool,
        still: impl for<'b> FnOnce(Vec<SkullCandidates<'b>>) -> (Vec<Rest<'b>>, StillSkullFrame),
    ) -> (
        Vec<BlockEntityBlock>,
        Vec<BlockEntityBlock>,
        StillSkullFrame,
    ) {
        let min_y = self.layout.min_y();
        let sections: Vec<_> = self
            .block_entity_sections(fade_seconds, camera, frustum, Some(marks), true)
            .filter(|(blocks, ..)| !blocks.is_empty())
            .collect();
        let candidates = sections
            .iter()
            .map(|&(blocks, _, visibility)| {
                let [x, y, z] = blocks[0].0;
                let section = [x >> 4, (y - min_y) >> 4, z >> 4];
                let corner = [section[0] * 16, min_y + section[1] * 16, section[2] * 16];
                SkullCandidates {
                    section,
                    blocks,
                    revision: self
                        .block_entity_section_revision(section)
                        .unwrap_or_default(),
                    in_view: !matches!(visibility, SectionVisibility::CacheOnly) && !hidden(corner),
                }
            })
            .collect();
        let (rest, frame) = still(candidates);
        let (visible, cached) = collect_block_entities(
            rest.iter()
                .zip(&sections)
                .map(|(rest, &(_, nearby, visibility))| (&**rest, nearby, visibility)),
            camera,
            frustum.as_ref(),
            marks,
            live,
        );
        (
            visible.into_iter().copied().collect(),
            cached.into_iter().copied().collect(),
            frame,
        )
    }
    /// The GPU cache warms nearby sections even behind the camera. Long-range
    /// renderers can draw beyond that radius without warming their sections.
    pub fn block_entities_for_gpu_cache<'a>(
        &'a self,
        fade_seconds: f32,
        camera: DVec3,
        frustum: Option<JoinedFrusta>,
        marks: &'a Arc<[u8]>,
        live: impl Fn([i32; 3], u32) -> bool,
    ) -> (Vec<&'a BlockEntityBlock>, Vec<&'a BlockEntityBlock>) {
        let sections = self.block_entity_sections(fade_seconds, camera, frustum, Some(marks), true);
        collect_block_entities(sections, camera, frustum.as_ref(), marks, live)
    }

    fn block_entity_sections<'a>(
        &'a self,
        fade_seconds: f32,
        camera: DVec3,
        frustum: Option<JoinedFrusta>,
        marks: Option<&'a Arc<[u8]>>,
        warm_cache: bool,
    ) -> impl Iterator<Item = (&'a [BlockEntityBlock], bool, SectionVisibility)> + 'a {
        let section_count = self.block_entities.len();
        let marks_cache = &self.block_entity_marks;
        let revisions = &self.block_entity_membership_revisions;
        let section_marks = move |key: &SectionKey, blocks: &[([i32; 3], u32)]| -> u8 {
            cached_section_mark(marks_cache, revisions, section_count, key, blocks, marks)
        };
        let fade = self.chunk_fade_millis(fade_seconds);
        let now = Instant::now();
        // No section uploaded within the fade: all are whole, none is looked up.
        let all = !self.sections_fading_in(fade, now);
        // Asked only of the sections the view keeps: at far render distances most are out of
        // it, and a hash lookup each, every frame something is fading, is most of this pass.
        let shown = move |key: &SectionKey| {
            all || chunk_visibility(self.section_elapsed_ms(*key, now), fade)
                >= CHUNK_VISIBILITY_THRESHOLD
        };
        select_block_entity_sections(
            self.block_entities.iter(),
            shown,
            self.layout.min_y(),
            camera,
            frustum,
            section_marks,
            warm_cache,
        )
    }
    /// The block entities of the sections a shader pack's shadow pass drew in the last frame
    /// (`shadow_visible`), within the normal 64-block reach.
    /// Our probe packs' Iris 1.11.7 shadow maps hold a block entity wherever the shadow pass
    /// draws its section's terrain, whether or not the camera's view takes it in (#8464).
    pub fn shadow_pass_block_entities(
        &self,
        camera: DVec3,
    ) -> impl Iterator<Item = &([i32; 3], u32)> + '_ {
        block_entities_within_reach(
            self.shadow_visible.iter().map(|v| v.key),
            &self.block_entities,
            camera,
            self.layout.min_y(),
        )
    }
    /// Whether a shader pack's shadow pass drew the section holding block `pos` in the last
    /// frame (`shadow_pass_block_entities`).
    pub fn shadow_pass_drew(&self, pos: [i32; 3]) -> bool {
        let key = (
            pos[0] >> 4,
            (pos[1] - self.layout.min_y()) >> 4,
            pos[2] >> 4,
        );
        self.shadow_visible.iter().any(|v| v.key == key)
    }
    /// Milliseconds since `key` was uploaded; a section not in `section_uploaded` is old.
    fn section_elapsed_ms(&self, key: SectionKey, now: std::time::Instant) -> u64 {
        self.section_uploaded.get(&key).map_or(u64::MAX, |t| {
            now.saturating_duration_since(*t).as_millis() as u64
        })
    }
    /// A value that changes whenever `block_entities` gives something else.
    pub fn block_entity_revision(&self) -> u64 {
        self.block_entity_revision
    }
    /// Both mesh/light and block-entity membership revisions for a section
    /// key (`x`, section-y relative to the dimension's minimum, `z`).
    pub fn block_entity_section_revision(
        &self,
        section: [i32; 3],
    ) -> Option<StaticSectionRevision> {
        let key = (section[0], section[1], section[2]);
        Some(StaticSectionRevision {
            mesh: *self.block_entity_section_revisions.get(&key)?,
            block_entities: *self.block_entity_membership_revisions.get(&key)?,
        })
    }
    /// Block-entity cache work and upload volume from the last rendered frame.
    pub fn static_block_entity_frame_stats(&self) -> StaticCacheFrameStats {
        self.static_entity_frame_stats
    }
    /// Drops every section, for a level whose chunks hold `layout`.
    pub fn clear_sections(&mut self, layout: crate::chunk::ColumnLayout) {
        if let Some(copies) = &mut self.capture_copies {
            *copies = capture::Copies::default();
        }
        self.block_entities.clear();
        self.block_entity_section_revisions.clear();
        self.block_entity_membership_revisions.clear();
        self.block_entity_marks.borrow_mut().sections.clear();
        self.section_uploaded.clear();
        // A world close or section reload (`all_sections_changed`) leaves these
        // maps holding the peak view's capacity; give it back now, the reload
        // refills them at the current size (#19332).
        self.block_entities.shrink_to_fit();
        self.block_entity_section_revisions.shrink_to_fit();
        self.block_entity_membership_revisions.shrink_to_fit();
        self.section_uploaded.shrink_to_fit();
        // Per-frame scratch keeps the peak view's room between frames; the
        // next frame refills it at the new size.
        self.visible.clear();
        self.visible.shrink_to_fit();
        self.visible_lods.clear();
        self.visible_lods.shrink_to_fit();
        self.shadow_lods.clear();
        self.shadow_lods.shrink_to_fit();
        self.shadow_visible.clear();
        self.shadow_visible.shrink_to_fit();
        self.translucent_draws.clear();
        self.translucent_scratch.clear();
        self.translucent_scratch.shrink_to_fit();
        self.translucent_draws.shrink_to_fit();
        self.origins.clear();
        self.origins.shrink_to_fit();
        self.draws.clear();
        self.draws.shrink_to_fit();
        self.draw_pages.clear();
        self.draw_pages.shrink_to_fit();
        self.phase2_draws.clear();
        self.phase2_draws.shrink_to_fit();
        self.phase2_pages.clear();
        self.phase2_pages.shrink_to_fit();
        self.water_tops_scratch.clear();
        self.water_tops_scratch.shrink_to_fit();
        self.solid_runs.shrink_to_fit();
        self.phase2_runs.shrink_to_fit();
        self.shadow_runs.shrink_to_fit();
        self.newest_upload = None;
        self.newest_lod_fade = None;
        self.block_entity_revision = next_block_entity_revision();
        self.light_blocks.clear();
        self.light_blocks.shrink_to_fit();
        self.light_revision += 1;
        self.sections.clear();
        self.sections.shrink_to_fit();
        self.ray_clear();
        self.lods = lod::Tiles::default();
        self.lod_cutout.clear();
        self.lod_retiring.clear();
        self.lod_leaving.clear();
        self.lod_pending = None;
        self.lod_tracker.clear();
        self.detail_columns.clear();
        self.detail_columns.shrink_to_fit();
        self.deferred_sections.clear();
        self.detail_revision += 1;
        self.upload_retries.clear();
        // A dimension change drops every page at once: freed later, off this thread.
        self.graveyard.add(self.arena.clear());
        if let Some(gpu) = &mut self.gpu_culling {
            gpu.records.clear();
            // The chunk fade-in time they were decided with stays.
            gpu.fades.clear();
        }
        if let Some(arena) = &mut self.translucent_arena {
            self.graveyard.add(arena.clear());
        }
        if let Some(flat) = &mut self.flat {
            flat.clear();
        }
        if let Some(vis) = &mut self.visbuf {
            vis.clear();
        }
        if let Some(mesh_terrain) = &mut self.mesh_terrain {
            mesh_terrain.store.clear();
        }
        self.graveyard.add(self.sorted_indices.clear());
        self.shared_quads = None;
        self.translucency_cursor = 0;
        if layout == self.layout {
            self.occlusion.clear();
            self.occlusion.shrink_to_fit();
        } else {
            self.layout = layout;
            self.occlusion = occlusion::Occlusion::new(layout.min_y(), layout.sections() as i32);
            self.sections.set_min_y(layout.min_y());
        }
    }
    /// A world was closed and the title draws next with this same renderer: what only
    /// its world held is given back (#19332). A dimension change runs `clear_sections`
    /// alone: the world stays, and every buffer it fills again keeps its room.
    pub fn release_world_memory(&mut self, layout: crate::chunk::ColumnLayout) {
        self.clear_sections(layout);
        // `Occlusion::clear` parks the graph it dropped in `spare`, and `shrink_to_fit`
        // leaves that and the queue at the peak view's size: a world that left has
        // neither. `clear_sections` replaces it this way only on a layout change.
        self.occlusion = occlusion::Occlusion::new(layout.min_y(), layout.sections() as i32);
        // The clouds grew to the tallest layer drawn; a new renderer makes four vertices
        // and a fresh mesh, whose vertex, cell and mask room starts empty.
        self.cloud_mesh = Default::default();
        self.cloud_rebuild.release();
        self.cloud_vertices = None;
        if let Some(buffer) = frame_targets::buffer(
            &self.device,
            "Cloud quads",
            4,
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        ) {
            self.cloud_instances = buffer;
        }
        // The Hi-Z pyramid and the depth it bound are the window's: the next world's
        // first `bind_depth` makes them again. The test and phase 2 buffers the world
        // grew, and the bind group that held its origins, go with it (#19332).
        if let Some(cull) = &mut self.cull {
            cull.release(&self.device);
        }
        // Quad culling binds the world's arena pages: they go with it.
        if let Some(quads) = &mut self.quad_cull {
            quads.release();
        }
        // The visibility buffer's IDs and block tables were sized by a world's pages.
        if let Some(vis) = &mut self.visbuf {
            vis.release();
        }
        // The frame's flat buffers grew to the world's peak view, and so did the scratch
        // behind them: the next world's frames fill and grow them at its own (#19332).
        if let Some(flat) = &mut self.flat {
            flat.release(&self.device);
        }
        if let Some(gpu) = &mut self.gpu_culling {
            gpu.release(&self.device);
        }
        // The staging buffers the world's load and meshing filled go now: `trim_idle` waits
        // out a burst chunk `IDLE_OVERSIZED_FINISHES`, and the title writes little.
        self.uploads.release_world();
        self.section_uploads.release_world();
        // Far tiles' maps and sets kept the peak's room.
        self.lod_cutout.shrink_to_fit();
        self.lod_retiring.shrink_to_fit();
        self.lod_leaving.shrink_to_fit();
        self.lod_cull_free.shrink_to_fit();
        self.static_entity_sections.clear();
        self.static_entity_sections.shrink_to_fit();
        self.static_entity_pool.clear();
        self.static_entity_pool.shrink_to_fit();
        self.reset_world_buffers();
        // The skin's bind group still holds the entity buffer `reset_world_buffers` replaced;
        // its model and parts/jobs buffers grew to the world's peak too (#19332).
        if let Some(skin) = &mut self.entity_skin {
            skin.release();
        }
    }
    /// The buffers a world grew back to the sizes `Renderer::new` makes; a world that
    /// left fills them again at its own (#19332). One the device has no room for keeps
    /// the buffer it had: the next frame grows it as before.
    fn reset_world_buffers(&mut self) {
        let instance_capacity = 4096;
        let vertex_usage =
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::STORAGE;
        if self.instance_capacity > instance_capacity
            && let Some(buffer) = frame_targets::buffer(
                &self.device,
                "Section origins",
                instance_capacity * 16,
                vertex_usage,
            )
        {
            self.instances = buffer;
            self.instance_capacity = instance_capacity;
        }
        let prepared_capacity = 64;
        let prepared_usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
        if self.prepared_instance_capacity > prepared_capacity
            && let Some(buffer) = frame_targets::buffer(
                &self.device,
                "Prepared model instances",
                prepared_capacity * std::mem::size_of::<PreparedModelInstance>() as u64,
                prepared_usage,
            )
        {
            self.prepared_instance_buffer = buffer;
            self.prepared_instance_capacity = prepared_capacity;
        }
        let entity_capacity = 1 << 14;
        let entity_usage = self.entity_usage();
        if self.entity_capacity > entity_capacity
            && let Some(buffer) = frame_targets::buffer(
                &self.device,
                "Entity vertices",
                entity_capacity * std::mem::size_of::<Vertex>() as u64,
                entity_usage,
            )
        {
            self.entity_buffer = buffer;
            self.entity_capacity = entity_capacity;
        }
        let debug_line_capacity = 4096;
        if self.debug_line_capacity > debug_line_capacity
            && let Some(buffer) = frame_targets::buffer(
                &self.device,
                "Debug lines",
                32 * debug_line_capacity,
                prepared_usage,
            )
        {
            self.debug_line_buffer = buffer;
            self.debug_line_capacity = debug_line_capacity;
        }
        let screen_capacity = 64;
        if self.screen_capacity > screen_capacity
            && let Some(buffer) = frame_targets::buffer(
                &self.device,
                "Screen effect vertices",
                screen_capacity * std::mem::size_of::<crate::screen_effects::ScreenVertex>() as u64,
                prepared_usage,
            )
        {
            self.screen_buffer = buffer;
            self.screen_capacity = screen_capacity;
        }
        let indirect_capacity = 1024;
        if self.indirect_capacity > indirect_capacity {
            let usage = if self.multi_draw {
                wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST
            } else {
                wgpu::BufferUsages::COPY_DST
            };
            if let Some(buffer) =
                frame_targets::buffer(&self.device, "Section draws", indirect_capacity * 20, usage)
            {
                self.indirect = buffer;
                self.indirect_capacity = indirect_capacity;
            }
        }
        let index_quads = 1 << 16;
        if self.index_quads > index_quads
            && let Some(buffer) = Self::quad_indices(&self.device, index_quads)
        {
            self.indices = buffer;
            self.index_quads = index_quads;
        }
        let static_index_quads = 1 << 14;
        if self.static_entity_index_quads > static_index_quads
            && let Some(buffer) = Self::quad_indices(&self.device, static_index_quads)
        {
            self.static_entity_indices = buffer;
            self.static_entity_index_quads = static_index_quads;
        }
    }

    /// Lays the sections out as `translucent_split` says for the shader pack that
    /// runs, before a world frame draws them. A change drops every section and far
    /// tile, as a new renderer has none, and changes the sorted indices' arena with
    /// them (large pages beside the translucent arena, else pages flat draws bind):
    /// the game meshes them again (`take_dropped_sections`).
    pub(super) fn follow_translucent_layout(&mut self) {
        if self.world_held {
            return;
        }
        let pack = self.pack_post.as_ref().and_then(|p| p.1.as_ref());
        let split = translucent_split(
            self.translucent_batching,
            (self.flat.is_some() && self.flat_on)
                || (pack.is_some() && self.pack_terrain_input() == TerrainInput::Section),
            pack.is_some_and(|p| p.has_terrain() || p.has_water()),
            // One of Horizon's own packs with `[shadow]` draws from the same lists (`shadow_view`).
            pack.is_some_and(pack_post::PackPost::has_shadow) || self.native_shadow(),
        );
        if split == self.translucent_arena.is_some() {
            return;
        }
        self.sections_dropped |=
            !self.sections.is_empty() || !self.lods.is_empty() || self.lod_pending.is_some();
        self.clear_sections(self.layout);
        (self.sorted_indices, self.translucent_arena) = arena::Arena::translucent_arenas(
            &self.device,
            std::mem::size_of::<TerrainVertex>() as u64,
            self.flat.is_some(),
            split,
            self.terrain_looks,
        );
        if let Some(arena) = &mut self.translucent_arena {
            arena.set_attributes(self.arena.attributes());
        }
        if let (Some(flat), Some(arena)) = (&mut self.flat, &self.translucent_arena) {
            flat.set_translucent_page_vertices(arena.page_vertices());
        }
    }
    /// GLSL cannot decode repeated UVs. Only opt-in greedy meshes can drop solid
    /// sources, and only if neither camera has a pack program for the solid list.
    /// `gbuffers_water` and `shadow_water` read the separate translucent sources.
    fn pack_needs_solid_sources(&self) -> bool {
        self.pack_post
            .as_ref()
            .and_then(|(_, post)| post.as_ref())
            .is_some_and(|post| {
                !crate::mesher::greedy_meshing()
                    || self.ray_scene.is_some()
                    || post.has_terrain()
                    || post.has_solid_shadow()
            })
    }

    /// Uploads solid quads in the compact layout (`packed_quads`) unless a pack reads the
    /// arena's vertices as `TerrainVertex`es: a `shaders/` pack's terrain and shadow
    /// programs outside flat draws (flat ones unpack the records, narrow ones with their
    /// quads' sources, via `pack_atlas::PULL_FLAT`).
    /// Leaving it drops every section and far tile for the game to mesh again.
    pub(super) fn follow_packed_layout(&mut self) {
        if self.world_held {
            return;
        }
        let pack = self.pack_needs_solid_sources();
        // The ray scene stores a quad's corners with UVs in 16 bits: no repeats.
        // A native material sees sprite-local UVs. Its optional vertex and
        // displacement stages also need the corners of each block.
        let material = self.executor.is_some_and(|c| c.material);
        if packed::set_greedy_decodable(!pack && !material && self.ray_scene.is_none())
            && crate::mesher::merges_faces()
        {
            self.sections_dropped = true;
            self.clear_sections(self.layout);
        }
        let active = self.pack_post.as_ref().is_some_and(|p| p.1.is_some());
        let want = want_packed_layout(
            self.flat.is_some(),
            active,
            self.pack_terrain_flat,
            self.packed_on,
        );
        narrow::source_quads(active);
        // Sections uploaded before a pack drew carry no sources for it: the first world
        // frame with one meshes them all again.
        if active != self.pack_laid_out {
            self.pack_laid_out = active;
            if active && !self.sections.is_empty() {
                self.sections_dropped = true;
                self.clear_sections(self.layout);
            }
        }
        self.follow_narrow_layout(want);
        self.follow_far_narrow_layout(want);
        if want == self.packed_quads {
            return;
        }
        log::info!(
            "Horizon: compact solid terrain {}",
            if want { "on" } else { "off" }
        );
        self.packed_quads = want;
        packed::pack_quads(want);
        crate::mesher::meshlet::pack_meshlets(self.mesh_terrain.is_some());
        let laid_out = self.sections.values().any(|s| s.packed)
            || self.lods.values().any(|t| t.holds_packed());
        if !want && laid_out {
            self.sections_dropped = true;
            self.clear_sections(self.layout);
        }
    }
    /// Meshes compact records in their 12-byte form (`mesher::narrow`) except under the
    /// visibility buffer, which needs a slot per quad. Leaving it drops narrow sections
    /// for the game to mesh again.
    fn follow_narrow_layout(&mut self, compact: bool) {
        let want = compact && self.visbuf.is_none();
        if want == self.narrow_quads {
            return;
        }
        self.narrow_quads = want;
        narrow::narrow_quads(want);
        if !want && self.sections.values().any(|s| s.narrow) {
            self.sections_dropped = true;
            self.clear_sections(self.layout);
        }
    }
    /// Uploads translucent quads as records (`mesher::fluid_records`) while solid ones go
    /// narrow and neither the ray scene nor a material's pipelines read the vertices.
    /// Flat shader packs read the records and their sources (`pack_atlas::PULL_FLAT`).
    /// Leaving this layout drops the sections that hold records.
    pub(super) fn follow_water_records(&mut self) {
        if self.world_held {
            return;
        }
        let material = self.external.as_deref().and_then(|e| e.terrain_layers());
        let want = self.narrow_quads
            && (!self.pack_laid_out || self.pack_terrain_flat)
            && self.ray_scene.is_none()
            && material.is_none()
            && !self.terrain_looks;
        if want != self.water_records {
            self.water_records = want;
            if !want && self.sections.values().any(|s| s.translucent_packed) {
                self.sections_dropped = true;
                self.clear_sections(self.layout);
            }
        }
    }
    /// Meshes compact far records in their 12-byte form (`lod::packed::narrow`) while no
    /// looks or visibility buffer read per-slot side data. Flat shader packs stay enabled
    /// because far tiles carry no `solid_sources` and `PULL_FLAT` decodes `FAR_NARROW_BASE`.
    fn follow_far_narrow_layout(&mut self, compact: bool) {
        let want = compact && !self.terrain_looks && self.visbuf.is_none();
        if want == self.far_narrow_quads {
            return;
        }
        self.far_narrow_quads = want;
        crate::lod::packed::far_narrow_quads(want);
        if !want && self.lods.values().any(|t| t.holds_narrow()) {
            self.sections_dropped = true;
            self.clear_sections(self.layout);
        }
    }
    /// Allows the compact layout of solid quads or not, for A/B checks: every section and far
    /// tile is meshed again in the layout that follows. Replies whether sections now use it.
    pub fn set_packed_layout(&mut self, on: bool) -> bool {
        if on != self.packed_on {
            self.packed_on = on;
            self.follow_packed_layout();
            self.follow_water_records();
            self.sections_dropped = true;
            self.clear_sections(self.layout);
        }
        self.packed_quads
    }
    /// Whether every section and far tile was dropped since the last call, to be
    /// laid out again (`follow_translucent_layout`): the game meshes them again,
    /// as for a new renderer.
    pub fn take_dropped_sections(&mut self) -> bool {
        std::mem::take(&mut self.sections_dropped)
    }
    /// Whether terrain is on its way (the view not all in, events, chunks or
    /// uploads still waiting, far tiles sampled): section-page compaction and
    /// large translucent page shrinking can reclaim settled-view memory after
    /// new sections (`upload`) and far tiles (`upload_lods`) have been over for
    /// `SHRINK_SETTLE`, not at the low point between a view's columns leaving
    /// and the next one's arriving, after which it would grow back by whole copies.
    pub fn set_terrain_loading(&mut self, loading: bool) {
        if loading {
            self.shrink_gate.wait(Instant::now(), SHRINK_SETTLE);
        }
    }
    /// A column whose every section has its mesh (`lod_detail_columns`).
    fn complete_column(&self) -> SectionMask {
        SectionMask::below(self.layout.sections())
    }
    pub fn lod_detail_columns(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        let complete = self.complete_column();
        self.detail_columns
            .iter()
            .filter_map(move |(&column, &mask)| (mask == complete).then_some(column))
    }
    /// Changes whenever `lod_detail_columns` does.
    pub fn lod_detail_revision(&self) -> u64 {
        self.detail_revision
    }
    /// Whether the section at `key` has its mesh, for `lod_detail_columns`.
    pub(super) fn set_detail(&mut self, key: SectionKey, meshed: bool) {
        let column = (key.0, key.2);
        let mask = self
            .detail_columns
            .get(&column)
            .copied()
            .unwrap_or_default();
        let mut next = mask;
        if meshed {
            next.insert(key.1 as usize);
        } else {
            next.remove(key.1 as usize);
        }
        let complete = self.complete_column();
        if (mask == complete) != (next == complete) {
            self.detail_revision += 1;
        }
        if next.is_empty() {
            self.detail_columns.remove(&column);
        } else {
            self.detail_columns.insert(column, next);
        }
    }
    /// Every section of these columns goes: one lookup per column where the
    /// tables are by column, and the meshes' ranges freed in one batch. A
    /// teleport removes a few thousand columns in one frame.
    /// A section whose column far terrain now draws fades out over it, chunk by
    /// chunk as it came, and is released once it has (`release_left`): taken
    /// away at once, the column's detail dropped to the far terrain's in one
    /// frame.
    pub(super) fn leave_section(&mut self, key: SectionKey) {
        let now = std::time::Instant::now();
        if let Some(section) = self.sections.find_mut(key)
            && section.leaving.is_none()
        {
            section.leaving = Some(now);
            self.lod_leaving.push((key, now));
            if let Some(gpu) = &mut self.gpu_culling {
                hold_fading(&mut self.sections, &mut gpu.records, key);
            }
        }
    }
    /// Releases the sections that have faded out (`leave_section`).
    pub(super) fn release_left(&mut self, now: std::time::Instant) {
        let mut done = Vec::new();
        self.lod_leaving.retain(|&(key, since)| {
            let left = now.saturating_duration_since(since) >= lod::FADE;
            if left {
                done.push((key, since));
            }
            !left
        });
        for (key, since) in done {
            // Meshed again since (the player came back): it stays.
            if self
                .sections
                .find(key)
                .is_some_and(|s| s.leaving == Some(since))
            {
                self.release_section(key);
            }
        }
    }
    pub fn remove_columns(&mut self, columns: impl IntoIterator<Item = (i32, i32)>) {
        let columns: Vec<(i32, i32)> = columns.into_iter().collect();
        if let Some(copies) = &mut self.capture_copies {
            copies.remove_columns(&columns);
        }
        if !self.upload_retries.is_empty() && !columns.is_empty() {
            // Nothing meshes a section of a column that left the view: the retry would
            // only fill the queue for a chunk that is gone.
            let dropped: crate::fast_hash::FxHashSet<_> = columns.iter().copied().collect();
            self.upload_retries
                .retain_columns(|x, z| !dropped.contains(&(x, z)));
        }
        // Most of the view at once (a teleport at render distance 32 drops some 3700
        // columns): a pass over each store instead of a lookup per section key, which
        // took 10 ms of one frame. Far terrain fades the sections out instead.
        let keys = columns.len() * self.layout.sections();
        if self.lods.is_empty()
            && self.lod_cutout.is_empty()
            && keys >= self.sections.len().max(BULK_REMOVAL_KEYS)
        {
            self.remove_columns_at_once(&columns);
            return;
        }
        let mut released = if self.lods.is_empty() && self.lod_cutout.is_empty() {
            Vec::with_capacity(self.sections.count_in_columns(&columns))
        } else {
            Vec::new()
        };
        let mut block_entities = false;
        for (x, z) in columns {
            if self.detail_columns.remove(&(x, z)) == Some(self.complete_column()) {
                self.detail_revision += 1;
            }
            self.occlusion.remove_column(x, z);
            self.deferred_sections.remove_column((x, z));
            self.section_uploaded.remove_column((x, z));
            let retiring = !self.lod_cutout.is_empty() && self.lod_cutout.contains(&(x, z));
            let fade = retiring || !self.lods.is_empty();
            if !fade {
                self.sections
                    .remove_column((x, z), self.layout.sections() as i32, &mut released);
            }
            for sy in 0..self.layout.sections() as i32 {
                let key = (x, sy, z);
                // Only sections with a membership revision can own block
                // entities or cached marks, even after the last block was removed.
                if self
                    .block_entity_membership_revisions
                    .remove(&key)
                    .is_some()
                {
                    block_entities |= self.block_entities.remove(&key).is_some();
                    self.block_entity_section_revisions.remove(&key);
                    self.block_entity_marks.get_mut().sections.remove(&key);
                }
                if self.light_blocks.remove(&key).is_some() {
                    self.light_revision += 1;
                }
                if !fade {
                    continue;
                }
                // A column retained over far terrain no longer fades in.
                if let Some(section) = self.sections.find_mut(key) {
                    section.uploaded = None;
                }
                if retiring {
                    // Distant tiles still leave its column out: drawn until they don't.
                    self.lod_retiring.insert(key);
                    if let Some(gpu) = &mut self.gpu_culling {
                        hold_fading(&mut self.sections, &mut gpu.records, key);
                    }
                } else if self.sections.contains(key) {
                    // Far terrain draws the column: it fades out over it.
                    self.leave_section(key);
                }
            }
        }
        if block_entities {
            self.block_entity_revision = next_block_entity_revision();
        }
        self.release_meshes(released);
    }
    /// `remove_columns` for a large share of the resident sections: each store filtered
    /// once by column.
    fn remove_columns_at_once(&mut self, columns: &[(i32, i32)]) {
        let gone: crate::fast_hash::FxHashSet<(i32, i32)> = columns.iter().copied().collect();
        let complete = self.complete_column();
        for &(x, z) in columns {
            if self.detail_columns.remove(&(x, z)) == Some(complete) {
                self.detail_revision += 1;
            }
        }
        self.occlusion.remove_columns(&gone);
        for &column in columns {
            self.deferred_sections.remove_column(column);
        }
        let kept = |key: &SectionKey| !gone.contains(&(key.0, key.2));
        let before = self.block_entities.len();
        self.block_entities.retain(|key, _| kept(key));
        if self.block_entities.len() != before {
            self.block_entity_revision = next_block_entity_revision();
        }
        let before = self.light_blocks.len();
        self.light_blocks.retain(|key, _| kept(key));
        self.light_revision += (before - self.light_blocks.len()) as u64;
        self.section_uploaded
            .retain_columns(|column| !gone.contains(&column));
        let released = self.sections.remove_columns(&gone);
        self.release_meshes(released);
    }
    /// Gives the removed sections' quads back to their arenas; the sections themselves
    /// (their sort centres) drop on a thread of their own when there are many.
    fn release_meshes(&mut self, released: Vec<SectionGpu>) {
        if let Some(flat) = &mut self.flat {
            for id in released.iter().filter_map(|s| s.flat_id) {
                flat.remove(id);
            }
        }
        if let Some(gpu) = &mut self.gpu_culling {
            gpu.records
                .remove_all(released.iter().filter_map(|s| s.gpu_id));
        }
        if let Some(mesh_terrain) = &mut self.mesh_terrain {
            for s in released.iter().filter(|s| s.solid > 0) {
                mesh_terrain.store.remove_section(s.page, s.solid_base());
            }
        }
        self.sorted_indices
            .release_all(released.iter().filter_map(|s| {
                let (page, start) = s.sorted_indices?;
                Some((page, start, u64::from(s.translucent) * 6))
            }));
        let split = self.translucent_arena.is_some();
        self.arena
            .release_all(released.iter().filter_map(|s| s.vertex_ranges(split).0));
        if let Some(arena) = &mut self.translucent_arena {
            arena.release_all(released.iter().filter_map(|s| s.vertex_ranges(true).1));
        }
        if released.len() >= BULK_REMOVAL_KEYS {
            arena::free_later(released);
        }
    }
    /// The view shrank and has settled (`update_world`'s release, #19332):
    /// the stores the peak view filled keep its capacity after their entries
    /// leave (`remove_columns` removes, never shrinks), so shrink each to the
    /// resident view's size. Output is unchanged: entries, ids and draws stay,
    /// only spare capacity goes; the next frame refills at the new size. A
    /// world close runs `clear_sections` instead, which empties these.
    pub fn release_settled_memory(&mut self) {
        self.sections.shrink_to_fit();
        self.lods.shrink_to_fit();
        self.lod_tracker.shrink_to_fit();
        self.lod_cutout.shrink_to_fit();
        self.lod_retiring.shrink_to_fit();
        self.lod_leaving.shrink_to_fit();
        self.lod_cull_free.shrink_to_fit();
        self.detail_columns.shrink_to_fit();
        self.upload_retries.shrink_to_fit();
        for blocks in self.block_entities.values_mut() {
            blocks.shrink_to_fit();
        }
        self.block_entities.shrink_to_fit();
        self.block_entity_section_revisions.shrink_to_fit();
        self.block_entity_membership_revisions.shrink_to_fit();
        self.section_uploaded.shrink_to_fit();
        self.light_blocks.shrink_to_fit();
        self.occlusion.shrink_to_fit();
        if let Some(gpu) = &mut self.gpu_culling {
            gpu.records.shrink_to_fit();
        }
        self.solid_runs.shrink_to_fit();
        self.phase2_runs.shrink_to_fit();
        self.shadow_runs.shrink_to_fit();
        self.visible.shrink_to_fit();
        self.visible_lods.shrink_to_fit();
        self.shadow_lods.shrink_to_fit();
        self.shadow_visible.shrink_to_fit();
        self.translucent_draws.shrink_to_fit();
        self.origins.shrink_to_fit();
        self.draws.shrink_to_fit();
        self.draw_pages.shrink_to_fit();
        self.phase2_draws.shrink_to_fit();
        self.phase2_pages.shrink_to_fit();
        self.water_tops_scratch.shrink_to_fit();
    }
}
