//! The order the queued jobs run in while a pregeneration band is held.
use super::{Job, Ranges};

/// The band's jobs rank past every job near a player or a forced chunk: lower runs first.
pub(super) const AFTER_PLAYERS: i64 = 1 << 40;
/// How far the band's decorations go ahead of its other jobs: more than its rows span (at most
/// about 1,040, each `4 << 20` of a queued job's priority), and too little to reach the players'.
const DECORATION_LEAD: i64 = 1 << 34;

/// A queued job's priority: its column's (`Ranges::job_priority`) times four plus `bias`, which
/// orders a column's jobs. The band decorates a row chunk by chunk, each waiting for the ones
/// before it, so a decoration that waits in the queue holds up its row and every row after it,
/// while the band's other jobs only need to be done by the time it moves: decorations go first.
pub(super) fn queued_priority(column: i64, bias: i64, job: &Job) -> i64 {
    let lead = if column >= AFTER_PLAYERS && matches!(job, Job::Decorate(..)) {
        DECORATION_LEAD
    } else {
        0
    };
    column * 4 + bias - lead
}

impl Ranges<'_> {
    /// The order the jobs of column (x, z) run in, lowest first: by distance, and row by row for
    /// a column only the band asks for. `priority` measures such a column from the centre when no
    /// player is near, which puts the band's last rows first on one side of it. It ranks chunks
    /// for decoration, which the world depends on, and so stays as it is; the order of the jobs
    /// changes no block.
    pub(super) fn job_priority(&self, x: i32, z: i32) -> i64 {
        const REACH: i32 = 4;
        let Some(band) = self.band else {
            return self.distance(x, z);
        };
        let Some((band_x, band_z)) = self.band_image(x, z, REACH) else {
            return self.distance(x, z);
        };
        let beside_an_area = self
            .images(x, z)
            .any(|(x, z)| self.in_main_range(x, z, REACH) || self.in_extra(x, z, REACH));
        if beside_an_area {
            self.distance(x, z)
        } else {
            band.priority(band_x, band_z)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Band, NO_ALIAS, Queued, rank_again, release_columns};
    use super::*;
    use std::collections::{BinaryHeap, HashSet};

    const BAND: Band = Band {
        x0: -75,
        x1: 75,
        z0: -100,
        z1: -94,
        circle: None,
    };

    fn ranges<'a>(
        radius: i32,
        extra: &'a [((i32, i32), i32)],
        forced: &'a HashSet<(i32, i32)>,
        band: Option<&'a Band>,
    ) -> Ranges<'a> {
        Ranges {
            center: (0, 0),
            radius,
            extra,
            forced,
            cover: None,
            forced_cover: None,
            band,
            alias: &NO_ALIAS,
        }
    }

    fn generate(x: i32, z: i32, order: u64) -> Queued {
        Queued {
            priority: 0,
            at: Some((x, z)),
            bias: 0,
            order,
            job: Job::Generate(x, z, None),
        }
    }

    fn decorate(x: i32, z: i32, order: u64) -> Queued {
        let region = Box::new(std::array::from_fn(|_| Box::new(()) as super::super::Proto));
        Queued {
            priority: 0,
            at: Some((x, z)),
            bias: 1,
            order,
            job: Job::Decorate(x, z, region, Vec::new()),
        }
    }

    fn pops(ranges: &Ranges<'_>, jobs: Vec<Queued>) -> Vec<(i32, i32)> {
        let mut queue = BinaryHeap::from(jobs);
        rank_again(&mut queue, |x, z| ranges.job_priority(x, z));
        std::iter::from_fn(|| queue.pop())
            .filter_map(|q| q.at)
            .collect()
    }

    /// North of the centre the band's newer rows lie nearer to it, and must still run last.
    #[test]
    fn the_band_runs_row_by_row_on_both_sides_of_the_centre() {
        let forced = HashSet::new();
        for z0 in [-100, -3, 90] {
            let band = Band {
                z0,
                z1: z0 + 6,
                ..BAND
            };
            let r = ranges(-1, &[], &forced, Some(&band));
            let mut last = i64::MIN;
            for z in z0 - 4..=z0 + 10 {
                for x in -79..=79 {
                    let priority = r.job_priority(x, z);
                    assert!(priority > last && priority >= AFTER_PLAYERS, "{x} {z}");
                    last = priority;
                }
            }
        }
    }

    /// The deepest band there is (a single column) still has its last decoration ahead of its
    /// first other job, and a player's jobs ahead of both.
    #[test]
    fn the_bands_decorations_run_before_its_other_jobs_and_after_the_players() {
        let forced = HashSet::new();
        let band = Band {
            x0: 500,
            x1: 500,
            z0: 0,
            z1: 1023,
            circle: None,
        };
        let r = ranges(8, &[], &forced, Some(&band));
        let jobs = vec![
            generate(500, 0, 1),
            decorate(500, 1025, 2),
            decorate(499, 3, 3),
            generate(3, 3, 4),
            decorate(8, 0, 5),
        ];
        assert_eq!(
            pops(&r, jobs),
            [(3, 3), (8, 0), (499, 3), (500, 1025), (500, 0)]
        );
    }

    /// A square lit in one job goes as early as the column of it nearest a player, and stays
    /// queued until its last column unloads.
    #[test]
    fn a_square_runs_for_each_of_its_columns() {
        let square = |order| {
            let columns = [(4, 0), (5, 0), (4, 1), (5, 1)].map(|at| (at, 1));
            Queued {
                priority: 0,
                at: Some((4, 0)),
                bias: 2,
                order,
                job: Job::LightFour(columns, Box::default(), true),
            }
        };
        let forced = HashSet::new();
        let band = Band {
            x0: 0,
            x1: 20,
            z0: -9,
            z1: 9,
            circle: None,
        };
        // A player's chunks and their margin come as far as column 5 of the square, not 4.
        let extra = [((11, 1), 2)];
        let r = ranges(-1, &extra, &forced, Some(&band));
        assert!(r.job_priority(4, 0) >= AFTER_PLAYERS && r.job_priority(5, 1) < AFTER_PLAYERS);
        assert_eq!(
            pops(&r, vec![generate(0, -9, 1), square(2)]),
            [(4, 0), (0, -9)]
        );

        let mut queue = super::super::JobQueue {
            pending: BinaryHeap::from([square(1)]),
            ..Default::default()
        };
        let mut gone = [(4, 0), (5, 0), (4, 1)].into_iter().collect();
        assert_eq!(release_columns(&mut queue, &gone), 0);
        gone.insert((5, 1));
        assert_eq!(release_columns(&mut queue, &gone), 1);
    }

    /// Columns a player, an extra area or a forced chunk asks for keep their order, inside the
    /// band and without one.
    #[test]
    fn columns_beside_an_area_keep_their_distance() {
        let none = HashSet::new();
        let forced: HashSet<(i32, i32)> = [(40, -97)].into();
        let extra = [((-30, -98), 3)];
        let r = ranges(-1, &extra, &forced, Some(&BAND));
        for (x, z) in [(-30, -98), (-23, -97), (40, -97), (44, -95)] {
            assert_eq!(r.job_priority(x, z), r.distance(x, z), "{x} {z}");
        }
        assert!(r.job_priority(0, -97) >= AFTER_PLAYERS);
        let without = ranges(6, &extra, &none, None);
        for (x, z) in [(0, 0), (9, -4), (-30, -98), (300, 300)] {
            assert_eq!(without.job_priority(x, z), without.priority(x, z));
        }
        // The decoration ranks' order is what it was.
        let r = ranges(-1, &[], &none, Some(&BAND));
        assert_eq!(r.priority(0, -97), 97 * 97);
    }
}
