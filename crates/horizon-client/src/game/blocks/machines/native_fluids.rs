//! The game's own answer to the fluid capability (`FLUIDS`, docs/modding/src/how-to/native-mods.md): the tanks a
//! mod block declared through `native_block_entity_fluids`, and a cauldron, read through a
//! side, filled and drained in millibuckets. They act where the world is simulated, never on a
//! client's copy, and only on the level in place.
use super::Game;
use super::cauldron_contents::{self, CauldronContent, CauldronContents, EMPTY_CAULDRON};
use horizon_client::containers::{BlockEntity, ModFluidTanks};
use horizon_client::items::{Items, TagRegistry};
use horizon_core::geometry::Direction;
use horizon_core::nbt::{Compound, JavaString, Tag};
use mod_api::{BlockSide, FluidStack, Transaction};
use std::sync::Arc;

/// What holds fluids at a position: a mod block's tanks, or a cauldron
/// (`CauldronFluids`). An empty cauldron is fillable; a cauldron block with no
/// content in the table holds none: powder snow is not a fluid (`FluidKind`
/// has none), so a powder snow cauldron has no content.
enum FluidAt {
    Mod(Arc<ModFluidTanks>),
    Cauldron(CauldronFluids),
}
/// A cauldron: the table of contents, and what it holds, a content's index
/// in that table and its level; none for an empty cauldron.
#[derive(Clone)]
struct CauldronFluids {
    contents: Arc<CauldronContents>,
    held: Option<(usize, u32)>,
}
impl CauldronFluids {
    /// What it holds, and at which level.
    fn held(&self) -> Option<(&CauldronContent, u32)> {
        let (index, level) = self.held?;
        Some((self.contents.get(index), level))
    }
    /// The same cauldron holding `held`.
    fn with(&self, held: Option<(usize, u32)>) -> Self {
        Self {
            contents: self.contents.clone(),
            held,
        }
    }
    /// What a fill of `amount` of `fluid` takes, and what the cauldron then holds: whole
    /// levels of the content `fluid` has, into an empty cauldron or one holding that content,
    /// so a content only ever full fills an empty cauldron only whole. None when it takes
    /// nothing.
    fn fill(&self, fluid: &str, amount: i32) -> Option<(i32, CauldronFluids)> {
        let (index, content) = self.contents.of_fluid(fluid)?;
        let level = match self.held {
            None => 0,
            Some((held, level)) if held == index => level,
            // Water into lava would turn it to stone in vanilla's world, not in a tank.
            Some(_) => return None,
        };
        let new = content.fill_level(level, amount.max(0));
        (new > level).then(|| {
            (
                content.amount(new) - content.amount(level),
                self.with(Some((index, new))),
            )
        })
    }
    /// What a drain of at most `amount` takes: the fluid, how much, and what the cauldron then
    /// holds. Whole levels, so a content only ever full drains only whole, and the last level
    /// leaves the cauldron empty. None when it gives nothing.
    fn drain(&self, amount: i32) -> Option<(&str, i32, CauldronFluids)> {
        let (index, level) = self.held?;
        let content = self.contents.get(index);
        let (taken, left) = content.drain_take(level, amount);
        (taken > 0).then(|| {
            (
                content.fluid.as_str(),
                taken,
                self.with((left > 0).then_some((index, left))),
            )
        })
    }
}

/// The tanks of a mod block its side `side` reaches (none: every tank), in the order the side
/// numbers them for the fluid capability.
fn side_tanks(tanks: &ModFluidTanks, side: Option<Direction>) -> impl Iterator<Item = usize> + '_ {
    let n = tanks.tanks.len();
    let face = side.map(|face| &tanks.faces[face as usize]);
    (0..face.map_or(n, Vec::len)).filter_map(move |i| {
        let tank = face.map_or(i, |face| face[i]);
        (tank < n).then_some(tank)
    })
}

