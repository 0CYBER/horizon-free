//! A chunk's far columns as the memory caches keep them: the same columns in about a third of
//! the room.
use super::{Column, Span, Surface};
use crate::fast_hash::FxHashMap;
use horizon_world::registry::BlockStateId;
use std::sync::Arc;

/// What a [`Span`] is made of, without its heights.
type Look = (BlockStateId, u16, u16);

/// A decoded chunk is some 5000 spans of 12 bytes, in 256 lists that grow by doubling: over
/// 100 KB. Few of its spans differ in more than their height, and most start where the one under
/// them ends, so a run here is its top and the number of its look.
#[derive(Clone)]
pub struct PackedColumns(Arc<Packed>);

enum Packed {
    Runs {
        looks: Box<[Look]>,
        runs: Box<[Run]>,
        /// Where each column's runs end.
        ends: Box<[u32]>,
        surfaces: Box<[Option<Surface>]>,
    },
    /// More looks than a run can number: no generated chunk comes near.
    Plain(Arc<[Column; 256]>),
}

#[derive(Clone, Copy)]
struct Run {
    /// The top of the span, or for [`GAP`] the bottom of the next one.
    y: i16,
    look: u16,
}
/// The next span does not start where the last one ended.
const GAP: u16 = u16::MAX;

impl PackedColumns {
    pub fn new(columns: &Arc<[Column; 256]>) -> Self {
        let spans: usize = columns.iter().map(|column| column.spans.len()).sum();
        let mut looks: Vec<Look> = Vec::new();
        let mut numbers: FxHashMap<Look, u16> = FxHashMap::default();
        // A gap or two in most columns: caves.
        let mut runs = Vec::with_capacity(spans + 2 * columns.len());
        let mut ends = Vec::with_capacity(columns.len());
        for column in columns.iter() {
            let mut top = i16::MIN;
            for span in &column.spans {
                if span.min != top {
                    runs.push(Run {
                        y: span.min,
                        look: GAP,
                    });
                }
                let look = (span.state, span.biome, span.light);
                let number = *numbers.entry(look).or_insert_with(|| {
                    looks.push(look);
                    (looks.len() - 1).min(GAP.into()) as u16
                });
                if number == GAP {
                    return Self(Arc::new(Packed::Plain(columns.clone())));
                }
                runs.push(Run {
                    y: span.max,
                    look: number,
                });
                top = span.max;
            }
            ends.push(runs.len() as u32);
        }
        Self(Arc::new(Packed::Runs {
            looks: looks.into(),
            runs: runs.into(),
            ends: ends.into(),
            surfaces: columns.iter().map(|column| column.surface).collect(),
        }))
    }

    /// The same columns again.
    pub fn unpack(&self) -> Arc<[Column; 256]> {
        let (looks, runs, ends, surfaces) = match &*self.0 {
            Packed::Runs {
                looks,
                runs,
                ends,
                surfaces,
            } => (looks, runs, ends, surfaces),
            Packed::Plain(columns) => return columns.clone(),
        };
        let mut from = 0;
        Arc::new(std::array::from_fn(|index| {
            let to = ends[index] as usize;
            let mut column = Column {
                surface: surfaces[index],
                spans: super::Spans::with_capacity(to - from),
            };
            let mut min = i16::MIN;
            for run in &runs[from..to] {
                if run.look != GAP {
                    let (state, biome, light) = looks[usize::from(run.look)];
                    column.spans.push(Span {
                        min,
                        max: run.y,
                        state,
                        biome,
                        light,
                    });
                }
                min = run.y;
            }
            from = to;
            column
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(min: i16, max: i16, state: u32, light: u16) -> Span {
        Span {
            min,
            max,
            state: BlockStateId(state),
            biome: (state % 3) as u16,
            light,
        }
    }

    /// Spans that touch, caves, empty columns, a span at the lowest height there is, and every
    /// kind of surface come back as they were.
    #[test]
    fn columns_come_back_as_they_were() {
        let columns: Arc<[Column; 256]> = Arc::new(std::array::from_fn(|i| {
            let i = i as i16;
            Column {
                surface: (i % 3 != 0).then(|| Surface {
                    height: 60 + i32::from(i),
                    state: BlockStateId(i as u32),
                    water: (i % 2 == 0).then_some((63, BlockStateId(9))),
                    biome: i as u16,
                }),
                spans: match i % 4 {
                    0 => Vec::new(),
                    1 => vec![span(i16::MIN, -64, 1, 0), span(-64, i, 2, 240)],
                    2 => vec![
                        span(-64, -60, 1, 0),
                        span(-50, -40, 1, 15),
                        span(-40, 70, 3, 1),
                    ],
                    _ => (0..40)
                        .map(|n| span(n * 4, n * 4 + 3, n as u32 + 7, 240))
                        .collect(),
                }
                .into(),
            }
        }));
        assert!(*PackedColumns::new(&columns).unpack() == *columns);
    }

    /// A chunk with more looks than a run can number is kept, not cut.
    #[test]
    fn a_chunk_of_too_many_looks_is_kept_whole() {
        let columns: Arc<[Column; 256]> = Arc::new(std::array::from_fn(|i| Column {
            surface: None,
            spans: (0..300)
                .map(|n| span(n, n + 1, i as u32 * 300 + n as u32, 0))
                .collect(),
        }));
        let packed = PackedColumns::new(&columns);
        assert!(matches!(&*packed.0, Packed::Plain(_)));
        assert!(*packed.unpack() == *columns);
    }
}
