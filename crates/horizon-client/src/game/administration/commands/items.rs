//! `/item` (ItemCommands) and `if items`/`if slots`: addressing the item
//! slots of the player, mobs, armor stands, item frames and containers.
use super::{Arg, Context, Game, R, Target, err};
use horizon_client::{
    command::{CommandError, args::ItemInput},
    containers::BlockEntity,
    furnace::FurnaceCooking,
    items::ItemStack,
    scoreboard_cmd::{Holder, Tracker},
    text::Text,
};
use horizon_core::nbt::Tag;

mod contents;
pub(in crate::game) mod slot_sources;
use contents::Component;

/// One addressable slot.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::game) enum Slot {
    /// `inventory[0..36]`: hotbar then the main rows.
    Inv(usize),
    /// The selected hotbar slot as `weapon.mainhand` names it: the equipment's
    /// `setItemSlot`, where `hotbar.N` is the inventory's `setItem`.
    MainHand,
    /// `armor[0..4]` (head, chest, legs, feet).
    Armor(usize),
    Offhand,
    /// The player's body or saddle (`EquipmentSlot` ordinal, `Game::equipment`).
    Equipment(usize),
    Ender(usize),
    /// A mob's equipment by name (`mainhand`, `offhand`, `head`, ...).
    Mob(u32, &'static str),
    /// An armor stand's equipment (`EquipmentSlot` ordinal).
    Stand(u32, usize),
    /// The ender dragon's equipment (`EquipmentSlot` ordinal).
    Dragon(u32, usize),
    Frame(u32),
    /// A dropped item's stack: `ItemEntity.getSlot(0)`, the `contents` slot.
    Item(u32),
    /// A chest or hopper minecart's slot (`ContainerEntity.getChestVehicleSlot`).
    Cart(u32, usize),
    Block([i32; 3], usize),
    /// A slot of another player (`for_player`): reached with their state in place.
    Guest(u32, Box<Slot>),
    /// A component collection for writes, or an indexed component item for reads.
    Contents(Box<Slot>, Component),
    ContentItem(Box<Slot>, Component, usize),
}
struct SlotCandidate {
    slot: Slot,
    filters: Vec<serde_json::Value>,
    limit: usize,
}
/// Whose slots a command addresses.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::game) enum Owner {
    Entity(Target),
    Block([i32; 3]),
}

#[derive(Clone, Copy)]
struct ItemModifier<'a> {
    json: &'a serde_json::Value,
    /// The original typed component payloads of an inline modifier.
    snbt: Option<&'a Tag>,
}

impl<'a> ItemModifier<'a> {
    fn field(self, key: &str) -> Self {
        Self {
            json: &self.json[key],
            snbt: self.snbt.and_then(|tag| tag.get(key)),
        }
    }

    fn elements(self) -> impl Iterator<Item = Self> {
        let tags = match self.snbt {
            Some(Tag::List(tags)) => tags.as_slice(),
            _ => &[],
        };
        self.json
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(move |(i, json)| Self {
                json,
                snbt: tags.get(i),
            })
    }
}

fn mob_slot(name: &str) -> Option<usize> {
    Some(match name {
        "mainhand" => 0,
        "offhand" => 1,
        "feet" => 2,
        "legs" => 3,
        "chest" => 4,
        "head" => 5,
        "body" => 6,
        "saddle" => 7,
        _ => return None,
    })
}

/// The player's slot names and the inventory index each addresses.
fn player_slot_names() -> Vec<(String, usize)> {
    let mut v = Vec::new();
    for i in 0..36 {
        v.push((format!("container.{i}"), i));
    }
    for i in 0..9 {
        v.push((format!("hotbar.{i}"), i));
    }
    for i in 0..27 {
        v.push((format!("inventory.{i}"), 9 + i));
    }
    v
}
/// `name` against a group: `container.*` matches every `container.N`.
fn matches_name(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix(".*") {
        Some(prefix) => name.starts_with(&format!("{prefix}.")),
        None => pattern == name,
    }
}

