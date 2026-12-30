//! `DrawClientHost::keep_model`, `keep_model_parts` and `free_model`, and
//! `BlockEntityDrawContext::kept_model`, from a wasm mod: the host gets the whole tree once,
//! then each draw's handle and overrides as the guest sent them, and each refusal comes back by
//! name.
use super::*;
use mod_api::prelude::*;
use mod_api::{
    BlockEntityDrawContext, CubeListBuilder, Identifier, KeptModel, KeptModelError, KeptModelPart,
    KeptModelPartsError, LayerDefinition, MeshDefinition, ModelPart, PartOverride, PartPose,
};
use std::cell::RefCell;

/// A client that keeps one tree, under handle 7, and frees nothing.
#[derive(Default)]
struct Client {
    kept: RefCell<Vec<(Identifier, ModelPart)>>,
    lists: Vec<Vec<KeptModelPart>>,
}
impl mod_api::Host for Client {}
mod_api::impl_host_areas!(Client);
impl mod_api::ClientHost for Client {}
mod_api::impl_client_host_areas!(Client, except(draw));
impl DrawClientHost for Client {
    fn keep_model(
        &mut self,
        id: &Identifier,
        part: &ModelPart,
    ) -> Result<KeptModel, KeptModelError> {
        if id.namespace() != "wire_test" {
            return Err(KeptModelError::NotOwned);
        }
        self.kept.borrow_mut().push((id.clone(), part.clone()));
        Ok(KeptModel::new(7, part.part_count()))
    }
    fn keep_model_parts(
        &mut self,
        _: &Identifier,
        parts: &[KeptModelPart],
    ) -> Result<KeptModel, KeptModelPartsError> {
        if parts.is_empty() {
            return Err(KeptModelPartsError::BadParent { part: 0 });
        }
        self.lists.push(parts.to_vec());
        Ok(KeptModel::new(9, parts.len() as u32))
    }
    fn free_model(&mut self, _: &Identifier) -> Result<(), KeptModelError> {
        Err(KeptModelError::Unknown)
    }
}

/// The model submissions that reached the host. Only handle 7 is available.
#[derive(Default)]
struct Draw {
    kept: Vec<(KeptModel, Vec<PartOverride>, String, u32, bool)>,
    parts: Vec<(ModelPart, String, u32, bool)>,
}
impl BlockEntityDrawContext for Draw {
    fn model_part(&mut self, part: &ModelPart, _: &str, _: u32) -> bool {
        !part.is_empty() || part.children().next().is_some()
    }
    fn kept_model(
        &mut self,
        model: KeptModel,
        parts: &[PartOverride],
        sprite: &str,
        tint: u32,
    ) -> bool {
        self.kept_model_with_hurt_overlay(model, parts, sprite, tint, false)
    }
    fn model_part_with_hurt_overlay(
        &mut self,
        part: &ModelPart,
        sprite: &str,
        tint: u32,
        hurt: bool,
    ) -> bool {
        self.parts.push((part.clone(), sprite.into(), tint, hurt));
        self.model_part(part, sprite, tint)
    }
    fn kept_model_with_hurt_overlay(
        &mut self,
        model: KeptModel,
        parts: &[PartOverride],
        sprite: &str,
        tint: u32,
        hurt: bool,
    ) -> bool {
        self.kept
            .push((model, parts.to_vec(), sprite.into(), tint, hurt));
        model.handle == 7
    }
}

/// A body with an arm.
fn tree() -> ModelPart {
    let mut mesh = MeshDefinition::new();
    let root = mesh.root();
    let body = mesh.add_or_replace_child(
        root,
        "body",
        CubeListBuilder::create().add_box([-4.0, 0.0, -2.0], [8.0, 12.0, 4.0]),
        PartPose::offset(0.0, 1.0, 0.0),
    );
    mesh.add_or_replace_child(
        body,
        "arm",
        CubeListBuilder::create().add_box([0.0; 3], [4.0; 3]),
        PartPose::rotation(0.5, 0.0, 0.0),
    );
    LayerDefinition::create(mesh, 64, 64).bake_root()
}

