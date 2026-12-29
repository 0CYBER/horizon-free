//! The loot functions this engine leaves to the world's loot engine
//! (`horizon_world::loot`), and the map search an `exploration_map` leaves to the game.
use super::*;
use horizon_core::nbt::{Compound, JavaString, Tag};
use horizon_core::random::LegacyRandom;
use horizon_world::loot::{ExplorationMap, LootData, LootStack, nesting};
use std::sync::{RwLock, Weak};

/// The `custom_data` key holding an exploration map's search until the game runs it
/// (vanilla runs `ExplorationMapFunction` during the roll; the search needs the level).
const PENDING_MAP: &str = "horizon:exploration_map";
const CUSTOM_DATA: &str = "minecraft:custom_data";
/// Marks a search that the piece of the stack split off before this one does for both.
const SHARED: &str = "shared";

/// Keeps `search` in the item's `minecraft:custom_data` (which vanilla loads as is).
pub fn put_pending_map(item: &mut ItemStack, search: &ExplorationMap) {
    let fields = [
        (
            "destination",
            Tag::String(search.destination.as_str().into()),
        ),
        ("decoration", Tag::String(search.decoration.as_str().into())),
        ("zoom", Tag::Byte(search.zoom as i8)),
        ("search_radius", Tag::Int(search.search_radius)),
        (
            "skip_existing_chunks",
            Tag::Byte(i8::from(search.skip_existing_chunks)),
        ),
        ("required", Tag::Byte(i8::from(search.required))),
    ];
    let data = item.data_mut();
    let mut custom = match data.other(CUSTOM_DATA) {
        Some(Tag::Compound(custom)) => custom.clone(),
        _ => Compound::new(),
    };
    custom.insert(PENDING_MAP.into(), Tag::compound(fields));
    data.set_other(CUSTOM_DATA, Some(Tag::Compound(custom)));
}

/// The exploration map search an item still waits for, removed from it.
pub fn take_pending_map(item: &mut ItemStack) -> Option<ExplorationMap> {
    if !has_pending_map(item) {
        return None;
    }
    let data = item.extra.as_mut().map(Arc::make_mut)?;
    let i = data.other.iter().position(|(k, _)| k == CUSTOM_DATA)?;
    let (_, mut custom) = data.other.remove(i);
    let search = match &mut custom {
        Tag::Compound(c) => c.remove(&JavaString::from(PENDING_MAP))?,
        _ => return None,
    };
    if matches!(&custom, Tag::Compound(c) if !c.is_empty()) {
        data.other.insert(i, (CUSTOM_DATA.into(), custom));
    }
    let text = |k: &str| match search.get(k) {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    };
    let int = |k: &str| match search.get(k) {
        Some(Tag::Int(v)) => Some(*v),
        Some(Tag::Byte(v)) => Some(i32::from(*v)),
        _ => None,
    };
    Some(ExplorationMap {
        destination: text("destination")?,
        decoration: text("decoration")?,
        zoom: int("zoom").unwrap_or(2).clamp(0, 4) as u8,
        search_radius: int("search_radius").unwrap_or(50),
        skip_existing_chunks: int("skip_existing_chunks").unwrap_or(1) != 0,
        // A world saved before this was kept discards what it doesn't find.
        required: int("required").unwrap_or(1) != 0,
    })
}

fn pending_map(item: &mut ItemStack) -> Option<&mut Compound> {
    if !has_pending_map(item) {
        return None;
    }
    let mut other = item.data_mut().other.iter_mut();
    let (_, custom) = other.find(|(k, _)| k == CUSTOM_DATA)?;
    match custom.get_mut(PENDING_MAP) {
        Some(Tag::Compound(search)) => Some(search),
        _ => None,
    }
}

/// Leaves the item's search to the piece split off before it.
pub(super) fn share_pending_map(item: &mut ItemStack) {
    if let Some(search) = pending_map(item) {
        search.insert(SHARED.into(), Tag::Byte(1));
    }
}

/// Whether the piece split off before this one does its search, which it no longer says after.
pub fn take_shared_map(item: &mut ItemStack) -> bool {
    pending_map(item).is_some_and(|search| search.remove(&SHARED.into()).is_some())
}

