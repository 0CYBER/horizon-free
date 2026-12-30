//! Vanilla 26.3 block entity NBT for every block entity type.
//!
//! [`canonical`] is `loadAdditional` followed by `saveWithFullMetadata` for each of
//! the 47 `BlockEntityType`s: it reads the fields the type reads (with vanilla's
//! defaults and clamps), drops everything else and writes the fields `saveAdditional`
//! writes (including its omit-when-empty rules). Nested codec values that Horizon does
//! not simulate (spawner entity data, vibration listeners, trial spawner configuration,
//! vault data, sculk cursors, sign and banner components, profiles) are carried as
//! loaded. The common `BaseContainerBlockEntity` fields (`CustomName`, `lock`) and the
//! `RandomizableContainer` loot table fields are handled for every container type.
//!
//! [`overlay`] merges a block entity Horizon models (and re-encodes from its own,
//! partial state) with the NBT it was loaded from, so fields Horizon does not model
//! survive and only what the game changed is replaced.
use crate::nbt_path::{byte_value, long_value, short_value};
use horizon_core::nbt::{Compound, Tag};

mod book_page;
mod item_predicate;

fn string(s: &str) -> Tag {
    Tag::String(s.into())
}
fn text(tag: Option<&Tag>) -> Option<String> {
    match tag {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    }
}
/// `CompoundTag.getIntOr`: any numeric tag (floats floor).
fn int(tag: Option<&Tag>) -> Option<i32> {
    Some(match tag? {
        Tag::Byte(v) => i32::from(*v),
        Tag::Short(v) => i32::from(*v),
        Tag::Int(v) => *v,
        Tag::Long(v) => *v as i32,
        Tag::Float(b) => f32::from_bits(*b).floor() as i32,
        Tag::Double(b) => f64::from_bits(*b).floor() as i32,
        _ => return None,
    })
}
fn long(tag: Option<&Tag>) -> Option<i64> {
    tag.and_then(long_value)
}
fn float(tag: Option<&Tag>) -> Option<f32> {
    Some(match tag? {
        Tag::Float(b) => f32::from_bits(*b),
        Tag::Double(b) => f64::from_bits(*b) as f32,
        Tag::Long(v) => *v as f32,
        other => int(Some(other))? as f32,
    })
}
/// `TagValueInput.getBooleanOr`: a number is true when its `byteValue` is not 0.
fn flag(tag: Option<&Tag>) -> Option<bool> {
    byte_value(tag?).map(|v| v != 0)
}
/// `Codec.BOOL` through `NbtOps.getBooleanValue`: a number is true when it
/// is not 0 as a whole (`doubleValue() != 0`), unlike `getBooleanOr`.
fn codec_flag(tag: Option<&Tag>) -> Option<bool> {
    Some(match tag? {
        Tag::Double(bits) => f64::from_bits(*bits) != 0.0,
        other => float(Some(other))? != 0.0,
    })
}
fn boolean(v: bool) -> Tag {
    Tag::Byte(i8::from(v))
}
fn f32_tag(v: f32) -> Tag {
    Tag::Float(v.to_bits())
}

/// `TheEndGatewayBlockEntity.loadAdditional`: BlockPos.CODEC and Level.isInSpawnableBounds.
pub fn gateway_exit(tag: &Tag) -> Option<[i32; 3]> {
    let Tag::IntArray(v) = tag else { return None };
    let p: [i32; 3] = v.as_slice().try_into().ok()?;
    ((-30_000_000..30_000_000).contains(&p[0])
        && (-20_000_000..20_000_000).contains(&p[1])
        && (-30_000_000..30_000_000).contains(&p[2]))
    .then_some(p)
}

/// What a block entity reads and writes, in `saveAdditional` order.
struct Fields<'a> {
    input: &'a Tag,
    out: Compound,
}
impl<'a> Fields<'a> {
    /// Every key of `tag` but the metadata the tail of `canonical` writes.
    fn custom(&mut self, tag: &Tag) {
        if let Tag::Compound(c) = tag {
            for (k, v) in c {
                let key = k.to_string_lossy();
                if !matches!(
                    key.as_str(),
                    "id" | "x" | "y" | "z" | "keepPacked" | "components"
                ) {
                    self.out.insert(k.clone(), v.clone());
                }
            }
        }
    }
    fn put(&mut self, key: &str, value: Tag) {
        self.out.insert(key.into(), value);
    }
    fn int(&mut self, key: &str, default: i32) {
        let v = int(self.input.get(key)).unwrap_or(default);
        self.put(key, Tag::Int(v));
    }
    fn int_clamped(&mut self, key: &str, default: i32, min: i32, max: i32) {
        let v = int(self.input.get(key)).unwrap_or(default).clamp(min, max);
        self.put(key, Tag::Int(v));
    }
    /// Read with `getIntOr`, then narrow for `putShort` on save.
    fn short(&mut self, key: &str, default: i32) {
        let v = int(self.input.get(key)).unwrap_or(default);
        self.put(key, Tag::Short(v as i16));
    }
    fn long(&mut self, key: &str, default: i64) {
        let v = long(self.input.get(key)).unwrap_or(default);
        self.put(key, Tag::Long(v));
    }
    fn float(&mut self, key: &str, default: f32) {
        let v = float(self.input.get(key)).unwrap_or(default);
        self.put(key, f32_tag(v));
    }
    fn flag(&mut self, key: &str, default: bool) {
        let v = flag(self.input.get(key)).unwrap_or(default);
        self.put(key, boolean(v));
    }
    fn string(&mut self, key: &str, default: &str) {
        let v = text(self.input.get(key)).unwrap_or_else(|| default.to_owned());
        self.put(key, string(&v));
    }
    /// An optional value written as loaded, when it has the expected shape.
    fn keep(&mut self, key: &str, valid: impl Fn(&Tag) -> bool) {
        if let Some(t) = self.input.get(key).filter(|t| valid(t)) {
            self.put(key, t.clone());
        }
    }
    fn keep_compound(&mut self, key: &str) {
        self.keep(key, |t| matches!(t, Tag::Compound(_)));
    }
    /// A compound that is always written (`default` when absent).
    fn compound_or(&mut self, key: &str, default: Compound) {
        let v = match self.input.get(key) {
            Some(Tag::Compound(c)) => c.clone(),
            _ => default,
        };
        self.put(key, Tag::Compound(v));
    }
    /// An optional text component (`storeNullable("CustomName", ComponentSerialization.CODEC)`).
    fn component(&mut self, key: &str) {
        if let Some(c) = self.input.get(key).and_then(component) {
            self.put(key, c);
        }
    }
    /// `LockCode.addToTag`.
    fn lock(&mut self) {
        self.keep_compound("lock");
    }
    /// `BaseContainerBlockEntity`: the custom name and the lock.
    fn base_container(&mut self) {
        self.component("CustomName");
        self.lock();
    }
    /// `RandomizableContainer.tryLoadLootTable` / `trySaveLootTable`; true when the
    /// block entity has a loot table (and so saves no items).
    fn loot_table(&mut self) -> bool {
        let Some(table) =
            text(self.input.get("LootTable")).and_then(|id| crate::identifier::normalize_id(&id))
        else {
            return false;
        };
        self.put("LootTable", string(&table));
        let seed = long(self.input.get("LootTableSeed")).unwrap_or(0);
        if seed != 0 {
            self.put("LootTableSeed", Tag::Long(seed));
        }
        true
    }
    /// `ContainerHelper.loadAllItems` + `saveAllItems`.
    fn items(&mut self, size: usize, also_when_empty: bool) {
        let items = items(self.input.get("Items"), size);
        if !items.is_empty() || also_when_empty {
            self.put("Items", Tag::List(items));
        }
    }
    /// A container: loot table or items.
    fn container(&mut self, size: usize, also_when_empty: bool) {
        if !self.loot_table() {
            self.items(size, also_when_empty);
            self.keep_compound(WAITING_LOOT);
        }
    }
    /// An optional `ItemStack` (`RecordItem`, `Book`, `item`).
    fn item(&mut self, key: &str) -> bool {
        match self.input.get(key).and_then(stack) {
            Some(item) => {
                self.put(key, item);
                true
            }
            None => false,
        }
    }
}

