//! What the current terrain readers can decode. A section meshed for an older
//! layout may still be uploaded as vertices, but never as incompatible records.

use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Solid {
    #[default]
    Vertices,
    Packed,
    Narrow,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Looks {
    pub terrain: bool,
    pub rays: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct TerrainLayout {
    solid: Solid,
    // Far tiles have their own decoder and never need a pack's solid_sources.
    far_narrow: bool,
    water_records: bool,
    pub looks: Looks,
}

impl TerrainLayout {
    /// The mesher has already published its formats during renderer construction.
    pub(super) fn initial(compact: bool, narrow: bool, far_narrow: bool) -> Self {
        let solid = if narrow {
            Solid::Narrow
        } else if compact {
            Solid::Packed
        } else {
            Solid::Vertices
        };
        Self {
            solid,
            far_narrow,
            ..Self::default()
        }
    }

    pub(super) fn select(compact: bool, visibility: bool, looks: Looks, fluid: bool) -> Self {
        // Narrow sections can carry looks. Far tiles have no such side stream.
        let narrow = compact && !visibility;
        Self {
            water_records: narrow && fluid && !looks.terrain,
            looks,
            ..Self::initial(compact, narrow, narrow && !looks.terrain)
        }
    }

    pub(super) fn packed(self) -> bool {
        self.solid != Solid::Vertices
    }

    fn narrow(self, far: bool) -> bool {
        if far {
            self.far_narrow
        } else {
            self.solid == Solid::Narrow
        }
    }

    /// Solid and translucent records that can be used instead of the mesh's
    /// vertices. A flat pack needs sources on sections, but not on far tiles.
    pub(super) fn record_uploads(self, mesh: &SectionMesh, pack: bool) -> [bool; 2] {
        let solid = self.packed()
            && !mesh.packed.is_empty()
            && mesh.solid.len() >= 4
            && (!mesh.narrow
                || (self.narrow(mesh.packed_far)
                    && (!self.looks.terrain || mesh.narrow_looks.len() == mesh.packed.len())))
            && (!pack || mesh.narrow_sourced || mesh.packed_far);
        [
            solid,
            self.water_records && !mesh.translucent_packed.is_empty(),
        ]
    }

    pub(super) fn publish(self) {
        packed::pack_quads(self.packed());
        narrow::narrow_quads(self.narrow(false));
        crate::lod::packed::far_narrow_quads(self.narrow(true));
    }
}

impl Renderer {
    /// A native pack may change looks and page sizes as well as record formats.
    /// Reconcile the arenas before publishing the new layout to mesh workers.
    pub(super) fn follow_terrain_layout(&mut self) {
        if self.world_held {
            return;
        }
        let looks = Looks {
            terrain: self.native_looks(),
            rays: self.ray_scene.is_some() && self.executor.is_some_and(|c| c.ray_looks),
        };
        if looks != self.terrain_encoding.looks {
            self.follow_terrain_looks(looks);
        }
        self.follow_translucent_layout(looks.terrain);
        self.follow_packed_layout(looks);
    }

    /// Whether this renderer's game merges the faces of distant sections, so that a change in
    /// whether merged faces can be read drops its sections. Per renderer: splitscreen
    /// players keep their own distances.
    pub fn set_distant_merging(&mut self, on: bool) {
        self.distant_merging = on;
    }

    pub(super) fn follow_packed_layout(&mut self, looks: terrain_layout::Looks) {
        if self.world_held {
            return;
        }
        let pack = self.pack_post.as_ref().is_some_and(|p| p.1.is_some());
        let rays = self.ray_scene.is_some();
        let compact = want_packed_layout(
            self.flat.is_some(),
            pack,
            self.pack_terrain_flat,
            self.packed_on,
        );
        // A shader pack, ray scene or material pipeline reads translucent vertices.
        let fluid = (!pack || self.pack_terrain_flat)
            && !rays
            && self
                .external
                .as_deref()
                .and_then(|e| e.terrain_layers())
                .is_none();
        let next = TerrainLayout::select(compact, self.visbuf.is_some(), looks, fluid);
        // Rays store corners with 16-bit UVs: no repeats. The first frame with a
        // pack also needs sources missing from sections uploaded before it ran.
        let material = self.executor.is_some_and(|c| c.material);
        self.greedy_veto
            .set(self.pack_needs_solid_sources() || material || rays);
        // What the workers, shared with other views, mesh by; changed for this renderer only
        // since it last looked, so views that differ don't undo each other every frame.
        let greedy = packed::greedy_decodable();
        let greedy_changed = std::mem::replace(&mut self.greedy_followed, greedy) != greedy;
        narrow::source_quads(pack);
        let entering_pack = pack && !self.pack_laid_out;
        self.pack_laid_out = pack;
        let old = self.terrain_encoding;
        if old != next {
            self.terrain_encoding = next;
            next.publish();
            if old.packed() != next.packed() {
                log::info!(
                    "Horizon: compact solid terrain {}",
                    if compact { "on" } else { "off" }
                );
                crate::mesher::meshlet::pack_meshlets(self.mesh_terrain.is_some());
            }
        }
        // Widening the set of supported formats needs no remesh. On the reverse
        // transition only inspect groups whose old records can no longer be read.
        if (greedy_changed && (crate::mesher::greedy_meshing() || self.distant_merging))
            || (entering_pack && !self.sections.is_empty())
            || (old.packed()
                && !next.packed()
                && (self.sections.values().any(|s| s.packed)
                    || self.lods.values().any(|t| t.holds_packed())))
            || (old.narrow(false)
                && !next.narrow(false)
                && self.sections.values().any(|s| s.narrow))
            || (old.far_narrow && !next.far_narrow && self.lods.values().any(|t| t.holds_narrow()))
            || (old.water_records
                && !next.water_records
                && self.sections.values().any(|s| s.translucent_packed))
        {
            self.sections_dropped = true;
            self.clear_sections(self.layout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytemuck::Zeroable;

    #[test]
    fn in_flight_mesh_falls_back_to_vertices_only_for_incompatible_readers() {
        let mut mesh = SectionMesh {
            solid: vec![super::super::TerrainVertex::zeroed(); 4],
            packed: vec![[0; 6]],
            narrow: true,
            translucent: vec![super::super::TerrainVertex::zeroed(); 4],
            translucent_packed: vec![[0; 6]],
            ..Default::default()
        };
        let plain = TerrainLayout::select(true, false, Looks::default(), true);
        assert_eq!(plain.record_uploads(&mesh, false), [true, true]);
        let flat_pack = TerrainLayout::select(true, false, Looks::default(), false);
        assert_eq!(flat_pack.record_uploads(&mesh, true), [false, false]);
        mesh.packed_far = true;
        assert_eq!(flat_pack.record_uploads(&mesh, true), [true, false]);
        let visibility = TerrainLayout::select(true, true, Looks::default(), false);
        assert_eq!(visibility.record_uploads(&mesh, false), [false, false]);
        mesh.packed_far = false;
        mesh.narrow_sourced = true;
        assert_eq!(flat_pack.record_uploads(&mesh, true), [true, false]);

        let looks = Looks {
            terrain: false,
            rays: true,
        };
        let rays = TerrainLayout::select(true, false, looks, false);
        assert_eq!(rays.record_uploads(&mesh, false), [true, false]);
        let terrain = TerrainLayout::select(
            true,
            false,
            Looks {
                terrain: true,
                ..looks
            },
            false,
        );
        assert_eq!(terrain.record_uploads(&mesh, false), [false, false]);
        mesh.narrow = false;
        assert_eq!(terrain.record_uploads(&mesh, false), [true, false]);
        let vertices = TerrainLayout::select(false, false, Looks::default(), true);
        assert_eq!(vertices.record_uploads(&mesh, false), [false, false]);
    }
}