impl Game<'_> {
    /// The item's default `minecraft:rarity` ("common" when it has none).
    pub(in crate::game) fn item_rarity(&self, item: &str) -> String {
        self.items()
            .enchantments
            .props
            .get(item)
            .map_or_else(|| "common".into(), |props| props.rarity.clone())
    }
    fn owner_of(&mut self, ctx: &Context, prefix: &str, many: bool) -> R<Vec<Owner>> {
        let kind = ctx
            .literals
            .iter()
            .filter(|l| matches!(l.as_str(), "entity" | "block"))
            .nth(usize::from(prefix == "source" && ctx.has("from")))
            .cloned()
            .unwrap_or_default();
        if kind == "block" {
            let p = self.block_pos_arg(ctx, &format!("{prefix}Pos"))?;
            return Ok(vec![Owner::Block(p)]);
        }
        let targets = self.entities(ctx, prefix, false)?;
        let _ = many;
        Ok(targets.into_iter().map(Owner::Entity).collect())
    }
    /// The slots a name (or wildcard group) addresses on an owner.
    pub(in crate::game) fn slots_named(&mut self, owner: &Owner, name: &str) -> Vec<Slot> {
        if let Owner::Entity(Target::Guest(conn)) = *owner {
            let slots = self.for_player(Target::Guest(conn), |g| {
                g.slots_named(&Owner::Entity(Target::Player), name)
            });
            return slots
                .unwrap_or_default()
                .into_iter()
                .map(|s| Slot::Guest(conn, Box::new(s)))
                .collect();
        }
        let mut out = Vec::new();
        let mut add = |s: Slot| out.push(s);
        match owner {
            Owner::Block(p) => {
                let size = self.block_container_size(*p).unwrap_or(0);
                // Vanilla's one global slot-id space (SlotRanges): contents
                // is id 0, hotbar.<i> is id i (0..9), inventory.<i> is id
                // 9+i (0..27); Container.getSlot bounds-checks the id
                // against the container size.
                if size > 0 && matches_name(name, "contents") {
                    add(Slot::Block(*p, 0));
                }
                for i in 0..size {
                    if matches_name(name, &format!("container.{i}"))
                        || matches_name(name, &format!("hotbar.{i}")) && i < 9
                    {
                        add(Slot::Block(*p, i));
                    }
                    if (9..36).contains(&i) && matches_name(name, &format!("inventory.{}", i - 9)) {
                        add(Slot::Block(*p, i));
                    }
                }
            }
            Owner::Entity(Target::Player) => {
                for (n, i) in player_slot_names() {
                    if matches_name(name, &n) {
                        add(Slot::Inv(i));
                    }
                }
                for (i, n) in ["armor.head", "armor.chest", "armor.legs", "armor.feet"]
                    .into_iter()
                    .enumerate()
                {
                    if matches_name(name, n) {
                        add(Slot::Armor(i));
                    }
                }
                if matches_name(name, "weapon") || matches_name(name, "weapon.mainhand") {
                    add(Slot::MainHand);
                }
                if matches_name(name, "weapon.offhand") {
                    add(Slot::Offhand);
                }
                for (i, n) in [
                    (horizon_items::equipment::BODY, "armor.body"),
                    (horizon_items::equipment::SADDLE, "saddle"),
                ] {
                    if matches_name(name, n) {
                        add(Slot::Equipment(i));
                    }
                }
                for i in 0..27 {
                    if matches_name(name, &format!("enderchest.{i}")) {
                        add(Slot::Ender(i));
                    }
                }
            }
            Owner::Entity(Target::Mob(id)) => {
                for (n, key) in [
                    ("weapon", "mainhand"),
                    ("weapon.mainhand", "mainhand"),
                    ("weapon.offhand", "offhand"),
                    ("armor.head", "head"),
                    ("armor.chest", "chest"),
                    ("armor.legs", "legs"),
                    ("armor.feet", "feet"),
                    ("armor.body", "body"),
                    ("saddle", "saddle"),
                ] {
                    if matches_name(name, n) {
                        add(Slot::Mob(*id, key));
                    }
                }
            }
            // A stand and the dragon hold the shared `Equipment`: every slot.
            // Vanilla range order (SlotRanges): weapon.mainhand/offhand,
            // then armor.* as HEAD, CHEST, LEGS, FEET, BODY — the head is
            // unrestricted, so a wildcard replace reaches it first.
            Owner::Entity(target @ (Target::Stand(id) | Target::Dragon(id))) => {
                for i in [
                    horizon_items::equipment::MAINHAND,
                    horizon_items::equipment::OFFHAND,
                    horizon_items::equipment::HEAD,
                    horizon_items::equipment::CHEST,
                    horizon_items::equipment::LEGS,
                    horizon_items::equipment::FEET,
                    horizon_items::equipment::BODY,
                    horizon_items::equipment::SADDLE,
                ] {
                    let key = horizon_items::equipment::SLOT_NAMES[i];
                    let aliases: &[&str] = match key {
                        "mainhand" => &["weapon", "weapon.mainhand"],
                        "offhand" => &["weapon.offhand"],
                        "feet" => &["armor.feet"],
                        "legs" => &["armor.legs"],
                        "chest" => &["armor.chest"],
                        "head" => &["armor.head"],
                        "body" => &["armor.body"],
                        _ => &["saddle"],
                    };
                    if aliases.iter().any(|a| matches_name(name, a)) {
                        add(if matches!(target, Target::Dragon(_)) {
                            Slot::Dragon(*id, i)
                        } else {
                            Slot::Stand(*id, i)
                        });
                    }
                }
            }
            Owner::Entity(Target::Frame(id)) => {
                if matches_name(name, "container.0") || matches_name(name, "contents") {
                    add(Slot::Frame(*id));
                }
            }
            // `ItemEntity.getSlot(0)`: `contents`, `container.0` and `hotbar.0`
            // are all slot 0 (`SlotRanges`), and it holds the stack.
            Owner::Entity(Target::Item(id)) => {
                if matches_name(name, "contents")
                    || matches_name(name, "container.0")
                    || matches_name(name, "hotbar.0")
                {
                    add(Slot::Item(*id));
                }
            }
            // `getChestVehicleSlot` takes any index below `getContainerSize`.
            Owner::Entity(Target::Cart(id)) => {
                let size = self
                    .carts
                    .iter()
                    .find(|c| c.id == *id)
                    .map_or(0, |c| c.kind.slots());
                for i in 0..size {
                    if matches_name(name, &format!("container.{i}")) {
                        add(Slot::Cart(*id, i));
                    }
                }
            }
            Owner::Entity(_) => {}
        }
        out
    }
    /// `ItemCommands.getSlotsFromProvider`: evaluate inline sources against
    /// the accessor's live owner. Named ranges retain their existing adapter.
    fn command_slots(&mut self, owner: &Owner, raw: &str) -> R<Vec<Slot>> {
        if let Owner::Block(p) = owner
            && self.block_container_size(*p).is_none()
        {
            return Err(err(
                "commands.item.source.not_a_container",
                &[&p[0], &p[1], &p[2]],
            ));
        }
        Ok(match self.resolved_slot_source(raw)? {
            Some(source) => self.inline_slots(owner, &source),
            None => self.slots_named(owner, raw),
        })
    }
    /// `SlotCollection.itemCopies` / `size`: transforms apply to the
    /// collection, before a command's item predicate or item modifier.
    fn inline_slots(&mut self, owner: &Owner, source: &serde_json::Value) -> Vec<Slot> {
        if let Some(terms) = source.as_array() {
            return terms
                .iter()
                .flat_map(|s| self.inline_slots(owner, s))
                .collect();
        }
        let kind = slot_sources::kind(source["type"].as_str().unwrap_or_default());
        match kind.as_str() {
            "group" => source["terms"].as_array().map_or_else(Vec::new, |terms| {
                terms
                    .iter()
                    .flat_map(|s| self.inline_slots(owner, s))
                    .collect()
            }),
            "slot_range" => self
                .slot_source_owner(owner, source)
                .map_or_else(Vec::new, |owner| {
                    self.slots_named(&owner, source["slots"].as_str().unwrap_or_default())
                }),
            "contents" => {
                let Some(component) = source["component"].as_str().and_then(Component::named)
                else {
                    return Vec::new();
                };
                let parents = self.inline_slots(owner, &source["slot_source"]);
                parents
                    .into_iter()
                    .flat_map(|p| self.contents_slots(p, component))
                    .collect()
            }
            "limit_slots" => {
                let mut slots = self.inline_slots(owner, &source["slot_source"]);
                slots.truncate(slot_sources::limit(source));
                slots
            }
            "filtered" => {
                let slots = self.inline_slots(owner, &source["slot_source"]);
                slots
                    .into_iter()
                    .filter(|slot| self.slot_filter(slot, &source["item_filter"]))
                    .collect()
            }
            _ => Vec::new(),
        }
    }
    fn slot_filter(&mut self, slot: &Slot, filter: &serde_json::Value) -> bool {
        let stack = self
            .slot_get(slot)
            .unwrap_or_else(|| ItemStack::new("minecraft:air", 0));
        self.loot_item_filter(filter, &stack)
    }
    /// `SlotCollection.modifySlots` / `replaceSlotItems`: filters inspect the
    /// live stack when visited. Limits share the command's TrackingSelector
    /// count across owners and group terms, and count selected empty slots
    /// only for replacement (not modification).
    fn command_slot_candidates(&mut self, owner: &Owner, raw: &str) -> R<Vec<SlotCandidate>> {
        if let Owner::Block(p) = owner
            && self.block_container_size(*p).is_none()
        {
            return Err(err(
                "commands.item.target.not_a_container",
                &[&p[0], &p[1], &p[2]],
            ));
        }
        if let Some(source) = self.resolved_slot_source(raw)? {
            let mut out = Vec::new();
            self.slot_candidates(owner, &source, &[], usize::MAX, &mut out);
            Ok(out)
        } else {
            Ok(self
                .slots_named(owner, raw)
                .into_iter()
                .map(|slot| SlotCandidate {
                    slot,
                    filters: Vec::new(),
                    limit: usize::MAX,
                })
                .collect())
        }
    }
    /// `CompositeSlotSource.provide` and `TransformedSlotSource.provide`:
    /// carry each leaf's filters and selection bound into live writes.
    fn slot_candidates(
        &mut self,
        owner: &Owner,
        source: &serde_json::Value,
        filters: &[serde_json::Value],
        limit: usize,
        out: &mut Vec<SlotCandidate>,
    ) {
        if let Some(terms) = source.as_array() {
            for term in terms {
                self.slot_candidates(owner, term, filters, limit, out);
            }
            return;
        }
        let kind = slot_sources::kind(source["type"].as_str().unwrap_or_default());
        match kind.as_str() {
            "group" => {
                if let Some(terms) = source["terms"].as_array() {
                    for term in terms {
                        self.slot_candidates(owner, term, filters, limit, out);
                    }
                }
            }
            "slot_range" => {
                let Some(owner) = self.slot_source_owner(owner, source) else {
                    return;
                };
                for slot in self.slots_named(&owner, source["slots"].as_str().unwrap_or_default()) {
                    out.push(SlotCandidate {
                        slot,
                        filters: filters.to_vec(),
                        limit,
                    });
                }
            }
            "contents" => {
                if let Some(component) = source["component"].as_str().and_then(Component::named) {
                    for parent in self.inline_slots(owner, &source["slot_source"]) {
                        out.push(SlotCandidate {
                            slot: Slot::Contents(Box::new(parent), component),
                            filters: filters.to_vec(),
                            limit,
                        });
                    }
                }
            }
            "filtered" => {
                let mut filters = filters.to_vec();
                filters.push(source["item_filter"].clone());
                self.slot_candidates(owner, &source["slot_source"], &filters, limit, out);
            }
            "limit_slots" => self.slot_candidates(
                owner,
                &source["slot_source"],
                filters,
                limit.min(slot_sources::limit(source)),
                out,
            ),
            _ => {}
        }
    }
    /// `SlotSelector.TrackingSelector.trySelectSlot`: count only slots that
    /// pass the predicate, before attempting the setter.
    fn select_slot(
        &mut self,
        candidate: &SlotCandidate,
        selected: &mut usize,
        nonempty: bool,
    ) -> bool {
        if *selected >= candidate.limit
            || (nonempty && self.slot_get(&candidate.slot).is_none())
            || !candidate
                .filters
                .iter()
                .all(|f| self.slot_filter(&candidate.slot, f))
        {
            return false;
        }
        *selected += 1;
        true
    }
    pub(in crate::game) fn slot_get(&mut self, s: &Slot) -> Option<ItemStack> {
        match s {
            Slot::Contents(..) => None,
            Slot::ContentItem(parent, component, index) => {
                let stack = self.slot_get(parent)?;
                component.items(&stack).get(*index).cloned().flatten()
            }
            Slot::Guest(conn, slot) => self
                .for_player(Target::Guest(*conn), |g| g.slot_get(slot))
                .flatten(),
            Slot::Inv(i) => self.inventory.get(*i).cloned().flatten(),
            Slot::MainHand => self.inventory.get(self.selected).cloned().flatten(),
            Slot::Armor(i) => self.armor.get(*i).cloned().flatten(),
            Slot::Offhand => self.offhand.clone(),
            Slot::Equipment(i) => self.equipment.get(*i).cloned(),
            Slot::Ender(i) => self.ender_items.get(*i).cloned().flatten(),
            Slot::Mob(id, key) => {
                let m = self.mobs.iter().find(|m| m.id == *id)?;
                m.equipment_stacks()[mob_slot(key)?].clone()
            }
            Slot::Stand(id, i) => self
                .armor_stands
                .iter()
                .find(|a| a.id == *id)?
                .equipment
                .get(*i)
                .cloned(),
            Slot::Item(id) => self
                .dropped
                .iter()
                .find(|e| e.id == *id)
                .map(|e| e.stack.clone())
                .filter(|s| &*s.item != "minecraft:air" && s.count > 0),
            Slot::Dragon(id, i) => self
                .dragon
                .as_ref()
                .filter(|d| d.id == *id)?
                .equipment
                .get(*i)
                .cloned(),
            Slot::Frame(id) => self.item_frames.iter().find(|f| f.id == *id)?.item.clone(),
            Slot::Cart(id, i) => self
                .edit_cart_slots(*id, |slots| slots.get(*i).cloned().flatten())
                .flatten(),
            Slot::Block(p, i) => {
                if *i == 0
                    && let Some(tag) = self.pot_tag(*p)
                {
                    let had_loot = self
                        .pot_data(*p)
                        .is_some_and(|t| t.get("LootTable").is_some());
                    let item = self.pot_item_for_transfer(&tag);
                    if had_loot {
                        let mut tag = tag;
                        self.pot_store((p[0], p[1], p[2]), &mut tag, item.clone());
                    }
                    item
                } else {
                    self.loot_inventory_item((p[0], p[1], p[2]), *i)
                }
            }
        }
    }
    pub(in crate::game) fn slot_accepts(&self, s: &Slot, stack: Option<&ItemStack>) -> bool {
        let Slot::Block(p, i) = s else {
            return true;
        };
        let air = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: "minecraft:air".into(),
            count: 0,
            damage: 0,
            extra: None,
        };
        self.block_can_place(*p, *i, stack.unwrap_or(&air))
    }
    pub(super) fn block_container_size(&self, p: [i32; 3]) -> Option<usize> {
        // A decorated pot is a one-slot ContainerSingleItem kept in its
        // saved tag, outside world.block_entities.
        if self.pot_data(p).is_some() {
            return Some(1);
        }
        let size = match self.world.block_entities.get(&(p[0], p[1], p[2]))? {
            BlockEntity::Mod(m) if m.id().is_empty() => 0,
            BlockEntity::Mod(_) => self
                .world
                .block_entities
                .mod_container(self.world.block(p[0], p[1], p[2]).0)
                .map_or(0, |c| c.slots),
            entity => entity.slots().len(),
        };
        (size > 0).then_some(size)
    }
    fn block_slot_set(&mut self, p: [i32; 3], i: usize, mut stack: Option<ItemStack>) -> bool {
        let key = (p[0], p[1], p[2]);
        let Some(size) = self.block_container_size(p).filter(|&size| i < size) else {
            return false;
        };
        self.unpack_loot(crate::game::container_loot::LootTarget::Block(key), None);
        let book = stack.as_ref().is_none_or(|s| {
            self.items()
                .item_tags
                .get("minecraft:bookshelf_books")
                .is_some_and(|m| m.contains(&*s.item))
        });
        let recipes = world_recipes!(self);
        let items = world_items!(self);
        // `ChiseledBookShelfBlockEntity.setItem`: the slot written is the one
        // `updateState` takes, even when its occupancy does not change.
        let mut shelf_slot = None;
        match self.world.block_entities.get_mut(&key) {
            Some(BlockEntity::Furnace(f)) if i == 0 => {
                f.set_input(&self.loop_context, recipes, items, stack)
            }
            Some(BlockEntity::Furnace(f)) => {
                // `AbstractFurnaceBlockEntity.setItem` limits every slot it
                // stores, not only the input `set_input` above restarts on.
                if let Some(stack) = &mut stack {
                    crate::furnace::limit_size(items, stack);
                }
                f.items[i] = stack;
                self.world.mark_dirty((p[0] >> 4, p[2] >> 4));
                return true;
            }
            Some(BlockEntity::ChiseledBookshelf(_)) if !book => return true,
            Some(BlockEntity::ChiseledBookshelf(b)) => {
                // A book put in, or a stack taken out: `removeItem` only
                // updates the state when it found something.
                let had_book = b.items[i].is_some();
                b.items[i] = stack;
                if had_book || b.items[i].is_some() {
                    shelf_slot = Some(i);
                }
            }
            Some(BlockEntity::Jukebox(_)) => {
                self.jukebox_set_item(p, stack);
                return true;
            }
            Some(BlockEntity::Crafter(c)) => {
                c.disabled[i] = false;
                c.items[i] = stack;
            }
            Some(BlockEntity::Mod(m)) => {
                if m.items.len() < size {
                    m.items.resize(size, None);
                }
                m.items[i] = stack;
            }
            Some(entity) => entity.slots_mut()[i] = stack,
            None => {
                if i != 0 {
                    return false;
                }
                let Some(mut tag) = self.pot_tag(p) else {
                    return false;
                };
                self.pot_store(key, &mut tag, stack);
                self.container_changed(key);
                return true;
            }
        }
        if let Some(slot) = shelf_slot {
            self.chiseled_bookshelf_update_state(p, slot);
        }
        self.container_changed(key);
        true
    }
    /// `LivingEntity.createEquipmentSlotAccess`'s predicate for the slots of a
    /// living entity that are not the head or a hand: an empty stack, or
    /// one whose `getEquipmentSlotForItem` is this very slot: the stack's
    /// `equippable` slot when the entity's `canUseSlot` allows it, else
    /// MAINHAND. A stand's `canUseSlot` refuses body, saddle and the slots
    /// its `DisabledSlots` lock; a mob's is its species'
    /// (`dispenser::mob_can_use_slot`); a player's and the dragon's allow
    /// every slot.
    fn equipment_slot_accepts(&self, slot: &Slot, stack: &Option<ItemStack>) -> bool {
        use horizon_items::equipment::{BODY, CHEST, FEET, LEGS, MAINHAND, SADDLE};
        let mob = match slot {
            Slot::Mob(id, _) => self.mobs.iter().find(|m| m.id == *id),
            _ => None,
        };
        let (index, stand) = match slot {
            Slot::Stand(id, i) => (*i, self.armor_stands.iter().find(|a| a.id == *id)),
            // `Player.getSlot` hands body and saddle to `LivingEntity.getSlot`.
            Slot::Equipment(i) => (*i, None),
            Slot::Dragon(_, i) => (*i, None),
            Slot::Guest(_, inner) => return self.equipment_slot_accepts(inner, stack),
            Slot::Armor(i @ 1..=3) => ([CHEST, LEGS, FEET][*i - 1], None),
            Slot::Mob(_, key) => match *key {
                "chest" => (CHEST, None),
                "body" => (BODY, None),
                "saddle" => (SADDLE, None),
                "legs" => (LEGS, None),
                "feet" => (FEET, None),
                _ => return true,
            },
            _ => return true,
        };
        let Some(stack) = stack else { return true };
        if ![FEET, LEGS, CHEST, BODY, SADDLE].contains(&index) {
            return true;
        }
        let worn = self.equippable_slot_sound(stack).map(|(s, _)| s as usize);
        let usable = |s: usize| match (&stand, slot) {
            (Some(a), _) => s != BODY && s != SADDLE && !a.is_disabled(s),
            (None, Slot::Stand(..)) => false,
            // `LivingEntity.canUseSlot` and the species' overrides.
            _ => mob.is_none_or(|m| super::super::dispenser::mob_can_use_equipment_slot(m, s)),
        };
        // SulfurCube.getEquipmentSlotForItem: a swallowable stack is a body
        // item, whatever its `equippable` component says.
        if mob.is_some_and(|m| {
            m.species() == horizon_client::mobs::Species::SulfurCube
                && horizon_client::mobs::sulfur_cube::swallowable(m, &stack.item)
        }) {
            return index == BODY;
        }
        worn.filter(|s| usable(*s)).unwrap_or(MAINHAND) == index
    }
    /// `SlotAccess.set` of a command: `slot_set` when the slot's predicate
    /// takes the stack. A mod's `set_equipment` calls `slot_set` itself and is
    /// not asked.
    pub(in crate::game) fn slot_set_by_command(
        &mut self,
        slot: &Slot,
        stack: Option<ItemStack>,
    ) -> bool {
        let stack = stack.filter(|s| s.count > 0 && &*s.item != "minecraft:air");
        self.equipment_slot_accepts(slot, &stack) && self.slot_set(slot, stack)
    }
    /// `SimpleContainer.setItem`'s limit for an ender chest slot: capped at
    /// `min(99, stack.getMaxStackSize())` (`Container.getMaxStackSize`), the
    /// stack's own effective max in any numeric `max_stack_size` form. Applied
    /// before a command mint is prepared so the recorded count is the stored
    /// count, and by the slot writer itself for every other write.
    fn ender_limited(&self, slot: &Slot, stack: Option<ItemStack>) -> Option<ItemStack> {
        fn ender(slot: &Slot) -> bool {
            match slot {
                Slot::Ender(_) => true,
                Slot::Guest(_, inner) => ender(inner),
                _ => false,
            }
        }
        if !ender(slot) {
            return stack;
        }
        stack.map(|mut s| {
            s.count = s.count.min(99).min(self.stack_max_size(&s));
            s
        })
    }

    pub(super) fn slot_set_minted_by_command(
        &mut self,
        slot: &Slot,
        stack: Option<ItemStack>,
        original: Option<&ItemStack>,
    ) -> bool {
        if !self.provenance_on() || !self.equipment_slot_accepts(slot, &stack) {
            return self.slot_set_by_command(slot, stack);
        }
        let mut stack = self.ender_limited(slot, stack);
        // `AbstractFurnaceBlockEntity.setItem` stores
        // `stack.limitSize(getMaxStackSize(stack))` (99 over the stack's own
        // maximum), in the input slot `set_input` restarts cooking on and in
        // every other slot alike. Cap a furnace-bound stack before the mint
        // is prepared, so the audit and velocity accounting report the count
        // actually stored, not the over-limit source count. Other containers
        // keep their own limits in `block_slot_set`.
        let block = match slot {
            Slot::Block(pos, _) => Some(*pos),
            Slot::Guest(_, inner) => match &**inner {
                Slot::Block(pos, _) => Some(*pos),
                _ => None,
            },
            _ => None,
        };
        if let Some(pos) = block
            && matches!(
                self.world.block_entities.get(&(pos[0], pos[1], pos[2])),
                Some(BlockEntity::Furnace(_))
            )
            && let Some(stack) = &mut stack
        {
            crate::furnace::limit_size(world_items!(self), stack);
        }
        let event = stack
            .as_mut()
            .and_then(|stack| self.prepare_command_slot_mint(slot, stack, original));
        self.with_command_mints(slot, event, |game| game.slot_set_by_command(slot, stack))
    }

    fn with_command_mints(
        &mut self,
        slot: &Slot,
        mints: impl IntoIterator<Item = horizon_core::provenance::Minted>,
        set: impl FnOnce(&mut Self) -> bool,
    ) -> bool {
        fn guest(slot: &Slot) -> Option<u32> {
            match slot {
                Slot::Guest(conn, _) => Some(*conn),
                Slot::ContentItem(parent, ..) => guest(parent),
                _ => None,
            }
        }

        let mut mints = mints.into_iter().peekable();
        if mints.peek().is_none() {
            return set(self);
        }
        self.observe_give(guest(slot), |game| {
            let set = set(game);
            if set {
                for mint in mints {
                    game.report_command_mint(Some(mint));
                }
            }
            set
        })
    }

    fn prepare_command_slot_mint(
        &self,
        slot: &Slot,
        stack: &mut ItemStack,
        original: Option<&ItemStack>,
    ) -> Option<horizon_core::provenance::Minted> {
        if !self.provenance_on() {
            return None;
        }
        let at = match slot {
            Slot::Block(pos, _) => *pos,
            _ => self.source_position().map(|v| v.floor() as i32),
        };
        if let Some(old) = original.filter(|old| old.item == stack.item) {
            stack.stack_id = old.stack_id;
            let added = stack.count.saturating_sub(old.count);
            self.prepare_command_mint(stack, at, Some(added))
        } else {
            self.prepare_command_mint(stack, at, None)
        }
    }

    /// Put a stack (or nothing) in a slot; false when the slot cannot take it.
    pub(in crate::game) fn slot_set(&mut self, s: &Slot, stack: Option<ItemStack>) -> bool {
        self.slot_set_with_effects(s, stack, true)
    }

    /// The shared slot writer, with stand events suppressed for transactional replay.
    pub(in crate::game) fn slot_set_with_effects(
        &mut self,
        s: &Slot,
        stack: Option<ItemStack>,
        effects: bool,
    ) -> bool {
        let stack = stack.filter(|s| s.count > 0 && &*s.item != "minecraft:air");
        if matches!(
            s,
            Slot::Inv(_) | Slot::MainHand | Slot::Armor(_) | Slot::Offhand | Slot::Equipment(_)
        ) {
            let uuid = self.native_acting_id();
            self.journal_player(uuid);
        }
        match s {
            Slot::Contents(..) => false,
            Slot::ContentItem(parent, component, index) => {
                let Some(mut outer) = self.slot_get(parent) else {
                    return false;
                };
                let mut slots = component.items(&outer);
                let Some(slot) = slots.get_mut(*index) else {
                    return false;
                };
                *slot = stack;
                component.store(&mut outer, slots);
                self.slot_set(parent, Some(outer))
            }
            Slot::Guest(conn, slot) => self
                .for_player(Target::Guest(*conn), |g| g.slot_set(slot, stack))
                .unwrap_or(false),
            Slot::Inv(i) if *i < self.inventory.len() => {
                self.stop_use_replaced(*i, stack.as_ref());
                self.inventory[*i] = stack;
                true
            }
            Slot::Inv(_) => false,
            // LivingEntity's equipment SlotAccess: setItemSlot, so onEquipItem.
            Slot::MainHand if self.selected < self.inventory.len() => {
                self.stop_use_replaced(self.selected, stack.as_ref());
                let old = std::mem::replace(&mut self.inventory[self.selected], stack.clone());
                self.player_on_equip("mainhand", old.as_ref(), stack.as_ref());
                true
            }
            Slot::MainHand => false,
            Slot::Armor(i) => match self.armor.get_mut(*i) {
                Some(slot) => {
                    let old = std::mem::replace(slot, stack.clone());
                    let name = ["head", "chest", "legs", "feet"][*i];
                    self.player_on_equip(name, old.as_ref(), stack.as_ref());
                    if self.transactions.is_empty() {
                        self.apply_equipment();
                    }
                    true
                }
                None => false,
            },
            Slot::Offhand => {
                self.stop_use_replaced(crate::game::shield::OFFHAND_SLOT, stack.as_ref());
                let old = std::mem::replace(&mut self.offhand, stack.clone());
                self.player_on_equip("offhand", old.as_ref(), stack.as_ref());
                true
            }
            // setItemSlot, so onEquipItem: the equip sound, but no game event
            // for body and saddle.
            Slot::Equipment(i) => {
                let old = self.equipment[*i].clone();
                self.equipment.set(*i, stack.clone());
                self.player_on_equip(
                    horizon_items::equipment::SLOT_NAMES[*i],
                    old.as_ref(),
                    stack.as_ref(),
                );
                true
            }
            Slot::Ender(i) => {
                // `SimpleContainer.setItem`: the stack is limited to the
                // container's max, as the menu's put does.
                let stack = self.ender_limited(s, stack);
                match self.ender_items.get_mut(*i) {
                    Some(slot) => {
                        *slot = stack.clone();
                        // An open ender chest menu shows a copy, which closing copies back
                        // over `ender_items`: the write goes into the copy as well. Only
                        // mirror into the copy when it is still the same block entity;
                        // a replacement keeps its own contents.
                        if let Some((key, expected)) = self.ender_open
                            && expected.is_none_or(|generation| {
                                self.world.block_entities.generation(&key) == Some(generation)
                            })
                            && let Some(BlockEntity::Chest(items)) =
                                self.world.block_entities.get_mut(&key)
                            && let Some(open) = items.get_mut(*i)
                        {
                            *open = stack;
                        }
                        true
                    }
                    None => false,
                }
            }
            Slot::Mob(id, key) => {
                let Some(index) = self.mobs.iter().position(|m| m.id == *id) else {
                    return false;
                };
                let Some(slot) = mob_slot(key) else {
                    return false;
                };
                let m = &self.mobs[index];
                let old = m.equipment_stacks()[slot].clone();
                let first_tick = m.first_tick;
                let at = [m.position.x, m.position.y, m.position.z];
                let same = match (&old, &stack) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.same_item_same_components(b),
                    _ => false,
                };
                let equippable = stack.as_ref().is_some_and(|s| {
                    let data = s.data();
                    !data.is_some_and(|d| d.other("!minecraft:equippable").is_some())
                        && (data.is_some_and(|d| d.other("minecraft:equippable").is_some())
                            || self
                                .items()
                                .get(&s.item)
                                .is_some_and(|i| i.equip_slot.is_some()))
                });
                let changed = self.mobs[index].set_equipment_stack(slot, stack);
                if changed && !first_tick && !same && self.remote.is_none() {
                    self.mob_equip_event(*id, at, equippable);
                }
                changed
            }
            Slot::Stand(id, i) => {
                // LivingEntity.onEquipItem: all stand slots emit; the new
                // stack's EQUIPPABLE presence chooses equip versus unequip.
                let equippable = stack.as_ref().is_some_and(|s| {
                    let data = s.data();
                    !data.is_some_and(|d| d.other("!minecraft:equippable").is_some())
                        && (data.is_some_and(|d| d.other("minecraft:equippable").is_some())
                            || self
                                .items()
                                .get(&s.item)
                                .is_some_and(|i| i.equip_slot.is_some()))
                });
                let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == *id) else {
                    return false;
                };
                let same = match (a.equipment.get(*i), stack.as_ref()) {
                    (None, None) => true,
                    (Some(old), Some(new)) => old.same_item_same_components(new),
                    _ => false,
                };
                let emit = !a.first_tick && !same;
                let at = a.position;
                if !a.equipment.set(*i, stack) {
                    return false;
                }
                if effects && emit && self.remote.is_none() {
                    self.post_game_event(
                        if equippable {
                            "minecraft:equip"
                        } else {
                            "minecraft:unequip"
                        },
                        [at.x, at.y, at.z],
                        horizon_client::sculk::Context {
                            source: Some(horizon_client::mobs::Who::Mob(*id).into()),
                            living: true,
                            ..Default::default()
                        },
                    );
                }
                true
            }
            Slot::Dragon(id, i) => self
                .dragon
                .as_mut()
                .filter(|d| d.id == *id)
                .is_some_and(|d| d.equipment.set(*i, stack)),
            Slot::Item(id) => match self.dropped.iter_mut().find(|e| e.id == *id) {
                Some(entity) => {
                    // `ItemEntity.setItem`: the stack is the entity's.
                    match stack.filter(|s| &*s.item != "minecraft:air" && s.count > 0) {
                        Some(stack) => entity.stack = stack,
                        None => entity.stack = ItemStack::new("minecraft:air", 0),
                    }
                    true
                }
                None => false,
            },
            Slot::Frame(id) => match self.item_frames.iter().position(|f| f.id == *id) {
                Some(i) => {
                    self.set_frame_item(i, stack);
                    true
                }
                None => false,
            },
            Slot::Cart(id, i) => self
                .edit_cart_slots(*id, |slots| match slots.get_mut(*i) {
                    Some(slot) => {
                        *slot = stack;
                        true
                    }
                    None => false,
                })
                .unwrap_or(false),
            Slot::Block(p, i) => self.block_slot_set(*p, *i, stack),
        }
    }
    fn owner_holder(&self, o: &Owner) -> Holder {
        match o {
            Owner::Entity(t) => Holder {
                name: String::new(),
                text: self.target_name(*t),
                display: None,
            },
            Owner::Block(p) => Holder {
                name: String::new(),
                text: Text::literal(format!("{}, {}, {}", p[0], p[1], p[2])),
                display: None,
            },
        }
    }
    fn stack_name(&self, s: &ItemStack) -> Text {
        self.stack_display_name(s)
    }
    fn item_from_input(&self, ctx: &Context) -> R<Option<ItemStack>> {
        let Some(Arg::Item(input)) = ctx.get("item") else {
            return Ok(None);
        };
        let count = Self::int(ctx, "count").unwrap_or(1).max(1) as u32;
        self.command_item_stack(input, count).map(Some)
    }
    /// `ItemInput.createItemStack`, shared by vanilla commands and native arguments.
    pub(in crate::game) fn command_item_stack(
        &self,
        ItemInput { id, components, .. }: &ItemInput,
        count: u32,
    ) -> R<ItemStack> {
        let (damage, extra) = match components
            .as_deref()
            .map(horizon_client::item_data::command_components)
        {
            Some(Ok(mut tag)) => {
                // PatchedDataComponentMap.applyPatch drops values equal to the
                // prototype. In vanilla, common item components include empty
                // enchantments; a native mod can change or remove that default.
                if let Tag::Compound(patch) = &mut tag {
                    patch.retain(|key, value| {
                        if !matches!(value, Tag::Compound(levels) if levels.is_empty())
                            || !key
                                .0
                                .iter()
                                .copied()
                                .eq("minecraft:enchantments".encode_utf16())
                        {
                            return true;
                        }
                        self.items()
                            .component_defaults
                            .get(id)
                            .and_then(|prototype| prototype.get(key))
                            != Some(value)
                    });
                }
                horizon_client::item_data::decode_components_for_item(id, Some(&tag))
            }
            Some(Err(e)) => return Err(CommandError::new(Text::literal(e))),
            None => (0, None),
        };
        let mut stack = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: id.as_str().into(),
            count,
            damage,
            extra,
        };
        // The same applyPatch rule for the decoded values: `damage=-0.5f` is the prototype's 0.
        if let Some(prototype) = self.items().component_defaults.get(id) {
            horizon_client::item_data::drop_prototype_values(&mut stack, prototype);
        }
        // ItemInput.createItemStack: a count above the stack's max (its
        // max_stack_size component, else the item's) is refused.
        let max_stack = self.stack_max_size(&stack);
        if count > max_stack {
            return Err(err("arguments.item.overstacked", &[id, &max_stack]));
        }
        // ItemInput.createItemStack validates effective components after count.
        // Materialization currently discards removals, so inspect the validated
        // command patch itself without changing the stack or its saved patch.
        let components = self.item_validation_components(id, components.as_deref())?;
        if components.get(&"minecraft:max_damage".to_owned()).is_some()
            && horizon_world::datafix::dynamic::as_int(
                components.get(&"minecraft:max_stack_size".to_owned()),
                1,
            ) > 1
        {
            return Err(err(
                "arguments.item.malformed",
                &[&"Item cannot be both damageable and stackable"],
            ));
        }
        // validateStrict: a broken stack (its clamped damage reaching the
        // effective maximum) is malformed. `isDamageableItem` also needs the
        // damage and max_damage components and no unbreakable.
        let max_damage = horizon_world::datafix::dynamic::as_int(
            components.get(&"minecraft:max_damage".to_owned()),
            0,
        );
        let unbreakable = components
            .get(&"minecraft:unbreakable".to_owned())
            .is_some()
            || stack
                .data()
                .is_some_and(|data| data.other("minecraft:unbreakable").is_some());
        if max_damage > 0
            && !unbreakable
            && components.get(&"minecraft:damage".to_owned()).is_some()
        {
            let clamped = stack.damage.min(max_damage as u32);
            if clamped >= max_damage as u32 {
                return Err(err(
                    "arguments.item.malformed",
                    &[&format!(
                        "Item stack damage {clamped} was equal to or greater than maximum: {max_damage}"
                    )],
                ));
            }
        }

        // ItemStack.validateComponents' contained-stack rules, after the
        // damageable rule: an over-size child in the container, the bundle
        // contents (or an overflowing bundle weight), or the charged
        // projectiles is malformed with that rule's message.
        if let Some(message) =
            horizon_client::item_data::strict_contained_violation(&stack, self.items())
        {
            return Err(err("arguments.item.malformed", &[&message]));
        }
        Ok(stack)
    }
    /// ItemInput.createItemStack: read-only view of the two prototype components used by this command
    /// validation, with all typed patch operations (including removals).
    fn item_validation_components(
        &self,
        id: &str,
        components: Option<&str>,
    ) -> R<horizon_world::component_patch::ComponentMap<String, Tag>> {
        use horizon_client::command::{Reader, args::read_identifier, snbt::parse_tag_argument};
        use horizon_world::component_patch::{ComponentMap, Patch, Prototype};
        let mut prototype = Vec::new();
        if let Some(item) = self.items().get(id) {
            for (key, value) in [
                ("minecraft:max_damage", item.max_damage),
                ("minecraft:max_stack_size", item.max_stack),
            ] {
                if item.components.iter().any(|component| component == key) {
                    prototype.push((key.to_owned(), Tag::Int(value as i32)));
                }
            }
        }
        let mut patch = Vec::new();
        if let Some(components) = components {
            // ItemInput has already validated IDs, values and duplicates. Reuse
            // its token/value parsers; do not derive removals from saved output.
            let mut reader = Reader::new(components);
            reader.expect('[')?;
            reader.skip_whitespace();
            while reader.can_read() && reader.peek() != ']' {
                let removed = reader.peek() == '!';
                if removed {
                    reader.skip();
                }
                let key = read_identifier(&mut reader)?;
                reader.skip_whitespace();
                let value = if removed {
                    None
                } else {
                    reader.expect('=')?;
                    reader.skip_whitespace();
                    Some(parse_tag_argument(&mut reader)?)
                };
                patch.push((key, value));
                reader.skip_whitespace();
                if reader.peek() == ']' {
                    break;
                }
                reader.expect(',')?;
                reader.skip_whitespace();
            }
            reader.expect(']')?;
        }
        Ok(ComponentMap::from_patch(
            Prototype::new(prototype),
            &Patch::new(patch),
        ))
    }
    /// One item modifier (a typed object, a list or a datapack reference)
    /// applied to a stack; `None` when the stack ends up empty.
    fn apply_item_modifier(
        &mut self,
        modifier: ItemModifier<'_>,
        stack: Option<ItemStack>,
        rng: &mut horizon_core::random::LegacyRandom,
        this: Option<&horizon_client::advancements::EntityView>,
        origin: [f64; 3],
        depth: u32,
    ) -> Option<ItemStack> {
        use horizon_core::random::RandomSource;
        use serde_json::Value;
        if depth > 16 {
            return stack;
        }
        let int = |v: &Value, rng: &mut horizon_core::random::LegacyRandom| -> i32 {
            if let Some(n) = v.as_f64() {
                return n as i32;
            }
            let min = v["min"].as_f64().unwrap_or(0.) as i32;
            let max = v["max"].as_f64().unwrap_or(0.) as i32;
            match v["type"].as_str().unwrap_or("minecraft:constant") {
                "minecraft:uniform" | "uniform" => rng
                    .next_int_between_inclusive(min, max.max(min))
                    .unwrap_or(min),
                _ => v["value"].as_f64().unwrap_or(0.) as i32,
            }
        };
        let m = modifier.json;
        match m {
            Value::Array(_) => modifier.elements().fold(stack, |s, f| {
                self.apply_item_modifier(f, s, rng, this, origin, depth + 1)
            }),
            Value::String(id) => match self.fns.store.item_modifiers.get(id).cloned() {
                Some(f) => self.apply_item_modifier(
                    ItemModifier {
                        json: &f,
                        snbt: None,
                    },
                    stack,
                    rng,
                    this,
                    origin,
                    depth + 1,
                ),
                None => stack,
            },
            Value::Object(_) => {
                let mut stack = stack?;
                // 26.3 item modifiers: a single `condition`, dispatched on `type`.
                if !m["condition"].is_null() && !self.conditions_hold(&m["condition"], this, origin)
                {
                    return Some(stack);
                }
                match m["type"].as_str().unwrap_or("") {
                    "minecraft:sequence" | "sequence" => {
                        #[allow(clippy::manual_try_fold)]
                        return modifier
                            .field("functions")
                            .elements()
                            .fold(Some(stack), |s, f| {
                                self.apply_item_modifier(f, s, rng, this, origin, depth + 1)
                            });
                    }
                    "minecraft:exploration_map" => {
                        if stack.count > 0 {
                            let map = horizon_world::loot::ExplorationMap::from_json(m);
                            // A failed command search keeps the input; pending loot's
                            // caller owns its separate filtered/drop policy.
                            self.materialize_exploration_map(&mut stack, &map, origin);
                        }
                    }
                    "minecraft:set_count" => {
                        let n = int(&m["count"], rng);
                        let base = if m["add"].as_bool() == Some(true) {
                            stack.count as i32
                        } else {
                            0
                        };
                        let max = self
                            .res
                            .items()
                            .get(&stack.item)
                            .map_or(64, |i| i.max_stack);
                        stack.count = (base + n).clamp(0, max as i32) as u32;
                    }
                    "minecraft:limit_count" => {
                        let min = m["limit"]["min"].as_i64().or(m["limit"].as_i64());
                        let max = m["limit"]["max"].as_i64().or(m["limit"].as_i64());
                        if let Some(min) = min {
                            stack.count = stack.count.max(min as u32);
                        }
                        if let Some(max) = max {
                            stack.count = stack.count.min(max as u32);
                        }
                    }
                    "minecraft:set_damage" => {
                        let max = self
                            .res
                            .items()
                            .get(&stack.item)
                            .map_or(0, |i| i.max_damage);
                        if max > 0 {
                            let f = match m["damage"].as_f64() {
                                Some(f) => f as f32,
                                None => {
                                    let lo = m["damage"]["min"].as_f64().unwrap_or(0.) as f32;
                                    let hi = m["damage"]["max"].as_f64().unwrap_or(0.) as f32;
                                    lo + rng.next_float() * (hi - lo)
                                }
                            };
                            let base = if m["add"].as_bool() == Some(true) {
                                1. - stack.damage as f32 / max as f32
                            } else {
                                0.
                            };
                            let frac = (base + f).clamp(0., 1.);
                            stack.damage = ((1. - frac) * max as f32).floor() as u32;
                        }
                    }
                    "minecraft:set_name" => {
                        if m["name"].is_null() {
                            return Some(stack);
                        }
                        if m["target"].as_str() == Some("item_name") {
                            let name = horizon_client::scoreboard::json_to_tag(&m["name"]);
                            edit_components(&mut stack, |c| {
                                c.insert("minecraft:item_name".into(), name);
                            });
                        } else {
                            // SetNameFunction.run preserves the component when no entity resolver is requested.
                            stack
                                .data_mut()
                                .set_loot_name("minecraft:custom_name", &m["name"]);
                        }
                    }
                    "minecraft:set_enchantments" => {
                        let add = m["add"].as_bool() == Some(true);
                        let d = std::sync::Arc::make_mut(
                            stack.extra.get_or_insert_with(Default::default),
                        );
                        let target = if &*stack.item == "minecraft:enchanted_book" {
                            &mut d.stored_enchantments
                        } else {
                            &mut d.enchantments
                        };
                        for (id, level) in m["enchantments"].as_object().into_iter().flatten() {
                            let n = int(level, rng).clamp(0, 255) as u32;
                            let id: std::sync::Arc<str> = if id.contains(':') {
                                id.as_str().into()
                            } else {
                                format!("minecraft:{id}").into()
                            };
                            match target.iter_mut().find(|(e, _)| *e == id) {
                                Some(e) => e.1 = if add { e.1 + n } else { n },
                                None => target.push((id, n)),
                            }
                            target.retain(|(_, l)| *l > 0);
                        }
                    }
                    "minecraft:set_potion" => {
                        if let Some(p) = m["id"].as_str() {
                            std::sync::Arc::make_mut(
                                stack.extra.get_or_insert_with(Default::default),
                            )
                            .potion = Some(p.into());
                        }
                    }
                    "minecraft:set_lore" => {
                        let lines: Vec<Tag> = m["lore"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(horizon_client::scoreboard::json_to_tag)
                            .collect();
                        edit_components(&mut stack, |c| {
                            let old: Vec<Tag> = match c.get(&"minecraft:lore".into()) {
                                Some(Tag::List(l)) => l.clone(),
                                _ => Vec::new(),
                            };
                            let new = list_operation(m, old, lines);
                            c.insert("minecraft:lore".into(), Tag::List(new));
                        });
                    }
                    "minecraft:set_custom_data" => {
                        let tag = match &m["tag"] {
                            Value::String(snbt) => horizon_core::nbt::parse_snbt(snbt)
                                .map(|(t, _)| t)
                                .unwrap_or(Tag::Compound(Default::default())),
                            v => horizon_client::scoreboard::json_to_tag(v),
                        };
                        set_custom_data(&mut stack, &tag);
                    }
                    "minecraft:set_components" | "set_components" => {
                        // SetComponentsFunction.run validates before ItemCommands limits the count.
                        let components = modifier.field("components");
                        let patch = components.snbt.map_or_else(
                            || {
                                std::borrow::Cow::Owned(horizon_client::scoreboard::json_to_tag(
                                    components.json,
                                ))
                            },
                            std::borrow::Cow::Borrowed,
                        );
                        if let Tag::Compound(patch) = patch.as_ref() {
                            horizon_client::item_data::apply_components_and_validate(
                                &mut stack,
                                patch,
                                self.items(),
                            );
                        }
                    }
                    "minecraft:toggle_tooltips" => {
                        let toggles = m["toggles"].clone();
                        edit_components(&mut stack, |c| {
                            let mut hidden: Vec<String> = c
                                .get(&"minecraft:tooltip_display".into())
                                .and_then(|d| d.get("hidden_components"))
                                .and_then(|l| match l {
                                    Tag::List(l) => Some(
                                        l.iter()
                                            .filter_map(|t| match t {
                                                Tag::String(s) => Some(s.to_string_lossy()),
                                                _ => None,
                                            })
                                            .collect(),
                                    ),
                                    _ => None,
                                })
                                .unwrap_or_default();
                            let hide_tooltip = c
                                .get(&"minecraft:tooltip_display".into())
                                .and_then(|d| d.get("hide_tooltip"))
                                .cloned();
                            for (k, shown) in toggles.as_object().into_iter().flatten() {
                                let key = if k.contains(':') {
                                    k.clone()
                                } else {
                                    format!("minecraft:{k}")
                                };
                                hidden.retain(|h| *h != key);
                                if shown.as_bool() == Some(false) {
                                    hidden.push(key);
                                }
                            }
                            let mut display: Vec<(&str, Tag)> = Vec::new();
                            if let Some(h) = hide_tooltip {
                                display.push(("hide_tooltip", h));
                            }
                            if !hidden.is_empty() {
                                display.push((
                                    "hidden_components",
                                    Tag::List(
                                        hidden
                                            .iter()
                                            .map(|h| Tag::String(h.as_str().into()))
                                            .collect(),
                                    ),
                                ));
                            }
                            c.insert("minecraft:tooltip_display".into(), Tag::compound(display));
                        });
                    }
                    "minecraft:filtered" | "filtered" => {
                        let pass = self.loot_item_filter(&m["item_filter"], &stack);
                        let branch = modifier.field(if pass { "on_pass" } else { "on_fail" });
                        if branch.json.is_null() {
                            return Some(stack);
                        }
                        return self.apply_item_modifier(
                            branch,
                            Some(stack),
                            rng,
                            this,
                            origin,
                            depth + 1,
                        );
                    }
                    "minecraft:discard" => stack.count = 0,
                    _ => {}
                }
                (stack.count > 0).then_some(stack)
            }
            _ => stack,
        }
    }
    /// `ItemStack.getMaxStackSize`: the max_stack_size component (a removed
    /// one being vanilla's default of 1), else the item's.
    pub(in crate::game) fn stack_max_size(&self, s: &ItemStack) -> u32 {
        s.max_stack_size(self.items())
    }
    /// `ItemStack.getMaxStackSize` for an item and the components on it,
    /// without a stack to read them from (`ItemInput.createItemStack(1)`,
    /// the prototype `/give` limits and splits by).
    pub(in crate::game) fn stack_max_size_of(
        &self,
        item: &str,
        data: Option<&horizon_client::item_data::StackData>,
    ) -> u32 {
        // The prototype stack the limit and the split read their size from.
        let prototype = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: item.into(),
            count: 1,
            damage: 0,
            extra: data.cloned().map(std::sync::Arc::new),
        };
        self.stack_max_size(&prototype)
    }
    /// `ResourceOrIdArgument.getLootModifier`: an inline modifier (SNBT) or
    /// a registered one.
    fn item_modifier_arg(&self, ctx: &Context, name: &str) -> R<(serde_json::Value, Option<Tag>)> {
        let raw = match ctx.get(name) {
            Some(Arg::Resource(s) | Arg::Str(s)) => s.clone(),
            _ => return Err(err("command.failed", &[])),
        };
        if raw.starts_with('{') || raw.starts_with('[') {
            let (tag, _) = horizon_core::nbt::parse_snbt(&raw)
                .map_err(|e| err("argument.nbt.invalid", &[&e]))?;
            return Ok((horizon_client::scoreboard::tag_to_json(&tag), Some(tag)));
        }
        let id = if raw.contains(':') {
            raw
        } else {
            format!("minecraft:{raw}")
        };
        self.fns
            .store
            .item_modifiers
            .get(&id)
            .cloned()
            .map(|json| (json, None))
            .ok_or_else(|| {
                err(
                    "argument.resource_or_id.no_such_element",
                    &[&id, &"minecraft:item_modifier"],
                )
            })
    }
    /// `/item modify (entity|block) <target> <slot> <modifier>`.
    pub(super) fn cmd_item_modify(&mut self, ctx: &Context) -> R<i32> {
        let targets = self.owner_of(ctx, "target", true)?;
        let Some(Arg::Str(slot_name)) = ctx.get("slot").cloned() else {
            return Ok(0);
        };
        let (json, snbt) = self.item_modifier_arg(ctx, "modifier")?;
        let modifier = ItemModifier {
            json: &json,
            snbt: snbt.as_ref(),
        };
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        let view = source.entity.map(|t| self.entity_view_asked(t, &json));
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as i64);
        let mut rng = horizon_core::random::LegacyRandom::new(seed);
        let mut tracker = Tracker::default();
        let mut selected = 0;
        for o in &targets {
            let slots = self.command_slot_candidates(o, &slot_name)?;
            if slots.is_empty() {
                if let Owner::Block(p) = o
                    && self.block_container_size(*p).is_none()
                {
                    return Err(err(
                        "commands.item.target.not_a_container",
                        &[&p[0], &p[1], &p[2]],
                    ));
                }
                continue;
            }
            let mut changed = 0;
            for candidate in &slots {
                if let Slot::Contents(parent, component) = &candidate.slot {
                    changed += self.modify_contents(
                        parent,
                        *component,
                        candidate,
                        &mut selected,
                        |g, current| {
                            g.apply_item_modifier(
                                modifier,
                                Some(current),
                                &mut rng,
                                view.as_ref(),
                                source.pos,
                                0,
                            )
                            .map(|mut s| {
                                s.count = s.count.min(g.stack_max_size(&s));
                                s
                            })
                        },
                    );
                    continue;
                }
                // 26.4 `modifyItems`: a TrackingSlotSelector over the slot
                // source's collection visits empty slots too, and
                // CountingModifier counts every successful set.
                if !self.select_slot(candidate, &mut selected, false) {
                    continue;
                }
                let slot = &candidate.slot;
                let current = self
                    .slot_get(slot)
                    .unwrap_or_else(|| ItemStack::new("minecraft:air", 0));
                let new = self.apply_item_modifier(
                    modifier,
                    Some(current.clone()),
                    &mut rng,
                    view.as_ref(),
                    source.pos,
                    0,
                );
                // CountingModifier: every slot set counts, changed or not;
                // ItemStack.limitSize to the (new) max stack size.
                let new = new.map(|mut s| {
                    let max = self.stack_max_size(&s);
                    s.count = s.count.min(max);
                    s
                });
                if self.slot_set_minted_by_command(slot, new, Some(&current)) {
                    changed += 1;
                }
            }
            let h = self.owner_holder(o);
            tracker.track(&h, changed);
        }
        if selected == 0 {
            return Err(
                if slot_name.starts_with('{') || slot_name.starts_with('[') {
                    err("commands.item.target.no_such_slot.unnamed", &[])
                } else {
                    err("commands.item.target.no_such_slot", &[&slot_name])
                },
            );
        }
        let pos = match targets.first() {
            Some(Owner::Block(p)) => Some(*p),
            _ => None,
        };
        let (message, total) = tracker.message(
            false,
            Some(err("commands.item.target.failed", &[])),
            |h, count| {
                let n = Text::literal(count.to_string());
                match pos {
                    Some(p) => Text::translate(
                        "commands.item.block.modify.success",
                        &[
                            n,
                            Text::literal(p[0].to_string()),
                            Text::literal(p[1].to_string()),
                            Text::literal(p[2].to_string()),
                        ],
                    ),
                    None => Text::translate(
                        "commands.item.entity.modify.success.single",
                        &[n, h.text.clone()],
                    ),
                }
            },
            |c, _| {
                Text::translate(
                    "commands.item.entity.modify.success.multiple",
                    &[Text::literal(c.to_string())],
                )
            },
        )?;
        self.feedback(message);
        Ok(total)
    }
    /// `/item replace|fill|override <target> <slots> (with <item> [count] | from <source> <slots>)`.
    pub(super) fn cmd_item(&mut self, ctx: &Context) -> R<i32> {
        let mode = ctx
            .literals
            .iter()
            .find(|l| matches!(l.as_str(), "replace" | "fill" | "override"))
            .cloned()
            .unwrap_or_default();
        let targets = self.owner_of(ctx, "target", true)?;
        let Some(Arg::Str(slot_name)) = ctx.get("slots").cloned() else {
            return Ok(0);
        };
        // The items to place.
        let (items, known): (Vec<Option<ItemStack>>, Option<ItemStack>) = if ctx.has("with") {
            let stack = self.item_from_input(ctx)?;
            (vec![stack.clone()], stack)
        } else {
            let sources = self.owner_of(ctx, "source", true)?;
            let Some(Arg::Str(source_slots)) = ctx.get("sourceSlots").cloned() else {
                return Ok(0);
            };
            let mut found = Vec::new();
            for o in &sources {
                for s in self.command_slots(o, &source_slots)? {
                    found.push(self.slot_get(&s));
                }
            }
            if found.is_empty() {
                return Err(match &sources[..] {
                    // ItemCommands.getContainer: a block entity that is no Container
                    // (a sign, a lectern, a beacon) is no source either.
                    [Owner::Block(p)] if self.block_container_size(*p).is_none() => err(
                        "commands.item.source.not_a_container",
                        &[&p[0], &p[1], &p[2]],
                    ),
                    _ if source_slots.starts_with('{') || source_slots.starts_with('[') => {
                        err("commands.item.source.no_such_slot.unnamed", &[])
                    }
                    _ => err("commands.item.source.no_such_slot", &[&source_slots]),
                });
            }
            // ItemCommands.applyModifier on each source stack.
            if ctx.get("modifier").is_some() {
                let (json, snbt) = self.item_modifier_arg(ctx, "modifier")?;
                let modifier = ItemModifier {
                    json: &json,
                    snbt: snbt.as_ref(),
                };
                let source = self.command_source.unwrap_or_else(|| self.player_source());
                let view = source.entity.map(|t| self.entity_view_asked(t, &json));
                let mut rng = horizon_core::random::LegacyRandom::new(0);
                found = found
                    .into_iter()
                    .map(|s| {
                        s.and_then(|s| {
                            self.apply_item_modifier(
                                modifier,
                                Some(s),
                                &mut rng,
                                view.as_ref(),
                                source.pos,
                                0,
                            )
                        })
                    })
                    .collect();
            }
            // A source with nothing in the slot contributes air.
            (found, None)
        };
        let mut tracker = Tracker::default();
        let mut selected = 0;
        for o in &targets {
            let slots = self.command_slot_candidates(o, &slot_name)?;
            if slots.is_empty() {
                if let Owner::Block(p) = o
                    && self.block_container_size(*p).is_none()
                {
                    return Err(err(
                        "commands.item.target.not_a_container",
                        &[&p[0], &p[1], &p[2]],
                    ));
                }
                continue;
            }
            let mut changed = 0;
            let mut i = 0;
            for candidate in &slots {
                if let Slot::Contents(parent, component) = &candidate.slot {
                    changed += self.replace_contents(
                        parent,
                        *component,
                        candidate,
                        &mut selected,
                        &mut contents::Provider::new(&items, &mut i, &mode),
                    );
                    continue;
                }
                if !self.select_slot(candidate, &mut selected, false) {
                    continue;
                }
                let slot = &candidate.slot;
                // `fill` cycles through the items; `replace` stops when they
                // run out; `override` empties the rest.
                let item = match mode.as_str() {
                    "fill" => items.get(i % items.len()).cloned().flatten(),
                    "override" => items.get(i).cloned().flatten(),
                    _ => match items.get(i) {
                        Some(x) => x.clone(),
                        None => break,
                    },
                };
                i += 1;
                // ItemStack.isEmpty: air (or a count of 0) is an empty slot.
                // SlotAccess.set counts every slot it sets, the same item too.
                let item = item.filter(|s| &*s.item != "minecraft:air" && s.count > 0);
                if self.slot_set_minted_by_command(slot, item, None) {
                    changed += 1;
                }
            }
            let h = self.owner_holder(o);
            tracker.track(&h, changed);
            // EntityItemAccessor: a player whose slots changed gets
            // `containerMenu.broadcastChanges` at once, so InventoryChangeTrigger
            // (and its announcement) comes before the command's message.
            if changed > 0 && matches!(o, Owner::Entity(Target::Player)) && self.player.is_some() {
                self.check_inventory_trigger();
                self.cmds.broadcast_announced = self.adv.announced.len();
            }
        }
        if selected == 0 {
            return Err(
                if slot_name.starts_with('{') || slot_name.starts_with('[') {
                    err("commands.item.target.no_such_slot.unnamed", &[])
                } else {
                    err("commands.item.target.no_such_slot", &[&slot_name])
                },
            );
        }
        let block = matches!(targets.first(), Some(Owner::Block(_)));
        let pos = match targets.first() {
            Some(Owner::Block(p)) => *p,
            _ => [0; 3],
        };
        let zero = match &known {
            Some(k) => err(
                "commands.item.target.failed.known_item",
                // The ItemStack itself is the argument: ItemStack.toString.
                &[&format!("{} {}", k.count, k.item)],
            ),
            None => err("commands.item.target.failed", &[]),
        };
        let name = known.as_ref().map(|k| self.stack_name(k));
        let (message, total) = tracker.message(
            false,
            Some(zero),
            |h, count| {
                let n = Text::literal(count.to_string());
                match (&name, block) {
                    (Some(item), true) => Text::translate(
                        "commands.item.block.replace.success.known_item",
                        &[
                            n,
                            Text::literal(pos[0].to_string()),
                            Text::literal(pos[1].to_string()),
                            Text::literal(pos[2].to_string()),
                            item.clone(),
                        ],
                    ),
                    (None, true) => Text::translate(
                        "commands.item.block.replace.success",
                        &[
                            n,
                            Text::literal(pos[0].to_string()),
                            Text::literal(pos[1].to_string()),
                            Text::literal(pos[2].to_string()),
                        ],
                    ),
                    (Some(item), false) => Text::translate(
                        "commands.item.entity.replace.success.single.known_item",
                        &[n, h.text.clone(), item.clone()],
                    ),
                    (None, false) => Text::translate(
                        "commands.item.entity.replace.success.single",
                        &[n, h.text.clone()],
                    ),
                }
            },
            |c, _| match &name {
                Some(item) => Text::translate(
                    "commands.item.entity.replace.success.multiple.known_item",
                    &[Text::literal(c.to_string()), item.clone()],
                ),
                None => Text::translate(
                    "commands.item.entity.replace.success.multiple",
                    &[Text::literal(c.to_string())],
                ),
            },
        )?;
        self.feedback(message);
        Ok(total)
    }
    /// `if items` and `if slots`: how many items match / how many slots.
    pub(super) fn condition_items(&mut self, c: &Context) -> R<(bool, i32)> {
        let owners = self.owner_of(c, "source", true)?;
        let Some(Arg::Str(slot_name)) = c.get("slots").cloned() else {
            return Ok((false, 0));
        };
        let predicate = match c.get("item_predicate") {
            Some(Arg::Item(p)) => Some(p.clone()),
            _ => None,
        };
        let mut count = 0;
        for o in owners {
            if let Owner::Block(p) = o
                && self.block_container_size(p).is_none()
            {
                return Err(err(
                    "commands.item.source.not_a_container",
                    &[&p[0], &p[1], &p[2]],
                ));
            }
            let slots = self.command_slots(&o, &slot_name)?;
            if predicate.is_none() {
                count += slots.len() as i32;
                continue;
            }
            for s in slots {
                if let Some(stack) = self.slot_get(&s)
                    && predicate
                        .as_ref()
                        .is_some_and(|p| self.stack_matches(p, &stack))
                {
                    count += stack.count as i32;
                }
            }
        }
        Ok((count > 0, count))
    }
}