/// Check each block's declaration once, after tank counts are clamped. Keep unknown
/// entries: removing the last one would turn a restricted tank into an unrestricted one.
pub(in crate::game) fn check_filters(
    tanks: &mut ModFluidTanks,
    items: Option<&Items>,
    mut warn: impl FnMut(String),
) {
    let n = tanks.tanks.len();
    if tanks.filters.len() > n {
        warn(format!(
            "{} filters for {n} tanks, ignoring excess filters",
            tanks.filters.len()
        ));
        tanks.filters.truncate(n);
    }
    for (tank, filter) in tanks.filters.iter().enumerate() {
        for entry in filter {
            if let Some(tag) = entry.strip_prefix('#') {
                if tag.is_empty()
                    || items.is_some_and(|items| {
                        let tag = horizon_client::command::args::normalized(tag);
                        items.tag_members(TagRegistry::Fluid, &tag).is_none()
                    })
                {
                    warn(format!("tank {tank} names unknown fluid tag {entry:?}"));
                }
            } else if mod_api::__private::fluid_key(entry).is_none() {
                warn(format!("tank {tank} names unknown fluid id {entry:?}"));
            }
        }
    }
}

/// A reachable input tank whose filter accepts this fluid. Resolve tags against
/// the current world on every capacity query and insert, including after a reload.
fn fillable_tank(
    tanks: &ModFluidTanks,
    items: Option<&Items>,
    side: Option<Direction>,
    tank: usize,
    fluid: &FluidStack,
) -> Option<usize> {
    let real = side_tanks(tanks, side)
        .nth(tank)
        .filter(|real| tanks.inputs.contains(real))?;
    let Some(filter) = tanks.filters.get(real).filter(|filter| !filter.is_empty()) else {
        return Some(real);
    };
    let named = |id: &str| {
        filter.iter().any(|allowed| {
            if let Some(tag) = allowed.strip_prefix('#') {
                items.is_some_and(|items| {
                    crate::game::native_world_read::fluid_in_tag(items, id, tag)
                })
            } else {
                allowed == id
                    || (!allowed.contains(':')
                        && id.strip_prefix("minecraft:") == Some(allowed.as_str()))
            }
        })
    };
    let allowed = match fluid.key() {
        Some(key) => mod_api::__private::fluid_id(key).is_some_and(named),
        None => named(&mod_api::__private::fluid_identity_name(fluid.fluid)),
    };
    allowed.then_some(real)
}

/// A mod block's fillable tank's capacity for `fluid`: its declared capacity when
/// `fillable_tank` takes it, 0 otherwise.
fn mod_tank_capacity(
    tanks: &ModFluidTanks,
    items: Option<&Items>,
    side: Option<Direction>,
    tank: usize,
    fluid: &FluidStack,
) -> u32 {
    fillable_tank(tanks, items, side, tank, fluid)
        .map_or(0, |real| tanks.tanks[real].max(0).unsigned_abs())
}

/// Whether the tanks at `at` take `fluid`. A mod block's saved tanks keep an id and an amount,
/// so they take vanilla's fluids and a mod's own, without components. A cauldron takes only
/// the fluids that have a content (water, lava, and the mods'), discarding their components:
/// the one place a fluid's components are dropped, and what comes out of a cauldron is plain.
fn game_holds(fluid: &FluidStack, at: &FluidAt) -> bool {
    match at {
        FluidAt::Mod(_) => {
            !fluid.has_components()
                && fluid.key().and_then(mod_api::__private::fluid_id) != Some("minecraft:empty")
        }
        FluidAt::Cauldron(cauldron) => fluid
            .key()
            .and_then(mod_api::__private::fluid_id)
            .is_some_and(|id| cauldron.contents.of_fluid(id).is_some()),
    }
}

fn fluid_identity(id: &[u16]) -> Option<mod_api::FluidIdentity> {
    if let Some(key) = mod_api::__private::fluid_key_utf16(id) {
        return Some(mod_api::FluidIdentity::Resolved(key));
    }
    mod_api::__private::lookup_unresolved_fluid_utf16(id)
        .map(mod_api::FluidIdentity::Unresolved)
        .or_else(|| {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| log::warn!("An unrecognized live fluid id is unavailable"));
            None
        })
}

/// A capability amount in the fluid helpers' millibuckets.
fn mb(amount: u32) -> i32 {
    i32::try_from(amount).unwrap_or(i32::MAX)
}

/// The saved state of one tank: its fluid and amount in millibuckets.
type Tank = (Option<String>, i32);

