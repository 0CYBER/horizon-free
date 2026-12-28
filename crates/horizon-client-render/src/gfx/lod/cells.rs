//! Group resident fine tiles at upload, not at every draw. Each tile lives in
//! just one map. Tiles at least a cell wide have nothing to share a test with.
//! The maps keep their entries side by side, so a frame walks them in order
//! and reads a tile it saw again by place (`At`), without hashing its key.
use super::{Bounds, DVec3, Frustum, FxHashSet, Instant, SectionGpu, Tile, TileKey, Visible};
use crate::fast_hash::FxBuild;
use indexmap::IndexMap;

const WIDTH: i32 = 128;
type Coord = (i32, i32);
type Members<M> = IndexMap<TileKey, Tile<M>, FxBuild>;

/// Where a tile lies until a tile is next added or removed.
#[derive(Clone, Copy, Default)]
pub(in crate::gfx) struct At {
    /// `COARSE`, or the tile's cell.
    cell: u32,
    member: u32,
}

const COARSE: u32 = u32::MAX;

fn cell(key: TileKey) -> Option<Coord> {
    (key.size() < WIDTH).then(|| {
        let [x, _, z] = key.origin();
        (x.div_euclid(WIDTH), z.div_euclid(WIDTH))
    })
}

struct Cell<M> {
    tiles: Members<M>,
    bounds: Bounds,
}

impl<M> Cell<M> {
    fn intersects(&self, (x, z): Coord, camera: DVec3, view: &Frustum) -> bool {
        // Bound origins and local offsets separately. Subtract the camera
        // before adding offsets, just like Bounds::visible: even at a clip
        // plane rounding cannot put a member outside this box. A mod's warp
        // need not give nested envelopes, so only test its individual tiles.
        if self.tiles.len() == 1 || view.warp.is_some() {
            return true;
        }
        let first = DVec3::new(f64::from(x * WIDTH), 0.0, f64::from(z * WIDTH));
        let last = first + DVec3::new(WIDTH as f64, 0.0, WIDTH as f64);
        view.intersects(
            (first - camera + self.bounds.min.as_dvec3()).as_vec3(),
            (last - camera + self.bounds.max.as_dvec3()).as_vec3(),
        )
    }
}

pub(in crate::gfx) struct Tiles<M = SectionGpu> {
    coarse: Members<M>,
    fine: IndexMap<Coord, Cell<M>, FxBuild>,
    len: usize,
    ancestors: FxHashSet<TileKey>,
}

impl<M> Default for Tiles<M> {
    fn default() -> Self {
        Self {
            coarse: Default::default(),
            fine: Default::default(),
            len: 0,
            ancestors: Default::default(),
        }
    }
}

impl<M> Tiles<M> {
    pub(super) fn insert(&mut self, key: TileKey, tile: Tile<M>) {
        let Some(coord) = cell(key) else {
            self.len += usize::from(self.coarse.insert(key, tile).is_none());
            return;
        };
        let group = self.fine.entry(coord).or_insert_with(|| Cell {
            tiles: Default::default(),
            bounds: tile.bounds,
        });
        // Grow until the cell empties. Removing a member or expiring a
        // stand-in can only make the test more conservative.
        group.bounds.include(tile.bounds);
        if let Some(old) = &tile.previous {
            group.bounds.include(old.bounds);
        }
        self.len += usize::from(group.tiles.insert(key, tile).is_none());
    }

    pub(super) fn remove(&mut self, key: &TileKey) -> Option<Tile<M>> {
        let tile = if let Some(coord) = cell(*key) {
            let group = self.fine.get_mut(&coord)?;
            let tile = group.tiles.swap_remove(key)?;
            if group.tiles.is_empty() {
                self.fine.swap_remove(&coord);
            }
            tile
        } else {
            self.coarse.swap_remove(key)?
        };
        self.len -= 1;
        Some(tile)
    }

    pub(in crate::gfx) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(in crate::gfx) fn get(&self, key: &TileKey) -> Option<&Tile<M>> {
        match cell(*key) {
            Some(coord) => self.fine.get(&coord)?.tiles.get(key),
            None => self.coarse.get(key),
        }
    }

