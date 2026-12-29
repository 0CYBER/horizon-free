//! `ItemPredicate` over saved component values: the 15 `DataComponentPredicates`,
//! component presence, and the nested predicates of containers and bundles.
//! The `/clear` family and the loot tables' `filtered` function test through it.

use horizon_core::nbt::{Compound, JavaString, Tag, compare_nbt};

pub const MAX_NESTING_DEPTH: usize = 16;

/// The stacks and registries an item predicate reads.
pub trait ItemLookup {
    type Stack;
    fn item<'a>(&self, stack: &'a Self::Stack) -> &'a str;
    fn count(&self, stack: &Self::Stack) -> i64;
    /// `DataComponentGetter.get`: the stack's own value, else its item's default.
    fn component(&self, stack: &Self::Stack, id: &str) -> Option<Tag>;
    fn has_component(&self, stack: &Self::Stack, id: &str) -> bool {
        self.component(stack, id).is_some()
    }
    /// A saved `ItemStackTemplate`, from a container or a bundle.
    fn stack(&self, template: &Tag) -> Option<Self::Stack>;
    /// Whether `tag` of `registry` (its directory name) holds `id`.
    fn in_tag(&self, registry: &str, tag: &str, id: &str) -> bool;
    /// A whole SNBT text as a tag.
    fn snbt(&self, text: &str) -> Option<Tag>;
    /// `Objects.equals` on two decoded values of the component `id`.
    fn component_equals(&self, id: &str, have: &Tag, want: &Tag, depth: usize) -> bool;
    /// `MutableComponent.equals`.
    fn text_equals(&self, a: &Tag, b: &Tag) -> bool;
}

/// `NbtOps.getBooleanValue`: every numeric tag is true unless its double value
/// is zero (`NaN` and fractions are true; `-0.0` is false).
pub fn nbt_bool(tag: &Tag) -> Option<bool> {
    Some(match tag {
        Tag::Byte(v) => *v != 0,
        Tag::Short(v) => *v != 0,
        Tag::Int(v) => *v != 0,
        Tag::Long(v) => *v != 0,
        Tag::Float(bits) => f32::from_bits(*bits) != 0.0,
        Tag::Double(bits) => f64::from_bits(*bits) != 0.0,
        _ => return None,
    })
}

pub fn canonical_id(raw: &str) -> String {
    horizon_core::identifier::Identifier::parse(raw)
        .map(|id| id.to_string())
        .unwrap_or_else(|_| {
            if raw.contains(':') {
                raw.to_owned()
            } else {
                format!("minecraft:{raw}")
            }
        })
}

