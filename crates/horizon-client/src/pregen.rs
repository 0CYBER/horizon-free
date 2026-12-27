//! Pregeneration (`/pregen`): every chunk of a square or a circle generated,
//! lit and saved ahead of the players. The area is cut into strips of columns
//! and each strip is swept north to south by a [`Band`] a few rows deep:
//! streaming generates the band's chunks and keeps them until they are lit,
//! then the band moves on and the rows behind it unload and are saved, so
//! memory stays bounded whatever the radius.
use crate::streaming::Band;
use std::collections::HashMap;

/// The opt-in command's report-format tree, beside vanilla's exported report.
/// The server sends this to clients so they can complete the command too.
pub fn command_tree() -> serde_json::Value {
    use serde_json::json;
    let center = json!({"type": "argument", "parser": "minecraft:vec2", "executable": true});
    let shape = json!({"type": "literal", "executable": true, "children": {"center": center}});
    let mut children = serde_json::Map::new();
    children.insert(
        "start".into(),
        json!({
            "type": "literal", "children": {"radius": {
                "type": "argument", "parser": "brigadier:integer",
                "properties": {"min": 0, "max": 30_000_000}, "executable": true,
                "children": {"square": shape, "circle": shape}
            }}
        }),
    );
    for name in ["status", "pause", "continue", "cancel"] {
        children.insert(name.into(), json!({"type": "literal", "executable": true}));
    }
    json!({"type": "root", "children": {"pregen": {
        "type": "literal",
        "permissions": {"type": "require", "permission": {"level": "gamemasters"}},
        "children": children
    }}})
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Square,
    Circle,
}

/// The widest strip, in chunks. Strips are swept one after another; the few
/// columns along the edge between two are generated with both.
const STRIP_WIDTH: i32 = 256;
/// How many chunks a band holds at least: enough to keep every worker busy
/// while the rows before it finish.
const BAND_CHUNKS: i32 = 1024;
/// How far a chunk reads structure starts (`ChunkGenerator.createReferences`).
const START_REACH: i32 = 8;
/// Rows the sweep is past the last chunk a start reaches before it is forgotten: the start's own
/// chunk has left the band by then and was saved.
const FORGET_AFTER: i32 = 16;
/// Rows between two passes over the kept starts.
const FORGET_EVERY: i32 = 8;

pub struct Pregen {
    /// The centre chunk and the radius in chunks.
    pub center: (i32, i32),
    pub radius: i32,
    pub shape: Shape,
    /// The strips' columns, west to east.
    strips: Vec<(i32, i32)>,
    strip: usize,
    /// The band's first row: every row of the strip before it is done.
    row: i32,
    /// The strip and row at the last [`Self::take_swept`] that named some.
    forgotten: Option<(usize, i32)>,
    /// Chunks of the area lit so far, and in all.
    pub done: u64,
    pub total: u64,
}

impl Pregen {
    pub fn new(center: (i32, i32), radius: i32, shape: Shape) -> Self {
        let radius = radius.max(0);
        let (x0, width) = (center.0 - radius, 2 * radius + 1);
        let count = (width + STRIP_WIDTH - 1) / STRIP_WIDTH;
        // The columns `i * width / count` on, in i64: the product overflows
        // for a radius of a few hundred thousand chunks.
        let edge = |i: i32| x0 + (i64::from(width) * i64::from(i) / i64::from(count)) as i32;
        let strips = (0..count).map(|i| (edge(i), edge(i + 1) - 1)).collect();
        let mut pregen = Self {
            center,
            radius,
            shape,
            strips,
            strip: 0,
            row: 0,
            forgotten: None,
            done: 0,
            total: 0,
        };
        pregen.total = (center.1 - radius..=center.1 + radius)
            .map(|z| pregen.row_chunks(x0, x0 + width - 1, z))
            .sum();
        pregen.row = pregen.rows().map_or(0, |r| r.0);
        pregen
    }

    /// How far from the centre column the area reaches at `d` chunks from
    /// the centre row (or, the same, from the centre column), if it does.
    fn half_width(&self, d: i32) -> Option<i32> {
        let (r, d) = (i64::from(self.radius), i64::from(d));
        match self.shape {
            Shape::Square => (d.abs() <= r).then_some(self.radius),
            Shape::Circle => (d * d <= r * r).then(|| (r * r - d * d).isqrt() as i32),
        }
    }

