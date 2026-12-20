//! Registered fall-reset movement bound to pinned entity-inside shapes,
//! fluid states and live queries (`ServerPlayer.fallDamageResettingHack`).
use crate::{
    compression::invalid,
    fluid::{FluidHeightWorld, FluidKind, FluidState},
    interaction_shapes::InteractionShapes,
    registry::{BlockRegistry, BlockStateId},
    world_ray::FallResetHackWorld,
};
use horizon_core::{
    geometry::{Aabb, Vec3, VoxelShape},
    position::BlockPos,
};
use std::{collections::BTreeSet, fmt, io};
#[derive(Clone, Copy)]
struct State {
    reset: bool,
    end_portal: bool,
    end_gateway: bool,
    nether_portal: bool,
    fluid: FluidState,
}
pub struct FallRayRegistry<'s, 'r> {
    entity_inside: &'s InteractionShapes<'r>,
    states: Vec<State>,
    water_mask: u8,
}
impl<'s, 'r> FallRayRegistry<'s, 'r> {
    /// Tags are resolved snapshots; build a new binding after a tag reload.
    pub fn new(
        entity_inside: &'s InteractionShapes<'r>,
        reset_blocks: &BTreeSet<String>,
        water_fluids: &BTreeSet<String>,
    ) -> io::Result<Self> {
        let registry = entity_inside.registry();
        if reset_blocks
            .iter()
            .any(|name| registry.default_state(name).is_none())
        {
            return Err(invalid("unknown fall-reset block tag member"));
        }
        let mut water_mask = 0;
        for name in water_fluids {
            water_mask |= FluidKind::from_name(name)
                .ok_or_else(|| invalid("unknown water fluid tag member"))?
                .mask();
        }
        let mut states = Vec::with_capacity(registry.len());
        for i in 0..registry.len() {
            let state = registry.state(BlockStateId(i as u32)).unwrap();
            states.push(State {
                reset: reset_blocks.contains(&state.name),
                end_portal: state.name == "minecraft:end_portal",
                end_gateway: state.name == "minecraft:end_gateway",
                nether_portal: state.name == "minecraft:nether_portal",
                fluid: FluidState::from_block(state)?,
            });
        }
        Ok(Self {
            entity_inside,
            states,
            water_mask,
        })
    }
    fn state(&self, id: BlockStateId) -> io::Result<State> {
        self.states
            .get(id.0 as usize)
            .copied()
            .ok_or_else(|| invalid("ray block state outside registry"))
    }
    pub fn fluid_for_block(&self, id: BlockStateId) -> io::Result<FluidState> {
        Ok(self.state(id)?.fluid)
    }
    pub fn water_mask(&self) -> u8 {
        self.water_mask
    }
    pub fn registry(&self) -> &'r BlockRegistry {
        self.entity_inside.registry()
    }
}
pub trait FallRayWorld {
    type Error;
    fn block_state(&mut self, p: BlockPos) -> Result<BlockStateId, Self::Error>;
    fn fluid_state(&mut self, p: BlockPos) -> Result<FluidState, Self::Error>;
    fn players_nether_portal_delay(&mut self) -> Result<i32, Self::Error>;
    fn reset_fall_distance(&mut self) -> Result<(), Self::Error>;
}
#[derive(Debug)]
pub enum FallRayError<E> {
    Data(io::Error),
    World(E),
}
impl<E: fmt::Display> fmt::Display for FallRayError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Data(e) => e.fmt(f),
            Self::World(e) => e.fmt(f),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for FallRayError<E> {}
