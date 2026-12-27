//! Lighting a pregeneration's chunks four at a time: a light job reads and floods a ring of chunks
//! around those it lights, sixteen chunks for a two by two square but nine for one alone.
use super::{AFTER_PLAYERS, Job, Queued, Streaming};
use crate::{
    light::{LightTables, light_chunks_with_scratch, with_scratch},
    mesher::borrow,
    world::World,
};
use std::sync::Arc;

/// The columns a job for four reads, `[z][x]`.
pub(super) type Square = [[Option<Arc<crate::chunk::Chunk>>; 4]; 4];
pub(super) type LitFour = [Vec<crate::chunk::Light>; 4];

/// How the scheduler lights a column that is ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lighting {
    Alone,
    /// With the other three of its square, whose first column this is.
    Four,
    /// Later, or by the job of its square's first column.
    Held,
}

impl Lighting {
    /// Whether its job's columns fit in `room` more.
    pub(super) fn fits(self, room: usize) -> bool {
        let columns = match self {
            Self::Alone => 1,
            Self::Four => 4,
            Self::Held => 0,
        };
        columns <= room
    }
}

/// The columns of the square that starts at (`x`, `z`), in the order its light comes back.
fn square_of(x: i32, z: i32) -> [(i32, i32); 4] {
    [(x, z), (x + 1, z), (x, z + 1), (x + 1, z + 1)]
}

impl Queued {
    /// The columns the job is for: all four of a square, so that it runs as early as the nearest
    /// one needs and stays queued while one of them is loaded.
    pub(super) fn columns(&self) -> impl Iterator<Item = (i32, i32)> {
        let four: &[_] = match &self.job {
            Job::LightFour(columns, ..) => columns,
            _ => &[],
        };
        let one = self.at.filter(|_| four.is_empty());
        one.into_iter().chain(four.iter().map(|column| column.0))
    }
}

impl Streaming {
    /// Whether the column (`x`, `z`), whose light job could start, waits for the rest of its two by
    /// two square. Only the pregeneration band's own columns do: the band lights all of them before
    /// it moves on, and no player waits for one. A failed column could hold its neighbours for
    /// good, so none waits while there is one.
    pub(super) fn lighting_of(&self, world: &World, x: i32, z: i32) -> Lighting {
        let Some(band) = &self.band else {
            return Lighting::Alone;
        };
        if self.own.is_some() || !self.failed.is_empty() || self.alias.is_some() {
            return Lighting::Alone;
        }
        let (first_x, first_z) = (x & !1, z & !1);
        let square = square_of(first_x, first_z);
        let first_time = |key: &(i32, i32)| {
            band.within(key.0, key.1, 0)
                && self.distance(key.0, key.1) >= AFTER_PLAYERS
                && !self.lit.contains(key)
                && !self.lighting.contains_key(key)
                && (!world.chunks.contains_key(key) || world.dirty_light.contains(key))
        };
        if !square.iter().all(first_time) {
            return Lighting::Alone;
        }
        if (x, z) == (first_x, first_z)
            && square.iter().all(|&(x, z)| {
                world.chunks.contains_key(&(x, z)) && self.light_region_ready(world, x, z)
            })
        {
            Lighting::Four
        } else {
            Lighting::Held
        }
    }

    /// Submit the light job of the square that starts at (`x`, `z`), unless a neighbour's view is
    /// still being made.
    pub(super) fn light_four(&mut self, world: &mut World, x: i32, z: i32) {
        let Some(region) = self.light_region::<4>(world, x, z) else {
            return;
        };
        let columns = square_of(x, z).map(|key| {
            world.dirty_light.remove(&key);
            self.sequence += 1;
            self.lighting.insert(key, self.sequence);
            self.light_snapshots.insert(key, self.light_edit_sequence);
            (key, self.sequence)
        });
        self.submit(
            Some((x, z)),
            1,
            Job::LightFour(columns, region, self.sky_light),
        );
    }
}

pub(super) fn light_four(region: &Square, tables: &LightTables, sky_light: bool) -> Box<LitFour> {
    Box::new(with_scratch(|scratch| {
        light_chunks_with_scratch(
            &borrow(region),
            tables,
            sky_light,
            scratch,
            horizon_simd::Isa::detect(),
        )
    }))
}
