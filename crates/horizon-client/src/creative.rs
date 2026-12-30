//! Creative inventory (CreativeModeInventoryScreen): vanilla's tabs and their
//! contents as built by the game's own display generators
//! (`creative-inventory.json`), a 9x5 scrolling grid and the search tab.
use crate::{Result, enchant::Enchantments, items::ItemStack, lang, ui::EditBox};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    hash::{BuildHasher, RandomState},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};

/// Membership by item and components, ignoring count. Use one lookup per
/// list, which can grow by appending between queries.
fn stack_lookup(
    initial_len: usize,
    matches: fn(&ItemStack, &ItemStack) -> bool,
) -> impl FnMut(&[ItemStack], &ItemStack) -> bool {
    // Indexing has an upfront cost proportional to the exported list. Budget
    // actual comparisons so early matches do not trigger an unnecessary index.
    let mut scan_budget = initial_len.saturating_mul(64).max(8 * 1024);
    let mut buckets = HashMap::<u64, Vec<usize>>::new();
    let mut indexed = 0;
    let hash_builder = RandomState::new();
    // Pack edits treat absent and empty patches alike. Put both in one bucket
    // and let the caller's comparison decide which candidates actually match.
    let empty = crate::item_data::StackData::default();
    let fingerprint = move |stack: &ItemStack| {
        let data = stack.data().filter(|data| **data != empty);
        hash_builder.hash_one((&stack.item, stack.damage, data))
    };
    move |items, stack| {
        if scan_budget > 0 {
            let found = items.iter().position(|s| matches(s, stack));
            scan_budget = scan_budget.saturating_sub(found.map_or(items.len(), |i| i + 1));
            return found.is_some();
        }

        // Build once, then index only the stacks appended since the last query.
        if indexed == 0 {
            buckets.reserve(items.len());
        }
        for (position, item) in items.iter().enumerate().skip(indexed) {
            buckets.entry(fingerprint(item)).or_default().push(position);
        }
        indexed = items.len();
        buckets
            .get(&fingerprint(stack))
            .is_some_and(|candidates| candidates.iter().any(|&i| matches(&items[i], stack)))
    }
}

/// Append distinct mod stacks while preserving the exported and insertion order.
fn append_unique_stacks<'a>(
    items: &mut Vec<ItemStack>,
    added: impl Iterator<Item = &'a ItemStack>,
    mut on_append: impl FnMut(&ItemStack),
) {
    let mut contains = stack_lookup(items.len(), ItemStack::same_item_same_components);
    for stack in added {
        if contains(items, stack) {
            continue;
        }
        items.push(stack.clone());
        on_append(stack);
    }
}

#[derive(Clone, Debug)]
pub struct Tab {
    pub id: String,
    pub title: String,
    pub icon: ItemStack,
    pub items: Vec<ItemStack>,
    pub top: bool,
    pub column: u32,
    pub search: bool,
    pub inventory: bool,
    /// `CreativeModeTab.Type.HOTBAR`: the saved toolbars, filled when the
    /// tab is selected (`set_saved_hotbars`).
    pub hotbar: bool,
    /// The page of tabs it is on: vanilla's are 0, mods' after, as NeoForge
    /// pages them.
    pub page: u32,
    /// A Polytone creative tab modifier's `name`: its text (a translation key when
    /// the flag is set) and colour, over the tab's own.
    pub name: Option<(String, Option<u32>, bool)>,
}
impl Tab {
    /// The tab without its stacks.
    fn header(&self) -> Self {
        Self {
            id: self.id.clone(),
            title: self.title.clone(),
            icon: self.icon.clone(),
            items: Vec::new(),
            top: self.top,
            column: self.column,
            search: self.search,
            inventory: self.inventory,
            hotbar: self.hotbar,
            page: self.page,
            name: self.name.clone(),
        }
    }
}
/// A tab as exported, built with permissions: `operator` marks the stacks a
/// build without them leaves out (the export's `permissions_only`).
#[derive(Clone, Debug)]
struct Exported {
    tab: Tab,
    /// `CreativeModeTab.Type.CATEGORY`: shown only with a stack (`shouldDisplay`).
    category: bool,
    operator: Vec<bool>,
}

/// An edit whose stacks have crossed the mod API boundary.
pub enum CatalogEdit {
    Append(ItemStack),
    Before(ItemStack, ItemStack),
    After(ItemStack, ItemStack),
    Remove(ItemStack),
}

impl CatalogEdit {
    fn insertion(
        &self,
        items: &[ItemStack],
        allow_missing_anchor: bool,
    ) -> Option<(usize, &ItemStack)> {
        let find = |target: &ItemStack| items.iter().position(|item| same_components(item, target));
        let missing = || allow_missing_anchor.then_some(items.len());
        let (at, stack) = match self {
            Self::Append(stack) => (items.len(), stack),
            Self::Before(anchor, stack) => (find(anchor).or_else(missing)?, stack),
            Self::After(anchor, stack) => (find(anchor).map(|i| i + 1).or_else(missing)?, stack),
            Self::Remove(_) => return None,
        };
        find(stack).is_none().then_some((at, stack))
    }

    fn apply(&self, items: &mut Vec<ItemStack>) -> bool {
        if let Self::Remove(target) = self {
            let len = items.len();
            items.retain(|item| !same_components(item, target));
            len != items.len()
        } else if let Some((at, stack)) = self.insertion(items, false) {
            items.insert(at, stack.clone());
            true
        } else {
            false
        }
    }
}

/// The tab and Search materialization, without any screen state.
pub struct CatalogContents {
    pub tabs: Vec<Tab>,
    pub search_items: Vec<ItemStack>,
    search_index: Vec<SearchEntry>,
}
/// What the client's creative search trees (SessionSearchTrees) index for one
/// stack of the search tab: its creative tooltip lines and its item tags.
#[derive(Clone, Debug, Default)]
struct SearchEntry {
    /// The item id's namespace and path, lower-cased.
    namespace: String,
    path: String,
    /// Tooltip lines, lower-cased; empty when the resources predate them.
    lines: Vec<String>,
    /// Item tags as (namespace, path), lower-cased.
    tags: Vec<(String, String)>,
}

impl SearchEntry {
    fn for_stack(stack: &ItemStack) -> Self {
        let (namespace, path) = split_id(&java_lower(&stack.item));
        Self {
            namespace,
            path,
            ..Self::default()
        }
    }
}

fn edit_search(
    items: &mut Vec<ItemStack>,
    index: &mut Vec<SearchEntry>,
    index_stack: &impl Fn(&ItemStack) -> SearchEntry,
    edit: &CatalogEdit,
    category: bool,
) {
    if let CatalogEdit::Remove(target) = edit {
        let mut kept = 0;
        for read in 0..items.len() {
            if !same_components(&items[read], target) {
                if read != kept {
                    items.swap(kept, read);
                    index.swap(kept, read);
                }
                kept += 1;
            }
        }
        items.truncate(kept);
        index.truncate(kept);
    } else if let Some((at, stack)) = edit.insertion(items, category) {
        items.insert(at, stack.clone());
        index.insert(at, index_stack(stack));
    }
}
pub struct Creative {
    /// The tabs shown (`CreativeModeTabs.tabs()`), with the stacks the current
    /// permissions put in them.
    pub tabs: Vec<Tab>,
    pub selected: usize,
    /// The page of tabs shown.
    pub page: u32,
    /// Scroll position 0..1 (scrollOffs).
    pub scroll: f32,
    /// The scrollbar is held (scrolling): dragging moves it.
    pub scrolling: bool,
    /// CreativeModeInventoryScreen's search box: an unbordered `EditBox` of 50.
    pub search: EditBox,
    /// The search tab's stacks, in its display order.
    search_items: Vec<ItemStack>,
    search_index: Vec<SearchEntry>,
    /// The session's enchantment registry, shared with the hover tooltips.
    enchantments: Arc<Enchantments>,
    /// Every exported tab, and the search tab's stacks with their entries and
    /// whether only permissions list them: `rebuild` keeps what is shown.
    exported: Vec<Exported>,
    exported_search: Vec<(ItemStack, SearchEntry, bool)>,
    /// Content items and their English names in registry order.
    mod_items: Vec<(ItemStack, String)>,
    /// The `hasPermissions` the tabs were last built with
    /// (`CreativeModeTabs.tryRebuildTabContents`).
    permissions: bool,
    /// Whether the game built the tabs since they loaded (`build`), which
    /// asks the mods for their stacks: until then only the exported ones.
    built: bool,
    /// Whether both-side edits have been collected for this catalog.
    catalog_built: bool,
    available: bool,
    /// Tab ID preserved across an intermediate permission-change baseline rebuild.
    pending_selected_tab: Option<String>,
    base: OnceLock<CatalogContents>,
    /// The stacks mods added to item tabs in the last build
    /// (`BuildCreativeModeTabContentsEvent`), by tab id, in the order asked.
    added: Vec<(String, Vec<ItemStack>)>,
    /// Edits collected for the current resource/permission generation.
    edits: Vec<(String, Vec<CatalogEdit>)>,
    /// Runtime layer over the Hotbar catalog, not part of the public catalog.
    saved_hotbars: Option<Vec<ItemStack>>,
    edited_hotbars: Option<Vec<ItemStack>>,
    /// ItemPickerMenu.items: what the grid shows, filled when the tab or the
    /// search changes (selectTab, refreshSearchResults), not on every frame.
    shown: Mutex<Option<Shown>>,
    /// SessionSearchTrees.creativeByNameSearch: the lower-cased tooltip lines
    /// of every search item, built on the first search and kept until the
    /// translations, item list or enchantment registry change. The bool marks
    /// lines the game supplied from its normal creative tooltip (mod edits
    /// included), which replace the exported/localized lines outright.
    lines_cache: Mutex<Option<(u64, bool, Arc<[Vec<String>]>)>>,
    /// The packs' creative tab modifiers, applied by `rebuild`.
    pack: Vec<Box<dyn crate::pack_hooks::TabModifier>>,
    /// Suspicious stew holders and item registry order, used by `rebuild` to
    /// regenerate `minecraft:food_and_drinks` suspicious stew variants.
    stew_holders: Option<(horizon_items::flowers::SuspiciousStewHolders, Vec<Arc<str>>)>,
    /// Whether `enchantments` came from a live registry (so `minecraft:ingredients`
    /// and `minecraft:search` rebuild enchanted books from it).
    live_enchantments: bool,
    /// Live `minecraft:painting_variant` holders used to regenerate preset
    /// paintings in `minecraft:functional_blocks`, `minecraft:op_blocks`, and Search.
    painting_holders: Option<Vec<PaintingHolder>>,
    /// Live `#minecraft:goat_horns` instrument holders used to regenerate goat
    /// horns in `minecraft:tools_and_utilities` and Search.
    instrument_holders: Option<Vec<InstrumentHolder>>,
}

/// `Enchantment.EnchantmentDefinition`'s codec keeps `max_level` within 1..=255,
/// but a server's synced registry reaches the client unchecked.
const MAX_SEARCH_BOOK_LEVEL: u32 = 255;
/// The most enchanted books the Search tab builds, whatever the registry holds.
const MAX_SEARCH_BOOK_STACKS: usize = 1 << 16;

/// A live `minecraft:painting_variant` holder for creative tab generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaintingHolder {
    pub id: Arc<str>,
    pub width: i32,
    pub height: i32,
    pub placeable: bool,
    pub title: Option<Value>,
    pub author: Option<Value>,
}

/// A live `minecraft:instrument` holder in `#minecraft:goat_horns` for creative tab generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstrumentHolder {
    pub id: String,
    pub description: Option<Value>,
}

fn is_preset_painting(stack: &ItemStack) -> bool {
    &*stack.item == "minecraft:painting"
        && stack
            .data()
            .and_then(|d| d.other("minecraft:painting/variant"))
            .is_some()
}

fn preset_painting_variant(stack: &ItemStack) -> Option<String> {
    if &*stack.item != "minecraft:painting" {
        return None;
    }
    crate::save::text(stack.data()?.other("minecraft:painting/variant"))
        .map(|id| horizon_world::datafix::dynamic::namespaced(&id))
}

fn preset_painting_stack(id: &str) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:painting", 1);
    stack.data_mut().set_other(
        "minecraft:painting/variant",
        Some(horizon_core::nbt::Tag::String(id.into())),
    );
    stack
}

fn goat_horn_stack(id: &str) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:goat_horn", 1);
    if id != "minecraft:ponder_goat_horn" {
        stack.data_mut().set_other(
            "minecraft:instrument",
            Some(horizon_core::nbt::Tag::String(id.into())),
        );
    }
    stack
}

fn enchanted_book_stack(id: &Arc<str>, level: u32) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:enchanted_book", 1);
    stack
        .data_mut()
        .stored_enchantments
        .push((Arc::clone(id), level));
    stack
}

/// The items `CreativeModeTabs` lists once per potion, by their tab.
const POTION_ITEMS: [(&str, &str); 4] = [
    ("minecraft:food_and_drinks", "minecraft:potion"),
    ("minecraft:food_and_drinks", "minecraft:splash_potion"),
    ("minecraft:food_and_drinks", "minecraft:lingering_potion"),
    ("minecraft:combat", "minecraft:tipped_arrow"),
];

/// The mods' potions of `item`, after its last stack as they follow vanilla's
/// in the registry. A list without the item gets none.
fn add_mod_potions(items: &mut Vec<ItemStack>, item: &str, potions: &[String]) -> Option<usize> {
    let after = items.iter().rposition(|s| &*s.item == item)? + 1;
    items.splice(
        after..after,
        potions
            .iter()
            .map(|id| ItemStack::new(item, 1).with_potion(id)),
    );
    Some(after)
}

/// The mods' potions in the category tab that lists the item's vanilla ones.
fn add_mod_potions_to_tab(tab: &str, items: &mut Vec<ItemStack>, potions: &[String]) {
    if potions.is_empty() {
        return;
    }
    for (_, item) in POTION_ITEMS.iter().filter(|(id, _)| *id == tab) {
        add_mod_potions(items, item, potions);
    }
}

fn splice_tab_group(
    items: &mut Vec<ItemStack>,
    matches_group: impl Fn(&ItemStack) -> bool,
    fallback_pos: impl Fn(&[ItemStack]) -> Option<usize>,
    replacement: &[ItemStack],
) {
    let pos = items
        .iter()
        .position(&matches_group)
        .or_else(|| fallback_pos(items));
    items.retain(|s| !matches_group(s));
    if let Some(pos) = pos {
        let pos = pos.min(items.len());
        items.splice(pos..pos, replacement.iter().cloned());
    } else {
        items.extend(replacement.iter().cloned());
    }
}

fn splice_search_group(
    entries: &mut Vec<(ItemStack, SearchEntry, bool)>,
    matches_group: impl Fn(&ItemStack, bool) -> bool,
    fallback_pos: impl Fn(&[(ItemStack, SearchEntry, bool)]) -> Option<usize>,
    fallback_tags_from: impl Fn(&[(ItemStack, SearchEntry, bool)]) -> Vec<(String, String)>,
    replacement: &[ItemStack],
    operator: bool,
) {
    let pos = entries
        .iter()
        .position(|(s, _, op)| matches_group(s, *op))
        .or_else(|| fallback_pos(entries));
    let fallback_tags = pos
        .and_then(|i| {
            entries
                .get(i)
                .filter(|(s, _, op)| matches_group(s, *op))
                .map(|(_, e, _)| e.tags.clone())
        })
        .unwrap_or_else(|| fallback_tags_from(entries));
    let mut existing = Vec::new();
    let mut kept = Vec::with_capacity(entries.len());
    for entry in entries.drain(..) {
        if matches_group(&entry.0, entry.2) {
            existing.push((entry.0, entry.1));
        } else {
            kept.push(entry);
        }
    }
    let mut inserted = Vec::with_capacity(replacement.len());
    for stack in replacement {
        let tags = existing
            .iter()
            .find(|(s, _)| s.same_item_same_components(stack))
            .map(|(_, e)| e.tags.clone())
            .unwrap_or_else(|| fallback_tags.clone());
        let (namespace, path) = split_id(&java_lower(&stack.item));
        inserted.push((
            stack.clone(),
            SearchEntry {
                namespace,
                path,
                lines: Vec::new(),
                tags,
            },
            operator,
        ));
    }
    if let Some(pos) = pos {
        let pos = pos.min(kept.len());
        kept.splice(pos..pos, inserted);
    } else {
        kept.extend(inserted);
    }
    *entries = kept;
}

