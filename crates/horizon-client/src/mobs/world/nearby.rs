use crate::mobs::{MobWorld, Seen, Species};
use horizon_core::geometry::{Aabb, Vec3};

#[inline]
fn nearer(d: f64, index: u32, best: Option<(f64, u32)>) -> bool {
    best.is_none_or(|(best_d, best_index)| {
        d.total_cmp(&best_d).then(index.cmp(&best_index)).is_lt()
    })
}

impl MobWorld<'_> {
    /// Whether a living mob within `range` passes `pred`.
    pub fn any_nearby(&self, from: Vec3, range: f64, mut pred: impl FnMut(&Seen) -> bool) -> bool {
        // A position within `range` puts the box's bottom face in this area
        // (one block wider, as the box test is strict).
        let r = range + 1.0;
        let area = Aabb::new(
            Vec3::new(from.x - r, from.y - r, from.z - r),
            Vec3::new(from.x + r, from.y + r, from.z + r),
        );
        self.visit_nearby_indices(area, |i| {
            let s = &self.others[i as usize];
            s.alive
                && (s.position.x - from.x).abs() <= range
                && (s.position.y - from.y).abs() <= range
                && (s.position.z - from.z).abs() <= range
                && pred(s)
        })
    }
    /// The nearest living mob within `range` that passes `pred`, with snapshot order as the
    /// tie-break for equal distances.
    pub fn nearest(
        &self,
        from: Vec3,
        range: f64,
        mut pred: impl FnMut(&Seen) -> bool,
    ) -> Option<&Seen> {
        // A position within `range` puts the box's bottom face in this area
        // (one block wider, as the box test is strict).
        let r = range + 1.0;
        let area = Aabb::new(
            Vec3::new(from.x - r, from.y - r, from.z - r),
            Vec3::new(from.x + r, from.y + r, from.z + r),
        );
        let mut nearest = None;
        self.visit_nearby_indices(area, |i| {
            let s = &self.others[i as usize];
            if !s.alive
                || (s.position.x - from.x).abs() > range
                || (s.position.y - from.y).abs() > range
                || (s.position.z - from.z).abs() > range
            {
                return false;
            }
            let d = (s.position.x - from.x).powi(2)
                + (s.position.y - from.y).powi(2)
                + (s.position.z - from.z).powi(2);
            if !nearer(d, i, nearest) {
                return false;
            }
            if pred(s) {
                nearest = Some((d, i));
            }
            false
        });
        nearest.map(|(_, i)| &self.others[i as usize])
    }
    /// The nearest living mob within `range` of any given species that passes `pred`, with snapshot
    /// order as the tie-break for equal distances. Uses the species' slots when they are available
    /// and small enough to beat the spatial grid.
    pub fn nearest_species(
        &self,
        from: Vec3,
        range: f64,
        species: &[Species],
        mut pred: impl FnMut(&Seen) -> bool,
    ) -> Option<&Seen> {
        /// More slots than this and the grid's few cells are the cheaper read.
        const MOST_SLOTS: usize = 512;
        let Some(index) = self.species_slots else {
            return self.nearest(from, range, pred);
        };
        let total: usize = species.iter().map(|&s| index.of(s).len()).sum();
        if total > MOST_SLOTS {
            return self.nearest(from, range, pred);
        }
        let r = range + 1.0;
        let area = Aabb::new(
            Vec3::new(from.x - r, from.y - r, from.z - r),
            Vec3::new(from.x + r, from.y + r, from.z + r),
        );
        // `others_near`: the grid's candidates, or every entry when it has none for this area.
        let columns = self
            .others_grid
            .and_then(|grid| grid.admission(area).map(|c| (grid, c)));
        let mut nearest = None;
        let mut consider = |i: u32| {
            if !columns.is_none_or(|(grid, c)| grid.in_columns(i, c)) {
                return;
            }
            let s = &self.others[i as usize];
            if !s.alive
                || (s.position.x - from.x).abs() > range
                || (s.position.y - from.y).abs() > range
                || (s.position.z - from.z).abs() > range
            {
                return;
            }
            let d = (s.position.x - from.x).powi(2)
                + (s.position.y - from.y).powi(2)
                + (s.position.z - from.z).powi(2);
            if !nearer(d, i, nearest) {
                return;
            }
            if pred(s) {
                nearest = Some((d, i));
            }
        };
        if species.len() == 1 {
            for &i in index.of(species[0]) {
                consider(i);
            }
        } else if !species.is_empty() {
            let mut slots = super::take_near_buf();
            for &s in species {
                slots.extend_from_slice(index.of(s));
            }
            slots.sort_unstable();
            slots.dedup();
            for &i in &slots {
                consider(i);
            }
            super::give_near_buf(slots);
        }
        nearest.map(|(_, i)| &self.others[i as usize])
    }
}
