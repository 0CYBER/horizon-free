//! Fluid states carried by the pinned vanilla block-state registry.
//! Flow updates, spreading and entity interaction are separate simulation work.
use crate::{
    chunk::BlockState,
    compression::invalid,
    registry::{BlockRegistry, BlockStateId},
};
use std::{
    io,
    sync::{Arc, Mutex, PoisonError, RwLock, Weak},
};

/// What a mod's world fluid does when it flows, as `FlowingFluid`'s overridable getters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModFluidRules {
    /// `Fluid.getTickDelay`.
    pub tick_delay: i32,
    /// `FlowingFluid.getDropOff`: the amount lost per block.
    pub drop_off: i32,
    /// `FlowingFluid.getSlopeFindDistance`.
    pub slope_find_distance: i32,
    /// `FlowingFluid.canConvertToSource`.
    pub converts_to_source: bool,
}

/// What a mod's world fluid does to the players, mobs and other entities in it, as NeoForge's
/// `FluidType`. They move in it as in water, but it stays out of vanilla's fluid tags: nothing that
/// asks for water finds it. The default is water's values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityFluidRules {
    /// `FluidType.motionScale`: how hard its current pushes.
    pub motion_scale: f64,
    /// `FluidType.canPushEntity`: whether its current pushes at all.
    pub can_push_entity: bool,
    /// `FluidType.canSwim`: entities rise and swim in it.
    pub can_swim: bool,
    /// `FluidType.canDrownIn`: eyes in it lose air.
    pub can_drown: bool,
    /// `FluidType.canExtinguish`: it puts a burning entity out.
    pub can_extinguish: bool,
    /// `FluidType.getFallDistanceModifier`: multiplies the fall distance each tick in it.
    pub fall_distance_modifier: f32,
}
impl Default for EntityFluidRules {
    fn default() -> Self {
        Self {
            motion_scale: 0.014,
            can_push_entity: true,
            can_swim: true,
            can_drown: true,
            can_extinguish: true,
            fall_distance_modifier: 0.0,
        }
    }
}

/// A world fluid a mod registered: its two registry names, the block that holds it in the
/// world and the bucket that carries it.
#[derive(Clone, Debug, PartialEq)]
pub struct ModFluidType {
    /// `<namespace>:<path>`, which is also its block's id.
    pub id: String,
    /// `<namespace>:flowing_<path>`.
    pub flowing_id: String,
    /// The filled bucket, when the fluid has one.
    pub bucket: Option<String>,
    pub rules: ModFluidRules,
    /// What it does to entities; none leaves them as in air.
    pub entities: Option<EntityFluidRules>,
}

/// A registered [`ModFluidType`]: small and copied around as vanilla's kinds are. Saved and
/// cached by name, because its number is only good for this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ModFluid(u16);

/// Leaked so that names stay `&'static str`, as vanilla's are; there is one entry per fluid id.
static MOD_FLUIDS: RwLock<Vec<&'static ModFluidType>> = RwLock::new(Vec::new());

fn mod_fluid_table() -> std::sync::RwLockReadGuard<'static, Vec<&'static ModFluidType>> {
    MOD_FLUIDS.read().unwrap_or_else(|e| e.into_inner())
}

/// Registers a mod's fluid before any block table is built from the registry. Registering an id
/// again replaces what it does and keeps its number.
pub fn register_mod_fluid(fluid: ModFluidType) -> Result<ModFluid, ModFluidRegistrationError> {
    let mut table = MOD_FLUIDS.write().unwrap_or_else(|e| e.into_inner());
    register_in(&mut table, fluid)
}

/// A fluid registration was refused without changing the registry.
#[derive(Debug, PartialEq, Eq)]
pub enum ModFluidRegistrationError {
    /// Source or flowing names collide.
    NameCollision,
    /// All process-lifetime fluid identifiers are occupied.
    Capacity,
}
impl std::fmt::Display for ModFluidRegistrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "world fluid registration refused: {self:?}")
    }
}
impl std::error::Error for ModFluidRegistrationError {}

