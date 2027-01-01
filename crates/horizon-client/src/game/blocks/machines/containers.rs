// Container views, face slot rules, comparator signals, and item column spatial index.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Generic,
    /// The saved decorated-pot slot: hopper insertion and the comparator signal.
    Pot,
    /// `AbstractFurnaceBlockEntity` (a `WorldlyContainer`).
    Furnace,
    Hopper,
    /// `CrafterBlockEntity`: disabled slots and the smallest-stack-first rule.
    Crafter,
    /// `BrewingStandBlockEntity` (a `WorldlyContainer`).
    Brewing,
    /// `ChiseledBookShelfBlockEntity`: books only, one to a slot.
    Bookshelf,
    /// `JukeboxBlockEntity`'s single slot: a playable disc only.
    Jukebox,
    /// A mod block's block entity (`ModContainer`).
    Mod,
    /// `ShulkerBoxBlockEntity`: a shulker box doesn't go through a face into one.
    Shulker,
    /// `ComposterBlock.getContainer` at this level (a `WorldlyContainerHolder`
    /// without a block entity): input below 7, empty at 7, bone meal at 8.
    Composter(i32),
}

#[derive(Clone, Debug)]
enum Parts {
    One((Pos, usize)),
    Two([(Pos, usize); 2]),
}
impl std::ops::Deref for Parts {
    type Target = [(Pos, usize)];
    fn deref(&self) -> &Self::Target {
        match self {
            Self::One(part) => std::slice::from_ref(part),
            Self::Two(parts) => parts,
        }
    }
}
impl<'a> IntoIterator for &'a Parts {
    type Item = &'a (Pos, usize);
    type IntoIter = std::slice::Iter<'a, (Pos, usize)>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// A container: one block entity, or a double chest (`CompoundContainer`).
#[derive(Clone, Debug)]
struct View {
    parts: Parts,
    kind: Kind,
    /// A mod block's container rules (`Kind::Mod`).
    container: Option<Arc<ModContainer>>,
}
impl View {
    fn len(&self) -> usize {
        self.parts.iter().map(|p| p.1).sum()
    }
    fn locate(&self, mut slot: usize) -> Option<(Pos, usize)> {
        for &(pos, size) in &self.parts {
            if slot < size {
                return Some((pos, slot));
            }
            slot -= size;
        }
        None
    }
    /// `WorldlyContainer.getSlotsForFace` or every slot, zero-allocation iterator.
    pub(super) fn slots_for_face_iter(&self, face: Option<Direction>) -> Slots<'_> {
        match (self.kind, face) {
            (Kind::Furnace, Some(Direction::Down)) => Slots::Slice(&[2, 1]),
            (Kind::Furnace, Some(Direction::Up)) => Slots::Slice(&[0]),
            (Kind::Furnace, Some(_)) => Slots::Slice(&[1]),
            (Kind::Brewing, Some(Direction::Up)) => Slots::Slice(&[3]),
            (Kind::Brewing, Some(Direction::Down)) => Slots::Slice(&[0, 1, 2, 3]),
            (Kind::Brewing, Some(_)) => Slots::Slice(&[0, 1, 2, 4]),
            (Kind::Composter(8), Some(Direction::Down)) => Slots::Slice(&[0]),
            (Kind::Composter(level), Some(Direction::Up)) if level < 7 => Slots::Slice(&[0]),
            (Kind::Composter(_), _) => Slots::Slice(&[]),
            (Kind::Mod, Some(face)) => self
                .container
                .as_ref()
                .map_or(Slots::Slice(&[]), |c| Slots::Mod(&c.faces[face as usize])),
            _ => Slots::Range(0..self.len()),
        }
    }
    /// Whether every side reaches every slot, in order: the containers with no side rules.
    fn plain(&self) -> bool {
        matches!(self.kind, Kind::Generic | Kind::Hopper | Kind::Shulker)
    }
    /// `Container.getMaxStackSize`: what one slot holds of any item, 1 for a chiseled
    /// bookshelf's books and a jukebox's disc, else vanilla's default.
    fn slot_limit(&self) -> u32 {
        match self.kind {
            Kind::Bookshelf | Kind::Jukebox | Kind::Composter(_) => 1,
            _ => 99,
        }
    }
    pub(super) fn slots_to_add_iter(&self, face: Option<Direction>) -> Slots<'_> {
        if matches!(self.kind, Kind::Furnace | Kind::Brewing | Kind::Mod) && face.is_some() {
            self.slots_for_face_iter(face)
        } else {
            Slots::Range(0..self.len())
        }
    }
    #[cfg(test)]
    fn slots_to_add(&self, face: Option<Direction>) -> Vec<usize> {
        self.slots_to_add_iter(face).collect()
    }
}