/// Edit a stack's components as their saved compound.
fn edit_components(stack: &mut ItemStack, f: impl FnOnce(&mut horizon_core::nbt::Compound)) {
    let mut c = match horizon_client::item_data::encode_components(stack) {
        Some(Tag::Compound(c)) => c,
        _ => horizon_core::nbt::Compound::new(),
    };
    f(&mut c);
    let tag = Tag::Compound(c);
    let (damage, extra) =
        horizon_client::item_data::decode_components_for_item(&stack.item, Some(&tag));
    stack.damage = damage;
    stack.extra = extra;
    stack.tidy();
}
/// `SetCustomDataFunction.run`: `CustomData.update(stack, tag -> tag.merge(value))`.
fn set_custom_data(stack: &mut ItemStack, value: &Tag) {
    edit_components(stack, |c| {
        let mut data = match c.get(&"minecraft:custom_data".into()) {
            Some(t @ Tag::Compound(_)) => t.clone(),
            _ => Tag::Compound(Default::default()),
        };
        merge_compound(&mut data, value);
        // Vanilla CustomData.update removes the component when the result is empty.
        if matches!(&data, Tag::Compound(m) if m.is_empty()) {
            c.remove(&"minecraft:custom_data".into());
        } else {
            c.insert("minecraft:custom_data".into(), data);
        }
    });
}
/// `CompoundTag.merge`: nested compounds merge, other values replace.
fn merge_compound(into: &mut Tag, from: &Tag) {
    let (Tag::Compound(a), Tag::Compound(b)) = (into, from) else {
        return;
    };
    for (k, v) in b {
        match (a.get_mut(k), v) {
            (Some(existing @ Tag::Compound(_)), Tag::Compound(_)) => merge_compound(existing, v),
            _ => {
                a.insert(k.clone(), v.clone());
            }
        }
    }
}
/// `ListOperation.apply` (`mode`: replace_all, replace_section, insert,
/// append) with a 256-entry limit (`SetLoreFunction`'s). An append, insert or section
/// replacement that cannot be done, an offset past the end or a result over the limit, gives
/// the old list back unchanged, as vanilla does (it logs an error). `replace_all` is the new
/// list as it is in vanilla, whose `ItemLore` then refuses more than 256 lines; here it is cut.
fn list_operation(m: &serde_json::Value, old: Vec<Tag>, new: Vec<Tag>) -> Vec<Tag> {
    const LIMIT: usize = 256;
    let offset = m["offset"].as_u64().unwrap_or(0) as usize;
    match m["mode"].as_str().unwrap_or("") {
        "replace_all" => {
            let mut out = new;
            out.truncate(LIMIT);
            out
        }
        "insert" => {
            if offset > old.len() || old.len() + new.len() > LIMIT {
                return old;
            }
            let mut out = old[..offset].to_vec();
            out.extend(new);
            out.extend_from_slice(&old[offset..]);
            out
        }
        "replace_section" => {
            if offset > old.len() {
                return old;
            }
            let size = m["size"].as_u64().map_or(new.len(), |s| s as usize);
            let mut out = old[..offset].to_vec();
            out.extend(new);
            let end = offset.saturating_add(size);
            if end < old.len() {
                out.extend_from_slice(&old[end..]);
            }
            if out.len() > LIMIT {
                return old;
            }
            out
        }
        _ => {
            if old.len() + new.len() > LIMIT {
                return old;
            }
            let mut out = old;
            out.extend(new);
            out
        }
    }
}

