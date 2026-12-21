//! A player's advancements on a server (PlayerAdvancements): on the
//! player's first tick the `minecraft:tick` criteria are met, the
//! advancements they complete grant their recipes (ServerRecipeBook.addRecipes:
//! ClientboundRecipeBookAddPacket) and the advancements the player may see go
//! out in ClientboundUpdateAdvancementsPacket (PlayerAdvancements.flushDirty).
use super::data::{SyncData, json_to_nbt};
use crate::{
    advancements::{Progress, Tree},
    recipe_book::{Category, RecipeIndex, Settings, crafting_category, crafting_station},
};
use horizon_core::identifier::parse_or_keep;
use horizon_protocol::buf::{Codec, Writer};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

#[derive(Clone)]
pub struct ServerAdvancements {
    tree: std::sync::Arc<Tree>,
    kids: Vec<Vec<usize>>,
    layout: Vec<Option<(i32, f32)>>,
    /// Recipe files by id, as compact JSON text with their ingredient
    /// objects already resolved to flat item lists (`network_recipes`): a
    /// book entry parses its recipe when a player gets it (a few µs), and
    /// the ~1,400 parsed files would keep about 5 MB alive for the server's
    /// whole run.
    pub(super) recipes: BTreeMap<String, Box<str>>,
    displays: RecipeIndex,
    /// RecipeManager.unpackRecipeInfo's group numbers.
    groups: HashMap<String, i32>,
}

/// What the first tick sends: ClientboundRecipeBookAddPacket's payload (when
/// recipes were unlocked) and ClientboundUpdateAdvancementsPacket's.
pub struct FirstTick {
    pub recipe_book_add: Option<Vec<u8>>,
    pub update_advancements: Vec<u8>,
    pub visible: Vec<bool>,
}

/// A criterion `CriteriaTriggers.TICK` newly granted, for the game to tell the mods.
#[derive(Clone)]
pub struct CriterionGrant {
    pub advancement: String,
    pub criterion: String,
}

impl ServerAdvancements {
    pub fn load(
        resources: &Path,
        overlay: &horizon_world::loot::PackOverlay,
        recipes: BTreeMap<String, Box<str>>,
        groups: HashMap<String, i32>,
    ) -> Self {
        let tree = Tree::shared(&resources.join("data"), overlay);
        let kids = tree.children();
        let layout = tree.layout();
        let displays = RecipeIndex::from_serialized(&recipes);
        Self {
            tree,
            kids,
            layout,
            recipes,
            displays,
            groups,
        }
    }

    /// The loaded definition whose criteria and requirements the player's progress uses.
    pub fn definition(&self, id: &str) -> Option<&crate::advancements::Advancement> {
        self.tree.get(id)
    }

    /// The unconditional tick criteria in tree order. A caller grants these one
    /// at a time so it can notify mods before applying each completion's rewards.
    pub fn tick_candidates(&self, progress: &Progress) -> Vec<CriterionGrant> {
        let mut candidates = Vec::new();
        for advancement in &self.tree.list {
            if progress.done(advancement) {
                continue;
            }
            for criterion in &advancement.criteria {
                if criterion.trigger == "minecraft:tick"
                    && criterion.conditions.is_null()
                    && !progress.has(&advancement.id, &criterion.name)
                {
                    candidates.push(CriterionGrant {
                        advancement: advancement.id.clone(),
                        criterion: criterion.name.clone(),
                    });
                }
            }
        }
        candidates
    }

    /// Grant one candidate, returning whether that grant completed its advancement.
    /// Recheck against the live tree and progress: a preceding hook may have changed either.
    pub fn grant_tick(
        &self,
        progress: &mut Progress,
        grant: &CriterionGrant,
        now_millis: i64,
    ) -> Option<bool> {
        let advancement = self.tree.list.iter().find(|a| a.id == grant.advancement)?;
        if progress.done(advancement)
            || !advancement.criteria.iter().any(|c| {
                c.name == grant.criterion && c.trigger == "minecraft:tick" && c.conditions.is_null()
            })
        {
            return None;
        }
        let date = crate::advancements::date_text(now_millis.div_euclid(1000));
        if !progress.grant(&advancement.id, &grant.criterion, &date) {
            return None;
        }
        Some(progress.done(advancement))
    }

