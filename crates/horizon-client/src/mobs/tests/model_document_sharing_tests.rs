use super::*;

fn part_dump(part: &Part) -> String {
    format!("{part:?}")
}

/// The startup reads `entity-models.json` once and hands the same document
/// to every model loader; reading it again per loader must build the same
/// types, model for model and layer for layer.
#[test]
fn a_shared_document_builds_the_same_types() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("entity-models.json").exists() {
        return;
    }
    let document = EntityModelDocument::load(&root).unwrap();
    let shared = MobTypes::load_with_document(&root, &document).unwrap();
    let independent = MobTypes::load(&root).unwrap();
    assert_eq!(shared.types.len(), independent.types.len());
    for (id, independent) in &independent.types {
        let shared = shared.types.get(id).unwrap_or_else(|| panic!("{id}"));
        assert_eq!(independent.id, shared.id);
        assert_eq!(independent.species, shared.species);
        assert_eq!(
            (
                independent.width,
                independent.height,
                independent.eye_height,
            ),
            (shared.width, shared.height, shared.eye_height)
        );
        assert_eq!(independent.attributes, shared.attributes);
        assert_eq!(independent.item_stack_limits, shared.item_stack_limits);
        assert_eq!(
            part_dump(&independent.model),
            part_dump(&shared.model),
            "{id} model"
        );
        let mut independent_layers: Vec<_> = independent.layers.iter().collect();
        let mut shared_layers: Vec<_> = shared.layers.iter().collect();
        independent_layers.sort_by_key(|(key, _)| key.as_str());
        shared_layers.sort_by_key(|(key, _)| key.as_str());
        assert_eq!(independent_layers.len(), shared_layers.len(), "{id} layers");
        for ((independent_key, independent_part), (shared_key, shared_part)) in
            independent_layers.into_iter().zip(shared_layers)
        {
            assert_eq!(independent_key, shared_key, "{id} layer key");
            assert_eq!(
                part_dump(independent_part),
                part_dump(shared_part),
                "{id} layer {independent_key}"
            );
        }
    }
}