pub(super) enum Slots<'a> {
    Range(std::ops::Range<usize>),
    Slice(&'static [usize]),
    Mod(&'a [usize]),
}

impl Iterator for Slots<'_> {
    type Item = usize;
    #[inline]
    fn next(&mut self) -> Option<usize> {
        match self {
            Slots::Range(r) => r.next(),
            Slots::Slice(s) => {
                let (&first, rest) = s.split_first()?;
                *s = rest;
                Some(first)
            }
            Slots::Mod(s) => {
                let (&first, rest) = s.split_first()?;
                *s = rest;
                Some(first)
            }
        }
    }
    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = match self {
            Slots::Range(r) => r.len(),
            Slots::Slice(s) => s.len(),
            Slots::Mod(s) => s.len(),
        };
        (len, Some(len))
    }
}
impl ExactSizeIterator for Slots<'_> {}

pub(in crate::game) fn dir_from_name(name: &str) -> Option<Direction> {
    Some(match name {
        "down" => Direction::Down,
        "up" => Direction::Up,
        "north" => Direction::North,
        "south" => Direction::South,
        "west" => Direction::West,
        "east" => Direction::East,
        _ => return None,
    })
}
/// The side of a faces table written for the block facing north that world side `side` is, at a
/// state facing `facing`: the table turned as a blockstate turns a north-facing model, `east`,
/// `south` and `west` by `y` 90, 180 and 270, `up` and `down` by `x` 270 and 90 (vanilla's
/// observer). Its inverse: the world side a table side is turned to, read back.
pub(in crate::game) fn table_side(side: Direction, facing: Direction) -> Direction {
    use Direction::{Down, East, North, South, Up, West};
    match (facing, side) {
        (North, side) => side,
        // y 90: north to east, east to south, south to west, west to north.
        (East, East) => North,
        (East, South) => East,
        (East, West) => South,
        (East, North) => West,
        // y 180.
        (South, South) => North,
        (South, North) => South,
        (South, West) => East,
        (South, East) => West,
        // y 270: north to west, west to south, south to east, east to north.
        (West, West) => North,
        (West, North) => East,
        (West, East) => South,
        (West, South) => West,
        // x 270: north to up, up to south, south to down, down to north.
        (Up, Up) => North,
        (Up, South) => Up,
        (Up, Down) => South,
        (Up, North) => Down,
        // x 90: north to down, down to south, south to up, up to north.
        (Down, Down) => North,
        (Down, South) => Down,
        (Down, Up) => South,
        (Down, North) => Up,
        // The axis a turn is about keeps its sides.
        (_, side) => side,
    }
}

/// A six-face table written for the block facing north, as a state facing `facing` reads it.
pub(in crate::game) fn turned_faces<T: Clone>(table: &[T; 6], facing: Direction) -> [T; 6] {
    std::array::from_fn(|world| table[table_side(Direction::ALL[world], facing) as usize].clone())
}