/// The tanks in `nbt`, each `n` long: missing entries read as empty, and a
/// save with more tanks than the block now declares keeps the ones that
/// still exist (a mod update that shrank its tanks loses nothing it kept).
fn read_tanks(nbt: &Compound, n: usize) -> Vec<Tank> {
    let list = match nbt.get(&JavaString::from("fluids")) {
        Some(Tag::List(list)) => list,
        _ => return vec![(None, 0); n],
    };
    let read: Vec<Tank> = list
        .iter()
        .take(n)
        .map(|tag| match tag {
            Tag::Compound(map) => (
                match map.get(&JavaString::from("Fluid")) {
                    Some(Tag::String(fluid)) if fluid.to_string_lossy() != "minecraft:empty" => {
                        Some(fluid.to_string_lossy())
                    }
                    _ => None,
                },
                match map.get(&JavaString::from("Amount")) {
                    Some(Tag::Int(amount)) => *amount,
                    _ => 0,
                },
            ),
            _ => (None, 0),
        })
        .collect();
    let mut tanks = read;
    tanks.resize(n, (None, 0));
    tanks
}

/// `read_tanks`'s writer: the list back into `nbt`, an empty tank as
/// `minecraft:empty` so the tank numbers stay in place.
fn write_tanks(nbt: &mut Compound, tanks: &[Tank]) {
    let list = tanks
        .iter()
        .map(|&(ref fluid, amount)| {
            let mut map = Compound::new();
            map.insert(
                JavaString::from("Fluid"),
                Tag::String(JavaString::from(
                    fluid.as_deref().unwrap_or("minecraft:empty"),
                )),
            );
            map.insert(JavaString::from("Amount"), Tag::Int(amount));
            Tag::Compound(map)
        })
        .collect();
    nbt.insert(JavaString::from("fluids"), Tag::List(list));
}