/// `ListOperation.Append/Insert/ReplaceSection.apply` with `/item modify`'s lore limit of 256
/// (`SetLoreFunction` passes 256): an operation that cannot be done logs an error in vanilla and
/// gives the old list back unchanged. The expected lists are worked out from the vanilla bytecode
/// (see the pull request), not from the code under test.
#[cfg(test)]
mod list_operation_tests {
    use super::*;
    use serde_json::json;

    fn ints(range: std::ops::Range<i32>) -> Vec<Tag> {
        range.map(Tag::Int).collect()
    }

    #[test]
    fn an_append_that_would_pass_256_entries_changes_nothing() {
        let old = ints(0..250);
        let m = json!({"mode": "append"});
        // 250 + 7 = 257 is over the limit: the old list, whole.
        assert_eq!(list_operation(&m, old.clone(), ints(1000..1007)), old);
        // 250 + 6 = 256 is exactly the limit: all of it.
        let mut full = old.clone();
        full.extend(ints(1000..1006));
        assert_eq!(list_operation(&m, old, ints(1000..1006)), full);
    }

    #[test]
    fn an_insert_past_the_end_or_over_the_limit_changes_nothing() {
        let old = ints(0..3);
        let at = |offset| json!({"mode": "insert", "offset": offset});
        // Offset 4 is past the end of three entries.
        assert_eq!(list_operation(&at(4), old.clone(), ints(9..10)), old);
        // Offset 3 is the end: an insert there is an append.
        assert_eq!(
            list_operation(&at(3), old.clone(), ints(9..11)),
            [0, 1, 2, 9, 10].map(Tag::Int)
        );
        // Offset 1 in the middle.
        assert_eq!(
            list_operation(&at(1), old, ints(9..11)),
            [0, 9, 10, 1, 2].map(Tag::Int)
        );
        // 255 + 2 = 257 is over the limit, at any offset.
        let big = ints(0..255);
        assert_eq!(list_operation(&at(0), big.clone(), ints(9..11)), big);
    }

