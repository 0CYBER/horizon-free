//! Block entities carried by items, vanilla 26.3: Ctrl + Pick Block in creative
//! (`ServerGamePacketListenerImpl.addBlockDataToItem`) and placing such an item
//! (`BlockItem.updateCustomBlockEntityTag`, then
//! `BlockEntity.applyComponentsFromItemStack`). Both work on the block entity's
//! saved NBT (`block_entity_nbt::canonical`) and the item's component patch.
//!
//! What a type turns into item components (`removeComponentsFromTag`,
//! `collectImplicitComponents`) leaves its NBT; the rest goes to
//! `minecraft:block_entity_data`, tagged with the type's id.
use crate::block_entity_nbt::{self, canonical};
use crate::save::PendingContainerLoot;
use horizon_core::nbt::{Compound, JavaString, Tag};

pub const BLOCK_ENTITY_DATA: &str = "minecraft:block_entity_data";

/// `BlockEntityTypes.OP_ONLY_CUSTOM_DATA`: the types whose data only a player
/// who can use game master blocks places (`BlockEntityType.onlyOpCanSetNbt`).
pub const OP_ONLY: [&str; 6] = [
    "minecraft:command_block",
    "minecraft:lectern",
    "minecraft:sign",
    "minecraft:hanging_sign",
    "minecraft:mob_spawner",
    "minecraft:trial_spawner",
];

/// The `minecraft:block_entity_data` of `stack`: its type id and its data.
pub fn data(stack: &crate::items::ItemStack) -> Option<(String, &Tag)> {
    let data = stack.data()?.other(BLOCK_ENTITY_DATA)?;
    Some((block_entity_nbt::id(data)?, data))
}

/// `JukeboxBlock.setPlacedBy`: the item's `minecraft:block_entity_data`
/// carries a `RecordItem`, so the placed jukebox holds a record and its
/// `has_record` state has to say so. Vanilla reads the item's data, not the
/// block entity the placement just filled.
pub fn carries_record(stack: &crate::items::ItemStack) -> bool {
    stack
        .data()
        .and_then(|d| d.other(BLOCK_ENTITY_DATA))
        .is_some_and(|data| data.get("RecordItem").is_some())
}

/// `LecternBlock.getStateForPlacement`: the item's `minecraft:block_entity_data`
/// carries a `Book` (`TypedEntityData.contains` checks the key only), so the
/// placed lectern's `has_book` state says so. Vanilla reads the item's data,
/// not the block entity the placement just filled.
pub fn carries_book(stack: &crate::items::ItemStack) -> bool {
    stack
        .data()
        .and_then(|d| d.other(BLOCK_ENTITY_DATA))
        .is_some_and(|data| data.get("Book").is_some())
}

/// `BlockItem.shouldPrintOpWarning` for a player with game master permission:
/// the item carries data of an op-only type.
pub fn op_warning(stack: &crate::items::ItemStack) -> bool {
    data(stack).is_some_and(|(id, _)| OP_ONLY.contains(&id.as_str()))
}

/// `EntityTypes.OP_ONLY_CUSTOM_DATA`: the entity types whose data only a player
/// who can use game master blocks sets (`EntityType.onlyOpCanSetNbt`).
fn egg_op_only(id: &str) -> bool {
    matches!(
        id,
        "minecraft:falling_block"
            | "minecraft:command_block_minecart"
            | "minecraft:spawner_minecart"
    )
}

/// Whether `stack` is a spawn egg item (`instanceof SpawnEggItem`), including a
/// content mod item copied from a vanilla spawn egg template.
pub fn is_spawn_egg(
    stack: &crate::items::ItemStack,
    info: Option<&crate::items::ItemInfo>,
) -> bool {
    stack.item.ends_with("_spawn_egg")
        || info.is_some_and(|i| {
            i.template
                .as_deref()
                .is_some_and(|t| t.ends_with("_spawn_egg"))
        })
}

/// The effective `minecraft:entity_data` component on `stack` (`ItemStack.get(ENTITY_DATA)`):
/// the stack patch wins, an explicit removal (`!minecraft:entity_data`) returns `None`,
/// and otherwise the item prototype's `entity_data` (from `info`) is inherited.
pub fn effective_entity_data<'a>(
    stack: &'a crate::items::ItemStack,
    info: Option<&'a crate::items::ItemInfo>,
) -> Option<&'a Tag> {
    if let Some(data) = stack.data() {
        if data.other("!minecraft:entity_data").is_some() {
            return None;
        }
        if let Some(patch) = data.other("minecraft:entity_data") {
            return Some(patch);
        }
    }
    info.and_then(|i| i.entity_data.as_ref())
}

/// `SpawnEggItem.shouldPrintOpWarning` for a player with game master
/// permission: a spawn egg carries data of an op-only entity type.
pub fn spawn_egg_op_warning(stack: &crate::items::ItemStack) -> bool {
    spawn_egg_op_warning_with(stack, None)
}

/// [`spawn_egg_op_warning`] resolving the effective `minecraft:entity_data`
/// against the item prototype `info`.
pub fn spawn_egg_op_warning_with(
    stack: &crate::items::ItemStack,
    info: Option<&crate::items::ItemInfo>,
) -> bool {
    is_spawn_egg(stack, info)
        && matches!(
            effective_entity_data(stack, info).and_then(|data| data.get("id")),
            Some(Tag::String(id)) if egg_op_only(&namespaced(&id.to_string_lossy()))
        )
}

/// `SpawnEggItem.getType`: the entity type a spawn egg spawns, the id in its
/// `minecraft:entity_data`. An egg that keeps its item's default (or carries
/// data without an id) spawns the type its item names; one that removed the
/// component (`pig_spawn_egg[!entity_data]`) spawns nothing (None), as does
/// a stack that is no spawn egg: every use of it is behind `instanceof SpawnEggItem`
/// (`Mob.checkAndHandleImportantInteractions`, the eggs' own use and dispense).
pub fn spawn_egg_type(stack: &crate::items::ItemStack) -> Option<String> {
    spawn_egg_type_with(stack, None)
}

/// [`spawn_egg_type`] resolving the effective `minecraft:entity_data` against
/// the item prototype `info`.
pub fn spawn_egg_type_with(
    stack: &crate::items::ItemStack,
    info: Option<&crate::items::ItemInfo>,
) -> Option<String> {
    if !is_spawn_egg(stack, info) {
        return None;
    }
    entity_data_type_with(stack, info)
}

/// The entity type a stack's `minecraft:entity_data` names (`TypedEntityData.type`), on
/// any item, else a spawn egg's own; None when the component was removed.
pub fn entity_data_type(stack: &crate::items::ItemStack) -> Option<String> {
    entity_data_type_with(stack, None)
}

/// [`entity_data_type`] resolving the effective `minecraft:entity_data` against
/// the item prototype `info`. When `info` is a loaded prototype that lacks
/// `minecraft:entity_data`, the item-ID suffix fallback is not resurrected.
pub fn entity_data_type_with(
    stack: &crate::items::ItemStack,
    info: Option<&crate::items::ItemInfo>,
) -> Option<String> {
    if stack
        .data()
        .is_some_and(|d| d.other("!minecraft:entity_data").is_some())
    {
        return None;
    }
    if let Some(Tag::String(id)) = effective_entity_data(stack, info).and_then(|c| c.get("id")) {
        return Some(namespaced(&id.to_string_lossy()));
    }
    if info.is_some_and(|i| i.entity_data.is_none()) {
        return None;
    }
    stack.item.strip_suffix("_spawn_egg").map(namespaced)
}