fn step(d: Direction) -> [i32; 3] {
    match d {
        Direction::Down => [0, -1, 0],
        Direction::Up => [0, 1, 0],
        Direction::North => [0, 0, -1],
        Direction::South => [0, 0, 1],
        Direction::West => [-1, 0, 0],
        Direction::East => [1, 0, 0],
    }
}
fn offset(p: Pos, d: Direction) -> Pos {
    let s = step(d);
    (p.0 + s[0], p.1 + s[1], p.2 + s[2])
}
/// State-level container queries shared by the game and comparator signals.
pub(super) struct Containers<'a> {
    world: &'a World,
    behaviours: &'a Behaviours,
    items: &'a Items,
    loop_context: &'a horizon_world::native_load_context::LoopContext,
    registry: &'a horizon_world::registry::BlockRegistry,
    /// Brewing recipes, for what a brewing stand accepts (not needed for signals).
    brewing: Option<&'a horizon_client::brewing::Brewing>,
    /// The level's mobs, for the cat half of `ChestBlock.isChestBlockedAt`.
    mobs: &'a [Mob],
}
impl Containers<'_> {
    fn prop(&self, state: BlockStateId, key: &str) -> Option<&str> {
        self.registry
            .state(state)?
            .properties
            .get(key)
            .map(String::as_str)
    }
    fn name(&self, state: BlockStateId) -> &str {
        self.registry.state(state).map_or("", |s| s.name.as_str())
    }
    /// `ItemStack.getMaxStackSize`: its component (a removed one being
    /// vanilla's default of 1), else the item's.
    pub(super) fn max_stack(&self, stack: &ItemStack) -> u32 {
        stack.max_stack_size(self.items).max(1)
    }
    /// `Container.getMaxStackSize(stack)` of a container: the container's own
    /// limit, at most the item's. `ComposterBlock.InputContainer` (levels 0 to
    /// 6) and `OutputContainer` (level 8, `READY`), `JukeboxBlockEntity` and
    /// `ChiseledBookShelfBlockEntity` override `getMaxStackSize` to 1; every
    /// other container keeps the `Container` default of 99. A composter's
    /// level 7 is `EmptyContainer` (99), which takes nothing through a face.
    fn max_stack_in(&self, view: &View, stack: &ItemStack) -> u32 {
        let container = match view.kind {
            Kind::Composter(0..=6) | Kind::Composter(8) | Kind::Jukebox | Kind::Bookshelf => 1,
            _ => 99,
        };
        container.min(self.max_stack(stack))
    }
    /// `HopperBlockEntity.getBlockContainer` (double chests combined, right half
    /// first). `blocked_chests`: `ChestBlock.getContainer(.., false)` returns
    /// nothing for a blocked chest (`isChestBlockedAt`: a redstone conductor
    /// above it or a cat sitting on it).
    fn view(&self, pos: Pos, blocked_chests: bool) -> Option<View> {
        let state = self.world.block(pos.0, pos.1, pos.2);
        let name = self.name(state);
        if is_composter(horizon_client::block_entity_types::acts_as(
            name,
            self.registry.template(name),
        )) {
            let level = self.prop(state, "level").and_then(|l| l.parse().ok())?;
            return Some(View {
                parts: Parts::One((pos, usize::from(level != 7))),
                kind: Kind::Composter(level),
                container: None,
            });
        }
        let entity = self.world.block_entities.get(&pos)?;
        // A mod's block entity is a container when its block says so. The one
        // ticking now is out of the world (an empty id marks its place): what
        // went into its place would be lost when it comes back.
        if let BlockEntity::Mod(m) = entity {
            if m.id().is_empty() {
                return None;
            }
            let container = Arc::clone(self.world.block_entities.mod_container(state.0)?);
            return Some(View {
                parts: Parts::One((pos, container.slots)),
                kind: Kind::Mod,
                container: Some(container),
            });
        }
        // Non-container block entities (signs, banners, beacons, skulls, etc.,
        // or beehives/campfires/brushables) are not `Container`s
        // (HopperBlockEntity.getContainerAt), so a dropper drops in front of
        // them and a hopper leaves them alone. Nor is an ender chest: its
        // items are the player's.
        let size = entity.slots().len();
        if size == 0 || name == ENDER_CHEST {
            return None;
        }
        let kind = match (entity, name) {
            (BlockEntity::Furnace(_), _) => Kind::Furnace,
            (BlockEntity::Crafter(_), _) => Kind::Crafter,
            (BlockEntity::Brewing(_), _) => Kind::Brewing,
            (BlockEntity::ChiseledBookshelf(_), _) => Kind::Bookshelf,
            (BlockEntity::Jukebox(_), _) => Kind::Jukebox,
            (_, "minecraft:hopper") => Kind::Hopper,
            _ if self.behaviours.is_shulker_box(state) => Kind::Shulker,
            _ => Kind::Generic,
        };
        if self.behaviours.is_chest_block(state) {
            let is_blocked = |p: Pos| {
                let above = self.world.block(p.0, p.1 + 1, p.2);
                self.behaviours.facts(above).flags
                    & horizon_world::level::data::state_flags::CONDUCTOR
                    != 0
                    || cat_sitting_above(self.mobs, p)
            };
            if blocked_chests && is_blocked(pos) {
                return None;
            }
            let half = |s: BlockStateId| {
                Some(horizon_client::containers::ChestHalf {
                    block: self.name(s),
                    kind: self.prop(s, "type")?,
                    facing: self.prop(s, "facing")?,
                })
            };
            if let Some(own) = half(state)
                && let Some((dx, dz)) = own.connected_step()
            {
                let other = (pos.0 + dx, pos.1, pos.2 + dz);
                let other_state = self.world.block(other.0, other.1, other.2);
                let paired = half(other_state).is_some_and(|o| own.pairs_with(&o))
                    && self
                        .world
                        .block_entities
                        .get(&other)
                        .is_some_and(|e| e.slots().len() == 27);
                if paired {
                    if blocked_chests && is_blocked(other) {
                        return None;
                    }
                    let parts = if own.kind == "right" {
                        Parts::Two([(pos, size), (other, 27)])
                    } else {
                        Parts::Two([(other, 27), (pos, size)])
                    };
                    return Some(View {
                        parts,
                        kind,
                        container: None,
                    });
                }
            }
        }
        Some(View {
            parts: Parts::One((pos, size)),
            kind,
            container: None,
        })
    }
    /// The saved decorated-pot slot as a container: `DecoratedPotBlockEntity`
    /// is a `ContainerSingleItem`, but Horizon keeps pots out of generic
    /// container discovery (`world.block_entities`), so this is built on demand.
    /// A pot with pending loot is left to its existing unpacking path: hoppers,
    /// comparators and the item capability all answer nothing until unpacked.
    fn saved_pot_view(&self, pos: Pos) -> Option<View> {
        if self.name(self.world.block(pos.0, pos.1, pos.2)) != "minecraft:decorated_pot"
            || spill::saved_entity(self.world, [pos.0, pos.1, pos.2])
                .is_some_and(|tag| matches!(tag.get("LootTable"), Some(Tag::String(_))))
        {
            return None;
        }
        Some(View {
            parts: Parts::One((pos, 1)),
            kind: Kind::Pot,
            container: None,
        })
    }
    /// `HopperBlockEntity.getBlockContainer` at its insertion target only.
    /// Pots keep their authoritative slot in the chunk's saved tag.
    fn hopper_insertion_view(&self, pos: Pos) -> Option<View> {
        self.view(pos, false).or_else(|| self.saved_pot_view(pos))
    }
    /// The `ContainerSingleItem` slot for hopper insertion: only a saved pot
    /// needs an owned decode. Existing modeled containers stay borrowed.
    fn insertion_item(&self, view: &View, slot: usize) -> Option<Cow<'_, ItemStack>> {
        if view.kind == Kind::Pot {
            let (pos, _) = view.locate(slot)?;
            let tag = spill::saved_entity(self.world, [pos.0, pos.1, pos.2])?;
            return pot_item(&tag, self.items)
                .filter(|stack| stack.count > 0)
                .map(Cow::Owned);
        }
        self.get(view, slot).map(Cow::Borrowed)
    }
    fn get(&self, view: &View, slot: usize) -> Option<&ItemStack> {
        if let Kind::Composter(level) = view.kind {
            // OutputContainer holds one bone meal; InputContainer composts at once.
            return (level == 8 && slot == 0).then_some(bone_meal_stack());
        }
        let (pos, i) = view.locate(slot)?;
        self.world
            .block_entities
            .get(&pos)?
            .slots()
            .get(i)?
            .as_ref()
            // A mod can leave an empty stack in its own slots.
            .filter(|s| s.count > 0)
    }
    fn is_empty(&self, view: &View) -> bool {
        if matches!(view.kind, Kind::Composter(_)) {
            return (0..view.len()).all(|i| self.get(view, i).is_none());
        }
        view.parts
            .iter()
            .all(|&part| self.part_stacks(part).all(|stack| stack.is_none()))
    }
    /// What [`Self::get`] answers for each slot of one block entity of a view, which is looked
    /// up once and not for every slot. Not for a composter, whose slot is no block entity's.
    fn part_stacks(&self, (pos, size): (Pos, usize)) -> impl Iterator<Item = Option<&ItemStack>> {
        let slots = self
            .world
            .block_entities
            .get(&pos)
            .map_or(&[][..], |entity| entity.slots());
        (0..size).map(move |i| slots.get(i)?.as_ref().filter(|s| s.count > 0))
    }
    /// Whether every slot of one block entity of a view holds a stack `full` accepts, given the
    /// stack's [`Self::max_stack`]. A run of one item asks for its limit once.
    fn part_is_full(&self, part: (Pos, usize), full: impl Fn(u32, u32) -> bool) -> bool {
        let mut last: Option<(&Arc<str>, u32)> = None;
        self.part_stacks(part).all(|stack| {
            let Some(stack) = stack else {
                return false;
            };
            let limit = match last {
                Some((item, limit)) if stack.extra.is_none() && *item == stack.item => limit,
                _ => {
                    let limit = self.max_stack(stack);
                    if stack.extra.is_none() {
                        last = Some((&stack.item, limit));
                    }
                    limit
                }
            };
            full(stack.count, limit)
        })
    }
    /// `Container.canPlaceItem` (+ `canPlaceItemThroughFace` for furnaces) with slot `slot`
    /// empty: the item rule of the slot, whatever it holds now.
    fn accepts(&self, view: &View, slot: usize, stack: &ItemStack) -> bool {
        if let Some(c) = &view.container {
            if !c.inputs.contains(&slot) {
                return false;
            }
            if !mod_api::__private::has_part_hook(mod_api::HookId::CanPlaceItem) {
                return true;
            }
            let Some((pos, index)) = view.locate(slot) else {
                return false;
            };
            let Some(BlockEntity::Mod(entity)) = self.world.block_entities.get(&pos) else {
                return true;
            };
            if !mod_api::__private::block_entity_part_hooked(
                mod_api::HookId::CanPlaceItem,
                "can_place_item",
                entity.id(),
            ) {
                return true;
            }
            let mut allowed = None;
            if let Ok(api) = crate::game::api_values::TryIntoApi::try_into_api(entity.as_ref()) {
                Game::native_can_place_item(
                    BlockPos::new(pos.0, pos.1, pos.2),
                    self.world.block(pos.0, pos.1, pos.2),
                    &api,
                    index as u32,
                    stack,
                    &mut allowed,
                );
            }
            return allowed.unwrap_or(true);
        }
        match view.kind {
            // ComposterBlock.InputContainer.canPlaceItemThroughFace; output never accepts.
            Kind::Composter(level) => {
                level < 7
                    && slot == 0
                    && horizon_client::providers::compostable_layers(self.items, stack).is_some()
            }
            // ShulkerBoxBlockEntity.canPlaceItemThroughFace.
            Kind::Shulker => horizon_client::menu::fits_inside_container_items(
                self.loop_context,
                self.items,
                stack,
            ),
            Kind::Crafter => match self.world.block_entities.get(&view.parts[0].0) {
                Some(BlockEntity::Crafter(c)) => slot < 9 && !c.disabled[slot],
                _ => false,
            },
            // JukeboxBlockEntity.canPlaceItem: a playable disc.
            Kind::Jukebox => self
                .items
                .get(&stack.item)
                .is_some_and(|i| i.jukebox_song.is_some()),
            // ListBackedContainer.canPlaceItem: `acceptsItemType` (the books).
            Kind::Bookshelf => self
                .items
                .item_tags
                .get("minecraft:bookshelf_books")
                .is_some_and(|m| m.contains(&*stack.item)),
            // BrewingStandBlockEntity.canPlaceItem
            Kind::Brewing => match slot {
                4 => horizon_client::brewing::brewing_fuel(self.items, stack).is_some(),
                3 => self.brewing.is_some_and(|b| b.is_reagent(stack)),
                _ => {
                    self.brewing.is_some_and(|b| b.is_bottle(stack))
                        || self
                            .items
                            .item_tags
                            .get("minecraft:brewing_potion_inputs")
                            .is_some_and(|m| m.contains(&*stack.item))
                }
            },
            Kind::Furnace => match slot {
                2 => false,
                1 => {
                    &*stack.item == "minecraft:bucket"
                        || horizon_client::providers::cooking_fuel(self.items, stack).is_some()
                }
                _ => true,
            },
            _ => true,
        }
    }
    /// `Container.canPlaceItem` (+ `canPlaceItemThroughFace` for furnaces): `accepts`, and what
    /// the slot holds now. The slots of one item (a jukebox's, a chiseled bookshelf's, a brewing
    /// stand's bottles) take one only when empty, a furnace's fuel slot no plain bucket onto a
    /// bucket, and a crafter fills its smallest stack first.
    fn can_place(&self, view: &View, slot: usize, stack: &ItemStack) -> bool {
        if !self.accepts(view, slot, stack) {
            return false;
        }
        let held = self.insertion_item(view, slot);
        let is_bucket = |s: &ItemStack| &*s.item == "minecraft:bucket";
        match view.kind {
            _ if view.container.is_some() => true,
            Kind::Jukebox | Kind::Bookshelf => held.is_none(),
            Kind::Brewing => slot >= 3 || held.is_none(),
            Kind::Furnace => {
                slot != 1
                    // Vanilla's `has(COOKING_FUEL)` comes first: a bucket carrying
                    // fuel is fuel, so it may go onto a bucket already there.
                    || horizon_client::providers::cooking_fuel(self.items, stack).is_some()
                    || !is_bucket(stack)
                    || !held.as_deref().is_some_and(is_bucket)
            }
            Kind::Crafter => match self.world.block_entities.get(&view.parts[0].0) {
                Some(BlockEntity::Crafter(c)) => {
                    // The slot's own stack sets the limit (`slotStack.getMaxStackSize`).
                    let max = c.items.get(slot).and_then(Option::as_ref).unwrap_or(stack);
                    c.can_place(slot, stack, self.max_stack(max))
                }
                _ => false,
            },
            _ => true,
        }
    }
    /// How many of `stack` slot `slot` holds when empty, whatever it holds now: none where
    /// `accepts` refuses it, else the slot's limit (`Container.getMaxStackSize(stack)`: the
    /// container's and the item's, the lower).
    fn capacity(&self, view: &View, slot: usize, stack: &ItemStack) -> u32 {
        if !self.accepts(view, slot, stack) {
            return 0;
        }
        let capacity = view.slot_limit().min(self.max_stack(stack));
        view.locate(slot)
            .and_then(|(pos, _)| self.world.container_stack_limit(pos))
            .map_or(capacity, |limit| capacity.min(limit))
    }
    /// How many of `stack` slot `slot` takes now: none where `can_place` refuses it, else
    /// `capacity` less what it holds.
    fn fits(&self, view: &View, slot: usize, stack: &ItemStack) -> u32 {
        if !self.can_place(view, slot, stack) {
            return 0;
        }
        room(
            self.capacity(view, slot, stack),
            self.insertion_item(view, slot).as_deref(),
            stack,
        )
    }
    /// `canTakeItemThroughFace` (furnaces and brewing stands restrict it).
    /// `Container.canTakeItem` for a hopper's slot of `source`: the vanilla
    /// shelf rule needs to know where the item is going.
    fn can_take_into(
        &self,
        view: &View,
        slot: usize,
        stack: &ItemStack,
        face: Direction,
        target: &View,
    ) -> bool {
        if view.kind == Kind::Bookshelf {
            // `ChiseledBookShelfBlockEntity.canTakeItem`: the target must have
            // a free slot or a matching stack with room (`hasAnyMatching`).
            return (0..target.len()).any(|i| match self.get(target, i) {
                None => true,
                Some(other) => {
                    other.same_item_same_components(stack)
                        && other.count + stack.count <= self.max_stack(other)
                }
            });
        }
        self.can_take(view, slot, stack, face)
    }
    /// `canTakeItemThroughFace`: a composter's bone meal, a brewing stand's bottle, a mod
    /// container's outputs, and `AbstractFurnaceBlockEntity.canTakeItemThroughFace`, which lets
    /// the bottom take from the fuel slot only what `#minecraft:furnace_fuel_bottom_takeable`
    /// holds (the buckets), so a data pack's edit to the tag counts.
    fn can_take(&self, view: &View, slot: usize, stack: &ItemStack, face: Direction) -> bool {
        if let Kind::Composter(level) = view.kind {
            // OutputContainer.canTakeItemThroughFace.
            return level == 8 && face == Direction::Down && &*stack.item == "minecraft:bone_meal";
        }
        if view.kind == Kind::Brewing {
            return slot != 3 || &*stack.item == "minecraft:glass_bottle";
        }
        if let Some(c) = &view.container {
            return c.outputs.contains(&slot);
        }
        view.kind != Kind::Furnace
            || face != Direction::Down
            || slot != 1
            || self
                .items
                .item_tags
                .get("minecraft:furnace_fuel_bottom_takeable")
                .is_some_and(|m| m.contains(&*stack.item))
    }
    /// `HopperBlockEntity.isFullContainer`.
    /// `AbstractContainerMenu.getRedstoneSignalFromContainer`.
    fn signal(&self, view: &View) -> i32 {
        if view.kind == Kind::Crafter {
            // CrafterBlockEntity.getRedstoneSignal: filled or disabled slots.
            return match self.world.block_entities.get(&view.parts[0].0) {
                Some(BlockEntity::Crafter(c)) => c.redstone_signal(),
                _ => 0,
            };
        }
        let mut total = 0.0f32;
        for i in 0..view.len() {
            // `insertion_item` decodes a saved pot's slot; every other kind is `get`.
            if let Some(s) = self.insertion_item(view, i) {
                total += s.count as f32 / self.max_stack(&s) as f32;
            }
        }
        total /= view.len().max(1) as f32;
        // Mth.lerpDiscrete(total, 0, 15). A mod can write a stack over its own
        // limit, so the ratio itself is clamped, as vanilla's invariant does.
        (total.min(1.0) * 14.0).floor() as i32 + i32::from(total > 0.0)
    }
}

