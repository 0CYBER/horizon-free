use super::*;

#[test]
#[ignore = "daily"]
fn content_shapes_drive_outline_and_collision() {
    use horizon_core::{
        geometry::{Aabb, Axis, Vec3},
        position::BlockPos,
    };
    use horizon_world::{collision::CachedCollisionRegistry, registry::BlockStateId};
    let Some(base) = prepared() else {
        return;
    };
    let scratch =
        std::env::temp_dir().join(format!("horizon-content-shapes-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    let m = folder_mod(
        &scratch.join("mod"),
        &[
            ("horizon-mod.toml", &manifest("shapetest", "")),
            (
                "data/shapetest/horizon/block/rod.json",
                r#"{"template":"minecraft:oak_log","shapes":{"properties":["axis"],"values":{"x":[[0,0.25,0.25,1,0.75,0.75]],"y":[[0.25,0,0.25,0.75,1,0.75]],"z":[[0.25,0.25,0,0.75,0.75,1]]}}}"#,
            ),
            (
                "data/shapetest/horizon/block/plain.json",
                r#"{"template":"minecraft:oak_log"}"#,
            ),
        ],
    );
    let root = resource_root_fixture(&base, Path::new(""), &[m], &scratch.join("cache")).unwrap();
    let assets = Assets::load(&root).unwrap();
    let registry = &assets.registry;
    let facts = BlockFacts::load(&root, registry).unwrap();
    let (named, _) = nbt::read_named(
        &fs::read(root.join("cached-collision.nbt")).unwrap(),
        nbt::Limits::tables(),
    )
    .unwrap();
    let collision = CachedCollisionRegistry::from_nbt(&named.tag, registry).unwrap();
    for axis in ["x", "y", "z"] {
        let state = (0..registry.len())
            .map(|i| BlockStateId(i as u32))
            .find(|id| {
                let s = registry.state(*id).unwrap();
                s.name == "shapetest:rod" && s.properties.get("axis").is_some_and(|v| v == axis)
            })
            .unwrap();
        let shape = collision.cached_shape(state).unwrap().unwrap();
        let f = facts.get(state);
        assert_eq!(shape.boxes().len(), 1);
        assert_eq!(f.outline.len(), 1);
        assert_eq!(f.outline_edges.len(), 12);
        let expected = match axis {
            "x" => [0., 0.25, 0.25, 1., 0.75, 0.75],
            "y" => [0.25, 0., 0.25, 0.75, 1., 0.75],
            _ => [0.25, 0.25, 0., 0.75, 0.75, 1.],
        };
        assert_eq!(f.outline[0], expected);
        let start = Vec3::new(-1., 0.5, 0.5);
        let end = Vec3::new(2., 0.5, 0.5);
        let target = BlockPos::new(0, 0, 0);
        assert!(shape.clip(start, end, target).is_some());
        let bounds = f.outline[0];
        let outline = Aabb::new(
            Vec3::new(bounds[0], bounds[1], bounds[2]),
            Vec3::new(bounds[3], bounds[4], bounds[5]),
        );
        assert_eq!(
            shape.clip(start, end, target),
            Aabb::clip_boxes([outline], start, end, target)
        );
        let player = Aabb::new(Vec3::new(-1., 0.4, 0.4), Vec3::new(-0.2, 0.6, 0.6));
        assert!((shape.collide(Axis::X, player, 2.) - (expected[0] + 0.2)).abs() < 1e-9);
        let miss = Aabb::new(Vec3::new(-1., 0.05, 0.05), Vec3::new(-0.2, 0.15, 0.15));
        assert_eq!(shape.collide(Axis::X, miss, 2.), 2.);
    }
    let plain = registry.default_state("shapetest:plain").unwrap();
    let oak = registry.default_state("minecraft:oak_log").unwrap();
    assert_eq!(facts.get(plain).outline, facts.get(oak).outline);
    assert_eq!(
        collision.cached_shape(plain).unwrap().unwrap().boxes(),
        collision.cached_shape(oak).unwrap().unwrap().boxes()
    );
    fs::remove_dir_all(scratch).unwrap();
}

/// A shulker box's outline grows with its lid, except for a mod's box that declares `shapes`: it keeps them, a full
/// block too.
#[test]
#[ignore = "daily"]
fn a_shulker_like_box_keeps_the_outline_it_declares() {
    use horizon_world::{collision::CachedCollisionRegistry, collision_context::EntityContextKind};
    let Some(base) = prepared() else {
        return;
    };
    let scratch = std::env::temp_dir().join(format!("horizon-content-box-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    let m = folder_mod(
        &scratch.join("mod"),
        &[
            ("horizon-mod.toml", &manifest("boxtest", "")),
            (
                "data/boxtest/horizon/block/crate.json",
                r#"{"template":"minecraft:shulker_box","shapes":{"default":[[0.25,0,0.25,0.75,1,0.75]]}}"#,
            ),
            (
                "data/boxtest/horizon/block/cube.json",
                r#"{"template":"minecraft:shulker_box","shapes":{"default":[[0,0,0,1,1,1]]}}"#,
            ),
            (
                "data/boxtest/horizon/block/plain.json",
                r#"{"template":"minecraft:shulker_box"}"#,
            ),
        ],
    );
    let root = resource_root_fixture(&base, Path::new(""), &[m], &scratch.join("cache")).unwrap();
    let registry = &Assets::load(&root).unwrap().registry;
    let (named, _) = nbt::read_named(
        &fs::read(root.join("cached-collision.nbt")).unwrap(),
        nbt::Limits::tables(),
    )
    .unwrap();
    let cached = CachedCollisionRegistry::from_nbt(&named.tag, registry).unwrap();
    let west = |name: &str| {
        let state = registry.default_state(name).unwrap();
        let outline = cached.context_outline_shape(state, EntityContextKind::Player);
        outline.map(|shape| shape.boxes()[0].min_position().x)
    };
    assert_eq!(west("boxtest:crate"), Some(0.25));
    assert_eq!(west("boxtest:cube"), Some(0.0));
    assert_eq!(west("boxtest:plain"), None, "it follows the lid");
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn content_block_default_state_is_validated_and_overlaid() {
    let scratch = std::env::temp_dir().join(format!("horizon-mod-default-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    let base = scratch.join("base");
    fs::create_dir_all(&base).unwrap();
    let facts = r#"{"states":[
      ["minecraft:piston",false,false,"",{"id":"minecraft:piston","properties":{"facing":"up","extended":"false"}}],
      ["minecraft:piston",false,false,"",{"id":"minecraft:piston","properties":{"facing":"north","extended":"false"}}],
      ["minecraft:piston",false,false,"",{"id":"minecraft:piston","properties":{"facing":"north","extended":"true"}}]],
      "defaults":{"minecraft:piston":0}}"#;
    fs::write(base.join("facts.json"), facts).unwrap();
    fs::write(base.join("gameplay-facts.json"), r#"{"states":[{"item":"minecraft:piston"},{"item":"minecraft:piston"},{"item":"minecraft:piston"}]}"#).unwrap();
    fs::write(base.join("items.json"), r#"{"minecraft:piston":{}}"#).unwrap();
    fs::write(base.join("registries.json"), r#"{"minecraft:item":{"entries":{"minecraft:piston":{"protocol_id":0}}},"minecraft:block":{"entries":{"minecraft:piston":{"protocol_id":0}}}}"#).unwrap();
    for (declaration, expected) in [
        (r#"{"template":"minecraft:piston"}"#, Some(3)),
        (
            r#"{"template":"minecraft:piston","default_state":{"facing":"north"}}"#,
            Some(4),
        ),
        (
            r#"{"template":"minecraft:piston","default_state":{"facing":"north","extended":"true"}}"#,
            Some(5),
        ),
        (
            r#"{"template":"minecraft:piston","default_state":{"facing":"sideways"}}"#,
            None,
        ),
        (
            r#"{"template":"minecraft:piston","default_state":{"direction":"north"}}"#,
            None,
        ),
    ] {
        let m = folder_mod(
            &scratch.join("mod"),
            &[
                ("horizon-mod.toml", &manifest("testmod", "")),
                ("data/testmod/horizon/block/test.json", declaration),
            ],
        );
        let mods = [m];
        match (Plan::new(&base, &mods), expected) {
            (Ok(plan), Some(id)) => {
                let mut doc: J = serde_json::from_str(facts).unwrap();
                plan.json("facts.json", &mut doc).unwrap();
                assert_eq!(
                    doc.get("defaults").unwrap().get("testmod:test"),
                    Some(&J::Num(id.into()))
                );
            }
            (Err(e), None) => assert!(e.to_string().contains("testmod:test"), "{e}"),
            _ => panic!("unexpected result for {declaration}"),
        }
    }
    // A malformed registry with duplicate states must not choose one silently.
    let duplicate = facts.replace(
        r#"["minecraft:piston",false,false,"",{"id":"minecraft:piston","properties":{"facing":"north","extended":"true"}}]"#,
        r#"["minecraft:piston",false,false,"",{"id":"minecraft:piston","properties":{"facing":"north","extended":"false"}}]"#,
    );
    fs::write(base.join("facts.json"), duplicate).unwrap();
    let m = folder_mod(
        &scratch.join("mod"),
        &[
            ("horizon-mod.toml", &manifest("testmod", "")),
            (
                "data/testmod/horizon/block/test.json",
                r#"{"template":"minecraft:piston","default_state":{"facing":"north"}}"#,
            ),
        ],
    );
    let error = match Plan::new(&base, &[m]) {
        Err(e) => e.to_string(),
        Ok(_) => panic!("duplicate states accepted"),
    };
    assert!(error.contains("matches 2 states"), "{error}");
    fs::remove_dir_all(scratch).unwrap();
}

#[test]
fn shapes_reject_unknown_or_missing_template_values() {
    let Some(base) = prepared() else { return };
    let scratch =
        std::env::temp_dir().join(format!("horizon-shape-invalid-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    for declaration in [
        r#"{"template":"minecraft:oak_log","shapes":{"properties":["typo"],"values":{"x":[]}}}"#,
        r#"{"template":"minecraft:oak_log","shapes":{"properties":["axis"],"values":{"x":[]}}}"#,
        r#"{"template":"minecraft:oak_log","shapes":{"properties":["axis"],"values":{"x":[],"y":[],"z":[],"bad":[]}}}"#,
    ] {
        let m = folder_mod(
            &scratch.join("mod"),
            &[
                ("horizon-mod.toml", &manifest("shapetest", "")),
                ("data/shapetest/horizon/block/rod.json", declaration),
            ],
        );
        let mods = [m];
        let e = match Plan::new(&base, &mods) {
            Ok(_) => panic!("accepted {declaration}"),
            Err(e) => e.to_string(),
        };
        assert!(e.contains("shapetest:rod"), "{e}");
    }
    fs::remove_dir_all(scratch).unwrap();
}

/// A connecting block (template `minecraft:chorus_plant`, `connects_to` a
/// tag) joins itself and its tag's blocks on each side, needs no support, and
/// leaves vanilla's chorus plant as it was.
#[test]
#[ignore = "daily"]
fn connecting_blocks_and_vanilla_fences_use_content_tags() {
    use horizon_core::position::BlockPos;
    use horizon_core::random::LegacyRandom;
    use horizon_world::level::{Behaviours, LevelAccess, Ticks};
    use std::collections::HashMap;

    let Some(base) = prepared() else {
        return;
    };
    let scratch = std::env::temp_dir().join(format!("horizon-mod-pipe-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    let dir = scratch.join("cable");
    for (name, text) in [
        (
            "horizon-mod.toml",
            "id = \"cable\"\nname = \"Cable\"\nversion = \"0.1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n",
        ),
        (
            "data/cable/horizon/block/tin_cable.json",
            r##"{"template": "minecraft:chorus_plant", "connects_to": "#cable:joins", "thickness": 4}"##,
        ),
        (
            "data/cable/horizon/block/machine.json",
            r#"{"template": "minecraft:iron_block"}"#,
        ),
        (
            "data/cable/tags/block/joins.json",
            r#"{"values": ["cable:machine"]}"#,
        ),
        (
            "data/cable/horizon/block/wooden_post.json",
            r#"{"template": "minecraft:end_rod"}"#,
        ),
        (
            "data/cable/horizon/block/nether_post.json",
            r#"{"template": "minecraft:end_rod"}"#,
        ),
        (
            "data/cable/horizon/block/untagged_post.json",
            r#"{"template": "minecraft:end_rod"}"#,
        ),
        (
            "data/minecraft/tags/block/fences.json",
            r#"{"values": ["cable:wooden_post", "cable:nether_post"]}"#,
        ),
        (
            "data/minecraft/tags/block/wooden_fences.json",
            r#"{"values": ["cable:wooden_post"]}"#,
        ),
    ] {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let package = horizon_mod_package::Package::read(&dir).unwrap();
    let m = ContentMod {
        id: "cable".into(),
        content: Content::read(&dir, &package.manifest).unwrap(),
        jars: Vec::new(),
    };
    let relative = relative_base(&base);
    let root = resource_root_fixture(
        &relative,
        Path::new(""),
        std::slice::from_ref(&m),
        &scratch.join("cache"),
    )
    .unwrap();
    let assets = Assets::load(&root).unwrap();
    let registry = &assets.registry;
    let b = Behaviours::load(registry, &root).unwrap();

    struct Level {
        blocks: HashMap<BlockPos, BlockStateId>,
        air: BlockStateId,
        random: LegacyRandom,
    }
    impl horizon_world::level::BlockEntityNeighbors for Level {}
    impl LevelAccess for Level {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.blocks.get(&pos).copied().unwrap_or(self.air)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            Some(self.blocks.insert(pos, state).unwrap_or(self.air))
        }
        fn is_loaded(&self, _pos: BlockPos) -> bool {
            true
        }
        fn random(&mut self) -> &mut LegacyRandom {
            &mut self.random
        }
        fn game_time(&self) -> i64 {
            0
        }
    }
    let air = registry.default_state("minecraft:air").unwrap();
    let mut level = Level {
        blocks: HashMap::new(),
        air,
        random: LegacyRandom::new(1),
    };
    let mut ticks = Ticks::new(0);
    ticks
        .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
        .unwrap();
    let sides = |state: BlockStateId| {
        let s = registry.state(state).unwrap();
        ["down", "up", "north", "south", "west", "east"]
            .into_iter()
            .filter(|k| s.properties.get(*k).map(String::as_str) == Some("true"))
            .collect::<Vec<_>>()
    };
    let at = |x, y, z| BlockPos::new(x, y, z);
    let machine = registry.default_state("cable:machine").unwrap();
    let cable = registry.default_state("cable:tin_cable").unwrap();
    // A cable beside a machine (in its tag) and a stone joins the machine only,
    // and floats: no chorus plant support.
    b.set_block(&mut level, &mut ticks, at(1, 64, 0), machine, 3);
    b.set_block(
        &mut level,
        &mut ticks,
        at(-1, 64, 0),
        registry.default_state("minecraft:stone").unwrap(),
        3,
    );
    let placed = b.update_from_neighbour_shapes(&mut level, &mut ticks, at(0, 64, 0), cable);
    b.set_block(&mut level, &mut ticks, at(0, 64, 0), placed, 3);
    assert_eq!(sides(level.block_state(at(0, 64, 0))), ["east"]);
    assert!(b.can_survive(&mut level, &mut ticks, at(0, 64, 0), placed));
    // A second cable above: both join, through the neighbour's shape update.
    let above = b.update_from_neighbour_shapes(&mut level, &mut ticks, at(0, 65, 0), cable);
    b.set_block(&mut level, &mut ticks, at(0, 65, 0), above, 3);
    assert_eq!(sides(level.block_state(at(0, 65, 0))), ["down"]);
    assert_eq!(sides(level.block_state(at(0, 64, 0))), ["up", "east"]);
    // The machine gone: the arm goes too.
    b.set_block(&mut level, &mut ticks, at(1, 64, 0), air, 3);
    assert_eq!(sides(level.block_state(at(0, 64, 0))), ["up"]);
    // Its shapes are 4 pixels across: the outline and the cached collision.
    let joined = level.block_state(at(0, 64, 0));
    let thin = horizon_world::collision::pipe_shape(4.0, [false, true, false, false, false, false])
        .unwrap();
    let facts = BlockFacts::load(&root, registry).unwrap();
    let outline = &facts.get(joined).outline;
    assert_eq!(outline.len(), thin.boxes().len());
    let file =
        horizon_world::registry::BlockTableFile::open(&root.join("cached-collision.nbt"), registry)
            .unwrap();
    let cached = horizon_world::collision::CachedCollisionRegistry::from_table(
        file.table("collision").unwrap(),
    )
    .unwrap();
    assert!(cached.has_canonical_identities());
    let shape = cached.cached_shape(joined).unwrap().unwrap();
    assert_eq!(shape.boxes(), thin.boxes());
    assert_eq!(
        shape
            .bounds()
            .map(|b| b.min(horizon_core::geometry::Axis::X)),
        Some(0.375)
    );
    // Vanilla's chorus plant keeps its own rules: it doesn't join the machine.
    b.set_block(&mut level, &mut ticks, at(5, 64, 0), machine, 3);
    let chorus = registry.default_state("minecraft:chorus_plant").unwrap();
    let chorus = b.update_from_neighbour_shapes(&mut level, &mut ticks, at(4, 64, 0), chorus);
    assert!(sides(chorus).is_empty());

    // The same non-sturdy template joins vanilla fences only through the matching tag.
    let oak = registry.default_state("minecraft:oak_fence").unwrap();
    let nether = registry
        .default_state("minecraft:nether_brick_fence")
        .unwrap();
    let fence_pos = at(8, 64, 0);
    let post_pos = at(9, 64, 0);
    for (id, joins_oak, joins_nether) in [
        ("cable:untagged_post", false, false),
        ("cable:wooden_post", true, false),
        ("cable:nether_post", false, true),
    ] {
        let post = registry.default_state(id).unwrap();
        assert!(!b.is_face_sturdy(post, horizon_core::geometry::Direction::West));
        b.set_block(&mut level, &mut ticks, post_pos, post, 3);
        for (fence, joins) in [(oak, joins_oak), (nether, joins_nether)] {
            let state = b.update_from_neighbour_shapes(&mut level, &mut ticks, fence_pos, fence);
            assert_eq!(sides(state).contains(&"east"), joins, "{id}");
        }
    }
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn declared_solid_bit_follows_collision_shape() {
    let scratch = std::env::temp_dir().join(format!("horizon-mod-solid-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    let base = scratch.join("base");
    fs::create_dir_all(base.join("worldgen/blocks")).unwrap();
    let facts = r#"{"states":[
      ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}],
      ["minecraft:poppy",false,false,"",{"id":"minecraft:poppy"}],
      ["minecraft:forced_on",false,false,"",{"id":"minecraft:forced_on"}],
      ["minecraft:forced_off",false,false,"",{"id":"minecraft:forced_off"}]],
      "defaults":{"minecraft:stone":0,"minecraft:poppy":1,"minecraft:forced_on":2,"minecraft:forced_off":3}}"#;
    fs::write(base.join("facts.json"), facts).unwrap();
    fs::write(
        base.join("gameplay-facts.json"),
        r#"{"states":[{"item":"minecraft:stone"},{"item":"minecraft:poppy"},{"item":"minecraft:forced_on"},{"item":"minecraft:forced_off"}]}"#,
    )
    .unwrap();
    fs::write(
        base.join("items.json"),
        r#"{"minecraft:stone":{},"minecraft:poppy":{},"minecraft:forced_on":{},"minecraft:forced_off":{}}"#,
    )
    .unwrap();
    fs::write(
        base.join("registries.json"),
        r#"{"minecraft:item":{"entries":{"minecraft:stone":{"protocol_id":0},"minecraft:poppy":{"protocol_id":1},"minecraft:forced_on":{"protocol_id":2},"minecraft:forced_off":{"protocol_id":3}}},"minecraft:block":{"entries":{"minecraft:stone":{"protocol_id":0},"minecraft:poppy":{"protocol_id":1},"minecraft:forced_on":{"protocol_id":2},"minecraft:forced_off":{"protocol_id":3}}}}"#,
    )
    .unwrap();
    // State rows: [block_idx, flags, fluid_kind, fluid_level, fluid_falling]
    // Preserve extra bits (0b0101_0100 = 84) while toggling bit 0 (SOLID = 1).
    let behaviours_text = r#"{
      "states":[
        [0, 85, 0, 0, false],
        [1, 84, 0, 0, false],
        [2, 85, 0, 0, false],
        [3, 84, 0, 0, false]
      ],
      "blocks":[
        {"name":"minecraft:stone","class":["Block"],"interfaces":[],"fields":{}},
        {"name":"minecraft:poppy","class":["FlowerBlock","Block"],"interfaces":[],"fields":{}},
        {"name":"minecraft:forced_on","class":["Block"],"interfaces":[],"fields":{}},
        {"name":"minecraft:forced_off","class":["Block"],"interfaces":[],"fields":{}}
      ],
      "items":{}
    }"#;
    fs::write(base.join("block-behaviours.json"), behaviours_text).unwrap();
    // Write block-properties.nbt with force_solid_on (bit 0) and force_solid_off (bit 1).
    let mut blocks_nbt = nbt::Compound::new();
    blocks_nbt.insert("minecraft:stone".into(), Tag::Byte(0));
    blocks_nbt.insert("minecraft:poppy".into(), Tag::Byte(0));
    blocks_nbt.insert("minecraft:forced_on".into(), Tag::Byte(1));
    blocks_nbt.insert("minecraft:forced_off".into(), Tag::Byte(2));
    let mut root_nbt = nbt::Compound::new();
    root_nbt.insert("blocks".into(), Tag::Compound(blocks_nbt));
    let nbt_bytes = nbt::write_named(
        &nbt::NamedTag {
            name: nbt::JavaString::from(""),
            tag: Tag::Compound(root_nbt),
        },
        nbt::Limits::tables(),
    )
    .unwrap();
    fs::write(base.join("worldgen/blocks/block-properties.nbt"), nbt_bytes).unwrap();

    let m = folder_mod(
        &scratch.join("mod"),
        &[
            ("horizon-mod.toml", &manifest("solidtest", "")),
            // 1. collision_shapes overrides shapes: full outline + thin collision (avg 0.708 < 0.729) => non-solid (84)
            (
                "data/solidtest/horizon/block/a_thin_collision.json",
                r#"{"template":"minecraft:stone","shapes":{"default":[[0,0,0,1,1,1]]},"collision_shapes":{"default":[[0,0,0,1,0.125,1]]}}"#,
            ),
            // 2. shapes alone (tall pole, height 1.0 => solid 85 on non-solid poppy template)
            (
                "data/solidtest/horizon/block/b_tall_pole.json",
                r#"{"template":"minecraft:poppy","shapes":{"default":[[0.4,0,0.4,0.6,1,0.6]]}}"#,
            ),
            // 3. no declared shape => keeps template's solid bit (stone stays 85)
            (
                "data/solidtest/horizon/block/c_no_shape.json",
                r#"{"template":"minecraft:stone"}"#,
            ),
            // 4. force_solid_on wins over thin collision (stays 85)
            (
                "data/solidtest/horizon/block/d_forced_on.json",
                r#"{"template":"minecraft:forced_on","collision_shapes":{"default":[[0,0,0,1,0.125,1]]}}"#,
            ),
            // 5. force_solid_off wins over full cube collision (stays 84)
            (
                "data/solidtest/horizon/block/e_forced_off.json",
                r#"{"template":"minecraft:forced_off","collision_shapes":{"default":[[0,0,0,1,1,1]]}}"#,
            ),
            // 6. per-state collision shapes (false => thin 84, true => slab avg 0.833 >= 0.729 => solid 85)
            (
                "data/solidtest/horizon/block/f_per_state.json",
                r#"{"template":"minecraft:stone","state_properties":{"tall":{"type":"boolean"}},"collision_shapes":{"property":"tall","values":{"false":[[0,0,0,1,0.125,1]],"true":[[0,0,0,1,0.5,1]]}}}"#,
            ),
        ],
    );
    let mods = [m];
    let plan = Plan::new(&base, &mods).unwrap();
    let mut doc: J = serde_json::from_str(behaviours_text).unwrap();
    plan.json("block-behaviours.json", &mut doc).unwrap();
    let J::Arr(states) = doc.get("states").unwrap() else {
        panic!("expected states array");
    };
    let flag = |idx: usize| -> u64 {
        let J::Arr(row) = &states[idx] else {
            panic!("expected state row {idx}");
        };
        let J::Num(n) = &row[1] else {
            panic!("expected flag number at {idx}");
        };
        n.as_u64().unwrap()
    };
    // Vanilla rows untouched
    assert_eq!(flag(0), 85);
    assert_eq!(flag(1), 84);
    assert_eq!(flag(2), 85);
    assert_eq!(flag(3), 84);
    // Declared blocks in sorted id order:
    assert_eq!(
        flag(4),
        84,
        "a_thin_collision clears SOLID, keeps other bits"
    );
    assert_eq!(flag(5), 85, "b_tall_pole sets SOLID via height >= 1.0");
    assert_eq!(flag(6), 85, "c_no_shape keeps template SOLID");
    assert_eq!(flag(7), 85, "d_forced_on wins over thin collision");
    assert_eq!(flag(8), 84, "e_forced_off wins over full collision");
    assert_eq!(flag(9), 84, "f_per_state[tall=false] is thin non-solid");
    assert_eq!(flag(10), 85, "f_per_state[tall=true] is full cube solid");
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn declared_waterlogged_validates_templates_and_populates_tables() {
    let scratch =
        std::env::temp_dir().join(format!("horizon-mod-waterlogged-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    let base = scratch.join("base");
    fs::create_dir_all(base.join("worldgen")).unwrap();
    let facts_text = r#"{"states":[
      ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}],
      ["minecraft:poppy",false,false,"",{"id":"minecraft:poppy"}],
      ["minecraft:lava",false,true,"",{"id":"minecraft:lava"}],
      ["minecraft:kelp",false,true,"",{"id":"minecraft:kelp"}]],
      "defaults":{"minecraft:stone":0,"minecraft:poppy":1,"minecraft:lava":2,"minecraft:kelp":3}}"#;
    fs::write(base.join("facts.json"), facts_text).unwrap();
    fs::write(
        base.join("gameplay-facts.json"),
        r#"{"states":[{"item":"minecraft:stone"},{"item":"minecraft:poppy"},{"item":"minecraft:lava"},{"item":"minecraft:kelp"}]}"#,
    )
    .unwrap();
    fs::write(
        base.join("items.json"),
        r#"{"minecraft:stone":{},"minecraft:poppy":{},"minecraft:lava":{},"minecraft:kelp":{}}"#,
    )
    .unwrap();
    fs::write(
        base.join("registries.json"),
        r#"{"minecraft:item":{"entries":{"minecraft:stone":{"protocol_id":0},"minecraft:poppy":{"protocol_id":1},"minecraft:lava":{"protocol_id":2},"minecraft:kelp":{"protocol_id":3}}},"minecraft:block":{"entries":{"minecraft:stone":{"protocol_id":0},"minecraft:poppy":{"protocol_id":1},"minecraft:lava":{"protocol_id":2},"minecraft:kelp":{"protocol_id":3}}}}"#,
    )
    .unwrap();
    // The behaviour export uses registry ids: 0 empty, 1 water, 2 lava.
    let behaviours_text = r#"{
      "states":[
        [0, 1, 0, 0, false],
        [1, 0, 0, 0, false],
        [2, 0, 2, 8, false],
        [3, 0, 1, 8, false]
      ],
      "blocks":[
        {"name":"minecraft:stone","class":["Block"],"interfaces":[],"fields":{}},
        {"name":"minecraft:poppy","class":["FlowerBlock","Block"],"interfaces":[],"fields":{}},
        {"name":"minecraft:lava","class":["LiquidBlock","Block"],"interfaces":[],"fields":{}},
        {"name":"minecraft:kelp","class":["KelpBlock","Block"],"interfaces":["LiquidBlockContainer"],"fields":{}}
      ],
      "items":{}
    }"#;
    fs::write(base.join("block-behaviours.json"), behaviours_text).unwrap();
    assert_eq!(
        block_rules::read_template_rules(&base)
            .unwrap()
            .state_is_water,
        [false, false, false, true]
    );

    // 1. LiquidBlock template (lava) must be refused.
    let lava_mod = folder_mod(
        &scratch.join("mod-lava"),
        &[
            ("horizon-mod.toml", &manifest("wltest", "")),
            (
                "data/wltest/horizon/block/bad_lava.json",
                r#"{"template":"minecraft:lava","state_properties":{"waterlogged":{"type":"boolean"}}}"#,
            ),
        ],
    );
    let err = match Plan::new(&base, &[lava_mod]) {
        Err(e) => e.to_string(),
        Ok(_) => panic!("LiquidBlock template with declared waterlogged must fail"),
    };
    assert_eq!(
        err,
        "data/wltest/horizon/block/bad_lava.json: wltest:bad_lava: \
         state_properties.waterlogged cannot be added to liquid template minecraft:lava"
    );

    // 2. All-water template (kelp) must be refused.
    let kelp_mod = folder_mod(
        &scratch.join("mod-kelp"),
        &[
            ("horizon-mod.toml", &manifest("wltest", "")),
            (
                "data/wltest/horizon/block/bad_kelp.json",
                r#"{"template":"minecraft:kelp","state_properties":{"waterlogged":{"type":"boolean"}}}"#,
            ),
        ],
    );
    let err = match Plan::new(&base, &[kelp_mod]) {
        Err(e) => e.to_string(),
        Ok(_) => panic!("all-water template with declared waterlogged must fail"),
    };
    assert_eq!(
        err,
        "data/wltest/horizon/block/bad_kelp.json: wltest:bad_kelp: \
         state_properties.waterlogged cannot be added to all-water template minecraft:kelp"
    );

    // 3. Dry templates (open poppy + blocked stone) succeed and populate all tables.
    let ok_mod = folder_mod(
        &scratch.join("mod-ok"),
        &[
            ("horizon-mod.toml", &manifest("wltest", "")),
            (
                "data/wltest/horizon/block/a_flower.json",
                r#"{"template":"minecraft:poppy","state_properties":{"waterlogged":{"type":"boolean"}}}"#,
            ),
            (
                "data/wltest/horizon/block/b_block.json",
                r#"{"template":"minecraft:stone","state_properties":{"waterlogged":{"type":"boolean"}}}"#,
            ),
        ],
    );
    let mods = [ok_mod];
    let plan = Plan::new(&base, &mods).unwrap();

    // block-behaviours.json
    let mut behaviours: J = serde_json::from_str(behaviours_text).unwrap();
    plan.json("block-behaviours.json", &mut behaviours).unwrap();
    let J::Arr(blocks) = behaviours.get("blocks").unwrap() else {
        panic!("expected blocks");
    };
    for name in ["wltest:a_flower", "wltest:b_block"] {
        let row = blocks
            .iter()
            .find(|b| b.get("name").and_then(J::as_str) == Some(name))
            .unwrap();
        let J::Arr(ifaces) = row.get("interfaces").unwrap() else {
            panic!("expected interfaces");
        };
        assert!(
            ifaces
                .iter()
                .any(|i| i.as_str() == Some("SimpleWaterloggedBlock")),
            "{name} should implement SimpleWaterloggedBlock"
        );
        assert_eq!(
            row.get("fields").unwrap().get("declaredWaterlogged"),
            Some(&J::Bool(true))
        );
    }
    let J::Arr(b_states) = behaviours.get("states").unwrap() else {
        panic!("expected states");
    };
    // States 4 (a_flower dry), 5 (a_flower wet), 6 (b_block dry), 7 (b_block wet)
    for (idx, wet) in [(4, false), (5, true), (6, false), (7, true)] {
        let J::Arr(row) = &b_states[idx] else {
            panic!("expected row {idx}");
        };
        let expected_id = if wet { 1u64 } else { 0u64 };
        let expected_amt = if wet { 8u64 } else { 0u64 };
        assert_eq!(row[2], J::Num(expected_id.into()), "fluid id at {idx}");
        assert_eq!(row[3], J::Num(expected_amt.into()), "fluid amount at {idx}");
        assert_eq!(row[4], J::Bool(false), "fluid falling at {idx}");
    }

    // facts.json
    let mut facts_doc: J = serde_json::from_str(facts_text).unwrap();
    plan.json("facts.json", &mut facts_doc).unwrap();
    let J::Arr(f_states) = facts_doc.get("states").unwrap() else {
        panic!("expected facts states");
    };
    for (idx, wet) in [(4, false), (5, true), (6, false), (7, true)] {
        let J::Arr(row) = &f_states[idx] else {
            panic!("expected facts row {idx}");
        };
        assert_eq!(row[2], J::Bool(wet), "facts has_fluid at {idx}");
    }

    // worldgen/block_flags.json
    let mut flags_doc: J =
        serde_json::from_str(r#"[[false,false],[false,false],[false,true],[false,true]]"#).unwrap();
    plan.json("worldgen/block_flags.json", &mut flags_doc)
        .unwrap();
    let J::Arr(wg_states) = &flags_doc else {
        panic!("expected block_flags array");
    };
    for (idx, wet) in [(4, false), (5, true), (6, false), (7, true)] {
        let J::Arr(row) = &wg_states[idx] else {
            panic!("expected block_flags row {idx}");
        };
        assert_eq!(row[1], J::Bool(wet), "worldgen has_fluid at {idx}");
    }

    // mob-data.json: OPEN (133 = LAND|AIR|VALID_EMPTY_SPAWN) -> WATER (7 = LAND|WATER|AIR)
    // BLOCKED (512 = SOLID) -> stays BLOCKED with WATER bit added (514)
    let mut mob_doc: J = serde_json::from_str(
        r#"{"states":[["BLOCKED",512,1.0],["OPEN",133,0.0],["LAVA",0,0.0],["WATER",2,0.0]]}"#,
    )
    .unwrap();
    plan.json("mob-data.json", &mut mob_doc).unwrap();
    let J::Arr(m_states) = mob_doc.get("states").unwrap() else {
        panic!("expected mob states");
    };
    let mob_row = |idx: usize| -> (&str, u64) {
        let J::Arr(row) = &m_states[idx] else {
            panic!("expected mob row {idx}");
        };
        let path = row[0].as_str().unwrap();
        let J::Num(n) = &row[1] else {
            panic!("expected mob flags {idx}");
        };
        (path, n.as_u64().unwrap())
    };
    assert_eq!(mob_row(4), ("OPEN", 133), "dry flower keeps OPEN");
    assert_eq!(
        mob_row(5),
        ("WATER", (133 | 2) & !128),
        "wet flower becomes WATER, sets WATER, clears VALID_EMPTY_SPAWN"
    );
    assert_eq!(mob_row(6), ("BLOCKED", 512), "dry stone keeps BLOCKED");
    assert_eq!(
        mob_row(7),
        ("BLOCKED", 512 | 2),
        "wet stone keeps BLOCKED and sets WATER"
    );
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn placement_definitions_includes_mod_double_plants() {
    let scratch =
        std::env::temp_dir().join(format!("horizon-mod-double-plant-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    let base = scratch.join("base");
    fs::create_dir_all(&base).unwrap();
    fs::write(
        base.join("facts.json"),
        r#"{"states":[
          ["minecraft:stone",false,false,"",{"id":"minecraft:stone"}],
          ["minecraft:tall_grass",false,false,"",{"id":"minecraft:tall_grass","properties":{"half":"lower"}}],
          ["minecraft:tall_grass",false,false,"",{"id":"minecraft:tall_grass","properties":{"half":"upper"}}]],
          "defaults":{"minecraft:stone":0,"minecraft:tall_grass":1}}"#,
    )
    .unwrap();
    fs::write(
        base.join("gameplay-facts.json"),
        r#"{"states":[{"item":"minecraft:stone"},{"item":"minecraft:tall_grass"},{"item":"minecraft:tall_grass"}]}"#,
    )
    .unwrap();
    fs::write(
        base.join("items.json"),
        r#"{"minecraft:stone":{},"minecraft:tall_grass":{}}"#,
    )
    .unwrap();
    fs::write(
        base.join("registries.json"),
        r#"{"minecraft:item":{"entries":{"minecraft:stone":{"protocol_id":0},"minecraft:tall_grass":{"protocol_id":1}}},"minecraft:block":{"entries":{"minecraft:stone":{"protocol_id":0},"minecraft:tall_grass":{"protocol_id":1}}}}"#,
    )
    .unwrap();
    let m = folder_mod(
        &scratch.join("mod"),
        &[
            ("horizon-mod.toml", &manifest("planttest", "")),
            (
                "data/planttest/horizon/block/tall_reed.json",
                r#"{"template":"minecraft:tall_grass"}"#,
            ),
            (
                "data/planttest/horizon/block/plain_stone.json",
                r#"{"template":"minecraft:stone"}"#,
            ),
        ],
    );
    let mods = [m];
    let plan = Plan::new(&base, &mods).unwrap();
    let mut doc: J =
        serde_json::from_str(r#"{"double_plants":["minecraft:tall_grass"],"mossy_carpets":[]}"#)
            .unwrap();
    plan.json("worldgen/blocks/placement-definitions.json", &mut doc)
        .unwrap();
    let J::Arr(double_plants) = doc.get("double_plants").unwrap() else {
        panic!("expected double_plants array");
    };
    let names: Vec<&str> = double_plants.iter().filter_map(J::as_str).collect();
    assert!(names.contains(&"minecraft:tall_grass"));
    assert!(names.contains(&"planttest:tall_reed"));
    assert!(!names.contains(&"planttest:plain_stone"));
    fs::remove_dir_all(&scratch).unwrap();
}

/// A block on vanilla's scaffolding template collides as scaffolding: scaffolding's collision
/// depends on who touches it, so the game knows it only by this rule, and without it the first
/// entity to touch the block stops the game ("unsupported block collision state").
#[test]
#[ignore = "daily"]
fn a_block_on_the_scaffolding_template_collides_as_scaffolding() {
    use horizon_world::{collision::CachedCollisionRegistry, registry::BlockStateId};
    let Some(base) = prepared() else {
        return;
    };
    let scratch = std::env::temp_dir().join(format!(
        "horizon-content-scaffolding-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&scratch);
    let m = folder_mod(
        &scratch.join("mod"),
        &[
            ("horizon-mod.toml", &manifest("scafftest", "")),
            (
                "data/scafftest/horizon/block/frame.json",
                r#"{"template":"minecraft:scaffolding"}"#,
            ),
        ],
    );
    let root = resource_root_fixture(&base, Path::new(""), &[m], &scratch.join("cache")).unwrap();
    let registry = &Assets::load(&root).unwrap().registry;
    let (named, _) = nbt::read_named(
        &fs::read(root.join("cached-collision.nbt")).unwrap(),
        nbt::Limits::tables(),
    )
    .unwrap();
    let collision = CachedCollisionRegistry::from_nbt(&named.tag, registry).unwrap();
    let frames: Vec<BlockStateId> = (0..registry.len())
        .map(|i| BlockStateId(i as u32))
        .filter(|id| registry.state(*id).unwrap().name == "scafftest:frame")
        .collect();
    assert!(!frames.is_empty());
    for state in frames {
        assert!(collision.is_scaffolding_collision(state), "{state:?}");
    }
    fs::remove_dir_all(&scratch).unwrap();
}

/// A block with only a template is drawn by its template's block entity renderer and has its
/// flames and smoke, state by state, and its item has its template's definition (#32085). One
/// with a block entity of its own is left to its mod. Runs in a process of its own: a process
/// has one block entity type table.
#[test]
#[ignore = "daily"]
fn a_block_with_only_a_template_is_drawn_as_its_template() {
    use crate::block_entity_types::{BlockEntityTypes, install};
    use horizon_world::registry::BlockStateId;
    const CHILD: &str = "HORIZON_TEMPLATE_DRAWING_CHILD";
    let Some(base) = prepared() else {
        return;
    };
    if std::env::var_os(CHILD).is_none() {
        let name = "mod_content::tests::shapes_tests::a_block_with_only_a_template_is_drawn_as_its_template";
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", name, "--nocapture"])
            .env(CHILD, "1")
            .status();
        assert!(status.unwrap().success());
        return;
    }
    let templates = [
        "torch",
        "soul_torch",
        "copper_torch",
        "redstone_torch",
        "furnace",
        "blast_furnace",
        "smoker",
        "campfire",
        "chest",
        "trapped_chest",
        "lectern",
    ];
    let scratch = tempfile::tempdir().unwrap();
    let blocks: Vec<_> = templates
        .iter()
        .flat_map(|name| {
            ["", "entity_"].map(|own| {
                (
                    format!("data/animtest/horizon/block/{own}{name}.json"),
                    format!(r#"{{"template":"minecraft:{name}"}}"#),
                )
            })
        })
        .collect();
    let entities = templates.map(|name| {
        let block = format!("animtest:entity_{name}");
        (block, "animtest:entity".to_owned())
    });
    let wire = vec!["animtest:entity".to_owned()];
    install(BlockEntityTypes::new(entities.into(), wire)).unwrap();
    let own = r#"{"model":{"type":"minecraft:model","model":"minecraft:block/stone"}}"#;
    let manifest = manifest("animtest", "");
    let mut files = vec![
        ("horizon-mod.toml", manifest.as_str()),
        ("assets/animtest/items/smoker.json", own),
    ];
    files.extend(blocks.iter().map(|(name, text)| (&**name, &**text)));
    let m = folder_mod(&scratch.path().join("mod"), &files);
    let root =
        resource_root_fixture(&base, Path::new(""), &[m], &scratch.path().join("cache")).unwrap();
    let registry = &Assets::load(&root).unwrap().registry;
    let animate = crate::animate_tick::AnimateTables::load(&root, registry).unwrap();
    let renderer = crate::block_entity_render::BlockEntityRenderer::load(
        &horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        registry,
        &horizon_world::item_defaults::read(&root).unwrap(),
    )
    .unwrap();
    for name in templates {
        let (mut animated, mut drawn) = (false, 0);
        for id in (0..registry.len()).map(|i| BlockStateId(i as u32)) {
            let mut state = registry.state(id).unwrap().clone();
            if state.name == format!("animtest:entity_{name}") {
                assert_eq!(animate.describe(id), "None", "{state:?}");
                assert!(!renderer.renders(id.0), "{state:?}");
            }
            if state.name != format!("animtest:{name}") {
                continue;
            }
            state.name = format!("minecraft:{name}");
            let template = registry.id(&state).unwrap();
            let vanilla = animate.describe(template);
            assert_eq!(animate.describe(id), vanilla, "{state:?}");
            animated |= vanilla != "None";
            assert_eq!(
                renderer.renders(id.0),
                renderer.renders(template.0),
                "{state:?}"
            );
            drawn += usize::from(renderer.renders(id.0));
        }
        // Every chest state, and the lectern's with a book.
        let draws = match name {
            "chest" | "trapped_chest" => 24,
            "lectern" => 8,
            _ => 0,
        };
        assert_eq!((animated, drawn), (draws == 0, draws), "{name}");
        let item = fs::read(root.join(format!("assets/animtest/items/{name}.json"))).ok();
        // The mod's own definition stays the one it ships.
        let vanilla = fs::read(base.join(format!("assets/minecraft/items/{name}.json"))).unwrap();
        assert_eq!(item, (name != "smoker").then_some(vanilla), "{name}");
    }
}

/// A block whose template's shape depends on more than its state (a spike's offset, a shulker
/// box's lid) has that shape too, state by state; without it the first entity to touch the block
/// stops the game. A shape of the mod's own stays as declared.
#[test]
#[ignore = "daily"]
fn a_block_on_a_template_with_a_changing_shape_collides_as_its_template() {
    use horizon_core::geometry::{Direction, VoxelShape};
    use horizon_world::{
        block_collision::{BlockCollisionRegistry, DynamicCollisionWorld, ShulkerCollisionState},
        block_support::{BlockSupportRegistry, SupportType},
        collision::CachedCollisionRegistry,
        dynamic_support::DynamicSupportWorld,
        registry::BlockStateId,
    };
    /// A world where every shulker box is half open.
    struct HalfOpen;
    impl DynamicSupportWorld for HalfOpen {
        type Error = std::convert::Infallible;
        fn shulker_is_closed(
            &mut self,
            _: [i32; 3],
        ) -> std::result::Result<Option<bool>, Self::Error> {
            Ok(Some(false))
        }
        fn moving_piston_shape(
            &mut self,
            _: [i32; 3],
        ) -> std::result::Result<Option<VoxelShape>, Self::Error> {
            Ok(None)
        }
    }
    impl DynamicCollisionWorld for HalfOpen {
        fn shulker_collision_state(
            &mut self,
            _: [i32; 3],
        ) -> std::result::Result<Option<ShulkerCollisionState>, Self::Error> {
            Ok(Some(ShulkerCollisionState {
                previous_progress: 0.5,
                progress: 0.5,
            }))
        }
    }
    let Some(base) = prepared() else {
        return;
    };
    let scratch =
        std::env::temp_dir().join(format!("horizon-content-dynamic-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    let templates = [
        "pointed_dripstone",
        "icicle",
        "bamboo",
        "shulker_box",
        "powder_snow",
    ];
    let files: Vec<(String, String)> = templates
        .iter()
        .map(|template| {
            (
                format!("data/dyntest/horizon/block/{template}.json"),
                format!(r#"{{"template":"minecraft:{template}"}}"#),
            )
        })
        .chain([(
            "data/dyntest/horizon/block/crate.json".to_owned(),
            r#"{"template":"minecraft:shulker_box","shapes":{"default":[[0.25,0,0.25,0.75,1,0.75]]}}"#
                .to_owned(),
        )])
        .collect();
    let manifest = manifest("dyntest", "");
    let mut entries = vec![("horizon-mod.toml", manifest.as_str())];
    entries.extend(
        files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    );
    let m = folder_mod(&scratch.join("mod"), &entries);
    let root = resource_root_fixture(&base, Path::new(""), &[m], &scratch.join("cache")).unwrap();
    let registry = &Assets::load(&root).unwrap().registry;
    let table = |name: &str| {
        nbt::read_named(&fs::read(root.join(name)).unwrap(), nbt::Limits::tables())
            .unwrap()
            .0
            .tag
    };
    let cached =
        CachedCollisionRegistry::from_nbt(&table("cached-collision.nbt"), registry).unwrap();
    let collision = BlockCollisionRegistry::new(std::sync::Arc::new(cached)).unwrap();
    let support =
        BlockSupportRegistry::from_nbt(&table("worldgen/blocks/cached-support.nbt"), registry)
            .unwrap();
    let position = [3, 70, 8];
    let boxes = |state| {
        collision
            .collision_shape(&mut HalfOpen, state, position)
            .unwrap()
            .boxes()
            .to_vec()
    };
    let faces = |state| {
        Direction::ALL.map(|direction| {
            support
                .is_face_sturdy(&mut HalfOpen, state, position, direction, SupportType::Full)
                .unwrap()
        })
    };
    let mut compared = 0;
    for id in (0..registry.len()).map(|i| BlockStateId(i as u32)) {
        let mut state = registry.state(id).unwrap().clone();
        let Some(name) = state.name.strip_prefix("dyntest:") else {
            continue;
        };
        if name == "crate" {
            assert_eq!(boxes(id)[0].min_position().x, 0.25);
            assert_eq!(boxes(id)[0].max_position().y, 1.0);
            continue;
        }
        state.name = format!("minecraft:{name}");
        let template = registry.id(&state).unwrap();
        assert_eq!(boxes(id), boxes(template), "{state:?}");
        assert_eq!(faces(id), faces(template), "{state:?}");
        compared += 1;
    }
    assert!(compared > templates.len());
    fs::remove_dir_all(&scratch).unwrap();
}

/// The faces of a mod's block that hold others up come from its declared collision shape, as
/// vanilla's `getBlockSupportShape` does, whichever template it has.
#[test]
#[ignore = "daily"]
fn declared_shapes_decide_which_faces_are_sturdy() {
    use horizon_core::geometry::Direction::{Down, East, Up};
    use horizon_world::level::Behaviours;

    let Some(base) = prepared() else {
        return;
    };
    let scratch = std::env::temp_dir().join(format!("horizon-mod-sturdy-{}", std::process::id()));
    let _ = fs::remove_dir_all(&scratch);
    let dir = scratch.join("shelf");
    for (name, text) in [
        (
            "horizon-mod.toml",
            "id = \"shelf\"\nname = \"Shelf\"\nversion = \"0.1.0\"\napi = \"0.2\"\nside = \"both\"\ncapabilities = [\"registries\"]\n",
        ),
        (
            "data/shelf/horizon/block/tray.json",
            r#"{"template": "minecraft:iron_block", "shapes": {"default": [[0, 0, 0, 1, 0.25, 1]]}}"#,
        ),
        (
            "data/shelf/horizon/block/post.json",
            r#"{"template": "minecraft:iron_block", "shapes": {"default": [[0.375, 0, 0.375, 0.625, 1, 0.625]]}}"#,
        ),
        (
            "data/shelf/horizon/block/crate.json",
            r#"{"template": "minecraft:end_rod", "shapes": {"default": [[0, 0, 0, 1, 1, 1]]}}"#,
        ),
        (
            "data/shelf/horizon/block/plain.json",
            r#"{"template": "minecraft:iron_block"}"#,
        ),
        // A full outline, and a collision shape that differs by state.
        (
            "data/shelf/horizon/block/lid.json",
            r#"{"template": "minecraft:iron_block", "state_properties": {"low": {"type": "boolean"}},
                "shapes": {"default": [[0, 0, 0, 1, 1, 1]]},
                "collision_shapes": {"property": "low", "values":
                    {"false": [[0, 0, 0, 1, 1, 1]], "true": [[0, 0, 0, 1, 0.25, 1]]}}}"#,
        ),
    ] {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let package = horizon_mod_package::Package::read(&dir).unwrap();
    let m = ContentMod {
        id: "shelf".into(),
        content: Content::read(&dir, &package.manifest).unwrap(),
        jars: Vec::new(),
    };
    let relative = relative_base(&base);
    let root = resource_root_fixture(
        &relative,
        Path::new(""),
        std::slice::from_ref(&m),
        &scratch.join("cache"),
    )
    .unwrap();
    let assets = Assets::load(&root).unwrap();
    let registry = &assets.registry;
    let b = Behaviours::load(registry, &root).unwrap();
    // Full, centre and rigid support, on the top, bottom and east faces.
    let faces = |id: &str| {
        let state = registry.default_state(id).unwrap();
        [Up, Down, East].map(|d| {
            [
                b.is_face_sturdy(state, d),
                b.is_face_sturdy_center(state, d),
                b.is_face_sturdy_rigid(state, d),
            ]
        })
    };
    let (all, none) = ([true; 3], [false; 3]);
    assert_eq!(faces("shelf:tray"), [none, all, none]);
    let middle = [false, true, false];
    assert_eq!(faces("shelf:post"), [middle, middle, none]);
    assert_eq!(faces("shelf:crate"), [all; 3]);
    assert_eq!(faces("shelf:plain"), [all; 3]);
    // World generation reads the same faces from its own table.
    let file = horizon_world::registry::BlockTableFile::open(
        &root.join("worldgen/blocks/cached-support.nbt"),
        registry,
    )
    .unwrap();
    let support = horizon_world::block_support::CachedBlockSupportRegistry::from_table(
        file.table("support").unwrap(),
    )
    .unwrap();
    let tray = registry.default_state("shelf:tray").unwrap();
    for (direction, sturdy) in [(Up, false), (Down, true)] {
        let full = horizon_world::block_support::SupportType::Full;
        assert_eq!(
            support.is_face_sturdy(tray, direction, full).unwrap(),
            Some(sturdy)
        );
    }
    for (low, sturdy) in [("false", true), ("true", false)] {
        let mut lid = registry
            .state(registry.default_state("shelf:lid").unwrap())
            .unwrap()
            .clone();
        lid.properties.insert("low".into(), low.into());
        let lid = registry.id(&lid).unwrap();
        assert_eq!(b.is_face_sturdy(lid, Up), sturdy, "low={low}");
        let full = horizon_world::block_support::SupportType::Full;
        assert_eq!(
            support.is_face_sturdy(lid, Up, full).unwrap(),
            Some(sturdy),
            "low={low}"
        );
    }
    fs::remove_dir_all(scratch).unwrap();
}