/// `TypedEntityData.getType` of a boat or minecart item: the type its
/// `minecraft:entity_data` names, None when it names none or was removed
/// (`oak_boat[!entity_data]`). An item whose prototype `info` declares no entity
/// data is the vehicle of its own id.
pub fn vehicle_item_type(
    stack: &crate::items::ItemStack,
    info: Option<&crate::items::ItemInfo>,
) -> Option<String> {
    if stack
        .data()
        .is_some_and(|d| d.other("!minecraft:entity_data").is_some())
    {
        return None;
    }
    if effective_entity_data(stack, info).is_some() {
        return entity_data_type_with(stack, info);
    }
    Some(stack.item.to_string())
}

/// An identifier with `minecraft:` added when it names no namespace, as
/// `Identifier.parse` reads `"creeper"`.
fn namespaced(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// `SpawnEggItem.useOn` on a spawner: the type it sets (`getType`, None when
/// the egg has no type and the use fails) and, for an op
/// (`PlayerList.isOp`), that entity data for `Spawner.setEntityData`; anyone
/// else sets only the type (`setEntityId`).
pub fn spawn_egg_on_spawner(
    stack: &crate::items::ItemStack,
    op: bool,
) -> Option<(String, Option<Compound>)> {
    spawn_egg_on_spawner_with(stack, None, op)
}

/// [`spawn_egg_on_spawner`] resolving the effective `minecraft:entity_data`
/// against the item prototype `info`.
pub fn spawn_egg_on_spawner_with(
    stack: &crate::items::ItemStack,
    info: Option<&crate::items::ItemInfo>,
    op: bool,
) -> Option<(String, Option<Compound>)> {
    let id = spawn_egg_type_with(stack, info)?;
    let patched = stack
        .data()
        .and_then(|d| d.other("minecraft:entity_data"))
        .is_some();
    let data = match effective_entity_data(stack, info) {
        Some(Tag::Compound(c))
            if patched || c.len() > 1 || !c.contains_key(&JavaString::from("id")) =>
        {
            Some(c)
        }
        _ => None,
    };
    Some((id, data.filter(|_| op).cloned()))
}

/// `EntityType.updateCustomEntityTag`: the `minecraft:entity_data` a spawn egg
/// puts on the mob it spawned — only when the data names the spawned type (data
/// without an `id` is the egg's own), and an op-only type's data only for an op.
pub fn spawn_egg_entity_data<'a>(
    stack: &'a crate::items::ItemStack,
    spawned: &str,
    op: bool,
) -> Option<&'a Tag> {
    spawn_egg_entity_data_with(stack, None, spawned, op)
}

/// [`spawn_egg_entity_data`] resolving the effective `minecraft:entity_data`
/// against the item prototype `info`.
pub fn spawn_egg_entity_data_with<'a>(
    stack: &'a crate::items::ItemStack,
    info: Option<&'a crate::items::ItemInfo>,
    spawned: &str,
    op: bool,
) -> Option<&'a Tag> {
    let data = effective_entity_data(stack, info)?;
    let patched = stack
        .data()
        .and_then(|d| d.other("minecraft:entity_data"))
        .is_some();
    if !patched
        && matches!(data, Tag::Compound(c) if c.len() == 1 && c.contains_key(&JavaString::from("id")))
    {
        return None;
    }
    if matches!(data.get("id"), Some(Tag::String(id)) if namespaced(&id.to_string_lossy()) != spawned)
    {
        return None;
    }
    if egg_op_only(spawned) && !op {
        return None;
    }
    Some(data)
}

/// `EntityType.appendDefaultStackConfig` for a hanging entity or armor stand an
/// item places: `Entity.applyImplicitComponents` stores the item's
/// `minecraft:custom_name` as the entity's `CustomName` and its
/// `minecraft:custom_data` as its `data`, then `updateCustomEntityTag`
/// (`TypedEntityData.loadInto`) merges the item's `minecraft:entity_data` over
/// the entity's saved tag `own` when its type is `kind`.
pub fn stack_configured_entity(stack: &crate::items::ItemStack, kind: &str, own: &Tag) -> Tag {
    stack_configured_entity_by(stack, None, kind, own, false)
}

/// [`stack_configured_entity`], `op` saying whether the user may load the
/// data of an op-only entity type (`EntityType.onlyOpCanSetNbt`).
pub fn stack_configured_entity_by(
    stack: &crate::items::ItemStack,
    info: Option<&crate::items::ItemInfo>,
    kind: &str,
    own: &Tag,
    op: bool,
) -> Tag {
    let mut tag = own.clone();
    if let Tag::Compound(map) = &mut tag {
        if let Some(name) = stack.data().and_then(|d| d.custom_name.clone()) {
            map.insert("CustomName".into(), name);
        }
        if let Some(custom) = stack.data().and_then(|d| d.other("minecraft:custom_data")) {
            map.insert("data".into(), custom.clone());
        }
    }
    match spawn_egg_entity_data_with(stack, info, kind, op) {
        Some(data) => crate::data_cmd::merged(&tag, data),
        None => tag,
    }
}

/// `Spawner.getSpawnEntityDisplayName` (`SpawnData.entity.id` of the item's
/// data, which `ItemStack.addDetailsToTooltip` reads for spawners and trial
/// spawners alike): the entity type a spawner item spawns. Vanilla reads the
/// id with `CompoundTag.read(id, EntityType.CODEC)`: an `Identifier`
/// (a bare path takes the `minecraft` namespace) that names a registered
/// entity type, normalised to `namespace:path`; anything else — a
/// non-string, an invalid identifier, an unknown type — reads as nothing
/// and the tooltip shows the generic spawner lines instead.
pub fn spawner_entity(
    stack: &crate::items::ItemStack,
    entity_type_exists: impl Fn(&str) -> bool,
) -> Option<String> {
    let (_, data) = data(stack)?;
    match data.get("SpawnData")?.get("entity")?.get("id")? {
        Tag::String(id) => {
            let normalised =
                horizon_client_core::identifier::parse_identifier(&id.to_string_lossy())?;
            entity_type_exists(&normalised).then_some(normalised)
        }
        _ => None,
    }
}