    #[test]
    fn a_section_replaced_past_the_end_or_over_the_limit_changes_nothing() {
        let old = ints(0..4);
        let section = |offset, size: Option<u64>| {
            let mut m = json!({"mode": "replace_section", "offset": offset});
            if let Some(size) = size {
                m["size"] = json!(size);
            }
            m
        };
        // Offset 5 is past the end of four entries.
        assert_eq!(
            list_operation(&section(5, None), old.clone(), ints(9..10)),
            old
        );
        // Offset 4 is the end: nothing to replace, the new entries go after.
        assert_eq!(
            list_operation(&section(4, None), old.clone(), ints(9..10)),
            [0, 1, 2, 3, 9].map(Tag::Int)
        );
        // Entries 1 and 2 (size 2) become one entry.
        assert_eq!(
            list_operation(&section(1, Some(2)), old.clone(), ints(9..10)),
            [0, 9, 3].map(Tag::Int)
        );
        // No size: as many entries as the new ones.
        assert_eq!(
            list_operation(&section(0, None), ints(0..3), ints(7..9)),
            [7, 8, 2].map(Tag::Int)
        );
        // 256 entries, one replaced by two: 257 is over the limit.
        let full = ints(0..256);
        assert_eq!(
            list_operation(&section(0, Some(1)), full.clone(), ints(9..11)),
            full
        );
    }

    #[test]
    fn replacing_everything_gives_the_new_list() {
        let m = json!({"mode": "replace_all"});
        assert_eq!(
            list_operation(&m, ints(0..3), ints(7..9)),
            [7, 8].map(Tag::Int)
        );
    }
}

#[cfg(test)]
mod ender_mint_tests {
    use super::*;
    use crate::game::native_guest_turn_tests::with_guests;
    use horizon_core::provenance::{
        Alert, Census, Flush, Minted, Policy, Sink, Transaction, Verdict,
    };
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Mints(Arc<Mutex<Vec<(String, u32)>>>);
    impl Sink for Mints {
        fn policy(&self) -> Policy {
            // Dirt mints are recorded (as the antidupe ledger's policy does
            // for its mint items); untracked stackables prepare no event.
            let mut policy = Policy::default();
            policy.mint_items = ["minecraft:dirt".into()].into();
            policy
        }
        fn reserve(&self, count: u32) -> std::ops::Range<u64> {
            1..1 + u64::from(count)
        }
        fn transaction(&self, _: &Transaction<'_>) -> Verdict {
            Verdict::Allow
        }
        fn census(&self, _: &Census<'_>) {}
        fn alerts(&self, _: &mut Vec<Alert>) {}
        fn flush(&self, _: Flush) {}
        fn minted(&self, m: &Minted) {
            self.0.lock().unwrap().push((m.item.to_string(), m.count));
        }
    }

    /// The mint a command write records is the count the container accepted:
    /// 100 dirt written to an empty ender slot store 64 and record 64, never
    /// the requested 100 (`slot_set_minted_by_command` limits before it
    /// prepares the mint).
    #[test]
    #[ignore = "daily"]
    fn a_command_mint_for_an_over_max_ender_write_records_the_stored_count() {
        with_guests(|game| {
            let mints = Arc::new(Mutex::new(Vec::new()));
            let sink: Arc<Mints> = Arc::new(Mints(mints.clone()));
            game.lan.as_mut().unwrap().hub.set_provenance(Some(sink));
            game.ender_items = vec![None; 27];
            assert!(game.slot_set_minted_by_command(
                &Slot::Ender(0),
                Some(ItemStack::new("minecraft:dirt", 100)),
                None,
            ));
            assert_eq!(game.ender_items[0].as_ref().map(|s| s.count), Some(64));
            assert_eq!(
                *mints.lock().unwrap(),
                vec![("minecraft:dirt".to_string(), 64)]
            );
        });
    }
}

#[cfg(test)]
mod stand_equip_event_tests {
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_client::{chunk::Chunk, containers::BlockEntity, mobs::Who, sculk::Info};
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    fn candidate(game: &Game<'_>) -> Option<Info> {
        let Some(BlockEntity::Sculk(sensor)) = game.world.block_entities.get(&(9, 200, 10)) else {
            panic!("actual sensor must be registered")
        };
        sensor.vibration.selector.current.map(|(info, _)| info)
    }

    #[test]
    #[ignore = "daily"]
    fn commands_post_stand_equipment_events_after_its_first_tick() {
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
        options.game_dir =
            Some(std::env::temp_dir().join(format!("horizon-h130-unit-{}", std::process::id())));
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        game.set_allow_commands(true);
        let registry = game.pack.assets.registry;
        let sensor = registry.default_state("minecraft:sculk_sensor").unwrap();
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(9, 200, 10, sensor.0);
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("summon armor_stand 6.5 200 10.5 {UUID:[I;130,0,0,1],NoGravity:1b,attributes:[{id:\"minecraft:movement_speed\",base:0.1d}]}"));
        let id = game.armor_stands[0].id;
        assert_eq!(game.uuid_for(id), [130, 0, 0, 1]);
        assert!(
            game.armor_stands[0].speed_instance,
            "a loaded attribute is not firstTick"
        );
        game.sculk_prepare();
        game.sculk_sync_index();
        assert!(candidate(&game).is_none());
        let prefix = "item replace entity 00000082-0000-0000-0000-000000000001 ";
        for item in ["iron_helmet", "air"] {
            assert!(game.run_command(&format!("{prefix}armor.head with {item}")));
            assert!(candidate(&game).is_none(), "first-tick suppression");
        }
        game.tick_armor_stands().unwrap();
        assert!(
            game.run_command(
                "data merge entity 00000082-0000-0000-0000-000000000001 {ShowArms:1b}"
            )
        );
        for (slot, item, event) in [
            ("armor.head", "iron_helmet", Some("minecraft:equip")),
            ("armor.head", "iron_helmet", None),
            ("armor.head", "air", Some("minecraft:unequip")),
            ("armor.head", "air", None),
            ("weapon.mainhand", "stick", Some("minecraft:unequip")),
        ] {
            let Some(BlockEntity::Sculk(sensor)) = game.world.block_entities.get_mut(&(9, 200, 10))
            else {
                unreachable!()
            };
            sensor.vibration = Default::default();
            assert!(game.run_command(&format!("{prefix}{slot} with {item}")));
            let heard = candidate(&game);
            assert_eq!(heard.map(|info| info.event), event, "{slot} -> {item}");
            if let Some(info) = heard {
                assert_eq!(info.source, Some(Who::Mob(id).into()));
                assert_eq!(info.pos, [6.5, 200.0, 10.5]);
                assert!(info.owner.is_none());
            }
        }
    }
}

#[cfg(test)]
mod mob_equipment_command_tests {
    use crate::game::commands::{Target, data::DataRef};
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_client::chunk::Chunk;
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    fn with_game(test: impl FnOnce(&mut Game<'_>)) {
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
        options.game_dir = Some(
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
                .join(format!("h025-{:?}", std::thread::current().id())),
        );
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        game.set_allow_commands(true);

        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("difficulty normal"));
        assert!(game.run_command("forceload add 0 0"));
        test(&mut game);
    }