    /// Reward the grant that completed the advancement, once its listeners are done.
    /// The caller passes only that grant.
    pub fn reward_tick(
        &self,
        sync: &SyncData,
        progress: &Progress,
        book: &mut Settings,
        grant: &CriterionGrant,
    ) -> Option<Vec<u8>> {
        let advancement = self.tree.list.iter().find(|a| a.id == grant.advancement)?;
        if !progress.done(advancement) {
            return None;
        }
        let (_, unlocked) = book.add_recipes(&self.displays, &advancement.rewards.recipes);
        self.recipes_added(&unlocked, sync)
    }

    /// Drop progress for advancements or criteria absent from the reloaded tree.
    pub fn prune_progress(&self, progress: &mut Progress) {
        let by_id: HashMap<&str, &crate::advancements::Advancement> =
            self.tree.list.iter().map(|a| (a.id.as_str(), a)).collect();
        progress
            .criteria
            .retain(|id, got| match by_id.get(id.as_str()) {
                Some(a) => {
                    got.retain(|name, _| a.criteria.iter().any(|c| &c.name == name));
                    true
                }
                None => false,
            });
    }

    /// `ServerPlayer.tick`: finish any remaining unconditional tick grants, then send
    /// the unlocked recipes before `PlayerAdvancements.flushDirty`'s first snapshot.
    /// If the guest already ran its gameplay tick, it left its rewards in `unlocked`.
    pub fn first_tick(
        &self,
        sync: &SyncData,
        now_millis: i64,
        progress: &mut Progress,
        book: &mut Settings,
        unlocked: &mut Vec<String>,
    ) -> FirstTick {
        // A recipe awarded and taken back before the first flush must not reappear.
        unlocked.retain(|id| book.knows(id));
        let mut granted = Vec::new();
        let date = crate::advancements::date_text(now_millis.div_euclid(1000));
        for a in &self.tree.list {
            if progress.done(a) {
                continue;
            }
            for c in &a.criteria {
                if c.trigger == "minecraft:tick"
                    && c.conditions.is_null()
                    && progress.grant(&a.id, &c.name, &date)
                {
                    granted.push(CriterionGrant {
                        advancement: a.id.clone(),
                        criterion: c.name.clone(),
                    });
                    if progress.done(a) {
                        let (_, added) = book.add_recipes(&self.displays, &a.rewards.recipes);
                        unlocked.extend(added);
                        break;
                    }
                }
            }
        }
        let recipe_book_add = self.recipes_added(unlocked, sync);
        unlocked.clear();
        let (update_advancements, visible) =
            self.first_snapshot(sync, progress, &granted, now_millis);
        FirstTick {
            recipe_book_add,
            update_advancements,
            visible,
        }
    }

    /// `RecipeManager.getRecipeFromDisplay`: the recipe a display id names,
    /// for `ServerRecipeBook.removeHighlight`.
    pub fn recipe_of_display(&self, display: i32) -> Option<&str> {
        self.displays.recipe_of_display(display)
    }

    /// `PlayerAdvancements.reload` (`PlayerList.reloadResources`): the
    /// progress is read again against the new tree (`applyFrom` ignores an
    /// advancement that no longer exists and `AdvancementProgress.update`
    /// drops a criterion it lost), the next `flushDirty` is a first packet
    /// again, and the next `CriteriaTriggers.TICK` meets the new tree's
    /// `minecraft:tick` criteria, rewarding the recipes of the advancements
    /// that complete. The criteria it grants are added to `granted`. Returns
    /// the recipe book packet those recipes need.
    pub fn reload(
        &self,
        sync: &SyncData,
        now_millis: i64,
        progress: &mut Progress,
        book: &mut Settings,
        granted: &mut Vec<CriterionGrant>,
    ) -> Option<Vec<u8>> {
        self.prune_progress(progress);
        let date = crate::advancements::date_text(now_millis.div_euclid(1000));
        let mut entries = Vec::new();
        for a in &self.tree.list {
            let was_done = progress.done(a);
            for c in &a.criteria {
                if c.trigger == "minecraft:tick"
                    && c.conditions.is_null()
                    && progress.grant(&a.id, &c.name, &date)
                {
                    granted.push(CriterionGrant {
                        advancement: a.id.clone(),
                        criterion: c.name.clone(),
                    });
                }
            }
            if !was_done && progress.done(a) {
                book.add_recipes(&self.displays, &a.rewards.recipes);
                for id in &a.rewards.recipes {
                    entries.extend(self.book_entries(id, sync, NOTIFY_AND_HIGHLIGHT));
                }
            }
        }
        (!entries.is_empty()).then(|| book_add(entries, false))
    }