/// How many of `stack` go into a slot holding `current`, up to `limit`: into an empty slot, or
/// onto the same item and components (`HopperBlockEntity.canMergeItems`).
fn room(limit: u32, current: Option<&ItemStack>, stack: &ItemStack) -> u32 {
    match current {
        None => stack.count.min(limit),
        Some(current) if current.same_item_same_components(stack) => {
            stack.count.min(limit.saturating_sub(current.count))
        }
        Some(_) => 0,
    }
}

/// The block columns any item entity's box reaches, so that a hopper with
/// no item over it skips the scan of every item. Kept for one block-entity
/// pass, and dropped in it when something may have moved one
/// (`tick_block_entities_with`), so none has moved: removing one leaves a
/// superset, still right, and adding one (always pushed at the end, under a
/// new id) or removing the last rebuilds the columns.
#[derive(Default)]
pub(super) struct ItemColumns {
    /// The item count and last item id when last asked, if built.
    seen: Option<(usize, Option<u32>)>,
    cells: horizon_client::fast_hash::FxHashSet<(i32, i32)>,
}
impl ItemColumns {
    /// Whether an item's box may reach into column (x, z).
    fn may_reach(
        &mut self,
        items: &[horizon_client::entities::ItemEntity],
        x: i32,
        z: i32,
    ) -> bool {
        if items.is_empty() {
            return false;
        }
        let (len, last) = (items.len(), items.last().map(|i| i.id));
        let stale = self
            .seen
            .is_none_or(|(seen_len, seen_last)| len > seen_len || last != seen_last);
        self.seen = Some((len, last));
        if stale {
            self.cells.clear();
            for item in items {
                let b = item.bounds();
                let (lo, hi) = (b.min_position(), b.max_position());
                for cx in lo.x.floor() as i32..=hi.x.floor() as i32 {
                    for cz in lo.z.floor() as i32..=hi.z.floor() as i32 {
                        self.cells.insert((cx, cz));
                    }
                }
            }
        }
        self.cells.contains(&(x, z))
    }
    /// Whether an item's box may reach into any column of x0..=x1, z0..=z1.
    pub(super) fn may_reach_area(
        &mut self,
        items: &[horizon_client::entities::ItemEntity],
        (x0, x1): (i32, i32),
        (z0, z1): (i32, i32),
    ) -> bool {
        (x0..=x1).any(|x| (z0..=z1).any(|z| self.may_reach(items, x, z)))
    }
}