fn component_plain(value: &Value, translate: &dyn Fn(&str) -> Option<String>) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Object(obj) => {
            let mut out = if let Some(text) = obj.get("text").and_then(Value::as_str) {
                text.to_owned()
            } else if let Some(key) = obj.get("translate").and_then(Value::as_str) {
                let template = translate(key)
                    .or_else(|| {
                        obj.get("fallback")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| key.to_owned());
                let args: Vec<crate::text::Text> = obj
                    .get("with")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|arg| crate::text::Text::literal(component_plain(arg, translate)))
                    .collect();
                crate::text::format_translation(&template, &args).plain()
            } else {
                String::new()
            };
            if let Some(extra) = obj.get("extra").and_then(Value::as_array) {
                for part in extra {
                    out.push_str(&component_plain(part, translate));
                }
            }
            out
        }
        Value::Array(arr) => arr
            .iter()
            .map(|part| component_plain(part, translate))
            .collect(),
        _ => crate::component::to_text(value, &mut |_| crate::text::Text::empty()).plain(),
    }
}
/// A text component's text, its colour (a name, or `#rrggbb`) and whether the
/// text is a `translate` key, to be resolved when drawn.
fn component_text(json: &Value) -> (String, Option<u32>, bool) {
    match json {
        Value::String(s) => (s.clone(), None, false),
        Value::Object(o) => {
            let translate = o.get("translate").and_then(Value::as_str);
            let text = o
                .get("text")
                .and_then(Value::as_str)
                .or(translate)
                .unwrap_or("")
                .to_owned();
            let translate = o.get("text").is_none() && translate.is_some();
            let color = o.get("color").and_then(Value::as_str).and_then(|c| {
                c.strip_prefix('#')
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| crate::text::named_color(c))
            });
            (text, color, translate)
        }
        _ => (String::new(), None, false),
    }
}
/// The grid's stacks for one tab, search text and language.
struct Shown {
    tab: usize,
    search: String,
    language_generation: u64,
    items: Arc<[ItemStack]>,
}
mod display_window;
pub use display_window::DisplayWindow;
/// Display names from the pinned en_us language file, plus each item's
/// default `minecraft:item_name` component from its prototype and the set of
/// registered block ids so hover-name keys are chosen language-independently.
#[derive(Default)]
pub struct Names {
    lang: Option<Arc<lang::Language>>,
    /// Each known item's prototype `minecraft:item_name` component (`items.json`);
    /// `None` for a known prototype that carries none (its name then reads empty,
    /// as `Item.getName`'s `getOrDefault(ITEM_NAME, EMPTY)` does).
    item_names: HashMap<String, Option<Value>>,
    /// Registered block ids (for items whose prototype carries no `minecraft:item_name`).
    blocks: HashSet<String>,
}
impl Names {
    pub fn load(root: &horizon_assets::resource_source::ResourceSource) -> Self {
        let mut map = HashMap::new();
        let mut load = |ns: &str| {
            if let Ok(bytes) = root.read(&format!("assets/{ns}/lang/en_us.json")) {
                horizon_client_core::lang::read_lang_file(&bytes, &mut map);
            }
        };
        load("minecraft");
        for ns in root.namespaces("assets") {
            if ns != "minecraft" {
                load(&ns);
            }
        }
        let lang = (!map.is_empty()).then(|| Arc::new(lang::Language::of("en_us", map)));
        Self {
            lang,
            item_names: HashMap::new(),
            blocks: HashSet::new(),
        }
    }
    /// Attach each item's prototype `minecraft:item_name` component and the
    /// registered block ids, so [`Self::default_item_text`] never guesses keys
    /// from a language file.
    pub fn with_item_defaults<'a>(
        mut self,
        defaults: impl IntoIterator<Item = (&'a String, &'a Value)>,
        blocks: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        self.item_names = defaults
            .into_iter()
            .map(|(id, components)| (id.clone(), components.get("minecraft:item_name").cloned()))
            .collect();
        self.blocks = blocks.into_iter().map(str::to_owned).collect();
        self
    }
    /// An item's default `minecraft:item_name` component: its prototype's own
    /// component (which in 26.3 is `Item.getDescriptionId` as a translatable),
    /// empty for a known prototype that carries none, else a content mod's
    /// declared default name, else `block.<ns>.<path>` when `id` is a registered
    /// block, else `item.<ns>.<path>` (`Util.makeDescriptionId`). The key
    /// fallback only serves callers with no prototype data for `id`.
    pub fn default_item_text(&self, id: &str) -> crate::text::Text {
        if let Some(value) = self.item_names.get(id) {
            return match value {
                Some(value) => horizon_client_core::scoreboard::comp_text(value),
                None => crate::text::Text::empty(),
            };
        }
        if let Some(name) = crate::item_data::default_names::of(id) {
            return name;
        }
        let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
        let key_path = path.replace('/', ".");
        let prefix = if self.blocks.contains(id) {
            "block"
        } else {
            "item"
        };
        crate::text::Text::translate(&format!("{prefix}.{namespace}.{key_path}"), &[])
    }
    /// The pinned English language table when loaded from assets.
    pub fn fallback_language(&self) -> Option<Arc<lang::Language>> {
        self.lang.clone()
    }
    pub fn item(&self, id: &str) -> String {
        if let Some(name) = crate::item_data::default_names::of(id) {
            return name.plain();
        }
        let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
        self.get(&format!("item.{namespace}.{path}"))
            .or_else(|| self.get(&format!("block.{namespace}.{path}")))
            .map(str::to_owned)
            .unwrap_or_else(|| Self::untranslated_item(path))
    }
    fn untranslated_item(path: &str) -> String {
        path.replace('_', " ")
    }
    /// An item's display name in the selected language: `item.*` then
    /// `block.*`, then the pinned English map (`Names::item`).
    pub fn display_item(&self, id: &str) -> String {
        if let Some(name) = crate::item_data::default_names::of(id) {
            return name.plain();
        }
        let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
        if let Some(lang) = crate::lang::current() {
            for prefix in ["item", "block"] {
                if let Some(name) = lang.get(&format!("{prefix}.{namespace}.{path}")) {
                    return name.to_owned();
                }
            }
        }
        self.item(id)
    }
    /// A translation key's text in the selected language, else the pinned
    /// English map (`HoverName` and tooltip keys such as potion names).
    pub fn display_get(&self, key: &str) -> Option<String> {
        crate::lang::current()
            .and_then(|lang| lang.get(key).map(str::to_owned))
            .or_else(|| self.get(key).map(str::to_owned))
    }
    pub fn get(&self, key: &str) -> Option<&str> {
        self.lang.as_deref().and_then(|l| l.get(key))
    }
}

/// `CreativeModeTabs`' key for an exported tab id (`itemGroup.*`); the
/// export's `title` is the English fallback.
pub fn item_group_key(id: &str) -> Option<&'static str> {
    Some(match id.trim_start_matches("minecraft:") {
        "building_blocks" => "itemGroup.buildingBlocks",
        "colored_blocks" => "itemGroup.coloredBlocks",
        "natural_blocks" => "itemGroup.natural",
        "functional_blocks" => "itemGroup.functional",
        "redstone_blocks" => "itemGroup.redstone",
        "hotbar" => "itemGroup.hotbar",
        "search" => "itemGroup.search",
        "tools_and_utilities" => "itemGroup.tools",
        "combat" => "itemGroup.combat",
        "food_and_drinks" => "itemGroup.foodAndDrink",
        "ingredients" => "itemGroup.ingredients",
        "spawn_eggs" => "itemGroup.spawnEggs",
        "op_blocks" => "itemGroup.op",
        "inventory" => "itemGroup.inventory",
        _ => return None,
    })
}
impl Creative {
    pub const WIDTH: f32 = 195.0;
    pub const HEIGHT: f32 = 136.0;
    /// How far a tab row reaches outside the window, above or below it.
    pub const TAB_ROW_DEPTH: f32 = 28.0;
    pub const TRASH_POSITION: (f32, f32) = (173.0, 112.0);

    /// Visible player slots in the creative inventory tab (game slot ids).
    pub fn inventory_slots() -> impl Iterator<Item = usize> {
        (0..36).chain(560..565)
    }