fn register_in(
    table: &mut Vec<&'static ModFluidType>,
    fluid: ModFluidType,
) -> Result<ModFluid, ModFluidRegistrationError> {
    let at = table.iter().position(|known| known.id == fluid.id);
    if fluid.id == fluid.flowing_id
        || table.iter().enumerate().any(|(i, known)| {
            Some(i) != at
                && (known.id == fluid.flowing_id
                    || known.flowing_id == fluid.id
                    || known.flowing_id == fluid.flowing_id)
        })
    {
        return Err(ModFluidRegistrationError::NameCollision);
    }
    if at.is_none() && table.len() > usize::from(u16::MAX) {
        return Err(ModFluidRegistrationError::Capacity);
    }
    let leaked: &'static ModFluidType = Box::leak(Box::new(fluid));
    match at {
        Some(at) => {
            table[at] = leaked;
            Ok(ModFluid(at as u16))
        }
        None => {
            table.push(leaked);
            Ok(ModFluid((table.len() - 1) as u16))
        }
    }
}

/// Every registered mod fluid, in registration order.
pub fn mod_fluids() -> Vec<(ModFluid, &'static ModFluidType)> {
    mod_fluid_table()
        .iter()
        .enumerate()
        .map(|(at, fluid)| (ModFluid(at as u16), *fluid))
        .collect()
}

