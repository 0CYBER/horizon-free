// Morton-ordered resident meshlet table staged per terrain page.

/// Spreads the low 21 bits of `v` into every 3rd bit of a 64-bit integer for 3D Morton coding.
const fn split_by_3(v: u32) -> u64 {
    let mut x = (v & 0x1f_ffff) as u64;
    x = (x | (x << 32)) & 0x001f_0000_0000_ffff;
    x = (x | (x << 16)) & 0x001f_0000_ff00_00ff;
    x = (x | (x << 8)) & 0x100f_00f0_0f00_f00f;
    x = (x | (x << 4)) & 0x10c3_0c30_c30c_30c3;
    x = (x | (x << 2)) & 0x1249_2492_4924_9249;
    x
}

/// Biases and saturates a signed section coordinate into the 21-bit Morton range `[-2^20, 2^20 - 1]`.
const fn bias_morton_coord(v: i32) -> u32 {
    const BIAS: i32 = 1 << 20;
    const MAX: i32 = BIAS - 1;
    let clamped = if v < -BIAS {
        -BIAS
    } else if v > MAX {
        MAX
    } else {
        v
    };
    (clamped + BIAS) as u32
}

/// Computes a 63-bit 3D Morton (Z-order) key for signed section coordinates `(x, y, z)`,
/// grouping spatially adjacent sections together for L1/L2 cache and Hi-Z tile locality.
/// Coordinates outside `[-2^20, 2^20 - 1]` sections (±16.77M blocks) saturate rather than wrap.
pub const fn morton3d(pos: [i32; 3]) -> u64 {
    split_by_3(bias_morton_coord(pos[0]))
        | (split_by_3(bias_morton_coord(pos[1])) << 1)
        | (split_by_3(bias_morton_coord(pos[2])) << 2)
}

struct SectionEntry {
    morton: u64,
    meshlets: Vec<GpuMeshlet>,
}

#[derive(Default)]
struct PageTable {
    sections: std::collections::BTreeMap<u32, SectionEntry>,
    resident_count: usize,
    staging: Vec<GpuMeshlet>,
    order_scratch: Vec<(u64, u32)>,
    dirty: bool,
    revision: u64,
}

/// CPU staging table managing rebased [`GpuMeshlet`] descriptors per arena page and section,
/// emitting resident meshlets in 3D Morton spatial order.
#[derive(Default)]
pub(in crate::gfx) struct MeshletTable {
    pages: std::collections::BTreeMap<u32, PageTable>,
    next_revision: u64,
}

impl MeshletTable {
    pub fn new() -> Self {
        Self::default()
    }

    fn alloc_revision(&mut self) -> u64 {
        self.next_revision = self.next_revision.wrapping_add(1).max(1);
        self.next_revision
    }

    #[cfg(test)]
    pub fn insert_section(&mut self, page: u32, solid_base: u32, meshlets: &[MeshletDesc]) {
        self.insert_section_at(page, solid_base, [0, 0, 0], meshlets);
    }

    pub fn insert_section_at(
        &mut self,
        page: u32,
        solid_base: u32,
        section_pos: [i32; 3],
        meshlets: &[MeshletDesc],
    ) {
        if meshlets.is_empty() {
            self.remove_section(page, solid_base);
            return;
        }
        let rev = self.alloc_revision();
        let relocated: Vec<GpuMeshlet> = meshlets.iter().map(|m| m.to_gpu(solid_base)).collect();
        let new_len = relocated.len();
        let entry = self.pages.entry(page).or_default();
        let old_len = entry
            .sections
            .insert(
                solid_base,
                SectionEntry {
                    morton: morton3d(section_pos),
                    meshlets: relocated,
                },
            )
            .map_or(0, |v| v.meshlets.len());
        entry.resident_count = entry.resident_count - old_len + new_len;
        entry.dirty = true;
        entry.revision = rev;
    }

    pub fn remove_section(&mut self, page: u32, solid_base: u32) {
        let removed = if let Some(entry) = self.pages.get_mut(&page)
            && let Some(old) = entry.sections.remove(&solid_base)
        {
            entry.resident_count -= old.meshlets.len();
            Some(entry.sections.is_empty())
        } else {
            None
        };
        match removed {
            Some(true) => {
                self.pages.remove(&page);
            }
            Some(false) => {
                let rev = self.alloc_revision();
                if let Some(entry) = self.pages.get_mut(&page) {
                    entry.dirty = true;
                    entry.revision = rev;
                }
            }
            None => {}
        }
    }

    pub fn relocate_section(
        &mut self,
        from_page: u32,
        from_solid_base: u32,
        to_page: u32,
        to_solid_base: u32,
    ) {
        if (from_page, from_solid_base) == (to_page, to_solid_base) {
            return;
        }
        let Some(from_entry) = self.pages.get_mut(&from_page) else {
            return;
        };
        let Some(mut section) = from_entry.sections.remove(&from_solid_base) else {
            return;
        };
        let moved_len = section.meshlets.len();
        from_entry.resident_count -= moved_len;
        let from_empty = from_entry.sections.is_empty();
        if from_empty {
            self.pages.remove(&from_page);
        } else {
            let from_rev = self.alloc_revision();
            if let Some(entry) = self.pages.get_mut(&from_page) {
                entry.dirty = true;
                entry.revision = from_rev;
            }
        }
        for m in &mut section.meshlets {
            m.vertex_base = m
                .vertex_base
                .wrapping_sub(from_solid_base)
                .wrapping_add(to_solid_base);
        }
        let to_rev = self.alloc_revision();
        let to_entry = self.pages.entry(to_page).or_default();
        let replaced_len = to_entry
            .sections
            .insert(to_solid_base, section)
            .map_or(0, |v| v.meshlets.len());
        to_entry.resident_count = to_entry.resident_count - replaced_len + moved_len;
        to_entry.dirty = true;
        to_entry.revision = to_rev;
    }

    pub fn retire_page(&mut self, page: u32) {
        self.pages.remove(&page);
    }

    pub fn page_revision(&self, page: u32) -> Option<u64> {
        self.pages
            .get(&page)
            .filter(|entry| !entry.sections.is_empty())
            .map(|entry| entry.revision)
    }

    pub fn clear(&mut self) {
        self.pages.clear();
    }

    pub fn stage_page(&mut self, page: u32) -> (bool, &[GpuMeshlet]) {
        let Some(entry) = self.pages.get_mut(&page) else {
            return (false, &[]);
        };
        let rebuilt = entry.dirty;
        if rebuilt {
            entry.staging.clear();
            entry.order_scratch.clear();
            entry
                .order_scratch
                .extend(entry.sections.iter().map(|(&base, sec)| (sec.morton, base)));
            entry.order_scratch.sort_unstable();
            for &(_, base) in &entry.order_scratch {
                if let Some(sec) = entry.sections.get(&base) {
                    entry.staging.extend_from_slice(&sec.meshlets);
                }
            }
            entry.dirty = false;
        }
        (rebuilt, &entry.staging)
    }

    #[cfg(test)]
    pub fn page_count(&self, page: u32) -> u32 {
        self.pages
            .get(&page)
            .map_or(0, |entry| entry.resident_count as u32)
    }
}