    /// `PlayerAdvancements.flushDirty`: the advancements that became visible
    /// or hidden since `visible` (which it updates; empty before the first
    /// packet, which resets the client's and carries everything visible) and
    /// the progress of the `changed` ones still visible. None when there is
    /// nothing to send.
    pub fn update(
        &self,
        sync: &SyncData,
        progress: &Progress,
        visible: &mut Vec<bool>,
        changed: &BTreeSet<usize>,
        show: bool,
    ) -> Option<Vec<u8>> {
        let n = self.tree.list.len();
        let first = visible.len() != n;
        // flushDirty does nothing unless it is the first packet or progress
        // changed: visibility follows progress alone, and every grant and
        // revoke is in `changed`. This skips walking the whole tree for
        // every player every tick.
        if !first && changed.is_empty() {
            return None;
        }
        let now = self
            .tree
            .visible(&self.kids, |i| progress.done(&self.tree.list[i]));
        let was = |i: usize| !first && visible[i];
        let added: Vec<usize> = (0..n).filter(|&i| now[i] && !was(i)).collect();
        let removed: Vec<usize> = (0..n).filter(|&i| !now[i] && was(i)).collect();
        let progressed: Vec<usize> = if first {
            (0..n).filter(|&i| now[i]).collect()
        } else {
            changed
                .iter()
                .copied()
                .filter(|&i| i < n && now[i])
                .collect()
        };
        *visible = now;
        if !first && added.is_empty() && removed.is_empty() && progressed.is_empty() {
            return None;
        }
        let mut w = Writer::new();
        w.bool(first);
        w.varint(added.len() as i32);
        for &i in &added {
            self.write_advancement(&mut w, i, sync);
        }
        w.varint(removed.len() as i32);
        for &i in &removed {
            w.string(&self.tree.list[i].id);
        }
        w.varint(progressed.len() as i32);
        for &i in &progressed {
            let id = &self.tree.list[i].id;
            self.write_progress(&mut w, i, |c| {
                progress
                    .criteria
                    .get(id)
                    .and_then(|m| m.get(c))
                    .map(|date| crate::advancements::date_millis(date).unwrap_or(0))
            });
        }
        w.bool(show);
        Some(w.data)
    }

    /// `ServerAdvancementManager.get` then `PlayerAdvancements.setSelectedTab`:
    /// `None` when the server has no advancement `id` (the tab is left as it
    /// is), else whether a player may keep it as its tab (a root that has a
    /// display).
    pub fn selectable(&self, id: &str) -> Option<bool> {
        self.tree
            .get(id)
            .map(|a| a.parent.is_none() && a.display.is_some())
    }

    /// Initial reset after staged first-tick grants. Fresh criteria keep the
    /// millisecond timestamp from the tick; older progress keeps its saved date.
    pub fn first_snapshot(
        &self,
        sync: &SyncData,
        progress: &Progress,
        fresh: &[CriterionGrant],
        now_millis: i64,
    ) -> (Vec<u8>, Vec<bool>) {
        let visible = self.visibility(progress);
        let shown: Vec<_> = (0..self.tree.list.len()).filter(|&i| visible[i]).collect();
        let mut w = Writer::new();
        w.bool(true);
        w.varint(shown.len() as i32);
        for &i in &shown {
            self.write_advancement(&mut w, i, sync);
        }
        w.varint(0);
        w.varint(shown.len() as i32);
        for &i in &shown {
            let id = &self.tree.list[i].id;
            self.write_progress(&mut w, i, |criterion| {
                let date = progress.criteria.get(id)?.get(criterion)?;
                if fresh
                    .iter()
                    .any(|g| &g.advancement == id && g.criterion == criterion)
                    && *date == crate::advancements::date_text(now_millis.div_euclid(1000))
                {
                    Some(now_millis)
                } else {
                    Some(crate::advancements::date_millis(date).unwrap_or(0))
                }
            });
        }
        w.bool(true);
        (w.data, visible)
    }

    /// Which advancements a player with `progress` may see.
    pub fn visibility(&self, progress: &Progress) -> Vec<bool> {
        self.tree
            .visible(&self.kids, |i| progress.done(&self.tree.list[i]))
    }

