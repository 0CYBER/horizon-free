//! The world a renderer holds, handed to the renderer that replaces it on the same device when
//! only the frame changes (HDR output coming or going on the float frame, docs/graphics.md):
//! the sections and far tiles uploaded stay in their arenas, and the game meshes nothing again.
//! A mesh doesn't depend on the output: its HDR tier is the block's, whatever HDR is.
use super::{BOUND_SPRITE_ARRAYS, BoundArrays, Renderer, Result, bound_sprite_arrays, gpu_wait};
use std::sync::{Arc, Mutex, PoisonError};

impl Renderer {
    /// The renderer `make` makes on this one's device to draw in its place (#29247). Where video
    /// memory has no room for it, or it fails otherwise, this one draws on: shaders and meshes
    /// are made for it again. Parts of `make` run on threads of their own, which this thread's
    /// error scopes don't reach, so the device's handler keeps their errors meanwhile.
    pub fn replacement<T>(&self, make: impl FnOnce() -> Result<T>) -> Result<T> {
        let mut arrays = BoundArrays::set(&BOUND_SPRITE_ARRAYS, bound_sprite_arrays());
        let generation = self.reuse.current();
        // Errors are kept until `make` is done. A later one ends the game, as wgpu's own handler
        // does, also one that was already on its way here.
        let errors = Arc::new(Mutex::new(Some(Vec::new())));
        let caught = errors.clone();
        self.device.on_uncaptured_error(Arc::new(move |error| {
            let mut errors = caught.lock().unwrap_or_else(PoisonError::into_inner);
            match errors.as_mut() {
                Some(errors) => errors.push(error),
                None => panic!("wgpu error: {error}"),
            }
        }));
        // `create_buffer_init` panics where the buffer's memory was refused.
        let mut made = crate::crash::contain(make).unwrap_or_else(|why| Err(why.into()));
        let errors = errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .unwrap_or_default();
        // An object that got no memory is invalid, so what uses it reports validation errors too.
        let full = |error: &wgpu::Error| matches!(error, wgpu::Error::OutOfMemory { .. });
        let fatal = if errors.iter().any(full) {
            made = Err("video memory is full".into());
            None
        } else {
            errors.first()
        };
        arrays.kept = made.is_ok() && fatal.is_none();
        if !arrays.kept {
            // This attempt's shaders and pipelines, invalid ones among them, are not for the next.
            self.reuse.finish(generation);
            self.lay_out_meshes();
            // What there was of it goes once the uploads into it are done.
            self.queue.submit([]);
            let _ = gpu_wait::wait(&self.device, None, None);
        }
        if let Some(error) = fatal {
            panic!("wgpu error: {error}");
        }
        made
    }

    /// The mesher makes the layouts the sections are uploaded in.
    fn lay_out_meshes(&self) {
        crate::mesher::packed::pack_quads(self.packed_quads);
        crate::mesher::narrow::narrow_quads(self.narrow_quads);
        crate::lod::packed::far_narrow_quads(self.far_narrow_quads);
        crate::mesher::meshlet::pack_meshlets(self.mesh_terrain.is_some());
    }

    /// Takes over the sections and far tiles `from` holds, with everything that names where
    /// they sit: `from` draws none of them afterwards. Only a renderer just made on `from`'s
    /// device, from the same resources, takes them (`previous` of `Renderer::new`); false
    /// otherwise, with nothing moved, and the game meshes the world again.
    ///
    /// What moves is what `clear_sections` drops, and what an upload sizes or lays out. The
    /// shader pack, GPU culling's records and the baked block entities stay behind: the game
    /// gives a new renderer those again.
    pub fn take_world(&mut self, from: &mut Self) -> bool {
        if !Arc::ptr_eq(&self.reuse, &from.reuse)
            || self.flat.is_some() != from.flat.is_some()
            || self.mesh_terrain.is_some() != from.mesh_terrain.is_some()
        {
            return false;
        }
        // The copies of the last uploads, recorded and not yet submitted.
        if let Some(copies) = from.take_section_copies() {
            from.queue.submit([copies]);
        }
        // Its records name `from`'s table: made again when the setting turns it on here.
        let _ = from.set_gpu_culling(false);
        let _ = self.set_gpu_culling(false);
        macro_rules! take {
            ($($field:ident),* $(,)?) => {
                $(std::mem::swap(&mut self.$field, &mut from.$field);)*
            };
        }
        take!(
            sections,
            // Dropped just before: the game is still to mesh them again.
            sections_dropped,
            layout,
            occlusion,
            deferred_sections,
            arena,
            translucent_arena,
            sorted_indices,
            translucency_cursor,
            graveyard,
            // The quad indices grow with the largest section uploaded.
            indices,
            index_quads,
            packed_on,
            packed_quads,
            narrow_quads,
            water_records,
            far_narrow_quads,
            lods,
            lod_cull_free,
            lod_cull_next,
            lod_cutout,
            lod_retiring,
            lod_leaving,
            lod_pending,
            lod_tracker,
            detail_columns,
            detail_revision,
            upload_retries,
            block_entities,
            block_entity_section_revisions,
            block_entity_membership_revisions,
            block_entity_marks,
            section_uploaded,
            newest_upload,
            newest_lod_fade,
            light_blocks,
            light_revision,
            ray_scene,
            capture_copies,
            // The arenas' pages hold their buffers of looks: their state goes with them.
            terrain_looks,
            // The sections keep their copies for the scene they go with.
            ray_looks,
            look_groups,
            looks_layout,
        );
        // Until the game gives this renderer its pack again (`world_held`).
        self.world_held = from.external.is_some();
        self.lay_out_meshes();
        if let (Some(flat), Some(old)) = (&mut self.flat, &mut from.flat) {
            flat.take_tables(old);
        }
        if let (Some(mesh), Some(old)) = (&mut self.mesh_terrain, &mut from.mesh_terrain) {
            mesh.take_store(&self.device, old);
        }
        true
    }
}