pub fn tag_str(tag: &Tag) -> Option<String> {
    match tag {
        Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}

/// Java `Number.intValue` conversion used by `Codec.INT` via `NbtOps`.
pub fn int_of(tag: &Tag) -> Option<i64> {
    Some(match tag {
        Tag::Byte(v) => i64::from(*v),
        Tag::Short(v) => i64::from(*v),
        Tag::Int(v) => i64::from(*v),
        Tag::Long(v) => i64::from(*v as i32),
        Tag::Float(bits) => i64::from(f32::from_bits(*bits) as i32),
        Tag::Double(bits) => i64::from(f64::from_bits(*bits) as i32),
        _ => return None,
    })
}

/// Vanilla `ExtraCodecs.UNSIGNED_BYTE` (`0..=255`).
/// Horizon serializes `u8` fields like `flight_duration` as `Tag::Byte(v as i8)`,
/// so `128..=255` arrives as negative `i8` bytes and must be read unsigned (`*b as u8`).
pub fn unsigned_byte_of(tag: &Tag) -> Option<u8> {
    match tag {
        Tag::Byte(b) => Some(*b as u8),
        other => u8::try_from(int_of(other)?).ok(),
    }
}

/// Java `Number.doubleValue` conversion used by `Codec.DOUBLE` via `NbtOps`.
pub fn double_of(tag: &Tag) -> Option<f64> {
    Some(match tag {
        Tag::Byte(v) => f64::from(*v),
        Tag::Short(v) => f64::from(*v),
        Tag::Int(v) => f64::from(*v),
        Tag::Long(v) => *v as f64,
        Tag::Float(bits) => f64::from(f32::from_bits(*bits)),
        Tag::Double(bits) => f64::from_bits(*bits),
        _ => return None,
    })
}

/// `MinMaxBounds.Ints.matches`: exact numeric tag or `{min?, max?}`.
pub fn matches_int_bounds(value: i64, bounds: &Tag) -> bool {
    match bounds {
        Tag::Compound(c) => {
            let min = match c.get(&"min".into()) {
                Some(v) => match int_of(v) {
                    Some(n) => Some(n),
                    None => return false,
                },
                None => None,
            };
            let max = match c.get(&"max".into()) {
                Some(v) => match int_of(v) {
                    Some(n) => Some(n),
                    None => return false,
                },
                None => None,
            };
            if let (Some(lo), Some(hi)) = (min, max)
                && lo > hi
            {
                return false;
            }
            min.is_none_or(|lo| value >= lo) && max.is_none_or(|hi| value <= hi)
        }
        other => int_of(other).is_some_and(|exact| value == exact),
    }
}

fn is_any_int_bounds(bounds: &Tag) -> bool {
    matches!(bounds, Tag::Compound(c) if c.get(&"min".into()).is_none() && c.get(&"max".into()).is_none())
}

/// `MinMaxBounds.Doubles.matches`: exact numeric tag or `{min?, max?}`.
fn matches_double_bounds(value: f64, bounds: &Tag) -> bool {
    match bounds {
        Tag::Compound(c) => {
            let min = match c.get(&"min".into()) {
                Some(v) => match double_of(v) {
                    Some(n) => Some(n),
                    None => return false,
                },
                None => None,
            };
            let max = match c.get(&"max".into()) {
                Some(v) => match double_of(v) {
                    Some(n) => Some(n),
                    None => return false,
                },
                None => None,
            };
            if let (Some(lo), Some(hi)) = (min, max)
                && lo > hi
            {
                return false;
            }
            min.is_none_or(|lo| value >= lo) && max.is_none_or(|hi| value <= hi)
        }
        other => double_of(other).is_some_and(|exact| value == exact),
    }
}

/// `HolderSet.contains`: `"#tag"`, `"id"`, or `["id", ...]`.
fn holder_set_matches<L: ItemLookup>(env: &L, registry: &str, set: &Tag, candidate: &str) -> bool {
    let candidate = canonical_id(candidate);
    match set {
        Tag::String(raw) => {
            let text = raw.to_string_lossy();
            if let Some(tag_raw) = text.strip_prefix('#') {
                env.in_tag(
                    registry.strip_prefix("minecraft:").unwrap_or(registry),
                    tag_raw,
                    &candidate,
                )
            } else {
                canonical_id(&text) == candidate
            }
        }
        Tag::List(items) => items
            .iter()
            .filter_map(tag_str)
            .any(|id| canonical_id(&id) == candidate),
        Tag::ByteArray(v) if v.is_empty() => false,
        Tag::IntArray(v) if v.is_empty() => false,
        Tag::LongArray(v) if v.is_empty() => false,
        _ => false,
    }
}

/// A predicate read from JSON, where a number in an item's own data has two readings: vanilla's
/// smallest type, and the plain int or double that items made by earlier versions hold. Where the
/// plain one lacks something (SNBT text stays text in it), the typed one stands in. Each component
/// of each item is held against either, before anything is counted.
#[derive(Clone, Copy)]
struct Readings<'a> {
    typed: &'a Tag,
    plain: &'a Tag,
}