    /// `ClientboundUpdateAdvancementsPacket.PositionedAdvancement`.
    fn write_advancement(&self, w: &mut Writer, i: usize, sync: &SyncData) {
        let a = &self.tree.list[i];
        w.string(&a.id);
        w.bool(a.parent.is_some());
        if let Some(p) = &a.parent {
            w.string(p);
        }
        w.bool(a.display.is_some());
        if let Some(d) = &a.display {
            w.nbt(&json_to_nbt(&d.title));
            w.nbt(&json_to_nbt(&d.description));
            let icon = super::guest::network_stack(
                &|name| sync.id("minecraft:item", name).unwrap_or(0),
                &|registry, name| sync.id(registry, name),
                &d.icon,
            );
            horizon_protocol::item::Template::write(&icon, w);
            w.varint(match d.frame {
                crate::advancements::Frame::Task => 0,
                crate::advancements::Frame::Challenge => 1,
                crate::advancements::Frame::Goal => 2,
            });
            w.i32(
                i32::from(d.background.is_some())
                    | i32::from(d.show_toast) << 1
                    | i32::from(d.hidden) << 2,
            );
            if let Some(b) = &d.background {
                w.string(b);
            }
        }
        w.varint(a.requirements.len() as i32);
        for group in &a.requirements {
            w.varint(group.len() as i32);
            for c in group {
                w.string(c);
            }
        }
        w.bool(false); // sends_telemetry_event
        let (x, y) = self.layout[i].unwrap_or((0, 0.0));
        w.f32(x as f32);
        w.f32(y);
    }

    /// An `AdvancementProgress`: each criterion and when it was obtained.
    fn write_progress(&self, w: &mut Writer, i: usize, obtained: impl Fn(&str) -> Option<i64>) {
        let a = &self.tree.list[i];
        w.string(&a.id);
        w.varint(a.criteria.len() as i32);
        for c in &a.criteria {
            w.string(&c.name);
            let at = obtained(&c.name);
            w.bool(at.is_some());
            if let Some(at) = at {
                w.i64(at);
            }
        }
    }

    /// `ServerRecipeBook.addRecipes`' packet for recipes just unlocked:
    /// each display, with its notification and highlighted. None when no
    /// recipe has a display.
    pub fn recipes_added(&self, ids: &[String], sync: &SyncData) -> Option<Vec<u8>> {
        let entries: Vec<Vec<u8>> = ids
            .iter()
            .flat_map(|id| self.book_entries(id, sync, NOTIFY_AND_HIGHLIGHT))
            .collect();
        (!entries.is_empty()).then(|| book_add(entries, false))
    }

    /// `ServerRecipeBook.sendInitialRecipeBook`: every known recipe, without
    /// notifications, highlighted while not yet displayed, replacing the
    /// client's book.
    pub fn initial_recipe_book(&self, book: &Settings, sync: &SyncData) -> Vec<u8> {
        let entries: Vec<Vec<u8>> = book
            .recipes
            .iter()
            .flat_map(|id| {
                let highlight = if book.to_be_displayed.contains(id) {
                    2
                } else {
                    0
                };
                self.book_entries(id, sync, highlight)
            })
            .collect();
        book_add(entries, true)
    }

    /// The recipe's display for ClientboundPlaceGhostRecipePacket (the
    /// recipes the book lists).
    pub fn ghost_display(
        &self,
        id: &str,
        sync: &SyncData,
    ) -> Option<horizon_protocol::packets::recipes::RecipeDisplay> {
        // A recipe with several displays has no ghost here (PlaceRecipe is
        // not this change's): only a single-display recipe's entry is used.
        if self.displays.display_ids(id).len() != 1 {
            return None;
        }
        let bytes = self.book_entries(id, sync, 0).into_iter().next()?;
        let mut r = horizon_protocol::buf::Reader::new(&bytes);
        horizon_protocol::packets::recipes::RecipeBookEntry::read(&mut r)
            .ok()
            .map(|e| e.display)
    }

