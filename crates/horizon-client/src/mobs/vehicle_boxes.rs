//! The level's boats and minecarts as a mob's `LivingEntity.pushEntities` counts them: what
//! `Level.getPushableEntities` finds besides living entities. They fill the crowd that hurts a
//! crammed mob; the pushes between a mob and a vehicle are made where the vehicles tick.
use super::seen_grid::SeenGrid;
use crate::join_seq::ListStamp;
use horizon_core::geometry::Aabb;

/// The ids and boxes of the boats and minecarts and whether each rides something, with a grid of where they are.
#[derive(Default)]
pub struct VehicleBoxes {
    rows: Vec<(u32, bool, Aabb)>,
    grid: SeenGrid,
    /// The boats' and the minecarts' list as they stood when the rows were taken.
    stamps: Option<[ListStamp; 2]>,
}

impl VehicleBoxes {
    /// The boxes of `vehicles`, for a caller that keeps no lists.
    pub fn new(vehicles: impl Iterator<Item = (u32, bool, Aabb)>) -> Self {
        let mut boxes = Self::default();
        boxes.rebuild(vehicles);
        boxes
    }
    /// Take the boxes of `vehicles`, unless the lists they come from, at `stamps`, are unwritten
    /// since the last time. Which of them `rides` something is asked every time: getting on or off
    /// writes neither list.
    pub fn refresh(
        &mut self,
        stamps: [ListStamp; 2],
        vehicles: impl Iterator<Item = (u32, Aabb)>,
        rides: impl Fn(u32) -> bool,
    ) {
        if self.stamps != Some(stamps) {
            self.rebuild(vehicles.map(|(id, bounds)| (id, false, bounds)));
            self.stamps = Some(stamps);
        }
        for (id, riding, _) in &mut self.rows {
            *riding = rides(*id);
        }
    }
    fn rebuild(&mut self, vehicles: impl Iterator<Item = (u32, bool, Aabb)>) {
        self.rows.clear();
        self.rows.extend(vehicles);
        self.grid.rebuild(self.rows.iter().map(|(_, _, b)| *b));
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    /// How many of the vehicles that `counts` accepts, by id and whether it rides something, meet `area`.
    /// Counting stops at `enough`.
    pub fn count_in(&self, area: Aabb, enough: usize, counts: impl Fn(u32, bool) -> bool) -> usize {
        let mut found = 0;
        if enough > 0 && !self.is_empty() {
            self.grid.any_in(area, self.rows.len(), |i| {
                let (id, rides, bounds) = self.rows[i as usize];
                found += usize::from(bounds.intersects(area) && counts(id, rides));
                found >= enough
            });
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::join_seq::JoinList;
    use horizon_core::geometry::Vec3;

    fn at(x: f64) -> Aabb {
        Aabb::new(Vec3::new(x, 0.0, 0.0), Vec3::new(x + 1.0, 0.7, 1.0))
    }

    #[test]
    fn counts_the_vehicles_whose_box_meets_the_area() {
        assert_eq!(VehicleBoxes::default().count_in(at(0.0), 9, |_, _| true), 0);
        // Ids 0 to 3 meet the box at 0, 4 only touches it and 5 is far away. Id 3 rides something.
        let boxes = [0.0, 0.2, 0.4, 0.6, 1.0, 5000.0];
        let vehicles = VehicleBoxes::new((0..).zip(boxes).map(|(id, x)| (id, id == 3, at(x))));
        assert_eq!(vehicles.len(), 6);
        assert_eq!(vehicles.count_in(at(0.0), 9, |_, _| true), 4);
        assert_eq!(vehicles.count_in(at(0.0), 9, |id, _| id != 2), 3);
        assert_eq!(
            vehicles.count_in(at(0.0), 9, |id, rides| id != 2 && !rides),
            2
        );
        assert_eq!(vehicles.count_in(at(0.0), 2, |_, _| true), 2, "stops there");
        assert_eq!(vehicles.count_in(at(0.0), 0, |_, _| true), 0);
        assert_eq!(vehicles.count_in(at(5000.5), 9, |_, _| true), 1);
        assert_eq!(vehicles.count_in(at(-900.0), 9, |_, _| true), 0);
    }

    #[test]
    fn takes_the_boxes_again_only_after_a_write() {
        let (mut boats, carts) = (JoinList::<u32>::default(), JoinList::<u32>::default());
        let mut vehicles = VehicleBoxes::default();
        let mut refresh = |boats: &JoinList<u32>, x: f64, rides: bool| {
            let stamps = [boats.stamp(), carts.stamp()];
            vehicles.refresh(stamps, [(1, at(x))].into_iter(), |_| rides);
            vehicles.count_in(at(0.0), 9, |_, rides| !rides)
        };
        assert_eq!(refresh(&boats, 0.0, false), 1);
        assert_eq!(refresh(&boats, 50.0, false), 1, "neither list was written");
        assert_eq!(refresh(&boats, 50.0, true), 0, "it got on something");
        assert_eq!(refresh(&boats, 50.0, false), 1, "and off again");
        boats.clear();
        assert_eq!(refresh(&boats, 50.0, false), 0);
    }
}
