//! Group resident fine tiles at upload, not at every draw. Each tile lives in
//! just one map. Tiles at least a cell wide have nothing to share a test with.
use super::{Bounds, DVec3, Frustum, FxHashMap, Instant, SectionGpu, Tile, TileKey, Visible};

const WIDTH: i32 = 128;
type Coord = (i32, i32);
type Members<M> = FxHashMap<TileKey, Tile<M>>;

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
    fine: FxHashMap<Coord, Cell<M>>,
    len: usize,
}

impl<M> Default for Tiles<M> {
    fn default() -> Self {
        Self {
            coarse: Default::default(),
            fine: Default::default(),
            len: 0,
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
            let tile = group.tiles.remove(key)?;
            if group.tiles.is_empty() {
                self.fine.remove(&coord);
            }
            tile
        } else {
            self.coarse.remove(key)?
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
        capacity * (size_of::<TileKey>() + size_of::<Tile<M>>() + 1)
            + self.fine.capacity() * (size_of::<Coord>() + size_of::<Cell<M>>() + 1)
    }

    pub(in crate::gfx) fn visible(
        &self,
        camera: DVec3,
        view: &Frustum,
        now: Instant,
        out: &mut Vec<Visible>,
    ) {
        let whole = now.checked_sub(super::FADE);
        let fine = self.fine.iter().filter_map(|(&coord, group)| {
            group
                .intersects(coord, camera, view)
                .then_some(&group.tiles)
        });
        for tiles in std::iter::once(&self.coarse).chain(fine) {
            for (&key, tile) in tiles {
                if let Some(v) = tile.visible(key, camera, view, now, whole) {
                    out.push(v);
                }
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
