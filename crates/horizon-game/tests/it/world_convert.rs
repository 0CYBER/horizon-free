//! End-to-end test of the real `horizon-client convert` subcommand on a small synthetic world
//! with synthetic prepared resources (no Mojang files required).
use horizon_client::{
    assets::Assets,
    biome::Biomes,
    chunk::{Chunk, LevelShape, SavedProto},
    containers::BlockEntity,
    save::{self, CONVERT_JOURNAL, Level, NATIVE_LEVEL, NATIVE_STORE, SaveTables},
};
use horizon_core::{
    nbt::{Limits, NamedTag, Tag},
    position::{BlockPos, ChunkPos},
    ticks::{SavedTick, TickPriority, TickTypeId},
    version::DATA_VERSION,
};
use horizon_world::{
    compression::Compression,
    region::{ChunkRecord, RegionFile, RegionWriter},
    registry::BlockRegistry,
};
use std::{
    fs,
    path::Path,
    process::{Command, Output, Stdio},
    sync::Arc,
};

const FULL_POS: (i32, i32) = (-2, 3);
const PROTO_POS: (i32, i32) = (4, 4);
const ENTITY_POS: (i32, i32) = (33, 4);
const POI_POS: (i32, i32) = (-33, 4);

const FULL_FILE: &str = "region/r.-1.0.mca";
const PROTO_FILE: &str = "region/r.0.0.mca";
const ENTITY_FILE: &str = "entities/r.1.0.mca";
const POI_FILE: &str = "poi/r.-2.0.mca";

const SYNTHETIC_BLOCKS: [&str; 8] = [
    "minecraft:air",
    "minecraft:bedrock",
    "minecraft:dirt",
    "minecraft:stone",
    "minecraft:sand",
    "minecraft:oak_planks",
    "minecraft:bricks",
    "minecraft:chest",
];