    /// CreativeModeInventoryScreen.selectTab positions its InventoryMenu wrappers.
    pub fn inventory_slot_position(slot: usize) -> Option<(f32, f32)> {
        match slot {
            0..9 => Some((9.0 + slot as f32 * 18.0, 112.0)),
            9..36 => Some((
                9.0 + ((slot - 9) % 9) as f32 * 18.0,
                54.0 + ((slot - 9) / 9) as f32 * 18.0,
            )),
            560..564 => {
                let position = slot - 560;
                Some((
                    54.0 + (position / 2) as f32 * 54.0,
                    6.0 + (position % 2) as f32 * 27.0,
                ))
            }
            564 => Some((35.0, 20.0)),
            _ => None,
        }
    }
    /// Game slot id of an item tab's first display slot (ItemPickerMenu's
    /// `CustomCreativeSlot`s, 9 by 5); its hotbar row keeps ids 0..9.
    pub const DISPLAY: usize = 900;
    /// The scrollbar track (insideScrollbar), relative to the screen origin.
    pub const SCROLL_X: f32 = 175.0;
    pub const SCROLL_Y: f32 = 18.0;
    pub const SCROLL_WIDTH: f32 = 14.0;
    pub const SCROLL_HEIGHT: f32 = 112.0;
    /// `creative-inventory.json` (VanillaCreativeTabsExporter); resources
    /// prepared before it fall back to `creative-tabs.json`'s item ids.
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join("creative-inventory.json");
        let mut creative = if path.exists() {
            let json: Value = serde_json::from_slice(&fs::read(path)?)?;
            if !json["tabs"].is_array() {
                return Err("creative-inventory.json: missing tabs array".into());
            }
            Self::from_json(&json)?
        } else {
            let json: Value = serde_json::from_slice(&fs::read(root.join("creative-tabs.json"))?)?;
            if !json.is_array() {
                return Err("creative-tabs.json: expected an array".into());
            }
            Self::from_legacy(&json)?
        };
        if let Some(item_order) = horizon_items::flowers::load_item_registry_order(root) {
            let holders = horizon_items::flowers::SuspiciousStewHolders::load(root)?;
            creative.set_stew_holders(holders, item_order);
        }
        Ok(creative)
    }
    pub fn from_json(raw: &Value) -> Result<Self> {
        let mut tabs = Vec::new();
        let mut search = Vec::new();
        for t in raw["tabs"].as_array().into_iter().flatten() {
            // The stacks only a build with permissions lists, by index.
            let only: Vec<u64> = t["permissions_only"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .collect();
            let mut items = Vec::new();
            let mut operator = Vec::new();
            for (i, v) in t["items"].as_array().into_iter().flatten().enumerate() {
                let snbt = v.as_str().unwrap_or("-");
                if let Some(stack) = crate::item_data::parse_stack(snbt)? {
                    items.push(stack);
                    operator.push(only.contains(&(i as u64)));
                }
            }
            let kind = t["type"].as_str().unwrap_or("");
            if kind == "SEARCH" {
                let strings = |v: &Value| -> Vec<String> {
                    v.as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|s| s.as_str().map(java_lower))
                        .collect()
                };
                for (i, stack) in items.iter().enumerate() {
                    let (namespace, path) = split_id(&java_lower(&stack.item));
                    let entry = SearchEntry {
                        namespace,
                        path,
                        lines: strings(&t["lines"][i]),
                        tags: strings(&t["tags"][i]).iter().map(|t| split_id(t)).collect(),
                    };
                    search.push((stack.clone(), entry, operator[i]));
                }
            }
            let icon = t["icon"]
                .as_str()
                .and_then(|s| crate::item_data::parse_stack(s).ok().flatten());
            tabs.push(Exported {
                tab: Tab {
                    id: t["id"].as_str().unwrap_or("").to_owned(),
                    title: t["title"].as_str().unwrap_or("").to_owned(),
                    icon: icon.unwrap_or_else(|| ItemStack::new("minecraft:stone", 1)),
                    items,
                    top: t["row"] == "TOP",
                    column: t["column"].as_u64().unwrap_or(0) as u32,
                    search: kind == "SEARCH",
                    inventory: kind == "INVENTORY",
                    hotbar: kind == "HOTBAR",
                    page: t["page"].as_u64().unwrap_or(0) as u32,
                    name: None,
                },
                category: kind == "CATEGORY",
                operator,
            });
        }
        let mod_items = raw["mod_items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                Some((
                    ItemStack::new(row[0].as_str()?, 1),
                    java_lower(row[1].as_str()?),
                ))
            })
            .collect();
        Ok(Self::new(tabs, search, mod_items))
    }
    /// The old export: item ids per tab, no components, tooltips or tags.
    fn from_legacy(raw: &Value) -> Result<Self> {
        let mut tabs = Vec::new();
        let mut search_items: Vec<ItemStack> = Vec::new();
        for t in raw.as_array().into_iter().flatten() {
            let items: Vec<ItemStack> = t["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(|id| ItemStack::new(id, 1)))
                .collect();
            if t["id"] == "minecraft:hotbar" || t["id"] == "minecraft:op_blocks" {
                continue;
            }
            for i in &items {
                if !search_items.iter().any(|s| s.item == i.item) {
                    search_items.push(i.clone());
                }
            }
            let kind = t["type"].as_str().unwrap_or("");
            tabs.push(Exported {
                operator: vec![false; items.len()],
                tab: Tab {
                    id: t["id"].as_str().unwrap_or("").to_owned(),
                    title: t["title"].as_str().unwrap_or("").to_owned(),
                    icon: ItemStack::new(t["icon"].as_str().unwrap_or("minecraft:stone"), 1),
                    items,
                    top: t["row"] == "TOP",
                    column: t["column"].as_u64().unwrap_or(0) as u32,
                    search: kind == "SEARCH",
                    inventory: kind == "INVENTORY",
                    hotbar: false,
                    page: 0,
                    name: None,
                },
                category: !matches!(kind, "SEARCH" | "INVENTORY"),
            });
        }
        let search = search_items
            .into_iter()
            .map(|s| {
                let (namespace, path) = split_id(&java_lower(&s.item));
                let entry = SearchEntry {
                    namespace,
                    path,
                    ..Default::default()
                };
                (s, entry, false)
            })
            .collect();
        Ok(Self::new(tabs, search, Vec::new()))
    }
    fn new(
        exported: Vec<Exported>,
        exported_search: Vec<(ItemStack, SearchEntry, bool)>,
        mod_items: Vec<(ItemStack, String)>,
    ) -> Self {
        let mut creative = Self {
            tabs: Vec::new(),
            selected: 0,
            page: 0,
            scroll: 0.0,
            scrolling: false,
            search: {
                let mut search = EditBox::new(0.0, 0.0, 80.0, 9.0);
                search.bordered = false;
                search.max_length = 50;
                search.text_color = u32::MAX;
                search
            },
            search_items: Vec::new(),
            search_index: Vec::new(),
            enchantments: Arc::default(),
            exported,
            exported_search,
            mod_items,
            permissions: false,
            built: false,
            catalog_built: false,
            available: true,
            pending_selected_tab: None,
            base: OnceLock::new(),
            added: Vec::new(),
            edits: Vec::new(),
            saved_hotbars: None,
            edited_hotbars: None,
            shown: Mutex::new(None),
            lines_cache: Mutex::new(None),
            pack: Vec::new(),
            stew_holders: None,
            live_enchantments: false,
            painting_holders: None,
            instrument_holders: None,
        };
        creative.rebuild();
        creative
    }
    /// `CreativeModeTabs.buildAllTabContents` with `permissions`: the operator
    /// tab's display items generator lists its stacks only with them
    /// (`hasPermissions`), and the search tab with it; a category tab is
    /// shown with a stack (`CreativeModeTab.shouldDisplay`). The stacks mods
    /// added (`added`) follow each tab's own, then join the end of the search
    /// tab; a stack already listed there (same item and components) and an
    /// empty one are left out.
    fn rebuild(&mut self) {
        let CatalogContents {
            tabs,
            search_items,
            search_index,
        } = self.collect_contents(&self.added, &self.edits);
        self.tabs = tabs;
        self.search_items = search_items;
        self.search_index = search_index;
        self.base.take();
        self.rebuild_hotbar_grid();
        *self.lines_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.forget_items();
    }

    /// Resource data without code hooks, under the same permissions as the current build.
    pub fn base_contents(&self) -> Option<&CatalogContents> {
        (!self.added.is_empty() || !self.edits.is_empty())
            .then(|| self.base.get_or_init(|| self.collect_contents(&[], &[])))
    }
    /// A headless game can run without the client catalog export.
    pub fn unavailable() -> Self {
        let mut catalog = Self::new(Vec::new(), Vec::new(), Vec::new());
        catalog.available = false;
        catalog
    }

    pub fn available(&self) -> bool {
        self.available
    }

    pub fn catalog_built(&self) -> bool {
        self.catalog_built
    }

    /// Publish a permission-safe baseline before invoking listeners for a different view.
    pub fn update_catalog_permissions(&mut self, permissions: bool, names: &Names) {
        if self.permissions != permissions {
            let keep = self
                .pending_selected_tab
                .take()
                .unwrap_or_else(|| self.tab().id.clone());
            self.build_catalog(permissions, None, Some(Vec::new()), names);
            self.invalidate_catalog();
            self.pending_selected_tab = Some(keep);
        }
    }

    pub fn needs_catalog_build(&self, permissions: bool) -> bool {
        self.available && (!self.catalog_built || permissions != self.permissions)
    }

    pub fn invalidate_catalog(&mut self) {
        self.catalog_built = false;
    }

    /// Publish the new export without replacing the selection, page, search box or saved toolbars.
    pub fn replace_catalog(&mut self, export: Self, names: &Names) {
        self.available = export.available;
        self.exported = export.exported;
        self.exported_search = export.exported_search;
        self.mod_items = export.mod_items;
        self.pack = export.pack;
        self.invalidate_build();
        self.build_catalog(self.permissions, None, Some(Vec::new()), names);
        self.invalidate_catalog();
    }

    fn collect_contents(
        &self,
        added: &[(String, Vec<ItemStack>)],
        edits: &[(String, Vec<CatalogEdit>)],
    ) -> CatalogContents {
        let keep = |operator: bool| self.permissions || !operator;
        let usable = |s: &&ItemStack| s.count > 0 && s.item.as_ref() != "minecraft:air";
        let edits_for = |id: &str| {
            edits
                .iter()
                .find(|(tab, _)| tab == id)
                .map_or(&[][..], |(_, edits)| edits.as_slice())
        };
        let regenerated_stews = self
            .stew_holders
            .as_ref()
            .map(|(holders, order)| holders.creative_stacks(order.iter().map(Arc::as_ref)));
        let regenerated_placeable_paintings = self.painting_holders.as_ref().map(|holders| {
            let mut filtered: Vec<&PaintingHolder> =
                holders.iter().filter(|h| h.placeable).collect();
            filtered.sort_by_key(|h| (h.width * h.height, h.width));
            filtered
                .into_iter()
                .map(|h| preset_painting_stack(&h.id))
                .collect::<Vec<_>>()
        });
        let regenerated_op_paintings = self.painting_holders.as_ref().map(|holders| {
            if !self.permissions {
                return Vec::new();
            }
            let mut filtered: Vec<&PaintingHolder> =
                holders.iter().filter(|h| !h.placeable).collect();
            filtered.sort_by_key(|h| (h.width * h.height, h.width));
            filtered
                .into_iter()
                .map(|h| preset_painting_stack(&h.id))
                .collect::<Vec<_>>()
        });
        let regenerated_horns = self.instrument_holders.as_ref().map(|holders| {
            holders
                .iter()
                .map(|h| goat_horn_stack(&h.id))
                .collect::<Vec<_>>()
        });
        let regenerated_max_books = self.live_enchantments.then(|| {
            self.enchantments
                .list
                .iter()
                .map(|e| enchanted_book_stack(&e.id, e.max_level))
                .collect::<Vec<_>>()
        });
        let regenerated_all_books = self.live_enchantments.then(|| {
            self.enchantments
                .list
                .iter()
                .flat_map(|e| {
                    (e.min_level..=e.max_level.min(MAX_SEARCH_BOOK_LEVEL))
                        .map(|level| enchanted_book_stack(&e.id, level))
                })
                .take(MAX_SEARCH_BOOK_STACKS)
                .collect::<Vec<_>>()
        });
        let mod_potions: Vec<String> = horizon_client_core::potions::mod_potions()
            .iter()
            .map(|p| p.namespaced_id())
            .collect();
        let mut listed = HashSet::new();
        let mut vanilla_additions = Vec::new();
        let mut tabs: Vec<_> = self
            .exported
            .iter()
            .map(|e| {
                let mut items: Vec<_> = e
                    .tab
                    .items
                    .iter()
                    .zip(&e.operator)
                    .filter(|(_, operator)| keep(**operator))
                    .map(|(stack, _)| stack.clone())
                    .collect();
                if e.tab.id == "minecraft:food_and_drinks"
                    && let Some(stews) = &regenerated_stews
                    && let Some(pos) = items
                        .iter()
                        .position(|s| &*s.item == "minecraft:suspicious_stew")
                {
                    items.retain(|s| &*s.item != "minecraft:suspicious_stew");
                    items.splice(pos..pos, stews.iter().cloned());
                }
                if e.tab.id == "minecraft:functional_blocks"
                    && let Some(paintings) = &regenerated_placeable_paintings
                {
                    splice_tab_group(
                        &mut items,
                        is_preset_painting,
                        |list| {
                            list.iter()
                                .position(|s| &*s.item == "minecraft:painting")
                                .map(|i| i + 1)
                        },
                        paintings,
                    );
                }
                if e.tab.id == "minecraft:op_blocks"
                    && self.permissions
                    && let Some(paintings) = &regenerated_op_paintings
                {
                    splice_tab_group(
                        &mut items,
                        is_preset_painting,
                        |list| Some(list.len()),
                        paintings,
                    );
                }
                if e.tab.id == "minecraft:tools_and_utilities"
                    && let Some(horns) = &regenerated_horns
                {
                    splice_tab_group(
                        &mut items,
                        |s| &*s.item == "minecraft:goat_horn",
                        |list| {
                            list.iter()
                                .position(|s| &*s.item == "minecraft:tnt_minecart")
                                .map(|i| i + 1)
                        },
                        horns,
                    );
                }
                if e.tab.id == "minecraft:ingredients"
                    && let Some(books) = &regenerated_max_books
                {
                    splice_tab_group(
                        &mut items,
                        |s| &*s.item == "minecraft:enchanted_book",
                        |list| {
                            list.iter()
                                .position(|s| &*s.item == "minecraft:ominous_trial_key")
                                .map(|i| i + 1)
                                .or(Some(list.len()))
                        },
                        books,
                    );
                }
                add_mod_potions_to_tab(&e.tab.id, &mut items, &mod_potions);
                let stacks = added
                    .iter()
                    .filter(|(tab, _)| *tab == e.tab.id)
                    .flat_map(|(_, stacks)| stacks)
                    .filter(usable);
                // Record declarations and hook additions before a pack can remove them.
                // Neither should come back as a plain stack through the Search fallback.
                if e.category && e.tab.page > 0 {
                    listed.extend(items.iter().map(|stack| stack.item.clone()));
                }
                append_unique_stacks(&mut items, stacks.clone(), |stack| {
                    listed.insert(stack.item.clone());
                });
                let mut tab = Tab {
                    items,
                    ..e.tab.header()
                };
                let targeted = self.apply_pack(&mut tab);
                if e.category && tab.page == 0 {
                    if targeted {
                        let mut contains = stack_lookup(tab.items.len(), same_components);
                        vanilla_additions.extend(stacks.filter(|s| contains(&tab.items, s)));
                    } else {
                        vanilla_additions.extend(stacks);
                    }
                }
                tab
            })
            .collect();
        let mut search_entries: Vec<(ItemStack, SearchEntry, bool)> = self
            .exported_search
            .iter()
            .filter(|(_, _, operator)| keep(*operator))
            .cloned()
            .collect();
        if let Some(paintings) = &regenerated_placeable_paintings {
            splice_search_group(
                &mut search_entries,
                |s, op| is_preset_painting(s) && !op,
                |list| {
                    list.iter()
                        .position(|(s, _, _)| &*s.item == "minecraft:painting")
                        .map(|i| i + 1)
                },
                |list| {
                    list.iter()
                        .find(|(s, _, _)| &*s.item == "minecraft:painting")
                        .map(|(_, e, _)| e.tags.clone())
                        .unwrap_or_default()
                },
                paintings,
                false,
            );
        }
        if let Some(paintings) = &regenerated_op_paintings {
            splice_search_group(
                &mut search_entries,
                |s, op| is_preset_painting(s) && op,
                |list| Some(list.len()),
                |list| {
                    list.iter()
                        .find(|(s, _, _)| &*s.item == "minecraft:painting")
                        .map(|(_, e, _)| e.tags.clone())
                        .unwrap_or_default()
                },
                paintings,
                true,
            );
        }
        if let Some(horns) = &regenerated_horns {
            splice_search_group(
                &mut search_entries,
                |s, _| &*s.item == "minecraft:goat_horn",
                |list| {
                    list.iter()
                        .position(|(s, _, _)| &*s.item == "minecraft:tnt_minecart")
                        .map(|i| i + 1)
                },
                |_| Vec::new(),
                horns,
                false,
            );
        }
        if let Some(books) = &regenerated_all_books {
            splice_search_group(
                &mut search_entries,
                |s, _| &*s.item == "minecraft:enchanted_book",
                |list| {
                    list.iter()
                        .position(|(s, _, _)| &*s.item == "minecraft:ominous_trial_key")
                        .map(|i| i + 1)
                },
                |_| Vec::new(),
                books,
                false,
            );
        }
        let (mut search_items, mut search_index): (Vec<_>, Vec<_>) = search_entries
            .into_iter()
            .map(|(stack, entry, _)| (stack, entry))
            .unzip();
        if let Some(stews) = &regenerated_stews {
            if let Some(pos) = search_items
                .iter()
                .position(|s| &*s.item == "minecraft:suspicious_stew")
            {
                let fallback_tags = search_index[pos].tags.clone();
                let mut existing_entries = Vec::new();
                let mut kept_items = Vec::with_capacity(search_items.len());
                let mut kept_index = Vec::with_capacity(search_index.len());
                for (stack, entry) in search_items.drain(..).zip(search_index.drain(..)) {
                    if &*stack.item == "minecraft:suspicious_stew" {
                        existing_entries.push((stack, entry));
                    } else {
                        kept_items.push(stack);
                        kept_index.push(entry);
                    }
                }
                let mut new_items = Vec::with_capacity(stews.len());
                let mut new_index = Vec::with_capacity(stews.len());
                for stew in stews {
                    let entry = existing_entries
                        .iter()
                        .find(|(s, _)| s.same_item_same_components(stew))
                        .map(|(_, e)| e.clone())
                        .unwrap_or_else(|| {
                            let (namespace, path) = split_id(&java_lower(&stew.item));
                            SearchEntry {
                                namespace,
                                path,
                                lines: Vec::new(),
                                tags: fallback_tags.clone(),
                            }
                        });
                    new_items.push(stew.clone());
                    new_index.push(entry);
                }
                kept_items.splice(pos..pos, new_items);
                kept_index.splice(pos..pos, new_index);
                search_items = kept_items;
                search_index = kept_index;
            } else {
                append_unique_stacks(&mut search_items, stews.iter(), |stack| {
                    let (namespace, path) = split_id(&java_lower(&stack.item));
                    search_index.push(SearchEntry {
                        namespace,
                        path,
                        ..Default::default()
                    });
                });
            }
        }
        if !mod_potions.is_empty() {
            for (_, item) in POTION_ITEMS {
                if let Some(at) = add_mod_potions(&mut search_items, item, &mod_potions) {
                    // No exported lines: the name search builds them from the stack.
                    let entry = SearchEntry {
                        lines: Vec::new(),
                        ..search_index[at - 1].clone()
                    };
                    search_index.splice(at..at, std::iter::repeat_n(entry, mod_potions.len()));
                }
            }
        }
        // CreativeModeTabs.bootstrap (SEARCH): vanilla already exported its searchable
        // stacks, including search-only variants. Visit the extra categories in tab order.
        let names: HashMap<_, _> = self
            .mod_items
            .iter()
            .map(|(s, name)| (s.item.as_ref(), name))
            .collect();
        // Tags belong to the item. Build the lookup only when a variant needs it.
        let tags_by_item = std::cell::LazyCell::new(|| {
            let mut tags = HashMap::new();
            for (stack, entry, _) in &self.exported_search {
                tags.entry(stack.item.as_ref()).or_insert(&entry.tags);
            }
            tags
        });
        let index_stack = |stack: &ItemStack| {
            let mut entry = SearchEntry::for_stack(stack);
            if let Some(name) = names.get(stack.item.as_ref()) {
                // Variants use the stack's actual tooltip, including custom names.
                if stack.data().is_none() {
                    entry.lines.push((*name).clone());
                    // The exporter uses the raw path when no English name is available.
                    // Keep it searchable alongside the name shown by Names::item.
                    if name.as_str() == entry.path && entry.path.contains('_') {
                        entry.lines.push(Names::untranslated_item(&entry.path));
                    }
                }
            } else if let Some(tags) = tags_by_item.get(stack.item.as_ref()) {
                entry.tags.clone_from(tags);
            }
            entry
        };
        append_unique_stacks(&mut search_items, vanilla_additions.into_iter(), |stack| {
            search_index.push(index_stack(stack));
        });
        let mut search_edits = &[][..];
        if !edits.is_empty() {
            for i in 0..tabs.len() {
                let tab = &tabs[i];
                let tab_edits = edits_for(&tab.id);
                if tab.search {
                    search_edits = tab_edits;
                    continue;
                }
                let category = !tab.hotbar && !tab.inventory;
                for edit in tab_edits {
                    if !edit.apply(&mut tabs[i].items) || !category {
                        continue;
                    }
                    // A hook can supply the only variant of an otherwise unlisted item.
                    // An explicit removal must not bring the item back through the fallback.
                    let (CatalogEdit::Append(stack)
                    | CatalogEdit::Before(_, stack)
                    | CatalogEdit::After(_, stack)
                    | CatalogEdit::Remove(stack)) = edit;
                    listed.insert(stack.item.clone());
                    // Only vanilla needs edits mirrored into its separate Search export.
                    // Content tabs contribute their finished stacks below.
                    if tabs[i].page > 0 {
                        continue;
                    }
                    if let CatalogEdit::Remove(target) = edit
                        && tabs.iter().any(|tab| {
                            tab.page == 0
                                && !tab.search
                                && !tab.hotbar
                                && !tab.inventory
                                && tab.items.iter().any(|s| same_components(s, target))
                        })
                    {
                        continue;
                    }
                    edit_search(
                        &mut search_items,
                        &mut search_index,
                        &index_stack,
                        edit,
                        true,
                    );
                }
            }
        }
        // A removed duplicate now takes its position from the first remaining tab.
        let stacks = tabs
            .iter()
            .zip(&self.exported)
            .filter(|(tab, e)| e.category && tab.page > 0)
            .flat_map(|(tab, _)| &tab.items)
            .filter(usable);
        append_unique_stacks(&mut search_items, stacks, |stack| {
            listed.insert(stack.item.clone());
            search_index.push(index_stack(stack));
        });
        // Unlike vanilla, preserve Search access for published mods that declare no tab.
        for (stack, _) in &self.mod_items {
            if !listed.contains(&stack.item) {
                search_items.push(stack.clone());
                search_index.push(index_stack(stack));
            }
        }
        for edit in search_edits {
            edit_search(
                &mut search_items,
                &mut search_index,
                &index_stack,
                edit,
                false,
            );
        }

        let mut exported = self.exported.iter();
        tabs.retain(|tab| !exported.next().unwrap().category || !tab.items.is_empty());
        CatalogContents {
            tabs,
            search_items,
            search_index,
        }
    }
    /// Rebuild the tabs with the loaded pack modifiers.
    pub fn set_pack_modifiers(&mut self, pack: Vec<Box<dyn crate::pack_hooks::TabModifier>>) {
        if pack.is_empty() && self.pack.is_empty() {
            return;
        }
        self.pack = pack;
        self.rebuild();
        self.selected = self.selected.min(self.tabs.len().saturating_sub(1));
    }
    /// Attach the resolved suspicious stew holders and item registry order, and
    /// rebuild the Food & Drinks and Search tabs' suspicious stew stacks.
    pub fn set_stew_holders(
        &mut self,
        holders: horizon_items::flowers::SuspiciousStewHolders,
        item_order: Vec<Arc<str>>,
    ) {
        self.stew_holders = Some((holders, item_order));
        self.rebuild();
        self.selected = self.selected.min(self.tabs.len().saturating_sub(1));
    }
    /// Whether the currently attached live painting holders match `holders`.
    pub fn matches_painting_holders<'a>(
        &self,
        holders: impl ExactSizeIterator<
            Item = (
                &'a str,
                i32,
                i32,
                bool,
                Option<&'a Value>,
                Option<&'a Value>,
            ),
        >,
    ) -> bool {
        let Some(current) = &self.painting_holders else {
            return false;
        };
        current.len() == holders.len()
            && current.iter().zip(holders).all(|(a, b)| {
                a.id.as_ref() == b.0
                    && a.width == b.1
                    && a.height == b.2
                    && a.placeable == b.3
                    && a.title.as_ref() == b.4
                    && a.author.as_ref() == b.5
            })
    }
    /// Attach live `minecraft:painting_variant` holders and rebuild preset
    /// paintings in Functional Blocks, Operator Utilities, and Search.
    pub fn set_painting_holders(&mut self, holders: Option<Vec<PaintingHolder>>) {
        if self.painting_holders == holders {
            return;
        }
        self.painting_holders = holders;
        self.rebuild();
        self.selected = self.selected.min(self.tabs.len().saturating_sub(1));
        self.invalidate_catalog();
    }
    /// Whether the currently attached live `#minecraft:goat_horns` holders match `holders`.
    pub fn matches_instrument_holders<'a>(
        &self,
        holders: impl ExactSizeIterator<Item = (&'a str, Option<&'a Value>)>,
    ) -> bool {
        let Some(current) = &self.instrument_holders else {
            return false;
        };
        current.len() == holders.len()
            && current
                .iter()
                .zip(holders)
                .all(|(a, b)| a.id == b.0 && a.description.as_ref() == b.1)
    }
    /// Attach live `#minecraft:goat_horns` instrument holders and rebuild goat
    /// horns in Tools & Utilities and Search.
    pub fn set_instrument_holders(&mut self, holders: Option<Vec<InstrumentHolder>>) {
        if self.instrument_holders == holders {
            return;
        }
        self.instrument_holders = holders;
        self.rebuild();
        self.selected = self.selected.min(self.tabs.len().saturating_sub(1));
        self.invalidate_catalog();
    }
    /// Apply changes to items, icon and name. Returns whether any modifier targeted this tab.
    fn apply_pack(&self, tab: &mut Tab) -> bool {
        let mut targeted = false;
        for m in self.pack.iter().filter(|m| m.aims_at(&tab.id)) {
            targeted = true;
            let in_tag = |item: &str, tag: &str| {
                let (namespace, path) = split_id(tag);
                self.exported_search.iter().any(|(s, e, _)| {
                    *s.item == *item && e.tags.iter().any(|t| t.0 == namespace && t.1 == path)
                })
            };
            let mut ids: Vec<String> = tab.items.iter().map(|s| s.item.to_string()).collect();
            m.apply(&mut ids, &in_tag);
            let mut old = std::mem::take(&mut tab.items);
            tab.items = ids
                .into_iter()
                .map(|id| match old.iter().position(|s| *s.item == *id) {
                    Some(i) => old.remove(i),
                    None => ItemStack::new(&id, 1),
                })
                .collect();
            if let Some(icon) = m.icon() {
                tab.icon = ItemStack::new(icon, 1);
            }
            if let Some(name) = m.name() {
                tab.name = Some(component_text(name));
            }
        }
        targeted
    }
    /// `CreativeModeInventoryScreen.tryRefreshInvalidatedTabs`, which its
    /// constructor and `containerTick` run with `hasPermissions`
    /// (`Player.canUseGameMasterBlocks` and the Operator Items Tab option):
    /// the item tabs to build, by id, when the tabs need building, the first
    /// time since they loaded and whenever `permissions` changed; None when
    /// they are current. The game asks the mods for each tab's stacks
    /// (`BuildCreativeModeTabContentsEvent`) and hands them to `build`.
    pub fn tabs_to_build(&self, permissions: bool) -> Option<Vec<String>> {
        if self.built && permissions == self.permissions {
            return None;
        }
        Some(
            self.exported
                .iter()
                .filter(|e| !e.tab.search && !e.tab.inventory && !e.tab.hotbar)
                .map(|e| e.tab.id.clone())
                .collect(),
        )
    }
    /// Every tab in build order, including the three special tabs.
    pub fn catalog_tab_ids(&self) -> impl Iterator<Item = &str> {
        self.exported.iter().map(|export| export.tab.id.as_str())
    }

    /// Operator-only items cannot be reintroduced through the new edit lane.
    /// `CreativeModeTabs.bootstrap` (OP_BLOCKS): match the fixed utility items
    /// by ID even with a different patch, and match permission-only variants
    /// (such as preset paintings) by exact stack. Older exports contain no OP
    /// contents, so their `permissions_only` metadata cannot answer the first case.
    pub fn operator_only(&self, stack: &ItemStack) -> bool {
        if matches!(
            stack.item.as_ref(),
            "minecraft:command_block"
                | "minecraft:chain_command_block"
                | "minecraft:repeating_command_block"
                | "minecraft:command_block_minecart"
                | "minecraft:jigsaw"
                | "minecraft:structure_block"
                | "minecraft:structure_void"
                | "minecraft:barrier"
                | "minecraft:debug_stick"
                | "minecraft:test_instance_block"
                | "minecraft:test_block"
                | "minecraft:light"
        ) {
            return true;
        }
        if let Some(holders) = &self.painting_holders
            && let Some(variant) = preset_painting_variant(stack)
            && let Some(holder) = holders.iter().find(|h| h.id.as_ref() == variant)
        {
            return !holder.placeable;
        }
        self.exported_search
            .iter()
            .any(|(item, _, op)| *op && same_components(item, stack))
    }
    /// Invalidate collected contents after client resources are published, even
    /// when permissions have not changed. The next refresh recollects mod stacks.
    pub fn invalidate_build(&mut self) {
        self.built = false;
        self.invalidate_catalog();
        *self
            .lines_cache
            .get_mut()
            .unwrap_or_else(|e| e.into_inner()) = None;
        self.forget_items();
    }
    /// `CreativeModeTabs.buildAllTabContents` with `permissions` and the
    /// stacks mods add (`added`, by tab id, for the tabs `tabs_to_build`
    /// named). A selected tab left without stacks (the operator tab) gives
    /// way to the default tab; any other keeps its first row
    /// (`refreshCurrentTabContents`).
    pub fn build(
        &mut self,
        permissions: bool,
        added: Vec<(String, Vec<ItemStack>)>,
        names: &Names,
    ) {
        self.build_catalog(permissions, Some(added), Some(Vec::new()), names);
    }

    /// Assemble the shared catalog, retaining the legacy contributions when
    /// the client refreshes only the new, both-side edit lane.
    pub fn build_catalog(
        &mut self,
        permissions: bool,
        added: Option<Vec<(String, Vec<ItemStack>)>>,
        edits: Option<Vec<(String, Vec<CatalogEdit>)>>,
        names: &Names,
    ) {
        let selected = self
            .pending_selected_tab
            .take()
            .unwrap_or_else(|| self.tab().id.clone());
        let row = if self.scroll == 0.0 {
            0
        } else {
            self.first_row(names)
        };
        if let Some(added) = added {
            self.built = true;
            self.added = added;
        } else if !self.built || self.permissions != permissions {
            self.built = false;
            self.added.clear();
        }
        self.permissions = permissions;
        if let Some(edits) = edits {
            self.edits = edits;
            self.catalog_built = true;
        }
        self.rebuild();
        match self.tabs.iter().position(|t| t.id == selected) {
            Some(tab) => {
                self.selected = tab;
                if !Self::on_every_page(&self.tabs[tab]) {
                    self.page = self.tabs[tab].page;
                }
                // ItemPickerMenu.getScrollForRowIndex.
                self.scroll = if row == 0 {
                    0.0
                } else {
                    let hidden = self.hidden_rows(names);
                    if hidden > 0 {
                        (row as f32 / hidden as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                };
            }
            None => {
                // CreativeModeTabs.getDefaultTab.
                let default = self
                    .tabs
                    .iter()
                    .position(|t| t.id == "minecraft:building_blocks");
                self.select(default.unwrap_or(0));
            }
        }
        self.page = self.page.min(self.pages() - 1);
    }
    /// Where a stack comes in the creative tabs (the search tab lists them
    /// all, in tab order): the same stack's place, else its item's first.
    /// None for items the tabs don't show.
    pub fn order_of(&self, stack: &ItemStack) -> Option<usize> {
        let items = &self.search_items;
        items
            .iter()
            .position(|s| s.same_item_same_components(stack))
            .or_else(|| items.iter().position(|s| s.item == stack.item))
    }
    /// The tabs without their stacks: what the screen draws of them each frame.
    pub fn tab_headers(&self) -> Vec<Tab> {
        self.tabs.iter().map(Tab::header).collect()
    }
    pub fn tab(&self) -> &Tab {
        if self.tabs.is_empty() {
            // An empty export (`{"tabs":[]}`) or a rebuild that filtered
            // every category tab away leaves no tabs. `tabs.len() - 1`
            // would underflow; return a shared empty tab instead, so
            // `set_permissions`/`select`/`items` keep working.
            static EMPTY_TAB: OnceLock<Tab> = OnceLock::new();
            return EMPTY_TAB.get_or_init(|| Tab {
                id: String::new(),
                title: String::new(),
                icon: ItemStack::new("minecraft:stone", 1),
                items: Vec::new(),
                top: true,
                column: 0,
                search: false,
                inventory: false,
                hotbar: false,
                page: 0,
                name: None,
            });
        }
        &self.tabs[self.selected.min(self.tabs.len() - 1)]
    }
    /// The search tab's index (`CreativeModeTabs.searchTab`), the tab the chat
    /// key opens while another one is shown.
    pub fn search_tab(&self) -> Option<usize> {
        self.tabs.iter().position(|t| t.search)
    }
    /// selectTab: a different tab empties the search box; the scrollbar goes to the top.
    /// A tab on another page shows that page.
    pub fn select(&mut self, tab: usize) {
        if tab != self.selected {
            self.search.set_value("");
        }
        self.selected = tab;
        if let Some(t) = self.tabs.get(tab)
            && !Self::on_every_page(t)
        {
            self.page = t.page;
        }
        self.scroll = 0.0;
        // The search box is shown, focused and impossible to unfocus only on
        // its own tab; another tab hides it and takes the focus away.
        let search = self.tab().search;
        if search {
            self.search.reset_blink();
        }
        self.search.focused = search;
    }
    /// How many pages of tabs there are (1 without mods' tabs).
    pub fn pages(&self) -> u32 {
        self.tabs.iter().map(|t| t.page + 1).max().unwrap_or(1)
    }
    /// The tabs every page shows (NeoForge's): the right-hand ones, saved
    /// hotbars, search, operator blocks and the inventory.
    fn on_every_page(t: &Tab) -> bool {
        t.column >= 5
    }
    /// Whether tab `t` shows on the page shown.
    pub fn on_page(&self, t: &Tab) -> bool {
        t.page == self.page || Self::on_every_page(t)
    }
    /// Shows page `page` (NeoForge's page buttons) and selects its first tab,
    /// unless the selected tab is one every page shows.
    pub fn set_page(&mut self, page: u32) {
        let page = page.min(self.pages() - 1);
        let kept = self
            .tabs
            .get(self.selected)
            .is_some_and(Self::on_every_page);
        if !kept
            && let Some(first) = self
                .tabs
                .iter()
                .position(|t| t.page == page && !Self::on_every_page(t))
        {
            self.select(first);
        }
        self.page = page;
    }
    /// The search tab's stacks.
    pub fn search_items(&self) -> &[ItemStack] {
        &self.search_items
    }
    /// Use the active session's registry to resolve enchantments in tabs and search tooltips.
    pub fn set_enchantments(&mut self, enchantments: Arc<Enchantments>) {
        if !Arc::ptr_eq(&self.enchantments, &enchantments) {
            self.enchantments = enchantments;
            self.live_enchantments = !self.enchantments.list.is_empty();
            self.rebuild();
            self.selected = self.selected.min(self.tabs.len().saturating_sub(1));
            self.invalidate_catalog();
        }
    }
    /// The game's normal creative tooltip lines for the search items (mod
    /// edits included), lower-cased here; they stand in for the exported and
    /// localized lines until the language, catalog or registry changes.
    pub fn set_search_tooltip_lines(&mut self, lines: Vec<Vec<String>>) {
        let lines: Arc<[Vec<String>]> = lines
            .into_iter()
            .map(|ls| ls.into_iter().map(|l| java_lower(&l)).collect())
            .collect();
        *self
            .lines_cache
            .get_mut()
            .unwrap_or_else(|e| e.into_inner()) = Some((lang::generation(), true, lines));
        self.forget_items();
    }
    /// Whether the game still owes the search its tooltip lines: none
    /// supplied for the current language and catalog.
    pub fn search_tooltip_lines_stale(&self) -> bool {
        let cache = self.lines_cache.lock().unwrap_or_else(|e| e.into_inner());
        !matches!(
            cache.as_ref(),
            Some((built, true, lines))
                if *built == lang::generation() && lines.len() == self.search_items.len()
        )
    }
    /// Opening the screen: vanilla rebuilds CreativeModeInventoryScreen, whose
    /// init() makes a fresh search box and a zeroed scrollbar; only the tab
    /// persists (its static selectedTab). selectTab on the reopened screen
    /// takes the oldTab != tab branch, so it empties and refocuses the box.
    pub fn reopen(&mut self) {
        // A mod may have changed its tooltip text while the screen was closed,
        // even when the catalog and language stayed the same.
        let cache = self
            .lines_cache
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());
        if matches!(cache, Some((_, true, _))) {
            *cache = None;
            self.forget_items();
        }
        self.search.set_value("");
        self.release();
        self.scroll = 0.0;
        self.search.focused = self.tab().search;
        if self.search.focused {
            self.search.reset_blink();
        }
    }
    /// `CreativeModeInventoryScreen.refreshSearchResults`: indices into `search_items`,
    /// matching tag text after `#` or tooltip text and ids in the name search.
    pub fn search_results(&self, term: &str, names: &Names) -> Vec<usize> {
        let english = lang::code() == lang::DEFAULT
            && names.display_get("itemGroup.search").as_deref() == names.get("itemGroup.search");
        let mut provided = false;
        let local = if term.is_empty() || term.starts_with('#') {
            Arc::from([])
        } else {
            let generation = lang::generation();
            let mut cache = self.lines_cache.lock().unwrap_or_else(|e| e.into_inner());
            match cache.as_ref().filter(|(built, _, lines)| {
                *built == generation && lines.len() == self.search_items.len()
            }) {
                Some((_, is_provided, lines)) => {
                    provided = *is_provided;
                    lines.clone()
                }
                None if english && self.search_index.iter().all(|e| !e.lines.is_empty()) => {
                    // The exported English lines are the whole index.
                    Arc::from([])
                }
                None => {
                    let lines = self.localized_lines(&|k| names.display_get(k), english);
                    *cache = Some((generation, false, lines.clone()));
                    lines
                }
            }
        };
        self.search_results_in(term, names, &local, english && !provided, provided)
    }
    /// `SessionSearchTrees.getTooltipLines`: the translated tooltip lines for the name search.
    fn localized_lines(
        &self,
        translate: &dyn Fn(&str) -> Option<String>,
        english: bool,
    ) -> Arc<[Vec<String>]> {
        self.search_items
            .iter()
            .zip(&self.search_index)
            .map(|(s, entry)| {
                // In English only fill gaps in the export, including regenerated stews.
                if english && !entry.lines.is_empty() {
                    return Vec::new();
                }
                let mut lines = crate::item_tooltip::lines(
                    s,
                    None,
                    &crate::item_tooltip::NoAttributeListener,
                    &self.enchantments,
                    translate,
                    // The search cache has no attribute catalog: vanilla's look.
                    &|_| None,
                );
                // SuspiciousStewEffects.addToTooltip requires the creative flag.
                // Keep these out of the recipe book's shared tooltip builder.
                if &*s.item == "minecraft:suspicious_stew"
                    || s.data().is_some_and(|d| !d.stew_effects.is_empty())
                {
                    lines.extend(
                        crate::item_tooltip::stew_lines(
                            s,
                            true,
                            &crate::item_tooltip::tooltip_display(s),
                            20.0,
                            translate,
                        )
                        .into_iter()
                        .map(|(line, _)| line),
                    );
                }
                if &*s.item == "minecraft:painting"
                    && let Some(holders) = &self.painting_holders
                    && let Some(variant) = preset_painting_variant(s)
                    && let Some(holder) = holders.iter().find(|h| h.id.as_ref() == variant)
                {
                    for part in [&holder.title, &holder.author].into_iter().flatten() {
                        let text = component_plain(part, translate);
                        if !text.is_empty() {
                            lines.push(text);
                        }
                    }
                    let dim = translate("painting.dimensions")
                        .map(|t| {
                            t.replacen("%s", &holder.width.to_string(), 1).replacen(
                                "%s",
                                &holder.height.to_string(),
                                1,
                            )
                        })
                        .unwrap_or_else(|| format!("{}x{}", holder.width, holder.height));
                    lines.push(dim);
                }
                if &*s.item == "minecraft:goat_horn"
                    && let Some(holders) = &self.instrument_holders
                    && let Some(id) = horizon_items::items::instrument_id(s)
                    && let Some(desc) = holders
                        .iter()
                        .find(|h| h.id == id)
                        .and_then(|h| h.description.as_ref())
                {
                    let text = component_plain(desc, translate);
                    if !text.is_empty() {
                        let fallback_key = format!("instrument.{}", id.replacen(':', ".", 1));
                        if text != fallback_key {
                            lines.retain(|l| l != &fallback_key);
                        }
                        if !lines.iter().any(|l| l == &text) {
                            lines.push(text);
                        }
                    }
                }
                lines.iter().map(|l| java_lower(l)).collect()
            })
            .collect()
    }
    fn search_results_in(
        &self,
        term: &str,
        names: &Names,
        local: &[Vec<String>],
        english: bool,
        provided: bool,
    ) -> Vec<usize> {
        let all = 0..self.search_index.len();
        if term.is_empty() {
            return all.collect();
        }
        if let Some(tag) = term.strip_prefix('#') {
            // IdSearchTree over the stacks' tags.
            let text = java_lower(tag);
            return all
                .filter(|&i| {
                    let tags = &self.search_index[i].tags;
                    match text.split_once(':') {
                        None => any(tags.iter().map(|t| t.1.as_str()), &text),
                        Some((ns, path)) => {
                            let (ns, path) = (java_trim(ns), java_trim(path));
                            any(tags.iter().map(|t| t.0.as_str()), ns)
                                && any(tags.iter().map(|t| t.1.as_str()), path)
                        }
                    }
                })
                .collect();
        }
        // FullTextSearchTree: the creative tooltip lines in the selected
        // language, and the item id after a colon. The export's lines are
        // English (they come from the vanilla jars), so they stand in only
        // while the language is English; otherwise every line (name, lore,
        // effects, ...) is rebuilt through the language, as vanilla's
        // getTooltipLines does.
        let text = java_lower(term);
        all.filter(|&i| {
            let e = &self.search_index[i];
            let fallback;
            let lines: &[String] = if e.lines.is_empty() {
                fallback = [java_lower(&names.item(&self.search_items[i].item))];
                &fallback
            } else {
                &e.lines
            };
            let exported = !provided && (english || e.lines.is_empty());
            let local = local.get(i).map_or(&[][..], Vec::as_slice);
            let hit = |t: &str| {
                (exported && any(lines.iter().map(String::as_str), t))
                    || any(local.iter().map(String::as_str), t)
            };
            match text.split_once(':') {
                None => hit(&text),
                Some((ns, path)) => {
                    let (ns, path) = (java_trim(ns), java_trim(path));
                    e.namespace.contains(ns) && (e.path.contains(path) || hit(path))
                }
            }
        })
        .collect()
    }
    /// Items shown by the selected tab (the search tab filters by `search`),
    /// worked out again only when the tab, the search or the language changed.
    pub fn items(&self, names: &Names) -> Arc<[ItemStack]> {
        if self.tabs.is_empty() {
            return Arc::from([]);
        }
        let tab = self.selected.min(self.tabs.len() - 1);
        let search = if self.tab().search {
            self.search.value.as_str()
        } else {
            ""
        };
        let language_generation = lang::generation();
        let mut shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = shown.as_ref()
            && s.tab == tab
            && s.search == search
            && s.language_generation == language_generation
        {
            return s.items.clone();
        }
        let items: Arc<[ItemStack]> = if self.tab().search {
            self.search_results(search, names)
                .into_iter()
                .map(|i| self.search_items[i].clone())
                .collect()
        } else {
            self.grid_items(self.tab()).into()
        };
        *shown = Some(Shown {
            tab,
            search: search.to_owned(),
            language_generation,
            items: items.clone(),
        });
        items
    }
    /// `CreativeModeInventoryScreen.selectTab` for the HOTBAR tab: the nine
    /// saved rows of `HotbarManager` as the tab's items, an empty stack (count
    /// 0) for an empty slot.
    pub fn set_saved_hotbars(&mut self, items: Vec<ItemStack>) {
        self.saved_hotbars = Some(items);
        self.rebuild_hotbar_grid();
        self.forget_items();
    }

    fn rebuild_hotbar_grid(&mut self) {
        self.edited_hotbars = self.saved_hotbars.as_ref().and_then(|saved| {
            let tab = self.tabs.iter().find(|tab| tab.hotbar)?;
            let (_, edits) = self.edits.iter().find(|(id, _)| *id == tab.id)?;
            let mut items = saved.clone();
            for edit in edits {
                edit.apply(&mut items);
            }
            Some(items)
        });
    }

    fn grid_items<'a>(&'a self, tab: &'a Tab) -> &'a [ItemStack] {
        if tab.hotbar {
            self.edited_hotbars
                .as_deref()
                .or(self.saved_hotbars.as_deref())
                .unwrap_or(&tab.items)
        } else {
            &tab.items
        }
    }
    /// Drop the shown items, so the next `items` works them out again: a
    /// reload can rename items without changing the Search label.
    pub fn forget_items(&self) {
        *self.shown.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    pub fn rows(&self, names: &Names) -> usize {
        self.items(names).len().div_ceil(9)
    }
    /// ItemPickerMenu.calculateRowCount: rows beyond the five shown.
    fn hidden_rows(&self, names: &Names) -> i32 {
        self.rows(names) as i32 - 5
    }
    fn first_row_for(scroll: f32, len: usize) -> usize {
        let hidden = len.div_ceil(9) as i32 - 5;
        ((scroll * hidden as f32 + 0.5) as i32).max(0) as usize
    }
    /// First visible grid row for the scroll position (getRowIndexForScroll).
    pub fn first_row(&self, names: &Names) -> usize {
        Self::first_row_for(self.scroll, self.items(names).len())
    }
    /// CreativeModeInventoryScreen.canScroll: more than five rows, on a tab with a scrollbar.
    pub fn can_scroll(&self, names: &Names) -> bool {
        !self.tab().inventory && self.items(names).len() > 45
    }
    /// insideScrollbar, for a point relative to the screen origin.
    pub fn inside_scrollbar(&self, x: f32, y: f32) -> bool {
        x >= Self::SCROLL_X
            && y >= Self::SCROLL_Y
            && x < Self::SCROLL_X + Self::SCROLL_WIDTH
            && y < Self::SCROLL_Y + Self::SCROLL_HEIGHT
            && !self.tab().inventory
    }
    /// mouseClicked on the scrollbar: it is held only if the tab can scroll
    /// (the thumb doesn't move until the mouse does).
    pub fn press_scrollbar(&mut self, x: f32, y: f32, names: &Names) -> bool {
        if !self.inside_scrollbar(x, y) {
            return false;
        }
        self.scrolling = self.can_scroll(names);
        true
    }
    /// `CreativeModeInventoryScreen.extractRenderState`: over the scrollbar the
    /// cursor is the pointing hand, the vertical resize while it is held, and
    /// not-allowed when there is nothing to scroll. `mouse` is relative to the
    /// screen origin, like [`Self::inside_scrollbar`]; None away from the bar.
    pub fn scrollbar_cursor(
        &self,
        mouse: (f32, f32),
        names: &Names,
    ) -> Option<crate::widgets::Cursor> {
        use crate::widgets::Cursor;
        if !self.inside_scrollbar(mouse.0, mouse.1) {
            return None;
        }
        Some(if !self.can_scroll(names) {
            Cursor::NotAllowed
        } else if self.scrolling {
            Cursor::ResizeNs
        } else {
            Cursor::PointingHand
        })
    }
    /// mouseDragged while the scrollbar is held, at a cursor height relative to
    /// the screen origin, wherever the cursor is (even off the track or the window).
    pub fn drag_scrollbar(&mut self, y: f32) -> bool {
        if !self.scrolling {
            return false;
        }
        let (top, bottom) = (Self::SCROLL_Y, Self::SCROLL_Y + Self::SCROLL_HEIGHT);
        self.scroll = ((y - top - 7.5) / (bottom - top - 15.0)).clamp(0.0, 1.0);
        true
    }
    /// mouseReleased.
    pub fn release(&mut self) {
        self.scrolling = false;
    }
    /// mouseScrolled: ItemPickerMenu.subtractInputFromScroll.
    pub fn wheel(&mut self, amount: f64, names: &Names) {
        if !self.can_scroll(names) {
            return;
        }
        let rows = self.hidden_rows(names) as f64;
        self.scroll = (self.scroll - (amount / rows) as f32).clamp(0.0, 1.0);
    }
    /// The scroller sprite's offset from the top of the track.
    pub fn scroller_offset(&self) -> f32 {
        ((Self::SCROLL_HEIGHT - 17.0) * self.scroll) as i32 as f32
    }
    /// The tabs whose `CreativeModeTab.contains(stack)` holds, in
    /// `CreativeModeTabs.tabs()` order, the search tab left out: the stack is
    /// among the tab's search-tab items, by item and components. The export
    /// lists each tab's own items; the search tab's stacks that no tab shows
    /// (the enchanted books below their top level, `SEARCH_TAB_ONLY`) belong
    /// to the tabs that show their item.
    pub fn tabs_containing(&self, stack: &ItemStack) -> Vec<usize> {
        let category = |t: &Tab| !t.search && !t.inventory;
        let tabs_where = |shows: &dyn Fn(&ItemStack) -> bool| -> Vec<usize> {
            (0..self.tabs.len())
                .filter(|&i| {
                    let tab = &self.tabs[i];
                    category(tab) && self.grid_items(tab).iter().any(shows)
                })
                .collect()
        };
        let found = tabs_where(&|s| same_components(s, stack));
        if found.is_empty() && self.search_items.iter().any(|s| same_components(s, stack)) {
            return tabs_where(&|s| s.item == stack.item);
        }
        found
    }
    /// The `#namespace:path` lines `getTooltipFromContainerItem` adds for a
    /// search tab stack while the search is a `#` query: the item tags
    /// `updateVisibleTags` keeps for the text after `#` (the path contains it;
    /// with a colon, the namespace and the path each contain their part) that
    /// the stack has.
    pub fn search_tag_lines(&self, stack: &ItemStack) -> Vec<String> {
        let Some(text) = self.search.value.strip_prefix('#') else {
            return Vec::new();
        };
        let Some(entry) = self
            .search_items
            .iter()
            .position(|s| same_components(s, stack))
            .and_then(|i| self.search_index.get(i))
        else {
            return Vec::new();
        };
        let visible = |(ns, path): &(String, String)| match text.split_once(':') {
            None => path.contains(text),
            Some((n, p)) => ns.contains(java_trim(n)) && path.contains(java_trim(p)),
        };
        entry
            .tags
            .iter()
            .filter(|t| visible(t))
            .map(|(ns, path)| format!("#{ns}:{path}"))
            .collect()
    }
    /// Tab button position relative to the screen origin (CreativeModeInventoryScreen.getTabX/Y).
    pub fn tab_position(tab: &Tab) -> (f32, f32) {
        let mut x = tab.column as f32 * 27.0;
        if tab.column >= 5 {
            // Right-aligned tabs (search, operator, inventory).
            x = Self::WIDTH - 27.0 * (7 - tab.column) as f32 + 1.0;
        }
        let y = if tab.top {
            -Self::TAB_ROW_DEPTH
        } else {
            Self::HEIGHT - 4.0
        };
        (x, y)
    }
    /// `CreativeModeInventoryScreen.checkTabHovering`: the tab whose icon
    /// rectangle, 3 pixels in from its 26x32 slot (`isHovering(x + 3, y + 3,
    /// 21, 27)`), holds the cursor. The screen draws its display name.
    /// Tabs on another page share those slots, so only a tab on `page` (or
    /// one every page shows) can be hovered, as a click already does.
    pub fn hovered_tab(
        tabs: &[Tab],
        page: u32,
        origin: (f32, f32),
        cursor: (f32, f32),
    ) -> Option<usize> {
        tabs.iter().position(|tab| {
            if tab.page != page && !Self::on_every_page(tab) {
                return false;
            }
            let (x, y) = Self::tab_position(tab);
            let (x, y) = (origin.0 + x + 3.0, origin.1 + y + 3.0);
            cursor.0 >= x && cursor.0 < x + 21.0 && cursor.1 >= y && cursor.1 < y + 27.0
        })
    }
    /// `CreativeModeInventoryScreen.extractTabButton`'s cursor: an unselected
    /// tab asks for the pointing hand when the whole-pixel mouse, relative to
    /// the screen origin, is strictly inside its 26x32 button.
    pub fn tab_wants_hand(tab: &Tab, selected: bool, mouse: (f32, f32)) -> bool {
        let (x, y) = Self::tab_position(tab);
        let (mx, my) = (mouse.0.floor(), mouse.1.floor());
        !selected && mx > x && my > y && mx < x + 26.0 && my < y + 32.0
    }
}
/// Whether a suffix array of `strings` has a suffix starting with `text`:
/// some string contains it (none for no strings, even when `text` is empty).
fn any<'a>(strings: impl IntoIterator<Item = &'a str>, text: &str) -> bool {
    strings.into_iter().any(|s| s.contains(text))
}
/// `ItemStack.isSameItemSameComponents`, the count left out, as the
/// tabs' `ItemStackLinkedSet` compares: no components and empty ones match.
fn same_components(a: &ItemStack, b: &ItemStack) -> bool {
    a.item == b.item
        && a.damage == b.damage
        && match (a.data(), b.data()) {
            (None, None) => true,
            (Some(left), Some(right)) => left == right,
            // A creative tooltip checks thousands of unrelated items. Only
            // a mixed pair of the same item needs an empty patch to compare.
            (Some(data), None) | (None, Some(data)) => {
                *data == crate::item_data::StackData::default()
            }
        }
}
/// `CreativeModeInventoryScreen.getTooltipFromContainerItem`: the plain
/// tooltip only for a category tab's own grid slots (`CustomCreativeSlot`);
/// everywhere else in the screen the tab names (and, on the search tab's
/// grid, the tag lines) follow the item's name.
pub fn tooltip_lists_tabs(category_tab: bool, grid_slot: bool) -> bool {
    !(category_tab && grid_slot)
}
/// String.toLowerCase(Locale.ROOT).
fn java_lower(s: &str) -> String {
    s.to_lowercase()
}
/// String.trim: strips code points up to U+0020.
fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}
/// Identifier.parse's namespace and path (default namespace `minecraft`).
fn split_id(id: &str) -> (String, String) {
    match id.split_once(':') {
        Some((ns, path)) => (ns.to_owned(), path.to_owned()),
        None => ("minecraft".to_owned(), id.to_owned()),
    }
}
/// The slot under the cursor, for the search tab's keys.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hover {
    Nothing,
    /// A display slot (`isCreativeSlot`), showing an item or past the end.
    Display {
        filled: bool,
    },
    /// Any other slot: the hotbar row, or the inventory tab's slots.
    Slot,
}