/// Inspect the registered fluid types in registration order without copying the table.
/// The callback runs under a read lock and must not access the registry again.
pub fn with_mod_fluid_types<T>(read: impl FnOnce(&[&'static ModFluidType]) -> T) -> T {
    read(&mod_fluid_table())
}

/// The mod fluid whose block or source fluid is `id`.
pub fn mod_fluid_named(id: &str) -> Option<ModFluid> {
    mod_fluid_table()
        .iter()
        .position(|fluid| fluid.id == id)
        .map(|at| ModFluid(at as u16))
}

/// The mod fluid a filled bucket holds.
pub fn mod_fluid_of_bucket(bucket: &str) -> Option<ModFluid> {
    mod_fluid_table()
        .iter()
        .position(|fluid| fluid.bucket.as_deref() == Some(bucket))
        .map(|at| ModFluid(at as u16))
}

impl ModFluid {
    /// Its place in [`mod_fluids`], for a table built from that list.
    pub const fn index(self) -> usize {
        self.0 as usize
    }
    /// What was registered for this fluid.
    pub fn get(self) -> &'static ModFluidType {
        mod_fluid_table()[usize::from(self.0)]
    }
}
impl serde::Serialize for ModFluid {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.get().id)
    }
}
impl<'de> serde::Deserialize<'de> for ModFluid {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        mod_fluid_named(&id)
            .ok_or_else(|| serde::de::Error::custom(format!("unregistered mod fluid {id}")))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FluidKind {
    Empty,
    FlowingWater,
    Water,
    FlowingLava,
    Lava,
    /// A mod's fluid, as a source.
    Mod(ModFluid),
    /// A mod's fluid, flowing.
    ModFlowing(ModFluid),
}
impl FluidKind {
    /// Vanilla's registry, in its order. A mod's fluids come after it (`mod_fluids`).
    pub const ALL: [Self; 5] = [
        Self::Empty,
        Self::FlowingWater,
        Self::Water,
        Self::FlowingLava,
        Self::Lava,
    ];
    /// 26.4's registry: flowing water and lava are levels of water and lava, not entries.
    pub const REGISTRY: [Self; 3] = [Self::Empty, Self::Water, Self::Lava];
    /// Its id in 26.4's registry ([`Self::REGISTRY`]), the flowing kinds sharing their fluid's; a mod's
    /// fluid has none.
    pub const fn registry_id(self) -> Option<u8> {
        match self {
            Self::Empty => Some(0),
            Self::Water | Self::FlowingWater => Some(1),
            Self::Lava | Self::FlowingLava => Some(2),
            Self::Mod(_) | Self::ModFlowing(_) => None,
        }
    }
    /// The kind a 26.4 registry id names, flowing unless `source`.
    pub const fn from_registry_id(id: u8, source: bool) -> Option<Self> {
        Some(match (id, source) {
            (0, _) => Self::Empty,
            (1, true) => Self::Water,
            (1, false) => Self::FlowingWater,
            (2, true) => Self::Lava,
            (2, false) => Self::FlowingLava,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Empty => "minecraft:empty",
            Self::FlowingWater => "minecraft:flowing_water",
            Self::Water => "minecraft:water",
            Self::FlowingLava => "minecraft:flowing_lava",
            Self::Lava => "minecraft:lava",
            Self::Mod(fluid) => &fluid.get().id,
            Self::ModFlowing(fluid) => &fluid.get().flowing_id,
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.name() == name)
            .or_else(|| {
                mod_fluid_table()
                    .iter()
                    .enumerate()
                    .find_map(|(at, fluid)| {
                        let id = ModFluid(at as u16);
                        (fluid.id == name)
                            .then_some(Self::Mod(id))
                            .or((fluid.flowing_id == name).then_some(Self::ModFlowing(id)))
                    })
            })
    }
    /// Its place in vanilla's fluid registry, the order of [`Self::ALL`]; a mod's fluid has none.
    pub const fn vanilla_index(self) -> Option<u8> {
        Some(match self {
            Self::Empty => 0,
            Self::FlowingWater => 1,
            Self::Water => 2,
            Self::FlowingLava => 3,
            Self::Lava => 4,
            Self::Mod(_) | Self::ModFlowing(_) => return None,
        })
    }
    /// The number a scheduled tick carries: vanilla's registry id, then the mods' fluids. Only
    /// good within a process; a save holds [`Self::name`].
    pub const fn tick_id(self) -> u32 {
        match self {
            Self::Mod(fluid) => 5 + 2 * fluid.0 as u32,
            Self::ModFlowing(fluid) => 6 + 2 * fluid.0 as u32,
            Self::Empty => 0,
            Self::FlowingWater => 1,
            Self::Water => 2,
            Self::FlowingLava => 3,
            Self::Lava => 4,
        }
    }
    /// The scheduled fluid tick's type id: 26.4's fluid registry holds one entry per
    /// fluid, its flowing levels ticking as their fluid (`Level.scheduleTick(pos,
    /// fluid, delay)`), so a flowing kind shares its source kind's id. The tick queue's
    /// (type, position) dedupe then keeps one tick per fluid and position, as vanilla's
    /// `LevelChunkTicks` does.
    pub const fn tick_type_id(self) -> u32 {
        match self {
            Self::Empty => Self::Empty.tick_id(),
            Self::FlowingWater | Self::Water => Self::Water.tick_id(),
            Self::FlowingLava | Self::Lava => Self::Lava.tick_id(),
            Self::Mod(fluid) | Self::ModFlowing(fluid) => Self::Mod(fluid).tick_id(),
        }
    }
    /// The kind whose [`Self::tick_id`] is `id`.
    pub fn from_tick_id(id: u32) -> Option<Self> {
        if let Some(&kind) = Self::ALL.get(id as usize) {
            return Some(kind);
        }
        let at = (id - 5) / 2;
        let fluid = ModFluid(u16::try_from(at).ok()?);
        (usize::from(fluid.0) < mod_fluid_table().len()).then_some(if id % 2 == 1 {
            Self::Mod(fluid)
        } else {
            Self::ModFlowing(fluid)
        })
    }
    /// The mod fluid this is a form of.
    pub const fn mod_fluid(self) -> Option<ModFluid> {
        match self {
            Self::Mod(fluid) | Self::ModFlowing(fluid) => Some(fluid),
            _ => None,
        }
    }
    /// What a mod's fluid does to entities, when it declares it; none for vanilla's, whose rules
    /// are the game's own.
    pub fn entity_rules(self) -> Option<EntityFluidRules> {
        self.mod_fluid()?.get().entities
    }
    /// How hard a mod fluid's current pushes an entity; 0 when it doesn't, and for vanilla's.
    pub fn mod_flow_scale(self) -> f64 {
        self.entity_rules()
            .filter(|rules| rules.can_push_entity)
            .map_or(0.0, |rules| rules.motion_scale)
    }
    /// Whether touching it ends a fall: water, and a mod's fluid with a fall modifier of 0.
    pub fn resets_fall(self) -> bool {
        matches!(self, Self::Water | Self::FlowingWater)
            || self
                .entity_rules()
                .is_some_and(|rules| rules.fall_distance_modifier == 0.0)
    }
    pub const fn same_family(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Empty, Self::Empty)
                | (
                    Self::Water | Self::FlowingWater,
                    Self::Water | Self::FlowingWater
                )
                | (
                    Self::Lava | Self::FlowingLava,
                    Self::Lava | Self::FlowingLava
                )
        ) || match (self.mod_fluid(), other.mod_fluid()) {
            (Some(a), Some(b)) => a.0 == b.0,
            _ => false,
        }
    }
    /// Its bits in a vanilla fluid tag's mask: 26.4 registers water and lava once for all their
    /// levels (`tags/fluid/water.json` is `["minecraft:water"]`), so a tag naming either holds its
    /// flowing levels too. A mod's fluid is in none of them.
    pub const fn mask(self) -> u8 {
        const fn bit(kind: FluidKind) -> u8 {
            match kind.vanilla_index() {
                Some(index) => 1 << index,
                None => 0,
            }
        }
        match self {
            Self::Water | Self::FlowingWater => bit(Self::Water) | bit(Self::FlowingWater),
            Self::Lava | Self::FlowingLava => bit(Self::Lava) | bit(Self::FlowingLava),
            other => bit(other),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct FluidState {
    kind: FluidKind,
    amount: u8,
    falling: bool,
}
impl FluidState {
    /// Native fluid states require an object; properties decode leniently.
    pub fn from_json(json: &str) -> io::Result<Self> {
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| invalid(e.to_string()))?;
        let name = value
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| invalid("missing fluid identifier"))?;
        let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
        let name = format!(
            "{}:{path}",
            if namespace.is_empty() {
                "minecraft"
            } else {
                namespace
            }
        );
        // 26.4's registry has no flowing_water or flowing_lava (FluidKind::REGISTRY): those names are unknown.
        let kind = FluidKind::from_name(&name)
            .filter(|kind| !matches!(kind, FluidKind::FlowingWater | FluidKind::FlowingLava))
            .ok_or_else(|| invalid("unknown fluid identifier"))?;
        if kind == FluidKind::Empty {
            return Ok(Self::EMPTY);
        }
        let flowing = matches!(
            kind,
            FluidKind::FlowingWater | FluidKind::FlowingLava | FluidKind::ModFlowing(_)
        );
        let mut state = Self {
            kind,
            amount: if flowing { 1 } else { 8 },
            falling: false,
        };
        let mut source = None;
        if let Some(properties) = value
            .get("properties")
            .and_then(serde_json::Value::as_object)
        {
            // 26.4 says whether it is a source (FlowingFluid.SOURCE), "true" or "false" exactly; any other
            // value, and 26.3's falling, leave the default.
            source = properties
                .get("source")
                .and_then(serde_json::Value::as_str)
                .and_then(|v| match v {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => None,
                });
            if source == Some(false) {
                state.kind = match state.kind {
                    FluidKind::Water => FluidKind::FlowingWater,
                    FluidKind::Lava => FluidKind::FlowingLava,
                    FluidKind::Mod(fluid) => FluidKind::ModFlowing(fluid),
                    other => other,
                };
            }
            if let Some(value) = properties
                .get("level")
                .and_then(serde_json::Value::as_str)
                .and_then(crate::registry::java_integer)
                .filter(|v| (1..=8).contains(v))
            {
                state.amount = value as u8;
            }
        }
        // FlowingFluid.isFalling in 26.4: a flowing fluid at the full level falls.
        if source == Some(false) {
            state.falling = state.amount == 8;
        }
        Ok(state)
    }
    pub fn to_json(self) -> io::Result<String> {
        // 26.4 keeps water and lava as one registry entry each; source/level say whether it flows.
        let id = match self.kind {
            FluidKind::FlowingWater => "minecraft:water",
            FluidKind::FlowingLava => "minecraft:lava",
            FluidKind::ModFlowing(fluid) => fluid.get().id.as_str(),
            _ => self.kind.name(),
        };
        let mut value = serde_json::json!({"id": id});
        if self.kind != FluidKind::Empty {
            let mut properties = serde_json::json!({"source": self.is_source().to_string()});
            properties["level"] = self.amount.to_string().into();
            value["properties"] = properties;
        }
        serde_json::to_string(&value).map_err(|e| invalid(e.to_string()))
    }
    /// A fluid state from its parts; the empty fluid ignores amount and falling.
    pub const fn new(kind: FluidKind, amount: u8, falling: bool) -> Self {
        if matches!(kind, FluidKind::Empty) {
            return Self::EMPTY;
        }
        Self {
            kind,
            amount,
            falling,
        }
    }
    pub const EMPTY: Self = Self {
        kind: FluidKind::Empty,
        amount: 0,
        falling: false,
    };
    pub const WATER: Self = Self {
        kind: FluidKind::Water,
        amount: 8,
        falling: false,
    };
    pub const fn kind(self) -> FluidKind {
        self.kind
    }
    pub const fn amount(self) -> u8 {
        self.amount
    }
    pub const fn falling(self) -> bool {
        self.falling
    }
    pub const fn is_source(self) -> bool {
        matches!(
            self.kind,
            FluidKind::Water | FluidKind::Lava | FluidKind::Mod(_)
        )
    }
    pub const fn is_full(self) -> bool {
        self.amount == 8
    }
    pub fn height_at<W: FluidHeightWorld>(
        self,
        world: &mut W,
        position: [i32; 3],
    ) -> Result<f32, W::Error> {
        if self.kind == FluidKind::Empty {
            return Ok(0.0);
        }
        let above = [position[0], position[1].wrapping_add(1), position[2]];
        Ok(if self.kind.same_family(world.fluid(above)?.kind) {
            1.0
        } else {
            self.own_height()
        })
    }
    pub fn camera_height_at<W: FluidHeightWorld>(
        self,
        world: &mut W,
        position: [i32; 3],
    ) -> Result<f32, W::Error> {
        if self.is_source() {
            let above = [position[0], position[1].wrapping_add(1), position[2]];
            if world.sturdy_down(above)? {
                return Ok(1.0);
            }
        }
        self.height_at(world, position)
    }
    pub fn own_height(self) -> f32 {
        f32::from(self.amount) / 9.0
    }
    pub fn from_block(state: &BlockState) -> io::Result<Self> {
        let water = state.name == "minecraft:water";
        let mod_fluid = mod_fluid_named(&state.name);
        if water || state.name == "minecraft:lava" || mod_fluid.is_some() {
            let level = state
                .properties
                .get("level")
                .and_then(|v| v.parse::<u8>().ok())
                .filter(|v| *v <= 15)
                .ok_or_else(|| invalid("invalid liquid block level"))?;
            let kind = match (mod_fluid, water, level == 0) {
                (Some(fluid), _, true) => FluidKind::Mod(fluid),
                (Some(fluid), _, false) => FluidKind::ModFlowing(fluid),
                (None, true, true) => FluidKind::Water,
                (None, true, false) => FluidKind::FlowingWater,
                (None, false, true) => FluidKind::Lava,
                (None, false, false) => FluidKind::FlowingLava,
            };
            return Ok(Self {
                kind,
                amount: if level == 0 || level >= 8 {
                    8
                } else {
                    8 - level
                },
                falling: level >= 8,
            });
        }
        if matches!(
            state.name.as_str(),
            "minecraft:kelp"
                | "minecraft:kelp_plant"
                | "minecraft:seagrass"
                | "minecraft:tall_seagrass"
                | "minecraft:bubble_column"
        ) {
            return Ok(Self::WATER);
        }
        match state.properties.get("waterlogged").map(String::as_str) {
            // 26.4's copper grates hold plain source water too (26.3's fell); a source never falls.
            Some("true") => Ok(Self::WATER),
            None | Some("false") => Ok(Self::EMPTY),
            _ => Err(invalid("invalid waterlogged block property")),
        }
    }
}
/// `state`'s fluid when its block is a mod fluid's, whose rows copy a vanilla liquid's.
pub fn mod_fluid_of_block(state: &BlockState) -> io::Result<Option<FluidState>> {
    match mod_fluid_named(&state.name) {
        Some(_) => FluidState::from_block(state).map(Some),
        None => Ok(None),
    }
}
/// Queries required by fluid surface height and camera immersion. The caller
/// owns block shape/support behavior and world-query failures.
pub trait FluidHeightWorld {
    type Error;
    fn fluid(&mut self, position: [i32; 3]) -> Result<FluidState, Self::Error>;
    fn sturdy_down(&mut self, position: [i32; 3]) -> Result<bool, Self::Error>;
}
/// The fluid of every block state.
#[derive(Debug)]
pub struct FluidStateTable(Arc<Box<[FluidState]>>);
/// The last table made. The states are in a box of their own, so that they are freed with the last
/// table: the weak pointer keeps the `Arc`'s allocation.
type SharedFluidStates = Mutex<Weak<Box<[FluidState]>>>;
impl FluidStateTable {
    /// Equal tables are one allocation: motion, block placement and each part of world generation
    /// that reads fluids makes one, and each copy holds about 370 KiB.
    pub fn new(registry: &BlockRegistry) -> io::Result<Self> {
        static SHARED: SharedFluidStates = Mutex::new(Weak::new());
        Self::new_in(registry, &SHARED)
    }
    fn new_in(registry: &BlockRegistry, shared: &SharedFluidStates) -> io::Result<Self> {
        let built = (0..registry.len())
            .map(|i| FluidState::from_block(registry.state(BlockStateId(i as u32)).unwrap()))
            .collect::<io::Result<Box<[_]>>>()?;
        let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(kept) = shared.upgrade()
            && *kept == built
        {
            return Ok(Self(kept));
        }
        let built = Arc::new(built);
        *shared = Arc::downgrade(&built);
        Ok(Self(built))
    }
    pub fn get(&self, state: BlockStateId) -> Option<FluidState> {
        self.0.get(state.0 as usize).copied()
    }
}

/// Bound identities for converting fluid states into their legacy liquid blocks.
pub struct FluidBlockBindings {
    air: BlockStateId,
    water: [BlockStateId; 16],
    lava: [BlockStateId; 16],
    /// Each mod fluid's block by level, by registration order; none when this registry lacks it.
    mods: Vec<Option<[BlockStateId; 16]>>,
}
impl FluidBlockBindings {
    pub fn new(registry: &BlockRegistry) -> io::Result<Self> {
        let levels = |name: &str| -> io::Result<[BlockStateId; 16]> {
            let default = registry
                .default_state(name)
                .ok_or_else(|| invalid("missing liquid block"))?;
            let mut state = registry.state(default).unwrap().clone();
            let mut result = [default; 16];
            for (level, id) in result.iter_mut().enumerate() {
                state.properties.insert("level".into(), level.to_string());
                *id = registry
                    .id(&state)
                    .ok_or_else(|| invalid("missing liquid block level"))?;
            }
            Ok(result)
        };
        Ok(Self {
            air: registry
                .default_state("minecraft:air")
                .ok_or_else(|| invalid("missing air block"))?,
            water: levels("minecraft:water")?,
            lava: levels("minecraft:lava")?,
            mods: mod_fluids()
                .into_iter()
                .map(|(_, fluid)| levels(&fluid.id).ok())
                .collect(),
        })
    }
    pub fn block(&self, state: FluidState) -> BlockStateId {
        if state.kind == FluidKind::Empty {
            return self.air;
        }
        let level = if state.is_source() {
            0
        } else {
            8 - state.amount.min(8) + if state.falling { 8 } else { 0 }
        } as usize;
        if let Some(fluid) = state.kind.mod_fluid() {
            return self
                .mods
                .get(usize::from(fluid.0))
                .copied()
                .flatten()
                .map_or(self.air, |levels| levels[level]);
        }
        if state.kind.same_family(FluidKind::Water) {
            self.water[level]
        } else {
            self.lava[level]
        }
    }
}

/// A fluid state as its parts: kind, amount and falling.
impl From<&FluidState> for (FluidKind, u8, bool) {
    fn from(state: &FluidState) -> Self {
        (state.kind, state.amount, state.falling)
    }
}

/// A fluid state from its parts (`FluidState::new`).
impl From<(FluidKind, u8, bool)> for FluidState {
    fn from((kind, amount, falling): (FluidKind, u8, bool)) -> Self {
        Self::new(kind, amount, falling)
    }
}

#[cfg(test)]
mod mod_fluid_tests {
    use super::*;