fn write_synthetic_resources(root: &Path) -> (&'static BlockRegistry, Biomes, SaveTables) {
    fs::create_dir_all(root.join("data/minecraft/worldgen/biome")).unwrap();
    fs::create_dir_all(root.join("data/minecraft/tags/item")).unwrap();

    fs::write(
        root.join("horizon-resources.json"),
        serde_json::json!({
            "version": horizon_core::VANILLA_VERSION,
            "data_version": DATA_VERSION,
        })
        .to_string(),
    )
    .unwrap();

    let states: Vec<serde_json::Value> = SYNTHETIC_BLOCKS
        .iter()
        .map(|name| {
            let air = *name == "minecraft:air";
            serde_json::json!([name, air, false, "", { "id": name }])
        })
        .collect();
    let defaults: serde_json::Map<String, serde_json::Value> = SYNTHETIC_BLOCKS
        .iter()
        .enumerate()
        .map(|(i, name)| ((*name).to_owned(), serde_json::json!(i)))
        .collect();
    let facts_json = serde_json::json!({ "states": states, "defaults": defaults }).to_string();
    fs::write(root.join("facts.json"), &facts_json).unwrap();

    let solid_list: Vec<&str> = SYNTHETIC_BLOCKS[1..].to_vec();
    let motion_tag = serde_json::json!({ "values": solid_list }).to_string();
    fs::write(
        root.join("block-tags.json"),
        serde_json::json!({
            "minecraft:blocks_motion_in_heightmap": motion_tag,
            "minecraft:blocks_motion_in_heightmap_no_leaves": motion_tag,
            "minecraft:blocks_fluid_flow": motion_tag,
        })
        .to_string(),
    )
    .unwrap();

    let behaviour_blocks: Vec<serde_json::Value> = SYNTHETIC_BLOCKS
        .iter()
        .map(|name| serde_json::json!({ "name": name, "class": ["Block"] }))
        .collect();
    let behaviour_states: Vec<serde_json::Value> = SYNTHETIC_BLOCKS
        .iter()
        .map(|_| serde_json::json!([0, 0]))
        .collect();
    let behaviour_items: serde_json::Map<String, serde_json::Value> = SYNTHETIC_BLOCKS
        .iter()
        .map(|name| ((*name).to_owned(), serde_json::json!({})))
        .collect();
    fs::write(
        root.join("block-behaviours.json"),
        serde_json::json!({
            "blocks": behaviour_blocks,
            "fluids": [],
            "states": behaviour_states,
            "items": behaviour_items,
        })
        .to_string(),
    )
    .unwrap();

    let registry_entries: serde_json::Map<String, serde_json::Value> = SYNTHETIC_BLOCKS
        .iter()
        .enumerate()
        .map(|(i, name)| ((*name).to_owned(), serde_json::json!({ "protocol_id": i })))
        .collect();
    fs::write(
        root.join("registries.json"),
        serde_json::json!({
            "minecraft:item": { "entries": registry_entries },
            "minecraft:block": { "entries": registry_entries },
            "minecraft:block_entity_type": {
                "entries": { "minecraft:chest": { "protocol_id": 0 } }
            },
        })
        .to_string(),
    )
    .unwrap();

    let gameplay_states: Vec<serde_json::Value> = SYNTHETIC_BLOCKS
        .iter()
        .enumerate()
        .map(|(i, name)| {
            serde_json::json!({
                "id": i,
                "item": name,
                "block_entity": *name == "minecraft:chest",
            })
        })
        .collect();
    fs::write(
        root.join("gameplay-facts.json"),
        serde_json::json!({ "states": gameplay_states }).to_string(),
    )
    .unwrap();

    let items: serde_json::Map<String, serde_json::Value> = SYNTHETIC_BLOCKS
        .iter()
        .map(|name| ((*name).to_owned(), serde_json::json!({})))
        .collect();
    fs::write(
        root.join("items.json"),
        serde_json::Value::Object(items).to_string(),
    )
    .unwrap();

    fs::write(root.join("data/minecraft/worldgen/biome/plains.json"), "{}").unwrap();
    fs::write(
        root.join("data/minecraft/tags/item/planks.json"),
        serde_json::json!({ "values": ["minecraft:oak_planks"] }).to_string(),
    )
    .unwrap();
    let command_blocks: serde_json::Map<String, serde_json::Value> = SYNTHETIC_BLOCKS
        .iter()
        .map(|name| ((*name).to_owned(), serde_json::json!({})))
        .collect();
    fs::write(
        root.join("command-registries.json"),
        serde_json::json!({
            "blocks": command_blocks,
            "items": SYNTHETIC_BLOCKS,
            "persistent_components": ["minecraft:lock"],
            "by_registry": {
                "minecraft:block": {
                    "ids": SYNTHETIC_BLOCKS,
                    "tags": []
                },
                "minecraft:item": {
                    "ids": SYNTHETIC_BLOCKS,
                    "tags": ["minecraft:planks"]
                },
                "minecraft:data_component_type": {
                    "ids": ["minecraft:lock"]
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let assets = Assets::load(root).unwrap();
    let registry = assets.registry;
    let tables = SaveTables::new(&assets);
    let biomes = Biomes::load_for_server(
        &horizon_client::resource_source::ResourceRoot::directory(root.to_path_buf()),
    )
    .unwrap();
    (registry, biomes, tables)
}

fn write_record(dir: &Path, file: &str, pos: (i32, i32), tag: &NamedTag) {
    let mut writer = RegionWriter::create(dir.join(file)).unwrap();
    let record = ChunkRecord::from_nbt(tag, Compression::Zlib, 0, Limits::saved()).unwrap();
    writer.write(ChunkPos::new(pos.0, pos.1), &record).unwrap();
    writer.finish().unwrap();
}

fn read_record(dir: &Path, file: &str, pos: (i32, i32)) -> NamedTag {
    RegionFile::open(dir.join(file))
        .unwrap()
        .read_nbt(ChunkPos::new(pos.0, pos.1))
        .unwrap()
        .unwrap()
}

fn populate_dimension(
    dir: &Path,
    shape: LevelShape,
    registry: &'static BlockRegistry,
    biomes: &Biomes,
    tables: &SaveTables,
    marker: i64,
) -> [NamedTag; 4] {
    let mut full = Chunk::with_layout(FULL_POS.0, FULL_POS.1, shape.column());
    let y = shape.min_y;
    let pos = (FULL_POS.0 * 16, y, FULL_POS.1 * 16);
    full.set(0, y, 0, 7); // minecraft:chest
    full.set(1, y, 0, 3); // minecraft:stone
    full.set_revised_block_entities(vec![(pos, BlockEntity::Chest(vec![None; 27]))], [None]);
    let extras = Arc::make_mut(full.saved.get_or_insert_with(Default::default));
    extras.last_update = marker;
    extras.block_ticks.push(SavedTick {
        kind: TickTypeId(3),
        pos: BlockPos::new(pos.0, pos.1, pos.2),
        delay: 5,
        priority: TickPriority::Normal,
    });
    let full_tag = save::encode_with(&full, registry, biomes, Some(tables), shape);

    let mut proto_col = Chunk::with_layout(PROTO_POS.0, PROTO_POS.1, shape.column());
    proto_col.set(2, y, 2, 3);
    let proto_tag = save::encode_proto(
        &SavedProto {
            column: proto_col,
            decorated: true,
            block_entities: Vec::new(),
            entities: Vec::new(),
            noise_biomes: None,
            retrogen: None,
            terrain_pending: false,
            item_registry: None,
        },
        registry,
        biomes,
        Some(tables),
        shape,
    );

    let entity_tag = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("Position", Tag::IntArray(vec![ENTITY_POS.0, ENTITY_POS.1])),
            (
                "Entities",
                Tag::List(vec![Tag::compound([(
                    "id",
                    Tag::String("minecraft:pig".into()),
                )])]),
            ),
        ]),
    };

    let poi_tag = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            (
                "Sections",
                Tag::compound([("0", Tag::compound([("Valid", Tag::Byte(1))]))]),
            ),
        ]),
    };

    write_record(dir, FULL_FILE, FULL_POS, &full_tag);
    write_record(dir, PROTO_FILE, PROTO_POS, &proto_tag);
    write_record(dir, ENTITY_FILE, ENTITY_POS, &entity_tag);
    write_record(dir, POI_FILE, POI_POS, &poi_tag);
    [full_tag, proto_tag, entity_tag, poi_tag]
}