/// `CreativeModeInventoryScreen.keyPressed` on the search tab: whether a
/// key is a hotbar swap on the hovered slot instead of text for the search
/// box. `numeric` is `getNumericKeyValue().isPresent()` (the digit and keypad
/// keys); `hotbar_key` is a `keyHotbarSlots` key. Over an empty display slot
/// the key types (`doQuickSwap` is false), and `checkHotbarKeyPressed` needs
/// a hovered slot and an empty cursor.
pub fn search_key_swaps(numeric: bool, hotbar_key: bool, hover: Hover, carrying: bool) -> bool {
    let quick_swap = hover != Hover::Display { filled: false };
    quick_swap && numeric && hotbar_key && !carrying && hover != Hover::Nothing
}

/// What a click on an item tab's display slot does besides changing the
/// carried stack.
#[derive(Clone, PartialEq, Debug)]
pub enum DisplayClick {
    Nothing,
    /// SWAP: the hotbar slot gets a full stack of the item.
    Hotbar(usize, ItemStack),
    /// SWAP with button 40 (Key F): the off-hand gets a full stack of the item.
    Offhand(ItemStack),
    /// THROW: a copy of the item is dropped.
    Drop(ItemStack),
}

/// Whether a stack has `minecraft:creative_slot_lock`.
pub fn slot_locked(stack: &ItemStack) -> bool {
    stack
        .data()
        .is_some_and(|d| d.other("minecraft:creative_slot_lock").is_some())
}