    fn contains(&self, x: i32, z: i32) -> bool {
        self.half_width(z - self.center.1)
            .is_some_and(|h| (x - self.center.0).abs() <= h)
    }

    /// The area's chunks in columns `x0..=x1` of row `z`.
    fn row_chunks(&self, x0: i32, x1: i32, z: i32) -> u64 {
        self.half_width(z - self.center.1).map_or(0, |h| {
            let (lo, hi) = (x0.max(self.center.0 - h), x1.min(self.center.0 + h));
            (i64::from(hi) - i64::from(lo) + 1).max(0) as u64
        })
    }

    /// The first and last rows of the current strip that hold chunks of the
    /// area.
    fn rows(&self) -> Option<(i32, i32)> {
        let &(x0, x1) = self.strips.get(self.strip)?;
        let nearest = (x0 - self.center.0).max(self.center.0 - x1).max(0);
        let h = self.half_width(nearest)?;
        Some((self.center.1 - h, self.center.1 + h))
    }

    /// The band streaming should hold now; none once every strip is done.
    pub fn band(&self) -> Option<Band> {
        let &(x0, x1) = self.strips.get(self.strip)?;
        let (_, last) = self.rows()?;
        let rows = (BAND_CHUNKS + (x1 - x0)) / (x1 - x0 + 1);
        Some(Band {
            x0,
            x1,
            z0: self.row,
            z1: (self.row + rows - 1).min(last),
            circle: (self.shape == Shape::Circle).then_some((self.center, self.radius)),
        })
    }

    /// Move past the band's first rows once all their chunks are `lit`.
    /// Returns whether the band moved.
    pub fn advance(&mut self, lit: impl Fn(i32, i32) -> bool) -> bool {
        let mut moved = false;
        while let (Some(&(x0, x1)), Some((_, last))) = (self.strips.get(self.strip), self.rows()) {
            let z = self.row;
            if !(x0..=x1).all(|x| !self.contains(x, z) || lit(x, z)) {
                break;
            }
            self.done += self.row_chunks(x0, x1, z);
            self.row += 1;
            if self.row > last {
                self.strip += 1;
                self.row = self.rows().map_or(self.row, |r| r.0);
            }
            moved = true;
        }
        moved
    }