/// Whether an item still waits for its exploration map search.
pub fn has_pending_map(item: &ItemStack) -> bool {
    item.data().is_some_and(|d| {
        d.other
            .iter()
            .any(|(k, t)| k == CUSTOM_DATA && t.get(PENDING_MAP).is_some())
    })
}

/// Whether an item or one it holds waits for its exploration map search.
pub fn holds_pending_map(item: &ItemStack) -> bool {
    let Some(data) = item.data() else {
        return false;
    };
    has_pending_map(item)
        || data.container.iter().any(|(_, s)| holds_pending_map(s))
        || data.bundle_contents.iter().any(holds_pending_map)
        || data.charged.iter().any(holds_pending_map)
}

/// The world's loot data for the functions this engine leaves to it. Every copy of an
/// [`Items`] shares it, and it ends with the world that loaded the data.
#[derive(Clone, Default)]
pub(super) struct SharedLoot(Arc<RwLock<Weak<LootData>>>);

impl Items {
    /// Use the server's loaded loot data for the functions this engine leaves to it.
    pub fn set_loot_data(&self, loot: &Arc<LootData>) {
        *self
            .shared_loot
            .0
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(loot);
    }
    fn loot_data(&self) -> Option<Arc<LootData>> {
        self.shared_loot
            .0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
    }

    /// The item function `f` run on `stack` as `/item modify` runs one: its `condition` already
    /// tested, and `holds` answering those inside it. One that throws leaves `stack` as it was.
    pub fn run_modifier_function<R: RandomSource>(
        &self,
        f: &Value,
        stack: &mut ItemStack,
        random: &mut R,
        holds: &dyn Fn(&Value) -> bool,
    ) {
        let mut f = f.clone();
        if let Some(fields) = f.as_object_mut() {
            fields.remove("condition");
        }
        let empty = horizon_world::chunk::BlockProperties::new();
        let mut after = stack.clone();
        let ctx = LootContext {
            command: Some(holds),
            ..LootContext::new(self, "", &empty)
        };
        if !ctx.modify(&f, &mut after, random) {
            *stack = after;
        }
    }

    /// `ItemPredicate.test`: `items` (an id, a tag or a list), `count`, exact
    /// `components` and the component `predicates`.
    pub(crate) fn item_matches(&self, p: &Value, stack: &ItemStack) -> bool {
        let within = |bounds: &Value, n: u32| {
            let tag = horizon_client_core::scoreboard::json_to_tag;
            bounds.is_null()
                || horizon_world::item_predicate::matches_int_bounds(
                    n.into(),
                    &tag(&without_nulls(bounds)),
                )
        };
        let named = |id: &str| match id.strip_prefix('#') {
            Some(tag) => self.item_in_tag(tag, &stack.item),
            None => loot_namespaced(id) == *stack.item,
        };
        let items_ok = match &p["items"] {
            Value::Null => true,
            Value::String(id) => named(id),
            Value::Array(ids) => ids.iter().filter_map(Value::as_str).any(named),
            _ => false,
        };
        // EnchantmentsPredicate: each entry needs one of its enchantments (any
        // at all when it names none) at a level in range. Read here, as gameplay
        // sees the levels: a mod may change them. The component must exist.
        let enchants_ok = |entries: &Value| {
            let removed = "!minecraft:enchantments";
            if stack.data().is_some_and(|d| d.other(removed).is_some()) {
                return false;
            }
            entries.as_array().into_iter().flatten().all(|e| {
                LootContext::<LegacyRandom>::enchant_pool(&self.enchantments, &e["enchantments"])
                    .iter()
                    .map(|id| stack.enchantment_level(id))
                    .chain(
                        stack
                            .enchantments()
                            .iter()
                            .filter(|_| e["enchantments"].is_null())
                            .map(|(_, level)| *level),
                    )
                    .any(|level| level > 0 && within(&e["levels"], level))
            })
        };
        let predicates_ok = p["predicates"]
            .as_object()
            .into_iter()
            .flatten()
            .all(|(id, want)| match &*loot_namespaced(id) {
                "minecraft:enchantments" => enchants_ok(want),
                "minecraft:custom_data" => {
                    horizon_world::loot::custom_data_matches(want, stack.custom_data())
                }
                id => self.component_matches(id, want, stack),
            });
        // DataComponentExactPredicate: the stack's value, or its item's, equals each.
        let components_ok = p["components"]
            .as_object()
            .into_iter()
            .flatten()
            .all(|(id, want)| {
                let id = loot_namespaced(id);
                let wants = if id == "minecraft:custom_data" {
                    custom_data_tags(want).unwrap_or_default()
                } else {
                    crate::item_data::component_readings(&id, want)
                };
                stack.component(&id, self).is_some_and(|have| {
                    wants
                        .iter()
                        .any(|want| crate::item_data::same_component_value(&id, &have, want))
                })
            });
        items_ok && within(&p["count"], stack.count) && components_ok && predicates_ok
    }

