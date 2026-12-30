//! Native suffocation predicates bound to a registry and a resolved block-tag set.
use crate::{
    block_collision::{BlockCollisionRegistry, CollisionQueryError, DynamicCollisionWorld},
    compression::invalid,
    registry::BlockStateId,
};
use horizon_core::geometry::{ShapeOp, VoxelShape};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    sync::Arc,
};

#[derive(Clone, Copy, Debug)]
pub enum SuffocationDefinition {
    TaggedFullCollision,
    Always,
    Never,
    NotExtendedPiston,
    ClosedShulker,
}
#[derive(Clone, Copy, Debug)]
enum Rule {
    Constant(bool),
    DynamicFull,
    Shulker,
}

pub struct SuffocationRegistry {
    collisions: Arc<BlockCollisionRegistry>,
    rules: Vec<Rule>,
}
impl SuffocationRegistry {
    pub fn collisions(&self) -> &BlockCollisionRegistry {
        &self.collisions
    }

    /// Rebind after the causes_suffocation tag changes. Definition keys and tag
    /// members are canonical block identifiers from the same pinned registry.
    pub fn new(
        collisions: Arc<BlockCollisionRegistry>,
        definitions: &BTreeMap<String, SuffocationDefinition>,
        causes_suffocation: &BTreeSet<String>,
    ) -> io::Result<Self> {
        let registry = collisions.registry();
        if definitions
            .keys()
            .chain(causes_suffocation)
            .any(|name| registry.default_state(name).is_none())
        {
            return Err(invalid("unknown suffocation definition or tag member"));
        }
        let mut full_shapes = HashMap::new();
        let mut rules = Vec::with_capacity(registry.len());
        for index in 0..registry.len() {
            let id = BlockStateId(index as u32);
            let state = registry.state(id).unwrap();
            let definition = definitions
                .get(&state.name)
                .ok_or_else(|| invalid("missing suffocation definition"))?;
            let rule = match definition {
                SuffocationDefinition::Always => Rule::Constant(true),
                SuffocationDefinition::Never => Rule::Constant(false),
                SuffocationDefinition::NotExtendedPiston => {
                    Rule::Constant(match state.properties.get("extended").map(String::as_str) {
                        Some("false") => true,
                        Some("true") => false,
                        _ => return Err(invalid("invalid piston suffocation property")),
                    })
                }
                SuffocationDefinition::ClosedShulker => Rule::Shulker,
                SuffocationDefinition::TaggedFullCollision => {
                    if !causes_suffocation.contains(&state.name) {
                        Rule::Constant(false)
                    } else if collisions.has_block_entity_shapes(id) {
                        // The block entity's shapes: which ones, only a position tells.
                        Rule::DynamicFull
                    } else if let Some(shape) = collisions.cached_shapes().cached_shape(id)? {
                        let identity = std::ptr::from_ref(shape);
                        let full = if let Some(full) = full_shapes.get(&identity) {
                            *full
                        } else {
                            let full = !shape
                                .join_is_not_empty(&VoxelShape::block(), ShapeOp::XOR)
                                .map_err(|e| invalid(e.to_string()))?;
                            full_shapes.insert(identity, full);
                            full
                        };
                        Rule::Constant(full)
                    } else {
                        Rule::DynamicFull
                    }
                }
            };
            rules.push(rule);
        }
        Ok(Self { collisions, rules })
    }

    /// Constant suffocation answer for `state` alone, without reading a level position.
    /// Returns `None` for states outside the registry or whose answer depends on a position or
    /// block entity (a shulker box or a dynamic collision shape).
    pub fn constant(&self, state: BlockStateId) -> Option<bool> {
        match *self.rules.get(state.0 as usize)? {
            Rule::Constant(value) => Some(value),
            Rule::DynamicFull | Rule::Shulker => None,
        }
    }

