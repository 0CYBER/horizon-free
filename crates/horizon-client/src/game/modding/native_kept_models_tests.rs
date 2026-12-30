//! The kept draw (`native_kept_models`) gives exactly the vertices of `draw_model_part`.
use super::kept_models::KeptTree;
use super::native_block_entity_draw::{BlockEntityDraw, draw_model_part};
use super::native_kept_models::{draw_kept_tree, overrides};
use glam::{Mat4, Vec3};
use horizon_client::hud::Rect;
use horizon_core::geometry::Direction as Face;
use mod_api::{
    CubeListBuilder, KEPT_MODEL_MAX_PARTS, KeptModelPart, LayerDefinition, MeshDefinition,
    ModelPart, PartOverride, PartPose,
};

fn sprite() -> Rect {
    Rect {
        u0: 0.5,
        v0: 0.25,
        u1: 0.75,
        v1: 0.5,
        w: 16,
        h: 16,
    }
}

fn draw() -> BlockEntityDraw {
    BlockEntityDraw::posed(
        0.0,
        0,
        0xF0F0,
        [0; 3],
        Mat4::from_translation(Vec3::new(10.0, 0.5, -3.0)),
        (Vec3::new(0.2, 1.0, -0.7), Vec3::new(-0.2, 1.0, 0.7)),
        Vec::new(),
    )
}

/// A body with a turned, scaled arm and its hand, a head with a hat that skips drawing its
/// own faces but not its child's, and an empty leaf.
fn model() -> ModelPart {
    let mut mesh = MeshDefinition::new();
    let root = mesh.root();
    let cube = || CubeListBuilder::create().add_box([-2.0, 0.0, -2.0], [4.0, 12.0, 4.0]);
    let body = mesh.add_or_replace_child(root, "body", cube(), PartPose::offset(0.0, 1.0, 0.0));
    let arm = mesh.add_or_replace_child(
        body,
        "arm",
        cube(),
        PartPose::offset_and_rotation(5.0, 2.0, 0.0, -0.4, 0.3, 0.1),
    );
    mesh.add_or_replace_child(
        arm,
        "hand",
        CubeListBuilder::create().add_box_faces([0.0; 3], [4.0; 3], &[Face::South, Face::Up]),
        PartPose::offset(0.0, 10.0, 0.0),
    );
    let head = mesh.add_or_replace_child(root, "head", cube(), PartPose::rotation(0.0, 1.2, 0.0));
    mesh.add_or_replace_child(head, "hat", cube(), PartPose::ZERO);
    mesh.add_or_replace_child(root, "empty", CubeListBuilder::create(), PartPose::ZERO);
    let mut model = LayerDefinition::create(mesh, 64, 64).bake_root();
    let arm = model
        .get_child_mut("body")
        .unwrap()
        .get_child_mut("arm")
        .unwrap();
    (arm.x_scale, arm.y_scale) = (1.5, 0.75);
    model.get_child_mut("head").unwrap().skip_draw = true;
    model
}

fn bytes(draw: BlockEntityDraw) -> Vec<u8> {
    bytemuck::cast_slice(&draw.into_vertices()).to_vec()
}

fn by_model_part(model: &ModelPart) -> Vec<u8> {
    let mut d = draw();
    draw_model_part(&mut d, model, sprite(), 0xC0_FFEE);
    bytes(d)
}

fn by_handle(model: &ModelPart, parts: &[PartOverride]) -> Vec<u8> {
    let tree = KeptTree::flatten(model).unwrap();
    let poses = overrides(&tree, tree.parts.len() as u32, parts).unwrap();
    let mut d = draw();
    draw_kept_tree(&mut d, &tree, &poses, sprite(), 0xC0_FFEE);
    bytes(d)
}

#[test]
fn a_kept_tree_draws_exactly_the_vertices_of_model_part() {
    let model = model();
    let drawn = by_model_part(&model);
    assert!(!drawn.is_empty());
    assert_eq!(by_handle(&model, &[]), drawn);
}