/// Holds the `LootTable` and `LootTableSeed` of a container that got items while its table was
/// missing: beside `LootTable` no container, vanilla's included, reads its `Items`.
pub const WAITING_LOOT: &str = "horizon:waiting_loot";

/// `ComponentSerialization.CODEC` on loaded NBT: a literal without style is a plain
/// string; anything else is kept as loaded.
pub fn component(tag: &Tag) -> Option<Tag> {
    match tag {
        Tag::String(_) => Some(tag.clone()),
        Tag::List(_) => Some(without_score_values(tag.clone())),
        Tag::Compound(c) => {
            if c.len() == 1
                && let Some(t @ Tag::String(_)) = c.get(&"text".into())
            {
                return Some(t.clone());
            }
            Some(without_score_values(tag.clone()))
        }
        _ => None,
    }
}

/// `ScoreContents` has no `value`: the resolved score an older game saved is not written back.
fn without_score_values(mut tag: Tag) -> Tag {
    fn strip(tag: &mut Tag) {
        match tag {
            Tag::List(list) => list.iter_mut().for_each(strip),
            Tag::Compound(c) => {
                if let Some(Tag::Compound(score)) = c.get_mut(&"score".into()) {
                    score.remove(&"value".into());
                }
                for key in ["extra", "with", "separator"] {
                    if let Some(child) = c.get_mut(&key.into()) {
                        strip(child);
                    }
                }
            }
            _ => {}
        }
    }
    strip(&mut tag);
    tag
}

/// The persistent `DataComponentMap` in a block entity's NBT. A failed
/// entry leaves the other entries intact. The caller supplies the parser for
/// the block and entity sources used by NBT text components in stored locks.
pub fn stored_components(
    tag: Option<&Tag>,
    known_holder: &dyn Fn(&str, &str) -> bool,
    component_types: &[String],
    valid_nbt_source: &dyn Fn(&str, &str) -> bool,
) -> Compound {
    decode_component_entries(tag, |id, value| match id {
        "minecraft:rarity" => matches!(
            text(Some(value)).as_deref(),
            Some("common" | "uncommon" | "rare" | "epic")
        )
        .then(|| value.clone()),
        "minecraft:custom_name" | "minecraft:item_name" => component(value),
        "minecraft:custom_data" => matches!(value, Tag::Compound(_)).then(|| value.clone()),
        "minecraft:lock" => {
            item_predicate::decode(value, known_holder, component_types, valid_nbt_source)
        }
        "minecraft:container" => stored_container(value, &|id| known_holder("minecraft:item", id)),
        _ => Some(value.clone()),
    })
}

fn decode_component_entries(
    tag: Option<&Tag>,
    mut decode: impl FnMut(&str, &Tag) -> Option<Tag>,
) -> Compound {
    let Some(Tag::Compound(entries)) = tag else {
        return Compound::new();
    };
    let mut decoded = Compound::new();
    for (key, value) in entries {
        let raw = key.to_string_lossy();
        let Some(id) = crate::identifier::normalize_id(&raw) else {
            continue;
        };
        let Some(value) = decode(&id, value) else {
            continue;
        };
        let key = id.as_str().into();
        if raw == id {
            decoded.insert(key, value);
        } else {
            decoded.entry(key).or_insert(value);
        }
    }
    decoded
}

/// `ItemContainerContents.CODEC` reads slot/template records with partial
/// list decoding and writes occupied slots in ascending order.
fn stored_container(tag: &Tag, known_item: &dyn Fn(&str) -> bool) -> Option<Tag> {
    let entries = match tag {
        Tag::List(entries) => entries.as_slice(),
        Tag::ByteArray(_) | Tag::IntArray(_) | Tag::LongArray(_) => &[],
        _ => return None,
    };
    use horizon_world::datafix::dynamic::{Number, as_number};
    let slots: std::collections::BTreeMap<_, _> = entries
        .iter()
        .filter_map(|entry| {
            let slot = as_number(entry.get("slot")?)?.int_value();
            if !(0..256).contains(&slot) {
                return None;
            }
            let input = entry.get("item")?;
            let Tag::Compound(mut item) = template(input)? else {
                return None;
            };
            let id = crate::identifier::normalize_id(&text(item.get(&"id".into()))?)?;
            if id == "minecraft:air" || !known_item(&id) {
                return None;
            }
            item.insert("id".into(), string(&id));
            item.remove(&"count".into());
            if let Some(count) = input
                .get("count")
                .and_then(as_number)
                .map(Number::int_value)
                .filter(|count| (2..=99).contains(count))
            {
                item.insert("count".into(), Tag::Int(count));
            }
            Some((slot, Tag::Compound(item)))
        })
        .take(256)
        .collect();
    Some(Tag::List(
        slots
            .into_iter()
            .map(|(slot, item)| Tag::compound([("slot", Tag::Int(slot)), ("item", item)]))
            .collect(),
    ))
}