    /// `DataComponentPredicate.matches` of the predicate `id`, by the world's evaluator.
    /// False without its loot data.
    fn component_matches(&self, id: &str, want: &Value, stack: &ItemStack) -> bool {
        let Some(data) = self.loot_data() else {
            return false;
        };
        let predicate = serde_json::json!({ "predicates": { id: without_nulls(want) } });
        to_loot(&data, stack, &None).is_some_and(|stack| data.item_matches(&predicate, &stack))
    }
}

/// `stack` as the world's loot engine holds it, from its saved form ([`loot_of`] keeps only
/// what a mod's hook can change).
fn to_loot(data: &LootData, stack: &ItemStack, map: &Option<ExplorationMap>) -> Option<LootStack> {
    let mut loot = data.stack_from_template(&crate::item_data::saved_template(stack))?;
    loot.map = map.is_some();
    loot.exploration = map.clone().map(Box::new);
    Some(loot)
}

impl<R: RandomSource> LootContext<'_, R> {
    /// [`Self::modifiers`], with the exploration map the stack waits for held apart, so no
    /// function or filter reads its marker in `custom_data`.
    pub(super) fn modify(&self, m: &Value, stack: &mut ItemStack, random: &mut R) -> bool {
        if m.is_null() {
            return false;
        }
        let mut map = take_pending_map(stack);
        let threw = self.modifiers(m, stack, &mut map, random);
        if let Some(map) = map.filter(|_| !stack.is_empty()) {
            put_pending_map(stack, &map);
        }
        threw
    }

    /// Runs the item modifiers a `modifier` string names (`HolderSet`): an id, or a tag's in
    /// order. True when one throws, as in [`Self::modifiers`].
    pub(super) fn run_named(
        &self,
        name: &Value,
        stack: &mut ItemStack,
        map: &mut Option<ExplorationMap>,
        random: &mut R,
    ) -> bool {
        self.items.loot_data().is_some_and(|data| {
            data.named_modifiers(name).into_iter().any(|(id, f)| {
                nesting::follow("modifier", &id)
                    .is_some_and(|_active| self.modifiers(f, stack, map, random))
            })
        })
    }

    /// `FilteredFunction.run`.
    pub(super) fn filtered(
        &self,
        f: &Value,
        stack: &mut ItemStack,
        map: &mut Option<ExplorationMap>,
        random: &mut R,
    ) -> bool {
        let Some(data) = self.items.loot_data() else {
            return false;
        };
        let Some(mut loot) = to_loot(&data, stack, map) else {
            return false;
        };
        let branch = data.filtered_branch(f, &mut loot);
        *map = loot.exploration.map(|search| *search);
        self.modifiers(branch, stack, map, random)
    }

    /// `f` run by the world's loot engine, its `condition` already tested.
    pub(super) fn shared_function(
        &self,
        f: &Value,
        stack: &mut ItemStack,
        map: &mut Option<ExplorationMap>,
        random: &mut R,
    ) {
        let Some(data) = self.items.loot_data() else {
            return;
        };
        let Some(before) = to_loot(&data, stack, map) else {
            return;
        };
        let after = data.run_function(f, before.clone(), random);
        if after == before {
            return;
        }
        let patch = after.patch();
        let patch = (!patch.is_empty()).then_some(Tag::Compound(patch));
        (stack.damage, stack.extra) =
            crate::item_data::decode_components_for_item(&after.item, patch.as_ref());
        stack.item = Arc::from(after.item.as_str());
        stack.count = after.count.max(0) as u32;
        *map = after.exploration.map(|search| *search);
    }
}
