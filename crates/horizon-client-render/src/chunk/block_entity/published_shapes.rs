//! The outline and collision boxes a mod block entity published for its block
//! (`BlockEntityShapes`, for a block declaring `shapes_from_block_entity`).
use horizon_core::geometry::{Aabb, ShapeOp, Vec3, VoxelShape};
use horizon_core::nbt::{Compound, Tag};

/// The key the shapes are saved and sent under, beside the mod's own data (which never sees it),
/// namespaced as `neoforge:attachments` is. A load takes it only when it holds a well-formed
/// record ([`PublishedShapes::from_tag`]): anything else under it stays the mod's own.
pub const SHAPES_KEY: &str = "horizon:shapes";
/// The most boxes either list may hold (`BlockEntityShapes::MAX_BOXES`).
pub const MAX_BOXES: usize = 64;

/// Published shapes, checked, with the shapes built from them.
#[derive(Clone, Debug)]
pub struct PublishedShapes {
    outline: Box<[[f64; 6]]>,
    collision: Box<[[f64; 6]]>,
    outline_shape: VoxelShape,
    collision_shape: VoxelShape,
}

/// Why boxes were refused. `collision` says which list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapesRefusal {
    TooManyBoxes { collision: bool, count: usize },
    NotFinite { collision: bool, index: usize },
    InvertedBox { collision: bool, index: usize },
    Unbuildable,
}

impl PartialEq for PublishedShapes {
    fn eq(&self, other: &Self) -> bool {
        self.outline == other.outline && self.collision == other.collision
    }
}

impl PublishedShapes {
    /// Check `outline` and `collision` and build their shapes: every coordinate finite, `min <=
    /// max` on each axis, at most [`MAX_BOXES`] a list. A box under `1e-7` on an axis is empty.
    pub fn new(outline: Vec<[f64; 6]>, collision: Vec<[f64; 6]>) -> Result<Self, ShapesRefusal> {
        let outline_shape = build(&outline, false)?;
        let collision_shape = build(&collision, true)?;
        Ok(Self {
            outline: outline.into(),
            collision: collision.into(),
            outline_shape,
            collision_shape,
        })
    }
    pub fn outline(&self) -> &[[f64; 6]] {
        &self.outline
    }
    pub fn collision(&self) -> &[[f64; 6]] {
        &self.collision
    }
    /// The outline boxes as one shape, relative to the block.
    pub fn outline_shape(&self) -> &VoxelShape {
        &self.outline_shape
    }
    /// The collision boxes as one shape, relative to the block.
    pub fn collision_shape(&self) -> &VoxelShape {
        &self.collision_shape
    }
    /// Whether these are exactly `outline` and `collision`, box for box: a republish of them
    /// changes nothing, and is answered before any shape is built.
    pub fn same_boxes(&self, outline: &[[f64; 6]], collision: &[[f64; 6]]) -> bool {
        *self.outline == *outline && *self.collision == *collision
    }
    /// Whether a collision box reaches where collision never finds it. Vanilla's scan
    /// (`BlockCollisions`) finds a large shape one block out through a face of its cell, as a
    /// fence's top: never more than one block out, nor past an edge or a corner of the cell.
    pub fn collision_out_of_reach(&self) -> bool {
        self.collision.iter().any(|b| {
            let outside = (0..3).filter(|&i| b[i] < 0.0 || b[i + 3] > 1.0).count();
            outside > 1 || b[..3].iter().any(|v| *v < -1.0) || b[3..].iter().any(|v| *v > 2.0)
        })
    }
    /// The saved and sent form: `{outline: [doubles], collision: [doubles]}`, six a box.
    pub fn to_tag(&self) -> Compound {
        let list = |boxes: &[[f64; 6]]| {
            Tag::List(
                boxes
                    .iter()
                    .flatten()
                    .map(|v| Tag::Double(v.to_bits()))
                    .collect(),
            )
        };
        let mut tag = Compound::new();
        tag.insert("outline".into(), list(&self.outline));
        tag.insert("collision".into(), list(&self.collision));
        tag
    }
    /// Read [`Self::to_tag`]'s form back; None for anything else, or boxes now refused.
    pub fn from_tag(tag: &Compound) -> Option<Self> {
        let list = |key: &str| -> Option<Vec<[f64; 6]>> {
            let Some(Tag::List(values)) = tag.get(&key.into()) else {
                return None;
            };
            if values.len() % 6 != 0 {
                return None;
            }
            let values: Option<Vec<f64>> = values
                .iter()
                .map(|v| match v {
                    Tag::Double(bits) => Some(f64::from_bits(*bits)),
                    _ => None,
                })
                .collect();
            Some(values?.as_chunks::<6>().0.to_vec())
        };
        Self::new(list("outline")?, list("collision")?).ok()
    }
}

