use super::*;
use crate::game::native_entity_refs::tests::with_game;
use horizon_core::geometry::Vec3;

/// `StructureBlockEntity.loadAdditional` calls `updateBlockState()` even
/// when the entity's serialized NBT matches what was already stored (e.g.
/// `/setblock ... structure_block[mode=save]{mode:"LOAD"}` over a bare
/// structure block).
#[test]
#[ignore = "daily"]
fn structure_block_nbt_load_syncs_mode_property_even_when_nbt_unchanged() {
    with_game(|game| {
        let pos = [4, 64, 4];
        let key = (pos[0], pos[1], pos[2]);
        let Some(load_state) = game
            .pack
            .assets
            .registry
            .default_state("minecraft:structure_block")
        else {
            return;
        };
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.world.set(pos[0], pos[1], pos[2], load_state).unwrap();
        game.world.block_entities.insert(
            key,
            BlockEntity::StructureBlock(Box::new(
                horizon_client::structure_block::StructureBlock::new(
                    horizon_client::structure_block::StructureMode::Load,
                ),
            )),
        );
        game.set_mode_property(key, "minecraft:structure_block", "save");
        let before = game
            .pack
            .assets
            .registry
            .state(game.world.block(pos[0], pos[1], pos[2]))
            .and_then(|s| s.properties.get("mode").map(String::as_str));
        assert_eq!(before, Some("save"));
        // State-only correction syncs the block state back to `load`
        // without reporting a serialized entity-tag change.
        assert!(!game.load_block_entity_nbt(pos, r#"{mode:"LOAD"}"#));
        let after = game
            .pack
            .assets
            .registry
            .state(game.world.block(pos[0], pos[1], pos[2]))
            .and_then(|s| s.properties.get("mode").map(String::as_str));
        assert_eq!(after, Some("load"));
    });
}

/// `BlockDataAccessor.setData` captures the block state before loading the
/// entity and re-sends that state (`sendBlockUpdated(pos, old, old, 3)`):
/// a `/data merge` that loads a structure block's new mode into its entity
/// leaves the authoritative (stored) block state at the loaded mode, while
/// the immediate guest update packet still carries the pre-load state.
#[test]
#[ignore = "daily"]
fn a_data_merge_keeps_the_loaded_mode_in_the_stored_state() {
    with_game(|game| {
        let pos = [4, 64, 4];
        let key = (pos[0], pos[1], pos[2]);
        let Some(state) = game
            .pack
            .assets
            .registry
            .default_state("minecraft:structure_block")
        else {
            return;
        };
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.world.set(pos[0], pos[1], pos[2], state).unwrap();
        game.world.block_entities.insert(
            key,
            BlockEntity::StructureBlock(Box::new(
                horizon_client::structure_block::StructureBlock::new(
                    horizon_client::structure_block::StructureMode::Save,
                ),
            )),
        );
        game.set_mode_property(key, "minecraft:structure_block", "save");
        let before = game.world.block(pos[0], pos[1], pos[2]);
        let before_mode = game
            .pack
            .assets
            .registry
            .state(before)
            .and_then(|s| s.properties.get("mode").map(String::as_str));
        assert_eq!(before_mode, Some("save"));
        // The loaded mode's state, as `StructureBlockEntity.updateBlockState`
        // writes it: the same state with mode=load.
        let loaded = {
            let registry = &game.pack.assets.registry;
            let mut wanted = registry
                .state(before)
                .expect("the structure block state is registered")
                .clone();
            wanted.properties.insert("mode".into(), "load".into());
            registry.resolve(&wanted).expect("mode=load resolves")
        };
        // What `/data merge block 4 64 4 {mode:"LOAD"}` hands `setData`: the
        // entity's saved tag with the merged mode.
        let mut tag = game.block_entity_nbt(pos).expect("the entity encodes");
        if let Tag::Compound(c) = &mut tag {
            c.insert("mode".into(), Tag::String("LOAD".into()));
        }
        game.set_data_of(&DataRef::Block(pos), tag).unwrap();
        // The load wrote the new mode into the entity...
        assert!(matches!(
            game.world.block_entities.get(&key),
            Some(BlockEntity::StructureBlock(b))
                if b.mode == horizon_client::structure_block::StructureMode::Load
        ));
        // The authoritative state is the loaded one...
        assert_eq!(game.world.block(pos[0], pos[1], pos[2]), loaded);
        let after_mode = game
            .pack
            .assets
            .registry
            .state(game.world.block(pos[0], pos[1], pos[2]))
            .and_then(|s| s.properties.get("mode").map(String::as_str));
        assert_eq!(after_mode, Some("load"));
        // ...while the immediate guest update re-sends the pre-load state, packet only.
        assert_eq!(game.world.block_packet_states.get(&key), Some(&before));
        assert_eq!(game.world.packet_block(key), before);
    });
}

/// `lan_guest_joined`'s placement-only pass, between a forced write and
/// the tracker pass, must not spend the marks in either dimension.
#[test]
#[ignore = "daily"]
fn guest_placement_keeps_forced_metadata_in_each_dimension() {
    use horizon_client::lan::entity::{EntityState, States};
    with_game(|game| {
        for elsewhere in [false, true] {
            game.persist.force_meta(12, 8);
            let mut parked = elsewhere.then(|| std::mem::take(&mut game.persist));
            let mut placement = States::default();
            placement.push(EntityState {
                id: 12,
                ..Default::default()
            });
            game.lan_entity_uuids(&mut placement);
            if let Some(ref mut saved) = parked {
                std::mem::swap(&mut game.persist, saved);
            }
            assert_eq!(game.persist.forced_meta.get(&12), Some(&[1 << 8, 0, 0, 0]));
            let mut snapshot = States::default();
            snapshot.push(EntityState {
                id: 12,
                ..Default::default()
            });
            game.lan_entity_uuids(&mut snapshot);
            assert_eq!(snapshot.as_slice()[0].forced_meta, [1 << 8, 0, 0, 0]);
            game.spend_forced_meta();
            assert!(game.persist.forced_meta.is_empty());
        }
    });
}

/// `EntityDataAccessor.setData` keeps the entity's id and UUID: a
/// `/data merge` that carries a different UUID does not take, and a
/// display's load marks its start delay forced
/// (`Display.setTransformationInterpolationDelay`).
#[test]
#[ignore = "daily"]
fn merging_display_nbt_keeps_the_uuid_and_forces_the_start_delay() {
    with_game(|game| {
        let mut raw = Compound::new();
        raw.insert(
            "Pos".into(),
            Tag::List(
                [0.5f64, 64.0, 0.5]
                    .map(|v| Tag::Double(v.to_bits()))
                    .to_vec(),
            ),
        );
        game.persist.raw.insert(12, Tag::Compound(raw));
        game.persist.uuids.insert(12, [1, 2, 3, 4]);
        game.others.push(super::super::OtherEntity {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            item_transformation: None,
            knot_check: None,
            eye: None,
            interaction: None,
            id: 12,
            kind: "minecraft:block_display".into(),
            position: Vec3::new(0.5, 64.0, 0.5),
            yaw: 0.0,
            pitch: 0.0,
        });
        let mut merge = Compound::new();
        merge.insert(
            "Pos".into(),
            Tag::List(
                [0.5f64, 64.0, 0.5]
                    .map(|v| Tag::Double(v.to_bits()))
                    .to_vec(),
            ),
        );
        merge.insert("UUID".into(), Tag::IntArray(vec![9, 9, 9, 9]));
        merge.insert("start_interpolation".into(), Tag::Int(0));
        game.apply_entity_nbt(Target::Other(12), Tag::Compound(merge))
            .unwrap();
        assert_eq!(game.uuid_for(12), [1, 2, 3, 4]);
        assert_eq!(game.persist.forced_meta.get(&12), Some(&[1 << 8, 0, 0, 0]));
        game.spend_forced_meta();
        let ctx = horizon_command::Context {
            root: 0,
            nodes: vec![],
            args: vec![horizon_command::ParsedArg {
                name: "nbt".into(),
                value: horizon_command::Arg::Str("{start_interpolation:0}".into()),
                range: (0, 23),
            }],
            command: None,
            range: (0, 23),
            child: None,
            literals: vec![],
        };
        for _ in 0..2 {
            assert_eq!(
                game.cmd_data_in(
                    "data.merge",
                    &ctx,
                    DataRef::Entity(Target::Other(12)),
                    game.dim
                )
                .unwrap(),
                1
            );
            assert_eq!(game.persist.forced_meta.get(&12), Some(&[1 << 8, 0, 0, 0]));
            game.spend_forced_meta();
        }
    });
}

#[test]
#[ignore = "daily"]
fn data_modify_reads_its_source_before_the_block_target() {
    with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        game.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
        );
        game.block_ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        assert!(
            !game.run_command("data modify block 4 200 4 fz.a[0] prepend string storage fz:probe")
        );
        let lines = game.ui.chat.recent_lines(4);
        assert!(
            lines.iter().any(|l| l == "Expected a value: got {}"),
            "{lines:?}"
        );
        assert!(!game.run_command("data modify block 4 200 4 fz.a set value {x:1}"));
        let lines = game.ui.chat.recent_lines(4);
        assert!(
            lines
                .iter()
                .any(|l| l == "The target block is not a block entity"),
            "{lines:?}"
        );
    });
}
