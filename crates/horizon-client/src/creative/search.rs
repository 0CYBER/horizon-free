use super::catalog::{component_plain, preset_painting_variant};
use super::{Creative, Names, Shown, Tab};
use crate::{items::ItemStack, lang};
use std::sync::Arc;

impl Creative {
    /// The search tab's stacks.
    pub fn search_items(&self) -> &[ItemStack] {
        &self.search_items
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
    pub(super) fn localized_lines(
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
                            &crate::item_tooltip::tooltip_display(s, None),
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
    pub(super) fn search_results_in(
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

    pub(super) fn rebuild_hotbar_grid(&mut self) {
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
}

/// Whether a suffix array of `strings` has a suffix starting with `text`:
/// some string contains it (none for no strings, even when `text` is empty).
fn any<'a>(strings: impl IntoIterator<Item = &'a str>, text: &str) -> bool {
    strings.into_iter().any(|s| s.contains(text))
}
/// `ItemStack.isSameItemSameComponents`, the count left out, as the
/// tabs' `ItemStackLinkedSet` compares: no components and empty ones match.
pub(super) fn same_components(a: &ItemStack, b: &ItemStack) -> bool {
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

/// String.toLowerCase(Locale.ROOT).
pub(super) fn java_lower(s: &str) -> String {
    s.to_lowercase()
}
/// String.trim: strips code points up to U+0020.
fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}
/// Identifier.parse's namespace and path (default namespace `minecraft`).
pub(super) fn split_id(id: &str) -> (String, String) {
    match id.split_once(':') {
        Some((ns, path)) => (ns.to_owned(), path.to_owned()),
        None => ("minecraft".to_owned(), id.to_owned()),
    }
}