    /// ClientboundRecipeBookAddPacket.Entry for each display of a recipe:
    /// highlighted, and with a notification unless the recipe turns it off.
    fn book_entries(&self, id: &str, sync: &SyncData, flags: i8) -> Vec<Vec<u8>> {
        let ids = self.displays.display_ids(id);
        let Some(r) = self
            .recipes
            .get(id)
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
        else {
            return Vec::new();
        };
        let r = &r;
        if r["type"].as_str() == Some("minecraft:crafting_transmute") {
            return self
                .transmute_entries(r, ids, sync, flags)
                .unwrap_or_default();
        }
        if ids.len() != 1 {
            // Special recipes have no display.
            return Vec::new();
        }
        let kind = r["type"].as_str().unwrap_or("");
        let item = |n: &str| sync.id("minecraft:item", n);
        let slot = |n: &str| sync.id("minecraft:slot_display", n).unwrap_or(0);
        let mut w = Writer::new();
        w.varint(ids.start);
        // The ingredients' TagSlotDisplays, an empty cell as an empty slot.
        let slots = |w: &mut Writer, cells: &[Option<&Value>]| {
            w.varint(cells.len() as i32);
            for cell in cells {
                match cell {
                    Some(v) => {
                        w.varint(slot("minecraft:tag"));
                        holder_set(w, v, &item);
                    }
                    None => w.varint(slot("minecraft:empty")),
                }
            }
        };
        // The result as its ItemStackSlotDisplay, its components with it
        // (suspicious stew's effects), the station as its item. The entry
        // goes to every client: no component a client must have agreed to.
        let synced = |registry: &str, name: &str| {
            if registry == "minecraft:data_component_type" {
                return sync.builtin.get(registry)?.id(name);
            }
            sync.id(registry, name)
        };
        let item_id = |name: &str| item(name).unwrap_or(0);
        let result = |w: &mut Writer| {
            let stack = horizon_client::crafting::Template::parse(&r["result"])
                .map(|t| t.create())
                .unwrap_or_else(|| {
                    let id = horizon_world::loot::recipe_result_id(&r["result"]);
                    let count = r["result"]["count"].as_u64().unwrap_or(1) as u32;
                    crate::items::ItemStack::new(id.as_deref().unwrap_or("minecraft:air"), count)
                });
            w.varint(slot("minecraft:item_stack"));
            horizon_protocol::item::Template::write(
                &super::guest::network_stack(&item_id, &synced, &stack),
                w,
            );
        };
        let station = |w: &mut Writer, name: &str| {
            w.varint(slot("minecraft:item"));
            w.varint(item(name).unwrap_or(0));
        };
        // The display, then the ingredients the craftable filter checks and
        // the category of the tab that lists it.
        let (category, placed): (&str, Vec<&Value>) = match kind {
            "minecraft:crafting_shaped" => {
                let pattern = shrink(r["pattern"].as_array().map_or(&[][..], |p| p));
                let (width, height) = (pattern.first().map_or(0, Vec::len), pattern.len());
                w.varint(sync.id("minecraft:recipe_display", kind).unwrap_or(0));
                w.varint(width as i32);
                w.varint(height as i32);
                let cells: Vec<Option<&Value>> = pattern
                    .iter()
                    .flatten()
                    .map(|c| (*c != ' ').then(|| &r["key"][c.to_string()]))
                    .collect();
                slots(&mut w, &cells);
                result(&mut w);
                station(&mut w, "minecraft:crafting_table");
                let placed = cells.iter().flatten().copied().collect();
                (
                    crafting_category(r["category"].as_str().unwrap_or("")).name(),
                    placed,
                )
            }
            "minecraft:crafting_shapeless" => {
                w.varint(sync.id("minecraft:recipe_display", kind).unwrap_or(0));
                let cells: Vec<Option<&Value>> = r["ingredients"]
                    .as_array()
                    .map_or(Vec::new(), |a| a.iter().map(Some).collect());
                slots(&mut w, &cells);
                result(&mut w);
                station(&mut w, "minecraft:crafting_table");
                let placed = cells.iter().flatten().copied().collect();
                (
                    crafting_category(r["category"].as_str().unwrap_or("")).name(),
                    placed,
                )
            }
            // AbstractCookingRecipe.display: the furnace, blast furnace,
            // smoker and campfire share one FurnaceRecipeDisplay; only the
            // station and the category differ.
            "minecraft:smelting"
            | "minecraft:blasting"
            | "minecraft:smoking"
            | "minecraft:campfire_cooking" => {
                w.varint(
                    sync.id("minecraft:recipe_display", "minecraft:furnace")
                        .unwrap_or(0),
                );
                w.varint(slot("minecraft:tag"));
                holder_set(&mut w, &r["ingredient"], &item);
                w.varint(slot("minecraft:any_fuel"));
                result(&mut w);
                station(&mut w, crafting_station(kind));
                w.varint(r["cookingtime"].as_i64().unwrap_or(0) as i32);
                w.f32(r["experience"].as_f64().unwrap_or(0.0) as f32);
                (cooking_category(kind, r), vec![&r["ingredient"]])
            }
            // DyeRecipe.display: the target, then the dyes kept to those with
            // the DYE component, shown as the demo of dyeing that target.
            // Its placement is the target and the dye.
            "minecraft:crafting_dye" => {
                let Some(dye_component) = sync.id("minecraft:data_component_type", "minecraft:dye")
                else {
                    return Vec::new();
                };
                let (target, dye) = (&r["target"], &r["dye"]);
                w.varint(
                    sync.id("minecraft:recipe_display", "minecraft:crafting_shapeless")
                        .unwrap_or(0),
                );
                w.varint(2);
                w.varint(slot("minecraft:tag"));
                holder_set(&mut w, target, &item);
                w.varint(slot("minecraft:only_with_component"));
                w.varint(slot("minecraft:tag"));
                holder_set(&mut w, dye, &item);
                w.varint(dye_component);
                w.varint(slot("minecraft:dyed"));
                w.varint(slot("minecraft:only_with_component"));
                w.varint(slot("minecraft:tag"));
                holder_set(&mut w, dye, &item);
                w.varint(dye_component);
                w.varint(slot("minecraft:tag"));
                holder_set(&mut w, target, &item);
                station(&mut w, "minecraft:crafting_table");
                (
                    crafting_category(r["category"].as_str().unwrap_or("")).name(),
                    vec![target, dye],
                )
            }
            // ImbueRecipe.display: four materials, the source kept to any
            // potion, four materials again, and the potion-wrapped result.
            // Its placement names the source in the middle cell.
            "minecraft:crafting_imbue" => {
                let (source, material) = (&r["source"], &r["material"]);
                w.varint(
                    sync.id("minecraft:recipe_display", "minecraft:crafting_shaped")
                        .unwrap_or(0),
                );
                w.varint(3);
                w.varint(3);
                w.varint(9);
                for cell in 0..9 {
                    if cell == 4 {
                        w.varint(slot("minecraft:with_any_potion"));
                    }
                    w.varint(slot("minecraft:tag"));
                    holder_set(&mut w, if cell == 4 { source } else { material }, &item);
                }
                w.varint(slot("minecraft:with_any_potion"));
                result(&mut w);
                station(&mut w, "minecraft:crafting_table");
                (
                    crafting_category(r["category"].as_str().unwrap_or("")).name(),
                    vec![
                        material, material, material, material, source, material, material,
                        material, material,
                    ],
                )
            }
            _ => return Vec::new(),
        };
        self.entry_tail(&mut w, r, sync, category, &placed, flags);
        vec![w.data]
    }