/// `ItemStack.CODEC`: `id`, `count` (1..=99, default 1) and a non-empty `components`
/// patch kept as loaded. None for the empty stack and for invalid stacks.
pub fn stack(tag: &Tag) -> Option<Tag> {
    let id = text(tag.get("id"))?;
    if id.is_empty() || id == "minecraft:air" {
        return None;
    }
    let count = int(tag.get("count")).unwrap_or(1);
    if !(1..=99).contains(&count) {
        return None;
    }
    let mut out = vec![("id", string(&id)), ("count", Tag::Int(count))];
    if let Some(c @ Tag::Compound(map)) = tag.get("components")
        && !map.is_empty()
    {
        out.push(("components", c.clone()));
    }
    use horizon_core::provenance::{STACK_ID_NBT_KEY, in_disk_codec};
    if in_disk_codec()
        && let Some(id @ Tag::Long(raw)) = tag.get(STACK_ID_NBT_KEY)
        && *raw != 0
    {
        out.push((STACK_ID_NBT_KEY, id.clone()));
    }
    Some(Tag::compound(out))
}
/// `ItemStackTemplate.CODEC`: an item id or `{id, count?, components?}`.
/// Encoding uses the primary record form, including for a bare item id.
fn template(tag: &Tag) -> Option<Tag> {
    match tag {
        Tag::String(_) => Some(Tag::compound([("id", tag.clone())])),
        Tag::Compound(_) => {
            let mut out = vec![("id", string(&text(tag.get("id"))?))];
            if let Some(count) = int(tag.get("count")).filter(|c| *c != 1) {
                out.push(("count", Tag::Int(count)));
            }
            if let Some(c @ Tag::Compound(map)) = tag.get("components")
                && !map.is_empty()
            {
                out.push(("components", c.clone()));
            }
            Some(Tag::compound(out))
        }
        _ => None,
    }
}
/// `ItemStackWithSlot` entries of a container of `size` slots, by ascending slot.
fn items(tag: Option<&Tag>, size: usize) -> Vec<Tag> {
    let mut slots: Vec<Option<Tag>> = vec![None; size];
    if let Some(Tag::List(list)) = tag {
        for entry in list {
            let (Some(slot), Some(item)) = (int(entry.get("Slot")), stack(entry)) else {
                continue;
            };
            if (0..size as i32).contains(&slot) {
                slots[slot as usize] = Some(item);
            }
        }
    }
    slots
        .into_iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let Tag::Compound(mut c) = item? else {
                return None;
            };
            c.insert("Slot".into(), Tag::Byte(i as i8));
            Some(Tag::Compound(c))
        })
        .collect()
}
fn int_array(tag: Option<&Tag>) -> Option<&Vec<i32>> {
    match tag {
        Some(Tag::IntArray(v)) => Some(v),
        _ => None,
    }
}
/// A saved `BlockPos` (`[I; x, y, z]`).
fn is_pos(tag: &Tag) -> bool {
    matches!(tag, Tag::IntArray(v) if v.len() == 3)
}
/// The default `SignText`: four empty lines, black, not glowing.
fn empty_sign_side() -> Tag {
    Tag::compound([
        ("messages", Tag::List(vec![string(""); 4])),
        ("color", string("black")),
        ("has_glowing_text", boolean(false)),
    ])
}
/// The loaded `SignText` of one side, or the empty text.
pub fn sign_side(tag: Option<&Tag>) -> Tag {
    // `SignText.DIRECT_CODEC`: `messages` is a component list (an entry that
    // fails is dropped, `ListCodec`'s partial result) cut to 4 lines by
    // `Util.fixedSize`. Fewer than 4 valid lines fail the side, and
    // `SignBlockEntity.loadAdditional` then loads an empty one; more keep the
    // first 4 with the side's colour and glow.
    let lines: Option<Vec<Tag>> = match tag.and_then(|t| t.get("messages")) {
        Some(Tag::List(list)) => {
            let lines: Vec<Tag> = list.iter().filter_map(component).take(4).collect();
            (lines.len() == 4).then_some(lines)
        }
        _ => None,
    };
    let Some(messages) = lines else {
        return empty_sign_side();
    };
    // `Codec.BOOL` fails the whole side on a non-numeric glow, as above.
    if let Some(glow) = tag.and_then(|t| t.get("has_glowing_text"))
        && codec_flag(Some(glow)).is_none()
    {
        return empty_sign_side();
    }
    let mut out = vec![
        ("messages", Tag::List(messages)),
        (
            "color",
            string(
                &tag.and_then(|t| text(t.get("color")))
                    .unwrap_or_else(|| "black".into()),
            ),
        ),
        (
            "has_glowing_text",
            boolean(
                tag.and_then(|t| codec_flag(t.get("has_glowing_text")))
                    .unwrap_or(false),
            ),
        ),
    ];
    if let Some(filtered @ Tag::List(list)) = tag.and_then(|t| t.get("filtered_messages"))
        && list.len() == 4
    {
        out.push(("filtered_messages", filtered.clone()));
    }
    Tag::compound(out)
}

/// The id of a block entity compound.
pub fn id(tag: &Tag) -> Option<String> {
    text(tag.get("id"))
}

/// Every `BlockEntityType` id this module knows.
pub const TYPES: [&str; 47] = [
    "minecraft:furnace",
    "minecraft:chest",
    "minecraft:trapped_chest",
    "minecraft:ender_chest",
    "minecraft:jukebox",
    "minecraft:dispenser",
    "minecraft:dropper",
    "minecraft:sign",
    "minecraft:hanging_sign",
    "minecraft:mob_spawner",
    "minecraft:creaking_heart",
    "minecraft:piston",
    "minecraft:brewing_stand",
    "minecraft:enchanting_table",
    "minecraft:end_portal",
    "minecraft:beacon",
    "minecraft:skull",
    "minecraft:daylight_detector",
    "minecraft:hopper",
    "minecraft:comparator",
    "minecraft:banner",
    "minecraft:structure_block",
    "minecraft:end_gateway",
    "minecraft:command_block",
    "minecraft:shulker_box",
    "minecraft:conduit",
    "minecraft:barrel",
    "minecraft:smoker",
    "minecraft:blast_furnace",
    "minecraft:lectern",
    "minecraft:bell",
    "minecraft:jigsaw",
    "minecraft:campfire",
    "minecraft:beehive",
    "minecraft:sculk_sensor",
    "minecraft:calibrated_sculk_sensor",
    "minecraft:sculk_catalyst",
    "minecraft:sculk_shrieker",
    "minecraft:chiseled_bookshelf",
    "minecraft:shelf",
    "minecraft:brushable_block",
    "minecraft:decorated_pot",
    "minecraft:crafter",
    "minecraft:trial_spawner",
    "minecraft:vault",
    "minecraft:test_block",
    "minecraft:test_instance_block",
];
/// The two types added after the ones above in 26.3.
pub const NEWEST: [&str; 2] = ["minecraft:copper_golem_statue", "minecraft:potent_sulfur"];

/// Whether `id` is in the `minecraft:block_entity_type` registry: one of
/// vanilla's, or one a mod declared.
pub fn is_known_type(id: &str) -> bool {
    TYPES.iter().chain(&NEWEST).any(|k| *k == id) || crate::block_entity_types::declared(id)
}

