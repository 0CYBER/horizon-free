use super::search::{java_lower, same_components, split_id};
use super::{
    CatalogContents, CatalogEdit, Creative, InstrumentHolder, Names, PaintingHolder, SearchEntry,
    Tab,
};
use crate::{enchant::Enchantments, items::ItemStack};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    hash::{BuildHasher, RandomState},
    sync::Arc,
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

/// `Enchantment.EnchantmentDefinition`'s codec keeps `max_level` within 1..=255,
/// but a server's synced registry reaches the client unchecked.
const MAX_SEARCH_BOOK_LEVEL: u32 = 255;
/// The most enchanted books the Search tab builds, whatever the registry holds.
const MAX_SEARCH_BOOK_STACKS: usize = 1 << 16;

fn is_preset_painting(stack: &ItemStack) -> bool {
    &*stack.item == "minecraft:painting"
        && stack
            .data()
            .and_then(|d| d.other("minecraft:painting/variant"))
            .is_some()
}

pub(super) fn preset_painting_variant(stack: &ItemStack) -> Option<String> {
    if &*stack.item != "minecraft:painting" {
        return None;
    }
    crate::save::text(stack.data()?.other("minecraft:painting/variant"))
        .map(|id| horizon_world::datafix::dynamic::namespaced(&id))
}

pub(super) fn preset_painting_stack(id: &str) -> ItemStack {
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
pub(super) fn add_mod_potions(
    items: &mut Vec<ItemStack>,
    item: &str,
    potions: &[String],
) -> Option<usize> {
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
pub(super) fn add_mod_potions_to_tab(tab: &str, items: &mut Vec<ItemStack>, potions: &[String]) {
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

pub(super) fn component_plain(value: &Value, translate: &dyn Fn(&str) -> Option<String>) -> String {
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

impl Creative {
    /// `CreativeModeTabs.buildAllTabContents` with `permissions`: the operator
    /// tab's display items generator lists its stacks only with them
    /// (`hasPermissions`), and the search tab with it; a category tab is
    /// shown with a stack (`CreativeModeTab.shouldDisplay`). The stacks mods
    /// added (`added`) follow each tab's own, then join the end of the search
    /// tab; a stack already listed there (same item and components) and an
    /// empty one are left out.
    pub(super) fn rebuild(&mut self) {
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
    pub(super) fn collect_contents(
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
}
