use super::*;
use crate::game::{Audio, Game, Options, Progress, Settings, commands::Target, load_resources};

#[test]
#[ignore = "daily"]
fn live_frame_item_adoption_detaches_only_a_changed_old_stack() {
    frame_adoption(false);
}

#[test]
#[ignore = "daily"]
fn live_glow_frame_adoption_keeps_type_without_saved_id() {
    frame_adoption(true);
}

fn frame_adoption(glow_first: bool) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.to_path_buf(),
        )),
        None,
    )
    .unwrap();
    game.build_registries();
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::new(4.5, 100.0, 4.5),
        )
        .unwrap(),
    );
    game.creative = false;
    let empty = ItemStack::new("minecraft:map", 1);
    *game.held_mut() = Some(empty.clone());
    assert!(game.use_empty_map(&empty));
    let stack = game.held().unwrap().clone();
    assert_eq!(map_id(&stack), Some(0));
    for (n, kind) in [
        (1, "minecraft:item_frame"),
        (2, "minecraft:glow_item_frame"),
    ] {
        let tag = Tag::compound([
            ("id", Tag::String(kind.into())),
            ("UUID", Tag::IntArray(vec![317, 1, 0, n])),
            ("block_pos", Tag::IntArray(vec![10 + n, 101, 5])),
            ("Facing", Tag::Byte(5)),
            ("ItemRotation", Tag::Byte(3)),
            (
                "Item",
                horizon_client::save::item_to_nbt(&ItemStack {
                    count: 2,
                    ..stack.clone()
                }),
            ),
        ]);
        game.load_item_frame(tag, Some([317, 1, 0, n]));
    }
    let mut ids: Vec<_> = game.item_frames.iter().map(|f| f.id).collect();
    if glow_first {
        ids.reverse();
    }
    for &id in &ids {
        let frame = game
            .item_frames
            .iter()
            .find(|f| f.id == id)
            .unwrap()
            .clone();
        assert_eq!(frame.item.as_ref().unwrap().count, 1);
        game.map(0).unwrap().tick_framed(
            1,
            0,
            false,
            false,
            Framed {
                pos: frame.pos,
                facing: frame.facing,
                id: id as i32,
            },
        );
    }
    assert_eq!(game.map(0).unwrap().frames.len(), 2);
    for &id in &ids {
        for change in ["rotation", "unchanged", "components", "count", "empty"] {
            let frame = game
                .item_frames
                .iter()
                .find(|f| f.id == id)
                .unwrap()
                .clone();
            let mut tag = horizon_client::entity_nbt::item_frame_to_nbt(
                &frame,
                *game.persist.uuids.get(&id).unwrap(),
                None,
            );
            let Tag::Compound(fields) = &mut tag else {
                unreachable!()
            };
            // Live command data omits the entity id before adoption.
            fields.remove(&"id".into());
            match change {
                "rotation" => {
                    fields.insert("ItemRotation".into(), Tag::Byte(4));
                }
                "components" | "count" => {
                    let mut next = stack.clone();
                    if change == "count" {
                        next.count = 2;
                    } else {
                        next.damage = 1;
                    }
                    fields.insert("Item".into(), horizon_client::save::item_to_nbt(&next));
                }
                "empty" => {
                    fields.remove(&"Item".into());
                }
                _ => {}
            }
            game.apply_entity_nbt(Target::Frame(id), tag).unwrap();
            let adopted = game.item_frames.iter().find(|f| f.id == id).unwrap();
            assert_eq!(
                adopted.kind(),
                frame.kind(),
                "{change}: immutable frame type"
            );
            assert_eq!(
                adopted.item.as_ref().map(|s| s.count),
                (change != "empty").then_some(1),
                "{change}: an adopted frame stack holds one item"
            );
            let retained = matches!(change, "unchanged" | "rotation");
            let map = game.map(0).unwrap();
            assert_eq!(
                map.frames.iter().any(|f| f.entity_id == id as i32),
                retained,
                "{change}: old saved frame association"
            );
            assert_eq!(
                map.decorations
                    .iter()
                    .any(|d| d.key == Key::Frame(id as i32)),
                retained,
                "{change}: old frame decoration"
            );
            let other = ids.iter().copied().find(|&other| other != id).unwrap();
            assert!(map.frames.iter().any(|f| f.entity_id == other as i32));
            drop(map);
            // Re-establish the actual production map association for the next independent write.
            let frame = game.item_frames.iter_mut().find(|f| f.id == id).unwrap();
            frame.item = Some(stack.clone());
            let f = Framed {
                pos: frame.pos,
                facing: frame.facing,
                id: id as i32,
            };
            game.map(0).unwrap().tick_framed(1, 0, false, false, f);
        }
    }
}