    #[test]
    #[ignore = "daily"]
    fn world_pack_enchantments_reach_actual_game_catalog() {
        use horizon_client::enchant::EffectContext;
        use horizon_core::random::LegacyRandom;
        with_game(|game| {
            let clock = game.world.game_time;
            game.world_root = std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
                .join("enchantment-catalog-world");
            let pack = game.world_root.join("datapacks/catalog");
            let definitions = pack.join("data/wpenchant/enchantment");
            std::fs::create_dir_all(&definitions).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"World enchantment catalog fixture"}}"#,
            )
            .unwrap();
            let definition = serde_json::json!({
                "description": "World catalog loaded", "supported_items": "minecraft:diamond_sword",
                "weight": 1, "max_level": 1,
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 1, "per_level_above_first": 0},
                "anvil_cost": 1, "slots": ["mainhand"],
                "effects": {"minecraft:damage": [{"effect": {"type": "minecraft:add", "value": 2.0}}]}
            });
            std::fs::write(
                definitions.join("loaded.json"),
                serde_json::to_vec(&definition).unwrap(),
            )
            .unwrap();
            std::fs::write(
                game.world_root.join("datapacks.json"),
                r#"{"enabled":["file/catalog"]}"#,
            )
            .unwrap();
            let functions = pack.join("data/wpenchant/function");
            std::fs::create_dir_all(&functions).unwrap();
            std::fs::write(functions.join("ready.mcfunction"), "return 1\n").unwrap();
            let features = game.level.enabled_features.clone();
            let stack = game.reload_datapacks(false, &features).unwrap();
            assert!(game.fns.store.functions.contains_key("wpenchant:ready"));
            let root = game.options.resources.clone();
            let prepared = game.prepare_world_reload(&stack, &root).unwrap();
            game.install_world_tables(prepared);
            game.run_native_advancement_grants();
            let raw_present = game
                .pack_files()
                .kind("enchantment")
                .any(|(id, files)| id == "wpenchant:loaded" && !files.is_empty());
            assert!(
                raw_present,
                "pack function admitted, but enchantment raw file absent; actual catalog entry present={}",
                game.stations()
                    .enchantments
                    .get("wpenchant:loaded")
                    .is_some()
            );
            assert!(std::sync::Arc::ptr_eq(
                &game.items().enchantments,
                &game.stations().enchantments
            ));
            assert!(
                game.stations()
                    .enchantments
                    .get("minecraft:mending")
                    .is_some()
            );
            assert!(
                game.stations()
                    .enchantments
                    .get("wpenchant:missing")
                    .is_none()
            );
            let entry = game
                .stations()
                .enchantments
                .get("wpenchant:loaded")
                .expect("the active Game catalog must adopt the loaded world-pack definition");
            assert_eq!(entry.description, "World catalog loaded");
            assert_eq!(entry.max_level, 1);
            assert!(game.stations().enchantments.can_enchant(
                game.items(),
                "wpenchant:loaded",
                "minecraft:diamond_sword"
            ));
            assert!(!game.stations().enchantments.can_enchant(
                game.items(),
                "wpenchant:loaded",
                "minecraft:stone"
            ));
            assert_eq!(
                game.stations().enchantments.modify_value_with(
                    "wpenchant:loaded",
                    1,
                    "minecraft:damage",
                    &EffectContext::default(),
                    &mut LegacyRandom::new(0),
                    1.0
                ),
                3.0
            );
            assert_eq!(game.world.game_time, clock);
        });
    }

    fn actor(game: &mut Game<'_>, kind: &str, n: i32) -> (String, u32) {
        let uuid = format!("00000019-0000-0000-0000-{n:012x}");
        assert!(game.run_command(&format!("summon {kind} 4.5 200 5.5 {{UUID:[I;25,0,0,{n}],NoAI:1b,NoGravity:1b,Silent:1b,h025_raw:7,Tags:[h025]}}")), "{kind}/{n}: {:?}", game.ui.chat.recent_lines(3));
        let mob = game
            .mobs
            .iter()
            .find(|m| game.persist.uuid_of(m.id) == Some([25, 0, 0, n]))
            .unwrap();
        assert!(mob.no_ai);
        (uuid, mob.id)
    }

    #[test]
    #[ignore = "daily"]
    fn body_commands_reject_wrong_items_without_changing_head() {
        with_game(|game| {
            for (n, kind, slot, item) in [
                (1, "horse", "armor.body", "iron_horse_armor"),
                (2, "wolf", "armor.body", "wolf_armor"),
                (3, "husk", "armor.head", "iron_helmet"),
            ] {
                let (uuid, id) = actor(game, kind, n);
                assert!(
                    game.run_command(&format!("item replace entity {uuid} {slot} with {item}"))
                );
                let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
                let actual = if slot == "armor.body" {
                    &mob.extra.equipment[horizon_items::equipment::BODY]
                } else {
                    &mob.extra.equipment[horizon_items::equipment::HEAD]
                };
                assert_eq!(
                    actual.as_ref().map(|s| &*s.item),
                    Some(format!("minecraft:{item}").as_str())
                );
            }
            for (n, kind) in [(4, "husk"), (5, "pig")] {
                let (uuid, id) = actor(game, kind, n);
                assert!(
                    game.run_command(&format!("item replace entity {uuid} armor.head with stone"))
                );
                assert!(
                    !game.run_command(&format!(
                        "item replace entity {uuid} armor.body with diamond_chestplate"
                    )),
                    "body must reject a chest item"
                );
                let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
                assert!(
                    mob.extra
                        .slot_stack(horizon_items::equipment::BODY)
                        .is_none()
                );
                assert_eq!(mob.extra.head_id(), Some("minecraft:stone"));
                let saved = game.data_of(&DataRef::Entity(Target::Mob(id))).unwrap();
                assert!(saved.get("equipment").unwrap().get("body").is_none());
                assert_eq!(
                    saved
                        .get("equipment")
                        .unwrap()
                        .get("head")
                        .unwrap()
                        .get("id"),
                    Some(&horizon_core::nbt::Tag::String("minecraft:stone".into()))
                );
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn saddle_commands_round_trip_existing_model_and_saved_equipment() {
        use super::Slot;
        use horizon_core::nbt::Tag;
        with_game(|game| {
            // Pig is the existing species saver; Husk needs the common projection.
            for (n, kind) in [(6, "pig"), (7, "husk")] {
                let (uuid, id) = actor(game, kind, n);
                assert!(game.slot_get(&Slot::Mob(id, "saddle")).is_none());
                assert!(
                    game.run_command(&format!("item replace entity {uuid} armor.head with stone"))
                );
                assert!(
                    game.run_command(&format!("item replace entity {uuid} saddle with saddle")),
                    "command must reach the existing saddle model"
                );
                assert_eq!(
                    game.slot_get(&Slot::Mob(id, "saddle"))
                        .unwrap()
                        .item
                        .as_ref(),
                    "minecraft:saddle"
                );
                let saved = game.data_of(&DataRef::Entity(Target::Mob(id))).unwrap();
                assert_eq!(
                    saved
                        .get("equipment")
                        .unwrap()
                        .get("saddle")
                        .unwrap()
                        .get("id"),
                    Some(&Tag::String("minecraft:saddle".into()))
                );
                assert_eq!(
                    saved
                        .get("equipment")
                        .unwrap()
                        .get("head")
                        .unwrap()
                        .get("id"),
                    Some(&Tag::String("minecraft:stone".into()))
                );
                assert_eq!(saved.get("h025_raw"), Some(&Tag::Int(7)));
                assert_eq!(saved.get("Silent"), Some(&Tag::Byte(1)));
                assert_eq!(
                    saved.get("Tags"),
                    Some(&Tag::List(vec![Tag::String("h025".into())]))
                );
                assert!(
                    !game.run_command(&format!("item replace entity {uuid} saddle with stick"))
                );
                assert_eq!(
                    game.slot_get(&Slot::Mob(id, "saddle"))
                        .unwrap()
                        .item
                        .as_ref(),
                    "minecraft:saddle"
                );
                assert!(game.run_command(&format!("item replace entity {uuid} saddle with air")));
                assert!(game.slot_get(&Slot::Mob(id, "saddle")).is_none());
            }
        });
    }
    /// `SulfurCube.getEquipmentSlotForItem`: a `#sulfur_cube_swallowable`
    /// item is a body item, so the body's `SlotAccess` takes it (#12038).
    #[test]
    #[ignore = "daily"]
    fn a_sulfur_cubes_body_takes_a_swallowable_block() {
        with_game(|game| {
            assert!(game.run_command("summon sulfur_cube 4.5 200 4.5 {NoAI:1b,Tags:[\"cube\"]}"));
            let body = |game: &Game<'_>| {
                let m = game
                    .mobs
                    .iter()
                    .find(|m| m.kind.id == "minecraft:sulfur_cube");
                m.and_then(|m| {
                    m.extra.equipment[horizon_items::equipment::BODY]
                        .as_ref()
                        .map(|stack| stack.item.clone())
                })
            };
            let replace = "item replace entity @e[tag=cube,limit=1] armor.body with";
            assert!(game.run_command(&format!("{replace} white_wool")));
            assert_eq!(body(game).as_deref(), Some("minecraft:white_wool"));
            // An item outside the tag stays out, and the body stays on.
            assert!(!game.run_command(&format!("{replace} diamond")));
            assert_eq!(body(game).as_deref(), Some("minecraft:white_wool"));
            // An empty stack always fits: the body comes off.
            assert!(game.run_command(&format!("{replace} air")));
            assert_eq!(body(game), None);
        });
    }
    /// `createEquipmentSlotAccess` asks `getEquipmentSlotForItem`, which asks the
    /// entity's `canUseSlot`: a pig's and a strider's saddle is for a living adult
    /// (`Pig.canUseSlot`, `Strider.canUseSlot`), a donkey's and a mule's for a
    /// tamed adult (`AbstractHorse.canUseSlot`; `Camel.isTamed` is always true), a
    /// nautilus's saddle and body for one its owner tamed
    /// (`AbstractNautilus.canUseSlot`), a happy ghast's and a sulfur cube's body
    /// for a living adult (`HappyGhast.canUseSlot`, `SulfurCube.canUseSlot`). A
    /// horse, a skeleton horse, a zombie horse and the llamas override it back to
    /// every slot. The player's body and saddle take the predicate too:
    /// `Player.getSlot` hands them to `LivingEntity.getSlot` (#8277).
    #[test]
    #[ignore = "daily"]
    fn item_commands_ask_the_species_can_use_slot() {
        fn spawn(game: &mut Game<'_>, n: i32, kind: &str, nbt: &str) -> String {
            let uuid = format!("00000019-0000-0000-0000-{n:012x}");
            let nbt = if nbt.is_empty() {
                String::new()
            } else {
                format!(",{nbt}")
            };
            assert!(
                game.run_command(&format!(
                    "summon {kind} 4.5 200 5.5 {{UUID:[I;25,0,0,{n}],NoAI:1b,NoGravity:1b,Silent:1b{nbt}}}"
                )),
                "{kind}: {:?}",
                game.ui.chat.recent_lines(3)
            );
            uuid
        }
        with_game(|game| {
            const BABY: &str = "Age:-24000";
            const TAME: &str = "Tame:1b";
            const TAME_BABY: &str = "Tame:1b,Age:-24000";
            // `TamableAnimal.readAdditionalSaveData`: an owner tames, `Tame` alone does not.
            const OWNER: &str = "Owner:[I;1,2,3,4]";
            const OWNER_BABY: &str = "Owner:[I;1,2,3,4],Age:-24000";
            // A swallowable item whose component says it is for the chest.
            const SWALLOWABLE_CHEST: &str = r#"white_wool[minecraft:equippable={slot:"chest"}]"#;
            const NAUTILUS_ARMOR: &str = "iron_nautilus_armor";
            // (kind, NBT, slot, item): whether `/item replace` changes the slot.
            let cases = [
                ("pig", "", "saddle", "saddle", true),
                ("pig", BABY, "saddle", "saddle", false),
                ("strider", "", "saddle", "saddle", true),
                ("strider", BABY, "saddle", "saddle", false),
                ("donkey", "", "saddle", "saddle", false),
                ("donkey", TAME, "saddle", "saddle", true),
                ("donkey", TAME_BABY, "saddle", "saddle", false),
                ("mule", "", "saddle", "saddle", false),
                // `Camel.isTamed` is always true, and a camel husk is never a baby.
                ("camel", "", "saddle", "saddle", true),
                ("camel", BABY, "saddle", "saddle", false),
                ("camel_husk", "", "saddle", "saddle", true),
                ("camel_husk", BABY, "saddle", "saddle", true),
                ("horse", BABY, "saddle", "saddle", true),
                ("skeleton_horse", "", "saddle", "saddle", true),
                ("zombie_horse", "", "saddle", "saddle", true),
                ("llama", BABY, "saddle", "saddle", true),
                ("trader_llama", "", "saddle", "saddle", true),
                ("nautilus", "", "saddle", "saddle", false),
                ("nautilus", TAME, "saddle", "saddle", false),
                ("nautilus", OWNER, "saddle", "saddle", true),
                ("nautilus", OWNER, "armor.body", NAUTILUS_ARMOR, true),
                ("nautilus", OWNER_BABY, "saddle", "saddle", false),
                ("nautilus", OWNER_BABY, "armor.body", NAUTILUS_ARMOR, false),
                ("zombie_nautilus", OWNER, "saddle", "saddle", true),
                ("cow", "", "saddle", "saddle", true),
                ("nautilus", "", "armor.body", NAUTILUS_ARMOR, false),
                ("happy_ghast", "", "armor.body", "white_harness", true),
                ("happy_ghast", BABY, "armor.body", "white_harness", false),
                ("sulfur_cube", "", "armor.body", "iron_horse_armor", true),
                ("sulfur_cube", BABY, "armor.body", "iron_horse_armor", false),
                // A swallowable item is a body item without asking `canUseSlot`...
                ("sulfur_cube", BABY, "armor.body", "white_wool", true),
                // ...and a body item whatever `equippable` says (`SulfurCube.getEquipmentSlotForItem`).
                ("sulfur_cube", "", "armor.chest", SWALLOWABLE_CHEST, false),
                // The same stack is a chest item anywhere else.
                ("cow", "", "armor.chest", SWALLOWABLE_CHEST, true),
                ("cow", "", "armor.body", "iron_horse_armor", true),
                // Every other slot keeps `LivingEntity.canUseSlot`.
                ("donkey", "", "armor.chest", "iron_chestplate", true),
                ("pig", BABY, "armor.chest", "iron_chestplate", true),
            ];
            for (n, (kind, nbt, slot, item, takes)) in cases.into_iter().enumerate() {
                let uuid = spawn(game, 50 + n as i32, kind, nbt);
                assert_eq!(
                    game.run_command(&format!("item replace entity {uuid} {slot} with {item}")),
                    takes,
                    "{kind}{{{nbt}}}: {slot} <- {item}"
                );
            }
            // `isAlive`: a dying pig's saddle is refused, and stays empty.
            let dying = spawn(game, 99, "pig", "");
            assert!(game.run_command(&format!("kill {dying}")));
            assert!(!game.run_command(&format!("item replace entity {dying} saddle with saddle")));
            let id = game
                .mobs
                .iter()
                .find(|m| game.persist.uuid_of(m.id) == Some([25, 0, 0, 99]))
                .map(|m| m.id)
                .expect("the dying pig is still in the world");
            assert!(game.slot_get(&super::Slot::Mob(id, "saddle")).is_none());
            // The player the commands run as: `@s` is them.
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::new(4.5, 200.0, 4.5),
                )
                .unwrap(),
            );
            use horizon_items::equipment::{BODY, SADDLE};
            for (slot, index, item, takes) in [
                ("armor.body", BODY, "stone", false),
                ("armor.body", BODY, "iron_horse_armor", true),
                ("saddle", SADDLE, "stone", false),
                ("saddle", SADDLE, "saddle", true),
            ] {
                assert_eq!(
                    game.run_command(&format!("item replace entity @s {slot} with {item}")),
                    takes,
                    "player: {slot} <- {item}"
                );
                let held: Option<std::sync::Arc<str>> =
                    takes.then(|| format!("minecraft:{item}").into());
                assert_eq!(
                    game.slot_get(&super::Slot::Equipment(index))
                        .map(|stack| stack.item),
                    held,
                    "player: {slot} after {item}"
                );
            }
        });
    }
    #[test]
    #[ignore = "daily"]
    fn effective_item_composition_rejects_before_destination_mutation() {
        use super::Slot;
        with_game(|game| {
            assert!(game.run_command("setblock 4 200 4 chest"));
            let slot = Slot::Block([4, 200, 4], 0);
            for item in [
                "iron_helmet[max_stack_size=2]",
                "iron_helmet[max_stack_size=99]",
                "stone[max_damage=10,max_stack_size=2]",
            ] {
                assert!(game.run_command("item replace block 4 200 4 container.0 with emerald[custom_data={sentinel:86}] 4"));
                let before = game.slot_get(&slot).unwrap();
                assert!(
                    !game.run_command(&format!(
                        "item replace block 4 200 4 container.0 with {item}"
                    )),
                    "invalid effective composition must reject {item}"
                );
                assert_eq!(game.slot_get(&slot), Some(before));
            }
            for item in [
                "iron_helmet",
                "stone[max_stack_size=2]",
                "stone[max_stack_size=99]",
                "iron_helmet[!max_damage,max_stack_size=2]",
            ] {
                assert!(
                    game.run_command(&format!(
                        "item replace block 4 200 4 container.0 with {item}"
                    )),
                    "valid effective composition must accept {item}"
                );
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn effective_item_validation_view_uses_loaded_prototypes_and_typed_removals() {
        use horizon_core::nbt::Tag;
        with_game(|game| {
            let damage = "minecraft:max_damage".to_owned();
            let size = "minecraft:max_stack_size".to_owned();
            let helmet = game.items().get("minecraft:iron_helmet").unwrap();
            assert!(helmet.components.contains(&damage));
            let plain = game
                .item_validation_components("minecraft:iron_helmet", None)
                .unwrap();
            assert_eq!(
                plain.get(&damage),
                Some(&Tag::Int(helmet.max_damage as i32))
            );
            assert_eq!(plain.get(&size), Some(&Tag::Int(helmet.max_stack as i32)));
            let removed = game
                .item_validation_components(
                    "minecraft:iron_helmet",
                    Some("[!max_damage,max_stack_size=2,custom_data={keep:86}]"),
                )
                .unwrap();
            assert!(removed.get(&damage).is_none());
            assert_eq!(removed.get(&size), Some(&Tag::Int(2)));
            assert!(removed.get(&"minecraft:custom_data".to_owned()).is_some());
            let fallback = game
                .item_validation_components("minecraft:iron_helmet", Some("[!max_stack_size]"))
                .unwrap();
            assert!(fallback.get(&damage).is_some());
            assert_eq!(
                horizon_world::datafix::dynamic::as_int(fallback.get(&size), 1),
                1
            );
            let stone = game
                .item_validation_components("minecraft:stone", None)
                .unwrap();
            assert!(stone.get(&damage).is_none());
            assert_eq!(
                stone.get(&size),
                Some(&Tag::Int(
                    game.items().get("minecraft:stone").unwrap().max_stack as i32
                ))
            );
        });
    }
}

#[cfg(test)]
mod mob_equipment_stack_tests {
    use crate::game::commands::{Target, data::DataRef};
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_client::{chunk::Chunk, mobs::finalize};
    use horizon_core::nbt::Tag;
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;
    fn with_game(test: impl FnOnce(&mut Game<'_>)) {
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
        options.game_dir = Some(
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
                .join(format!("h023-{:?}", std::thread::current().id())),
        );
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        game.set_allow_commands(true);

        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("difficulty normal"));
        assert!(game.run_command("forceload add 0 0"));
        test(&mut game);
    }

    fn actor(game: &mut Game<'_>, kind: &str, n: i32) -> (String, u32) {
        let uuid = format!("00000017-0000-0000-0000-{n:012x}");
        assert!(game.run_command(&format!("summon {kind} 4.5 200 5.5 {{UUID:[I;23,0,0,{n}],NoAI:1b,NoGravity:1b,Silent:1b,h023_raw:7,Tags:[h023]}}")), "{kind}/{n}: {:?}", game.ui.chat.recent_lines(3));
        let mob = game
            .mobs
            .iter()
            .find(|m| game.persist.uuid_of(m.id) == Some([23, 0, 0, n]))
            .unwrap();
        assert!(mob.no_ai);
        (uuid, mob.id)
    }

    fn saved(game: &mut Game<'_>, id: u32) -> Tag {
        game.data_of(&DataRef::Entity(Target::Mob(id))).unwrap()
    }
    fn audit(stack: &horizon_client::items::ItemStack, value: i32) {
        assert_eq!(
            stack.custom_data().and_then(|c| c.get(&"audit".into())),
            Some(&Tag::Int(value))
        );
    }
    #[test]
    #[ignore = "daily"]
    fn offhand_commands_adopt_and_copy_the_whole_stack() {
        use super::Slot;
        with_game(|game| {
            let (uuid, id) = actor(game, "husk", 1);
            assert!(game.run_command("setblock 4 200 4 chest"));
            assert!(game.slot_get(&Slot::Mob(id, "offhand")).is_none());
            assert!(game.run_command(&format!(
                "item replace entity {uuid} weapon.mainhand with stone"
            )));
            assert!(game.run_command(&format!(
                "item replace entity {uuid} weapon.offhand with stick[custom_data={{audit:7}}] 3"
            )));
            let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
            assert_eq!(mob.extra.off_hand_id(), Some("minecraft:stick"));
            let adopted = finalize::item_stack(mob, finalize::OFFHAND).unwrap();
            assert_eq!(
                adopted.count, 3,
                "actual command adoption must retain count"
            );
            audit(&adopted, 7);
            let tag = saved(game, id);
            assert_eq!(
                tag.get("equipment")
                    .unwrap()
                    .get("offhand")
                    .unwrap()
                    .get("count"),
                Some(&Tag::Int(3))
            );
            assert_eq!(
                tag.get("equipment")
                    .unwrap()
                    .get("mainhand")
                    .unwrap()
                    .get("id"),
                Some(&Tag::String("minecraft:stone".into()))
            );
            assert!(game.run_command(&format!(
                "item replace block 4 200 4 container.0 from entity {uuid} weapon.offhand"
            )));
            let copied = game.slot_get(&Slot::Block([4, 200, 4], 0)).unwrap();
            assert_eq!(copied.count, 3);
            audit(&copied, 7);
            assert!(game.run_command(&format!(
                "item replace entity {uuid} weapon.offhand with air"
            )));
            assert!(game.slot_get(&Slot::Mob(id, "offhand")).is_none());
            assert!(game.run_command(&format!(
                "item replace entity {uuid} weapon.offhand with stick"
            )));
            let plain = game.slot_get(&Slot::Mob(id, "offhand")).unwrap();
            assert_eq!(plain.count, 1);
            assert!(
                plain.custom_data().is_none(),
                "stale components must not return for the same id"
            );
        });
    }
    #[test]
    #[ignore = "daily"]
    fn armor_command_copy_keeps_the_already_adopted_stack() {
        use super::Slot;
        with_game(|game| {
            let (uuid, id) = actor(game, "husk", 2);
            assert!(game.run_command("setblock 4 200 4 chest"));
            assert!(game.run_command(&format!("item replace entity {uuid} armor.head with iron_helmet[damage=3,custom_data={{audit:8}}]")));
            let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
            let stacks = mob.equipment_stacks();
            let adopted = stacks[5].as_ref().unwrap();
            assert_eq!(
                adopted.damage, 3,
                "existing armor state already adopts the full stack"
            );
            audit(adopted, 8);
            assert!(game.run_command(&format!(
                "item replace block 4 200 4 container.0 from entity {uuid} armor.head"
            )));
            let copied = game.slot_get(&Slot::Block([4, 200, 4], 0)).unwrap();
            assert_eq!(
                copied.damage, 3,
                "actual command copy must use the full stack"
            );
            audit(&copied, 8);
            let tag = saved(game, id);
            let components = tag
                .get("equipment")
                .unwrap()
                .get("head")
                .unwrap()
                .get("components")
                .unwrap();
            assert_eq!(components.get("minecraft:damage"), Some(&Tag::Int(3)));
            assert_eq!(
                components
                    .get("minecraft:custom_data")
                    .unwrap()
                    .get("audit"),
                Some(&Tag::Int(8))
            );
            assert!(game.run_command(&format!(
                "item replace entity {uuid} armor.head with iron_helmet"
            )));
            let plain = game.slot_get(&Slot::Mob(id, "head")).unwrap();
            assert_eq!(plain.damage, 0);
            assert!(plain.custom_data().is_none());
            assert!(game.run_command(&format!("item replace entity {uuid} armor.head with air")));
            assert!(game.slot_get(&Slot::Mob(id, "head")).is_none());
        });
    }
}

#[cfg(test)]
mod builtin_component_delivery_tests {
    use crate::game::{Game, lan::LanHost};
    use horizon_client::{
        items::ItemStack,
        lan::{Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig},
    };
    use horizon_core::nbt::Tag;
    use horizon_core::position::ChunkPos;
    use horizon_protocol::{
        buf::{Codec, Reader, Writer},
        item::{Slot, component},
        packets::{configuration::ClientInformation, play},
    };
    use std::sync::{Arc, atomic::AtomicI32, mpsc};

    #[test]
    #[ignore = "daily"]
    fn h283_actual_command_inventory_bridge_encodes_four_builtin_components() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.build_registries();
            game.set_allow_commands(true);
            game.block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            assert!(game.world.loaded(8, 8));
            game.lan_host(
                crate::game::lan::LanSettings {
                    port: 0,
                    guest_commands: true,
                    force_game_mode: false,
                },
                NetConfig {
                    announce: false,
                    ..NetConfig::loopback(0, "component-wire-test".into(), 2)
                },
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: true,
                    force_game_mode: false,
                    hardcore: false,
                    view_distance: 2,
                    simulation_distance: 2,
                    dimension: "minecraft:overworld".into(),
                    allow_flight: false,
                    seed: 0,
                    max_players: 2,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                },
            )
            .unwrap();
            let (tx, rx) = mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn: 2,
                    uuid: 283,
                    name: "ComponentGuest".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                2,
                [8.5, 200.0, 8.5],
                2,
            );
            guest.dimension = "minecraft:overworld".into();
            guest.placed = true;
            guest.loaded = true;
            guest.selected = 1;
            guest.permission = 2;
            game.lan.as_mut().unwrap().hub.guests.push(guest);
            let clock = game.world.game_time;
            let root =
                std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
            let registries: serde_json::Value =
                serde_json::from_slice(&std::fs::read(root.join("registries.json")).unwrap())
                    .unwrap();
            let id = |registry: &str, name: &str| {
                registries[registry]["entries"][name]["protocol_id"]
                    .as_i64()
                    .unwrap() as i32
            };
            let command = |game: &mut Game<'_>, input: &str| {
                assert!(
                    game.as_guest(2, |g| g.run_command(input)).unwrap(),
                    "{input}"
                );
            };
            let capture = |host: &mut LanHost| {
                while rx.try_recv().is_ok() {}
                host.hub.send_inventory(0);
                let mut packets = Vec::new();
                for out in rx.try_iter() {
                    match out {
                        Out::Packet(body) => packets.push(body),
                        Out::Packets(bodies) => packets.extend(bodies),
                        Out::Disconnect(_) => panic!("unexpected disconnect"),
                    }
                }
                let mut contents = Vec::new();
                for body in packets {
                    let mut r = Reader::new(&body);
                    let packet = r.varint().unwrap();
                    if packet == horizon_protocol::ids::play::clientbound::CONTAINER_SET_CONTENT {
                        let content = play::ContainerSetContent::read(&mut r).unwrap();
                        assert_eq!(r.remaining(), 0, "complete enclosing content payload");
                        assert_eq!(content.container, 0);
                        assert_eq!(content.items.len(), 46);
                        assert!(content.carried.is_none());
                        contents.push(content);
                    }
                }
                assert_eq!(contents.len(), 1, "one actual inventory content packet");
                contents.pop().unwrap().items[9].clone().unwrap()
            };
            command(
                game,
                "item replace entity @s inventory.0 with stone[minecraft:custom_name=\"H283 control\"] 3",
            );
            let control = capture(game.lan.as_mut().unwrap());
            assert_eq!(control.item, id("minecraft:item", "minecraft:stone"));
            assert_eq!(control.count, 3);
            assert!(control.component(component::CUSTOM_NAME).is_some());
            command(game, "item replace entity @s inventory.0 with gold_ingot");
            let plain = capture(game.lan.as_mut().unwrap());
            assert!(
                plain
                    .component(id(
                        "minecraft:data_component_type",
                        "minecraft:provides_trim_material"
                    ))
                    .is_none()
            );
            assert!(plain.removed.is_empty());
            let mut failures = Vec::new();
            for (name, item, value, expected) in [
                (
                    "minecraft:provides_trim_material",
                    "minecraft:diamond",
                    "\"minecraft:gold\"",
                    Tag::String("minecraft:gold".into()),
                ),
                (
                    "minecraft:provides_banner_patterns",
                    "minecraft:paper",
                    "\"#minecraft:pattern_item/globe\"",
                    Tag::String("#minecraft:pattern_item/globe".into()),
                ),
                (
                    "minecraft:can_place_on",
                    "minecraft:stone",
                    "{blocks:\"minecraft:dirt\"}",
                    Tag::compound([("blocks", Tag::String("minecraft:dirt".into()))]),
                ),
                (
                    "minecraft:can_break",
                    "minecraft:diamond_pickaxe",
                    "{blocks:\"minecraft:stone\",state:{}}",
                    Tag::compound([
                        ("blocks", Tag::String("minecraft:stone".into())),
                        ("state", Tag::compound(std::iter::empty::<(&str, Tag)>())),
                    ]),
                ),
            ] {
                command(
                    game,
                    &format!("item replace entity @s inventory.0 with {item}[{name}={value}]"),
                );
                let source: ItemStack = game.lan.as_ref().unwrap().hub.guest(2).unwrap().inventory
                    [9]
                .clone()
                .unwrap();
                assert_eq!(source.item.as_ref(), item);
                assert_eq!(source.count, 1);
                assert_eq!(
                    source.data().unwrap().other(name),
                    Some(&expected),
                    "actual registered command adoption"
                );
                assert!(source.wire_patch().is_none(), "no cached wire fallback");
                let received = capture(game.lan.as_mut().unwrap());
                assert_eq!(received.item, id("minecraft:item", item));
                assert_eq!(received.count, 1);
                assert!(received.removed.is_empty());
                let kind = id("minecraft:data_component_type", name);
                let mut w = Writer::new();
                Slot::write(&Some(received.clone()), &mut w);
                let mut r = Reader::new(&w.data);
                let reread = Slot::read(&mut r).unwrap().unwrap();
                assert_eq!(r.remaining(), 0, "complete nested slot payload");
                assert_eq!(reread.component(kind), received.component(kind));
                if received.component(kind).is_none() {
                    failures.push((name, received));
                }
                assert_eq!(game.lan.as_ref().unwrap().hub.guest(2).unwrap().uuid, 283);
                assert_eq!(
                    game.lan.as_ref().unwrap().hub.guest(2).unwrap().health,
                    20.0
                );
                assert_eq!(
                    game.lan.as_ref().unwrap().hub.guest(2).unwrap().position,
                    [8.5, 200.0, 8.5]
                );
                assert_eq!(game.world.game_time, clock);
            }
            assert!(
                failures.is_empty(),
                "actual command -> network_stack -> full protocol packet missing builtin components: {failures:?}"
            );
        });
    }
}

