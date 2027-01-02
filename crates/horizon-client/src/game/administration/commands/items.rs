//! `/item` (ItemCommands) and `if items`/`if slots`: addressing the item
//! slots of the player, mobs, armor stands, item frames and containers.
use super::{Arg, Context, Game, R, Target, compute::ComputeContext, err};
use crate::game::mount_menu;
use horizon_client::{
    command::{
        CommandError,
        args::{ItemInput, slot_range_ids},
    },
    containers::{BlockEntity, ENDER_CHEST, HOPPER_SLOTS},
    furnace::FurnaceCooking,
    item_sync,
    items::ItemStack,
    mobs::{equine, villager},
    scoreboard_cmd::{Holder, Tracker},
    text::Text,
};
use horizon_core::{geometry::Vec3, nbt::Tag, random::RandomSource};
use mod_api::SoundSource;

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
    /// The stack the player's open menu holds at the cursor (`Player.getSlot(499)`).
    Cursor,
    /// The inventory menu's 2x2 grid (`Player.getSlot(500..504)`), never an open table's.
    Crafting(usize),
    /// A villager's, trader's, piglin's or pillager's own inventory (`mob.inventory.N`).
    MobInventory(u32, usize),
    /// A mob's equipment by name (`mainhand`, `offhand`, `head`, ...).
    Mob(u32, &'static str),
    /// Whether a donkey, mule or llama wears its chest (`horse.chest`).
    MountChest(u32),
    /// A slot of that chest (`horse.N`).
    Mount(u32, usize),
    /// An armor stand's equipment (`EquipmentSlot` ordinal).
    Stand(u32, usize),
    /// The ender dragon's equipment (`EquipmentSlot` ordinal).
    Dragon(u32, usize),
    Frame(u32),
    /// An item display's item: `ItemDisplay.getSlot(0)`.
    Display(u32),
    /// The item an arrow is picked up as or a fireball is drawn as:
    /// `AbstractArrow.getSlot(0)`, `Fireball.getSlot(0)`.
    Projectile(u32),
    /// A thrown trident's stack, `AbstractArrow.getSlot(0)` too.
    Trident(u32),
    /// A dropped item's stack: `ItemEntity.getSlot(0)`, the `contents` slot.
    Item(u32),
    /// A chest or hopper minecart's slot (`ContainerEntity.getChestVehicleSlot`).
    Cart(u32, usize),
    /// A chest boat's or chest raft's slot (`ContainerEntity.getChestVehicleSlot`).
    Boat(u32, usize),
    Block([i32; 3], usize),
    /// A slot of another player (`for_player`): reached with their state in place.
    Guest(u32, Box<Slot>),
    /// A component collection for writes, or an indexed component item for reads.
    Contents(Box<Slot>, Component),
    ContentItem(Box<Slot>, Component, usize),
}
impl Slot {
    /// The entity other than a player that holds the slot.
    fn entity(&self) -> Option<Target> {
        Some(match self {
            Slot::MobInventory(id, _)
            | Slot::Mob(id, _)
            | Slot::MountChest(id)
            | Slot::Mount(id, _) => Target::Mob(*id),
            Slot::Stand(id, _) => Target::Stand(*id),
            Slot::Dragon(id, _) => Target::Dragon(*id),
            Slot::Frame(id) => Target::Frame(*id),
            Slot::Display(id) => Target::Other(*id),
            Slot::Projectile(id) => Target::Projectile(*id),
            Slot::Trident(id) => Target::Trident(*id),
            Slot::Item(id) => Target::Item(*id),
            Slot::Cart(id, _) => Target::Cart(*id),
            Slot::Boat(id, _) => Target::Boat(*id),
            Slot::Contents(parent, _) | Slot::ContentItem(parent, ..) => return parent.entity(),
            _ => return None,
        })
    }
}
struct SlotCandidate {
    slot: Slot,
    /// The transforms around the slot, outermost first.
    checks: Vec<SlotCheck>,
}
#[derive(Clone)]
enum SlotCheck {
    Filter(serde_json::Value),
    /// How many more slots one `limit_slots` takes from this owner.
    Limit(std::rc::Rc<std::cell::Cell<usize>>),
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

/// `AbstractChestedHorse.getSlot` (499, the chest itself) and
/// `AbstractHorse.getSlot` (500 and up, below the inventory's `size`): whether
/// `name` reaches the chest, and the inventory slots it reaches.
fn mount_slots(name: &str, size: usize) -> (bool, Vec<usize>) {
    let ids = slot_range_ids(name).unwrap_or_default();
    let slots = ids
        .iter()
        .filter_map(|id| usize::try_from(id - 500).ok())
        .filter(|&i| i < size)
        .collect();
    (ids.contains(&499), slots)
}

/// The player's slot names and the inventory index each addresses.
fn player_slot_names() -> Vec<(String, usize)> {
    let mut v = vec![("contents".to_owned(), 0)];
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

/// The slots a `SlotRanges` name reaches in a container of `size` slots whose
/// `getSlot` takes any id below its size.
fn container_slots(name: &str, size: usize) -> impl Iterator<Item = usize> {
    slot_range_ids(name)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| usize::try_from(id).ok())
        .filter(move |&i| i < size)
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
        if let Owner::Entity(t) = *owner
            && let Some(slots) = self.in_other_level(t, |g| g.slots_named(owner, name))
        {
            return slots;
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
                // `Player.getSlot` gets a number: the horse names that share one work too.
                for id in slot_range_ids(name).unwrap_or_default() {
                    match id {
                        499 => add(Slot::Cursor),
                        500..=503 => add(Slot::Crafting((id - 500) as usize)),
                        _ => {}
                    }
                }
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
                if let Some(m) = self.mobs.iter().find(|m| m.id == *id) {
                    if equine::is_chested(m.species()) {
                        let (chest, slots) = mount_slots(name, mount_menu::mount_columns(m) * 3);
                        if chest {
                            add(Slot::MountChest(*id));
                        }
                        for i in slots {
                            add(Slot::Mount(*id, i));
                        }
                    } else {
                        let size = villager::inventory_size(m.species());
                        for slot in slot_range_ids(name).unwrap_or_default() {
                            match usize::try_from(slot - 300) {
                                Ok(i) if i < size => add(Slot::MobInventory(*id, i)),
                                _ => {}
                            }
                        }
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
            // `ItemFrame.getSlot(0)`.
            Owner::Entity(Target::Frame(id)) => {
                if container_slots(name, 1).next().is_some() {
                    add(Slot::Frame(*id));
                }
            }
            // `ItemDisplay.getSlot(0)`.
            Owner::Entity(Target::Other(id)) => {
                let mut others = self.others.iter();
                if others.any(|o| o.id == *id && o.kind == "minecraft:item_display")
                    && container_slots(name, 1).next().is_some()
                {
                    add(Slot::Display(*id));
                }
            }
            // `AbstractArrow.getSlot(0)` and `Fireball.getSlot(0)`; no other projectile has a slot.
            Owner::Entity(Target::Projectile(id)) => {
                let mut projectiles = self.creatures.projectiles.iter();
                if projectiles.any(|p| p.id == *id && p.slot_item().is_some())
                    && container_slots(name, 1).next().is_some()
                {
                    add(Slot::Projectile(*id));
                }
            }
            Owner::Entity(Target::Trident(id)) => {
                if container_slots(name, 1).next().is_some() {
                    add(Slot::Trident(*id));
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
                for i in container_slots(name, size) {
                    add(Slot::Cart(*id, i));
                }
            }
            Owner::Entity(Target::Boat(id)) => {
                let size = self
                    .boats
                    .iter()
                    .find(|b| b.id == *id && b.chest)
                    .map_or(0, |b| b.items.len());
                for i in container_slots(name, size) {
                    add(Slot::Boat(*id, i));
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
    /// live stack when visited. Each `limit_slots` counts anew for every owner
    /// (`SlotCollection.Limited` makes its own `LimitingSelector`).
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
            self.slot_candidates(owner, &source, &[], &mut out);
            Ok(out)
        } else {
            Ok(self
                .slots_named(owner, raw)
                .into_iter()
                .map(|slot| SlotCandidate {
                    slot,
                    checks: Vec::new(),
                })
                .collect())
        }
    }
    /// `CompositeSlotSource.provide` and `TransformedSlotSource.provide`:
    /// carry each leaf's filters and limits into live writes.
    fn slot_candidates(
        &mut self,
        owner: &Owner,
        source: &serde_json::Value,
        checks: &[SlotCheck],
        out: &mut Vec<SlotCandidate>,
    ) {
        if let Some(terms) = source.as_array() {
            for term in terms {
                self.slot_candidates(owner, term, checks, out);
            }
            return;
        }
        let kind = slot_sources::kind(source["type"].as_str().unwrap_or_default());
        match kind.as_str() {
            "group" => {
                if let Some(terms) = source["terms"].as_array() {
                    for term in terms {
                        self.slot_candidates(owner, term, checks, out);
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
                        checks: checks.to_vec(),
                    });
                }
            }
            "contents" => {
                if let Some(component) = source["component"].as_str().and_then(Component::named) {
                    for parent in self.inline_slots(owner, &source["slot_source"]) {
                        out.push(SlotCandidate {
                            slot: Slot::Contents(Box::new(parent), component),
                            checks: checks.to_vec(),
                        });
                    }
                }
            }
            "filtered" => {
                let mut checks = checks.to_vec();
                checks.push(SlotCheck::Filter(source["item_filter"].clone()));
                self.slot_candidates(owner, &source["slot_source"], &checks, out);
            }
            "limit_slots" => {
                let mut checks = checks.to_vec();
                let left = std::cell::Cell::new(slot_sources::limit(source));
                checks.push(SlotCheck::Limit(left.into()));
                self.slot_candidates(owner, &source["slot_source"], &checks, out);
            }
            _ => {}
        }
    }
    /// `SlotSelector.trySelectSlot`: the innermost transform decides first, so a
    /// limit counts what the transforms inside it let through, before the setter.
    fn select_slot(
        &mut self,
        candidate: &SlotCandidate,
        selected: &mut usize,
        mut filter: impl FnMut(&mut Self, &serde_json::Value) -> bool,
    ) -> bool {
        for check in candidate.checks.iter().rev() {
            match check {
                SlotCheck::Filter(f) if !filter(self, f) => return false,
                SlotCheck::Filter(_) => {}
                SlotCheck::Limit(left) if left.get() == 0 => return false,
                SlotCheck::Limit(left) => left.set(left.get() - 1),
            }
        }
        *selected += 1;
        true
    }
}

include!("items/slot_access.rs");
include!("items/modifiers.rs");
include!("items/execute.rs");

#[cfg(test)]
mod builtin_component_delivery_tests;
#[cfg(test)]
mod ender_mint_tests;
#[cfg(test)]
mod equip_sound_tests;
#[cfg(test)]
mod list_operation_tests;
#[cfg(test)]
mod mob_equipment_command_tests;
#[cfg(test)]
mod mob_equipment_stack_tests;
#[cfg(test)]
mod registered_slot_source_preservation_tests;
#[cfg(test)]
mod registered_slot_source_read_tests;
#[cfg(test)]
mod stand_equip_event_tests;

#[cfg(test)]
include!("items/registered_source_qualification_v2_tests.rs");

#[cfg(test)]
mod carried_slot_tests;
#[cfg(test)]
mod container_slots_tests;
#[cfg(test)]
mod item_display_tests;
#[cfg(test)]
mod item_entity_contents_tests;
#[cfg(test)]
mod modifier_function_tests;
#[cfg(test)]
mod mount_chest_tests;
#[cfg(test)]
mod projectile_slot_tests;
#[cfg(test)]
mod set_custom_data_tests;
#[cfg(test)]
mod set_enchantments_tests;