    /// The chunks whose structure starts no chunk needs any more, as a test for a chunk: every
    /// chunk within [`START_REACH`] of them is in the area and done, and none of those is `begun`
    /// (under generation or loaded). None until the sweep has gone on far enough to name more.
    ///
    /// A chunk that reaches past the area is never named: a chunk out there, decorated with the
    /// area or for a player, may have placed part of its start and be gone, and no save need hold
    /// what it placed.
    pub fn take_swept(
        &mut self,
        begun: impl Iterator<Item = (i32, i32)>,
    ) -> Option<impl Fn(i32, i32) -> bool + '_> {
        let (first, _) = self.rows()?;
        let now = (self.strip, self.row);
        let next = match self.forgotten {
            Some((strip, row)) if strip == now.0 => row.saturating_add(FORGET_EVERY),
            _ => first,
        };
        if now.1 < next.max(first + START_REACH + FORGET_AFTER) {
            return None;
        }
        self.forgotten = Some(now);
        let this = &*self;
        // By 16x16 cell, as many players can have tens of thousands loaded.
        let mut begun_in = HashMap::<_, Vec<_>>::new();
        for (x, z) in begun {
            begun_in.entry((x >> 4, z >> 4)).or_default().push((x, z));
        }
        let cells = |at: i32| (at - START_REACH) >> 4..=(at + START_REACH) >> 4;
        let near = |at: i32, to: i32| (at - to).abs() <= START_REACH;
        Some(move |x, z| {
            this.swept(now, x, z)
                && !cells(x)
                    .flat_map(|cx| cells(z).map(move |cz| (cx, cz)))
                    .filter_map(|cell| begun_in.get(&cell))
                    .flatten()
                    .any(|&at| near(at.0, x) && near(at.1, z))
        })
    }

    /// The chunks around the strip whose every neighbour within [`START_REACH`] the sweep is past,
    /// as a test for a chunk: no chunk of the strip samples anything there again.
    pub fn passed(&self) -> Option<impl Fn(i32, i32) -> bool + use<>> {
        let &(x0, x1) = self.strips.get(self.strip)?;
        let row = self.row;
        Some(move |x, z| {
            z + START_REACH < row && (x0 - 2 * START_REACH..=x1 + 2 * START_REACH).contains(&x)
        })
    }

    /// Whether every chunk that reads a chunk's structure starts is in the area.
    fn reaches_only_the_area(&self, x: i32, z: i32) -> bool {
        // Both shapes hold a square when they hold its corners.
        [-START_REACH, START_REACH].into_iter().all(|dx| {
            [-START_REACH, START_REACH]
                .into_iter()
                .all(|dz| self.contains(x + dx, z + dz))
        })
    }

    /// Whether all chunks within [`START_REACH`] of a chunk are the area's and were done
    /// [`FORGET_AFTER`] rows before the sweep came to row `row` of strip `strip`. The chunk's start
    /// is in its save by then.
    fn swept(&self, (strip, row): (usize, i32), x: i32, z: i32) -> bool {
        let (x0, x1) = self.strips[strip];
        let last = strip + 1 == self.strips.len();
        (last || x + START_REACH <= x1)
            && (x + START_REACH < x0 || z + START_REACH + FORGET_AFTER < row)
            && self.reaches_only_the_area(x, z)
    }

    /// The chunks of the band's first row, which it waits for.
    pub fn first_row(&self) -> Vec<(i32, i32)> {
        let Some(&(x0, x1)) = self.strips.get(self.strip) else {
            return Vec::new();
        };
        (x0..=x1)
            .filter(|&x| self.contains(x, self.row))
            .map(|x| (x, self.row))
            .collect()
    }

    pub fn finished(&self) -> bool {
        self.strip >= self.strips.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn sweeps_every_chunk_of_the_area_once() {
        for shape in [Shape::Square, Shape::Circle] {
            for (center, radius) in [((0, 0), 0), ((3, -7), 5), ((-40, 12), 130), ((0, 0), 300)] {
                let mut p = Pregen::new(center, radius, shape);
                let r = i64::from(radius);
                let area = (-radius..=radius)
                    .flat_map(|dz| (-radius..=radius).map(move |dx| (dx, dz)))
                    .filter(|&(dx, dz)| {
                        shape == Shape::Square
                            || i64::from(dx).pow(2) + i64::from(dz).pow(2) <= r * r
                    })
                    .count() as u64;
                assert_eq!(p.total, area, "{shape:?} {radius}");
                let mut seen = std::collections::HashSet::new();
                while !p.finished() {
                    let band = p.band().unwrap();
                    assert!(band.z0 <= band.z1);
                    let row = p.first_row();
                    for &(x, z) in &row {
                        assert!(seen.insert((x, z)), "{x} {z} twice");
                    }
                    assert!(
                        p.advance(|x, z| z == band.z0 && row.contains(&(x, z))) || row.is_empty()
                    );
                }
                assert_eq!(
                    (p.done, seen.len() as u64),
                    (area, area),
                    "{shape:?} {radius}"
                );
            }
        }
    }

    /// A start is forgotten only when the chunks it reaches are done, and only the last rows' are
    /// left at the end. One that reaches past the area stays.
    #[test]
    fn starts_are_forgotten_behind_the_sweep() {
        for (shape, radius) in [
            (Shape::Square, 60),
            (Shape::Circle, 60),
            (Shape::Square, 140),
        ] {
            let center = (-40, 12);
            let mut p = Pregen::new(center, radius, shape);
            let area = Pregen::new(center, radius, shape);
            let near = |x: i32, z: i32, reach: i32| {
                (x - reach..=x + reach)
                    .flat_map(move |x| (z - reach..=z + reach).map(move |z| (x, z)))
                    .filter(|&(x, z)| area.contains(x, z))
            };
            let mut done = std::collections::HashSet::new();
            let mut forgotten = std::collections::HashSet::new();
            while !p.finished() {
                let row = p.first_row();
                done.extend(row.iter().copied());
                let z = p.row;
                p.advance(|_, at| at == z);
                let Some(swept) = p.take_swept(std::iter::empty()) else {
                    continue;
                };
                for x in center.0 - radius - 40..=center.0 + radius + 40 {
                    for z in center.1 - radius - 40..=center.1 + radius + 40 {
                        if !swept(x, z) || !forgotten.insert((x, z)) {
                            continue;
                        }
                        assert!(
                            near(x, z, 8).all(|at| done.contains(&at)),
                            "{x} {z} still needed"
                        );
                        assert_eq!(near(x, z, 8).count(), 17 * 17, "{x} {z} reaches past it");
                    }
                }
            }
            let last_rows = center.1 + radius - 8 - 16 - 8;
            let inside = |&&(x, z): &&(i32, i32)| near(x, z, 8).count() == 17 * 17;
            for (x, z) in done.iter().filter(|at| at.1 < last_rows).filter(inside) {
                assert!(
                    forgotten.contains(&(*x, *z)),
                    "{shape:?} {radius}: {x} {z} kept"
                );
            }
        }
    }

    /// A chunk beside the area may place part of a start and be gone before the first pass: no
    /// start that reaches past the area is named, though nothing is begun at any pass.
    #[test]
    fn starts_that_reach_past_the_area_are_kept() {
        let mut p = Pregen::new((0, 0), 60, Shape::Square);
        let mut forgotten = std::collections::HashSet::new();
        while !p.finished() {
            let z = p.row;
            p.advance(|_, at| at == z);
            if let Some(swept) = p.take_swept(std::iter::empty()) {
                let near = (-90..=90).flat_map(|x| (-90..=90).map(move |z| (x, z)));
                forgotten.extend(near.filter(|&(x, z)| swept(x, z)));
            }
        }
        for at in [(0, 0), (52, 0), (-52, -20), (52, -52)] {
            assert!(forgotten.contains(&at), "{at:?} kept");
        }
        // (65, 0) reaches the starts of (57, 0) to (73, 0).
        for at in [(53, 0), (57, 0), (71, 0), (73, 0), (-53, -20), (0, -53)] {
            assert!(!forgotten.contains(&at), "{at:?} forgotten");
        }
    }

    /// A start in the area that a loaded chunk still reads is forgotten once that chunk is gone.
    #[test]
    fn a_start_kept_for_a_loaded_chunk_is_forgotten_after_it() {
        const GONE: i32 = 40;
        let mut p = Pregen::new((0, 0), 60, Shape::Square);
        let mut forgotten = std::collections::HashMap::new();
        while !p.finished() {
            let z = p.row;
            p.advance(|_, at| at == z);
            let row = p.row;
            let begun = [(0, 0)].into_iter().filter(|_| row < GONE);
            if let Some(swept) = p.take_swept(begun) {
                let near = (-80..=80).flat_map(|x| (-20..=20).map(move |z| (x, z)));
                for at in near.filter(|&(x, z)| swept(x, z)) {
                    forgotten.entry(at).or_insert(row);
                }
            }
        }
        for at in [(0, 0), (8, 8), (-8, 3)] {
            assert!(forgotten[&at] >= GONE, "{at:?} forgotten too early");
        }
        assert!(forgotten[&(9, 0)] < GONE);
    }

    /// What the sweep is past is only what no chunk still to come reads within its reach, and little
    /// more than that is kept behind it.
    #[test]
    fn passed_chunks_are_out_of_reach_of_every_chunk_left() {
        let mut p = Pregen::new((0, 0), 300, Shape::Square);
        while !p.finished() {
            let z = p.row;
            p.advance(|_, at| at == z);
            let Some(passed) = p.passed() else { break };
            let (x0, x1) = p.strips[p.strip];
            for x in [x0 - START_REACH, x0, x1, x1 + START_REACH] {
                assert!(!passed(x, p.row - START_REACH), "{x} is still read");
                assert!(passed(x, p.row - START_REACH - 1), "{x} is kept");
            }
        }
    }

    #[test]
    fn a_huge_area_is_planned_at_once() {
        let started = std::time::Instant::now();
        let p = Pregen::new((0, 0), 30_000_000 >> 4, Shape::Circle);
        assert!(p.total > 11_000_000_000_000);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}
