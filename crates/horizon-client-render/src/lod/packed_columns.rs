//! A chunk's far columns as the memory caches keep them: the same columns in about a third of
//! the room.
use super::{Column, Spans, TileColumns};
use std::sync::Arc;

/// A decoded chunk is some 5000 spans of 12 bytes, in 256 lists that grow by doubling: over
/// 100 KB. This is the same chunk as a tile keeps it.
#[derive(Clone)]
pub struct PackedColumns(Arc<TileColumns>);

impl PackedColumns {
    pub fn new(columns: &Arc<[Column; 256]>) -> Self {
        Self(Arc::new(TileColumns::from_columns(columns.as_slice())))
    }

    /// The same columns again.
    pub fn unpack(&self) -> Arc<[Column; 256]> {
        Arc::new(std::array::from_fn(|index| {
            let cell = self.0.cell(index);
            let mut spans = Spans::with_capacity(cell.most());
            cell.for_each(|span| spans.push(span));
            Column {
                surface: self.0.surface(index),
                spans,
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Span, Surface};
    use super::*;
    use horizon_world::registry::BlockStateId;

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
        assert!(*PackedColumns::new(&columns).unpack() == *columns);
    }
}