// Native mods use these; nothing in Horizon does.
#[allow(dead_code)]
impl Game<'_> {
    /// What holds fluids at `pos` in the level in place: a mod block's tanks (its block
    /// entity's, and not the placeholder standing in while it ticks), or a cauldron.
    fn native_fluid_at(&self, pos: [i32; 3]) -> Option<FluidAt> {
        if !self.native_simulates() {
            return None;
        }
        let key = (pos[0], pos[1], pos[2]);
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if let Some(tanks) = self.world.block_entities.mod_fluids(state.0) {
            // The block entity is out of the world while it ticks.
            return matches!(
                self.world.block_entities.get(&key),
                Some(horizon_client::containers::BlockEntity::Mod(m)) if !m.id().is_empty()
            )
            .then(|| FluidAt::Mod(Arc::clone(tanks)));
        }
        let info = self.pack.assets.registry.state(state)?;
        let contents = cauldron_contents::current();
        let held = if info.name == EMPTY_CAULDRON {
            None
        } else {
            let (index, content) = contents.of_block(&info.name)?;
            let level = match &content.level {
                Some((property, _)) => info.properties.get(property.as_str())?.parse().ok()?,
                None => 1,
            };
            Some((index, level))
        };
        Some(FluidAt::Cauldron(CauldronFluids { contents, held }))
    }
    /// The cauldron at `pos` set to hold what `to` holds. Whether it changed.
    fn cauldron_set(&mut self, pos: [i32; 3], to: &CauldronFluids) -> bool {
        let mut properties = std::collections::BTreeMap::new();
        let name = match to.held() {
            None | Some((_, 0)) => EMPTY_CAULDRON,
            Some((content, level)) => {
                if let Some((property, _)) = &content.level {
                    properties.insert(property.clone(), level.to_string());
                }
                content.block.as_str()
            }
        };
        let state = horizon_world::chunk::BlockState {
            name: name.to_owned(),
            properties: properties.into(),
        };
        match self.pack.assets.registry.resolve(&state) {
            Ok(id) => self.journal_set_block(pos, id),
            Err(_) => false,
        }
    }
    /// The saved tanks of the mod block entity at `pos`, `n` of them.
    fn tank_state(&self, pos: [i32; 3], n: usize) -> Option<Vec<Tank>> {
        match self.world.block_entities.get(&(pos[0], pos[1], pos[2]))? {
            BlockEntity::Mod(m) => Some(read_tanks(&m.nbt, n)),
            _ => None,
        }
    }
    /// Read one tank directly from the authoritative NBT without copying its list.
    fn tank_entry(&self, pos: [i32; 3], index: usize) -> Option<(Option<&JavaString>, i32)> {
        let BlockEntity::Mod(entity) = self.world.block_entities.get(&(pos[0], pos[1], pos[2]))?
        else {
            return None;
        };
        let Some(Tag::List(list)) = entity
            .nbt
            .iter()
            .find(|(key, _)| key.0.iter().copied().eq("fluids".encode_utf16()))
            .map(|(_, value)| value)
        else {
            return Some((None, 0));
        };
        let Some(entry) = list.get(index) else {
            return Some((None, 0));
        };
        let id = match entry.get("Fluid") {
            Some(Tag::String(id)) if !id.0.iter().copied().eq("minecraft:empty".encode_utf16()) => {
                Some(id)
            }
            _ => None,
        };
        let amount = match entry.get("Amount") {
            Some(Tag::Int(amount)) => *amount,
            _ => 0,
        };
        Some((id, amount))
    }

    /// `tank_state`'s writer.
    fn set_tank_state(&mut self, pos: [i32; 3], state: &[Tank]) {
        let key = (pos[0], pos[1], pos[2]);
        self.journal_block_entity(key);
        if let Some(BlockEntity::Mod(m)) = self.world.block_entities.get_mut(&key) {
            write_tanks(&mut m.nbt, state);
            self.world.mark_dirty((key.0 >> 4, key.2 >> 4));
        }
    }
    /// The tanks the game's own fluid capability reaches at `at`: in the level in place only.
    fn capability_tanks(&self, at: BlockSide) -> Option<FluidAt> {
        if !self.level_in_place(at.level) {
            return None;
        }
        self.native_fluid_at(at.pos)
    }
    /// How many tanks of the block at `at` in the level in place its side reaches
    /// (none: every tank), for the game's own fluid capability: a mod block's by its table, a
    /// cauldron's one. None where no tanks are.
    pub(in crate::game) fn fluid_tank_count(&self, at: BlockSide) -> Option<usize> {
        match self.capability_tanks(at)? {
            FluidAt::Mod(tanks) => Some(side_tanks(&tanks, at.side).count()),
            FluidAt::Cauldron(_) => Some(1),
        }
    }
    /// What tank `tank` of those `at`'s side reaches holds (`fluid_tank_count`).
    pub(in crate::game) fn fluid_tank(&self, at: BlockSide, tank: usize) -> Option<FluidStack> {
        match self.capability_tanks(at)? {
            FluidAt::Mod(tanks) => {
                let real = side_tanks(&tanks, at.side).nth(tank)?;
                let (fluid, amount) = self.tank_entry(at.pos, real)?;
                let amount = u32::try_from(amount).ok().filter(|&amount| amount > 0)?;
                let id = &fluid?.0;
                let identity = fluid_identity(id)?;
                Some(FluidStack {
                    fluid: identity,
                    amount,
                    components: None,
                })
            }
            // All a cauldron holds is its content's whole levels.
            FluidAt::Cauldron(cauldron) if tank == 0 => {
                let (content, level) = cauldron.held()?;
                Some(FluidStack::new(
                    mod_api::__private::fluid_key(&content.fluid)?,
                    content.amount(level).unsigned_abs(),
                ))
            }
            FluidAt::Cauldron(_) => None,
        }
    }
    /// How much of `fluid` tank `tank` of those `at`'s side reaches holds when empty: a mod
    /// block's fillable tank its capacity, a cauldron what its content of `fluid` holds when
    /// full; none for another tank, a drain-only one, or a fluid the tanks there don't take:
    /// one with no cauldron content, with components into a mod block's tanks, or outside a
    /// tank's `filters`.
    pub(in crate::game) fn fluid_tank_capacity(
        &self,
        at: BlockSide,
        tank: usize,
        fluid: &FluidStack,
    ) -> u32 {
        match self.capability_tanks(at) {
            Some(at) if !game_holds(fluid, &at) => 0,
            Some(FluidAt::Mod(tanks)) => {
                mod_tank_capacity(&tanks, self.native_tag_items(), at.side, tank, fluid)
            }
            Some(FluidAt::Cauldron(cauldron)) if tank == 0 => fluid
                .key()
                .and_then(mod_api::__private::fluid_id)
                .and_then(|id| cauldron.contents.of_fluid(id))
                .map_or(0, |(_, content)| content.total),
            _ => 0,
        }
    }
    /// Puts as much of `fluid` as tank `tank` of those `at`'s side reaches takes: a mod
    /// block's fillable tank, empty or holding that fluid, up to its capacity; a cauldron by
    /// its content's whole levels (water's thirds, lava only whole into an empty one),
    /// discarding the fluid's components. What didn't fit. The write is kept by
    /// transaction `tx`.
    pub(in crate::game) fn fluid_tank_insert(
        &mut self,
        at: BlockSide,
        tank: usize,
        fluid: FluidStack,
        tx: &Transaction,
    ) -> Option<FluidStack> {
        if !self.transaction_holds(tx) {
            return Some(fluid).filter(|fluid| fluid.amount > 0);
        }
        if fluid.amount == 0 {
            return None;
        }
        let amount = mb(fluid.amount);
        let took = match self.capability_tanks(at) {
            Some(at) if !game_holds(&fluid, &at) => 0,
            Some(FluidAt::Mod(tanks)) => {
                let Some(real) =
                    fillable_tank(&tanks, self.native_tag_items(), at.side, tank, &fluid)
                else {
                    return Some(fluid);
                };
                let Some((held, current)) = self.tank_entry(at.pos, real) else {
                    return Some(fluid);
                };
                if current > 0
                    && !held.is_some_and(|held| {
                        mod_api::__private::fluid_identity_matches_utf16(fluid.fluid, &held.0)
                    })
                {
                    return Some(fluid);
                }
                let add = (tanks.tanks[real] - current).clamp(0, amount);
                if add > 0 {
                    let Some(mut state) = self.tank_state(at.pos, tanks.tanks.len()) else {
                        return Some(fluid);
                    };
                    state[real] = (
                        Some(mod_api::__private::fluid_identity_name(fluid.fluid)),
                        current + add,
                    );
                    self.set_tank_state(at.pos, &state);
                }
                add
            }
            Some(FluidAt::Cauldron(cauldron)) if tank == 0 => match cauldron.fill(
                mod_api::__private::fluid_id(fluid.key().expect("validated cauldron fluid"))
                    .expect("resolved fluid key"),
                amount,
            ) {
                Some((took, to)) if self.cauldron_set(at.pos, &to) => took,
                _ => 0,
            },
            _ => 0,
        };
        let rest = fluid.amount - took.unsigned_abs();
        (rest > 0).then(|| fluid.with_amount(rest))
    }
    /// Takes up to `max` out of tank `tank` of those `at`'s side reaches: a mod block's
    /// drainable tank, a cauldron by its content's whole levels (water's thirds, lava only
    /// whole). What came out. The write is kept by transaction `tx`.
    pub(in crate::game) fn fluid_tank_extract(
        &mut self,
        at: BlockSide,
        tank: usize,
        max: u32,
        tx: &Transaction,
    ) -> Option<FluidStack> {
        if !self.transaction_holds(tx) {
            return None;
        }
        let max = mb(max);
        match self.capability_tanks(at)? {
            FluidAt::Mod(tanks) => {
                let real = side_tanks(&tanks, at.side)
                    .nth(tank)
                    .filter(|real| tanks.outputs.contains(real))?;
                let (name, amount) = self.tank_entry(at.pos, real)?;
                let id = &name?.0;
                let identity = fluid_identity(id)?;
                let mut state = self.tank_state(at.pos, tanks.tanks.len())?;
                let entry = &mut state[real];
                let take = amount.clamp(0, max);
                if take == 0 {
                    return None;
                }
                entry.1 -= take;
                if entry.1 == 0 {
                    entry.0 = None;
                }
                self.set_tank_state(at.pos, &state);
                Some(FluidStack {
                    fluid: identity,
                    amount: take.unsigned_abs(),
                    components: None,
                })
            }
            FluidAt::Cauldron(cauldron) if tank == 0 => {
                let (fluid, took, to) = cauldron.drain(max)?;
                let key = mod_api::__private::fluid_key(fluid)?;
                self.cauldron_set(at.pos, &to)
                    .then(|| FluidStack::new(key, took.unsigned_abs()))
            }
            FluidAt::Cauldron(_) => None,
        }
    }
}

#[cfg(test)]
mod tests;