/// [`ItemColumns`] for a pass in which items can move (a command, an
/// explosion's push), kept with the item list's
/// [`ListStamp`](horizon_client::join_seq::ListStamp): after any write the
/// first question scans as before (`true`), and the second with nothing
/// written in between builds the columns. A pass that writes the items
/// between questions costs no more than the scans did.
#[derive(Default)]
pub(super) struct StampedItemColumns {
    stamp: Option<horizon_client::join_seq::ListStamp>,
    columns: ItemColumns,
}
impl StampedItemColumns {
    /// [`ItemColumns::may_reach_area`] for the items as they are now.
    pub(super) fn may_reach_area(
        &mut self,
        items: &horizon_client::join_seq::JoinList<horizon_client::entities::ItemEntity>,
        xs: (i32, i32),
        zs: (i32, i32),
    ) -> bool {
        if self.stamp != Some(items.stamp()) {
            self.stamp = Some(items.stamp());
            self.columns = ItemColumns::default();
            return true;
        }
        self.columns.may_reach_area(items, xs, zs)
    }
}

fn bone_meal_stack() -> &'static ItemStack {
    static STACK: std::sync::LazyLock<ItemStack> =
        std::sync::LazyLock::new(|| ItemStack::new("minecraft:bone_meal", 1));
    &STACK
}