/// `ItemFrame.readAdditionalSaveData` -> `setItem(stack, false)`: a saved
/// stack loads holding one item and plays the add sound (the glow frame's
/// own event), a normal count-1 save is unchanged, and an empty frame
/// plays nothing.
#[test]
#[ignore = "daily"]
fn persisted_frame_load_clamps_to_one_and_plays_the_add_sound() {
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let saved = |id: &str, pos: [i32; 3], item: Option<&ItemStack>| {
        let mut tag = Tag::compound([
            ("id", Tag::String(id.into())),
            ("UUID", Tag::IntArray(vec![115, 0, 0, pos[0]])),
            ("block_pos", Tag::IntArray(pos.to_vec())),
            ("Facing", Tag::Byte(5)),
        ]);
        if let (Some(item), Tag::Compound(map)) = (item, &mut tag) {
            map.insert("Item".into(), horizon_client::save::item_to_nbt(item));
        }
        tag
    };
    let loads = |game: &mut Game<'_>, tag: Tag, uuid: [i32; 4]| {
        game.load_item_frame(tag, Some(uuid));
        let frame = game.item_frames.last().unwrap();
        (
            frame.item.as_ref().map(|s| (s.item.clone(), s.count)),
            frame.glow,
        )
    };
    game.audio.heard.clear();
    // A hand-crafted count above one loads as one, with the add sound.
    let (item, glow) = loads(
        &mut game,
        saved(
            "minecraft:item_frame",
            [10, 101, 5],
            Some(&ItemStack::new("minecraft:stone", 5)),
        ),
        [115, 0, 0, 1],
    );
    assert_eq!(item, Some(("minecraft:stone".into(), 1)));
    assert!(!glow);
    assert_eq!(
        game.audio.heard.get("minecraft:entity.item_frame.add_item"),
        Some(&1)
    );
    // A normal count-1 save loads unchanged, still with the add sound.
    let (item, _) = loads(
        &mut game,
        saved(
            "minecraft:item_frame",
            [11, 101, 5],
            Some(&ItemStack::new("minecraft:stone", 1)),
        ),
        [115, 0, 0, 2],
    );
    assert_eq!(item, Some(("minecraft:stone".into(), 1)));
    assert_eq!(
        game.audio.heard.get("minecraft:entity.item_frame.add_item"),
        Some(&2)
    );
    // A glow frame's crafted stack clamps the same way, on its own sound.
    let (item, glow) = loads(
        &mut game,
        saved(
            "minecraft:glow_item_frame",
            [12, 101, 5],
            Some(&ItemStack::new("minecraft:stone", 3)),
        ),
        [115, 0, 0, 3],
    );
    assert_eq!(item, Some(("minecraft:stone".into(), 1)));
    assert!(glow);
    assert_eq!(
        game.audio
            .heard
            .get("minecraft:entity.glow_item_frame.add_item"),
        Some(&1)
    );
    // An empty frame holds nothing and plays no add sound.
    let (item, _) = loads(
        &mut game,
        saved("minecraft:item_frame", [13, 101, 5], None),
        [115, 0, 0, 4],
    );
    assert_eq!(item, None);
    assert_eq!(
        game.audio.heard.get("minecraft:entity.item_frame.add_item"),
        Some(&2)
    );
}
