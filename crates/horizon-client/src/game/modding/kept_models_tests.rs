//! The kept models' store (`kept_models`): handles, owners, limits and the flat form.
use super::kept_models::{KeptModels, KeptTree};
use mod_api::{
    Identifier, KEPT_MODEL_MAX_PARTS, KEPT_MODEL_MAX_POLYGONS, KEPT_MODEL_MOD_MODELS,
    KEPT_MODEL_MOD_POLYGONS, KeptModelError, KeptModelPart, KeptModelPartsError, ModelPart,
    ModelPolygon, ModelVertex, PartPose,
};

fn id(text: &str) -> Identifier {
    Identifier::parse(text).unwrap()
}

/// A face whose corners are `at` texels from the origin.
fn face(at: f32) -> ModelPolygon {
    let v = |x: f32, y: f32| ModelVertex::new([x + at, y, 0.0], x / 16.0, y / 16.0);
    ModelPolygon::new(
        [v(0.0, 0.0), v(0.0, 16.0), v(16.0, 16.0), v(16.0, 0.0)],
        [0.0, 0.0, -1.0],
    )
}

/// A part with `faces` faces and the `children` given.
fn part(faces: usize, children: Vec<(String, ModelPart)>) -> ModelPart {
    ModelPart::new(
        (0..faces).map(|i| face(i as f32)).collect(),
        children,
        PartPose::offset(1.0, 2.0, 3.0),
    )
}

/// A root with `n` faces spread over parts of at most 1024 faces each.
fn faces(n: usize) -> ModelPart {
    let mut children = Vec::new();
    let mut left = n;
    while left > 0 {
        let take = left.min(1024);
        children.push((format!("p{}", children.len()), part(take, Vec::new())));
        left -= take;
    }
    part(0, children)
}

/// A list part under `parent` with `faces` faces.
fn listed(parent: Option<u32>, faces: usize) -> KeptModelPart {
    let faces = (0..faces).map(|i| face(i as f32)).collect();
    KeptModelPart::new(parent, PartPose::offset(1.0, 2.0, 3.0), faces)
}

#[test]
fn a_part_list_keeps_the_tree_it_lists_in_any_parent_first_order() {
    let arm = part(2, vec![("hand".into(), part(3, Vec::new()))]);
    let tree = part(
        1,
        vec![("arm".into(), arm), ("head".into(), part(4, Vec::new()))],
    );
    let flat = KeptTree::flatten(&tree).unwrap();
    assert_eq!(
        KeptTree::from_parts(&KeptModelPart::from_tree(&tree)),
        Ok(flat.clone())
    );
    // Level by level (root, arm, head, hand) is the same tree, each index at its own part.
    let levels = [
        listed(None, 1),
        listed(Some(0), 2),
        listed(Some(0), 4),
        listed(Some(1), 3),
    ];
    let kept = KeptTree::from_parts(&levels).unwrap();
    assert_eq!((kept.parts, kept.polygons), (flat.parts, flat.polygons));
    assert_eq!(kept.slots, [0, 1, 3, 2]);
}

#[test]
fn a_part_list_that_is_not_one_tree_is_refused() {
    let bad = |list: &[KeptModelPart], part| {
        assert_eq!(
            KeptTree::from_parts(list),
            Err(KeptModelPartsError::BadParent { part })
        );
    };
    bad(&[], 0);
    bad(&[listed(Some(0), 0)], 0);
    bad(&[listed(None, 0), listed(None, 0)], 1);
    bad(&[listed(None, 0), listed(Some(1), 0)], 1);
    // A cycle of two has a parent that comes after its part.
    bad(
        &[listed(None, 0), listed(Some(2), 0), listed(Some(1), 0)],
        1,
    );
    bad(&[listed(None, 0), listed(Some(u32::MAX), 0)], 1);
}