/// The block entity as vanilla would save it after loading `tag` (a full block
/// entity compound with `id`, `x`, `y`, `z`); None for an unknown type or a tag
/// without a position.
pub fn canonical(tag: &Tag) -> Option<Tag> {
    let id = id(tag)?;
    let (x, y, z) = (int(tag.get("x"))?, int(tag.get("y"))?, int(tag.get("z"))?);
    let mut f = Fields {
        input: tag,
        out: Compound::new(),
    };
    // A mod's type: its own fields as loaded (`saveAdditional`), the
    // position, and its component patch only when it has one, as a mod block
    // entity is saved in a chunk.
    if crate::block_entity_types::declared(&id) {
        f.custom(tag);
        let mut out = f.out;
        out.insert("id".into(), string(&id));
        out.insert("x".into(), Tag::Int(x));
        out.insert("y".into(), Tag::Int(y));
        out.insert("z".into(), Tag::Int(z));
        if let Some(c @ Tag::Compound(patch)) = tag.get("components")
            && !patch.is_empty()
        {
            out.insert("components".into(), c.clone());
        }
        return Some(Tag::Compound(out));
    }
    match id.as_str() {
        "minecraft:furnace" | "minecraft:smoker" | "minecraft:blast_furnace" => {
            f.base_container();
            f.int("cooking_time_spent", 0);
            f.int("cooking_total_time", 0);
            f.int("lit_time_remaining", 0);
            f.int("lit_total_time", 0);
            f.float("speed_multiplier", 1.0);
            f.items(3, true);
            let used: Compound = match tag.get("RecipesUsed") {
                Some(Tag::Compound(c)) => c
                    .iter()
                    .filter_map(|(k, v)| Some((k.clone(), Tag::Int(int(Some(v))?))))
                    .collect(),
                _ => Compound::new(),
            };
            f.put("RecipesUsed", Tag::Compound(used));
        }
        "minecraft:chest" | "minecraft:trapped_chest" | "minecraft:barrel" => {
            f.base_container();
            f.container(27, true);
        }
        "minecraft:dispenser" | "minecraft:dropper" => {
            f.base_container();
            f.container(9, true);
        }
        "minecraft:hopper" => {
            f.base_container();
            f.container(5, true);
            f.int("TransferCooldown", -1);
        }
        "minecraft:shulker_box" => {
            f.base_container();
            f.container(27, false);
        }
        "minecraft:crafter" => {
            f.base_container();
            f.int("crafting_ticks_remaining", 0);
            f.container(9, true);
            let disabled: Vec<i32> = int_array(tag.get("disabled_slots"))
                .map(|v| v.iter().copied().filter(|s| (0..9).contains(s)).collect())
                .unwrap_or_default();
            // `addDisabledSlots`: the slots whose container data is 1, ascending.
            let mut slots = disabled;
            slots.sort_unstable();
            slots.dedup();
            f.put("disabled_slots", Tag::IntArray(slots));
            f.put(
                "triggered",
                Tag::Int(int(tag.get("triggered")).unwrap_or(0)),
            );
        }
        "minecraft:ender_chest"
        | "minecraft:end_portal"
        | "minecraft:daylight_detector"
        | "minecraft:bell"
        | "minecraft:conduit"
        | "minecraft:copper_golem_statue" => {
            if id == "minecraft:conduit" {
                f.keep("Target", |t| matches!(t, Tag::IntArray(v) if v.len() == 4));
            }
        }
        "minecraft:end_gateway" => {
            f.long("Age", 0);
            f.keep("exit_portal", |t| gateway_exit(t).is_some());
            if flag(tag.get("ExactTeleport")) == Some(true) {
                f.put("ExactTeleport", boolean(true));
            }
        }
        "minecraft:jukebox" => {
            let has_song = f.item("RecordItem");
            if has_song
                && let Some(ticks) = tag
                    .get("ticks_since_song_started")
                    .and_then(|t| long(Some(t)))
                && let Some(Tag::Compound(c)) = f.out.get(&"RecordItem".into())
                && is_record(c)
            {
                f.put("ticks_since_song_started", Tag::Long(ticks));
            }
            if let Some(position) = int(tag.get("playlist_position")) {
                f.put("playlist_position", Tag::Int(position));
            }
        }
        "minecraft:sign" | "minecraft:hanging_sign" => {
            if flag(tag.get("allow_op_features")) == Some(true) {
                f.put("allow_op_features", boolean(true));
            }
            f.put("front_text", sign_side(tag.get("front_text")));
            f.put("back_text", sign_side(tag.get("back_text")));
            f.flag("is_waxed", false);
        }
        "minecraft:mob_spawner" => {
            // BaseSpawner.load reads only Delay with getShortOr. The other
            // six settings stay ints until BaseSpawner.save writes shorts.
            let delay = tag.get("Delay").and_then(short_value).unwrap_or(20);
            f.put("Delay", Tag::Short(delay));
            f.short("MinSpawnDelay", 200);
            f.short("MaxSpawnDelay", 800);
            f.short("SpawnCount", 4);
            f.short("MaxNearbyEntities", 6);
            f.short("RequiredPlayerRange", 16);
            f.short("SpawnRange", 4);
            // `SpawnData.CODEC` needs `entity`, `Weighted.codec` a `data` of that and a
            // `weight`: a spawner the upgrade could not convert keeps neither.
            let spawn_data = |t: &Tag| matches!(t.get("entity"), Some(Tag::Compound(_)));
            f.keep("SpawnData", spawn_data);
            let potentials = match tag.get("SpawnPotentials") {
                Some(Tag::List(entries)) => Tag::List(
                    entries
                        .iter()
                        .filter(|e| {
                            e.get("data").is_some_and(spawn_data)
                                && int(e.get("weight")).is_some_and(|w| w >= 0)
                        })
                        .cloned()
                        .collect(),
                ),
                _ => match f.out.get(&"SpawnData".into()) {
                    Some(data) => Tag::List(vec![Tag::compound([
                        ("data", data.clone()),
                        ("weight", Tag::Int(1)),
                    ])]),
                    None => Tag::List(Vec::new()),
                },
            };
            f.put("SpawnPotentials", potentials);
        }
        "minecraft:creaking_heart" => {
            f.keep(
                "creaking",
                |t| matches!(t, Tag::IntArray(v) if v.len() == 4),
            );
        }
        "minecraft:piston" => {
            f.put(
                "blockState",
                match tag.get("blockState") {
                    Some(t @ (Tag::String(_) | Tag::Compound(_))) => t.clone(),
                    _ => string("minecraft:air"),
                },
            );
            // Direction.LEGACY_ID_CODEC: the 3D data value as a byte.
            f.put(
                "facing",
                Tag::Byte(int(tag.get("facing")).unwrap_or(0) as i8),
            );
            f.float("progress", 0.0);
            f.flag("extending", false);
            f.flag("source", false);
        }
        "minecraft:brewing_stand" => {
            f.base_container();
            f.int("BrewTime", 0);
            f.int("total_brew_time", 400);
            f.items(5, true);
            f.int("Fuel", 0);
            f.int("total_fuel", 20);
            f.float("speed_multiplier", 1.0);
        }
        "minecraft:enchanting_table" => f.component("CustomName"),
        "minecraft:beacon" => {
            for key in ["primary_effect", "secondary_effect"] {
                if let Some(effect) = text(tag.get(key)) {
                    f.put(key, string(&effect));
                }
            }
            f.int("Levels", 0);
            f.component("CustomName");
            f.lock();
        }
        "minecraft:skull" => {
            f.keep("profile", |t| {
                matches!(t, Tag::Compound(_) | Tag::String(_))
            });
            if let Some(sound) = text(tag.get("note_block_sound")) {
                f.put("note_block_sound", string(&sound));
            }
            f.component("custom_name");
        }
        "minecraft:comparator" => f.int("OutputSignal", 0),
        "minecraft:banner" => {
            if let Some(patterns @ Tag::List(list)) = tag.get("patterns")
                && !list.is_empty()
            {
                f.put("patterns", patterns.clone());
            }
            f.component("CustomName");
        }
        "minecraft:structure_block" => {
            f.string("name", "");
            f.string("author", "");
            f.string("metadata", "");
            f.int_clamped("posX", 0, -48, 48);
            f.int_clamped("posY", 1, -48, 48);
            f.int_clamped("posZ", 0, -48, 48);
            f.int_clamped("sizeX", 0, 0, 48);
            f.int_clamped("sizeY", 0, 0, 48);
            f.int_clamped("sizeZ", 0, 0, 48);
            f.string("rotation", "NONE");
            f.string("mirror", "NONE");
            f.string("mode", "DATA");
            f.flag("ignoreEntities", true);
            f.flag("strict", false);
            f.flag("powered", false);
            f.flag("showair", false);
            f.flag("showboundingbox", true);
            f.float("integrity", 1.0);
            f.long("seed", 0);
        }
        "minecraft:command_block" => {
            f.string("Command", "");
            f.int("SuccessCount", 0);
            f.component("CustomName");
            let track = flag(tag.get("TrackOutput")).unwrap_or(true);
            f.put("TrackOutput", boolean(track));
            if track {
                f.component("LastOutput");
            }
            let update = flag(tag.get("UpdateLastExecution")).unwrap_or(true);
            f.put("UpdateLastExecution", boolean(update));
            if update && let Some(last) = long(tag.get("LastExecution")).filter(|l| *l != -1) {
                f.put("LastExecution", Tag::Long(last));
            }
            f.flag("powered", false);
            f.flag("conditionMet", false);
            f.flag("auto", false);
        }
        "minecraft:lectern" => {
            if f.item("Book") {
                f.int("Page", 0);
            }
        }
        "minecraft:jigsaw" => {
            f.string("name", "minecraft:empty");
            f.string("target", "minecraft:empty");
            f.string("pool", "minecraft:empty");
            f.string("final_state", "minecraft:air");
            f.string("joint", "rollable");
            f.int("placement_priority", 0);
            f.int("selection_priority", 0);
        }
        "minecraft:campfire" => {
            f.items(4, true);
            for key in ["CookingTimes", "CookingTotalTimes"] {
                let mut times = [0; 4];
                if let Some(v) = int_array(tag.get(key)) {
                    for (slot, t) in times.iter_mut().zip(v) {
                        *slot = *t;
                    }
                }
                f.put(key, Tag::IntArray(times.to_vec()));
            }
        }
        "minecraft:beehive" => {
            let bees = match tag.get("bees") {
                Some(Tag::List(list)) => list
                    .iter()
                    .filter_map(|bee| {
                        let data = bee
                            .get("entity_data")
                            .filter(|d| matches!(d, Tag::Compound(_)))?;
                        Some(Tag::compound([
                            ("entity_data", data.clone()),
                            ("ticks_in_hive", Tag::Int(int(bee.get("ticks_in_hive"))?)),
                            (
                                "min_ticks_in_hive",
                                Tag::Int(int(bee.get("min_ticks_in_hive"))?),
                            ),
                        ]))
                    })
                    .collect(),
                _ => Vec::new(),
            };
            f.put("bees", Tag::List(bees));
            f.keep("flower_pos", is_pos);
        }
        "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => {
            f.int("last_vibration_frequency", 0);
            f.compound_or("listener", listener());
        }
        "minecraft:sculk_shrieker" => {
            f.int("warning_level", 0);
            f.compound_or("listener", listener());
        }
        "minecraft:sculk_catalyst" => {
            let cursors = match tag.get("cursors") {
                Some(t @ Tag::List(_)) => t.clone(),
                _ => Tag::List(Vec::new()),
            };
            f.put("cursors", cursors);
        }
        "minecraft:chiseled_bookshelf" => {
            f.items(6, true);
            f.int("last_interacted_slot", -1);
        }
        "minecraft:shelf" => {
            f.items(3, true);
            f.flag("align_items_to_bottom", false);
        }
        "minecraft:brushable_block" => {
            if !f.loot_table() {
                f.item("item");
            }
        }
        "minecraft:decorated_pot" => {
            if let Some(Tag::Compound(sherds)) = tag.get("sherds") {
                let kept: Compound = ["back", "left", "right", "front"]
                    .iter()
                    .filter_map(|side| {
                        Some(((*side).into(), template(sherds.get(&(*side).into())?)?))
                    })
                    .collect();
                if !kept.is_empty() {
                    f.put("sherds", Tag::Compound(kept));
                }
            }
            if !f.loot_table() {
                f.item("item");
            }
        }
        "minecraft:trial_spawner" => {
            // `TrialSpawnerStateData.Packed` and `FullConfig`: every key is optional
            // and defaulted by vanilla; they are kept as loaded. No `spawn_data` is
            // added: an absent one loads as Optional.empty and is not stored, and
            // an empty entity would keep the spawner from ever picking a mob.
            f.custom(tag);
        }
        "minecraft:vault" => {
            // `VaultConfig.DEFAULT` (when the config is absent): the trial key and the
            // default reward table, which is not saved.
            f.compound_or(
                "config",
                [(
                    "key_item".into(),
                    Tag::compound([
                        ("count", Tag::Int(1)),
                        ("id", string("minecraft:trial_key")),
                    ]),
                )]
                .into_iter()
                .collect(),
            );
            f.compound_or("shared_data", Compound::new());
            f.compound_or("server_data", Compound::new());
        }
        "minecraft:test_block" => {
            f.string("mode", "fail");
            f.string("message", "");
            f.flag("powered", false);
        }
        "minecraft:test_instance_block" => {
            f.compound_or(
                "data",
                [
                    ("ignore_entities".into(), boolean(false)),
                    ("rotation".into(), string("none")),
                    ("size".into(), Tag::IntArray(vec![0, 0, 0])),
                    ("status".into(), string("cleared")),
                ]
                .into_iter()
                .collect(),
            );
            if let Some(errors @ Tag::List(list)) = tag.get("errors")
                && !list.is_empty()
            {
                f.put("errors", errors.clone());
            }
        }
        "minecraft:potent_sulfur" => f.int("countdown", -1),
        _ => return None,
    }
    let mut out = f.out;
    out.insert("id".into(), string(&id));
    out.insert("x".into(), Tag::Int(x));
    out.insert("y".into(), Tag::Int(y));
    out.insert("z".into(), Tag::Int(z));
    out.insert("keepPacked".into(), Tag::Byte(0));
    out.insert(
        "components".into(),
        // Command and chunk readers validate source strings before this save pass.
        Tag::Compound(stored_components(
            tag.get("components"),
            &|_, _| true,
            &[],
            &|_, _| true,
        )),
    );
    Some(Tag::Compound(out))
}