    fn oil(id: &str, flowing_id: &str) -> ModFluid {
        register_mod_fluid(ModFluidType {
            id: id.into(),
            flowing_id: flowing_id.into(),
            bucket: Some(format!("{id}_bucket")),
            entities: None,
            rules: ModFluidRules {
                tick_delay: 20,
                drop_off: 2,
                slope_find_distance: 2,
                converts_to_source: false,
            },
        })
        .unwrap()
    }
    #[test]
    fn fluid_registration_refuses_collisions_and_capacity_atomically() {
        let a = oil("refusal:oil", "refusal:flowing_oil").get();
        let before = mod_fluids();
        let mut collision = a.clone();
        collision.id = a.flowing_id.clone();
        collision.flowing_id = "refusal:flowing_flowing_oil".into();
        assert_eq!(
            register_mod_fluid(collision),
            Err(ModFluidRegistrationError::NameCollision)
        );
        for (id, _) in before {
            for kind in [FluidKind::Mod(id), FluidKind::ModFlowing(id)] {
                assert_eq!(FluidKind::from_name(kind.name()), Some(kind));
            }
        }
        // The last representable id is valid, and replacement works at capacity.
        let mut almost_full = vec![a; usize::from(u16::MAX)];
        let mut last = a.clone();
        last.id = "refusal:last".into();
        last.flowing_id = "refusal:flowing_last".into();
        assert_eq!(
            register_in(&mut almost_full, last.clone()),
            Ok(ModFluid(u16::MAX))
        );
        assert_eq!(register_in(&mut almost_full, last), Ok(ModFluid(u16::MAX)));
        // A full process-lifetime table, even if only one fluid is live now.
        let mut table = vec![a; 65536];
        let snapshot = table.clone();
        let mut next = a.clone();
        next.id = "refusal:new".into();
        next.flowing_id = "refusal:flowing_new".into();
        assert_eq!(
            register_in(&mut table, next),
            Err(ModFluidRegistrationError::Capacity)
        );
        assert_eq!(table, snapshot);
        table.truncate(1);
        assert_eq!(register_in(&mut table, a.clone()), Ok(ModFluid(0)));
    }

