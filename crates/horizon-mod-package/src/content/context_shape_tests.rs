use super::*;
#[test]
fn context_shape_selectors_and_tables_are_validated() {
    for selector in ["item", "player", "living", "other"] {
        for channel in ["outline_context_shapes", "collision_context_shapes"] {
            let text = format!(
                r#"{{"template":"minecraft:stone","{channel}":{{"{selector}":{{"default":[]}}}}}}"#
            );
            let _: BlockFile = serde_json::from_str(&text).unwrap();
        }
    }
    for selector in ["none", "Item", "minecraft:item", "entity"] {
        let text = format!(
            r#"{{"template":"minecraft:stone","collision_context_shapes":{{"{selector}":{{"default":[]}}}}}}"#
        );
        assert!(serde_json::from_str::<BlockFile>(&text).is_err());
    }
    let mut block = Block {
        template: "minecraft:stone".into(),
        ..Default::default()
    };
    let bad = BlockShapes(StateValues {
        property: String::new(),
        properties: vec![],
        values: BTreeMap::new(),
        default: Some(vec![[1., 0., 0., 0., 1., 1.]]),
    });
    block
        .outline_context_shapes
        .insert(ShapeEntityKind::Player, bad.clone());
    assert!(check_block(&block).is_err());
    block.outline_context_shapes.clear();
    block
        .collision_context_shapes
        .insert(ShapeEntityKind::Item, bad.clone());
    assert!(check_block(&block).is_err());
    block.collision_context_shapes.clear();
    block.interaction_shapes = Some(bad);
    assert!(check_block(&block).is_err());
}

#[test]
fn block_file_parses_scaffolding_collision_flag() {
    let plain: BlockFile = serde_json::from_str(r#"{"template":"minecraft:iron_block"}"#).unwrap();
    assert!(!plain.scaffolding_collision);
    let scaffold: BlockFile =
        serde_json::from_str(r#"{"template":"minecraft:iron_block","scaffolding_collision":true}"#)
            .unwrap();
    assert!(scaffold.scaffolding_collision);
}

#[test]
fn block_file_use_block_description_prefix_defaults_true_and_requires_item() {
    let plain: BlockFile = serde_json::from_str(r#"{"template":"minecraft:iron_block"}"#).unwrap();
    assert!(plain.use_block_description_prefix);
    let own: BlockFile = serde_json::from_str(
        r#"{"template":"minecraft:iron_block","use_block_description_prefix":false}"#,
    )
    .unwrap();
    assert!(!own.use_block_description_prefix);
    let invalid = Block {
        id: "bridges:oak/log_bridge".into(),
        template: "minecraft:iron_block".into(),
        item: false,
        own_item_name: true,
        ..Default::default()
    };
    assert!(
        check_block(&invalid)
            .unwrap_err()
            .contains("no item to name")
    );
}

#[test]
fn block_file_parses_and_validates_suspicious_stew_effects() {
    let plain: BlockFile = serde_json::from_str(r#"{"template":"minecraft:poppy"}"#).unwrap();
    assert!(plain.suspicious_stew_effects.is_empty());

    let flower: BlockFile = serde_json::from_str(
        r#"{"template":"minecraft:poppy","suspicious_stew_effects":[{"id":"minecraft:night_vision","duration":100},{"id":"glowing"}]}"#,
    )
    .unwrap();
    assert_eq!(
        flower.suspicious_stew_effects,
        vec![
            SuspiciousStewEffect {
                id: "minecraft:night_vision".into(),
                duration: 100,
            },
            SuspiciousStewEffect {
                id: "glowing".into(),
                duration: DEFAULT_SUSPICIOUS_STEW_DURATION,
            },
        ]
    );

    let mut block = Block {
        id: "test:bad_flower".into(),
        template: "minecraft:poppy".into(),
        suspicious_stew_effects: vec![SuspiciousStewEffect {
            id: "BAD:ID".into(),
            duration: 160,
        }],
        ..Default::default()
    };
    assert!(check_block(&block).is_err());

    block.suspicious_stew_effects = flower.suspicious_stew_effects;
    assert!(check_block(&block).is_ok());
    for duration in [0, -1] {
        block.suspicious_stew_effects[0].duration = duration;
        assert!(check_block(&block).unwrap_err().contains("duration"));
    }
}