/// `VibrationSystem.Data` for a sensor with no pending vibration.
fn listener() -> Compound {
    [
        ("event_delay".into(), Tag::Int(0)),
        ("selector".into(), Tag::compound([("tick", Tag::Long(-1))])),
    ]
    .into_iter()
    .collect()
}
/// Whether a stack plays a song (`JukeboxSong.fromStack`): a music disc or an item
/// with the `jukebox_playable` component.
fn is_record(item: &Compound) -> bool {
    let id = match item.get(&"id".into()) {
        Some(Tag::String(s)) => s.to_string_lossy(),
        _ => return false,
    };
    id.starts_with("minecraft:music_disc_")
        || matches!(item.get(&"components".into()), Some(Tag::Compound(c)) if c.contains_key(&"minecraft:jukebox_playable".into()))
}

/// Three-way merge of a block entity: `original` is the NBT it was loaded from,
/// `loaded` what Horizon encodes right after decoding it, and `current` what Horizon
/// encodes now. Whatever the game left unchanged since loading keeps its original
/// form (including the detail Horizon does not model, such as styled text), what it
/// changed takes the current value, and keys Horizon never models stay.
pub fn overlay(original: &Tag, loaded: &Tag, current: &Tag) -> Tag {
    if current == loaded {
        return original.clone();
    }
    match (original, loaded, current) {
        (Tag::Compound(o), Tag::Compound(l), Tag::Compound(c)) => {
            let mut out = Compound::new();
            for (key, cv) in c {
                let value = match (o.get(key), l.get(key)) {
                    (Some(ov), Some(lv)) => overlay(ov, lv, cv),
                    _ => cv.clone(),
                };
                out.insert(key.clone(), value);
            }
            // Keys the game never models (or models only when present) survive;
            // keys it removed are gone.
            for (key, ov) in o {
                if !c.contains_key(key) && !l.contains_key(key) {
                    out.insert(key.clone(), ov.clone());
                }
            }
            Tag::Compound(out)
        }
        (Tag::List(o), Tag::List(l), Tag::List(c)) if keyed_by_slot(c) && keyed_by_slot(l) => {
            let slot = |t: &Tag| int(t.get("Slot"));
            Tag::List(
                c.iter()
                    .map(|cv| {
                        let s = slot(cv);
                        fn find(list: &[Tag], slot: Option<i32>) -> Option<&Tag> {
                            list.iter().find(|t| int(t.get("Slot")) == slot)
                        }
                        match (find(o, s), find(l, s)) {
                            (Some(ov), Some(lv)) => overlay(ov, lv, cv),
                            _ => cv.clone(),
                        }
                    })
                    .collect(),
            )
        }
        _ => current.clone(),
    }
}
fn keyed_by_slot(list: &[Tag]) -> bool {
    list.iter().all(|t| t.get("Slot").is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::parse_snbt;

    #[test]
    fn stored_block_entity_components_decode_entries_independently() {
        let input = snbt(
            r#"{id:"minecraft:beehive",x:0,y:64,z:0,components:{rarity:7,custom_data:{a:1b},custom_name:{text:"Nest"},container:[{slot:-1,item:{id:dirt}},{slot:-0.5f,item:{id:stone,count:100}},{slot:1,item:{id:air}}]}}"#,
        );
        let expected = snbt(
            r#"{"minecraft:custom_data":{a:1b},"minecraft:custom_name":"Nest","minecraft:container":[{slot:0,item:{id:"minecraft:stone"}}]}"#,
        );
        let saved = canonical(&input).unwrap();
        assert_eq!(saved.get("components"), Some(&expected));
    }

    #[test]
    fn stored_lock_decodes_optional_item_predicate_fields() {
        for (raw, expected) in [
            (r#"{items:2}"#, r#"{}"#),
            (
                r#"{items:"stone",garbage:1}"#,
                r#"{items:"minecraft:stone"}"#,
            ),
            (
                r#"{items:["stone"],count:{min:2,max:2},components:{custom_name:{text:"Key"}},garbage:1}"#,
                r#"{items:"minecraft:stone",count:2,components:{"minecraft:custom_name":"Key"}}"#,
            ),
        ] {
            let saved = canon(&format!(
                r#"{{id:"minecraft:beehive",x:0,y:64,z:0,components:{{lock:{raw},custom_data:{{a:1b}}}}}}"#
            ));
            assert_eq!(
                saved.get("components"),
                Some(&snbt(&format!(
                    r#"{{"minecraft:lock":{expected},"minecraft:custom_data":{{a:1b}}}}"#
                )))
            );
        }
    }

    fn snbt(s: &str) -> Tag {
        parse_snbt(s).expect("snbt").0
    }
    fn canon(s: &str) -> Tag {
        canonical(&snbt(s)).expect("known type")
    }

    /// `ScoreContents.INNER_CODEC` is `name` and `objective`: 1.12.2's resolved
    /// `value` is not saved again.
    #[test]
    fn a_score_component_is_saved_without_a_value() {
        let sign = canon(
            r#"{id:"minecraft:sign",x:1,y:2,z:3,front_text:{messages:[{score:{name:"a",objective:"b",value:""}},{text:"",extra:[{score:{name:"c",objective:"d",value:"7"}}]},"",""]}}"#,
        );
        let messages = sign.get("front_text").unwrap().get("messages").unwrap();
        let expected = snbt(
            r#"{m:[{score:{name:"a",objective:"b"}},{text:"",extra:[{score:{name:"c",objective:"d"}}]},"",""]}"#,
        );
        assert_eq!(Some(messages), expected.get("m"));
    }

    /// Vanilla's `SpawnData.CODEC` wants `entity`: the old records the datafixer leaves for an
    /// unknown entity type read as no `SpawnData` and an empty list.
    #[test]
    fn a_spawner_drops_spawn_records_the_upgrade_left_unconverted() {
        let old = canon(
            r#"{id:"minecraft:mob_spawner",x:1,y:2,z:3,SpawnData:{id:"minecraft:elderguardian"},SpawnPotentials:[{Entity:{id:"minecraft:elderguardian"},Weight:1}]}"#,
        );
        assert_eq!(old.get("SpawnData"), None);
        assert_eq!(old.get("SpawnPotentials"), Some(&Tag::List(Vec::new())));
        let current = snbt(
            r#"{SpawnData:{entity:{id:"minecraft:pig"}},SpawnPotentials:[{data:{entity:{id:"minecraft:cow"}},weight:2}]}"#,
        );
        let kept = canon(
            r#"{id:"minecraft:mob_spawner",x:1,y:2,z:3,SpawnData:{entity:{id:"minecraft:pig"}},SpawnPotentials:[{data:{entity:{id:"minecraft:cow"}},weight:2}]}"#,
        );
        for key in ["SpawnData", "SpawnPotentials"] {
            assert_eq!(kept.get(key), current.get(key), "{key}");
        }
    }

    #[test]
    fn a_trial_spawner_without_spawn_data_saves_none() {
        let fresh = canon(
            r#"{id:"minecraft:trial_spawner",x:1,y:2,z:3,normal_config:"minecraft:trial_chamber/ranged/skeleton/normal"}"#,
        );
        assert_eq!(fresh.get("spawn_data"), None);
        let picked = canon(
            r#"{id:"minecraft:trial_spawner",x:1,y:2,z:3,spawn_data:{entity:{id:"minecraft:skeleton"}}}"#,
        );
        assert_eq!(
            picked.get("spawn_data"),
            Some(&snbt(r#"{entity:{id:"minecraft:skeleton"}}"#))
        );
    }

    /// `getBooleanOr` tests a number's byte value: an int 256 is false and
    /// 257 true, for a sign's wax and a piston's flags alike.
    #[test]
    fn booleans_are_read_as_bytes() {
        let sign = |waxed: &str| {
            canon(&format!(
                "{{id:\"minecraft:sign\",x:1,y:2,z:3,is_waxed:{waxed}}}"
            ))
            .get("is_waxed")
            .cloned()
        };
        assert_eq!(sign("1b"), Some(Tag::Byte(1)));
        assert_eq!(sign("256"), Some(Tag::Byte(0)));
        assert_eq!(sign("257"), Some(Tag::Byte(1)));
        // `SignText` reads `has_glowing_text` through `Codec.BOOL`, which tests
        // the whole number: 256 is true there.
        let glowing = canon(
            r#"{id:"minecraft:sign",x:1,y:2,z:3,front_text:{messages:["","","",""],has_glowing_text:256}}"#,
        );
        let front = glowing.get("front_text").unwrap();
        assert_eq!(front.get("has_glowing_text"), Some(&Tag::Byte(1)));
        // A non-numeric glow fails the whole side, like a bad messages list.
        let dark = canon(
            r#"{id:"minecraft:sign",x:1,y:2,z:3,front_text:{messages:["a","","",""],has_glowing_text:"yes"}}"#,
        );
        let front = dark.get("front_text").unwrap();
        assert_eq!(front, &empty_sign_side());
        let piston = canon(r#"{id:"minecraft:piston",x:1,y:2,z:3,extending:256,source:513}"#);
        assert_eq!(piston.get("extending"), Some(&Tag::Byte(0)));
        assert_eq!(piston.get("source"), Some(&Tag::Byte(1)));
    }

    #[test]
    fn block_entity_flags_and_shorts_use_numeric_byte_and_short_value() {
        let sign = |waxed: &str| {
            canon(&format!(
                "{{id:\"minecraft:sign\",x:1,y:2,z:3,is_waxed:{waxed}}}"
            ))
            .get("is_waxed")
            .cloned()
        };
        // `getBooleanOr` is `NumericTag.byteValue() != 0`: floats/doubles floor
        // and saturate into [-128, 127], integral tags keep their low byte.
        assert_eq!(sign("256.0d"), Some(Tag::Byte(1)));
        assert_eq!(sign("65536.0f"), Some(Tag::Byte(1)));
        assert_eq!(sign("256"), Some(Tag::Byte(0)));
        assert_eq!(sign("257"), Some(Tag::Byte(1)));

        // `SignText.CODEC` still reads `has_glowing_text` through `Codec.BOOL`
        // (`doubleValue() != 0`), not `byteValue()`: 0.5 is true even though its
        // byte value is 0.
        let glow = |v: &str| {
            let out = canon(&format!(
                "{{id:\"minecraft:sign\",x:1,y:2,z:3,front_text:{{messages:[\"\",\"\",\"\",\"\"],has_glowing_text:{v}}}}}"
            ));
            out.get("front_text")
                .and_then(|t| t.get("has_glowing_text"))
                .cloned()
        };
        assert_eq!(glow("0.5d"), Some(Tag::Byte(1)));
        assert_eq!(glow("1e-50d"), Some(Tag::Byte(1)));
        assert_eq!(glow("0.0d"), Some(Tag::Byte(0)));

        // `BaseSpawner` reads Delay with `NumericTag.shortValue`: floats floor and
        // saturate into [-32768, 32767], integral tags keep their low 16 bits.
        let delay = |v: &str| {
            canon(&format!(
                "{{id:\"minecraft:mob_spawner\",x:1,y:2,z:3,Delay:{v}}}"
            ))
            .get("Delay")
            .cloned()
        };
        assert_eq!(delay("40000.0d"), Some(Tag::Short(32767)));
        assert_eq!(delay("-40000.5f"), Some(Tag::Short(-32768)));
        assert_eq!(delay("65536"), Some(Tag::Short(0)));
        assert_eq!(delay("65537"), Some(Tag::Short(1)));

        let spawner = canon(
            r#"{id:"minecraft:mob_spawner",x:1,y:2,z:3,MinSpawnDelay:40000.0f,SpawnRange:2147483648.0d}"#,
        );
        assert_eq!(spawner.get("MinSpawnDelay"), Some(&Tag::Short(-25536)));
        assert_eq!(spawner.get("SpawnRange"), Some(&Tag::Short(-1)));
    }

    #[test]
    fn every_type_has_defaults() {
        for id in TYPES.iter().chain(NEWEST.iter()) {
            let tag = snbt(&format!("{{id:\"{id}\",x:1,y:2,z:3}}"));
            let out = canonical(&tag).unwrap_or_else(|| panic!("{id}"));
            assert_eq!(out.get("id"), tag.get("id"));
            assert_eq!(out.get("keepPacked"), Some(&Tag::Byte(0)), "{id}");
            assert_eq!(
                out.get("components"),
                Some(&Tag::Compound(Compound::new())),
                "{id}"
            );
        }
        assert!(canonical(&snbt("{id:\"minecraft:nope\",x:1,y:2,z:3}")).is_none());
    }

    #[test]
    fn furnace_defaults_match_vanilla() {
        let out = canon("{id:\"minecraft:furnace\",x:1,y:2,z:3}");
        assert_eq!(out.get("cooking_total_time"), Some(&Tag::Int(0)));
        assert_eq!(out.get("speed_multiplier"), Some(&f32_tag(1.0)));
        assert_eq!(out.get("Items"), Some(&Tag::List(vec![])));
        assert_eq!(
            out.get("RecipesUsed"),
            Some(&Tag::Compound(Compound::new()))
        );
    }

    /// `PistonMovingBlockEntity.saveAdditional`: `facing` through
    /// `Direction.LEGACY_ID_CODEC` (a byte), `progress` a float.
    #[test]
    fn moving_piston_fields_match_vanilla() {
        let out = canon(
            "{id:\"minecraft:piston\",x:1,y:2,z:3,blockState:{Name:\"minecraft:stone\"},\
             facing:5,progress:0.5f,extending:1b,source:0b}",
        );
        assert_eq!(out.get("facing"), Some(&Tag::Byte(5)));
        assert_eq!(out.get("progress"), Some(&f32_tag(0.5)));
        assert_eq!(out.get("extending"), Some(&Tag::Byte(1)));
        assert_eq!(out.get("source"), Some(&Tag::Byte(0)));
        let fresh = canon("{id:\"minecraft:piston\",x:1,y:2,z:3}");
        assert_eq!(fresh.get("facing"), Some(&Tag::Byte(0)));
        assert_eq!(fresh.get("blockState"), Some(&string("minecraft:air")));
    }

    #[test]
    fn loot_table_replaces_items_and_zero_seed_is_omitted() {
        let out = canon(
            "{id:\"minecraft:chest\",x:1,y:2,z:3,LootTable:\"minecraft:chests/x\",LootTableSeed:0L,\
             Items:[{Slot:0b,id:\"minecraft:stone\",count:1}]}",
        );
        assert!(out.get("Items").is_none());
        assert!(out.get("LootTableSeed").is_none());
        assert_eq!(out.get("LootTable"), Some(&string("minecraft:chests/x")));
    }

    #[test]
    fn invalid_loot_table_leaves_items_intact() {
        let out = canon(
            "{id:\"minecraft:barrel\",x:1,y:2,z:3,LootTable:\"INVALID TABLE\",\
             Items:[{Slot:0b,id:\"minecraft:stone\",count:1}]}",
        );
        assert!(out.get("Items").is_some());
        assert!(out.get("LootTable").is_none());
    }

    #[test]
    fn items_are_validated_and_sorted_by_slot() {
        let out = canon(
            "{id:\"minecraft:hopper\",x:1,y:2,z:3,Items:[\
             {Slot:4b,id:\"minecraft:stone\",count:2},{Slot:5b,id:\"minecraft:stone\",count:1},\
             {Slot:0b,id:\"minecraft:air\",count:1},{Slot:1b,id:\"minecraft:dirt\"},\
             {Slot:2b,id:\"minecraft:dirt\",count:100}]}",
        );
        let Some(Tag::List(items)) = out.get("Items") else {
            panic!("items")
        };
        let slots: Vec<_> = items.iter().map(|i| i.get("Slot").cloned()).collect();
        assert_eq!(slots, vec![Some(Tag::Byte(1)), Some(Tag::Byte(4))]);
        assert_eq!(items[0].get("count"), Some(&Tag::Int(1)));
        assert_eq!(out.get("TransferCooldown"), Some(&Tag::Int(-1)));
    }

    #[test]
    fn plain_text_components_become_strings() {
        let out =
            canon("{id:\"minecraft:banner\",x:1,y:2,z:3,CustomName:{text:\"Flag\"},patterns:[]}");
        assert_eq!(out.get("CustomName"), Some(&string("Flag")));
        assert!(out.get("patterns").is_none());
        let styled =
            canon("{id:\"minecraft:banner\",x:1,y:2,z:3,CustomName:{text:\"F\",color:\"red\"}}");
        assert!(matches!(styled.get("CustomName"), Some(Tag::Compound(_))));
    }

    #[test]
    fn shulker_box_omits_empty_items_and_structure_block_clamps() {
        let shulker = canon("{id:\"minecraft:shulker_box\",x:1,y:2,z:3}");
        assert!(shulker.get("Items").is_none());
        let structure = canon("{id:\"minecraft:structure_block\",x:1,y:2,z:3,posX:99,sizeY:-4}");
        assert_eq!(structure.get("posX"), Some(&Tag::Int(48)));
        assert_eq!(structure.get("sizeY"), Some(&Tag::Int(0)));
        assert_eq!(structure.get("posY"), Some(&Tag::Int(1)));
        assert_eq!(structure.get("showboundingbox"), Some(&Tag::Byte(1)));
    }

    #[test]
    fn sign_side_needs_exactly_four_messages() {
        let ok = snbt("{messages:[\"a\",\"\",\"\",\"\"],color:\"red\",has_glowing_text:1b}");
        let side = sign_side(Some(&ok));
        assert_eq!(side.get("color"), Some(&string("red")));
        // A fifth line, or a bad entry among five, leaves the first 4 valid
        // lines with the colour (checked against the 26.3 codec).
        for kept in [
            "{messages:[\"a\",\"\",\"\",\"\",\"e\"],color:\"red\",has_glowing_text:1b}",
            "{messages:[\"a\",1,\"\",\"\",\"\"],color:\"red\",has_glowing_text:1b}",
        ] {
            let side = sign_side(Some(&snbt(kept)));
            assert_eq!(side.get("messages"), ok.get("messages"), "{kept}");
            assert_eq!(side.get("color"), Some(&string("red")), "{kept}");
        }
        for bad in [
            "{color:\"red\",has_glowing_text:1b}",
            "{messages:[\"a\",\"b\"],color:\"red\",has_glowing_text:1b}",
            "{messages:[\"a\",\"\",\"\",1],color:\"red\",has_glowing_text:1b}",
        ] {
            let side = sign_side(Some(&snbt(bad)));
            assert_eq!(side, sign_side(None), "{bad}");
            assert_eq!(side.get("color"), Some(&string("black")));
        }
    }

    #[test]
    fn canonical_is_idempotent() {
        for id in TYPES.iter().chain(NEWEST.iter()) {
            let once = canonical(&snbt(&format!("{{id:\"{id}\",x:1,y:2,z:3}}"))).expect("known");
            assert_eq!(canonical(&once).as_ref(), Some(&once), "{id}");
        }
    }

    #[test]
    fn overlay_keeps_unchanged_detail_and_takes_changes() {
        let original = snbt(
            "{id:\"minecraft:sign\",front_text:{messages:[{text:\"a\",color:\"red\"},\"\",\"\",\"\"]},\
             back_text:{messages:[\"x\",\"\",\"\",\"\"]},extra:1b}",
        );
        let loaded = snbt(
            "{id:\"minecraft:sign\",front_text:{messages:[\"a\",\"\",\"\",\"\"]},\
             back_text:{messages:[\"x\",\"\",\"\",\"\"]}}",
        );
        let current = snbt(
            "{id:\"minecraft:sign\",front_text:{messages:[\"a\",\"\",\"\",\"\"]},\
             back_text:{messages:[\"y\",\"\",\"\",\"\"]}}",
        );
        let merged = overlay(&original, &loaded, &current);
        assert_eq!(merged.get("front_text"), original.get("front_text"));
        assert_eq!(merged.get("back_text"), current.get("back_text"));
        assert_eq!(merged.get("extra"), original.get("extra"));
    }

    #[test]
    fn overlay_merges_container_slots() {
        let item = |slot: i8, count: i32, extra: &str| {
            snbt(&format!(
                "{{Slot:{slot}b,id:\"minecraft:stone\",count:{count}{extra}}}"
            ))
        };
        let original = Tag::compound([(
            "Items",
            Tag::List(vec![
                item(0, 1, ",components:{\"minecraft:lore\":[\"x\"]}"),
                item(1, 1, ""),
            ]),
        )]);
        let loaded = Tag::compound([("Items", Tag::List(vec![item(0, 1, ""), item(1, 1, "")]))]);
        let current = Tag::compound([("Items", Tag::List(vec![item(0, 1, ""), item(1, 5, "")]))]);
        let merged = overlay(&original, &loaded, &current);
        let Some(Tag::List(items)) = merged.get("Items") else {
            panic!("items")
        };
        assert!(
            items[0].get("components").is_some(),
            "slot 0 keeps its lore"
        );
        assert_eq!(items[1].get("count"), Some(&Tag::Int(5)));
    }
}

#[cfg(test)]
mod pot_template_tests {
    use super::*;
    use horizon_core::nbt::parse_snbt;

    #[test]
    fn decorated_pot_string_template_load_save_uses_item_compound() {
        let parse = |s: &str| parse_snbt(s).expect("valid input NBT").0;
        let input = |front: &str| {
            let mut tag = parse(
                r#"{id:"minecraft:decorated_pot",x:4,y:200,z:4,sherds:{back:{id:"minecraft:brick"},right:{id:"minecraft:archer_pottery_sherd"}},item:{id:"minecraft:wheat",count:3,components:{"minecraft:custom_name":"H290 item"}}}"#,
            );
            let Tag::Compound(root) = &mut tag else {
                unreachable!()
            };
            let Some(Tag::Compound(sides)) = root.get_mut(&"sherds".into()) else {
                unreachable!()
            };
            sides.insert("front".into(), parse(front));
            tag
        };
        let other_fields = |loaded: &Tag, saved: &Tag| {
            assert_eq!(saved.get("id"), loaded.get("id"));
            for key in ["x", "y", "z", "item"] {
                assert_eq!(saved.get(key), loaded.get(key), "{key}");
            }
            let loaded_sides = loaded.get("sherds").unwrap();
            let saved_sides = saved.get("sherds").unwrap();
            for side in ["back", "right"] {
                assert_eq!(saved_sides.get(side), loaded_sides.get(side), "{side}");
            }
            assert_eq!(saved_sides.get("left"), None);
        };
        let plain = r#"{id:"minecraft:angler_pottery_sherd"}"#;
        let defaults = r#"{id:"minecraft:angler_pottery_sherd",count:1,components:{}}"#;
        let rich = r#"{id:"minecraft:angler_pottery_sherd",count:3,components:{"minecraft:custom_data":{h290:1},"minecraft:custom_name":"H290 sherd"}}"#;
        // Actual canonical load/save entry, not the private template helper.
        for (front, expected) in [(plain, plain), (defaults, plain), (rich, rich)] {
            let loaded = input(front);
            let original = loaded.clone();
            let saved = canonical(&loaded).expect("actual decorated-pot codec");
            other_fields(&loaded, &saved);
            assert_eq!(
                saved.get("sherds").unwrap().get("front"),
                Some(&parse(expected))
            );
            assert_eq!(canonical(&saved).as_ref(), Some(&saved));
            assert_eq!(loaded, original, "read-only canonicalization");
        }
        println!(
            "H290 actual canonical compound/default/count/components, other sides/item/name and idempotency controls admitted"
        );
        let loaded = input(r#""minecraft:angler_pottery_sherd""#);
        let original = loaded.clone();
        let saved = canonical(&loaded).expect("actual decorated-pot codec");
        other_fields(&loaded, &saved);
        assert_eq!(loaded, original, "read-only canonicalization");
        assert_eq!(
            saved.get("sherds").unwrap().get("front"),
            Some(&parse(plain)),
            "string template must save the primary item compound",
        );
        assert_eq!(canonical(&saved).as_ref(), Some(&saved));
    }
}