/// `ChestBlock.isCatSittingOnChest`: a sitting cat whose box meets the block
/// above `key` (the box of the block above, not the chest's own).
pub(super) fn cat_sitting_above(mobs: &[Mob], key: Pos) -> bool {
    let area = Aabb::new(
        Vec3::new(f64::from(key.0), f64::from(key.1 + 1), f64::from(key.2)),
        Vec3::new(
            f64::from(key.0 + 1),
            f64::from(key.1 + 2),
            f64::from(key.2 + 1),
        ),
    );
    mobs.iter().any(|m| {
        m.species() == horizon_client::mobs::Species::Cat
            && m.alive()
            && horizon_client::mobs::tame::cat_sitting(m)
            && m.bounds().intersects(area)
    })
}

/// Comparator input from a container block entity (0 when there is none):
/// `ChestBlock.getContainer(.., false)`, whose blocked check sees the level's
/// cats (`isCatSittingOnChest`).
pub(super) fn container_signal(level: &mut super::GameLevel<'_>, pos: BlockPos) -> i32 {
    let c = Containers {
        world: &*level.world,
        behaviours: level.behaviours,
        items: level.items,
        loop_context: level.loop_context,
        registry: level.registry,
        brewing: None,
        mobs: level.entities().mobs,
    };
    let view = c
        .view((pos.x, pos.y, pos.z), true)
        .filter(|v| !matches!(v.kind, Kind::Composter(_)))
        .or_else(|| c.saved_pot_view((pos.x, pos.y, pos.z)));
    if let Some(view) = &view {
        for &(key, _) in &view.parts {
            level.unpack_loot(super::container_loot::LootTarget::Block(key), None);
        }
    }
    let c = Containers {
        world: &*level.world,
        behaviours: level.behaviours,
        items: level.items,
        loop_context: level.loop_context,
        registry: level.registry,
        brewing: None,
        mobs: level.entities().mobs,
    };
    view.map_or(0, |v| c.signal(&v))
}

