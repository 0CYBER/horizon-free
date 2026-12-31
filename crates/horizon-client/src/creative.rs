//! Creative inventory (CreativeModeInventoryScreen): vanilla's tabs and their
//! contents as built by the game's own display generators
//! (`creative-inventory.json`), a 9x5 scrolling grid and the search tab.
use crate::{Result, enchant::Enchantments, items::ItemStack, lang, ui::EditBox};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};

mod catalog;
mod display_window;
mod search;
mod ui;
#[cfg(test)]
use catalog::{
    add_mod_potions, add_mod_potions_to_tab, component_plain, preset_painting_stack,
    preset_painting_variant,
};
pub use display_window::DisplayWindow;
use search::{java_lower, same_components, split_id};
pub use ui::{
    DisplayClick, Hover, click_display, creative_stack_limit, search_key_swaps, slot_locked,
    tooltip_lists_tabs,
};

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

/// The grid's stacks for one tab, search text and language.
struct Shown {
    tab: usize,
    search: String,
    language_generation: u64,
    items: Arc<[ItemStack]>,
}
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
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "creative_name_tests.rs"]
mod source_name_tests;