/// Poses for one draw give what `load_pose` on a copy gives, and the kept tree is not changed.
#[test]
fn overrides_draw_as_a_copy_posed_with_load_pose() {
    let model = model();
    let arm_pose = PartPose::offset_and_rotation(4.0, 3.0, 1.0, 1.1, -0.2, 0.0);
    let head_pose = PartPose::rotation(0.3, -0.5, 0.2);
    let mut posed = model.clone();
    let arm = posed
        .get_child_mut("body")
        .unwrap()
        .get_child_mut("arm")
        .unwrap();
    arm.load_pose(arm_pose);
    posed.get_child_mut("head").unwrap().load_pose(head_pose);
    let parts = [
        PartOverride::new(model.part_index("head").unwrap(), PartPose::ZERO, true),
        PartOverride::new(model.part_index("body/arm").unwrap(), arm_pose, true),
        PartOverride::new(model.part_index("head").unwrap(), head_pose, true),
    ];
    assert_eq!(by_handle(&model, &parts), by_model_part(&posed));
    assert_eq!(by_handle(&model, &[]), by_model_part(&model));
}

#[test]
fn a_hidden_part_hides_its_children_in_that_draw_only() {
    let model = model();
    let mut hidden = model.clone();
    hidden
        .get_child_mut("body")
        .unwrap()
        .get_child_mut("arm")
        .unwrap()
        .visible = false;
    let arm = model.part_index("body/arm").unwrap();
    let pose = model
        .get_child("body")
        .unwrap()
        .get_child("arm")
        .unwrap()
        .store_pose();
    let parts = [PartOverride::new(arm, pose, false)];
    assert_eq!(by_handle(&model, &parts), by_model_part(&hidden));
    assert!(by_handle(&model, &parts).len() < by_model_part(&model).len());
    // A part kept hidden shows when a draw says so.
    let shown = [PartOverride::new(arm, pose, true)];
    let tree = KeptTree::flatten(&hidden).unwrap();
    let mut d = draw();
    draw_kept_tree(
        &mut d,
        &tree,
        &overrides(&tree, tree.parts.len() as u32, &shown).unwrap(),
        sprite(),
        0xC0_FFEE,
    );
    assert_eq!(bytes(d), by_model_part(&model));
}

/// A list in an order other than depth first: an override's index is the part's place in the
/// list, and the draw is the tree's.
#[test]
fn a_part_list_draws_and_poses_by_its_own_indices() {
    let model = model();
    let mut list = KeptModelPart::from_tree(&model);
    // Depth first is root, body, arm, hand, head, hat, empty: move `head` before `arm`,
    // still after its own parent, and keep `hand` naming `arm` and `hat` naming `head`.
    let head = list.remove(4);
    list.insert(2, head);
    list[4].parent = Some(3);
    list[5].parent = Some(2);
    let tree = KeptTree::from_parts(&list).unwrap();
    let pose = PartPose::rotation(0.3, -0.5, 0.2);
    let poses = overrides(&tree, 7, &[PartOverride::new(2, pose, true)]).unwrap();
    let mut d = draw();
    draw_kept_tree(&mut d, &tree, &poses, sprite(), 0xC0_FFEE);
    let mut posed = model.clone();
    posed.get_child_mut("head").unwrap().load_pose(pose);
    assert_eq!(bytes(d), by_model_part(&posed));
}

#[test]
fn a_bad_override_refuses_the_draw() {
    let tree = KeptTree::flatten(&model()).unwrap();
    let parts = tree.parts.len() as u32;
    let one = |index| PartOverride::new(index, PartPose::ZERO, true);
    assert!(overrides(&tree, parts, &[one(parts - 1)]).is_some());
    assert!(overrides(&tree, parts, &[one(parts)]).is_none());
    // A stale `KeptModel` (kept before its id was re-kept with more parts) refuses an index
    // at or past its own count, though the tree now has that part.
    assert!(overrides(&tree, parts - 1, &[one(parts - 1)]).is_none());
    assert!(overrides(&tree, parts - 1, &[one(parts)]).is_none());
    let mut nan = PartPose::ZERO;
    nan.z_rot = f32::NAN;
    assert!(overrides(&tree, parts, &[PartOverride::new(1, nan, true)]).is_none());
    let many = vec![PartOverride::new(0, PartPose::ZERO, true); KEPT_MODEL_MAX_PARTS as usize + 1];
    assert!(overrides(&tree, parts, &many).is_none());
}
