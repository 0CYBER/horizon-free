use super::{DATA_VERSION, JavaString, Limits, Tag, armor_stand_from_nbt, armor_stand_to_nbt};
use crate::entity_nbt::{EntityData, TemplateOrder};
use horizon_core::nbt::{NamedTag, SavedTag};
use horizon_world::{
    compression::Compression,
    registry::BlockRegistry,
    worldgen::structure::{
        EntityInfo, Rotation, StateTransforms, StructureTemplate,
        processor::{PlaceSettings, placed_entity},
        save_nbt,
        template_file::TemplateFile,
    },
};
use sha2::{Digest, Sha256};
use std::sync::Arc;

fn key(i: i32) -> String {
    (0..4)
        .map(|bit| if i & (1 << bit) == 0 { "Aa" } else { "BB" })
        .collect()
}

// The stands have equal data with opposite insertion orders.
// All 16 keys share one Java hash.
fn capture() -> (Vec<EntityInfo>, TemplateOrder) {
    let mut owners = EntityData::default();
    let mut stand = |id: i32, child: Option<Tag>| {
        let payload = SavedTag::compound((0..16).map(|i| {
            let i = if matches!(id, 2 | 4) { 15 - i } else { i };
            (
                JavaString::from(key(i).as_str()),
                SavedTag::from_value(Tag::Int(i)),
            )
        }));
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:armor_stand".into())),
            ("UUID", Tag::IntArray(vec![id; 4])),
            ("Pos", crate::save::doubles(&[1.5, 64.0, 2.5])),
            ("data", payload.value().clone()),
        ]);
        let stand = armor_stand_from_nbt(&tag, id as u32).unwrap();
        let mut saved = armor_stand_to_nbt(&stand, [id; 4], Some(&tag));
        if let (Tag::Compound(fields), Some(rider)) = (&mut saved, child) {
            fields.insert("Passengers".into(), Tag::List(vec![rider]));
        }
        owners.insert(Some([id; 4]), Arc::new(payload.through_codec()));
        saved
    };

    let third = stand(3, None);
    let middle = stand(2, Some(third));
    let root = stand(1, Some(middle));
    let last = stand(4, None);
    let mut order = TemplateOrder::default();
    let entities = [
        root,
        Tag::Compound(Default::default()),
        Tag::Compound(Default::default()),
        last,
    ]
    .into_iter()
    .map(|tag| {
        order.capture(&tag, &owners);
        let Tag::Compound(nbt) = tag else {
            unreachable!()
        };
        EntityInfo {
            pos: [1.5, 0.0, 2.5],
            block_pos: [1, 0, 2],
            nbt,
        }
    })
    .collect();
    (entities, order)
}

#[test]
fn template_entity_copies_match_vanilla_through_two_reopens() {
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        (
            "states",
            Tag::List(vec![Tag::compound([(
                "id",
                Tag::String("minecraft:air".into()),
            )])]),
        ),
        ("defaults", Tag::compound([("minecraft:air", Tag::Int(0))])),
    ]))
    .unwrap();
    let transforms = StateTransforms::from_json(
        r#"{"rotate":[[0,0,0]],"mirror":[[0,0]],"full_block":[false],"loot_containers":[],"block_entities":{}}"#, 1,
    ).unwrap();
    let (entities, mut order) = capture();
    let mut root = NamedTag {
        name: "".into(),
        tag: save_nbt(
            &registry,
            &transforms,
            [8; 3],
            Vec::new(),
            &entities,
            DATA_VERSION,
        ),
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stands.nbt");

    // 26.4.1 on a detached ServerLevel. StructureTemplate.fillEntityList
    // on three mounted armor stands followed by an independent fourth, and
    // NbtIo.write after each save. The digests cover every uncompressed
    // byte, including nested UUIDs and the two empty rider entries.
    // The integer streams are from saving the result of placeEntities.
    let fresh = (
        "8fbe0b8d878f63f31e64e9a03936dff8a75707b89cddc8aac96a22bfb0a8d994",
        [
            [12, 6, 1, 0, 8, 2, 4, 14, 10, 3, 11, 7, 15, 13, 5, 9],
            [3, 9, 14, 15, 7, 13, 11, 1, 5, 12, 4, 8, 0, 2, 10, 6],
        ],
    );
    let reopened = (
        "18ac932efd5e999e6e2e572007baaa9a74e618c5a30cab964f76e7eeddeb48b3",
        [
            [12, 6, 1, 0, 8, 2, 4, 14, 10, 3, 13, 5, 9, 11, 7, 15],
            [3, 9, 14, 15, 7, 13, 11, 1, 5, 12, 2, 10, 6, 4, 8, 0],
        ],
    );
    for (digest, expected) in [fresh, reopened, fresh] {
        let file = TemplateFile::save_ordered(&root, &order).unwrap();
        let bytes = file.stored().unwrap();
        let raw = Compression::Gzip
            .decode(&bytes, Limits::templates().max_bytes)
            .unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(raw)), digest);

        let template = StructureTemplate::from_nbt(&root.tag, &registry, &transforms);
        let placed = template
            .entities
            .into_iter()
            .map(|e| placed_entity(e, [8, 64, 0], &PlaceSettings::new(Rotation::None)))
            .collect();
        let actors: Vec<_> = order.placed(placed).collect();
        assert_eq!(actors.len(), 2);
        for ((actor, mut data), expected) in actors.into_iter().zip(expected) {
            assert!(actor.get("UUID").is_none());
            assert!(actor.get("Passengers").is_none());
            assert_eq!(
                actor.get("Pos"),
                Some(&crate::save::doubles(&[9.5, 64.0, 2.5]))
            );
            let loaded = data.take_anonymous(&actor).unwrap();
            let mut payload = Vec::new();
            loaded.write(Limits::default(), &mut payload).unwrap();
            let mut reference = b"\x0a\0\0".to_vec();
            for i in expected {
                reference.extend([3, 0, 8]);
                reference.extend(key(i).bytes());
                reference.extend(i.to_be_bytes());
            }
            reference.push(0);
            assert_eq!(payload, reference);
        }

        std::fs::write(&path, bytes).unwrap();
        let (tag, history) = TemplateFile::read(&path)
            .unwrap()
            .tag_with_entity_order()
            .unwrap();
        assert_eq!(tag, root.tag);
        order = TemplateOrder::loaded(&tag, &history);
        root.tag = tag;
    }
}