    /// An entry's end: the group, the recipe book category, the placement's
    /// ingredients and the flags.
    fn entry_tail(
        &self,
        w: &mut Writer,
        r: &Value,
        sync: &SyncData,
        category: &str,
        placed: &[&Value],
        flags: i8,
    ) {
        let item = |n: &str| sync.id("minecraft:item", n);
        match r["group"].as_str().and_then(|g| self.groups.get(g)) {
            Some(g) => w.varint(g + 1),
            None => w.varint(0),
        }
        let category = format!("minecraft:{category}");
        w.varint(
            sync.id("minecraft:recipe_book_category", &category)
                .unwrap_or(0),
        );
        w.bool(true);
        w.varint(placed.len() as i32);
        for v in placed {
            holder_set(w, v, &item);
        }
        // The notification only where the recipe shows one.
        let notify = r["show_notification"].as_bool().unwrap_or(true);
        w.i8(if notify { flags } else { flags & !1 });
    }

    /// `TransmuteRecipe.display`: one `ShapelessCraftingRecipeDisplay` per
    /// material count from the recipe's minimum to its maximum, the input
    /// then that many materials, its `resultDisplay`, the crafting table; the
    /// placement (`placementInfo`) is the input and the most materials. All
    /// or nothing: a form this cannot write, or a count that is not the
    /// recipe's display ids, gives no entry at all.
    fn transmute_entries(
        &self,
        r: &Value,
        ids: std::ops::Range<i32>,
        sync: &SyncData,
        flags: i8,
    ) -> Option<Vec<Vec<u8>>> {
        let (min, max) = crate::crafting::transmute_material_bounds(r.get("material_count"));
        if (max + 1).checked_sub(min)? != ids.len() {
            return None;
        }
        let item = |n: &str| sync.id("minecraft:item", n);
        let slot = |n: &str| sync.id("minecraft:slot_display", n);
        let (input, material) = (&r["input"], &r["material"]);
        let holder = |v: &Value| {
            v.is_string()
                || v.as_array().is_some_and(|items| {
                    !items.is_empty()
                        && items.iter().all(|v| {
                            v.as_str()
                                .is_some_and(|id| item(&parse_or_keep(id)).is_some())
                        })
                })
        };
        if !holder(input) || !holder(material) {
            return None;
        }
        // TransmuteResult: an item (or none: the input's own items), a count
        // (1) and components, carried by the result display as its stack's
        // patch (`TransmuteResult.resultDisplay` builds an
        // `ItemStackSlotDisplay` from the template, components included).
        let result = &r["result"];
        let template = crate::crafting::Template::parse(result);
        let template_stack = template.as_ref().map(|t| t.create());
        if template_stack.is_none()
            && result
                .get("components")
                .is_some_and(|c| !c.as_object().is_some_and(|o| o.is_empty()))
        {
            return None;
        }
        let base = result["count"].as_i64().unwrap_or(1) as i32;
        let add = r["add_material_count_to_result"].as_bool().unwrap_or(false);
        let result_items: Vec<i32> = match horizon_world::loot::recipe_result_id(result) {
            Some(id) => vec![item(&id)?],
            // TransmuteRecipe.resultDisplay: one result per input item, in holder-set order.
            None => match input {
                Value::String(tag) if tag.starts_with('#') => {
                    let name = &tag[1..];
                    sync.tags
                        .registries
                        .iter()
                        .find(|t| t.registry == "minecraft:item")?
                        .tags
                        .iter()
                        .find(|t| t.name == name)?
                        .ids
                        .clone()
                }
                Value::String(one) => vec![item(&parse_or_keep(one))?],
                Value::Array(items) => items
                    .iter()
                    .map(|v| item(&parse_or_keep(v.as_str()?)))
                    .collect::<Option<_>>()?,
                _ => return None,
            },
        };
        let (shapeless, tag, empty_stack) = (
            sync.id("minecraft:recipe_display", "minecraft:crafting_shapeless")?,
            slot("minecraft:tag")?,
            slot("minecraft:item_stack")?,
        );
        let (composite, item_slot) = (slot("minecraft:composite")?, slot("minecraft:item")?);
        let table = item("minecraft:crafting_table")?;
        let category = crafting_category(r["category"].as_str().unwrap_or("")).name();
        let placed: Vec<&Value> = std::iter::once(input)
            .chain(std::iter::repeat_n(material, max))
            .collect();
        let mut entries = Vec::with_capacity(ids.len());
        for (n, id) in (min..=max).zip(ids) {
            let mut w = Writer::new();
            w.varint(id);
            w.varint(shapeless);
            w.varint(n as i32 + 1);
            for v in std::iter::once(input).chain(std::iter::repeat_n(material, n)) {
                w.varint(tag);
                holder_set(&mut w, v, &item);
            }
            // computeResultSize: the materials added to the count, or not.
            let count = if add { n as i32 + base } else { base };
            let stack = |w: &mut Writer, id: i32| {
                w.varint(empty_stack);
                match &template_stack {
                    // The template's components ride in the patch, as an
                    // advancement icon's do (`write_advancement`).
                    Some(base) => {
                        let mut net = super::guest::network_stack(
                            &|name: &str| sync.id("minecraft:item", name).unwrap_or(0),
                            &|registry: &str, name: &str| sync.id(registry, name),
                            base,
                        );
                        // An explicitly assigned damage of 0 rides in the
                        // template's patch (`Template.components`, before
                        // decoding defaults); the synced stack drops a 0
                        // damage field, so put the override back.
                        let zero_damage = template
                            .as_ref()
                            .and_then(|t| t.components.as_ref())
                            .is_some_and(|c| {
                                matches!(
                                    c.get("minecraft:damage"),
                                    Some(
                                        horizon_core::nbt::Tag::Int(0)
                                            | horizon_core::nbt::Tag::Long(0)
                                            | horizon_core::nbt::Tag::Byte(0)
                                            | horizon_core::nbt::Tag::Short(0)
                                    )
                                )
                            });
                        if zero_damage
                            && !net
                                .added
                                .iter()
                                .any(|(k, _)| *k == horizon_protocol::item::component::DAMAGE)
                        {
                            net.added.push((
                                horizon_protocol::item::component::DAMAGE,
                                horizon_protocol::item::Component::Int(0),
                            ));
                        }
                        net.item = id;
                        net.count = count;
                        horizon_protocol::item::Template::write(&net, w);
                    }
                    None => {
                        w.varint(id);
                        w.varint(count);
                        w.varint(0);
                        w.varint(0);
                    }
                }
            };
            match result["id"].as_str() {
                Some(_) => stack(&mut w, result_items[0]),
                None => {
                    w.varint(composite);
                    w.varint(result_items.len() as i32);
                    for &id in &result_items {
                        stack(&mut w, id);
                    }
                }
            }
            w.varint(item_slot);
            w.varint(table);
            self.entry_tail(&mut w, r, sync, category, &placed, flags);
            entries.push(w.data);
        }
        Some(entries)
    }
}

