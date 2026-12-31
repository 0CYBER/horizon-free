//! Swept and static lava-cauldron contact checks for entities.
use super::*;

/// `LavaCauldronBlock.getEntityInsideCollisionShape`: the cauldron's solid
/// shape plus its contents (12 pixels wide, from 4 through 15 pixels high).
/// In particular, the rim and feet count too, but air above the contents does not.
/// No cell is read when `near` (the box's [`crate::block_contact::contacts_around`])
/// holds no lava cauldron.
pub(crate) fn lava_cauldron_contacts(
    world: &World,
    facts: &BlockFacts,
    bounds: Aabb,
    near: u16,
) -> usize {
    use horizon_items::blocks::contact::LAVA_CAULDRON;
    if near & LAVA_CAULDRON == 0 {
        return 0;
    }
    let mut contacts = 0;
    let (lo, hi) = crate::block_contact::cells(bounds, f64::from(1e-5_f32));
    for x in lo[0]..=hi[0] {
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                if facts.contact(world.block(x, y, z)) & LAVA_CAULDRON == 0 {
                    continue;
                }
                if touches_lava_cauldron(BlockPos::new(x, y, z), bounds, Vec3::ZERO) {
                    contacts += 1;
                }
            }
        }
    }
    contacts
}

/// Whether `bounds` contacts the inside shape of the lava cauldron at
/// `(x, y, z)`: `LavaCauldronBlock.getEntityInsideCollisionShape`, the
/// cauldron's solid shape plus its contents (12 pixels wide, from 4 through
/// 15 pixels high). In particular, the rim and feet count too, but air above
/// the contents does not.
pub(crate) fn lava_cauldron_contact(bounds: Aabb, x: i32, y: i32, z: i32) -> bool {
    touches_lava_cauldron(BlockPos::new(x, y, z), bounds, Vec3::ZERO)
}

/// `Entity.checkInsideBlocks` for a vehicle's move. The first effects pass
/// walks the recorded move axis by axis; the second uses old to current.
pub fn swept_lava_cauldrons(
    world: &World,
    facts: &BlockFacts,
    bounds: impl Fn(Vec3) -> Aabb + Copy,
    from: Vec3,
    to: Vec3,
    original: Option<Vec3>,
) -> usize {
    if from == to {
        return lava_cauldron_contacts(
            world,
            facts,
            bounds(to),
            crate::block_contact::contacts_around(world, facts, bounds(to)),
        );
    }
    use horizon_items::blocks::contact::LAVA_CAULDRON;
    let mut hits = 0;
    crate::falling_block::inside_blocks(bounds, from, to, original, |p, _, start, end| {
        let inside = facts.contact(world.block(p.x, p.y, p.z)) & LAVA_CAULDRON != 0
            && touches_lava_cauldron(p, bounds(start), end.subtract(start));
        hits += usize::from(inside);
        inside
    });
    hits
}

/// `Entity.collidedWithShapeMovingFrom` for a lava cauldron reached by the
/// block walk. Only enumeration deflates the box, not this shape test.
pub fn touches_lava_cauldron(at: BlockPos, bounds: Aabb, delta: Vec3) -> bool {
    use horizon_core::geometry::ShapeOp;
    static SHAPE: std::sync::LazyLock<VoxelShape> = std::sync::LazyLock::new(|| {
        let cuboid = |x0, y0, z0, x1, y1, z1| {
            VoxelShape::from_box(Aabb::new(
                Vec3::new(x0 / 16.0, y0 / 16.0, z0 / 16.0),
                Vec3::new(x1 / 16.0, y1 / 16.0, z1 / 16.0),
            ))
            .expect("valid cauldron box")
        };
        let mut solid = VoxelShape::block();
        // AbstractCauldronBlock.SHAPE: the openings under its feet
        // and its hollow centre are cut out of the unit block.
        for hole in [
            cuboid(0.0, 0.0, 4.0, 16.0, 3.0, 12.0),
            cuboid(4.0, 0.0, 0.0, 12.0, 3.0, 16.0),
            cuboid(2.0, 0.0, 2.0, 14.0, 3.0, 14.0),
            cuboid(2.0, 4.0, 2.0, 14.0, 16.0, 14.0),
        ] {
            solid = solid
                .join(&hole, ShapeOp::ONLY_FIRST)
                .expect("valid cauldron cutout");
        }
        solid
            .join(&cuboid(2.0, 4.0, 2.0, 14.0, 15.0, 14.0), ShapeOp::OR)
            .expect("valid filled cauldron")
    });
    let local = bounds.move_by(Vec3::new(
        -f64::from(at.x),
        -f64::from(at.y),
        -f64::from(at.z),
    ));
    local.collided_along_vector(delta, SHAPE.boxes())
}