struct Bound<'a, 's, 'r, W> {
    registry: &'a FallRayRegistry<'s, 'r>,
    world: &'a mut W,
}
impl<W: FallRayWorld> FallResetHackWorld for Bound<'_, '_, '_, W> {
    type Error = FallRayError<W::Error>;
    type Block = BlockStateId;
    type Fluid = FluidState;
    fn block_state(&mut self, p: BlockPos) -> Result<BlockStateId, Self::Error> {
        let state = self.world.block_state(p).map_err(FallRayError::World)?;
        self.registry.state(state).map_err(FallRayError::Data)?;
        Ok(state)
    }
    fn is_end_portal(&mut self, s: BlockStateId) -> Result<bool, Self::Error> {
        Ok(self
            .registry
            .state(s)
            .map_err(FallRayError::Data)?
            .end_portal)
    }
    fn is_end_gateway(&mut self, s: BlockStateId) -> Result<bool, Self::Error> {
        Ok(self
            .registry
            .state(s)
            .map_err(FallRayError::Data)?
            .end_gateway)
    }
    fn is_nether_portal(&mut self, s: BlockStateId) -> Result<bool, Self::Error> {
        Ok(self
            .registry
            .state(s)
            .map_err(FallRayError::Data)?
            .nether_portal)
    }
    fn nether_portal_delay_is_zero(&mut self) -> Result<bool, Self::Error> {
        Ok(self
            .world
            .players_nether_portal_delay()
            .map_err(FallRayError::World)?
            == 0)
    }
    fn fall_reset_tag(&mut self, s: BlockStateId) -> Result<bool, Self::Error> {
        Ok(self.registry.state(s).map_err(FallRayError::Data)?.reset)
    }
    fn entity_inside_shape(
        &mut self,
        s: BlockStateId,
        _: BlockPos,
    ) -> Result<VoxelShape, Self::Error> {
        Ok(self
            .registry
            .entity_inside
            .shape(s)
            .map_err(FallRayError::Data)?
            .clone())
    }
    fn fluid_of(&mut self, s: BlockStateId) -> Result<FluidState, Self::Error> {
        Ok(self.registry.state(s).map_err(FallRayError::Data)?.fluid)
    }
    fn fluid_bounding_box(
        &mut self,
        fluid: FluidState,
        p: BlockPos,
    ) -> Result<Option<Aabb>, Self::Error> {
        // 26.4 `Fluid.getAABB`: the height box directly, never the cached
        // `FlowingFluid.getShape` (an empty fluid has no box).
        if fluid.kind() == FluidKind::Empty {
            return Ok(None);
        }
        let height = fluid.height_at(&mut Height(self.world), [p.x, p.y, p.z])?;
        Ok(Some(Aabb::new(
            Vec3::from_block(p),
            Vec3::new(
                p.x as f64 + 1.0,
                f64::from(p.y as f32 + height),
                p.z as f64 + 1.0,
            ),
        )))
    }
    fn reset_fall_distance(&mut self) -> Result<(), Self::Error> {
        self.world
            .reset_fall_distance()
            .map_err(FallRayError::World)
    }
}
struct Height<'a, W>(&'a mut W);
impl<W: FallRayWorld> FluidHeightWorld for Height<'_, W> {
    type Error = FallRayError<W::Error>;
    fn fluid(&mut self, p: [i32; 3]) -> Result<FluidState, Self::Error> {
        self.0
            .fluid_state(BlockPos::new(p[0], p[1], p[2]))
            .map_err(FallRayError::World)
    }
    fn sturdy_down(&mut self, _: [i32; 3]) -> Result<bool, Self::Error> {
        Err(FallRayError::Data(invalid(
            "camera support is outside a fluid shape query",
        )))
    }
}
/// `ServerPlayer.fallDamageResettingHack(to)` from a player at `from`.
pub fn fall_reset_hack<W: FallRayWorld>(
    world: &mut W,
    registry: &FallRayRegistry<'_, '_>,
    from: Vec3,
    to: Vec3,
    max_work: usize,
) -> Result<i32, crate::world_ray::FallHackError<FallRayError<W::Error>>> {
    let mut bound = Bound { registry, world };
    crate::world_ray::fall_reset_hack(&mut bound, from, to, max_work)
}