    pub fn is_suffocating<W: DynamicCollisionWorld>(
        &self,
        world: &mut W,
        state: BlockStateId,
        position: [i32; 3],
    ) -> Result<bool, CollisionQueryError<W::Error>> {
        let rule = self.rules.get(state.0 as usize).ok_or_else(|| {
            CollisionQueryError::Data(invalid("suffocation state outside registry"))
        })?;
        match rule {
            Rule::Constant(value) => Ok(*value),
            Rule::Shulker => world
                .shulker_is_closed(position)
                .map(|closed| closed != Some(false))
                .map_err(CollisionQueryError::Context),
            Rule::DynamicFull => self
                .collisions
                .collision_shape(world, state, position)?
                .join_is_not_empty(&VoxelShape::block(), ShapeOp::XOR)
                .map(|different| !different)
                .map_err(|error| CollisionQueryError::Data(invalid(error.to_string()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{collision::CachedCollisionRegistry, registry::BlockRegistry};
    use horizon_core::nbt::Tag;

    #[test]
    fn constant_answers_only_rules_that_read_no_position() {
        let state_tag = |name: &str, props: &[(&str, &str)]| {
            if props.is_empty() {
                Tag::String(name.into())
            } else {
                Tag::compound([
                    ("id", Tag::String(name.into())),
                    (
                        "properties",
                        Tag::compound(props.iter().map(|(k, v)| (*k, Tag::String((*v).into())))),
                    ),
                ])
            }
        };
        let state_tags = vec![
            state_tag("minecraft:stone", &[]),
            state_tag("minecraft:glass", &[]),
            state_tag("minecraft:mud", &[]),
            state_tag("minecraft:shulker_box", &[]),
            state_tag("minecraft:dynamic_block", &[]),
            state_tag("minecraft:piston", &[("extended", "false")]),
            state_tag("minecraft:piston", &[("extended", "true")]),
        ];
        let defaults = [
            ("minecraft:stone", Tag::Int(0)),
            ("minecraft:glass", Tag::Int(1)),
            ("minecraft:mud", Tag::Int(2)),
            ("minecraft:shulker_box", Tag::Int(3)),
            ("minecraft:dynamic_block", Tag::Int(4)),
            ("minecraft:piston", Tag::Int(5)),
        ];
        let registry = &BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(state_tags)),
            ("defaults", Tag::compound(defaults)),
        ]))
        .expect("registry");
        let states = (0..registry.len())
            .map(|id| registry.state(BlockStateId(id as u32)).unwrap().to_nbt())
            .collect::<Vec<_>>();
        let empty = Tag::compound([
            ("x", Tag::LongArray(vec![0])),
            ("y", Tag::LongArray(vec![0])),
            ("z", Tag::LongArray(vec![0])),
            ("occupied", Tag::ByteArray(Vec::new())),
            ("cube", Tag::Byte(0)),
            ("cube_axes", Tag::Byte(0)),
            ("discrete_min", Tag::IntArray(vec![0; 3])),
            ("discrete_max", Tag::IntArray(vec![0; 3])),
        ]);
        let full = Tag::compound([
            ("x", Tag::LongArray(vec![0, f64::to_bits(1.0) as i64])),
            ("y", Tag::LongArray(vec![0, f64::to_bits(1.0) as i64])),
            ("z", Tag::LongArray(vec![0, f64::to_bits(1.0) as i64])),
            ("occupied", Tag::ByteArray(vec![1])),
            ("cube", Tag::Byte(0)),
            ("cube_axes", Tag::Byte(0)),
            ("discrete_min", Tag::IntArray(vec![0, 0, 0])),
            ("discrete_max", Tag::IntArray(vec![1, 1, 1])),
        ]);
        // stone=full(1), glass=empty(0), mud=full(1), shulker=full(1), dynamic=uncached(-1), pistons=full(1)
        let nbt = Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states)),
            ("shapes", Tag::List(vec![empty, full])),
            ("cached_shapes", Tag::IntArray(vec![1, 0, 1, 1, -1, 1, 1])),
        ]);
        let cached = CachedCollisionRegistry::from_nbt(&nbt, registry).expect("cached collisions");
        let collisions =
            Arc::new(BlockCollisionRegistry::new(Arc::new(cached)).expect("collision registry"));
        let definitions = BTreeMap::from([
            (
                "minecraft:stone".to_owned(),
                SuffocationDefinition::TaggedFullCollision,
            ),
            ("minecraft:glass".to_owned(), SuffocationDefinition::Never),
            ("minecraft:mud".to_owned(), SuffocationDefinition::Always),
            (
                "minecraft:shulker_box".to_owned(),
                SuffocationDefinition::ClosedShulker,
            ),
            (
                "minecraft:dynamic_block".to_owned(),
                SuffocationDefinition::TaggedFullCollision,
            ),
            (
                "minecraft:piston".to_owned(),
                SuffocationDefinition::NotExtendedPiston,
            ),
        ]);
        let causes = BTreeSet::from([
            "minecraft:stone".to_owned(),
            "minecraft:dynamic_block".to_owned(),
        ]);
        let suffocation = SuffocationRegistry::new(collisions, &definitions, &causes).unwrap();

        assert_eq!(suffocation.constant(BlockStateId(0)), Some(true)); // stone (tagged full)
        assert_eq!(suffocation.constant(BlockStateId(1)), Some(false)); // glass (Never)
        assert_eq!(suffocation.constant(BlockStateId(2)), Some(true)); // mud (Always)
        assert_eq!(suffocation.constant(BlockStateId(3)), None); // shulker_box (ClosedShulker)
        assert_eq!(suffocation.constant(BlockStateId(4)), None); // dynamic_block (DynamicFull)
        assert_eq!(suffocation.constant(BlockStateId(5)), Some(true)); // piston extended=false
        assert_eq!(suffocation.constant(BlockStateId(6)), Some(false)); // piston extended=true
        assert_eq!(suffocation.constant(BlockStateId(99)), None); // outside registry
    }
}
