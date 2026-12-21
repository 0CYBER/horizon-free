use super::*;
use horizon_client::voxel_occlusion::Culler;

fn vertex(pos: [f32; 3]) -> Vertex {
    Vertex {
        pos,
        uv: [0.0; 2],
        layer: 0,
        color: u32::MAX,
        light: 0,
        normal: [0; 4],
        glint_uv: [0.0; 2],
    }
}

/// `Entity.setViewScale`: the entity distance option times the render
/// distance's boost — 1 at eight chunks, 1.5 at twelve, 2.5 at twenty.
#[test]
fn view_scale_follows_the_render_distance() {
    assert_eq!(entity_view_scale(4, 1.0), 1.0);
    assert_eq!(entity_view_scale(8, 1.0), 1.0);
    assert_eq!(entity_view_scale(12, 1.0), 1.5);
    assert_eq!(entity_view_scale(20, 1.0), 2.5);
    assert_eq!(entity_view_scale(32, 1.0), 2.5);
    assert_eq!(entity_view_scale(12, 0.5), 0.75);
}

/// `Entity.shouldRenderAtSqrDistance`: a chicken's box (0.4 by 0.7 by
/// 0.4) is drawn up to 48 blocks away at the vanilla defaults.
#[test]
fn small_mobs_use_the_mean_edge_for_render_distance() {
    let range = default_range(glam::DVec3::new(0.4, 0.7, 0.4), entity_view_scale(12, 1.0));
    assert_eq!(range, 48.0);
}

/// Dropped items keep their 0.25-block box, so their default range scales
/// with the render distance but never exceeds the vanilla clamp.
#[test]
fn dropped_items_use_their_small_render_box() {
    let item = glam::DVec3::splat(0.25);
    assert_eq!(default_range(item, entity_view_scale(12, 1.0)), 24.0);
    assert_eq!(default_range(item, entity_view_scale(16, 1.0)), 32.0);
    assert_eq!(default_range(item, entity_view_scale(32, 1.0)), 40.0);
}

#[test]
fn invalid_render_sizes_fail_open_to_one_block() {
    let range = default_range(
        glam::DVec3::new(f64::NAN, 0.7, 0.4),
        entity_view_scale(12, 1.0),
    );
    assert_eq!(range, 96.0);
}

#[test]
fn culling_decisions_only_hide_after_a_confirmed_occlusion() {
    assert!(!EntityCullDecision::Bypass.hides_entity());
    assert!(!EntityCullDecision::CheckVertices.hides_entity());
    assert!(!EntityCullDecision::Pending.hides_entity());
    assert!(EntityCullDecision::Hidden.hides_entity());
}

#[test]
fn coarse_aabb_and_mesh_paths_agree_for_a_complete_wall() {
    let camera = [0.0; 3];
    let bounds = Aabb::new(Vec3::new(8.0, -1.0, -1.0), Vec3::new(10.0, 1.0, 1.0));
    let wall = |pos: [i32; 3]| pos[0] == 4;
    assert!(Culler::new(camera, 1_000).hidden_bounds(bounds, wall));

    let mesh = [vertex([8.0, -1.0, -1.0]), vertex([10.0, 1.0, 1.0])];
    assert!(Culler::new(camera, 1_000).hidden(&mesh, 0, wall));
}

#[test]
fn partial_wall_and_budget_exhaustion_fail_open() {
    let bounds = [8.0, -4.0, -4.0];
    let max = [10.0, 4.0, 4.0];
    let culler = Culler::new([0.0; 3], 1_000);
    assert!(!culler.occluded(bounds, max, |pos| {
        pos[0] == 4 && !(pos[1] == 1 && pos[2] == 1)
    }));

    let exhausted = Culler::new([0.0; 3], 1);
    assert!(!exhausted.occluded(bounds, max, |_| true));
}

#[test]
fn mesh_culling_keeps_geometry_before_the_entity_prefix() {
    let prefix = vertex([0.0; 3]);
    let mesh = [vertex([8.0, -1.0, -1.0]), vertex([10.0, 1.0, 1.0])];
    let mut vertices = vec![prefix];
    vertices.extend(mesh);
    let hidden = Culler::new([0.0; 3], 1_000).cull_vertices(&mut vertices, 1, |pos| pos[0] == 4);
    assert!(hidden);
    assert_eq!(vertices.len(), 1);
    assert_eq!(vertices[0].pos, prefix.pos);
}

/// The cave-culling graph hides an entity only when it knows every section the entity's bounds
/// touch is out of reach: one reached or unknown section keeps it.
#[test]
fn entities_hide_only_when_every_touched_section_is_unreached() {
    let bounds = |x: f64| Aabb::new(Vec3::new(x, 70.0, 5.0), Vec3::new(x + 0.6, 71.8, 5.6));
    // Well inside section (0, 8, 0) with bottom_y -64: one section.
    let mut asked = Vec::new();
    assert!(sections_unreached(bounds(5.0), -64, |key| {
        asked.push(key);
        Some(false)
    }));
    assert_eq!(asked, vec![(0, 8, 0)]);
    assert!(!sections_unreached(bounds(5.0), -64, |_| Some(true)));
    assert!(!sections_unreached(bounds(5.0), -64, |_| None));
    // On a section edge the half-block border reaches the neighbour: both must be unreached.
    let edge = |reached: (i32, i32, i32)| {
        sections_unreached(bounds(15.8), -64, |key| Some(key == reached))
    };
    assert!(!edge((0, 8, 0)));
    assert!(!edge((1, 8, 0)));
    assert!(sections_unreached(bounds(15.8), -64, |_| Some(false)));
    // Not finite: left to the per-entity path.
    assert!(!sections_unreached(bounds(f64::NAN), -64, |_| Some(false)));
}

/// A block entity is culled by its block grown by the frustum test's one block of margin, so a
/// chest on a section's edge also asks for the neighbouring section.
#[test]
fn block_entities_ask_for_the_sections_their_margin_touches() {
    let mut asked = std::collections::BTreeSet::new();
    assert!(sections_unreached(
        block_entity_cull_bounds([8, 8, 8]),
        0,
        |key| {
            asked.insert(key);
            Some(false)
        }
    ));
    assert_eq!(asked.len(), 1, "{asked:?}");
    asked.clear();
    assert!(sections_unreached(
        block_entity_cull_bounds([16, 16, 0]),
        0,
        |key| {
            asked.insert(key);
            Some(false)
        }
    ));
    assert_eq!(asked.len(), 8, "{asked:?}");
}