/// `ItemStack.getMaxStackSize` for a copy taken from the creative screen: the
/// stack's `minecraft:max_stack_size` component, clamped to the codec's
/// 1..=99, otherwise the item's own size.
pub fn creative_stack_limit(stack: &ItemStack, item_max: u32) -> u32 {
    match stack
        .data()
        .and_then(|data| data.other("minecraft:max_stack_size"))
    {
        Some(horizon_core::nbt::Tag::Int(n)) => (*n).clamp(1, 99) as u32,
        _ => item_max,
    }
}

/// `CreativeModeInventoryScreen.slotClicked` on a display slot
/// (`slot.container == CONTAINER`): `shown` is the slot's item (None past
/// the tab's end) and `max` gives an item's max stack size. The tab's items
/// are never changed: clicks make copies.
pub fn click_display(
    carried: &mut Option<ItemStack>,
    shown: Option<&ItemStack>,
    max: impl Fn(&ItemStack) -> u32,
    button: i32,
    input: crate::menu::Input,
) -> DisplayClick {
    use crate::menu::Input;
    // CustomCreativeSlot.mayPickup: a `creative_slot_lock` stack (the saved
    // toolbars' hint) can't be clicked at all.
    if shown.is_some_and(slot_locked) {
        return DisplayClick::Nothing;
    }
    let copy = |s: &ItemStack, count: u32| ItemStack { count, ..s.clone() };
    let quick_key = input == Input::QuickMove;
    match input {
        Input::Swap => {
            return match shown {
                Some(s) if button == 40 => DisplayClick::Offhand(copy(s, max(s))),
                Some(s) if (0..9).contains(&button) => {
                    DisplayClick::Hotbar(button as usize, copy(s, max(s)))
                }
                Some(_) | None => DisplayClick::Nothing,
            };
        }
        Input::Clone => {
            if carried.is_none()
                && let Some(s) = shown
            {
                *carried = Some(copy(s, max(s)));
            }
            return DisplayClick::Nothing;
        }
        Input::Throw => {
            return match shown {
                Some(s) => DisplayClick::Drop(copy(s, if button == 0 { 1 } else { max(s) })),
                None => DisplayClick::Nothing,
            };
        }
        _ => {}
    }
    match (carried.as_mut(), shown) {
        (Some(c), Some(s)) if c.item == s.item && c.extra == s.extra && c.damage == s.damage => {
            // isSameItemSameComponents: grow, fill or shrink what is carried.
            if button == 0 {
                if quick_key {
                    c.count = max(c);
                } else if c.count < max(c) {
                    c.count += 1;
                }
            } else {
                c.count -= 1;
            }
        }
        (None, Some(s)) => {
            *carried = Some(copy(s, if quick_key { max(s) } else { s.count }));
        }
        (Some(c), _) => {
            if button == 0 {
                *carried = None;
            } else {
                c.count -= 1;
            }
        }
        (None, None) => {}
    }
    if carried.as_ref().is_some_and(|c| c.count == 0) {
        *carried = None;
    }
    DisplayClick::Nothing
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::Tag;

    fn stack(item: &str, count: u32) -> ItemStack {
        ItemStack::new_arc(format!("minecraft:{item}").into(), count)
    }

    #[test]
    fn mod_potions_follow_the_last_vanilla_stack_of_each_item() {
        let stack = |item: &str, potion: &str| ItemStack::new(item, 1).with_potion(potion);
        let mut items = vec![
            stack("minecraft:potion", "minecraft:water"),
            stack("minecraft:potion", "minecraft:luck"),
            ItemStack::new("minecraft:apple", 1),
        ];
        let mods = ["gems:haste".to_owned()];
        assert_eq!(
            add_mod_potions(&mut items, "minecraft:potion", &mods),
            Some(2)
        );
        assert_eq!(items[2].potion(), Some("gems:haste"));
        assert_eq!(items.len(), 4);
        assert_eq!(
            add_mod_potions(&mut items, "minecraft:tipped_arrow", &mods),
            None
        );
        assert_eq!(items.len(), 4);
        // Each category tab gets its own items only.
        let vanilla = [
            stack("minecraft:potion", "minecraft:luck"),
            stack("minecraft:tipped_arrow", "minecraft:luck"),
        ];
        let added = |tab: &str| {
            let mut items = vanilla.to_vec();
            add_mod_potions_to_tab(tab, &mut items, &mods);
            items
                .iter()
                .filter(|s| s.potion() == Some("gems:haste"))
                .map(|s| s.item.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(added("minecraft:food_and_drinks"), ["minecraft:potion"]);
        assert_eq!(added("minecraft:combat"), ["minecraft:tipped_arrow"]);
        assert!(added("minecraft:ingredients").is_empty());
    }

    #[test]
    fn rebuild_deduplicates_nested_variants_in_category_and_search_order() {
        let mut creative = tooltip_tabs();
        let tab_id = "minecraft:building_blocks";
        let mut added = vec![stack("oak_log", 64), stack("air", 1), stack("stone", 0)];
        let variants: Vec<_> = (0..256)
            .map(|variant| {
                let mut inner = stack("stone", 1 + variant % 2);
                inner.data_mut().set_other(
                    "minecraft:custom_data",
                    Some(Tag::compound([(
                        "marker",
                        Tag::List(vec![Tag::Int((variant / 2) as i32)]),
                    )])),
                );
                let mut outer = stack("shulker_box", 1);
                outer.data_mut().container.push((0, inner));
                outer
            })
            .collect();
        added.extend(variants.iter().cloned());
        let mut duplicate = variants[0].clone();
        duplicate.count = 2;
        duplicate.data_mut().bundle_selected.0 = 1;
        added.push(duplicate.clone());
        let mut expected_search = creative.search_items.clone();
        expected_search.extend(variants.iter().cloned());
        let mut expected_category = vec![stack("oak_log", 1)];
        expected_category.extend(variants);
        creative.build(
            false,
            vec![
                (tab_id.to_owned(), added),
                (
                    "minecraft:natural_blocks".to_owned(),
                    vec![duplicate.clone()],
                ),
            ],
            &Names::default(),
        );
        let category = |id: &str| &creative.tabs.iter().find(|tab| tab.id == id).unwrap().items;
        assert_eq!(category(tab_id), &expected_category);
        assert_eq!(
            category("minecraft:natural_blocks").last(),
            Some(&duplicate)
        );
        assert_eq!(creative.search_items, expected_search);
        assert_eq!(creative.search_index.len(), creative.search_items.len());
    }

    /// A middle-click on a display item copies `getMaxStackSize`. The component
    /// wins over the item's 64; a stack without one still copies the item's size.
    #[test]
    fn a_display_click_copies_the_stacks_own_max_stack_size() {
        use crate::menu::Input;
        let limit = |s: &ItemStack| creative_stack_limit(s, 64);
        let mut plain = None;
        click_display(&mut plain, Some(&stack("stone", 1)), limit, 0, Input::Clone);
        assert_eq!(plain.unwrap().count, 64);

        let mut shown = stack("stone", 1);
        shown
            .data_mut()
            .set_other("minecraft:max_stack_size", Some(Tag::Int(16)));
        let mut carried = None;
        click_display(&mut carried, Some(&shown), limit, 0, Input::Clone);
        assert_eq!(carried.unwrap().count, 16);
    }

    /// One click on a display slot showing one stone (max 64; pearls 16).
    fn display(
        carried: Option<ItemStack>,
        button: i32,
        input: crate::menu::Input,
    ) -> (Option<ItemStack>, DisplayClick) {
        let mut carried = carried;
        let max = |s: &ItemStack| if s.item.ends_with("pearl") { 16 } else { 64 };
        let effect = click_display(&mut carried, Some(&stack("stone", 1)), max, button, input);
        (carried, effect)
    }

    /// Tabs as the export lists them: two block tabs sharing the oak log,
    /// ingredients with the top-level book only, the search tab with every
    /// stack (a level 1 book only there) and its tags, the inventory.
    fn tooltip_tabs() -> Creative {
        let book = |level: u8| {
            format!(
                r#"{{components:{{"minecraft:stored_enchantments":{{"minecraft:sharpness":{level}}}}},count:1,id:"minecraft:enchanted_book"}}"#
            )
        };
        let log = r#"{count:1,id:"minecraft:oak_log"}"#;
        let dirt = r#"{count:1,id:"minecraft:dirt"}"#;
        let tab = |id: &str, kind: &str, items: Vec<String>| serde_json::json!({"id": id, "type": kind, "title": id, "icon": log, "items": items});
        let mut search = tab(
            "minecraft:search",
            "SEARCH",
            vec![log.into(), dirt.into(), book(1), book(5)],
        );
        search["lines"] = serde_json::json!([[], [], [], []]);
        search["tags"] = serde_json::json!([
            [
                "minecraft:logs",
                "minecraft:oak_logs",
                "minecraft:logs_that_burn"
            ],
            ["minecraft:dirt"],
            [],
            []
        ]);
        Creative::from_json(&serde_json::json!({"tabs": [
            tab("minecraft:building_blocks", "CATEGORY", vec![log.into()]),
            tab("minecraft:natural_blocks", "CATEGORY", vec![log.into(), dirt.into()]),
            tab("minecraft:hotbar", "HOTBAR", vec![]),
            search,
            tab("minecraft:ingredients", "CATEGORY", vec![book(5)]),
            tab("minecraft:inventory", "INVENTORY", vec![]),
        ]}))
        .unwrap()
    }

    #[test]
    fn tooltip_lists_the_tabs_that_contain_the_stack() {
        let c = tooltip_tabs();
        let ids = |s: &ItemStack| -> Vec<&str> {
            c.tabs_containing(s)
                .into_iter()
                .map(|i| c.tabs[i].id.as_str())
                .collect()
        };
        // In tab order, the search and inventory tabs left out; the count
        // doesn't matter.
        assert_eq!(
            ids(&stack("oak_log", 37)),
            ["minecraft:building_blocks", "minecraft:natural_blocks"]
        );
        assert_eq!(ids(&stack("dirt", 1)), ["minecraft:natural_blocks"]);
        let mut patched = stack("dirt", 1);
        patched.data_mut();
        assert_eq!(ids(&patched), ["minecraft:natural_blocks"]);
        patched.data_mut().repair_cost = 1;
        assert!(ids(&patched).is_empty());
        // A stack no tab holds: other components, or no creative item.
        let mut damaged = stack("oak_log", 1);
        damaged.damage = 3;
        assert!(ids(&damaged).is_empty());
        assert!(ids(&stack("barrier", 1)).is_empty());
        // A level 1 book is a search-tab-only stack of the ingredients tab.
        let books: Vec<&ItemStack> = c
            .search_items()
            .iter()
            .filter(|s| &*s.item == "minecraft:enchanted_book")
            .collect();
        assert_eq!(ids(books[0]), ["minecraft:ingredients"]);
        assert_eq!(ids(books[1]), ["minecraft:ingredients"]);
    }

    #[test]
    fn tooltip_tab_names_skip_only_a_category_tab_grid() {
        assert!(!tooltip_lists_tabs(true, true));
        // The hotbar row of a category tab, the search tab's grid and hotbar,
        // the inventory tab.
        assert!(tooltip_lists_tabs(true, false));
        assert!(tooltip_lists_tabs(false, true));
        assert!(tooltip_lists_tabs(false, false));
    }

    #[test]
    fn untranslated_mod_items_match_both_the_path_and_the_display_name() {
        let mut c = Creative::from_json(&serde_json::json!({
            "mod_items": [
                ["declared:raw_ruby", "raw_ruby"],
                ["inserted:raw_ruby", "raw_ruby"],
                ["unlisted:raw_ruby", "raw_ruby"]
            ],
            "tabs": [
                {"id":"minecraft:search","type":"SEARCH","items":[]},
                {"id":"gems:stones","type":"CATEGORY","page":1,
                 "items":[r#"{id:"declared:raw_ruby",count:1}"#]}
            ]
        }))
        .unwrap();
        let names = Names::default();
        c.build_catalog(
            false,
            None,
            Some(vec![(
                "gems:stones".into(),
                vec![CatalogEdit::Append(ItemStack::new("inserted:raw_ruby", 1))],
            )]),
            &names,
        );
        for term in ["raw ruby", "raw_ruby"] {
            assert_eq!(c.search_results(term, &names), [0, 1, 2], "{term}");
        }
    }

    struct RemoveRuby(&'static str);
    impl crate::pack_hooks::TabModifier for RemoveRuby {
        fn aims_at(&self, tab: &str) -> bool {
            tab == self.0
        }
        fn apply(&self, items: &mut Vec<String>, _: &dyn Fn(&str, &str) -> bool) {
            items.retain(|id| id != "gems:ruby");
        }
        fn icon(&self) -> Option<&str> {
            None
        }
        fn name(&self) -> Option<&serde_json::Value> {
            None
        }
    }

    #[test]
    fn pack_removal_does_not_replace_a_declared_variant_with_a_plain_item() {
        let mut c = Creative::from_json(&serde_json::json!({
            "mod_items":[["gems:ruby","Ruby"],["gems:amber","Amber"]],
            "tabs":[
                {"type":"SEARCH","items":[]},
                {"id":"gems:stones","type":"CATEGORY","page":1,"items":[
                    r#"{id:"gems:ruby",count:1,components:{"minecraft:custom_name":{text:"Polished"}}}"#
                ]}
            ]
        })).unwrap();
        c.set_pack_modifiers(vec![Box::new(RemoveRuby("gems:stones"))]);
        assert_eq!(c.search_items(), [ItemStack::new("gems:amber", 1)]);
    }

    #[test]
    fn pack_removal_keeps_only_surviving_hook_variants_and_unlisted_items_in_search() {
        for (id, page) in [("gems:stones", 1), ("minecraft:ingredients", 0)] {
            let mut c = Creative::from_json(&serde_json::json!({
                "mod_items":[["gems:ruby","Ruby"],["gems:opal","Opal"],["gems:amber","Amber"]],
                "tabs":[
                    {"type":"SEARCH","items":[]},
                    {"id":id,"type":"CATEGORY","page":page,"items":[]}
                ]
            }))
            .unwrap();
            let mut ruby = ItemStack::new("gems:ruby", 1);
            ruby.data_mut().custom_name = Some(Tag::String("Polished".into()));
            let mut opal = ItemStack::new("gems:opal", 1);
            opal.data_mut().custom_name = Some(Tag::String("Faceted".into()));
            c.build(
                false,
                vec![(id.into(), vec![ruby.clone(), opal.clone()])],
                &Names::default(),
            );
            let amber = ItemStack::new("gems:amber", 1);
            assert_eq!(
                c.search_items(),
                [ruby, opal.clone(), amber.clone()],
                "{id}"
            );
            c.set_pack_modifiers(vec![Box::new(RemoveRuby(id))]);
            assert_eq!(c.search_items(), [opal, amber], "{id}");
        }
    }

    #[test]
    fn legacy_category_additions_reach_search() {
        let mut c = Creative::from_legacy(&serde_json::json!([
            {"id":"minecraft:building_blocks","items":["minecraft:stone"]},
            {"id":"minecraft:search","type":"SEARCH"}
        ]))
        .unwrap();
        let names = Names::default();
        c.build(
            false,
            vec![(
                "minecraft:building_blocks".into(),
                vec![stack("oak_log", 1)],
            )],
            &names,
        );
        assert_eq!(c.search_results("oak", &names), [1]);
    }

    #[test]
    fn a_mod_tab_variant_inherits_the_items_search_tags() {
        let c = Creative::from_json(&serde_json::json!({"tabs":[
            {"type":"SEARCH","items":[r#"{id:"minecraft:oak_log",count:1}"#],"tags":[["minecraft:logs"]]},
            {"type":"CATEGORY","page":1,"items":[
                r#"{id:"minecraft:oak_log",count:1,components:{"minecraft:custom_name":{text:"Carved"}}}"#
            ]}
        ]})).unwrap();
        assert_eq!(c.search_results("#logs", &Names::default()), [0, 1]);
    }

    #[test]
    fn search_uses_the_first_remaining_copy_in_edited_mod_tabs() {
        let stone = r#"{id:"minecraft:stone",count:1}"#;
        let mut c = Creative::from_json(&serde_json::json!({"tabs":[
            {"type":"SEARCH","items":[]},
            {"id":"test:a","type":"CATEGORY","page":1,"items":[stone]},
            {"id":"test:b","type":"CATEGORY","page":1,"items":[r#"{id:"minecraft:dirt",count:1}"#,stone]}
        ]})).unwrap();
        c.build_catalog(
            false,
            None,
            Some(vec![(
                "test:a".into(),
                vec![
                    CatalogEdit::Remove(stack("stone", 1)),
                    CatalogEdit::Append(stack("oak_log", 1)),
                ],
            )]),
            &Names::default(),
        );
        assert_eq!(
            c.search_items(),
            [stack("oak_log", 1), stack("dirt", 1), stack("stone", 1)]
        );
    }

    #[test]
    fn tag_search_lists_the_matching_tags_of_the_stack() {
        let mut c = tooltip_tabs();
        let log = stack("oak_log", 1);
        assert!(c.search_tag_lines(&log).is_empty());
        c.search.set_value("logs");
        assert!(c.search_tag_lines(&log).is_empty());
        c.search.set_value("#logs");
        assert_eq!(
            c.search_tag_lines(&log),
            [
                "#minecraft:logs",
                "#minecraft:oak_logs",
                "#minecraft:logs_that_burn"
            ]
        );
        c.search.set_value("#oak");
        assert_eq!(c.search_tag_lines(&log), ["#minecraft:oak_logs"]);
        c.search.set_value("#mine : burn");
        assert_eq!(c.search_tag_lines(&log), ["#minecraft:logs_that_burn"]);
        assert!(c.search_tag_lines(&stack("dirt", 1)).is_empty());
    }

    #[test]
    fn search_tab_number_keys_swap_over_a_slot_before_typing() {
        let filled = Hover::Display { filled: true };
        let empty = Hover::Display { filled: false };
        // Over an item, the hotbar row or another slot: the hotbar swap.
        assert!(search_key_swaps(true, true, filled, false));
        assert!(search_key_swaps(true, true, Hover::Slot, false));
        // Over an empty display slot, nothing or with a carried stack: text.
        assert!(!search_key_swaps(true, true, empty, false));
        assert!(!search_key_swaps(true, true, Hover::Nothing, false));
        assert!(!search_key_swaps(true, true, filled, true));
        // Letters always type; so do the digits no hotbar key is bound to.
        assert!(!search_key_swaps(false, false, filled, false));
        assert!(!search_key_swaps(true, false, filled, false));
    }

    #[test]
    fn display_slot_clicks_follow_slot_clicked() {
        use crate::menu::Input::*;
        // An empty hand takes the shown stack, or a full one with Shift.
        assert_eq!(display(None, 0, Pickup).0, Some(stack("stone", 1)));
        assert_eq!(display(None, 1, Pickup).0, Some(stack("stone", 1)));
        assert_eq!(display(None, 0, QuickMove).0, Some(stack("stone", 64)));
        // The same item grows by one (left), fills (Shift) or shrinks (right).
        assert_eq!(
            display(Some(stack("stone", 5)), 0, Pickup).0,
            Some(stack("stone", 6))
        );
        assert_eq!(
            display(Some(stack("stone", 64)), 0, Pickup).0,
            Some(stack("stone", 64))
        );
        assert_eq!(
            display(Some(stack("stone", 5)), 0, QuickMove).0,
            Some(stack("stone", 64))
        );
        assert_eq!(
            display(Some(stack("stone", 5)), 1, Pickup).0,
            Some(stack("stone", 4))
        );
        assert_eq!(display(Some(stack("stone", 1)), 1, QuickMove).0, None);
        // Another item is deleted (left) or loses one (right).
        assert_eq!(display(Some(stack("ender_pearl", 9)), 0, Pickup).0, None);
        assert_eq!(display(Some(stack("ender_pearl", 9)), 0, QuickMove).0, None);
        assert_eq!(
            display(Some(stack("ender_pearl", 9)), 1, Pickup).0,
            Some(stack("ender_pearl", 8))
        );
        // Number keys fill a hotbar slot, F fills off-hand, Q drops copies, pick block clones.
        assert_eq!(
            display(None, 3, Swap).1,
            DisplayClick::Hotbar(3, stack("stone", 64))
        );
        assert_eq!(
            display(None, 40, Swap).1,
            DisplayClick::Offhand(stack("stone", 64))
        );
        assert_eq!(
            display(None, 0, Throw).1,
            DisplayClick::Drop(stack("stone", 1))
        );
        assert_eq!(
            display(None, 1, Throw).1,
            DisplayClick::Drop(stack("stone", 64))
        );
        assert_eq!(display(None, 2, Clone).0, Some(stack("stone", 64)));
        assert_eq!(
            display(Some(stack("dirt", 2)), 2, Clone).0,
            Some(stack("dirt", 2))
        );
    }

    #[test]
    fn an_empty_display_slot_deletes_or_shrinks_the_carried_stack() {
        use crate::menu::Input::Pickup;
        let mut carried = Some(stack("dirt", 3));
        click_display(&mut carried, None, |_| 64, 1, Pickup);
        assert_eq!(carried, Some(stack("dirt", 2)));
        click_display(&mut carried, None, |_| 64, 0, Pickup);
        assert_eq!(carried, None);
    }

    fn creative(items: usize) -> Creative {
        let mut stacks: Vec<String> = ["anvil", "crafting_table", "wooden_hoe"]
            .iter()
            .map(|i| format!("{{count:1,id:\"minecraft:{i}\"}}"))
            .collect();
        stacks.extend((0..items).map(|i| format!("{{count:1,id:\"minecraft:item_{i}\"}}")));
        let mut lines = vec![
            vec!["Anvil"],
            vec!["Crafting Table"],
            vec!["Wooden Hoe", "When in Main Hand:", "-3 Attack Speed"],
        ];
        lines.extend(vec![vec!["Thing"]; items]);
        let mut tags = vec![
            vec!["minecraft:anvil"],
            vec![],
            vec!["minecraft:hoes", "minecraft:enchantable/mining"],
        ];
        tags.extend(vec![vec![]; items]);
        let raw = serde_json::json!({"schema": 2, "tabs": [
            {"id": "minecraft:functional_blocks", "type": "CATEGORY", "row": "TOP", "column": 3, "title": "Functional Blocks",
             "icon": "{count:1,id:\"minecraft:oak_sign\"}", "visible": true,
             "items": ["{count:1,id:\"minecraft:anvil\"}", "{count:1,id:\"minecraft:crafting_table\"}"]},
            {"id": "minecraft:op_blocks", "type": "CATEGORY", "row": "BOTTOM", "column": 5, "title": "Operator Utilities",
             "icon": "{count:1,id:\"minecraft:command_block\"}", "visible": false, "items": []},
            {"id": "minecraft:search", "type": "SEARCH", "row": "TOP", "column": 6, "title": "Search Items",
             "icon": "{count:1,id:\"minecraft:compass\"}", "visible": true,
             "items": stacks, "lines": lines, "tags": tags},
            {"id": "minecraft:inventory", "type": "INVENTORY", "row": "BOTTOM", "column": 6, "title": "Survival Inventory",
             "icon": "{count:1,id:\"minecraft:chest\"}", "visible": true, "items": []}
        ]});
        Creative::from_json(&raw).unwrap()
    }

    #[test]
    fn inventory_tab_slot_layout_matches_vanilla() {
        assert_eq!(Creative::inventory_slots().count(), 41);
        for (slot, expected) in [
            (0, (9.0, 112.0)),
            (8, (153.0, 112.0)),
            (9, (9.0, 54.0)),
            (35, (153.0, 90.0)),
            (560, (54.0, 6.0)),
            (561, (54.0, 33.0)),
            (562, (108.0, 6.0)),
            (563, (108.0, 33.0)),
            (564, (35.0, 20.0)),
        ] {
            assert_eq!(Creative::inventory_slot_position(slot), Some(expected));
        }
        assert_eq!(Creative::inventory_slot_position(100), None);
        assert_eq!(Creative::TRASH_POSITION, (173.0, 112.0));
        let mut c = creative(90);
        c.select(2);
        assert!(c.tab().inventory);
        assert!(!c.can_scroll(&Names::default()));
    }

    #[test]
    fn inventory_tab_can_return_to_category_and_search() {
        let mut c = creative(90);
        for (selected, inventory, search) in [
            (2, true, false),
            (0, false, false),
            (1, false, true),
            (2, true, false),
        ] {
            c.search.set_value("anvil");
            c.scroll = 0.5;
            c.select(selected);
            assert_eq!(c.selected, selected);
            assert_eq!(c.tab().inventory, inventory);
            assert_eq!(c.tab().search, search);
            assert!(c.search.value.is_empty());
            assert_eq!(c.scroll, 0.0);
        }
    }

    #[test]
    fn hidden_tabs_are_skipped() {
        let c = creative(0);
        let ids: Vec<&str> = c.tabs.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "minecraft:functional_blocks",
                "minecraft:search",
                "minecraft:inventory"
            ]
        );
        assert_eq!(c.tabs[0].items[0].item.as_ref(), "minecraft:anvil");
        let mut c = c;
        c.select(1);
        c.search.set_value("anvil");
        c.scroll = 0.5;
        c.select(1);
        assert_eq!((c.search.value.as_str(), c.scroll), ("anvil", 0.0));
        c.select(0);
        assert_eq!(c.search.value, "");
    }

    #[test]
    fn stepping_through_tabs_turns_their_pages() {
        let stack = |id: &str| format!("{{count:1,id:\"minecraft:{id}\"}}");
        let tab = |id: &str, column: u32, page: u32| {
            serde_json::json!({"id": format!("minecraft:{id}"), "type": "CATEGORY", "row": "TOP",
                "column": column, "page": page, "title": id, "icon": stack("stone"),
                "visible": true, "items": [stack("stone")]})
        };
        let raw = serde_json::json!({"schema": 3, "tabs": [
            tab("first", 0, 0), tab("second", 1, 0), tab("modded", 0, 1), tab("more", 1, 2),
            tab("everywhere", 6, 0)
        ]});
        let mut c = Creative::from_json(&raw).unwrap();
        assert_eq!(c.pages(), 3);
        let count = c.tabs.len();
        let mut pages = Vec::new();
        for step in 1..=count {
            let tab = (c.selected + 1) % count;
            c.select(tab);
            assert_eq!(c.selected, tab, "step {step}");
            assert!(
                c.on_page(&c.tabs[tab]),
                "tab {tab} selected on another page"
            );
            pages.push(c.page);
        }
        // A tab every page shows keeps the page it was reached from; then it wraps.
        assert_eq!(pages, [0, 1, 2, 2, 0]);
        // Backwards off the first tab, across pages, the same way.
        c.select((c.selected + count - 1) % count);
        assert_eq!(c.page, 0);
        c.select((c.selected + count - 1) % count);
        assert_eq!(c.page, 2);
    }

    /// An export built with permissions: the operator tab's stacks, and their
    /// place at the end of the search tab, only with them.
    fn with_operator_tab() -> Creative {
        let stack = |id: &str| format!("{{count:1,id:\"minecraft:{id}\"}}");
        let raw = serde_json::json!({"schema": 3, "tabs": [
            {"id": "minecraft:building_blocks", "type": "CATEGORY", "row": "TOP", "column": 0, "title": "Building Blocks",
             "icon": stack("bricks"), "visible": true, "items": [stack("stone")]},
            {"id": "minecraft:op_blocks", "type": "CATEGORY", "row": "BOTTOM", "column": 5, "title": "Operator Utilities",
             "icon": stack("command_block"), "visible": false,
             "items": [stack("command_block"), stack("barrier")], "permissions_only": [0, 1]},
            {"id": "minecraft:search", "type": "SEARCH", "row": "TOP", "column": 6, "title": "Search Items",
             "icon": stack("compass"), "visible": true,
             "items": [stack("stone"), stack("command_block"), stack("barrier")],
             "lines": [["Stone"], ["Command Block"], ["Barrier"]], "tags": [[], [], []],
             "permissions_only": [1, 2]},
            {"id": "minecraft:inventory", "type": "INVENTORY", "row": "BOTTOM", "column": 6, "title": "Survival Inventory",
             "icon": stack("chest"), "visible": true, "items": []}
        ]});
        Creative::from_json(&raw).unwrap()
    }

    fn tab_ids(c: &Creative) -> Vec<&str> {
        c.tabs.iter().map(|t| t.id.as_str()).collect()
    }

    /// The game's `refresh_creative_tabs`, with `mods` answering each tab
    /// (`BuildCreativeModeTabContentsEvent`): true when the tabs were built.
    fn refresh_with(
        c: &mut Creative,
        permissions: bool,
        names: &Names,
        mods: &dyn Fn(&str, bool) -> Vec<ItemStack>,
    ) -> bool {
        let Some(tabs) = c.tabs_to_build(permissions) else {
            return false;
        };
        let added = tabs
            .into_iter()
            .map(|tab| {
                let items = mods(&tab, permissions);
                (tab, items)
            })
            .collect();
        c.build(permissions, added, names);
        true
    }

    fn refresh(c: &mut Creative, permissions: bool, names: &Names) -> bool {
        refresh_with(c, permissions, names, &|_, _| Vec::new())
    }

    fn ids(items: &[ItemStack]) -> Vec<&str> {
        items.iter().map(|s| s.item.as_ref()).collect()
    }

    #[test]
    fn operator_stacks_stay_out_without_permissions() {
        let c = with_operator_tab();
        let names = Names::default();
        assert_eq!(
            tab_ids(&c),
            [
                "minecraft:building_blocks",
                "minecraft:search",
                "minecraft:inventory"
            ]
        );
        assert_eq!(c.search_items().len(), 1);
        assert!(c.search_results("command", &names).is_empty());
        assert_eq!(c.search_results("", &names), [0]);
    }

    #[test]
    fn operator_tab_comes_and_goes_with_permissions() {
        let mut c = with_operator_tab();
        let names = Names::default();
        // The first build after loading, then only when permissions change.
        assert!(refresh(&mut c, false, &names));
        assert!(!refresh(&mut c, false, &names));
        assert!(refresh(&mut c, true, &names));
        assert!(!refresh(&mut c, true, &names));
        assert_eq!(
            tab_ids(&c),
            [
                "minecraft:building_blocks",
                "minecraft:op_blocks",
                "minecraft:search",
                "minecraft:inventory"
            ]
        );
        let op: Vec<&str> = c.tabs[1].items.iter().map(|s| s.item.as_ref()).collect();
        assert_eq!(op, ["minecraft:command_block", "minecraft:barrier"]);
        assert_eq!(c.search_results("command", &names), [1]);
        assert_eq!(c.search_results("", &names), [0, 1, 2]);
        // The search tab keeps its place across the rebuild.
        c.select(2);
        c.search.set_value("block");
        assert!(refresh(&mut c, false, &names));
        assert!(c.tab().search);
        assert_eq!(c.search.value, "block");
        assert!(c.items(&names).is_empty());
        // The selected operator tab is left empty: the default tab instead.
        refresh(&mut c, true, &names);
        c.select(1);
        assert_eq!(c.items(&names).len(), 2);
        refresh(&mut c, false, &names);
        assert_eq!(c.tab().id, "minecraft:building_blocks");
        assert_eq!(c.items(&names)[0].item.as_ref(), "minecraft:stone");
    }

    #[test]
    fn mods_are_asked_for_each_item_tab_only() {
        let mut c = with_operator_tab();
        let names = Names::default();
        let asked = std::cell::RefCell::new(Vec::new());
        refresh_with(&mut c, false, &names, &|tab, permissions| {
            asked.borrow_mut().push((tab.to_owned(), permissions));
            Vec::new()
        });
        // Not the search or survival inventory tabs; the operator tab even
        // without permissions, as vanilla builds it (and leaves it empty).
        assert_eq!(
            *asked.borrow(),
            [
                ("minecraft:building_blocks".to_owned(), false),
                ("minecraft:op_blocks".to_owned(), false)
            ]
        );
    }

    #[test]
    fn mods_stacks_follow_the_tabs_own_and_join_the_search_tab() {
        let mut c = with_operator_tab();
        let names = Names::default();
        let mods = |tab: &str, _: bool| match tab {
            "minecraft:building_blocks" => vec![
                ItemStack::new("ae2:sky_stone_block", 1),
                // Already in the tab and the search tab: not listed twice.
                ItemStack::new("minecraft:stone", 1),
                // Empty stacks are left out.
                ItemStack::new("ae2:quartz_block", 0),
                ItemStack::new("minecraft:air", 1),
                // Listed once, though accepted twice.
                ItemStack::new("ae2:sky_stone_block", 1),
            ],
            _ => Vec::new(),
        };
        assert!(refresh_with(&mut c, false, &names, &mods));
        assert_eq!(
            ids(&c.tabs[0].items),
            ["minecraft:stone", "ae2:sky_stone_block"]
        );
        assert_eq!(
            ids(c.search_items()),
            ["minecraft:stone", "ae2:sky_stone_block"]
        );
        // Searched by its name, which it has no exported line for.
        assert_eq!(c.search_results("sky", &names), [1]);
        assert_eq!(c.search_results("ae2:", &names), [1]);
        c.select(0);
        assert_eq!(
            ids(&c.items(&names)),
            ["minecraft:stone", "ae2:sky_stone_block"]
        );
    }

    #[test]
    fn resource_reload_recollects_with_unchanged_permissions() {
        let mut c = with_operator_tab();
        let names = Names::default();
        refresh_with(&mut c, false, &names, &|_, _| {
            vec![ItemStack::new("example:old", 1)]
        });
        assert!(c.tabs_to_build(false).is_none());
        c.invalidate_build();
        refresh_with(&mut c, false, &names, &|_, _| {
            vec![ItemStack::new("example:new", 1)]
        });
        assert_eq!(ids(c.search_items()), ["minecraft:stone", "example:new"]);
        assert!(c.tabs_to_build(false).is_none());
    }

    #[test]
    fn a_rebuild_asks_the_mods_again() {
        let mut c = with_operator_tab();
        let names = Names::default();
        // An operator-only stack a mod lists with permissions alone.
        let mods = |tab: &str, permissions: bool| {
            if tab == "minecraft:op_blocks" && permissions {
                vec![ItemStack::new("ae2:debug_card", 1)]
            } else {
                Vec::new()
            }
        };
        refresh_with(&mut c, false, &names, &mods);
        assert_eq!(
            tab_ids(&c),
            [
                "minecraft:building_blocks",
                "minecraft:search",
                "minecraft:inventory"
            ]
        );
        refresh_with(&mut c, true, &names, &mods);
        assert_eq!(
            ids(&c.tabs[1].items),
            [
                "minecraft:command_block",
                "minecraft:barrier",
                "ae2:debug_card"
            ]
        );
        assert_eq!(
            ids(c.search_items()),
            [
                "minecraft:stone",
                "minecraft:command_block",
                "minecraft:barrier",
                "ae2:debug_card"
            ]
        );
        // Without permissions the mod's stack goes with the tab.
        refresh_with(&mut c, false, &names, &mods);
        assert_eq!(ids(c.search_items()), ["minecraft:stone"]);
    }

    #[test]
    fn a_mods_stack_brings_back_an_empty_category_tab() {
        let mut c = with_operator_tab();
        let names = Names::default();
        // `shouldDisplay`: a category tab with a stack is shown, whoever added it.
        refresh_with(&mut c, false, &names, &|tab, _| {
            if tab == "minecraft:op_blocks" {
                vec![ItemStack::new("ae2:creative_energy_cell", 1)]
            } else {
                Vec::new()
            }
        });
        assert_eq!(tab_ids(&c)[1], "minecraft:op_blocks");
        assert_eq!(ids(&c.tabs[1].items), ["ae2:creative_energy_cell"]);
    }

    #[test]
    fn saved_hotbars_tab_shows_its_rows_and_locks_the_hint() {
        let mut c = Creative::from_json(&serde_json::json!({"schema": 2, "tabs": [
            {"id": "minecraft:hotbar", "type": "HOTBAR", "row": "TOP", "column": 5, "title": "Saved Hotbars",
             "icon": "{count:1,id:\"minecraft:bookshelf\"}", "visible": true, "items": []},
            {"id": "minecraft:inventory", "type": "INVENTORY", "row": "BOTTOM", "column": 6, "title": "Survival Inventory",
             "icon": "{count:1,id:\"minecraft:chest\"}", "visible": true, "items": []}
        ]}))
        .unwrap();
        assert!(c.tab().hotbar);
        assert!(!c.tab_headers()[1].hotbar);
        let mut hint = stack("paper", 1);
        hint.data_mut().set_other(
            "minecraft:creative_slot_lock",
            Some(Tag::compound(Vec::<(&str, Tag)>::new())),
        );
        // A saved sword in slot 0, an empty slot, then the hint.
        c.set_saved_hotbars(vec![stack("diamond_sword", 1), stack("air", 0), hint]);
        let names = Names::default();
        let window = c.display_window(&names);
        assert_eq!(
            window.stack(Creative::DISPLAY).cloned(),
            Some(stack("diamond_sword", 1))
        );
        assert_eq!(window.stack(Creative::DISPLAY + 1), None);
        assert_eq!(window.stack(Creative::DISPLAY + 3), None);
        let hint = window.stack(Creative::DISPLAY + 2).unwrap().clone();
        assert!(slot_locked(&hint));
        assert!(!slot_locked(&stack("diamond_sword", 1)));
        // CustomCreativeSlot.mayPickup: the hint is never taken, and a carried
        // stack stays as it is.
        use crate::menu::Input::*;
        for (carried, button, input) in [
            (None, 0, Pickup),
            (None, 0, QuickMove),
            (None, 2, Clone),
            (None, 3, Swap),
            (None, 0, Throw),
            (Some(stack("dirt", 2)), 0, Pickup),
            (Some(stack("dirt", 2)), 1, Pickup),
        ] {
            let mut carried = carried;
            let before = carried.clone();
            let effect = click_display(&mut carried, Some(&hint), |_| 64, button, input);
            assert_eq!(effect, DisplayClick::Nothing);
            assert_eq!(carried, before);
        }
    }

    /// `CreativeModeInventoryScreen.keyPressed`: from a tab that is not the
    /// search, the chat key selects `CreativeModeTabs.searchTab`, which focuses
    /// the search box and empties the query the other tab left.
    #[test]
    fn the_chat_key_opens_the_search_tab() {
        let mut c = creative(0);
        c.search.set_value("anvil");
        let tab = c.search_tab().expect("the fixture has a search tab");
        assert!(c.tabs[tab].search);
        assert!(!c.tab().search);
        c.select(tab);
        assert!(c.tab().search);
        assert!(c.search.focused);
        assert_eq!(c.search.value, "", "another tab empties the query");
    }

    #[test]
    fn search_matches_vanilla_trees() {
        let c = creative(0);
        let names = Names::default();
        let q = |s: &str| c.search_results(s, &names);
        assert_eq!(q(""), [0, 1, 2]);
        assert_eq!(q("ANVIL"), [0]);
        assert_eq!(q("table"), [1]);
        assert_eq!(q("a"), [0, 1, 2]);
        // Tooltip lines, not just names; no trimming without a colon.
        assert_eq!(q("attack speed"), [2]);
        assert_eq!(q(" anvil"), Vec::<usize>::new());
        // A colon searches the id: namespace, then the path or a tooltip line.
        assert_eq!(q("minecraft:crafting_t"), [1]);
        assert_eq!(q(" minecraft : hoe "), [2]);
        assert_eq!(q("mine:anvil"), [0]);
        assert_eq!(q("other:anvil"), Vec::<usize>::new());
        assert_eq!(q(":"), [0, 1, 2]);
        // Tags after "#": only stacks with tags.
        assert_eq!(q("#"), [0, 2]);
        assert_eq!(q("#hoe"), [2]);
        assert_eq!(q("#minecraft:enchantable/"), [2]);
        assert_eq!(q("#craft"), Vec::<usize>::new());
    }

    #[test]
    fn search_matches_the_display_name_in_the_selected_language() {
        let c = creative(0);
        let names = Names {
            lang: Some(Arc::new(lang::Language::of(
                "en_us",
                [
                    ("item.minecraft.anvil".to_owned(), "铁砧".to_owned()),
                    ("item.minecraft.wooden_hoe".to_owned(), "木锄".to_owned()),
                ],
            ))),
            ..Default::default()
        };
        let tr = |k: &str| names.get(k).map(str::to_owned);
        let local = c.localized_lines(&tr, false);
        let q = |s: &str| c.search_results_in(s, &names, &local, false, false);
        assert_eq!(q("铁砧"), [0]);
        assert_eq!(q("木锄"), [2]);
        // Only the selected language's lines count outside English.
        assert!(q("anvil").is_empty());
        assert_eq!(
            c.search_results_in("anvil", &names, &local, true, false),
            [0]
        );
        // A colon's path searches the display name too.
        assert_eq!(q("minecraft:铁砧"), [0]);
    }

    #[test]
    fn a_stew_without_an_exported_anchor_is_searchable_by_localized_effect() {
        let mut c = creative(0);
        c.set_stew_holders(
            horizon_items::flowers::SuspiciousStewHolders::vanilla(),
            vec!["minecraft:poppy".into()],
        );
        let local = c.localized_lines(
            &|key| (key == "effect.minecraft.night_vision").then(|| "Vision nocturne".into()),
            false,
        );
        let results = c.search_results_in("nocturne", &Names::default(), &local, false, false);
        assert_eq!(results, [c.search_items().len() - 1]);
    }

    #[test]
    fn search_matches_every_localized_tooltip_line() {
        // Vanilla's FullTextSearchTree indexes the selected language's
        // tooltip lines; the export's English lines do not apply.
        let c = creative(0);
        let names = Names::default();
        let ru: HashMap<&str, &str> = HashMap::from([("item.minecraft.anvil", "Наковальня")]);
        let tr = |k: &str| ru.get(k).map(|v| (*v).to_owned());
        let local = c.localized_lines(&tr, false);
        let q = |s: &str, english| c.search_results_in(s, &names, &local, english, false);
        assert_eq!(q("наков", false), [0]);
        assert!(q("anvil", false).is_empty());
        assert_eq!(q("anvil", true), [0]);
    }

    #[test]
    fn search_uses_the_games_tooltip_lines_when_provided() {
        // The game hands over its normal creative tooltip lines (mod edits
        // included): they replace the exported lines outright, while ids
        // and tags still search as before.
        let mut c = creative(0);
        let names = Names::default();
        assert!(c.search_tooltip_lines_stale());
        c.set_search_tooltip_lines(vec![
            vec!["replacement words".to_owned()],
            vec!["Crafting Table".to_owned()],
            vec!["Wooden Hoe".to_owned()],
        ]);
        assert!(!c.search_tooltip_lines_stale());
        let q = |s: &str| c.search_results(s, &names);
        assert_eq!(q("replacement"), [0]);
        // Stale exported text - the old name and the hoe's lines - is gone.
        assert!(q("anvil").is_empty());
        assert!(q("attack speed").is_empty());
        assert_eq!(q("table"), [1]);
        // Id and tag searches are unaffected.
        assert_eq!(q("minecraft:anvil"), [0]);
        assert_eq!(q("#hoe"), [2]);
    }

    #[test]
    fn scrollbar_drag_follows_the_mouse_while_held() {
        let mut c = creative(90);
        let names = Names::default();
        c.selected = 1;
        // Pressing the track holds the scrollbar without moving it.
        assert!(c.press_scrollbar(180.0, 60.0, &names));
        assert!(c.scrolling);
        assert_eq!(c.scroll, 0.0);
        // Dragging maps the cursor height onto the track (minus half the thumb).
        assert!(c.drag_scrollbar(18.0 + 7.5 + 48.5));
        assert!((c.scroll - 0.5).abs() < 1e-6);
        // The cursor may leave the track, the panel or the window: it keeps scrolling.
        c.drag_scrollbar(400.0);
        assert_eq!(c.scroll, 1.0);
        c.drag_scrollbar(-50.0);
        assert_eq!(c.scroll, 0.0);
        c.drag_scrollbar(18.0 + 7.5 + 97.0 * 0.25);
        assert!((c.scroll - 0.25).abs() < 1e-6);
        let rows = (93usize.div_ceil(9) - 5) as f32;
        assert_eq!(c.first_row(&names), (0.25 * rows + 0.5) as usize);
        // Releasing stops it.
        c.release();
        assert!(!c.drag_scrollbar(400.0));
        assert!((c.scroll - 0.25).abs() < 1e-6);
        // Off the track, or with too few items, it isn't held.
        assert!(!c.press_scrollbar(170.0, 60.0, &names));
        assert!(!c.press_scrollbar(180.0, 130.0, &names));
        c.selected = 0;
        assert!(c.press_scrollbar(180.0, 60.0, &names));
        assert!(!c.scrolling);
    }

    #[test]
    fn scrollbar_asks_for_the_cursor_its_state_calls_for() {
        use crate::widgets::Cursor;
        let names = Names::default();
        let mut c = creative(90);
        c.selected = 1;
        // Over the track: the hand. Beside it: no request at all.
        assert_eq!(
            c.scrollbar_cursor((180.0, 60.0), &names),
            Some(Cursor::PointingHand)
        );
        assert_eq!(c.scrollbar_cursor((170.0, 60.0), &names), None);
        // Held: the vertical resize, until it is released.
        assert!(c.press_scrollbar(180.0, 60.0, &names));
        assert_eq!(
            c.scrollbar_cursor((180.0, 60.0), &names),
            Some(Cursor::ResizeNs)
        );
        c.release();
        assert_eq!(
            c.scrollbar_cursor((180.0, 60.0), &names),
            Some(Cursor::PointingHand)
        );
        // The inventory tab has nothing to scroll, so the bar is not allowed.
        c.selected = 0;
        assert_eq!(
            c.scrollbar_cursor((180.0, 60.0), &names),
            Some(Cursor::NotAllowed)
        );
    }

    /// `CreativeModeInventoryScreen.selectTab`: the search box is focused on
    /// its own tab and loses the focus when another tab is shown (and, hidden,
    /// is no longer the field a key types into).
    #[test]
    fn the_search_box_loses_the_focus_with_its_tab() {
        let mut c = creative(0);
        let search = c
            .tabs
            .iter()
            .position(|t| t.search)
            .expect("the fixture has a search tab");
        c.select(search);
        assert!(c.search.focused);
        c.select(0);
        assert!(!c.search.focused, "another tab takes the focus away");
        assert!(!c.tab().search);
        c.select(search);
        assert!(c.search.focused, "and the search tab takes it back");
    }

    #[test]
    fn creative_tab_titles_have_vanilla_keys() {
        assert_eq!(
            item_group_key("minecraft:building_blocks"),
            Some("itemGroup.buildingBlocks")
        );
        assert_eq!(
            item_group_key("minecraft:food_and_drinks"),
            Some("itemGroup.foodAndDrink")
        );
        assert_eq!(item_group_key("minecraft:hotbar"), Some("itemGroup.hotbar"));
        assert_eq!(item_group_key("minecraft:nonsense"), None);
    }

    #[test]
    fn wheel_moves_one_row_per_notch() {
        let mut c = creative(90);
        let names = Names::default();
        c.selected = 1;
        let rows = (93usize.div_ceil(9) - 5) as f32;
        c.wheel(-1.0, &names);
        assert!((c.scroll - 1.0 / rows).abs() < 1e-6);
        assert_eq!(c.first_row(&names), 1);
        c.wheel(5.0, &names);
        assert_eq!(c.scroll, 0.0);
        assert_eq!(c.scroller_offset(), 0.0);
        c.scroll = 1.0;
        assert_eq!(c.scroller_offset(), 95.0);
    }

    #[test]
    fn search_edits_at_its_cursor() {
        use winit::keyboard::KeyCode;
        let mut c = creative(0);
        c.select(1);
        c.search.insert_text("hello world");
        for _ in 0..5 {
            assert!(c.search.key(KeyCode::ArrowLeft, false, false));
        }
        c.search.insert_text("X");
        assert_eq!(c.search.value, "hello Xworld");
        c.search.key(KeyCode::Home, false, true);
        c.search.insert_text("Y");
        assert_eq!(c.search.value, "Yworld");
        // Ctrl+Left jumps a word; one step right and Backspace deletes before the cursor.
        c.search.key(KeyCode::ArrowLeft, true, false);
        c.search.key(KeyCode::ArrowRight, false, false);
        c.search.key(KeyCode::Backspace, false, false);
        assert_eq!(c.search.value, "world");
    }

    #[test]
    fn unselected_tabs_want_the_hand_strictly_inside() {
        let tab = |top, column| Tab {
            id: String::new(),
            title: String::new(),
            icon: ItemStack::new("minecraft:stone", 1),
            items: Vec::new(),
            top,
            column,
            search: false,
            inventory: false,
            hotbar: false,
            page: 0,
            name: None,
        };
        // Top row, second column: the button spans x 27..53, y -28..4.
        let t = tab(true, 1);
        assert!(Creative::tab_wants_hand(&t, false, (40.0, -10.0)));
        assert!(!Creative::tab_wants_hand(&t, true, (40.0, -10.0)));
        // Its edges ask for nothing; the mouse counts in whole pixels.
        assert!(!Creative::tab_wants_hand(&t, false, (27.0, -10.0)));
        assert!(!Creative::tab_wants_hand(&t, false, (27.9, -10.0)));
        assert!(Creative::tab_wants_hand(&t, false, (28.0, -10.0)));
        assert!(Creative::tab_wants_hand(&t, false, (52.9, -10.0)));
        assert!(!Creative::tab_wants_hand(&t, false, (53.0, -10.0)));
        assert!(!Creative::tab_wants_hand(&t, false, (40.0, -28.0)));
        assert!(Creative::tab_wants_hand(&t, false, (40.0, -27.0)));
        assert!(Creative::tab_wants_hand(&t, false, (40.0, 3.9)));
        assert!(!Creative::tab_wants_hand(&t, false, (40.0, 4.0)));
        // Bottom row, right-aligned inventory column: x 169..195, y 132..164.
        let b = tab(false, 6);
        assert!(Creative::tab_wants_hand(&b, false, (180.0, 140.0)));
        assert!(!Creative::tab_wants_hand(&b, false, (169.0, 140.0)));
        assert!(Creative::tab_wants_hand(&b, false, (170.0, 140.0)));
        assert!(!Creative::tab_wants_hand(&b, false, (180.0, 132.0)));
    }

    /// An empty export (`{"tabs":[]}`) leaves no tabs. `tab()` and
    /// `items()` used `tabs.len() - 1`, which underflows and panics;
    /// both now handle the empty case.
    #[test]
    fn empty_creative_tabs_do_not_panic_on_tab_or_items() {
        let c = Creative::from_json(&serde_json::json!({"tabs": []})).unwrap();
        assert!(c.tabs.is_empty());
        // Fallback tab: no panic, empty id, not search.
        assert_eq!(c.tab().id, "");
        assert!(!c.tab().search);
        let names = Names::default();
        assert!(c.items(&names).is_empty());
        assert!(c.tab_headers().is_empty());
        assert_eq!(c.search_tab(), None);
    }

    /// `CreativeModeInventoryScreen.checkTabHovering`: the 3-pixel inset of a
    /// tab's 26x32 slot (21x27) is the hover area whose name the screen shows.
    #[test]
    fn only_a_tabs_inset_icon_is_hovered() {
        let screen = tooltip_tabs();
        let tab = &screen.tabs[0];
        let (x, y) = Creative::tab_position(tab);
        let at =
            |dx: f32, dy: f32| Creative::hovered_tab(&screen.tabs, 0, (0.0, 0.0), (x + dx, y + dy));
        assert_eq!(at(4.0, 4.0), Some(0));
        assert_eq!(at(23.5, 4.0), Some(0));
        assert_eq!(at(2.0, 4.0), None);
        assert_eq!(at(24.0, 4.0), None);
        assert_eq!(at(4.0, 2.0), None);
        assert_eq!(at(4.0, 30.0), None);
    }

    /// Off-page tabs sit in the same slot as the tab drawn there, so hover
    /// must ignore them and name the tab on the page shown.
    #[test]
    fn hovered_tab_follows_the_page_shown() {
        let stack = |id: &str| format!("{{count:1,id:\"minecraft:{id}\"}}");
        let tab = |id: &str, column: u32, page: u32| {
            serde_json::json!({"id": format!("minecraft:{id}"), "type": "CATEGORY", "row": "TOP",
                "column": column, "page": page, "title": id, "icon": stack("stone"),
                "visible": true, "items": [stack("stone")]})
        };
        let screen = Creative::from_json(&serde_json::json!({"schema": 3, "tabs": [
            tab("building_blocks", 0, 0),
            tab("modded", 0, 1),
            tab("search", 6, 0),
        ]}))
        .unwrap();
        let at = |page: u32, tab: usize| {
            let (x, y) = Creative::tab_position(&screen.tabs[tab]);
            Creative::hovered_tab(&screen.tabs, page, (0.0, 0.0), (x + 4.0, y + 4.0))
        };
        // Page 0: the vanilla tab in column 0, not the mod tab that shares it.
        assert_eq!(at(0, 0), Some(0));
        // Page 1: the same slot is the mod tab; the vanilla tab is not hovered.
        assert_eq!(at(1, 0), Some(1));
        assert_eq!(at(1, 1), Some(1));
        // A right-hand tab (column >= 5) still hovers on every page.
        assert_eq!(at(0, 2), Some(2));
        assert_eq!(at(1, 2), Some(2));
    }

    #[test]
    fn live_painting_holders_rebuild_functional_op_and_search_tabs() {
        let export = serde_json::json!({"schema": 3, "tabs": [
            {
                "id": "minecraft:functional_blocks", "type": "CATEGORY", "row": "TOP",
                "column": 0, "title": "Functional Blocks", "icon": "{count:1,id:\"minecraft:oak_sign\"}",
                "items": [
                    "{count:1,id:\"minecraft:painting\"}",
                    "{components:{\"minecraft:painting/variant\":\"minecraft:alban\"},count:1,id:\"minecraft:painting\"}",
                    "{count:1,id:\"minecraft:bookshelf\"}"
                ]
            },
            {
                "id": "minecraft:op_blocks", "type": "CATEGORY", "row": "BOTTOM",
                "column": 5, "title": "Operator Utilities", "icon": "{count:1,id:\"minecraft:command_block\"}",
                "permissions_only": [0, 1],
                "items": [
                    "{count:1,id:\"minecraft:command_block\"}",
                    "{components:{\"minecraft:painting/variant\":\"minecraft:earth\"},count:1,id:\"minecraft:painting\"}"
                ]
            },
            {
                "id": "minecraft:search", "type": "SEARCH", "row": "TOP",
                "column": 5, "title": "Search", "icon": "{count:1,id:\"minecraft:compass\"}",
                "permissions_only": [3, 4],
                "items": [
                    "{count:1,id:\"minecraft:painting\"}",
                    "{components:{\"minecraft:painting/variant\":\"minecraft:alban\"},count:1,id:\"minecraft:painting\"}",
                    "{count:1,id:\"minecraft:bookshelf\"}",
                    "{count:1,id:\"minecraft:command_block\"}",
                    "{components:{\"minecraft:painting/variant\":\"minecraft:earth\"},count:1,id:\"minecraft:painting\"}"
                ],
                "lines": [
                    ["Painting"],
                    ["Painting", "Albanian", "Kristoffer Zetterstrand", "1x1"],
                    ["Bookshelf"],
                    ["Command Block"],
                    ["Painting", "Earth", "2x2"]
                ],
                "tags": [[], [], [], [], []]
            }
        ]});
        let mut c = Creative::from_json(&export).unwrap();
        c.set_painting_holders(Some(vec![
            PaintingHolder {
                id: "test:wide".into(),
                width: 2,
                height: 1,
                placeable: true,
                title: Some(serde_json::json!({"text": "Grand Mural"})),
                author: Some(serde_json::json!({"text": "Pack Artist"})),
            },
            PaintingHolder {
                id: "minecraft:earth".into(),
                width: 2,
                height: 2,
                placeable: true,
                title: Some(serde_json::json!({"text": "Earth"})),
                author: None,
            },
            PaintingHolder {
                id: "test:tall".into(),
                width: 1,
                height: 2,
                placeable: true,
                title: Some(serde_json::json!({"text": "Tall Banner"})),
                author: None,
            },
            PaintingHolder {
                id: "test:secret".into(),
                width: 1,
                height: 1,
                placeable: false,
                title: Some(serde_json::json!({"text": "Hidden Art"})),
                author: None,
            },
        ]));

        // Without operator permissions: Functional Blocks lists placeable paintings
        // sorted by (area, width) after plain painting, and Search excludes non-placeable.
        let func = c
            .tabs
            .iter()
            .find(|t| t.id == "minecraft:functional_blocks")
            .unwrap();
        let func_variants: Vec<Option<String>> =
            func.items.iter().map(preset_painting_variant).collect();
        assert_eq!(
            func_variants,
            vec![
                None,
                Some("test:tall".into()),
                Some("test:wide".into()),
                Some("minecraft:earth".into()),
                None,
            ]
        );
        assert!(
            !c.tabs.iter().any(|t| t.id == "minecraft:op_blocks"),
            "op_blocks stays hidden without permissions"
        );
        assert!(
            !c.operator_only(&preset_painting_stack("minecraft:earth")),
            "a painting made placeable by live holders is no longer operator-only"
        );
        assert!(
            c.operator_only(&preset_painting_stack("test:secret")),
            "a live non-placeable painting is operator-only"
        );

        let names = Names::default();
        assert_eq!(
            c.search_results("Grand Mural", &names)
                .into_iter()
                .map(|i| preset_painting_variant(&c.search_items()[i]))
                .collect::<Vec<_>>(),
            vec![Some("test:wide".into())]
        );
        assert_eq!(
            c.search_results("Pack Artist", &names)
                .into_iter()
                .map(|i| preset_painting_variant(&c.search_items()[i]))
                .collect::<Vec<_>>(),
            vec![Some("test:wide".into())]
        );
        assert!(c.search_results("Hidden Art", &names).is_empty());

        // With operator permissions: op_blocks and Search include the non-placeable painting.
        c.build(true, Vec::new(), &names);
        let op = c
            .tabs
            .iter()
            .find(|t| t.id == "minecraft:op_blocks")
            .unwrap();
        assert_eq!(
            op.items
                .iter()
                .filter_map(preset_painting_variant)
                .collect::<Vec<_>>(),
            vec!["test:secret".to_owned()]
        );
        assert_eq!(
            c.search_results("Hidden Art", &names)
                .into_iter()
                .map(|i| preset_painting_variant(&c.search_items()[i]))
                .collect::<Vec<_>>(),
            vec![Some("test:secret".into())]
        );
    }

    #[test]
    fn live_instrument_holders_rebuild_tools_and_search_tabs() {
        let export = serde_json::json!({"schema": 3, "tabs": [
            {
                "id": "minecraft:tools_and_utilities", "type": "CATEGORY", "row": "TOP",
                "column": 0, "title": "Tools & Utilities", "icon": "{count:1,id:\"minecraft:diamond_pickaxe\"}",
                "items": [
                    "{count:1,id:\"minecraft:tnt_minecart\"}",
                    "{count:1,id:\"minecraft:goat_horn\"}",
                    "{components:{\"minecraft:instrument\":\"minecraft:sing_goat_horn\"},count:1,id:\"minecraft:goat_horn\"}",
                    "{count:1,id:\"minecraft:music_disc_13\"}"
                ]
            },
            {
                "id": "minecraft:search", "type": "SEARCH", "row": "TOP",
                "column": 5, "title": "Search", "icon": "{count:1,id:\"minecraft:compass\"}",
                "items": [
                    "{count:1,id:\"minecraft:tnt_minecart\"}",
                    "{count:1,id:\"minecraft:goat_horn\"}",
                    "{components:{\"minecraft:instrument\":\"minecraft:sing_goat_horn\"},count:1,id:\"minecraft:goat_horn\"}",
                    "{count:1,id:\"minecraft:music_disc_13\"}"
                ],
                "lines": [
                    ["Minecart with TNT"],
                    ["Goat Horn", "Ponder"],
                    ["Goat Horn", "Sing"],
                    ["Music Disc"]
                ],
                "tags": [[], [], [], []]
            }
        ]});
        let mut c = Creative::from_json(&export).unwrap();
        c.set_instrument_holders(Some(vec![
            InstrumentHolder {
                id: "minecraft:ponder_goat_horn".into(),
                description: Some(serde_json::json!({"text": "Ponder"})),
            },
            InstrumentHolder {
                id: "test:war_horn".into(),
                description: Some(serde_json::json!({"text": "War Horn"})),
            },
        ]));

        let tools = c
            .tabs
            .iter()
            .find(|t| t.id == "minecraft:tools_and_utilities")
            .unwrap();
        let horns: Vec<(&str, Option<String>)> = tools
            .items
            .iter()
            .map(|s| {
                (
                    s.item.as_ref(),
                    s.data()
                        .and_then(|d| d.other("minecraft:instrument"))
                        .and_then(|t| crate::save::text(Some(t))),
                )
            })
            .collect();
        assert_eq!(
            horns,
            vec![
                ("minecraft:tnt_minecart", None),
                ("minecraft:goat_horn", None),
                ("minecraft:goat_horn", Some("test:war_horn".into())),
                ("minecraft:music_disc_13", None),
            ]
        );
        let names = Names::default();
        let hits: Vec<Option<String>> = c
            .search_results("War Horn", &names)
            .into_iter()
            .map(|i| horizon_items::items::instrument_id(&c.search_items()[i]))
            .collect();
        assert_eq!(hits, vec![Some("test:war_horn".into())]);
    }

    #[test]
    fn numbered_translation_arguments_are_rendered() {
        let title = serde_json::json!({
            "translate": "pack.title", "fallback": "%2$s %1$s 100%%", "with": ["Moon", "Full"]
        });
        assert_eq!(component_plain(&title, &|_| None), "Full Moon 100%");
    }

    #[test]
    fn live_enchantments_rebuild_ingredients_and_search_tabs() {
        let export = serde_json::json!({"schema": 3, "tabs": [
            {
                "id": "minecraft:ingredients", "type": "CATEGORY", "row": "BOTTOM",
                "column": 3, "title": "Ingredients", "icon": "{count:1,id:\"minecraft:iron_ingot\"}",
                "items": [
                    "{count:1,id:\"minecraft:ominous_trial_key\"}",
                    "{components:{\"minecraft:stored_enchantments\":{\"minecraft:aqua_affinity\":1}},count:1,id:\"minecraft:enchanted_book\"}"
                ]
            },
            {
                "id": "minecraft:search", "type": "SEARCH", "row": "TOP",
                "column": 5, "title": "Search", "icon": "{count:1,id:\"minecraft:compass\"}",
                "items": [
                    "{count:1,id:\"minecraft:ominous_trial_key\"}",
                    "{components:{\"minecraft:stored_enchantments\":{\"minecraft:aqua_affinity\":1}},count:1,id:\"minecraft:enchanted_book\"}"
                ],
                "lines": [
                    ["Ominous Trial Key"],
                    ["Enchanted Book", "Aqua Affinity"]
                ],
                "tags": [[], ["minecraft:bookshelf_books"]]
            }
        ]});
        let vorpal = serde_json::json!({
            "description": {"text": "Vorpal"},
            "supported_items": "minecraft:diamond_sword",
            "weight": 2,
            "max_level": 3,
            "min_cost": {"base": 1, "per_level_above_first": 10},
            "max_cost": {"base": 15, "per_level_above_first": 10},
            "anvil_cost": 4,
            "slots": ["mainhand"]
        });
        let enchantments = Enchantments::default()
            .with_entries([("test:vorpal", &vorpal)])
            .unwrap()
            .unwrap();
        let mut c = Creative::from_json(&export).unwrap();
        c.set_enchantments(Arc::new(enchantments));

        let ingredients = c
            .tabs
            .iter()
            .find(|t| t.id == "minecraft:ingredients")
            .unwrap();
        assert_eq!(ingredients.items.len(), 2);
        assert_eq!(
            ingredients.items[1].stored_enchantments(),
            &[(Arc::from("test:vorpal"), 3)]
        );

        let search_books: Vec<&[(Arc<str>, u32)]> = c
            .search_items()
            .iter()
            .filter(|s| &*s.item == "minecraft:enchanted_book")
            .map(ItemStack::stored_enchantments)
            .collect();
        assert_eq!(
            search_books,
            vec![
                &[(Arc::from("test:vorpal"), 1)][..],
                &[(Arc::from("test:vorpal"), 2)][..],
                &[(Arc::from("test:vorpal"), 3)][..],
            ]
        );
        let names = Names::default();
        assert_eq!(c.search_results("Vorpal", &names).len(), 3);
        assert_eq!(c.search_results("Vorpal III", &names).len(), 1);
        assert_eq!(c.search_results("#bookshelf_books", &names).len(), 3);
    }
}

#[cfg(test)]
#[path = "creative_name_tests.rs"]
mod source_name_tests;