fn build(boxes: &[[f64; 6]], collision: bool) -> Result<VoxelShape, ShapesRefusal> {
    if boxes.len() > MAX_BOXES {
        return Err(ShapesRefusal::TooManyBoxes {
            collision,
            count: boxes.len(),
        });
    }
    let mut shape = VoxelShape::empty();
    for (index, b) in boxes.iter().enumerate() {
        if b.iter().any(|v| !v.is_finite()) {
            return Err(ShapesRefusal::NotFinite { collision, index });
        }
        if (0..3).any(|axis| b[axis] > b[axis + 3]) {
            return Err(ShapesRefusal::InvertedBox { collision, index });
        }
        let one = VoxelShape::from_box(Aabb::new(
            Vec3::new(b[0], b[1], b[2]),
            Vec3::new(b[3], b[4], b[5]),
        ))
        .map_err(|_| ShapesRefusal::Unbuildable)?;
        if one.is_empty() {
            continue;
        }
        shape = shape
            .join_unoptimized(&one, ShapeOp::OR)
            .map_err(|_| ShapesRefusal::Unbuildable)?;
    }
    Ok(shape)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_are_checked_never_clamped_and_thin_ones_are_empty() {
        let half = [0.0, 0.0, 0.0, 1.0, 0.5, 1.0];
        let shapes =
            PublishedShapes::new(vec![half], vec![half, [0.0, 0.0, 0.0, 1.0, 0.0, 1.0]]).unwrap();
        assert_eq!(
            shapes
                .collision_shape()
                .bounds()
                .unwrap()
                .max(horizon_core::geometry::Axis::Y),
            0.5
        );
        assert_eq!(shapes.collision().len(), 2, "kept as published");
        assert!(
            PublishedShapes::new(vec![], vec![])
                .unwrap()
                .collision_shape()
                .is_empty()
        );
        let beyond = PublishedShapes::new(vec![], vec![[0.0, 0.0, 0.0, 1.0, 1.5, 1.0]]).unwrap();
        assert_eq!(
            beyond
                .collision_shape()
                .bounds()
                .unwrap()
                .max(horizon_core::geometry::Axis::Y),
            1.5,
            "not clamped"
        );
        assert!(
            !beyond.collision_out_of_reach(),
            "one block out through a face: found, as a fence's top is"
        );
        for out in [
            [0.0, 0.0, 0.0, 1.5, 1.0, 1.5],
            [-0.5, -0.5, -0.5, 0.5, 0.5, 0.5],
            [0.0, 0.0, 0.0, 1.0, 2.5, 1.0],
        ] {
            assert!(
                PublishedShapes::new(vec![], vec![out])
                    .unwrap()
                    .collision_out_of_reach(),
                "{out:?}: past an edge, a corner, or more than a block out"
            );
        }
        assert_eq!(
            PublishedShapes::new(vec![half; MAX_BOXES + 1], vec![]),
            Err(ShapesRefusal::TooManyBoxes {
                collision: false,
                count: MAX_BOXES + 1
            })
        );
        assert_eq!(
            PublishedShapes::new(vec![], vec![half, [0.0, f64::NAN, 0.0, 1.0, 1.0, 1.0]]),
            Err(ShapesRefusal::NotFinite {
                collision: true,
                index: 1
            })
        );
        assert_eq!(
            PublishedShapes::new(vec![], vec![[0.0, 0.6, 0.0, 1.0, 0.5, 1.0]]),
            Err(ShapesRefusal::InvertedBox {
                collision: true,
                index: 0
            })
        );
    }

    #[test]
    fn the_saved_form_reads_back_the_same() {
        let shapes = PublishedShapes::new(
            vec![[0.0, 0.0, 0.0, 1.0, 0.25, 1.0]],
            vec![
                [-0.5, 0.0, 0.0, 1.0, 0.5, 1.0],
                [0.0, 0.0, 0.0, 0.5, 1.0, 0.5],
            ],
        )
        .unwrap();
        assert_eq!(PublishedShapes::from_tag(&shapes.to_tag()), Some(shapes));
        assert_eq!(PublishedShapes::from_tag(&Compound::new()), None);
    }
}