/// A part of a block entity's NBT that its item holds as a component.
#[derive(Clone, Copy)]
enum Part {
    /// The NBT key and the component hold the same value.
    Same(&'static str, &'static str),
    /// `Items` as `minecraft:container`, in a container of this many slots.
    Items(usize),
    /// `LootTable` and `LootTableSeed` as `minecraft:container_loot`.
    Loot,
    /// `is_waxed` as `minecraft:waxed`.
    Waxed,
    /// A decorated pot's `item` as `minecraft:container`.
    PotItem,
    /// Left out of the item's data, with no component.
    Drop(&'static str),
}
const NAME: Part = Part::Same("CustomName", "minecraft:custom_name");
const LOCK: Part = Part::Same("lock", "minecraft:lock");
const CONTAINER: &str = "minecraft:container";

/// Each type's `removeComponentsFromTag`, `collectImplicitComponents` and
/// `applyImplicitComponents`.
fn parts(id: &str) -> &'static [Part] {
    match id {
        "minecraft:chest"
        | "minecraft:trapped_chest"
        | "minecraft:barrel"
        | "minecraft:shulker_box" => &[NAME, LOCK, Part::Items(27), Part::Loot],
        "minecraft:dispenser" | "minecraft:dropper" | "minecraft:crafter" => {
            &[NAME, LOCK, Part::Items(9), Part::Loot]
        }
        "minecraft:hopper" => &[NAME, LOCK, Part::Items(5), Part::Loot],
        "minecraft:furnace" | "minecraft:smoker" | "minecraft:blast_furnace" => {
            &[NAME, LOCK, Part::Items(3)]
        }
        "minecraft:brewing_stand" => &[NAME, LOCK, Part::Items(5)],
        "minecraft:beacon" => &[NAME, LOCK],
        "minecraft:enchanting_table" => &[NAME],
        "minecraft:command_block" => &[NAME, Part::Drop("conditionMet"), Part::Drop("powered")],
        "minecraft:campfire" => &[Part::Items(4)],
        "minecraft:chiseled_bookshelf" => &[Part::Items(6)],
        "minecraft:shelf" => &[Part::Items(3)],
        "minecraft:beehive" => &[Part::Same("bees", "minecraft:bees")],
        "minecraft:banner" => &[Part::Same("patterns", "minecraft:banner_patterns"), NAME],
        "minecraft:decorated_pot" => &[
            Part::Same("sherds", "minecraft:pot_decorations"),
            Part::PotItem,
        ],
        "minecraft:sign" | "minecraft:hanging_sign" => &[
            Part::Same("front_text", "minecraft:sign_text_front"),
            Part::Same("back_text", "minecraft:sign_text_back"),
            Part::Waxed,
        ],
        "minecraft:skull" => &[
            Part::Same("profile", "minecraft:profile"),
            Part::Same("note_block_sound", "minecraft:note_block_sound"),
            Part::Same("custom_name", "minecraft:custom_name"),
        ],
        _ => &[],
    }
}

/// The same keys in `parts` are read by `BaseContainerBlockEntity.loadAdditional`
/// and `BeaconBlockEntity.loadAdditional` (both), `BannerBlockEntity.loadAdditional`,
/// `EnchantingTableBlockEntity.loadAdditional` and `BaseCommandBlock.load` (name
/// only). `SkullBlockEntity.loadAdditional` reads lowercase `custom_name` instead.
pub fn filter_name_and_lock(id: &str, tag: &mut Tag) {
    let Tag::Compound(fields) = tag else { return };
    for key in ["CustomName", "lock"] {
        if !parts(id)
            .iter()
            .any(|part| matches!(part, Part::Same(k, _) if *k == key))
        {
            fields.remove(&JavaString::from(key));
        }
    }
}

/// The component a part reads, and what it holds for `tag` (None: unset).
fn collect(part: Part, tag: &Tag) -> Option<(&'static str, Option<Tag>)> {
    Some(match part {
        // BaseContainerBlockEntity only adds its lock when it is locked.
        Part::Same(key, "minecraft:lock") => {
            let lock = tag
                .get(key)
                .filter(|tag| matches!(tag, Tag::Compound(fields) if !fields.is_empty()))?;
            ("minecraft:lock", Some(lock.clone()))
        }
        Part::Same(key, component) => (
            component,
            tag.get(key).cloned().or_else(|| unset(component)),
        ),
        Part::Items(_) => {
            let slots = match tag.get("Items") {
                Some(Tag::List(items)) => items.iter().filter_map(slot_entry).collect(),
                _ => Vec::new(),
            };
            (CONTAINER, Some(Tag::List(slots)))
        }
        Part::Loot => {
            let loot = PendingContainerLoot::from_tag(tag).map(|loot| {
                let seed = loot.seed.map(|seed| ("seed", seed));
                Tag::compound([("loot_table", loot.table)].into_iter().chain(seed))
            });
            ("minecraft:container_loot", loot)
        }
        Part::Waxed => (
            "minecraft:waxed",
            crate::entity_nbt::flag(tag, "is_waxed").then(|| Tag::Compound(Compound::new())),
        ),
        Part::PotItem => {
            let slots = match tag.get("item") {
                Some(Tag::Compound(item)) => Some(container_slot(0, item.clone())),
                _ => None,
            };
            (CONTAINER, Some(Tag::List(slots.into_iter().collect())))
        }
        Part::Drop(_) => return None,
    })
}

/// What a type that always collects `component` gives when its NBT leaves the
/// value out (its empty value, which the NBT omits).
fn unset(component: &str) -> Option<Tag> {
    Some(match component {
        "minecraft:bees" | "minecraft:banner_patterns" => Tag::List(Vec::new()),
        "minecraft:pot_decorations" => Tag::Compound(Compound::new()),
        "minecraft:sign_text_front" | "minecraft:sign_text_back" => {
            block_entity_nbt::sign_side(None)
        }
        _ => return None,
    })
}

/// An `Items` entry as a `minecraft:container` slot.
fn slot_entry(entry: &Tag) -> Option<Tag> {
    let Tag::Compound(entry) = entry else {
        return None;
    };
    let mut item = entry.clone();
    let slot = match item.remove(&JavaString::from("Slot"))? {
        Tag::Byte(s) => i32::from(s),
        _ => return None,
    };
    Some(container_slot(slot, item))
}

/// An `ItemContainerContents` slot: `ItemStackTemplate` leaves out a count of 1.
fn container_slot(slot: i32, mut item: Compound) -> Tag {
    if item.get(&JavaString::from("count")) == Some(&Tag::Int(1)) {
        item.remove(&JavaString::from("count"));
    }
    Tag::compound([("slot", Tag::Int(slot)), ("item", Tag::Compound(item))])
}

/// The value of `component` on the clone item of a type that collects it: a
/// picked item leaves it out of its patch, and a placed item without it in its
/// patch gives it to the block entity.
fn item_default(component: &str) -> Option<Tag> {
    Some(match component {
        CONTAINER | "minecraft:bees" | "minecraft:banner_patterns" => Tag::List(Vec::new()),
        "minecraft:pot_decorations" => {
            let brick = || Tag::compound([("id", Tag::String("minecraft:brick".into()))]);
            Tag::compound([
                ("back", brick()),
                ("front", brick()),
                ("left", brick()),
                ("right", brick()),
            ])
        }
        "minecraft:sign_text_front" | "minecraft:sign_text_back" => {
            block_entity_nbt::sign_side(None)
        }
        _ => return None,
    })
}

const SIGN_TEXT: [&str; 2] = ["minecraft:sign_text_front", "minecraft:sign_text_back"];

const METADATA: [&str; 6] = ["id", "x", "y", "z", "keepPacked", "components"];