impl<'a> Readings<'a> {
    /// A predicate with one reading: NBT.
    fn one(tag: &'a Tag) -> Self {
        Self {
            typed: tag,
            plain: tag,
        }
    }
    fn field(self, key: &str) -> Option<Self> {
        let typed = self.typed.get(key)?;
        let plain = self.plain.get(key).unwrap_or(typed);
        Some(Self { typed, plain })
    }
    /// The entries of a compound; `None` for any other tag.
    fn entries(self) -> Option<impl Iterator<Item = (&'a JavaString, Self)>> {
        let Tag::Compound(typed) = self.typed else {
            return None;
        };
        Some(typed.iter().map(move |(key, typed)| {
            let plain = match self.plain {
                Tag::Compound(plain) => plain.get(key),
                _ => None,
            };
            let plain = plain.unwrap_or(typed);
            (key, Self { typed, plain })
        }))
    }
    /// The elements of a list; `None` for any other tag.
    fn elements(self) -> Option<impl Iterator<Item = Self>> {
        let plain = list_slice(self.plain).unwrap_or(&[]);
        let elements = list_slice(self.typed)?.iter().enumerate();
        Some(elements.map(move |(i, typed)| Self {
            typed,
            plain: plain.get(i).unwrap_or(typed),
        }))
    }
    fn any(self, test: impl Fn(&Tag) -> bool) -> bool {
        test(self.typed) || (self.plain != self.typed && test(self.plain))
    }
}

/// `CollectionPredicate.test`: `contains`, `count`, and `size`.
fn matches_collection<T>(pred: &Tag, elements: &[T], test_elem: impl Fn(&Tag, &T) -> bool) -> bool {
    matches_collection_readings(Readings::one(pred), elements, |p, elem| {
        test_elem(p.typed, elem)
    })
}

/// [`matches_collection`] for a predicate with two readings.
fn matches_collection_readings<T>(
    pred: Readings,
    elements: &[T],
    test_elem: impl Fn(Readings, &T) -> bool,
) -> bool {
    let Tag::Compound(c) = pred.typed else {
        return false;
    };
    if let Some(contains) = pred.field("contains") {
        let Some(mut tests) = contains.elements() else {
            return false;
        };
        // `CollectionContentsPredicate.Multiple`: every predicate must match at
        // least one element (a single element may satisfy multiple predicates).
        if !tests.all(|p| elements.iter().any(|elem| test_elem(p, elem))) {
            return false;
        }
    }
    if let Some(counts) = pred.field("count") {
        let Some(entries) = counts.elements() else {
            return false;
        };
        for entry in entries {
            let (Some(test_p), Some(bound)) = (entry.field("test"), entry.field("count")) else {
                return false;
            };
            let matched = elements.iter().filter(|e| test_elem(test_p, e)).count() as i64;
            if !matches_int_bounds(matched, bound.typed) {
                return false;
            }
        }
    }
    if let Some(size) = c.get(&"size".into())
        && !matches_int_bounds(elements.len() as i64, size)
    {
        return false;
    }
    true
}

pub fn list_slice(tag: &Tag) -> Option<&[Tag]> {
    match tag {
        Tag::List(items) => Some(items.as_slice()),
        Tag::ByteArray(v) if v.is_empty() => Some(&[]),
        Tag::IntArray(v) if v.is_empty() => Some(&[]),
        Tag::LongArray(v) if v.is_empty() => Some(&[]),
        _ => None,
    }
}

/// One `DataComponentPredicate` of the `predicates` map, by its type id.
pub fn eval_sub_predicate<L: ItemLookup>(
    env: &L,
    stack: &L::Stack,
    id: &str,
    pred: &Tag,
    depth: usize,
) -> bool {
    eval_readings(env, stack, id, Readings::one(pred), depth)
}

/// [`eval_sub_predicate`] for a predicate from JSON whose numbers have two readings: vanilla's
/// smallest type, and the plain ints and doubles of items made by earlier versions. An item that
/// fits either counts once.
pub fn eval_json_sub_predicate<L: ItemLookup>(
    env: &L,
    stack: &L::Stack,
    id: &str,
    typed: &Tag,
    plain: &Tag,
) -> bool {
    eval_readings(env, stack, id, Readings { typed, plain }, 0)
}