fn run_cli(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_horizon-client"))
        .args(args)
        .current_dir(cwd)
        .env("HORIZON_HOME", cwd.join("home"))
        .env("HORIZON_LAUNCHER_HOME", cwd.join("launcher"))
        .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
        .env("XDG_DATA_HOME", cwd.join("xdg-data"))
        .env("XDG_CONFIG_HOME", cwd.join("xdg-config"))
        .env("HORIZON_NO_AUDIO", "1")
        .env_remove("HORIZON_SESSION_FILE")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
#[ignore = "daily"]
fn convert_command_round_trips_synthetic_world_and_refuses_invalid_worlds() {
    let scratch = tempfile::tempdir().unwrap();
    let cwd = scratch.path();
    let resources = cwd.join("resources");
    let (registry, biomes, tables) = write_synthetic_resources(&resources);

    let world = cwd.join("world");
    let mut level = Level {
        name: "CLI Convert Test".into(),
        seed: 1337,
        ..Default::default()
    };
    level.write(&world).unwrap();
    level.write(&world).unwrap();
    assert!(world.join("level.dat_old").is_file());
    let original_level_bytes = fs::read(world.join("level.dat")).unwrap();

    let dims = [
        ("minecraft:overworld", LevelShape::OVERWORLD),
        ("minecraft:the_nether", LevelShape::NETHER),
        ("mod:realm/deep", LevelShape::OVERWORLD),
    ];
    let expected: Vec<_> = dims
        .iter()
        .enumerate()
        .map(|(i, &(id, shape))| {
            let dir = save::dimension_dir(&world, id);
            let records = populate_dimension(&dir, shape, registry, &biomes, &tables, i as i64 + 1);
            (id, records)
        })
        .collect();

    let res_str = resources.to_str().unwrap();
    let world_str = world.to_str().unwrap();

    // 1. Anvil -> native via the real executable, with paths relative to where it was started
    // and another game folder: --game-dir must not move them.
    let to_native = run_cli(
        cwd,
        &[
            "--game-dir",
            "game",
            "--resources",
            "resources",
            "convert",
            "world",
            "--into",
            "native",
            "--verify",
        ],
    );
    assert!(
        to_native.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&to_native.stdout),
        String::from_utf8_lossy(&to_native.stderr),
    );
    let stdout = String::from_utf8_lossy(&to_native.stdout);
    assert!(
        stdout.contains("Converted 3 dimension(s) to native"),
        "{stdout}"
    );
    assert!(
        stdout.contains("verified 12 records, 0 differences"),
        "{stdout}"
    );
    assert!(!world.join(CONVERT_JOURNAL).exists());
    assert!(!world.join("level.dat_old").exists());
    assert!(save::validate_native_guard(&world).is_ok());
    assert_eq!(
        fs::read(world.join(NATIVE_LEVEL)).unwrap(),
        original_level_bytes
    );
    assert_eq!(
        fs::read(world.join("level.dat.anvil.backup")).unwrap(),
        original_level_bytes
    );
    for (id, _) in &expected {
        let dir = save::dimension_dir(&world, id);
        assert!(dir.join(NATIVE_STORE).is_dir());
        assert!(dir.join("chunks.anvil.backup").is_dir());
    }

    // 2. Refusal when already in target format exits non-zero and writes no crash report.
    let already_native = run_cli(
        cwd,
        &[
            "--resources",
            res_str,
            "convert",
            world_str,
            "--into",
            "native",
        ],
    );
    assert!(!already_native.status.success());
    assert!(
        String::from_utf8_lossy(&already_native.stderr).contains("already in native format"),
        "{}",
        String::from_utf8_lossy(&already_native.stderr)
    );
    assert!(!cwd.join("home/crash-reports").exists());

    // 3. Native -> Anvil via the real executable.
    let to_anvil = run_cli(
        cwd,
        &[
            "--resources",
            res_str,
            "convert",
            world_str,
            "--into",
            "anvil",
            "--verify",
        ],
    );
    assert!(
        to_anvil.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&to_anvil.stdout),
        String::from_utf8_lossy(&to_anvil.stderr),
    );
    let stdout = String::from_utf8_lossy(&to_anvil.stdout);
    assert!(
        stdout.contains("Converted 3 dimension(s) to anvil"),
        "{stdout}"
    );
    assert!(
        stdout.contains("verified 12 records, 0 differences"),
        "{stdout}"
    );
    assert!(!world.join(CONVERT_JOURNAL).exists());
    assert!(!world.join(NATIVE_LEVEL).exists());
    assert_eq!(
        fs::read(world.join("level.dat")).unwrap(),
        original_level_bytes
    );
    assert_eq!(
        fs::read(world.join("level.horizon.dat.backup")).unwrap(),
        original_level_bytes
    );
    for (id, [full, proto, entity, poi]) in &expected {
        let dir = save::dimension_dir(&world, id);
        assert!(!dir.join(NATIVE_STORE).exists());
        assert!(dir.join("chunks.horizon.backup").is_dir());
        assert!(dir.join("chunks.anvil.backup").is_dir());
        assert_eq!(&read_record(&dir, FULL_FILE, FULL_POS), full, "{id} full");
        assert_eq!(
            &read_record(&dir, PROTO_FILE, PROTO_POS),
            proto,
            "{id} proto"
        );
        assert_eq!(
            &read_record(&dir, ENTITY_FILE, ENTITY_POS),
            entity,
            "{id} entity"
        );
        assert_eq!(&read_record(&dir, POI_FILE, POI_POS), poi, "{id} poi");
    }

    // 4. Refusal on a world with an older DataVersion exits non-zero.
    let old_world = cwd.join("old-world");
    let mut old_level = Level::default();
    old_level.write(&old_world).unwrap();
    let mut root = save::read_dat(&old_world.join("level.dat")).unwrap();
    if let Some(Tag::Compound(data)) = root.get_mut("Data") {
        data.insert("DataVersion".into(), Tag::Int(DATA_VERSION - 1));
    }
    save::write_level_dat(&old_world, root).unwrap();
    fs::create_dir_all(save::dimension_dir(&old_world, "minecraft:overworld").join("region"))
        .unwrap();
    let old_res = run_cli(
        cwd,
        &[
            "--resources",
            res_str,
            "convert",
            old_world.to_str().unwrap(),
            "--into",
            "native",
        ],
    );
    assert!(!old_res.status.success());
    assert!(
        String::from_utf8_lossy(&old_res.stderr).contains("open the world in Horizon first"),
        "{}",
        String::from_utf8_lossy(&old_res.stderr)
    );
}