/// `saveCustomOnly`: the saved NBT without its id, position and components.
fn custom_only(saved: &Tag) -> Compound {
    match saved {
        Tag::Compound(c) => c
            .iter()
            .filter(|(k, _)| !METADATA.contains(&k.to_string_lossy().as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        _ => Compound::new(),
    }
}

/// `BlockEntity.collectComponents`: explicit components plus the type's implicit components.
/// Unlike Ctrl + Pick Block, this does not carry the remaining block entity NBT.
pub fn collected_components(saved: &Tag) -> Compound {
    let id = block_entity_nbt::id(saved).unwrap_or_default();
    let mut collected = match saved.get("components") {
        Some(Tag::Compound(c)) => c.clone(),
        _ => Compound::new(),
    };
    for part in parts(&id) {
        if let Some((component, value)) = collect(*part, saved) {
            match value {
                Some(v) => collected.insert(component.into(), v),
                None => collected.remove(&JavaString::from(component)),
            };
        }
    }
    collected
}

/// `addBlockDataToItem`: the component patch Ctrl + Pick Block gives the clone
/// item of the block entity saved as `saved` (a full, canonical compound).
pub fn pick(saved: &Tag) -> Compound {
    let id = block_entity_nbt::id(saved).unwrap_or_default();
    let mut patch = Compound::new();
    // BlockItem.setBlockEntityData after removeComponentsFromTag.
    let mut data = custom_only(saved);
    for part in parts(&id) {
        let key = match *part {
            Part::Same(key, _) | Part::Drop(key) => key,
            Part::Items(_) => "Items",
            Part::Loot => {
                PendingContainerLoot::clear_tags(&mut data);
                continue;
            }
            Part::Waxed => "is_waxed",
            Part::PotItem => "item",
        };
        data.remove(&JavaString::from(key));
    }
    if !data.is_empty() {
        data.insert("id".into(), Tag::String(id.as_str().into()));
        patch.insert(BLOCK_ENTITY_DATA.into(), Tag::Compound(data));
    }
    // ItemStack.applyComponents(collectComponents()): the block entity's own
    // components, then the implicit ones; a value equal to the item's own is
    // no change.
    for (component, value) in collected_components(saved) {
        if item_default(&component.to_string_lossy()).as_ref() == Some(&value) {
            patch.remove(&component);
        } else {
            patch.insert(component, value);
        }
    }
    patch
}

/// The block entity saved as `saved` after an item with component patch
/// `components` is placed as it: `BlockItem.updateCustomBlockEntityTag` (the
/// item's data of the same type, op-only types only when `game_master`, the
/// player can use game master blocks), then `applyComponentsFromItemStack`.
pub fn place(saved: &Tag, components: &Compound, game_master: bool) -> Tag {
    let Some(id) = block_entity_nbt::id(saved) else {
        return saved.clone();
    };
    let Tag::Compound(mut tag) = saved.clone() else {
        return saved.clone();
    };
    // TypedEntityData.loadInto: saveCustomOnly, merge, loadCustomOnly when changed.
    if let Some(Tag::Compound(data)) = components.get(&JavaString::from(BLOCK_ENTITY_DATA))
        && data
            .get(&JavaString::from("id"))
            .is_some_and(|t| matches!(t, Tag::String(s) if s.to_string_lossy() == id))
        && (game_master || !OP_ONLY.contains(&id.as_str()))
    {
        let custom = custom_only(saved);
        let mut merged = custom.clone();
        let mut data = data.clone();
        data.remove(&JavaString::from("id"));
        crate::data_cmd::merge_compound(&mut merged, &data);
        if merged != custom {
            for key in METADATA {
                if let Some(v) = tag.get(&JavaString::from(key)) {
                    merged.insert(key.into(), v.clone());
                }
            }
            let merged = Tag::Compound(merged);
            // A native mod's live entity supplies its own canonical id and
            // schema. Keep the merged opaque payload for that type, while
            // retaining vanilla's load/save validation for minecraft types.
            let loaded =
                canonical(&merged).or_else(|| (!id.starts_with("minecraft:")).then_some(merged));
            if let Some(Tag::Compound(loaded)) = loaded {
                tag = loaded;
            }
        }
    }
    // applyImplicitComponents, then the rest of the patch as the block
    // entity's own components.
    let mut read = vec![BLOCK_ENTITY_DATA, "minecraft:block_state"];
    // The item's components: its patch over its own defaults.
    let get = |c: &str| match components.get(&JavaString::from(c)) {
        Some(v) => Some(v.clone()),
        None if components.contains_key(&JavaString::from(format!("!{c}").as_str())) => None,
        None => item_default(c),
    };
    let mut beside_items = false;
    let mut set = |key: &str, value: Option<Tag>| match value {
        Some(v) => tag.insert(key.into(), v),
        None => tag.remove(&JavaString::from(key)),
    };
    for part in parts(&id) {
        match *part {
            Part::Same(key, component) => {
                read.push(component);
                // SignBlockEntity.applyImplicitComponents defaults to empty text.
                // Take the freshly created side, before block_entity_data was
                // merged, so content signs retain their declared colour and glow.
                let value = if SIGN_TEXT.contains(&component)
                    && !components.contains_key(&JavaString::from(component))
                    && !components.contains_key(&JavaString::from(format!("!{component}").as_str()))
                {
                    saved.get(key).cloned().or_else(|| item_default(component))
                } else {
                    get(component)
                };
                set(key, value);
            }
            Part::Items(size) => {
                read.push(CONTAINER);
                let items = container_slots(get(CONTAINER).as_ref())
                    .filter(|(slot, _)| (*slot as usize) < size)
                    .map(|(slot, mut item)| {
                        item.insert("Slot".into(), Tag::Byte(slot as i8));
                        Tag::Compound(item)
                    })
                    .collect();
                set("Items", Some(Tag::List(items)));
            }
            Part::Loot => {
                read.push("minecraft:container_loot");
                if let Some(loot) = get("minecraft:container_loot") {
                    set("LootTable", loot.get("loot_table").cloned());
                    set("LootTableSeed", loot.get("seed").cloned());
                    // The placed container has both, and its items must still be read.
                    beside_items = container_slots(get(CONTAINER).as_ref()).next().is_some();
                }
            }
            Part::Waxed => {
                read.push("minecraft:waxed");
                set(
                    "is_waxed",
                    Some(Tag::Byte(i8::from(get("minecraft:waxed").is_some()))),
                );
            }
            Part::PotItem => {
                read.push(CONTAINER);
                let first = container_slots(get(CONTAINER).as_ref()).find(|(slot, _)| *slot == 0);
                set("item", first.map(|(_, item)| Tag::Compound(item)));
            }
            Part::Drop(_) => {}
        }
    }
    if beside_items && let Some(loot) = PendingContainerLoot::from_tag(&Tag::Compound(tag.clone()))
    {
        PendingContainerLoot::clear_tags(&mut tag);
        loot.write_beside_items(&mut tag);
    }
    let own: Compound = components
        .iter()
        .filter(|(k, _)| {
            let k = k.to_string_lossy();
            !k.starts_with('!') && !read.contains(&k.as_str())
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    tag.insert("components".into(), Tag::Compound(own));
    let tag = Tag::Compound(tag);
    canonical(&tag).unwrap_or(tag)
}

/// The slots of a `minecraft:container` component.
fn container_slots(container: Option<&Tag>) -> impl Iterator<Item = (i32, Compound)> + '_ {
    let list = match container {
        Some(Tag::List(list)) => list.as_slice(),
        _ => &[],
    };
    list.iter().filter_map(|entry| {
        let slot = match entry.get("slot")? {
            Tag::Int(s) => *s,
            _ => return None,
        };
        match entry.get("item")? {
            Tag::Compound(item) => Some((slot, item.clone())),
            _ => None,
        }
    })
}

// Public component NBT carries slot values. The source stack still has the
// typed children, including their identities and identities nested below them.
pub fn preserve_placed_contents(
    stack: &crate::items::ItemStack,
    slots: &mut [Option<crate::items::ItemStack>],
) {
    let Some(data) = stack.data() else { return };
    for (slot, source) in &data.container {
        if let Some(Some(target)) = slots.get_mut(usize::from(*slot))
            && *target == *source
        {
            *target = source.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snbt(text: &str) -> Tag {
        horizon_core::nbt::parse_snbt(text).expect("snbt").0
    }
    fn saved(text: &str) -> Tag {
        canonical(&snbt(text)).expect("known type")
    }
    fn canon(patch: &Compound) -> String {
        crate::item_data::canon_tag(&Tag::Compound(patch.clone()))
    }

    #[test]
    fn a_native_entity_item_merges_opaque_data_without_replacing_its_identity() {
        let fresh = snbt(
            "{id:\"example:heater\",x:4,y:65,z:8,fuel:1,\
             nested:{retained:17,changed:0},components:{}}",
        );
        let Tag::Compound(patch) = snbt(
            "{\"minecraft:block_entity_data\":{id:\"example:heater\",\
             x:99,y:99,z:99,fuel:923,nested:{changed:5},opaque:[B;1,-2,3]}}",
        ) else {
            unreachable!()
        };
        let placed = place(&fresh, &patch, false);
        assert_eq!(
            placed,
            snbt(
                "{id:\"example:heater\",x:4,y:65,z:8,fuel:923,\
                 nested:{retained:17,changed:5},opaque:[B;1,-2,3],components:{}}"
            )
        );
        let Tag::Compound(other_type) =
            snbt("{\"minecraft:block_entity_data\":{id:\"example:other\",fuel:888}}")
        else {
            unreachable!()
        };
        assert_eq!(place(&fresh, &other_type, false), fresh);
        assert_eq!(place(&fresh, &pick(&placed), false), placed);
    }

    #[test]
    fn a_filled_named_chest_gives_its_items_and_name_as_components() {
        let chest = saved(
            "{id:\"minecraft:chest\",x:1,y:2,z:3,CustomName:\"Loot\",\
             Items:[{Slot:4b,id:\"minecraft:stone\",count:5}],\
             components:{\"minecraft:custom_data\":{a:1b}}}",
        );
        let patch = pick(&chest);
        assert_eq!(
            canon(&patch),
            crate::item_data::canon_tag(&snbt(
                "{\"minecraft:container\":[{slot:4,item:{id:\"minecraft:stone\",count:5}}],\
                 \"minecraft:custom_name\":\"Loot\",\"minecraft:custom_data\":{a:1b}}"
            ))
        );
        // Placing it back gives the same chest.
        let empty = saved("{id:\"minecraft:chest\",x:1,y:2,z:3}");
        assert_eq!(place(&empty, &patch, false), chest);
        // An empty chest has nothing to carry.
        assert!(pick(&empty).is_empty());
    }

    #[test]
    fn a_chest_pick_uses_the_live_lock_or_the_explicit_component() {
        let chest = saved(
            r#"{id:"minecraft:chest",x:1,y:2,z:3,components:{"minecraft:lock":{items:"minecraft:stick"}}}"#,
        );
        let explicit = snbt(r#"{items:"minecraft:stick"}"#);
        let live = snbt(r#"{items:"minecraft:gold_ingot"}"#);
        for (field, expected) in [
            (None, &explicit),
            (Some(Tag::Compound(Compound::new())), &explicit),
            (Some(live.clone()), &live),
        ] {
            let Tag::Compound(mut fields) = chest.clone() else {
                unreachable!()
            };
            if let Some(value) = field {
                fields.insert("lock".into(), value);
            }
            let patch = pick(&Tag::Compound(fields));
            assert_eq!(patch.get(&"minecraft:lock".into()), Some(expected));
            assert!(!patch.contains_key(&BLOCK_ENTITY_DATA.into()));
        }
    }

    #[test]
    fn placing_a_comparator_or_pot_keeps_its_explicit_custom_data() {
        let input = snbt(r#"{"minecraft:custom_data":{a:1b}}"#);
        let Tag::Compound(patch) = &input else {
            unreachable!()
        };
        for id in ["comparator", "decorated_pot"] {
            let fresh = saved(&format!(r#"{{id:"minecraft:{id}",x:1,y:2,z:3}}"#));
            let placed = place(&fresh, patch, false);
            assert_eq!(placed.get("components"), Some(&input), "{id}");
        }
    }

    #[test]
    fn a_command_block_keeps_its_command_in_block_entity_data() {
        let block = saved(
            "{id:\"minecraft:command_block\",x:0,y:0,z:0,Command:\"say hi\",auto:1b,powered:1b}",
        );
        let patch = pick(&block);
        let data = patch
            .get(&JavaString::from(BLOCK_ENTITY_DATA))
            .expect("data");
        assert_eq!(data.get("Command"), Some(&Tag::String("say hi".into())));
        assert_eq!(data.get("powered"), None);
        assert_eq!(
            data.get("id"),
            Some(&Tag::String("minecraft:command_block".into()))
        );
        // Only a player who can use game master blocks places it.
        let fresh = saved("{id:\"minecraft:command_block\",x:0,y:0,z:0}");
        assert_eq!(place(&fresh, &patch, false), fresh);
        assert_eq!(
            place(&fresh, &patch, true).get("Command"),
            Some(&Tag::String("say hi".into()))
        );
        // Data of another type is ignored.
        let chest = saved("{id:\"minecraft:chest\",x:0,y:0,z:0}");
        assert_eq!(place(&chest, &patch, true), chest);
    }

    #[test]
    #[ignore = "daily"]
    fn a_mod_block_entity_rides_its_item() {
        // The declared types are frozen once per process: install them in a fresh one.
        const CHILD: &str = "HORIZON_TEST_MOD_BLOCK_ENTITY_ITEM";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "block_entity_item::tests::a_mod_block_entity_rides_its_item",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "test=block_entity_item::tests::a_mod_block_entity_rides_its_item exit_code={:?} category=fixture-child-failed",
                output.status.code()
            );
            return;
        }
        use crate::block_entity_types::{self, BlockEntityTypes};
        block_entity_types::install(BlockEntityTypes::new(
            [
                ("example:crate".into(), "example:crate".into()),
                ("example:tank".into(), "example:tank".into()),
            ]
            .into(),
            vec!["example:crate".into(), "example:tank".into()],
        ))
        .unwrap();
        // A named crate: its custom name is its own component patch.
        let tank = saved(
            "{id:\"example:crate\",x:3,y:4,z:5,Fluid:\"minecraft:water\",Amount:2000,\
             components:{\"minecraft:custom_name\":\"Box\"}}",
        );
        let patch = pick(&tank);
        let data = patch
            .get(&JavaString::from(BLOCK_ENTITY_DATA))
            .expect("data");
        assert_eq!(data.get("Amount"), Some(&Tag::Int(2000)));
        assert_eq!(data.get("id"), Some(&Tag::String("example:crate".into())));
        // `saveCustomOnly`: no position and no components in the data; the
        // patch goes to the item's own components (`collectComponents`).
        assert_eq!(data.get("x"), None);
        assert_eq!(data.get("components"), None);
        assert_eq!(
            patch.get(&JavaString::from("minecraft:custom_name")),
            Some(&Tag::String("Box".into()))
        );
        let fresh = saved("{id:\"example:crate\",x:9,y:9,z:9}");
        let placed = place(&fresh, &patch, false);
        assert_eq!(placed.get("Amount"), Some(&Tag::Int(2000)));
        assert_eq!(placed.get("x"), Some(&Tag::Int(9)));
        // The item's name becomes the block entity's own component again.
        assert_eq!(
            placed
                .get("components")
                .and_then(|c| c.get("minecraft:custom_name")),
            Some(&Tag::String("Box".into()))
        );
        // An item without a patch places no empty one, as a chunk saves it.
        let mut bare = patch.clone();
        bare.remove(&JavaString::from("minecraft:custom_name"));
        assert_eq!(place(&fresh, &bare, false).get("components"), None);
        // Another type's data is ignored.
        let other = saved("{id:\"example:tank\",x:9,y:9,z:9}");
        assert_eq!(place(&other, &patch, false).get("Amount"), None);
        // An undeclared type has no saved form.
        assert_eq!(canonical(&snbt("{id:\"example:nope\",x:0,y:0,z:0}")), None);
    }

    /// #20722: `SpawnEggItem.getType` reads the egg's `entity_data`, not its
    /// item id.
    #[test]
    fn a_spawn_egg_spawns_the_type_of_its_entity_data() {
        let egg = |components: Option<&str>| {
            let mut stack = crate::items::ItemStack::new("minecraft:pig_spawn_egg", 1);
            if let Some(text) = components {
                (stack.damage, stack.extra) =
                    crate::item_data::decode_components(Some(&snbt(text)));
            }
            stack
        };
        let creeper = Some("minecraft:creeper".to_owned());
        assert_eq!(spawn_egg_type(&egg(None)), Some("minecraft:pig".into()));
        assert_eq!(
            spawn_egg_type(&egg(Some(
                "{\"minecraft:entity_data\":{id:\"minecraft:creeper\"}}"
            ))),
            creeper
        );
        assert_eq!(
            spawn_egg_type(&egg(Some("{\"minecraft:entity_data\":{id:\"creeper\"}}"))),
            creeper
        );
        // `pig_spawn_egg[!entity_data]`: no type, so no mob and no spawner change.
        let removed = egg(Some("{\"!minecraft:entity_data\":{}}"));
        assert_eq!(spawn_egg_type(&removed), None);
        assert_eq!(spawn_egg_on_spawner(&removed, true), None);
        assert_eq!(
            spawn_egg_type(&crate::items::ItemStack::new("minecraft:stick", 1)),
            None
        );
        // A stick that carries a pig's `entity_data` is no spawn egg: it spawns nothing and
        // breeds no piglet, though its component still names the pig.
        let mut stick = crate::items::ItemStack::new("minecraft:stick", 1);
        (stick.damage, stick.extra) = crate::item_data::decode_components(Some(&snbt(
            "{\"minecraft:entity_data\":{id:\"minecraft:pig\"}}",
        )));
        assert_eq!(spawn_egg_type(&stick), None);
        assert!(!crate::mobs::finalize::spawn_egg_is_for(
            &stick,
            "minecraft:pig"
        ));
        assert_eq!(entity_data_type(&stick), Some("minecraft:pig".into()));
    }

    /// #28183: a boat or minecart item is the vehicle its `entity_data` names, the
    /// one of its own id when its prototype declares none, and none once removed.
    #[test]
    fn a_vehicle_item_is_the_type_its_entity_data_names() {
        let vanilla = crate::items::ItemInfo {
            entity_data: Some(snbt("{id:\"minecraft:oak_boat\"}")),
            ..Default::default()
        };
        let undeclared = crate::items::ItemInfo::default();
        for info in [Some(&vanilla), Some(&undeclared), None] {
            for (components, expected) in [
                ("{}", Some("minecraft:oak_boat")),
                (
                    "{\"minecraft:entity_data\":{id:\"minecraft:cherry_boat\"}}",
                    Some("minecraft:cherry_boat"),
                ),
                (
                    "{\"minecraft:entity_data\":{id:\"cherry_boat\"}}",
                    Some("minecraft:cherry_boat"),
                ),
                ("{\"!minecraft:entity_data\":{}}", None),
                // No type to name: a save edited by hand.
                ("{\"minecraft:entity_data\":{NoGravity:1b}}", None),
            ] {
                let mut boat = crate::items::ItemStack::new("minecraft:oak_boat", 1);
                (boat.damage, boat.extra) =
                    crate::item_data::decode_components(Some(&snbt(components)));
                assert_eq!(
                    vehicle_item_type(&boat, info).as_deref(),
                    expected,
                    "{components}"
                );
            }
        }
    }

    #[test]
    fn a_spawn_egg_sets_its_data_type_and_an_ops_data() {
        let egg = |entity_data: Option<&str>| {
            let mut stack = crate::items::ItemStack::new("minecraft:zombie_spawn_egg", 1);
            if let Some(text) = entity_data {
                let components = snbt(&format!("{{\"minecraft:entity_data\":{text}}}"));
                (stack.damage, stack.extra) =
                    crate::item_data::decode_components(Some(&components));
            }
            stack
        };
        // A plain egg: its own type, no data, op or not.
        assert_eq!(
            spawn_egg_on_spawner(&egg(None), true),
            Some(("minecraft:zombie".into(), None))
        );
        // Entity data: its type for anyone (getType), its data only for an op.
        let custom = egg(Some("{id:\"minecraft:skeleton\",CustomName:\"Guard\"}"));
        let (id, data) = spawn_egg_on_spawner(&custom, false).unwrap();
        assert_eq!((id.as_str(), data), ("minecraft:skeleton", None));
        let (id, data) = spawn_egg_on_spawner(&custom, true).unwrap();
        assert_eq!(id, "minecraft:skeleton");
        let data = data.expect("an op's egg carries its data");
        assert_eq!(
            data.get(&JavaString::from("CustomName")),
            Some(&Tag::String("Guard".into()))
        );
    }

    #[test]
    fn a_plain_stack_configures_the_placed_entity_from_its_prototype() {
        let stack = crate::items::ItemStack::new("minecraft:armor_stand", 1);
        let info = crate::items::ItemInfo {
            entity_data: Some(snbt(r#"{id:"minecraft:armor_stand",ShowArms:1b}"#)),
            ..Default::default()
        };
        let own = snbt("{ShowArms:0b}");
        let placed =
            stack_configured_entity_by(&stack, Some(&info), "minecraft:armor_stand", &own, false);
        assert_eq!(placed.get("ShowArms"), Some(&Tag::Byte(1)));
    }

    #[test]
    fn a_placed_entity_takes_the_items_custom_data_and_matching_entity_data() {
        let item = |components: &str| {
            let components = snbt(components);
            let (damage, extra) = crate::item_data::decode_components(Some(&components));
            crate::items::ItemStack {
                damage,
                extra,
                ..crate::items::ItemStack::new("minecraft:armor_stand", 1)
            }
        };
        let own = snbt("{CustomName:\"Named\",ShowArms:0b}");
        let stack = item(
            "{\"minecraft:custom_data\":{k:1b},\"minecraft:entity_data\":{id:\"minecraft:armor_stand\",ShowArms:1b}}",
        );
        let tag = stack_configured_entity(&stack, "minecraft:armor_stand", &own);
        assert_eq!(tag.get("ShowArms"), Some(&Tag::Byte(1)));
        assert_eq!(tag.get("CustomName"), Some(&Tag::String("Named".into())));
        assert_eq!(
            tag.get("data").and_then(|d| d.get("k")),
            Some(&Tag::Byte(1))
        );
        // Data of another type is not loaded; the custom data still is.
        let tag = stack_configured_entity(&stack, "minecraft:item_frame", &own);
        assert_eq!(tag.get("ShowArms"), Some(&Tag::Byte(0)));
        assert!(tag.get("data").is_some());
    }

    #[test]
    fn a_spawn_egg_data_needs_its_own_type_and_an_op_for_an_op_only_one() {
        let egg = |entity_data: &str| {
            let components = snbt(&format!("{{\"minecraft:entity_data\":{entity_data}}}"));
            let (damage, extra) = crate::item_data::decode_components(Some(&components));
            crate::items::ItemStack {
                damage,
                extra,
                ..crate::items::ItemStack::new("minecraft:zombie_spawn_egg", 1)
            }
        };
        // `entity_data` without an id names the egg's own type: applied for anyone.
        let own = egg("{NoAI:1b}");
        assert_eq!(
            spawn_egg_entity_data(&own, "minecraft:zombie", false)
                .and_then(|data| data.get("NoAI")),
            Some(&Tag::Byte(1))
        );
        // `entity_data.id` names another type: the spawned type keeps no data.
        let other = egg("{id:\"minecraft:pig\",NoAI:1b}");
        assert_eq!(
            spawn_egg_entity_data(&other, "minecraft:zombie", false),
            None
        );
        // An op-only type's data needs an op.
        assert_eq!(
            spawn_egg_entity_data(&own, "minecraft:falling_block", false),
            None
        );
        assert!(spawn_egg_entity_data(&own, "minecraft:falling_block", true).is_some());
    }

    #[test]
    fn spawn_egg_effective_entity_data_inherits_prototype_and_honors_removal() {
        let mut proto = crate::items::ItemInfo {
            id: "minecraft:pig_spawn_egg".into(),
            components: vec![
                "minecraft:max_stack_size".into(),
                "minecraft:entity_data".into(),
            ],
            entity_data: Some(snbt("{id:\"bird:vulture\",NoAI:1b}")),
            ..Default::default()
        };
        let plain = crate::items::ItemStack::new("minecraft:pig_spawn_egg", 1);
        // Inherits type and (for op) custom payload from item prototype.
        assert_eq!(
            spawn_egg_type_with(&plain, Some(&proto)),
            Some("bird:vulture".into())
        );
        let (id, data) = spawn_egg_on_spawner_with(&plain, Some(&proto), false).unwrap();
        assert_eq!((id.as_str(), data), ("bird:vulture", None));
        let (id, data) = spawn_egg_on_spawner_with(&plain, Some(&proto), true).unwrap();
        assert_eq!(id, "bird:vulture");
        assert_eq!(
            data.unwrap().get(&JavaString::from("NoAI")),
            Some(&Tag::Byte(1))
        );
        // Stack patch wins over prototype.
        let mut patched = plain.clone();
        (patched.damage, patched.extra) = crate::item_data::decode_components(Some(&snbt(
            "{\"minecraft:entity_data\":{id:\"minecraft:creeper\"}}",
        )));
        assert_eq!(
            spawn_egg_type_with(&patched, Some(&proto)),
            Some("minecraft:creeper".into())
        );
        // Explicit removal returns None (never resurrects prototype or item-ID fallback).
        let mut removed = plain.clone();
        (removed.damage, removed.extra) =
            crate::item_data::decode_components(Some(&snbt("{\"!minecraft:entity_data\":{}}")));
        assert_eq!(spawn_egg_type_with(&removed, Some(&proto)), None);
        assert_eq!(
            spawn_egg_on_spawner_with(&removed, Some(&proto), true),
            None
        );
        // Tooltip uses the same effective `entity_data` (prototype inheritance + removal).
        let lang =
            |k: &str| (k == "item.spawn_egg.peaceful").then(|| "Disabled in Peaceful".into());
        let disallow_vulture = |id: &str| id != "bird:vulture";
        let display = crate::item_tooltip::tooltip_display(&plain, None);
        assert_eq!(
            crate::item_tooltip::spawn_egg_peaceful_line(
                &plain,
                Some(&proto),
                true,
                &display,
                &disallow_vulture,
                &lang,
            )
            .as_deref(),
            Some("Disabled in Peaceful")
        );
        assert_eq!(
            crate::item_tooltip::spawn_egg_peaceful_line(
                &removed,
                Some(&proto),
                true,
                &crate::item_tooltip::tooltip_display(&removed, None),
                &disallow_vulture,
                &lang,
            ),
            None
        );
        // Loaded prototype lacking `minecraft:entity_data` does not resurrect item-ID fallback.
        proto.entity_data = None;
        proto.components.retain(|c| c != "minecraft:entity_data");
        assert_eq!(spawn_egg_type_with(&plain, Some(&proto)), None);
        proto.components.clear();
        assert_eq!(spawn_egg_type_with(&plain, Some(&proto)), None);
        assert_eq!(
            spawn_egg_type_with(&plain, None).as_deref(),
            Some("minecraft:pig")
        );
    }

    #[test]
    fn item_data_names_its_spawn_and_op_only_types() {
        let item = |text: &str| {
            let components = snbt(&format!("{{\"minecraft:block_entity_data\":{text}}}"));
            let (damage, extra) = crate::item_data::decode_components(Some(&components));
            crate::items::ItemStack {
                damage,
                extra,
                ..crate::items::ItemStack::new("minecraft:spawner", 1)
            }
        };
        let spawner =
            item("{id:\"minecraft:mob_spawner\",SpawnData:{entity:{id:\"minecraft:zombie\"}}}");
        let zombie = |id: &str| id == "minecraft:zombie";
        assert_eq!(
            spawner_entity(&spawner, zombie).as_deref(),
            Some("minecraft:zombie")
        );
        assert!(op_warning(&spawner));
        let chest = item("{id:\"minecraft:chest\",LootTable:\"x\"}");
        assert_eq!(spawner_entity(&chest, zombie), None);
        assert!(!op_warning(&chest));
        // `EntityType.CODEC`: a bare path takes the `minecraft` namespace
        // and reads as that type, while an unknown or ill-formed id reads
        // as nothing (the generic spawner lines).
        let bare = item("{id:\"minecraft:mob_spawner\",SpawnData:{entity:{id:\"zombie\"}}}");
        assert_eq!(
            spawner_entity(&bare, zombie).as_deref(),
            Some("minecraft:zombie")
        );
        let unknown = item(
            "{id:\"minecraft:mob_spawner\",SpawnData:{entity:{id:\"minecraft:no_such_mob\"}}}",
        );
        assert_eq!(spawner_entity(&unknown, zombie), None);
        let ill_formed = item("{id:\"minecraft:mob_spawner\",SpawnData:{entity:{id:\"Zombie!\"}}}");
        assert_eq!(spawner_entity(&ill_formed, zombie), None);
        let custom =
            item("{id:\"minecraft:mob_spawner\",SpawnData:{entity:{id:\"example:custom_mob\"}}}");
        assert_eq!(
            spawner_entity(&custom, |id| id == "example:custom_mob").as_deref(),
            Some("example:custom_mob")
        );
    }

    /// `JukeboxBlock.setPlacedBy` looks for a `RecordItem` in the placed
    /// item's block entity data, whatever the type it names: only that key
    /// turns the box's `has_record` on.
    #[test]
    fn a_jukebox_item_with_a_record_in_its_data_says_so() {
        let jukebox = |text: &str| {
            let components = snbt(&format!("{{\"minecraft:block_entity_data\":{text}}}"));
            let (damage, extra) = crate::item_data::decode_components(Some(&components));
            crate::items::ItemStack {
                damage,
                extra,
                ..crate::items::ItemStack::new("minecraft:jukebox", 1)
            }
        };
        // A plain jukebox, and one whose data is only the type id: no record.
        assert!(!carries_record(&crate::items::ItemStack::new(
            "minecraft:jukebox",
            1
        )));
        assert!(!carries_record(&jukebox("{id:\"minecraft:jukebox\"}")));
        assert!(!carries_record(&jukebox(
            "{id:\"minecraft:jukebox\",Items:[{Slot:0b,id:\"minecraft:stone\",count:1}]}"
        )));
        // Creative's Ctrl + Pick Block on a jukebox holding a disc.
        assert!(carries_record(&jukebox(
            "{id:\"minecraft:jukebox\",RecordItem:{id:\"minecraft:music_disc_cat\",count:1}}"
        )));
        // The key alone counts: `TypedEntityData.contains` never checks the
        // type, and the state it sets is the one the block is placed as.
        assert!(carries_record(&jukebox(
            "{id:\"minecraft:chest\",RecordItem:{id:\"minecraft:music_disc_cat\",count:1}}"
        )));
    }

    #[test]
    fn a_written_sign_gives_its_text_and_wax() {
        let sign = saved(
            "{id:\"minecraft:sign\",x:0,y:0,z:0,is_waxed:1b,\
             front_text:{messages:[\"a\",\"b\",\"\",\"\"]}}",
        );
        let patch = pick(&sign);
        let keys: Vec<String> = patch.keys().map(|k| k.to_string_lossy()).collect();
        assert_eq!(keys, ["minecraft:sign_text_front", "minecraft:waxed"]);
        let fresh = saved("{id:\"minecraft:sign\",x:0,y:0,z:0}");
        assert_eq!(place(&fresh, &patch, false), sign);
    }

    /// A loot block predicate's `components` map reads a chest's collected
    /// components: its container and custom name.
    #[test]
    fn a_loot_block_predicate_reads_a_chests_collected_components() {
        use crate::items::Items;
        use horizon_world::chunk::BlockProperties;
        use horizon_world::loot::{LootPlace, with_native_loot_place};
        use serde_json::json;
        let source = saved(
            "{id:\"minecraft:chest\",x:1,y:2,z:3,CustomName:\"Loot\",\
             Items:[{Slot:4b,id:\"minecraft:stone\",count:5}]}",
        );
        // The full save a loot roll carries, then the map its components are
        // read from, as `Game::loot_place_at` builds them.
        let (pos, chest) = crate::save::decode_block_entity(&source).expect("chest");
        let custom_name = source
            .get("CustomName")
            .and_then(crate::block_entity_nbt::component);
        let full = crate::save::full_block_entity_data(
            pos,
            &chest,
            "minecraft:chest",
            Some(&source),
            custom_name.as_ref(),
            source.get("lock"),
        );
        let place = LootPlace {
            block_entity: Some(full.clone()),
            block_entity_components: Some(Tag::Compound(collected_components(&full))),
            ..LootPlace::default()
        };
        let items = Items::for_tests(Default::default());
        let props = BlockProperties::new();
        let matches = |predicate: serde_json::Value| {
            with_native_loot_place(place.clone(), || {
                items.matches_block_state(&predicate, "minecraft:chest", &props)
            })
        };
        assert!(
            matches(json!({"blocks":"minecraft:chest","components":{
                "minecraft:container":[{"slot":4,"item":{"id":"minecraft:stone","count":5}}],
                "minecraft:custom_name":"Loot"}})),
            "the chest's collected container and name match"
        );
        assert!(
            !matches(json!({"blocks":"minecraft:chest","components":{
                "minecraft:container":[{"slot":4,"item":{"id":"minecraft:stone","count":6}}]}})),
            "a different container value does not"
        );
        assert!(
            !matches(json!({"blocks":"minecraft:chest","components":{
                "minecraft:custom_data":{"k":1}}})),
            "a component the chest does not carry does not"
        );
    }

    #[test]
    fn sign_defaults_clear_text_loaded_from_block_entity_data() {
        let fresh = saved(r#"{id:"minecraft:sign",x:0,y:0,z:0}"#);
        let data = snbt(
            r#"{id:"minecraft:sign",
            front_text:{messages:["front","","",""],color:"red"},
            back_text:{messages:["back","","",""],has_glowing_text:1b}}"#,
        );
        let patch = Compound::from_iter([(BLOCK_ENTITY_DATA.into(), data)]);
        let placed = place(&fresh, &patch, true);
        let empty = snbt(r#"{messages:["","","",""],color:"black",has_glowing_text:0b}"#);
        for side in ["front_text", "back_text"] {
            assert_eq!(placed.get(side), Some(&empty), "{side}");
        }
    }

    /// A content sign's block entity starts with its declared colour and glow. An item with
    /// no sign text leaves them; an item with sign text replaces them.
    #[test]
    fn a_placed_sign_keeps_the_declared_text_unless_the_item_carries_text() {
        let declared = saved(
            r#"{id:"minecraft:sign",x:0,y:0,z:0,
             front_text:{messages:["","","",""],color:"light_blue",has_glowing_text:1b},
             back_text:{messages:["","","",""],color:"light_blue",has_glowing_text:1b}}"#,
        );
        let written = saved(
            r#"{id:"minecraft:sign",x:0,y:0,z:0,
             front_text:{messages:["a","","",""],color:"red"}}"#,
        );
        let mut patch = pick(&written);
        patch.insert(
            BLOCK_ENTITY_DATA.into(),
            snbt(
                r#"{id:"minecraft:sign",
                 front_text:{messages:["stale front","","",""],color:"green"},
                 back_text:{messages:["stale back","","",""],color:"yellow"}}"#,
            ),
        );
        let placed = place(&declared, &patch, true);
        assert_eq!(placed.get("front_text"), written.get("front_text"));
        assert_eq!(placed.get("back_text"), declared.get("back_text"));

        let bare = place(&declared, &Compound::new(), false);
        let color = |tag: &Tag| tag.get("front_text").and_then(|t| t.get("color")).cloned();
        assert_eq!(color(&bare), color(&declared));
        assert_eq!(color(&bare), Some(Tag::String("light_blue".into())));

        let placed = place(&declared, &pick(&written), false);
        assert_eq!(color(&placed), Some(Tag::String("red".into())));
    }
}