fn eval_readings<L: ItemLookup>(
    env: &L,
    stack: &L::Stack,
    id: &str,
    readings: Readings,
    depth: usize,
) -> bool {
    if depth > MAX_NESTING_DEPTH {
        return false;
    }
    // Only an item's own data tells the readings apart.
    let pred = readings.typed;
    match id {
        "minecraft:count" => matches_int_bounds(env.count(stack), pred),
        // `CustomDataPredicate` -> `NbtPredicate.matches(DataComponentGetter)`:
        // `getter.getOrDefault(DataComponents.CUSTOM_DATA, CustomData.EMPTY).matchedBy(tag)`.
        "minecraft:custom_data" => {
            let actual = match env.component(stack, "minecraft:custom_data") {
                None => Tag::Compound(Compound::new()),
                Some(c @ Tag::Compound(_)) => c,
                Some(Tag::String(s)) => match env.snbt(&s.to_string_lossy()) {
                    Some(c @ Tag::Compound(_)) => c,
                    _ => return false,
                },
                Some(_) => return false,
            };
            match pred {
                Tag::Compound(_) => readings.any(|pattern| compare_nbt(pattern, Some(&actual))),
                Tag::String(s) => {
                    let pattern = env.snbt(&s.to_string_lossy());
                    matches!(pattern, Some(p @ Tag::Compound(_)) if compare_nbt(&p, Some(&actual)))
                }
                _ => false,
            }
        }
        // `DamagePredicate.matches(DataComponentGetter)`:
        // requires `DAMAGE` present; `maxDamage = getOrDefault(MAX_DAMAGE, 0)`;
        // checks `durability.matches(maxDamage - damage)` and `damage.matches(damage)`.
        "minecraft:damage" => {
            let Tag::Compound(c) = pred else {
                return false;
            };
            let Some(damage_tag) = env.component(stack, "minecraft:damage") else {
                return false;
            };
            let Some(damage) = int_of(&damage_tag) else {
                return false;
            };
            let max_damage = env
                .component(stack, "minecraft:max_damage")
                .and_then(|v| int_of(&v))
                .unwrap_or(0);
            let durability = max_damage - damage;
            c.get(&"durability".into())
                .is_none_or(|b| matches_int_bounds(durability, b))
                && c.get(&"damage".into())
                    .is_none_or(|b| matches_int_bounds(damage, b))
        }
        // `EnchantmentsPredicate$Enchantments` / `StoredEnchantments`:
        // `SingleComponentItemPredicate` (component must exist), then every
        // `EnchantmentPredicate` in the list must be `containedIn(enchantments)`.
        "minecraft:enchantments" | "minecraft:stored_enchantments" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            let Some(entries) = list_slice(pred) else {
                return false;
            };
            let levels = extract_enchantment_levels(&have);
            entries
                .iter()
                .all(|ep| matches_enchantment_predicate(env, ep, &levels))
        }
        // `PotionsPredicate` (26.3): `{potions?: HolderSet<Potion>, effects?: CollectionPredicate}`.
        "minecraft:potion_contents" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            matches_potions_predicate(env, pred, &have)
        }
        // `ContainerPredicate`: `{items?: CollectionPredicate<ItemPredicate>}` over nonEmptyItems.
        "minecraft:container" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            if !matches!(pred, Tag::Compound(_)) {
                return false;
            }
            let Some(items_pred) = readings.field("items") else {
                return true;
            };
            let items = extract_container_items(env, &have);
            matches_collection_readings(items_pred, &items, |ip, item_stack| {
                matches_item_predicate(env, ip, item_stack, depth + 1)
            })
        }
        // `BundlePredicate`: `{items?: CollectionPredicate<ItemPredicate>}` over bundle items.
        "minecraft:bundle_contents" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            if !matches!(pred, Tag::Compound(_)) {
                return false;
            }
            let Some(items_pred) = readings.field("items") else {
                return true;
            };
            let items = extract_bundle_items(env, &have);
            matches_collection_readings(items_pred, &items, |ip, item_stack| {
                matches_item_predicate(env, ip, item_stack, depth + 1)
            })
        }
        // `FireworkExplosionPredicate`: `{shape?, has_twinkle?, has_trail?}`.
        "minecraft:firework_explosion" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            matches_firework_explosion_predicate(pred, &have)
        }
        // `FireworksPredicate`: `{explosions?: CollectionPredicate, flight_duration?: Ints}`.
        "minecraft:fireworks" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            let (Tag::Compound(pc), Tag::Compound(hc)) = (pred, &have) else {
                return false;
            };
            let flight = match hc.get(&"flight_duration".into()) {
                Some(v) => match unsigned_byte_of(v) {
                    Some(n) => i64::from(n),
                    None => return false,
                },
                None => 0,
            };
            let explosions = hc
                .get(&"explosions".into())
                .and_then(list_slice)
                .unwrap_or(&[]);
            pc.get(&"explosions".into()).is_none_or(|ep| {
                matches_collection(ep, explosions, matches_firework_explosion_predicate)
            }) && pc
                .get(&"flight_duration".into())
                .is_none_or(|b| matches_int_bounds(flight, b))
        }
        // `WritableBookPredicate`: `{pages?: CollectionPredicate<String>}` against raw page text.
        "minecraft:writable_book_content" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            let (Tag::Compound(pc), Tag::Compound(hc)) = (pred, &have) else {
                return false;
            };
            let Some(pages_pred) = pc.get(&"pages".into()) else {
                return true;
            };
            let pages: Vec<String> = hc
                .get(&"pages".into())
                .and_then(list_slice)
                .unwrap_or(&[])
                .iter()
                .filter_map(filterable_raw_str)
                .collect();
            matches_collection(pages_pred, &pages, |want, raw| {
                tag_str(want).is_some_and(|w| w == *raw)
            })
        }
        // `WrittenBookPredicate`: `{pages?, author?, title?, generation?, resolved?}`.
        "minecraft:written_book_content" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            let (Tag::Compound(pc), Tag::Compound(hc)) = (pred, &have) else {
                return false;
            };
            if let Some(want_author) = pc.get(&"author".into()) {
                let have_author = hc.get(&"author".into()).and_then(tag_str);
                if tag_str(want_author) != have_author {
                    return false;
                }
            }
            if let Some(want_title) = pc.get(&"title".into()) {
                let have_title = hc.get(&"title".into()).and_then(filterable_raw_str);
                if tag_str(want_title) != have_title {
                    return false;
                }
            }
            let generation = hc.get(&"generation".into()).and_then(int_of).unwrap_or(0);
            if pc
                .get(&"generation".into())
                .is_some_and(|b| !matches_int_bounds(generation, b))
            {
                return false;
            }
            if let Some(want_resolved) = pc.get(&"resolved".into()) {
                let have_resolved = hc
                    .get(&"resolved".into())
                    .and_then(nbt_bool)
                    .unwrap_or(false);
                if nbt_bool(want_resolved) != Some(have_resolved) {
                    return false;
                }
            }
            if let Some(pages_pred) = pc.get(&"pages".into()) {
                let pages: Vec<Tag> = hc
                    .get(&"pages".into())
                    .and_then(list_slice)
                    .unwrap_or(&[])
                    .iter()
                    .map(filterable_raw_tag)
                    .collect();
                if !matches_collection(pages_pred, &pages, |a, b| env.text_equals(a, b)) {
                    return false;
                }
            }
            true
        }
        // `AttributeModifiersPredicate`: `{modifiers?: CollectionPredicate<EntryPredicate>}`.
        "minecraft:attribute_modifiers" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            let Tag::Compound(pc) = pred else {
                return false;
            };
            let Some(mods_pred) = pc.get(&"modifiers".into()) else {
                return true;
            };
            let entries = extract_attribute_modifiers(&have);
            matches_collection(mods_pred, &entries, |ep, entry| {
                matches_attribute_entry_predicate(env, ep, entry)
            })
        }
        // `TrimPredicate`: `{material?: HolderSet<TrimMaterial>, pattern?: HolderSet<TrimPattern>}`.
        "minecraft:trim" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            let (Tag::Compound(pc), Tag::Compound(hc)) = (pred, &have) else {
                return false;
            };
            if let Some(mat_set) = pc.get(&"material".into()) {
                let Some(mat) = hc.get(&"material".into()).and_then(tag_str) else {
                    return false;
                };
                if !holder_set_matches(env, "minecraft:trim_material", mat_set, &mat) {
                    return false;
                }
            }
            if let Some(pat_set) = pc.get(&"pattern".into()) {
                let Some(pat) = hc.get(&"pattern".into()).and_then(tag_str) else {
                    return false;
                };
                if !holder_set_matches(env, "minecraft:trim_pattern", pat_set, &pat) {
                    return false;
                }
            }
            true
        }
        // `JukeboxPlayablePredicate`: `{song?: HolderSet<JukeboxSong>}`.
        "minecraft:jukebox_playable" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            let Tag::Compound(pc) = pred else {
                return false;
            };
            let Some(song_set) = pc.get(&"song".into()) else {
                return true;
            };
            let song = match &have {
                Tag::String(s) => Some(s.to_string_lossy()),
                Tag::Compound(c) => c.get(&"song".into()).and_then(tag_str),
                _ => None,
            };
            song.is_some_and(|s| holder_set_matches(env, "minecraft:jukebox_song", song_set, &s))
        }
        // `VillagerTypePredicate`: `HolderSet<VillagerType>` directly.
        "minecraft:villager/variant" => {
            let Some(have) = env.component(stack, id) else {
                return false;
            };
            tag_str(&have)
                .is_some_and(|v| holder_set_matches(env, "minecraft:villager_type", pred, &v))
        }
        // `ItemPredicateArgument.createComponentExistencePredicate`:
        // any non-predicate `DataComponentType` used with `~{}` checks `stack.has(type)`.
        _ => matches!(pred, Tag::Compound(_)) && env.has_component(stack, id),
    }
}