#[test]
#[ignore = "daily"]
fn convert_command_preserves_feature_gated_mod_and_datapack_item_tags_both_ways() {
    let scratch = tempfile::tempdir().unwrap();
    let cwd = scratch.path();
    let resources = cwd.join("resources");
    let (registry, biomes, tables) = write_synthetic_resources(&resources);

    // Content mod with an item tag (tests mod content overlay + stack.content).
    let dev_mod = cwd.join("feature-mod");
    fs::create_dir_all(dev_mod.join("data/feature_mod/tags/item")).unwrap();
    fs::write(
        dev_mod.join("horizon-mod.toml"),
        "id = 'feature_mod'\nname = 'Feature Mod'\nversion = '1.0.0'\napi = '0.2'\nside = 'both'\ncapabilities = ['registries']\n",
    )
    .unwrap();
    fs::write(
        dev_mod.join("data/feature_mod/tags/item/mod_keys.json"),
        serde_json::json!({
            "values": ["minecraft:oak_planks"]
        })
        .to_string(),
    )
    .unwrap();

    // Server-only content mod used to verify `--server` resolves dedicated-server mod sets.
    let server_mod = cwd.join("server-mod");
    fs::create_dir_all(server_mod.join("data/server_mod/tags/item")).unwrap();
    fs::write(
        server_mod.join("horizon-mod.toml"),
        "id = 'server_mod'\nname = 'Server Mod'\nversion = '1.0.0'\napi = '0.2'\nside = 'server'\ncapabilities = ['registries']\n",
    )
    .unwrap();
    fs::write(
        server_mod.join("data/server_mod/tags/item/server_keys.json"),
        serde_json::json!({
            "values": ["minecraft:stone"]
        })
        .to_string(),
    )
    .unwrap();

    let make_world = |world: &Path, enabled_features: Vec<String>, include_server_tag: bool| {
        let mut level = Level {
            name: "Feature Tag Convert".into(),
            seed: 42,
            enabled_features: enabled_features.into(),
            data_packs: Some((vec!["vanilla".into(), "file/pack".into()], Vec::new())),
            ..Default::default()
        };
        level.write(world).unwrap();

        let pack = world.join("datapacks/pack");
        fs::create_dir_all(pack.join("data/pack_test/tags/item")).unwrap();
        fs::write(
            pack.join("pack.mcmeta"),
            serde_json::json!({
                "pack": {
                    "min_format": [
                        horizon_core::version::DATA_PACK_FORMAT.0,
                        horizon_core::version::DATA_PACK_FORMAT.1
                    ],
                    "max_format": [
                        horizon_core::version::DATA_PACK_FORMAT.0,
                        horizon_core::version::DATA_PACK_FORMAT.1
                    ],
                    "description": "Feature tag test"
                },
                "features": {
                    "enabled": ["minecraft:redstone_experiments"]
                }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            pack.join("data/pack_test/tags/item/pack_keys.json"),
            serde_json::json!({
                "values": ["minecraft:bricks"]
            })
            .to_string(),
        )
        .unwrap();

        let shape = LevelShape::OVERWORLD;
        let mut chunk = Chunk::with_layout(FULL_POS.0, FULL_POS.1, shape.column());
        let y = shape.min_y;
        let base_x = FULL_POS.0 * 16;
        let base_z = FULL_POS.1 * 16;
        chunk.set(0, y, 0, 7); // minecraft:chest
        chunk.set(1, y, 0, 7); // minecraft:chest
        if include_server_tag {
            chunk.set(2, y, 0, 7); // minecraft:chest
        }
        let mut full_tag = save::encode_with(&chunk, registry, &biomes, Some(&tables), shape);
        let lock_chest = |x: i32, z: i32, item_tag: &str| {
            Tag::compound([
                ("id", Tag::String("minecraft:chest".into())),
                ("keepPacked", Tag::Byte(0)),
                ("x", Tag::Int(x)),
                ("y", Tag::Int(y)),
                ("z", Tag::Int(z)),
                ("Items", Tag::List(Vec::new())),
                (
                    "components",
                    Tag::compound([(
                        "minecraft:lock",
                        Tag::compound([("items", Tag::String(item_tag.into()))]),
                    )]),
                ),
            ])
        };
        let mut block_entities = vec![
            lock_chest(base_x, base_z, "#feature_mod:mod_keys"),
            lock_chest(base_x + 1, base_z, "#pack_test:pack_keys"),
        ];
        if include_server_tag {
            block_entities.push(lock_chest(base_x + 2, base_z, "#server_mod:server_keys"));
        }
        if let Tag::Compound(ref mut map) = full_tag.tag {
            map.insert("block_entities".into(), Tag::List(block_entities));
        }
        let overworld = save::dimension_dir(world, "minecraft:overworld");
        write_record(&overworld, FULL_FILE, FULL_POS, &full_tag);
        full_tag
    };

    let res_str = resources.to_str().unwrap();
    let dev_mod_str = dev_mod.to_str().unwrap();
    let server_mod_str = server_mod.to_str().unwrap();

    // 1. Default (integrated-server) conversion with feature-gated content-mod and datapack tags.
    let local_world = cwd.join("world-local");
    let expected_local = make_world(
        &local_world,
        vec![
            "minecraft:vanilla".into(),
            "minecraft:redstone_experiments".into(),
        ],
        false,
    );
    for into in ["native", "anvil"] {
        let out = run_cli(
            cwd,
            &[
                "--resources",
                res_str,
                "--dev-mod",
                dev_mod_str,
                "convert",
                local_world.to_str().unwrap(),
                "--into",
                into,
                "--verify",
            ],
        );
        assert!(
            out.status.success(),
            "local {into} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert_converted(&out, &local_world, into);
    }
    let overworld = save::dimension_dir(&local_world, "minecraft:overworld");
    let round_tripped = read_record(&overworld, FULL_FILE, FULL_POS);
    assert_eq!(round_tripped, expected_local);

    // 2. Dedicated-server (`--server`) conversion with server-side mod + feature-gated tags.
    let server_world = cwd.join("world-server");
    let expected_server = make_world(
        &server_world,
        vec![
            "minecraft:vanilla".into(),
            "minecraft:redstone_experiments".into(),
        ],
        true,
    );
    for into in ["native", "anvil"] {
        let out = run_cli(
            cwd,
            &[
                "--resources",
                res_str,
                "--dev-mod",
                dev_mod_str,
                "--dev-mod",
                server_mod_str,
                "convert",
                server_world.to_str().unwrap(),
                "--into",
                into,
                "--server",
                "--verify",
            ],
        );
        assert!(
            out.status.success(),
            "server {into} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert_converted(&out, &server_world, into);
    }
    // `--server` takes the dedicated server's mod side but runs no server.
    for file in ["server.properties", "eula.txt"] {
        assert!(!cwd.join(file).exists(), "convert --server wrote {file}");
    }
    let server_overworld = save::dimension_dir(&server_world, "minecraft:overworld");
    assert_eq!(
        read_record(&server_overworld, FULL_FILE, FULL_POS),
        expected_server
    );

    // 3. When the world does not enable the feature flag, the gated tag is inactive and strict
    // conversion refuses rather than silently dropping the `#tag` component value.
    let disabled_world = cwd.join("world-feature-off");
    make_world(&disabled_world, vec!["minecraft:vanilla".into()], false);
    let refused = run_cli(
        cwd,
        &[
            "--resources",
            res_str,
            "--dev-mod",
            dev_mod_str,
            "convert",
            disabled_world.to_str().unwrap(),
            "--into",
            "native",
            "--verify",
        ],
    );
    assert!(
        !refused.status.success(),
        "expected refusal when feature flag is off:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr),
    );
}

/// The command converted the world's one dimension `into` the format, not exited early.
fn assert_converted(out: &std::process::Output, world: &std::path::Path, into: &str) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&format!("Converted 1 dimension(s) to {into}")),
        "no conversion to {into}:\n{stdout}"
    );
    let overworld = save::dimension_dir(world, "minecraft:overworld");
    if into == "native" {
        assert!(overworld.join("chunks.horizon").is_dir());
        assert!(world.join("level.horizon.dat").is_file());
    } else {
        assert!(overworld.join("chunks.horizon.backup").is_dir());
        assert!(!world.join("level.horizon.dat").exists());
    }
}