#[test]
fn a_part_list_keeps_the_limits_of_a_tree() {
    let chain =
        |n: u32| -> Vec<KeptModelPart> { (0..n).map(|i| listed(i.checked_sub(1), 0)).collect() };
    let longest = KeptTree::from_parts(&chain(KEPT_MODEL_MAX_PARTS)).unwrap();
    assert_eq!(
        longest.parts.last().unwrap().depth,
        KEPT_MODEL_MAX_PARTS - 1
    );
    let mut nan = vec![listed(None, 0)];
    nan[0].pose.y_rot = f32::NAN;
    let over_faces = [listed(None, KEPT_MODEL_MAX_POLYGONS as usize + 1)];
    for (list, error) in [
        (
            chain(KEPT_MODEL_MAX_PARTS + 1),
            KeptModelError::TooManyParts,
        ),
        (over_faces.to_vec(), KeptModelError::TooManyPolygons),
        (nan, KeptModelError::NotFinite),
    ] {
        assert_eq!(
            KeptTree::from_parts(&list),
            Err(KeptModelPartsError::Kept(error))
        );
    }
    let mut store = KeptModels::default();
    assert_eq!(
        store.keep_parts(Some("a"), &id("b:body"), &chain(1)),
        Err(KeptModelPartsError::Kept(KeptModelError::NotOwned))
    );
    assert_eq!(
        store
            .keep_parts(Some("a"), &id("a:body"), &chain(20))
            .unwrap()
            .parts,
        20
    );
}

#[test]
fn keeping_an_id_again_answers_the_same_handle_with_the_new_tree() {
    let mut store = KeptModels::default();
    let first = store
        .keep(Some("a"), &id("a:body"), &part(1, Vec::new()))
        .unwrap();
    assert_eq!(first.parts, 1);
    let two = part(2, vec![("arm".into(), part(1, Vec::new()))]);
    let again = store.keep(Some("a"), &id("a:body"), &two).unwrap();
    assert_eq!(again.handle, first.handle);
    assert_eq!(again.parts, 2);
    assert_eq!(
        store.tree(first.handle),
        Some(&KeptTree::flatten(&two).unwrap())
    );
    let other = store.keep(Some("a"), &id("a:legs"), &two).unwrap();
    assert_ne!(other.handle, first.handle);
}

#[test]
fn a_freed_handle_is_unknown_and_never_comes_back() {
    let mut store = KeptModels::default();
    let first = store
        .keep(Some("a"), &id("a:body"), &part(1, Vec::new()))
        .unwrap();
    store.free(Some("a"), &id("a:body")).unwrap();
    assert!(store.tree(first.handle).is_none());
    assert_eq!(
        store.free(Some("a"), &id("a:body")),
        Err(KeptModelError::Unknown)
    );
    let next = store
        .keep(Some("a"), &id("a:body"), &part(1, Vec::new()))
        .unwrap();
    assert_ne!(next.handle, first.handle);
}

#[test]
fn a_mod_keeps_and_frees_only_in_its_own_namespace() {
    let mut store = KeptModels::default();
    let tree = part(1, Vec::new());
    for (owner, name) in [
        (Some("a"), "b:thing"),
        (Some("a"), "minecraft:thing"),
        (None, "a:thing"),
    ] {
        assert_eq!(
            store.keep(owner, &id(name), &tree),
            Err(KeptModelError::NotOwned)
        );
    }
    store.keep(Some("b"), &id("b:thing"), &tree).unwrap();
    assert_eq!(
        store.free(Some("a"), &id("b:thing")),
        Err(KeptModelError::NotOwned)
    );
    assert_eq!(
        store.free(None, &id("b:thing")),
        Err(KeptModelError::NotOwned)
    );
}