fn extract_enchantment_levels(tag: &Tag) -> Vec<(String, i64)> {
    let Tag::Compound(map) = tag else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(k, v)| {
            let lvl = int_of(v)?;
            (lvl > 0).then(|| (canonical_id(&k.to_string_lossy()), lvl))
        })
        .collect()
}

/// `EnchantmentPredicate.containedIn(ItemEnchantments)`.
fn matches_enchantment_predicate<L: ItemLookup>(
    env: &L,
    pred: &Tag,
    levels: &[(String, i64)],
) -> bool {
    let Tag::Compound(c) = pred else {
        return false;
    };
    let level_bound = c.get(&"levels".into());
    if let Some(ench_set) = c.get(&"enchantments".into()) {
        return levels.iter().any(|(id, lvl)| {
            *lvl != 0
                && holder_set_matches(env, "minecraft:enchantment", ench_set, id)
                && level_bound.is_none_or(|b| matches_int_bounds(*lvl, b))
        });
    }
    if let Some(bound) = level_bound
        && !is_any_int_bounds(bound)
    {
        return levels
            .iter()
            .any(|(_, lvl)| matches_int_bounds(*lvl, bound));
    }
    !levels.is_empty()
}

struct EffectInstance {
    id: String,
    amplifier: i64,
    duration: i64,
    ambient: bool,
    visible: bool,
}

