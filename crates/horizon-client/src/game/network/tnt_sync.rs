//! Server-side synched entity data emission and client-side application for
//! `PrimedTnt` (`DATA_FUSE_ID` = 8, `DATA_BLOCK_STATE_ID` = 9).

use horizon_client::lan::entity::EntityState;
use horizon_protocol::entity_data::{Value, serializer};
use horizon_world::registry::{BlockRegistry, BlockStateId};

/// `PrimedTnt`'s `DATA_FUSE_ID` (entry 8, 80 by default) and
/// `DATA_BLOCK_STATE_ID` (entry 9, `Blocks.TNT.defaultBlockState()`).
pub(super) fn tnt_meta(
    e: &mut EntityState,
    fuse: i32,
    block_state: Option<BlockStateId>,
    default_block_state: Option<BlockStateId>,
) {
    e.defaults.push((8, serializer::INT, Value::Int(80)));
    if fuse != 80 {
        e.meta.push((8, serializer::INT, Value::Int(fuse)));
    }
    if let Some(default) = default_block_state {
        e.defaults
            .push((9, serializer::BLOCK_STATE, Value::Id(default.0 as i32)));
    }
    if let Some(state) = block_state.filter(|&s| Some(s) != default_block_state) {
        e.meta
            .push((9, serializer::BLOCK_STATE, Value::Id(state.0 as i32)));
    }
}

/// Apply one `SetEntityData` entry to a remote `PrimedTnt`.
///
/// Unknown or out-of-range block-state IDs are ignored; receiving the default
/// `minecraft:tnt` block state clears any custom override back to `None`.
pub(super) fn apply_tnt_data(
    tnt: &mut super::tnt::PrimedTnt,
    index: u8,
    value: &Value,
    registry: &BlockRegistry,
) {
    match (index, value) {
        // PrimedTnt.DATA_FUSE_ID.
        (8, Value::Int(fuse)) => tnt.fuse = *fuse,
        // PrimedTnt.DATA_BLOCK_STATE_ID.
        (9, Value::Id(raw)) => {
            let Some(state) = u32::try_from(*raw).ok().map(BlockStateId) else {
                return;
            };
            if registry.state(state).is_none() {
                return;
            }
            tnt.block_state =
                (Some(state) != registry.default_state("minecraft:tnt")).then_some(state);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::{geometry::Vec3, nbt::Tag};

    fn tnt_state(id: i32) -> EntityState {
        let mut e = EntityState::default();
        e.reset(id, id as u128, "minecraft:tnt");
        e
    }

    #[test]
    fn primed_tnt_block_state_and_fuse_are_synched_with_defaults() {
        let default_tnt = BlockStateId(10);
        let stone = BlockStateId(42);
        let mut custom = tnt_state(1);
        tnt_meta(&mut custom, 40, Some(stone), Some(default_tnt));
        assert_eq!(
            custom.meta,
            vec![
                (8, serializer::INT, Value::Int(40)),
                (9, serializer::BLOCK_STATE, Value::Id(42)),
            ]
        );
        assert_eq!(
            custom.defaults,
            vec![
                (8, serializer::INT, Value::Int(80)),
                (9, serializer::BLOCK_STATE, Value::Id(10)),
            ]
        );

        let mut plain = tnt_state(2);
        tnt_meta(&mut plain, 80, None, Some(default_tnt));
        assert!(plain.meta.is_empty());
        assert_eq!(
            plain.defaults,
            vec![
                (8, serializer::INT, Value::Int(80)),
                (9, serializer::BLOCK_STATE, Value::Id(10)),
            ]
        );

        // Explicitly setting the default TNT state matches plain TNT and
        // still carries the default so resetting from a custom state syncs.
        let mut reset = tnt_state(1);
        tnt_meta(&mut reset, 80, Some(default_tnt), Some(default_tnt));
        assert!(reset.meta.is_empty());
        assert_eq!(reset.defaults, plain.defaults);
    }

    #[test]
    fn tnt_entity_data_applies_custom_resets_default_and_ignores_unknown() {
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
            (
                "states",
                Tag::List(vec![
                    Tag::String("minecraft:tnt".into()),
                    Tag::String("minecraft:stone".into()),
                    Tag::compound([
                        ("id", Tag::String("minecraft:tnt".into())),
                        (
                            "properties",
                            Tag::compound([("unstable", Tag::String("true".into()))]),
                        ),
                    ]),
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:tnt", Tag::Int(0)),
                    ("minecraft:stone", Tag::Int(1)),
                ]),
            ),
        ]))
        .unwrap();

        let mut tnt = super::super::tnt::PrimedTnt {
            size_answer: None,
            ticks: 0,
            attachment_lifetime: Default::default(),
            rotation: [0.0, 0.0],
            join: Default::default(),
            id: 7,
            position: Vec3::ZERO,
            previous: Vec3::ZERO,
            velocity: Vec3::ZERO,
            fuse: 80,
            on_ground: false,
            support: Default::default(),
            fall_distance: 0.0,
            stuck: Vec3::ZERO,
            in_water: false,
            owner: None,
            guest: None,
            primer: None,
            no_gravity: false,
            power: 4.0,
            used_portal: false,
            block_state: None,
        };

        // Fuse and custom block state apply.
        apply_tnt_data(&mut tnt, 8, &Value::Int(25), &registry);
        apply_tnt_data(&mut tnt, 9, &Value::Id(1), &registry);
        assert_eq!(tnt.fuse, 25);
        assert_eq!(tnt.block_state, Some(BlockStateId(1)));

        // Non-default TNT block state (unstable=true) is preserved as custom.
        apply_tnt_data(&mut tnt, 9, &Value::Id(2), &registry);
        assert_eq!(tnt.block_state, Some(BlockStateId(2)));

        // Out-of-range and negative block-state IDs are ignored.
        apply_tnt_data(&mut tnt, 9, &Value::Id(999), &registry);
        assert_eq!(tnt.block_state, Some(BlockStateId(2)));
        apply_tnt_data(&mut tnt, 9, &Value::Id(-1), &registry);
        assert_eq!(tnt.block_state, Some(BlockStateId(2)));

        // Default minecraft:tnt block state clears the custom override back to None.
        apply_tnt_data(&mut tnt, 9, &Value::Id(0), &registry);
        assert_eq!(tnt.block_state, None);
    }
}