    /// Equal tables share one allocation, and another registry's table is its own.
    #[test]
    fn equal_fluid_tables_are_shared() {
        let registry = |level: &str| {
            let water = serde_json::json!({
                "id": "minecraft:water",
                "properties": {"level": level}
            });
            let json = serde_json::json!({
                "states": [["", false, false, "", water]],
                "defaults": {"minecraft:water": 0}
            });
            BlockRegistry::from_facts_json(json.to_string().as_bytes()).unwrap()
        };
        // Its own, not the one other tests' tables go to meanwhile.
        let shared = SharedFluidStates::default();
        let table = |level| FluidStateTable::new_in(&registry(level), &shared).unwrap();
        let source = table("0");
        assert!(Arc::ptr_eq(&source.0, &table("0").0));
        let flowing = table("3");
        assert_eq!(flowing.get(BlockStateId(0)).unwrap().amount, 5);
        assert_eq!(source.get(BlockStateId(0)).unwrap().amount, 8);
    }

    #[test]
    fn fluid_shape_cache_keeps_each_registry_entry_separate() {
        use horizon_core::position::BlockPos;
        struct Above(FluidState);
        impl FluidHeightWorld for Above {
            type Error = std::convert::Infallible;
            fn fluid(&mut self, _: [i32; 3]) -> Result<FluidState, Self::Error> {
                Ok(self.0)
            }
            fn sturdy_down(&mut self, _: [i32; 3]) -> Result<bool, Self::Error> {
                Ok(false)
            }
        }
        let a = FluidState::new(FluidKind::Mod(oil("shape:a", "shape:flowing_a")), 8, false);
        let b = FluidState::new(FluidKind::Mod(oil("shape:b", "shape:flowing_b")), 8, false);
        let water = FluidState::new(FluidKind::Water, 8, false);
        for order in [[a, water, b], [water, b, a], [b, a, water]] {
            let mut cache = crate::fluid_shape::FluidShapeCache::default();
            for state in order {
                let above = if state == a { a } else { FluidState::EMPTY };
                let expected = if state == a {
                    1.0
                } else {
                    f64::from(8.0_f32 / 9.0)
                };
                let shape = cache
                    .shape(&mut Above(above), state, BlockPos::new(0, 0, 0))
                    .unwrap();
                assert_eq!(
                    shape.bounds().unwrap().max(horizon_core::geometry::Axis::Y),
                    expected
                );
            }
        }
    }