/// ClientboundRecipeBookAddPacket.Entry flags: notification, highlight.
const NOTIFY_AND_HIGHLIGHT: i8 = 1 | 2;

/// ClientboundRecipeBookAddPacket: the entries, then whether they replace the book.
fn book_add(entries: Vec<Vec<u8>>, replace: bool) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(entries.len() as i32);
    for e in entries {
        w.data.extend(e);
    }
    w.bool(replace);
    w.data
}

/// `SmeltingRecipe.recipeBookCategory` and the other cooking recipes': the
/// category of the station's book, from the recipe's `CookingBookCategory`.
fn cooking_category(kind: &str, r: &Value) -> &'static str {
    let category = match kind {
        // BlastingRecipe: a blocks tab, and one misc tab for the rest.
        "minecraft:blasting" => match r["category"].as_str() {
            Some("blocks") => Category::BlastBlocks,
            _ => Category::BlastMisc,
        },
        "minecraft:smoking" => Category::SmokerFood,
        // CampfireCookingRecipe: its own category, which no book's tab lists.
        "minecraft:campfire_cooking" => return "campfire",
        // SmeltingRecipe: blocks, food and misc, the default.
        _ => match r["category"].as_str() {
            Some("food") => Category::FurnaceFood,
            Some("blocks") => Category::FurnaceBlocks,
            _ => Category::FurnaceMisc,
        },
    };
    category.name()
}