#[cfg(test)]
mod registered_slot_source_read_tests {
    use super::*;
    #[test]
    #[ignore = "daily"]
    fn registered_first_three_reads_match_inline_and_keep_the_chest() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        let root = std::env::current_dir()
            .unwrap()
            .join("registered-slot-read-world");
        assert!(!root.exists());
        let pack = root.join("datapacks/parity");
        std::fs::create_dir_all(pack.join("data/parity/slot_source")).unwrap();
        let meta = r#"{"pack":{"description":"parity slots","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#;
        let definition = r#"{"type":"minecraft:limit_slots","limit":3,"slot_source":{"type":"minecraft:slot_range","slots":"container.*"}}"#;
        std::fs::write(pack.join("pack.mcmeta"), meta).unwrap();
        std::fs::write(
            pack.join("data/parity/slot_source/first_three.json"),
            definition,
        )
        .unwrap();
        game.world_root = root;
        game.ensure_datapacks();
        assert_eq!(
            game.fns
                .data_resource("data/parity/slot_source/first_three.json")
                .unwrap()
                .read()
                .unwrap(),
            definition.as_bytes()
        );
        assert!(
            game.ui
                .registries
                .datapacks_enabled
                .iter()
                .any(|p| p == "file/parity")
        );
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("setblock 0 100 0 minecraft:chest{Items:[{Slot:0b,id:\"minecraft:stone\",count:5},{Slot:1b,id:\"minecraft:dirt\",count:2},{Slot:3b,id:\"minecraft:stone\",count:7},{Slot:4b,id:\"minecraft:shulker_box\",count:1,components:{\"minecraft:container\":[{slot:0,item:{id:\"minecraft:stone\",count:9}},{slot:2,item:{id:\"minecraft:dirt\",count:1}}]}}]}"));
        let before = game.block_entity_nbt([0, 100, 0]).unwrap();
        for (slot, item, count) in [
            (0, "minecraft:stone", 5),
            (1, "minecraft:dirt", 2),
            (3, "minecraft:stone", 7),
            (4, "minecraft:shulker_box", 1),
        ] {
            let actual = game.slot_get(&Slot::Block([0, 100, 0], slot)).unwrap();
            assert_eq!((&*actual.item, actual.count), (item, count));
        }
        assert!(game.run_command("scoreboard objectives add slotprobe dummy"));
        let clock = game.world.game_time;
        let inline =
            r#"{type:"limit_slots",limit:3,slot_source:{type:"slot_range",slots:"container.*"}}"#;
        let mut failures = Vec::new();
        for source in [inline, "parity:first_three"] {
            for (kind, suffix, count) in [
                ("items", " minecraft:stone", 5),
                ("items", " *", 7),
                ("slots", "", 3),
            ] {
                assert!(game.run_command("scoreboard players set #r slotprobe -99"));
                assert!(game.run_command("scoreboard players set #s slotprobe -99"));
                let command = format!(
                    "execute store result score #r slotprobe store success score #s slotprobe run execute if {kind} block 0 100 0 {source}{suffix}"
                );
                let ok = game.run_command(&command);
                let result = game.score.board.score("#r", "slotprobe").unwrap().value;
                let success = game.score.board.score("#s", "slotprobe").unwrap().value;
                println!("{command}: accepted={ok}, result={result}, success={success}");
                if (ok, result, success) != (true, count, 1) {
                    failures.push((command, ok, result, success));
                }
                assert_eq!(game.block_entity_nbt([0, 100, 0]).as_ref(), Some(&before));
                assert_eq!(game.world.game_time, clock);
            }
        }
        for name in ["#r", "#s"] {
            assert!(game.run_command(&format!("scoreboard players set {name} slotprobe -99")));
        }
        assert!(!game.run_command("execute store result score #r slotprobe store success score #s slotprobe run execute if slots block 0 100 0 parity:missing"));
        for name in ["#r", "#s"] {
            assert_eq!(
                game.score.board.score(name, "slotprobe").unwrap().value,
                -99
            );
        }
        assert_eq!(game.block_entity_nbt([0, 100, 0]).as_ref(), Some(&before));
        assert_eq!(game.world.game_time, clock);
        assert!(
            failures.is_empty(),
            "registered real-pack reads must match inline: {failures:?}"
        );
    }
}