    fn block(name: &str, level: u8) -> BlockState {
        BlockState {
            name: name.into(),
            properties: [("level".to_string(), level.to_string())].into(),
        }
    }

    #[test]
    fn a_mod_fluids_block_states_read_as_vanilla_liquids_do() {
        let fluid = oil("test:oil", "test:flowing_oil");
        let source = FluidState::from_block(&block("test:oil", 0)).unwrap();
        assert_eq!(source.kind(), FluidKind::Mod(fluid));
        assert!(source.is_source());
        let flowing = FluidState::from_block(&block("test:oil", 3)).unwrap();
        assert_eq!(flowing.kind(), FluidKind::ModFlowing(fluid));
        assert_eq!((flowing.amount(), flowing.falling()), (5, false));
        let falling = FluidState::from_block(&block("test:oil", 8)).unwrap();
        assert_eq!((falling.amount(), falling.falling()), (8, true));
        assert_eq!(
            FluidState::from_block(&block("test:other", 0)).unwrap(),
            FluidState::EMPTY
        );
    }

    #[test]
    fn a_mod_fluid_is_its_own_family_and_in_no_vanilla_tag() {
        let a = oil("test:a", "test:flowing_a");
        let b = oil("test:b", "test:flowing_b");
        assert!(FluidKind::Mod(a).same_family(FluidKind::ModFlowing(a)));
        assert!(!FluidKind::Mod(a).same_family(FluidKind::Mod(b)));
        assert!(!FluidKind::Mod(a).same_family(FluidKind::Water));
        assert!(!FluidKind::Water.same_family(FluidKind::ModFlowing(a)));
        assert_eq!(FluidKind::Mod(a).mask(), 0);
    }

