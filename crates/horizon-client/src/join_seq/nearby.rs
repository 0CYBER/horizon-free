//! A narrow query for long lists losing their front row repeatedly.
//!
//! One bit per row in each occupied band on each axis. A point is filed
//! in every band from which a query could reach it. Intersecting the three
//! bands gives a superset in storage order, without a sort or an id lookup.
//! The caller still checks the actual distance on the live entity.
use super::Joined;

// Even when subtracting two coordinates rounds an almost-eight-block
// separation down to eight, their floors differ by at most nine. Keep
// well inside the range where flooring and the integer margin are safe.
const MARGIN: i32 = 9;
const MAX_BANDS: usize = 256;
pub(super) const MIN_ROWS: usize = 4096;

fn cell(x: f64) -> Option<i32> {
    (x.abs() <= 32_000_000.0).then(|| x.floor() as i32)
}

#[derive(Debug)]
struct Band {
    words: Vec<u64>,
    first: usize,
    end: usize,
}

#[derive(Debug)]
struct Index {
    bands: [Vec<Band>; 3],
    lo: [i32; 3],
    width: i32,
    len: usize,
}

impl Index {
    fn build<T: Joined>(items: &[T]) -> Option<Self> {
        let mut lo = [i32::MAX; 3];
        let mut hi = [i32::MIN; 3];
        for row in items {
            let p = row.grid_point()?;
            for k in 0..3 {
                let x = cell(p[k])?;
                lo[k] = lo[k].min(x - MARGIN);
                hi[k] = hi[k].max(x + MARGIN);
            }
        }
        // At most 32 MiB at the largest supported row count. A large
        // sparse level or a pile at one point can use the regular walk.
        if (0..3).all(|k| hi[k] - lo[k] <= 3 * MARGIN) {
            return None;
        }
        let widths = [1, 2, 4];
        let width = widths.into_iter().find(|&w| {
            (0..3)
                .map(|k| ((hi[k] - lo[k]) / w + 1) as usize)
                .sum::<usize>()
                <= MAX_BANDS
        })?;
        let words = items.len().div_ceil(64);
        let mut bands = std::array::from_fn(|k| {
            (0..=(hi[k] - lo[k]) / width)
                .map(|_| Band {
                    words: vec![0; words],
                    first: words,
                    end: 0,
                })
                .collect::<Vec<_>>()
        });
        for (i, row) in items.iter().enumerate() {
            let p = row.grid_point()?;
            let word = i / 64;
            for k in 0..3 {
                let x = cell(p[k])? - lo[k];
                let a = ((x - MARGIN) / width) as usize;
                let b = ((x + MARGIN) / width) as usize;
                for band in &mut bands[k][a..=b] {
                    band.words[word] |= 1 << (i % 64);
                    band.first = band.first.min(word);
                    band.end = word + 1;
                }
            }
        }
        Some(Self {
            bands,
            lo,
            width,
            len: items.len(),
        })
    }

    fn query(&self, center: [i32; 3], len: usize) -> Option<Vec<usize>> {
        let front = self.len.checked_sub(len)?;
        let band = |k: usize| {
            let b = (center[k] - self.lo[k]).div_euclid(self.width);
            self.bands[k].get(b as usize)
        };
        let mut rows = Vec::new();
        if let (Some(x), Some(y), Some(z)) = (band(0), band(1), band(2)) {
            let first = (front / 64).max(x.first).max(y.first).max(z.first);
            let end = x.end.min(y.end).min(z.end);
            for i in first..end {
                let mut hits = x.words[i] & y.words[i] & z.words[i];
                while hits != 0 {
                    let slot = i * 64 + hits.trailing_zeros() as usize;
                    if slot >= front {
                        rows.push(slot - front);
                    }
                    hits &= hits - 1;
                }
            }
        }
        Some(rows)
    }
}

/// A row about to leave often moves first. That edit is harmless only
/// once that same row has gone. A query between the two discards the index.
#[derive(Debug, Default)]
pub(super) struct Front {
    dirty: bool,
    removed: usize,
    index: std::cell::OnceCell<Option<Index>>,
}

impl Front {
    pub(super) fn edit(&mut self) {
        self.dirty = true;
    }

    pub(super) fn pop(&mut self) {
        self.dirty = false;
        self.removed += 1;
    }

    pub(super) fn query<T: Joined>(
        &mut self,
        items: &[T],
        center: [f64; 3],
        reach: f64,
    ) -> Option<Vec<usize>> {
        if self.dirty || items.len() < MIN_ROWS {
            *self = Self::default();
        }
        if !(MIN_ROWS..=(1 << 20)).contains(&items.len()) || !(0.0..=8.0).contains(&reach) {
            return None;
        }
        let [x, y, z] = center.map(cell);
        let center = [x?, y?, z?];
        // Charge the build only after consecutive front removals.
        if self.removed < 3 {
            return None;
        }
        self.index
            .get_or_init(|| Index::build(items))
            .as_ref()?
            .query(center, items.len())
    }
}