#[cfg(test)]
mod registered_slot_source_preservation_tests {
    use super::*;

    fn scene<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
        name: &str,
    ) -> (Game<'a>, std::path::PathBuf) {
        let (mut game, high) = packs(resources, name);
        game.ensure_datapacks();
        assert!(game.run_command("setblock 0 100 0 chest{Items:[{Slot:0b,id:\"stone\",count:5},{Slot:1b,id:\"dirt\",count:2},{Slot:3b,id:\"stone\",count:7}]}"));
        assert!(game.run_command("scoreboard objectives add slotprobe dummy"));
        (game, high)
    }

    /// A world with two packs that both define `parity:first_three`; nothing loaded yet.
    fn packs<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
        name: &str,
    ) -> (Game<'a>, std::path::PathBuf) {
        let mut game = crate::game::game_tests::tests::server_game(resources);
        game.build_registries();
        game.set_allow_commands(true);
        let root = std::env::current_dir().unwrap().join(name);
        assert!(!root.exists());
        let mut high = std::path::PathBuf::new();
        for (pack, limit) in [("a-low", 1), ("parity", 3)] {
            let dir = root.join("datapacks").join(pack);
            std::fs::create_dir_all(dir.join("data/parity/slot_source")).unwrap();
            std::fs::write(dir.join("pack.mcmeta"), r#"{"pack":{"description":"slot snapshot","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
            let path = dir.join("data/parity/slot_source/first_three.json");
            std::fs::write(&path, serde_json::json!({"type":"minecraft:limit_slots","limit":limit,"slot_source":{"type":"minecraft:slot_range","slots":"container.*"}}).to_string()).unwrap();
            high = path;
        }
        game.world_root = root;
        (game, high)
    }

    #[test]
    #[ignore = "daily"]
    fn a_broken_slot_source_refuses_the_first_load_until_it_is_fixed() {
        let mut resources = None;
        let directory = tempfile::tempdir().unwrap();
        let world = directory.path().join("slot-source-first-load-world");
        let (mut game, file) = packs(&mut resources, world.to_str().unwrap());
        let features = game.level.enabled_features.clone();
        let fixed = std::fs::read_to_string(&file).unwrap();
        // Broken before any command runs, since a command loads the packs lazily.
        std::fs::write(&file, "{").unwrap();
        assert!(game.run_command("setblock 0 100 0 chest{Items:[{Slot:0b,id:\"stone\",count:5},{Slot:1b,id:\"dirt\",count:2},{Slot:3b,id:\"stone\",count:7}]}"));
        assert!(game.run_command("scoreboard objectives add slotprobe dummy"));
        // The last one parses and binds; only its codec refuses the slot range.
        for definition in [
            "{",
            r#""parity:first_three""#,
            r#"{"type":"minecraft:slot_range","slots":"container.nope"}"#,
        ] {
            std::fs::write(&file, definition).unwrap();
            // MinecraftServer: the world does not open on a failed first load.
            assert!(
                game.open_world_datapacks(&features).is_err(),
                "{definition}"
            );
            // The lazy path admits nothing either.
            game.ensure_datapacks();
            assert!(!game.run_command("execute if slots block 0 100 0 parity:first_three"));
        }
        // Nothing marked the packs loaded, so the next lazy load picks up the fix.
        std::fs::write(&file, fixed).unwrap();
        game.ensure_datapacks();
        count(&mut game, 3);
    }

    fn count(game: &mut Game<'_>, expected: i32) {
        assert!(game.run_command("execute store result score #r slotprobe run execute if slots block 0 100 0 parity:first_three"));
        assert_eq!(
            game.score.board.score("#r", "slotprobe").unwrap().value,
            expected
        );
    }

    /// A world's first open admits the packs before its tables exist, so a filter and a
    /// function naming a tag their pack adds must not be dropped after the check passed.
    #[test]
    #[ignore = "daily"]
    fn a_first_open_admits_a_filter_naming_an_item_tag_its_pack_adds() {
        let mut resources = None;
        let directory = tempfile::tempdir().unwrap();
        let world = directory.path().join("slot-source-first-open-tag-world");
        let (mut game, file) = packs(&mut resources, world.to_str().unwrap());
        let data = file.parent().unwrap().parent().unwrap().to_path_buf();
        std::fs::create_dir_all(data.join("tags/item")).unwrap();
        std::fs::write(
            data.join("tags/item/allowed.json"),
            r#"{"values":["minecraft:stone"]}"#,
        )
        .unwrap();
        std::fs::create_dir_all(data.join("function")).unwrap();
        std::fs::write(
            data.join("function/probe.mcfunction"),
            "execute if items block 0 100 0 container.0 #parity:allowed\n",
        )
        .unwrap();
        std::fs::write(&file, r##"{"type":"minecraft:filtered","slot_source":{"type":"minecraft:slot_range","slots":"container.*"},"item_filter":{"items":"#parity:allowed"}}"##).unwrap();
        let features = game.level.enabled_features.clone();
        let stack = game.open_world_datapacks(&features).unwrap();
        let root = game.options.resources.clone();
        game.open_world_tables(&stack, &root).unwrap();
        assert!(game.run_command("setblock 0 100 0 chest{Items:[{Slot:0b,id:\"stone\",count:5},{Slot:1b,id:\"dirt\",count:2},{Slot:3b,id:\"stone\",count:7}]}"));
        assert!(game.run_command("scoreboard objectives add slotprobe dummy"));
        count(&mut game, 2); // The two stone stacks: the source was admitted.
        assert!(game.run_command("function parity:probe")); // So was the function.
    }

    /// The candidate's own item tags count: the world tables that publish them are staged
    /// after the slot sources are checked.
    #[test]
    #[ignore = "daily"]
    fn a_filtered_source_may_name_an_item_tag_its_pack_adds() {
        let mut resources = None;
        let directory = tempfile::tempdir().unwrap();
        let world = directory.path().join("slot-source-pack-tag-world");
        let (mut game, file) = scene(&mut resources, world.to_str().unwrap());
        let features = game.level.enabled_features.clone();
        count(&mut game, 3);
        let tag = file
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("tags/item/allowed.json");
        std::fs::create_dir_all(tag.parent().unwrap()).unwrap();
        std::fs::write(&tag, r#"{"values":["minecraft:stone"]}"#).unwrap();
        std::fs::write(&file, r##"{"type":"minecraft:filtered","slot_source":{"type":"minecraft:slot_range","slots":"container.*"},"item_filter":{"items":"#parity:allowed"}}"##).unwrap();
        assert!(game.reload_datapacks(true, &features).is_ok());
        count(&mut game, 2); // The two stone stacks.
        // Without the tag the same source names a tag no pack defines any more.
        std::fs::remove_file(&tag).unwrap();
        assert!(game.reload_datapacks(true, &features).is_err());
        count(&mut game, 2); // The rejected candidate keeps the loaded snapshot.
    }

    #[test]
    #[ignore = "daily"]
    fn loaded_snapshot_changes_only_on_existing_reload_with_pack_precedence() {
        let mut resources = None;
        let directory = tempfile::tempdir().unwrap();
        let world = directory.path().join("slot-source-snapshot-world");
        let (mut game, file) = scene(&mut resources, world.to_str().unwrap());
        let before = game.block_entity_nbt([0, 100, 0]).unwrap();
        let clock = game.world.game_time;
        count(&mut game, 3); // Higher-priority pack overrides the same id.
        std::fs::write(&file, r#"{"type":"minecraft:limit_slots","limit":2,"slot_source":{"type":"minecraft:slot_range","slots":"container.*"}}"#).unwrap();
        count(&mut game, 3); // Disk edits do not change the loaded snapshot.
        game.reload_datapacks(true, &game.level.enabled_features.clone())
            .unwrap();
        count(&mut game, 2);
        let features = game.level.enabled_features.clone();
        std::fs::write(&file, "{").unwrap();
        assert!(game.reload_datapacks(true, &features).is_err());
        count(&mut game, 2); // Rejected candidate retains the accepted snapshot.
        // The registry reads a file with TYPED_CODEC: neither a holder id nor an
        // inline list of sources loads, nor a source the codec refuses.
        for definition in [
            r#""parity:first_three""#,
            r#"[{"type":"minecraft:slot_range","source":"container","slots":"container.0"}]"#,
            // Parses and binds; only its codec refuses the slot range.
            r#"{"type":"minecraft:slot_range","slots":"container.nope"}"#,
            // FilteredSlotSource's item_filter is an ItemPredicate: its items must exist.
            r#"{"type":"minecraft:filtered","slot_source":{"type":"minecraft:slot_range","slots":"container.0"},"item_filter":{"items":"minecraft:does_not_exist"}}"#,
        ] {
            std::fs::write(&file, definition).unwrap();
            assert!(
                game.reload_datapacks(true, &features).is_err(),
                "{definition}"
            );
            count(&mut game, 2);
        }
        // The same filtered source with an item that exists loads.
        std::fs::write(&file, r#"{"type":"minecraft:filtered","slot_source":{"type":"minecraft:slot_range","slots":"container.0"},"item_filter":{"items":"minecraft:stone"}}"#).unwrap();
        assert!(game.reload_datapacks(true, &features).is_ok());
        count(&mut game, 1); // container.0 holds stone.
        assert!(!game.run_command("execute if slots block 0 100 0 first_three"));
        assert_eq!(game.block_entity_nbt([0, 100, 0]).as_ref(), Some(&before));
        assert_eq!(game.world.game_time, clock);
    }

    #[test]
    #[ignore = "daily"]
    fn admitted_absent_executor_sources_fail_without_player_fallback() {
        let mut resources = None;
        let (mut game, _) = scene(&mut resources, "slot-source-unsupported-world");
        let path = game
            .world_root
            .join("datapacks/parity/data/parity/slot_source/this.json");
        std::fs::write(
            path,
            r#"{"type":"minecraft:slot_range","source":"this","slots":"weapon.mainhand"}"#,
        )
        .unwrap();
        game.reload_datapacks(true, &[]).unwrap();
        let before = game.block_entity_nbt([0, 100, 0]).unwrap();
        let clock = game.world.game_time;
        count(&mut game, 3);
        let player_was_present = game.player.is_some();
        println!("absent executor: actual Player present={player_was_present}");
        let mut commands = vec![
            "item modify block 0 100 0 parity:this {type:\"minecraft:set_count\",count:1}"
                .to_owned(),
        ];
        for mode in ["replace", "fill", "override"] {
            commands.push(format!(
                "item {mode} block 0 100 0 parity:this with diamond"
            ));
            commands.push(format!(
                "item {mode} block 0 100 0 container.0 from block 0 100 0 parity:this"
            ));
        }
        for command in commands {
            let dispatcher = horizon_client::command::vanilla::game_dispatcher();
            assert!(
                dispatcher
                    .parse(&command, &game.ui.registries)
                    .executable()
                    .is_ok(),
                "registered argument must be admitted: {command}"
            );
            assert!(
                !game.run_command(&command),
                "absent executor must not fall back to a Player: {command}"
            );
            assert_eq!(
                game.block_entity_nbt([0, 100, 0]).as_ref(),
                Some(&before),
                "{command}"
            );
            assert_eq!(game.player.is_some(), player_was_present);
            assert_eq!(game.world.game_time, clock);
        }
    }

    /// SlotSources.CODEC is a holder codec: a quoted id is the same reference
    /// as an unquoted one, and so is a group's single quoted term.
    /// LimitSlotSource's limit is ExtraCodecs.POSITIVE_INT: a string or 0
    /// fails to parse, and the command changes nothing.
    #[test]
    #[ignore = "daily"]
    fn quoted_holders_resolve_and_a_non_int_limit_fails_to_parse() {
        let mut resources = None;
        let (mut game, _) = scene(&mut resources, "slot-source-quoted-world");
        let before = game.block_entity_nbt([0, 100, 0]).unwrap();
        let clock = game.world.game_time;
        count(&mut game, 3);
        for source in [
            r#""parity:first_three""#,
            r#"{type:"group",terms:"parity:first_three"}"#,
        ] {
            assert!(game.run_command("scoreboard players set #q slotprobe -99"));
            assert!(game.run_command(&format!(
                "execute store result score #q slotprobe run execute if slots block 0 100 0 {source}"
            )));
            assert_eq!(
                game.score.board.score("#q", "slotprobe").unwrap().value,
                3,
                "{source}"
            );
        }
        for limit in [r#""x""#, "0"] {
            assert!(game.run_command("scoreboard players set #q slotprobe -99"));
            let command = format!(
                "execute store result score #q slotprobe run execute if slots block 0 100 0 {{type:\"limit_slots\",limit:{limit},slot_source:{{type:\"slot_range\",slots:\"container.*\"}}}}"
            );
            assert!(!game.run_command(&command), "{command}");
            assert_eq!(
                game.score.board.score("#q", "slotprobe").unwrap().value,
                -99,
                "{command}"
            );
        }
        assert_eq!(game.block_entity_nbt([0, 100, 0]).as_ref(), Some(&before));
        assert_eq!(game.world.game_time, clock);
    }

    /// `Codec.INT` gives `limit:1b` and `limit:2.5d` their `Number.intValue()`:
    /// a read counts that many slots and a write changes that many.
    #[test]
    #[ignore = "daily"]
    fn a_byte_or_fractional_limit_selects_its_int_value() {
        let mut resources = None;
        let (mut game, _) = scene(&mut resources, "slot-source-numeric-limit-world");
        let source = |limit: &str| {
            format!(
                "{{type:\"limit_slots\",limit:{limit},slot_source:{{type:\"slot_range\",slots:\"container.*\"}}}}"
            )
        };
        for (limit, slots) in [("1b", 1), ("2.5d", 2)] {
            assert!(game.run_command("scoreboard players set #q slotprobe -99"));
            assert!(game.run_command(&format!(
                "execute store result score #q slotprobe run execute if slots block 0 100 0 {}",
                source(limit)
            )));
            assert_eq!(
                game.score.board.score("#q", "slotprobe").unwrap().value,
                slots,
                "{limit}"
            );
        }
        // `/item override` writes the stack over the selected slots and no further:
        // one slot for `1b`, two for `2.5d`, the stone in the fourth slot never.
        let held = |game: &mut Game<'_>| {
            [0, 1, 3].map(|slot| {
                game.slot_get(&Slot::Block([0, 100, 0], slot))
                    .map(|stack| (stack.item.to_string(), stack.count))
            })
        };
        let stack = |item: &str, count| Some((format!("minecraft:{item}"), count));
        assert!(game.run_command(&format!(
            "item override block 0 100 0 {} with minecraft:diamond 2",
            source("1b")
        )));
        assert_eq!(
            held(&mut game),
            [stack("diamond", 2), stack("dirt", 2), stack("stone", 7)]
        );
        assert!(game.run_command(&format!(
            "item override block 0 100 0 {} with minecraft:emerald 2",
            source("2.5d")
        )));
        assert_eq!(
            held(&mut game),
            [stack("emerald", 2), None, stack("stone", 7)]
        );
    }

    /// A command the player types runs as them (`CommandSourceStack.getEntity`),
    /// so `source:"this"` is their own slots without an `execute as`.
    #[test]
    #[ignore = "daily"]
    fn a_command_the_player_types_binds_this_to_them() {
        let mut resources = None;
        let (mut game, _) = scene(&mut resources, "slot-source-player-this-world");
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                horizon_core::geometry::Vec3::new(0.5, 101.0, 0.5),
            )
            .unwrap(),
        );
        assert!(game.command_source.is_none());
        assert!(game.run_command(
            r#"item replace entity @s {type:"slot_range",source:"this",slots:"weapon.mainhand"} with minecraft:stone"#
        ));
        let hand = game.slot_get(&Slot::MainHand).unwrap();
        assert_eq!((&*hand.item, hand.count), ("minecraft:stone", 1));
    }
}

#[cfg(test)]
include!("items/registered_source_qualification_v2_tests.rs");

#[cfg(test)]
mod set_custom_data_tests {
    use super::*;

    #[test]
    fn merging_an_empty_tag_into_a_stack_without_custom_data_adds_no_component() {
        let mut stack = ItemStack::new("minecraft:stick", 1);
        set_custom_data(&mut stack, &Tag::Compound(Default::default()));
        let saved = horizon_client::item_data::encode_components(&stack);
        assert!(saved.is_none_or(|c| c.get("minecraft:custom_data").is_none()));
    }
}

#[cfg(test)]
mod item_entity_contents_tests;