    pub(in crate::gfx) fn get_mut(&mut self, key: &TileKey) -> Option<&mut Tile<M>> {
        match cell(*key) {
            Some(coord) => self.fine.get_mut(&coord)?.tiles.get_mut(key),
            None => self.coarse.get_mut(key),
        }
    }

    /// The tile a walk of this frame listed as `v`.
    pub(in crate::gfx) fn listed(&self, v: &Visible) -> &Tile<M> {
        let At { cell, member } = v.at;
        let members = match cell {
            COARSE => &self.coarse,
            _ => &self.fine[cell as usize].tiles,
        };
        let (key, tile) = members.get_index(member as usize).expect("listed tile");
        debug_assert_eq!(*key, v.key, "tiles moved since the walk");
        tile
    }

    pub(in crate::gfx) fn listed_mut(&mut self, v: &Visible) -> &mut Tile<M> {
        let At { cell, member } = v.at;
        let members = match cell {
            COARSE => &mut self.coarse,
            _ => &mut self.fine[cell as usize].tiles,
        };
        let (key, tile) = members.get_index_mut(member as usize).expect("listed tile");
        debug_assert_eq!(*key, v.key, "tiles moved since the walk");
        tile
    }

    /// `iter`, with where each tile lies.
    pub(in crate::gfx) fn places(&self) -> impl Iterator<Item = (At, &TileKey, &Tile<M>)> {
        let coarse = self.coarse.iter().enumerate().map(|(member, (key, tile))| {
            let at = At {
                cell: COARSE,
                member: member as u32,
            };
            (at, key, tile)
        });
        coarse.chain(self.fine.values().enumerate().flat_map(|(cell, group)| {
            group
                .tiles
                .iter()
                .enumerate()
                .map(move |(member, (key, tile))| {
                    let at = At {
                        cell: cell as u32,
                        member: member as u32,
                    };
                    (at, key, tile)
                })
        }))
    }

    pub(in crate::gfx) fn iter(&self) -> impl Iterator<Item = (&TileKey, &Tile<M>)> {
        self.coarse
            .iter()
            .chain(self.fine.values().flat_map(|c| &c.tiles))
    }

    pub(in crate::gfx) fn values(&self) -> impl Iterator<Item = &Tile<M>> {
        self.iter().map(|(_, t)| t)
    }

    pub(in crate::gfx) fn values_mut(&mut self) -> impl Iterator<Item = &mut Tile<M>> {
        self.coarse
            .values_mut()
            .chain(self.fine.values_mut().flat_map(|c| c.tiles.values_mut()))
    }

    pub(super) fn into_tiles(self) -> impl Iterator<Item = Tile<M>> {
        self.coarse
            .into_values()
            .chain(self.fine.into_values().flat_map(|c| c.tiles.into_values()))
    }

    /// Gives back the capacity a larger far view grew the maps to but the
    /// tiles that left no longer use (`Renderer::release_settled_memory`,
    /// #19332): the tiles that stay keep theirs.
    pub(in crate::gfx) fn shrink_to_fit(&mut self) {
        self.ancestors.clear();
        self.ancestors.shrink_to_fit();
        self.coarse.shrink_to_fit();
        self.fine.shrink_to_fit();
        for cell in self.fine.values_mut() {
            cell.tiles.shrink_to_fit();
        }
    }

    pub(in crate::gfx) fn heap_bytes(&self) -> usize {
        let capacity = self.coarse.capacity()
            + self
                .fine
                .values()
                .map(|c| c.tiles.capacity())
                .sum::<usize>();
        // Each entry beside its hash, and the table of places over them.
        let entry = |pair: usize| pair + size_of::<u64>() + size_of::<usize>() + 1;
        capacity * entry(size_of::<(TileKey, Tile<M>)>())
            + self.ancestors.capacity() * (size_of::<TileKey>() + 1)
            + self.fine.capacity() * entry(size_of::<(Coord, Cell<M>)>())
    }