/// ShapedRecipePattern.shrink: the pattern without blank border rows and columns.
fn shrink(rows: &[Value]) -> Vec<Vec<char>> {
    let rows: Vec<Vec<char>> = rows
        .iter()
        .map(|r| r.as_str().unwrap_or("").chars().collect())
        .collect();
    let used = |r: &Vec<char>| r.iter().any(|c| *c != ' ');
    let (Some(top), Some(bottom)) = (rows.iter().position(used), rows.iter().rposition(used))
    else {
        return Vec::new();
    };
    let rows = &rows[top..=bottom];
    let left = rows
        .iter()
        .filter_map(|r| r.iter().position(|c| *c != ' '))
        .min()
        .unwrap_or(0);
    let right = rows
        .iter()
        .filter_map(|r| r.iter().rposition(|c| *c != ' '))
        .max()
        .unwrap_or(0);
    rows.iter()
        .map(|r| {
            (left..=right)
                .map(|x| r.get(x).copied().unwrap_or(' '))
                .collect()
        })
        .collect()
}

/// ByteBufCodecs.holderSet for an ingredient: a tag by name, or the items.
/// An item the registries do not know is left out, not sent as id 0.
/// `Item.CODEC` reads an id before that lookup; a tag's name stays as written.
fn holder_set(w: &mut Writer, v: &Value, item: &dyn Fn(&str) -> Option<i32>) {
    match v {
        Value::String(s) if s.starts_with('#') => {
            w.varint(0);
            w.string(&s[1..]);
        }
        Value::String(s) => match item(&parse_or_keep(s)) {
            Some(id) => {
                w.varint(2);
                w.varint(id);
            }
            None => w.varint(1),
        },
        Value::Array(a) => {
            let ids: Vec<i32> = a
                .iter()
                .filter_map(|s| item(&parse_or_keep(s.as_str()?)))
                .collect();
            w.varint(ids.len() as i32 + 1);
            for id in ids {
                w.varint(id);
            }
        }
        _ => w.varint(1),
    }
}

#[cfg(test)]
mod tests;