fn extract_potion_contents(have: &Tag) -> (Option<String>, Vec<EffectInstance>) {
    let (potion_id, custom_list) = match have {
        Tag::String(s) => (Some(canonical_id(&s.to_string_lossy())), None),
        Tag::Compound(c) => (
            c.get(&"potion".into())
                .and_then(tag_str)
                .map(|s| canonical_id(&s)),
            c.get(&"custom_effects".into()).and_then(list_slice),
        ),
        _ => (None, None),
    };
    let mut effects = Vec::new();
    if let Some(pid) = potion_id.as_deref()
        && let Some(def) = crate::potions::potion(pid)
    {
        for (eid, dur, amp) in def.effects {
            effects.push(EffectInstance {
                id: canonical_id(eid),
                amplifier: i64::from(*amp),
                duration: i64::from(*dur),
                ambient: false,
                visible: true,
            });
        }
    }
    for entry in custom_list.unwrap_or(&[]) {
        let Tag::Compound(ec) = entry else {
            continue;
        };
        let Some(eid) = ec.get(&"id".into()).and_then(tag_str) else {
            continue;
        };
        effects.push(EffectInstance {
            id: canonical_id(&eid),
            amplifier: ec
                .get(&"amplifier".into())
                .and_then(unsigned_byte_of)
                .map_or(0, i64::from),
            duration: ec.get(&"duration".into()).and_then(int_of).unwrap_or(0),
            ambient: ec
                .get(&"ambient".into())
                .and_then(nbt_bool)
                .unwrap_or(false),
            visible: ec
                .get(&"show_particles".into())
                .and_then(nbt_bool)
                .unwrap_or(true),
        });
    }
    (potion_id, effects)
}