#[test]
fn a_tree_past_its_limits_is_refused_and_nothing_is_kept() {
    let mut store = KeptModels::default();
    let wide = |n: u32| {
        part(
            0,
            (1..n)
                .map(|i| (format!("p{i}"), part(0, Vec::new())))
                .collect(),
        )
    };
    assert_eq!(
        wide(KEPT_MODEL_MAX_PARTS).part_count(),
        KEPT_MODEL_MAX_PARTS
    );
    assert!(
        store
            .keep(Some("a"), &id("a:max"), &wide(KEPT_MODEL_MAX_PARTS))
            .is_ok()
    );
    assert_eq!(
        store.keep(Some("a"), &id("a:wide"), &wide(KEPT_MODEL_MAX_PARTS + 1)),
        Err(KeptModelError::TooManyParts)
    );
    // A chain past the limit deep (not just wide) is refused the same way.
    let mut deep = part(0, Vec::new());
    for _ in 0..KEPT_MODEL_MAX_PARTS + 1 {
        deep = part(0, vec![("down".into(), deep)]);
    }
    assert_eq!(
        store.keep(Some("a"), &id("a:deep"), &deep),
        Err(KeptModelError::TooManyParts)
    );
    let max = KEPT_MODEL_MAX_POLYGONS as usize;
    assert!(store.keep(Some("a"), &id("a:full"), &faces(max)).is_ok());
    assert_eq!(
        store.keep(Some("a"), &id("a:many"), &faces(max + 1)),
        Err(KeptModelError::TooManyPolygons)
    );
    let mut nan = part(1, Vec::new());
    nan.y_rot = f32::NAN;
    assert_eq!(
        store.keep(Some("a"), &id("a:nan"), &nan),
        Err(KeptModelError::NotFinite)
    );
    let mut bad = part(1, Vec::new());
    bad.polygons[0].vertices[2].pos[1] = f32::INFINITY;
    assert_eq!(
        store.keep(Some("a"), &id("a:bad"), &bad),
        Err(KeptModelError::NotFinite)
    );
    for name in ["a:wide", "a:deep", "a:many", "a:nan", "a:bad"] {
        assert_eq!(
            store.free(Some("a"), &id(name)),
            Err(KeptModelError::Unknown)
        );
    }
}

#[test]
fn a_mod_past_its_budget_is_refused_and_its_other_models_stay() {
    let mut store = KeptModels::default();
    let one = part(1, Vec::new());
    let mut first = None;
    for i in 0..KEPT_MODEL_MOD_MODELS {
        let kept = store
            .keep(Some("a"), &id(&format!("a:m{i}")), &one)
            .unwrap();
        first.get_or_insert(kept.handle);
    }
    assert_eq!(
        store.keep(Some("a"), &id("a:more"), &one),
        Err(KeptModelError::OverBudget)
    );
    // Replacing a model it holds is not one more; another mod has its own budget.
    assert!(store.keep(Some("a"), &id("a:m0"), &one).is_ok());
    assert!(store.keep(Some("b"), &id("b:m0"), &one).is_ok());
    assert!(store.tree(first.unwrap()).is_some());

    let mut store = KeptModels::default();
    let per = KEPT_MODEL_MAX_POLYGONS as usize;
    let whole = KEPT_MODEL_MOD_POLYGONS as usize / per;
    for i in 0..whole {
        store
            .keep(Some("a"), &id(&format!("a:f{i}")), &faces(per))
            .unwrap();
    }
    assert_eq!(
        store.keep(Some("a"), &id("a:one_more"), &faces(1)),
        Err(KeptModelError::OverBudget)
    );
}

/// The flat form: depth first, each part's subtree end and depth, faces in blocks.
#[test]
fn a_tree_flattens_depth_first_with_its_faces_in_blocks() {
    let c = part(1, vec![("d".into(), part(0, Vec::new()))]);
    let a = part(0, vec![("b".into(), part(2, Vec::new())), ("c".into(), c)]);
    let root = part(0, vec![("a".into(), a)]);
    let tree = KeptTree::flatten(&root).unwrap();
    let shape: Vec<_> = tree
        .parts
        .iter()
        .map(|p| (p.depth, p.end, p.polygons.clone()))
        .collect();
    assert_eq!(
        shape,
        [
            (0, 5, 0..0),
            (1, 5, 0..0),
            (2, 3, 0..2),
            (2, 5, 2..3),
            (3, 5, 3..3)
        ]
    );
    assert_eq!(root.part_index("a/c/d"), Some(4));
    assert_eq!(tree.polygons[1].corners[2], [17.0 / 16.0, 1.0, 0.0]);
    assert_eq!(tree.parts[0].pose, PartPose::offset(1.0, 2.0, 3.0));
}
