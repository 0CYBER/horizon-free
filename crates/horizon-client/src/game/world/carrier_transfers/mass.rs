//! A read-only preview over the same sparse geometry assembly would use.

use super::{Game, MAX_CELLS, local_offset, pivot_of};
use mod_api::{CarrierMass, CarrierMassError as Error, CarrierSelection, LevelRef};
use std::collections::HashSet;

const _: () = assert!(CarrierSelection::MAX_CELLS == MAX_CELLS);

impl Game<'_> {
    pub(in crate::game) fn level_carrier_mass(
        &self,
        level: LevelRef,
        selection: &CarrierSelection,
    ) -> Result<CarrierMass, Error> {
        let world = self.native_level_world(level).ok_or(Error::Unavailable)?;
        // Both native construction and wire decoding bound the sparse list
        // and reject duplicates before the host sees it.
        let positions = selection.positions();
        let origin = pivot_of(positions.iter().copied());
        let mut chunks = HashSet::new();
        let mut cells = Vec::with_capacity(positions.len());
        let facts = self.res.facts();
        for &pos @ [x, y, z] in positions {
            let local = local_offset(pos, origin).ok_or(Error::LocalRange)?;
            if !(-30_000_000..30_000_000).contains(&x)
                || !(-30_000_000..30_000_000).contains(&z)
                || !world.shape.contains_y(y)
            {
                return Err(Error::OutsideWorld(pos));
            }
            if chunks.insert((x >> 4, z >> 4)) {
                if chunks.len() > 64 {
                    return Err(Error::BudgetExceeded);
                }
                if !world.loaded(x, z) {
                    return Err(Error::NotLoaded(pos));
                }
            }
            let state = world.block(x, y, z);
            if facts.is_air(state) {
                return Err(Error::Air(pos));
            }
            let key =
                mod_api::__private::block_key(&facts.get(state).name).ok_or(Error::Unavailable)?;
            let mass = selection.mass_for(key).ok_or(Error::MissingMass(key))?;
            cells.push((local, mass));
        }
        Ok(measure(origin, &cells))
    }
}

fn measure(origin: [i32; 3], cells: &[([i8; 3], f32)]) -> CarrierMass {
    // Stay in local coordinates even near the world border. A finite f32
    // mass times the selection's largest squared offset and cell count
    // fits comfortably in f64.
    let mut mass = 0.0;
    let mut first = [0.0; 3];
    for &(pos, m) in cells {
        let m = f64::from(m);
        mass += m;
        for i in 0..3 {
            first[i] += m * (f64::from(pos[i]) + 0.5);
        }
    }
    let center = first.map(|moment| moment / mass);

    // Each unit cube contributes m/6 to the diagonal about its own center.
    // Shift directly to the center of mass by the parallel-axis theorem.
    let [mut xx, mut yy, mut zz] = [mass / 6.0; 3];
    let [mut xy, mut xz, mut yz] = [0.0; 3];
    for &(pos, m) in cells {
        let m = f64::from(m);
        let [x, y, z] = std::array::from_fn(|i| f64::from(pos[i]) + 0.5 - center[i]);
        xx += m * (y * y + z * z);
        yy += m * (x * x + z * z);
        zz += m * (x * x + y * y);
        xy -= m * x * y;
        xz -= m * x * z;
        yz -= m * y * z;
    }
    CarrierMass::new(
        origin,
        mass,
        center,
        [[xx, xy, xz], [xy, yy, yz], [xz, yz, zz]],
    )
}
