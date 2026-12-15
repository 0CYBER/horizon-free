//! Exclusive bulk access to resident sections, bypassing chunk heightmap writes.
use super::{
    feature_region::{RegionError, TerrainRegion},
    placement::{PlacementContext, PlacementQueryError},
    terrain::{TerrainBlockStates, TerrainError},
};
use crate::{heightmap::HeightmapType, registry::BlockStateId};
use horizon_core::position::SectionPos;

pub struct TerrainBulkAccess<'a, 'r, B: TerrainBlockStates> {
    region: &'a mut TerrainRegion<'r, B>,
    min_section: i32,
    section_count: i32,
    air: BlockStateId,
    /// Acquired sections by packed key, open-addressed. Distinct sections
    /// beyond the packed-key bit width alias onto one entry, as before.
    acquired: Vec<Option<(i64, SectionPos)>>,
    acquired_len: usize,
    last: Option<SectionPos>,
}

fn slot(key: i64, mask: usize) -> usize {
    ((key as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize & mask
}

impl<'a, 'r, B: TerrainBlockStates> TerrainBulkAccess<'a, 'r, B> {
    pub fn new(region: &'a mut TerrainRegion<'r, B>) -> Result<Self, RegionError> {
        let first = region.chunks().next().ok_or(RegionError::InvalidChunks)?;
        let min_section = first.min_y() >> 4;
        let section_count = first.height() / 16;
        let air = first
            .registry()
            .default_state("minecraft:air")
            .ok_or(RegionError::InvalidChunks)?;
        let chunks = region.chunks().count();
        let wanted = chunks
            .saturating_mul(section_count.max(0) as usize)
            .saturating_mul(2)
            .max(64);
        let mut capacity = 64usize;
        while capacity < wanted && capacity < 65_536 {
            capacity <<= 1;
        }
        Ok(Self {
            region,
            min_section,
            section_count,
            air,
            acquired: vec![None; capacity],
            acquired_len: 0,
            last: None,
        })
    }
    fn probe(&self, key: i64) -> Option<SectionPos> {
        let mask = self.acquired.len() - 1;
        let mut index = slot(key, mask);
        loop {
            match self.acquired[index] {
                None => return None,
                Some((k, section)) if k == key => return Some(section),
                Some(_) => index = (index + 1) & mask,
            }
        }
    }
    fn grow(&mut self) {
        let mut grown = vec![None; self.acquired.len() * 2];
        let mask = grown.len() - 1;
        for entry in self.acquired.iter().flatten() {
            let mut index = slot(entry.0, mask);
            while grown[index].is_some() {
                index = (index + 1) & mask;
            }
            grown[index] = Some(*entry);
        }
        self.acquired = grown;
    }
    fn insert(&mut self, key: i64, section: SectionPos) {
        if (self.acquired_len + 1) * 10 > self.acquired.len() * 7 {
            self.grow();
        }
        let mask = self.acquired.len() - 1;
        let mut index = slot(key, mask);
        while self.acquired[index].is_some() {
            index = (index + 1) & mask;
        }
        self.acquired[index] = Some((key, section));
        self.acquired_len += 1;
    }
    #[inline]
    fn resolve(&mut self, p: [i32; 3]) -> Result<Option<SectionPos>, RegionError> {
        let (sx, sy, sz) = (p[0] >> 4, p[1] >> 4, p[2] >> 4);
        let index = sy.wrapping_sub(self.min_section);
        if index < 0 || index >= self.section_count {
            return Ok(None);
        }
        if let Some(last) = self.last
            && last.x == sx
            && last.y == sy
            && last.z == sz
        {
            return Ok(Some(last));
        }
        let section = SectionPos::new(sx, sy, sz);
        let key = section.pack();
        // Pack-key hits return the stored section even when the requested
        // coordinates alias beyond the packed bit width. Missing chunks do
        // not enter the cache.
        let resolved = match self.probe(key) {
            Some(cached) => cached,
            None => {
                self.region.chunk(section.x, section.z)?;
                self.insert(key, section);
                section
            }
        };
        self.last = Some(resolved);
        Ok(Some(resolved))
    }
    #[inline]
    pub fn has_section(&mut self, position: [i32; 3]) -> Result<bool, RegionError> {
        Ok(self.resolve(position)?.is_some())
    }
    pub fn acquired_section_count(&self) -> usize {
        self.acquired_len
    }
    /// Direct section reads retain cave/void air in otherwise all-air sections.
    /// Positions outside the vertical range return AIR without a chunk lookup.
    #[inline]
    pub fn block(&mut self, position: [i32; 3]) -> Result<BlockStateId, RegionError> {
        let Some(section) = self.resolve(position)? else {
            return Ok(self.air);
        };
        let index = section.y.wrapping_sub(self.min_section) as usize;
        let local =
            (((position[1] & 15) << 8) | ((position[2] & 15) << 4) | (position[0] & 15)) as usize;
        self.region
            .chunk(section.x, section.z)?
            .section(index)
            .ok_or(RegionError::InvalidChunks)?
            .get(local)
            .map_err(|e| TerrainError::from(e).into())
    }
    /// Raw section mutation: no chunk heightmap, POI, light or neighbor effects.
    /// The caller is responsible for checking the region's write permissions.
    #[inline]
    pub fn set_block(
        &mut self,
        position: [i32; 3],
        state: BlockStateId,
    ) -> Result<Option<BlockStateId>, RegionError> {
        let Some(section) = self.resolve(position)? else {
            return Ok(None);
        };
        let y = section.y.wrapping_shl(4).wrapping_add(position[1] & 15);
        Ok(Some(
            self.region.chunk_mut(section.x, section.z)?.set_block_raw(
                position[0],
                y,
                position[2],
                state,
            )?,
        ))
    }
    pub fn world_block(&self, position: [i32; 3]) -> Result<BlockStateId, RegionError> {
        self.region.block(position)
    }
    pub fn height(
        &mut self,
        kind: HeightmapType,
        x: i32,
        z: i32,
    ) -> Result<i32, PlacementQueryError> {
        self.region.height(kind, x, z)
    }
}