/// `ChiseledBookShelfBlock.getAnalogOutputSignal` and
/// `ShelfBlock.getAnalogOutputSignal`, from the block entity Horizon keeps as
/// it was loaded; `None` for any other block. `direction` points from the
/// block to the comparator.
pub(super) fn shelf_signal(
    world: &World,
    registry: &horizon_world::registry::BlockRegistry,
    state: BlockStateId,
    pos: BlockPos,
    direction: Direction,
) -> Option<i32> {
    let info = registry.state(state)?;
    let chiseled = horizon_client::block_entity_types::factory_acts_as(&info.name)
        == "minecraft:chiseled_bookshelf";
    if !chiseled && !info.name.ends_with("_shelf") {
        return None;
    }
    if chiseled {
        // The last slot touched, plus one (`lastInteractedSlot` starts at -1).
        return Some(match world.block_entities.get(&(pos.x, pos.y, pos.z)) {
            Some(BlockEntity::ChiseledBookshelf(b)) => b.last_slot + 1,
            _ => 0,
        });
    }
    // Only read from the back: a bit for each of the three slots in use.
    let facing = info.properties.get("facing").and_then(|f| dir_from_name(f));
    if facing.map(Direction::opposite) != Some(direction) {
        return Some(0);
    }
    let Some(BlockEntity::Shelf(shelf)) = world.block_entities.get(&(pos.x, pos.y, pos.z)) else {
        return Some(0);
    };
    Some(
        shelf
            .items
            .iter()
            .enumerate()
            .map(|(slot, item)| i32::from(item.is_some()) << slot)
            .sum(),
    )
}

/// A decorated pot's item, which the pot keeps as saved NBT, as the world takes it in
/// (`ItemStack.CODEC`: `applyPatch` against the world's item prototypes), so it stacks
/// with the hopper's and the player's stacks as they do.
pub(super) fn pot_item(tag: &Tag, items: &Items) -> Option<ItemStack> {
    let mut stack = tag.get("item").and_then(save::item_from_nbt)?;
    horizon_client::item_data::clean_stack(&mut stack, &items.component_defaults);
    Some(stack)
}