    pub(in crate::gfx) fn visible(
        &mut self,
        camera: DVec3,
        view: &Frustum,
        now: Instant,
        out: &mut Vec<Visible>,
    ) {
        self.collect_visible(camera, view, now, out);
        // A child can publish before its siblings. Neither it nor the parent
        // has to be fading yet. Order only ancestors of actual draws.
        let top = out.iter().map(|v| v.key.level).max().unwrap_or(0);
        if top > 0 {
            self.ancestors.clear();
            for v in out.iter() {
                super::add_ancestors(&mut self.ancestors, v.key, top);
            }
            for v in out {
                v.backing = v.key.level > 0 && self.ancestors.contains(&v.key);
            }
        }
    }

    fn collect_visible(&self, camera: DVec3, view: &Frustum, now: Instant, out: &mut Vec<Visible>) {
        let whole = now.checked_sub(super::FADE);
        let mut walk = |cell: u32, members: &Members<M>| {
            for (member, (&key, tile)) in members.iter().enumerate() {
                if let Some(mut v) = tile.visible(key, camera, view, now, whole) {
                    v.at = At {
                        cell,
                        member: member as u32,
                    };
                    out.push(v);
                }
            }
        };
        walk(COARSE, &self.coarse);
        if self.fine.len() < 4 || view.warp.is_some() {
            for (cell, (&coord, group)) in self.fine.iter().enumerate() {
                if group.intersects(coord, camera, view) {
                    walk(cell as u32, &group.tiles);
                }
            }
            return;
        }

        const CELL_BATCH: usize = 64;
        let mut refs: [Option<(u32, &Members<M>)>; CELL_BATCH] = [None; CELL_BATCH];
        let mut min_x = [0.0f32; CELL_BATCH];
        let mut min_y = [0.0f32; CELL_BATCH];
        let mut min_z = [0.0f32; CELL_BATCH];
        let mut max_x = [0.0f32; CELL_BATCH];
        let mut max_y = [0.0f32; CELL_BATCH];
        let mut max_z = [0.0f32; CELL_BATCH];
        let mut count = 0usize;

        let total = self.fine.len();
        for (idx, (&(x, z), group)) in self.fine.iter().enumerate() {
            if group.tiles.len() == 1 {
                walk(idx as u32, &group.tiles);
            } else {
                let first = DVec3::new(f64::from(x * WIDTH), 0.0, f64::from(z * WIDTH));
                let last = first + DVec3::new(WIDTH as f64, 0.0, WIDTH as f64);
                let lo = (first - camera + group.bounds.min.as_dvec3()).as_vec3();
                let hi = (last - camera + group.bounds.max.as_dvec3()).as_vec3();
                refs[count] = Some((idx as u32, &group.tiles));
                min_x[count] = lo.x;
                min_y[count] = lo.y;
                min_z[count] = lo.z;
                max_x[count] = hi.x;
                max_y[count] = hi.y;
                max_z[count] = hi.z;
                count += 1;
            }
            if count == CELL_BATCH || (idx + 1 == total && count > 0) {
                let batch = crate::gfx::AabbBatch {
                    min_x: &min_x[..count],
                    min_y: &min_y[..count],
                    min_z: &min_z[..count],
                    max_x: &max_x[..count],
                    max_y: &max_y[..count],
                    max_z: &max_z[..count],
                };
                let mut mask = [0u64; 1];
                view.intersects_batch_soa_masks(&batch, &mut mask);
                let mut m = mask[0];
                while m != 0 {
                    let bit = m.trailing_zeros() as usize;
                    m &= m - 1;
                    if let Some((cell, tiles)) = refs[bit] {
                        walk(cell, tiles);
                    }
                }
                count = 0;
            }
        }
    }
}

impl super::LodTracker {
    /// During the first upload job there may be many residents but none
    /// eligible for a leaf test. A tile leaving alone can draw while unshown.
    pub(in crate::gfx) fn waiting_for_batch<M>(&self, tiles: &Tiles<M>) -> bool {
        self.unshown.len() == tiles.len && self.dying.is_empty()
    }
}

impl<M> std::ops::Index<&TileKey> for Tiles<M> {
    type Output = Tile<M>;

    fn index(&self, key: &TileKey) -> &Self::Output {
        self.get(key).expect("resident far tile")
    }
}