fn matches_potions_predicate<L: ItemLookup>(env: &L, pred: &Tag, have: &Tag) -> bool {
    let Tag::Compound(pc) = pred else {
        return false;
    };
    let (potion_id, effects) = extract_potion_contents(have);
    if let Some(potions_set) = pc.get(&"potions".into()) {
        let Some(pid) = potion_id.as_deref() else {
            return false;
        };
        if !holder_set_matches(env, "minecraft:potion", potions_set, pid) {
            return false;
        }
    }
    if let Some(effects_pred) = pc.get(&"effects".into()) {
        return matches_collection(effects_pred, &effects, matches_mob_effects_predicate);
    }
    true
}

/// `MobEffectsPredicate.test(MobEffectInstance)`: looks up `inst.getEffect()` in `effectMap`.
fn matches_mob_effects_predicate(pred: &Tag, inst: &EffectInstance) -> bool {
    let Tag::Compound(map) = pred else {
        return false;
    };
    let Some((_, entry)) = map
        .iter()
        .find(|(k, _)| canonical_id(&k.to_string_lossy()) == inst.id)
    else {
        return false;
    };
    let Tag::Compound(ec) = entry else {
        return false;
    };
    ec.get(&"amplifier".into())
        .is_none_or(|b| matches_int_bounds(inst.amplifier, b))
        && ec
            .get(&"duration".into())
            .is_none_or(|b| matches_int_bounds(inst.duration, b))
        && ec
            .get(&"ambient".into())
            .is_none_or(|b| nbt_bool(b) == Some(inst.ambient))
        && ec
            .get(&"visible".into())
            .is_none_or(|b| nbt_bool(b) == Some(inst.visible))
}

fn extract_container_items<L: ItemLookup>(env: &L, have: &Tag) -> Vec<L::Stack> {
    list_slice(have)
        .unwrap_or(&[])
        .iter()
        .filter_map(|entry| {
            let item_tag = entry.get("item")?;
            env.stack(item_tag)
        })
        .filter(|stack| env.count(stack) > 0 && env.item(stack) != "minecraft:air")
        .collect()
}

fn extract_bundle_items<L: ItemLookup>(env: &L, have: &Tag) -> Vec<L::Stack> {
    list_slice(have)
        .unwrap_or(&[])
        .iter()
        .filter_map(|tag| env.stack(tag))
        .filter(|stack| env.count(stack) > 0 && env.item(stack) != "minecraft:air")
        .collect()
}

/// `ItemPredicate.test(ItemInstance)` as encoded in NBT (`ContainerPredicate`, `BundlePredicate`).
fn matches_item_predicate<L: ItemLookup>(
    env: &L,
    pred: Readings,
    stack: &L::Stack,
    depth: usize,
) -> bool {
    if depth > MAX_NESTING_DEPTH {
        return false;
    }
    if let Some(items_set) = pred.field("items")
        && !holder_set_matches(env, "minecraft:item", items_set.typed, env.item(stack))
    {
        return false;
    }
    matches_stack_readings(env, pred, stack, depth)
}

/// `ItemPredicate.test` after its `items`: the count, then `DataComponentMatchers.test`.
pub fn matches_stack<L: ItemLookup>(env: &L, pred: &Tag, stack: &L::Stack, depth: usize) -> bool {
    matches_stack_readings(env, Readings::one(pred), stack, depth)
}

fn matches_stack_readings<L: ItemLookup>(
    env: &L,
    pred: Readings,
    stack: &L::Stack,
    depth: usize,
) -> bool {
    if !matches!(pred.typed, Tag::Compound(_)) {
        return false;
    }
    if let Some(count_bound) = pred.field("count")
        && !matches_int_bounds(env.count(stack), count_bound.typed)
    {
        return false;
    }
    if let Some(exact) = pred.field("components") {
        let Some(components) = exact.entries() else {
            return false;
        };
        for (k, want) in components {
            let id = canonical_id(&k.to_string_lossy());
            let Some(have) = env.component(stack, &id) else {
                return false;
            };
            if !want.any(|want| env.component_equals(&id, &have, want, depth + 1)) {
                return false;
            }
        }
    }
    if let Some(partial) = pred.field("predicates") {
        let Some(predicates) = partial.entries() else {
            return false;
        };
        for (k, sub_pred) in predicates {
            let id = canonical_id(&k.to_string_lossy());
            if !eval_readings(env, stack, &id, sub_pred, depth + 1) {
                return false;
            }
        }
    }
    true
}

