//! Dismounting a passenger during a vehicle transition.
use crate::minecarts::{HEIGHT, Minecart};
use horizon_core::geometry::{Aabb, Axis, Vec3, VoxelShape, block_floor_height};

/// The first safe standing spot around a cart. Otherwise return its top and
/// whether there is headroom to change the rider's pose to standing there.
pub fn cart_dismount(
    cart: &Minecart,
    stand_width: f64,
    stand_height: f64,
    collision: impl Fn([i32; 3]) -> VoxelShape,
    can_dismount: impl Fn(Aabb) -> bool,
) -> (Vec3, bool) {
    let direction =
        (f64::from(cart.yaw) / 90.0 + 0.5).floor() as i32 + if cart.flipped { 3 } else { 1 };
    let (fx, fz) = [(0, 1), (-1, 0), (0, -1), (1, 0)][(direction & 3) as usize];
    let (rx, rz) = (-fz, fx);
    let offsets = [
        (rx, rz),
        (-rx, -rz),
        (rx - fx, rz - fz),
        (-rx - fx, -rz - fz),
        (fx + rx, fz + rz),
        (fx - rx, fz - rz),
        (-fx, -fz),
        (fx, fz),
    ];
    let [bx, by, bz] =
        [cart.position.x, cart.position.y, cart.position.z].map(|v| v.floor() as i32);
    let half = stand_width.min(1.0) / 2.0;
    for dy in [0, 1, -1] {
        for (dx, dz) in offsets {
            let p = [bx + dx, by + dy, bz + dz];
            let shape = collision(p);
            let below = collision([p[0], p[1] - 1, p[2]]);
            let floor = block_floor_height(&shape, || &below);
            if !floor.is_infinite() && floor < 1.0 {
                let at = Vec3::new(
                    f64::from(p[0]) + 0.5,
                    f64::from(p[1]) + floor,
                    f64::from(p[2]) + 0.5,
                );
                let bounds = Aabb::new(
                    Vec3::new(at.x - half, at.y, at.z - half),
                    Vec3::new(at.x + half, at.y + stand_height, at.z + half),
                );
                if can_dismount(bounds) {
                    return (at, true);
                }
            }
        }
    }
    // On top of the cart, in the standing pose when it fits under the
    // ceiling there (`DismountHelper.findCeilingFrom`).
    let top = cart.position.y + HEIGHT;
    let ty = top.floor() as i32;
    let blocks = (top - f64::from(ty) + stand_height).ceil() as i32;
    let ceiling = (0..blocks)
        .find_map(|y| {
            let shape = collision([bx, ty + y, bz]);
            (!shape.is_empty()).then(|| f64::from(ty + y) + shape.min(Axis::Y))
        })
        .unwrap_or(f64::INFINITY);
    (
        Vec3::new(cart.position.x, top, cart.position.z),
        top + stand_height <= ceiling,
    )
}