    /// 26.4's `tags/fluid/water.json` is `["minecraft:water"]` and lava's `["minecraft:lava"]`,
    /// yet flowing water is water (`FluidState.is(FluidTags.WATER)` for every level).
    #[test]
    fn a_tag_naming_water_or_lava_holds_their_flowing_levels() {
        let water = FluidKind::from_name("minecraft:water").unwrap().mask();
        let lava = FluidKind::from_name("minecraft:lava").unwrap().mask();
        assert_ne!(FluidKind::FlowingWater.mask() & water, 0);
        assert_ne!(FluidKind::FlowingLava.mask() & lava, 0);
        assert_eq!(FluidKind::FlowingWater.mask() & lava, 0);
        assert_eq!(FluidKind::FlowingLava.mask() & water, 0);
        assert_eq!(FluidKind::Empty.mask() & (water | lava), 0);
    }

    #[test]
    fn names_and_tick_ids_round_trip_and_vanilla_keeps_its_registry_ids() {
        for (id, kind) in FluidKind::ALL.into_iter().enumerate() {
            assert_eq!(kind.tick_id(), id as u32);
            assert_eq!(kind.vanilla_index(), Some(id as u8));
            assert_eq!(FluidKind::from_tick_id(id as u32), Some(kind));
        }
        let fluid = oil("test:round", "test:flowing_round");
        for kind in [FluidKind::Mod(fluid), FluidKind::ModFlowing(fluid)] {
            assert_eq!(FluidKind::from_name(kind.name()), Some(kind));
            assert_eq!(FluidKind::from_tick_id(kind.tick_id()), Some(kind));
            assert_eq!(kind.vanilla_index(), None);
        }
        // Scheduled ticks carry the fluid, not the level: flowing kinds share their
        // source kind's tick type id, so the queue dedupes them per position.
        assert_eq!(
            FluidKind::FlowingWater.tick_type_id(),
            FluidKind::Water.tick_type_id()
        );
        assert_eq!(
            FluidKind::FlowingLava.tick_type_id(),
            FluidKind::Lava.tick_type_id()
        );
        assert_eq!(
            FluidKind::ModFlowing(fluid).tick_type_id(),
            FluidKind::Mod(fluid).tick_type_id()
        );
        assert_ne!(
            FluidKind::Water.tick_type_id(),
            FluidKind::Lava.tick_type_id()
        );
        assert_eq!(FluidKind::from_tick_id(u32::MAX), None);
        assert_eq!(FluidKind::from_name("test:unregistered"), None);
    }

    #[test]
    fn registering_an_id_again_keeps_its_number_and_a_saved_state_decodes_by_name() {
        let first = oil("test:again", "test:flowing_again");
        assert_eq!(oil("test:again", "test:flowing_again"), first);
        let state = FluidState::new(FluidKind::ModFlowing(first), 3, false);
        let json = state.to_json().unwrap();
        // 26.4 names a flowing state by its fluid, flowing because it isn't a source.
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["id"], "test:again");
        assert_eq!(value["properties"]["source"], "false");
        assert_eq!(FluidState::from_json(&json).unwrap(), state);
        let bytes = postcard::to_allocvec(&FluidKind::Mod(first)).unwrap();
        assert_eq!(
            postcard::from_bytes::<FluidKind>(&bytes).unwrap(),
            FluidKind::Mod(first)
        );
    }
}