fn matches_firework_explosion_predicate(pred: &Tag, have: &Tag) -> bool {
    let (Tag::Compound(pc), Tag::Compound(hc)) = (pred, have) else {
        return false;
    };
    if let Some(shape) = pc.get(&"shape".into())
        && tag_str(shape) != hc.get(&"shape".into()).and_then(tag_str)
    {
        return false;
    }
    if let Some(twinkle) = pc.get(&"has_twinkle".into()) {
        let actual = hc
            .get(&"has_twinkle".into())
            .and_then(nbt_bool)
            .unwrap_or(false);
        if nbt_bool(twinkle) != Some(actual) {
            return false;
        }
    }
    if let Some(trail) = pc.get(&"has_trail".into()) {
        let actual = hc
            .get(&"has_trail".into())
            .and_then(nbt_bool)
            .unwrap_or(false);
        if nbt_bool(trail) != Some(actual) {
            return false;
        }
    }
    true
}

fn filterable_raw_str(tag: &Tag) -> Option<String> {
    match tag {
        Tag::String(s) => Some(s.to_string_lossy()),
        Tag::Compound(c) => c.get(&"raw".into()).and_then(tag_str),
        _ => None,
    }
}

fn filterable_raw_tag(tag: &Tag) -> Tag {
    match tag {
        Tag::Compound(c) => c.get(&"raw".into()).cloned().unwrap_or_else(|| tag.clone()),
        _ => tag.clone(),
    }
}

struct AttributeEntry {
    attribute: String,
    id: String,
    amount: f64,
    operation: String,
    slot: String,
}

fn extract_attribute_modifiers(have: &Tag) -> Vec<AttributeEntry> {
    let list = match have {
        Tag::Compound(c) => c.get(&"modifiers".into()).and_then(list_slice),
        _ => list_slice(have),
    };
    list.unwrap_or(&[])
        .iter()
        .filter_map(|entry| {
            let Tag::Compound(ec) = entry else {
                return None;
            };
            let attribute = canonical_id(&ec.get(&"type".into()).and_then(tag_str)?);
            let id = canonical_id(&ec.get(&"id".into()).and_then(tag_str)?);
            let amount = double_of(ec.get(&"amount".into())?)?;
            let operation = ec.get(&"operation".into()).and_then(tag_str)?;
            let slot = ec
                .get(&"slot".into())
                .and_then(tag_str)
                .unwrap_or_else(|| "any".to_owned());
            Some(AttributeEntry {
                attribute,
                id,
                amount,
                operation,
                slot,
            })
        })
        .collect()
}

fn matches_attribute_entry_predicate<L: ItemLookup>(
    env: &L,
    pred: &Tag,
    entry: &AttributeEntry,
) -> bool {
    let Tag::Compound(c) = pred else {
        return false;
    };
    if let Some(attr) = c.get(&"attribute".into())
        && !holder_set_matches(env, "minecraft:attribute", attr, &entry.attribute)
    {
        return false;
    }
    if let Some(id) = c.get(&"id".into())
        && tag_str(id).map(|s| canonical_id(&s)).as_deref() != Some(entry.id.as_str())
    {
        return false;
    }
    if let Some(amount) = c.get(&"amount".into())
        && !matches_double_bounds(entry.amount, amount)
    {
        return false;
    }
    if let Some(op) = c.get(&"operation".into())
        && tag_str(op).as_deref() != Some(entry.operation.as_str())
    {
        return false;
    }
    if let Some(slot) = c.get(&"slot".into())
        && tag_str(slot).as_deref() != Some(entry.slot.as_str())
    {
        return false;
    }
    true
}