#[test]
fn a_wasm_mods_kept_model_crosses_once_and_draws_by_handle_with_its_overrides() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let mut client = Client::default();
    let mut draw = Draw::default();
    let mut frame = boundary::Frame::default();
    frame.set_client_host_mut(&mut client);
    frame.set_block_entity_draw_context_mut(&mut draw);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: client, draw and their frame remain live for this synchronous transport.
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    let tree = tree();
    let id = Identifier::parse("wire_test:guard").unwrap();
    let model = guest::Guest.keep_model(&id, &tree).unwrap();
    assert_eq!(model, KeptModel::new(7, 3));
    assert_eq!(
        guest::Guest.keep_model(&Identifier::parse("other:guard").unwrap(), &tree),
        Err(KeptModelError::NotOwned)
    );
    assert_eq!(guest::Guest.free_model(&id), Err(KeptModelError::Unknown));
    // Forty joints in a chain, past what a `ModelPart` crosses with (#31203).
    let chain: Vec<_> = (0..40u32)
        .map(|i| KeptModelPart::new(i.checked_sub(1), PartPose::offset(0.0, 1.0, 0.0), vec![]))
        .collect();
    assert_eq!(
        guest::Guest.keep_model_parts(&id, &chain),
        Ok(KeptModel::new(9, 40))
    );
    assert_eq!(
        guest::Guest.keep_model_parts(&id, &[]),
        Err(KeptModelPartsError::BadParent { part: 0 })
    );
    let arm = PartOverride::new(
        tree.part_index("body/arm").unwrap(),
        PartPose::offset_and_rotation(1.0, 2.0, 3.0, -0.25, 0.5, 0.125),
        false,
    );
    assert!(BlockEntityDrawContext::kept_model(
        &mut guest::Guest,
        model,
        &[arm],
        "entity/villager/villager",
        0xFF8080
    ));
    for hurt in [true, false] {
        assert!(guest::Guest.model_part_with_hurt_overlay(&tree, "body", 0x103050, hurt));
        assert!(guest::Guest.kept_model_with_hurt_overlay(model, &[arm], "coat", 0x608090, hurt));
    }
    let other = KeptModel::new(8, 3);
    assert!(!BlockEntityDrawContext::kept_model(
        &mut guest::Guest,
        other,
        &[],
        "x",
        0
    ));
    assert!(!guest::Guest.kept_model_with_hurt_overlay(other, &[], "x", 0, true));
    guest::set_transport(None);
    assert_eq!(
        draw.parts,
        [
            (tree.clone(), "body".into(), 0x103050, true),
            (tree.clone(), "body".into(), 0x103050, false),
        ]
    );
    assert_eq!(*client.kept.borrow(), [(id, tree)]);
    assert_eq!(client.lists, [chain]);
    assert_eq!(
        draw.kept,
        [
            (
                model,
                vec![arm],
                "entity/villager/villager".into(),
                0xFF8080,
                false
            ),
            (model, vec![arm], "coat".into(), 0x608090, true),
            (model, vec![arm], "coat".into(), 0x608090, false),
            (other, vec![], "x".into(), 0, false),
            (other, vec![], "x".into(), 0, true),
        ]
    );
}

/// A guard-sized tree: 13 boxes of 6 faces under a root, as Armed Villagers' body.
fn guard() -> ModelPart {
    let mut mesh = MeshDefinition::new();
    let root = mesh.root();
    for i in 0..13 {
        mesh.add_or_replace_child(
            root,
            &format!("part{i}"),
            CubeListBuilder::create().add_box([-4.0, 0.0, -2.0], [8.0, 12.0, 4.0]),
            PartPose::offset(i as f32, 2.0, 0.0),
        );
    }
    LayerDefinition::create(mesh, 64, 64).bake_root()
}

/// Design D8 of Armed Villagers' `look-villager-skin`: 1000 draws of a guard's tree from a wasm
/// guest, the tree each time (`model_part`) against a handle with 7 overrides (`kept_model`).
/// Prints the times; run with `--ignored --nocapture`.
#[test]
#[ignore = "measure"]
fn measure_kept_model_against_model_part_over_the_wire() {
    mod_api::__private::initialize().unwrap();
    let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
    let mut draw = Draw::default();
    let mut frame = boundary::Frame::default();
    frame.set_block_entity_draw_context_mut(&mut draw);
    let mut cx = boundary::Cx::default();
    cx.frames.push(frame);
    let cx = RefCell::new(cx);
    guest::set_transport(Some(Rc::new(move |id, bytes| {
        let mut out = Writer::new();
        // SAFETY: draw and its frame remain live for this synchronous transport.
        unsafe { boundary::serve(id, &mut *cx.borrow_mut(), bytes, &mut out) }.unwrap();
        out.into_bytes()
    })));
    let tree = guard();
    let model = KeptModel::new(7, tree.part_count());
    let parts: Vec<_> = (1..8)
        .map(|i| PartOverride::new(i, PartPose::rotation(0.1 * i as f32, 0.2, 0.0), true))
        .collect();
    let sprite = "entity/villager/villager";
    let started = std::time::Instant::now();
    for _ in 0..1000 {
        assert!(BlockEntityDrawContext::model_part(
            &mut guest::Guest,
            &tree,
            sprite,
            0xFFFFFF
        ));
    }
    let by_tree = started.elapsed();
    let started = std::time::Instant::now();
    for _ in 0..1000 {
        assert!(BlockEntityDrawContext::kept_model(
            &mut guest::Guest,
            model,
            &parts,
            sprite,
            0xFFFFFF
        ));
    }
    let by_handle = started.elapsed();
    guest::set_transport(None);
    println!("1000 draws of a guard tree: model_part {by_tree:?}, kept_model {by_handle:?}");
}
