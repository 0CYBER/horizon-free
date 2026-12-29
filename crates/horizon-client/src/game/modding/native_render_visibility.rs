//! States a client mod hides from the mesher (`native_block_render_visibility`): ore
//! scanners, builder cutaways, cinematic shots. The answer is per state and resolved here, so
//! meshing reads one table and never a mod for visibility. Changes to a mod's section
//! geometry need only the affected meshes rebuilt, not a new table.

use super::{BlockStateId, Game};
use mod_api::LevelWriteError;
use std::sync::Arc;

impl Game<'_> {
    pub(super) fn remesh_section(
        &mut self,
        section: [i32; 3],
        with_neighbors: bool,
    ) -> Result<u64, LevelWriteError> {
        self.native_client_level()
            .ok_or(LevelWriteError::Unavailable)?;
        Ok(self.world.remesh_section(section, with_neighbors))
    }

    pub(super) fn remesh_sections(
        &mut self,
        min: [i32; 3],
        max: [i32; 3],
    ) -> Result<u64, LevelWriteError> {
        self.native_client_level()
            .ok_or(LevelWriteError::Unavailable)?;
        self.world
            .remesh_sections(min, max)
            .ok_or(LevelWriteError::Unavailable)
    }

    /// Asks `native_block_render_visibility` again for every state, and the fluid-face parts
    /// for every state and fluid (`resolve_part_tables`), and, when the answers differ from
    /// those in use, remeshes every loaded section with them. Call it when your answer changes (a toggle key, a scan
    /// finishing) and once when the player joins, not every frame: a rebuild takes the workers a
    /// few seconds. With no part answering, nothing is asked and the mesher keeps its no-mod path.
    pub(super) fn refresh_render_visibility(&mut self) {
        let asked = mod_api::__private::has_scoped_hook(mod_api::HookId::BlockRenderVisibility);
        let mut hidden: Arc<[bool]> = if asked {
            (0..self.pack.assets.registry.len())
                .map(|state| {
                    let mut hidden = false;
                    self.native_block_render_visibility(BlockStateId(state as u32), &mut hidden);
                    hidden
                })
                .collect()
        } else {
            Arc::from([])
        };
        // A table that hides nothing is no table at all.
        if !hidden.contains(&true) {
            hidden = Arc::from([]);
        }
        let part_tables = self.resolve_part_tables();
        if hidden == self.pack.context.hidden_states
            && part_tables == *self.pack.context.part_tables
        {
            return;
        }
        let old = &self.pack.context;
        self.pack.context = Arc::new(horizon_client::streaming::WorkerContext {
            assets: old.assets.clone(),
            render: old.render.clone(),
            tables: old.tables.clone(),
            biomes: old.biomes.clone(),
            light: old.light.clone(),
            hidden_states: hidden,
            part_tables: Arc::new(part_tables),
        });
        let context = self.worker_context();
        self.streaming.reload_resources(&mut self.world, context);
    }
}
