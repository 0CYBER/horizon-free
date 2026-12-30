//! Runtime binding of Blocks' suffocation definitions to the native registry, and the
//! questions every body asks of it (`Entity.isInWall`, `LocalPlayer.suffocatesAt`).
use crate::world::World;
use horizon_core::{
    geometry::{Aabb, ShapeOp, Vec3, VoxelShape},
    jmath::Floor,
};
use horizon_world::{
    block_collision::BlockCollisionRegistry,
    suffocation::{SuffocationDefinition, SuffocationRegistry},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
};

/// The predicates installed by Blocks' registrations. Predicate evaluation,
/// including full-shape tests and block entities, stays in SuffocationRegistry.
pub fn bind(
    collision: Arc<BlockCollisionRegistry>,
    causes_suffocation: &BTreeSet<String>,
) -> io::Result<SuffocationRegistry> {
    use SuffocationDefinition::*;
    let registry = collision.registry();
    let mut definitions = BTreeMap::new();
    for i in 0..registry.len() {
        let state = registry
            .state(horizon_world::registry::BlockStateId(i as u32))
            .unwrap();
        if definitions.contains_key(&state.name) {
            continue;
        }
        // `ShulkerBoxBlock` suffocates while its lid is shut. Asked of the
        // block's entity identity (`BlockEntityType.validBlocks`:
        // `minecraft:shulker_box`), before the name-suffix arms below so a
        // content block answers for its template and not for a suffix.
        let definition = if crate::containers::is_shulker_box_block(&state.name) {
            ClosedShulker
        } else {
            match state.name.strip_prefix("minecraft:") {
                Some("dirt_path" | "farmland" | "mud" | "soul_sand") => Always,
                Some("piston" | "sticky_piston") => NotExtendedPiston,
                Some("mangrove_roots" | "moving_piston") => Never,
                Some(name)
                    if name.ends_with("_leaves")
                        || name == "glass"
                        || name == "tinted_glass"
                        || name.ends_with("_stained_glass")
                        || name == "copper_grate"
                        || name.ends_with("_copper_grate") =>
                {
                    Never
                }
                _ => TaggedFullCollision,
            }
        };
        definitions.insert(state.name.clone(), definition);
    }
    SuffocationRegistry::new(collision, &definitions, causes_suffocation)
}

/// `Entity.isInWall` (minus the noPhysics early-out, which the caller applies): visit every cell
/// covered by the thin eye box (`AABB.ofSize(eye, width * 0.8, 1e-6, width * 0.8)`,
/// `BlockPos.betweenClosedStream`) and ask whether a suffocating collision shape intersects it.
/// Width multiplication is a float.
pub fn in_wall(
    width: f32,
    eye: [f64; 3],
    mut intersects: impl FnMut(i32, i32, i32, &Aabb) -> bool,
) -> bool {
    let side = f64::from(width * 0.8_f32);
    let half = [side / 2.0, 1.0e-6 / 2.0, side / 2.0];
    let lo = [0, 1, 2].map(|i| eye[i] - half[i]);
    let hi = [0, 1, 2].map(|i| eye[i] + half[i]);
    let bounds = Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    );
    let c0 = lo.map(|v| v.floor_i32());
    let c1 = hi.map(|v| v.floor_i32());
    (c0[0]..=c1[0])
        .any(|x| (c0[1]..=c1[1]).any(|y| (c0[2]..=c1[2]).any(|z| intersects(x, y, z, &bounds))))
}

/// The block at `[x, y, z]` `isSuffocating` and its collision shape, moved to its position,
/// shares volume with `bounds` (`Shapes.joinIsNotEmpty(..., Shapes.create(bounds), AND)`):
/// what `Entity.isInWall` and `CollisionGetter.collidesWithSuffocatingBlock` ask of each cell.
/// A shulker box is closed unless its block entity says otherwise, and a block whose block
/// entity published its collision (`BlockEntityShapes`) answers with that shape.
pub fn suffocating_shape_intersects(
    world: &World,
    suffocation: &SuffocationRegistry,
    [x, y, z]: [i32; 3],
    bounds: &Aabb,
) -> bool {
    let state = world.block(x, y, z);
    let collision = suffocation.collisions();
    let mut scene = crate::collisions::SceneCollisions {
        world,
        binding: collision,
        subject: None,
    };
    if !suffocation
        .is_suffocating(&mut scene, state, [x, y, z])
        .unwrap_or(false)
    {
        return false;
    }
    let Ok(shape) = collision.collision_shape(&mut scene, state, [x, y, z]) else {
        return false;
    };
    let Ok(other) = VoxelShape::from_box(*bounds) else {
        return false;
    };
    shape
        .moved(Vec3::new(f64::from(x), f64::from(y), f64::from(z)))
        .join_is_not_empty(&other, ShapeOp::AND)
        .unwrap_or(false)
}
