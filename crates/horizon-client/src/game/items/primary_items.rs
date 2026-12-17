//! `ItemPart::supports_enchantment` (`IItemExtension.supportsEnchantment`) and
//! `ItemPart::is_primary_item_for` (`IItemExtension.isPrimaryItemFor`): parts answer once when
//! installed, and the resolved tables are stored on the enchantment and loot snapshots they
//! belong to (`horizon_items::primary_items`).
use super::*;

impl Game<'_> {
    /// Resolve `supports_enchantment` (both sides) and then `is_primary_item_for` (logical
    /// server only) over default item stacks, installing the resulting tables onto this game's
    /// active enchantment and loot snapshots.
    pub(in crate::game) fn resolve_enchantment_answers(&self) {
        self.resolve_support_answers();
        self.resolve_primary_items();
    }

    /// Ask the `supports_enchantment` parts of each item once per registered enchantment, with
    /// the item's default stack, and store every explicit answer on
    /// this game's enchantment (and server loot) snapshots. Runs on both sides, before
    /// `resolve_primary_items`.
    pub(in crate::game) fn resolve_support_answers(&self) {
        let mut answers = horizon_items::primary_items::EnchantmentAnswers::new();
        if mod_api::__private::has_part_hook(mod_api::HookId::SupportsEnchantment) {
            let enchantments = self.active_enchantment_definitions();
            let items = self.items();
            for item in items.items.keys() {
                if !mod_api::__private::item_listens(mod_api::HookId::SupportsEnchantment, item) {
                    continue;
                }
                let stack = ItemStack::new(item, 1);
                for enchantment in &enchantments.list {
                    let mut supported = None;
                    self.native_supports_enchantment(&stack, &enchantment.id, &mut supported);
                    if let Some(supported) = supported {
                        // Loot and Items may bind different fallback holder sets.
                        answers
                            .entry(item.clone())
                            .or_default()
                            .insert(enchantment.id.clone(), supported);
                    }
                }
            }
        }
        for table in self.support_answer_tables() {
            table.install(answers.clone());
        }
        if self.is_logical_server()
            && let Some(loot) = self.server_loot.get()
        {
            loot.support_answers().install(answers);
        }
    }

    /// Ask the `is_primary_item_for` parts of each item once per registered enchantment, with
    /// the item's default stack, and store the resolved answers for listening items on this
    /// server's enchantment and loot snapshots for selection to read.
    ///
    /// Version 2: the default checks enchantment support (`supports_enchantment` /
    /// `supported_items`) before `primary_items`, and a plain `minecraft:book` defaults to
    /// `true` and is asked so a listener may refuse it. Run only on the logical server, after
    /// `resolve_support_answers`: a client's tag install never asks, writes or clears them.
    pub(in crate::game) fn resolve_primary_items(&self) {
        if !self.is_logical_server() {
            return;
        }
        let mut answers = horizon_items::primary_items::PrimaryAnswers::new();
        if mod_api::__private::has_part_hook(mod_api::HookId::IsPrimaryItemFor) {
            let enchantments = &self.stations().enchantments;
            let items = self.items();
            for item in items.items.keys() {
                if !mod_api::__private::item_listens(mod_api::HookId::IsPrimaryItemFor, item) {
                    continue;
                }
                let stack = ItemStack::new(item, 1);
                let book = &**item == "minecraft:book";
                for enchantment in &enchantments.list {
                    let default = book || enchantments.is_primary(items, enchantment, item);
                    let mut primary = default;
                    self.native_is_primary_item_for(&stack, &enchantment.id, &mut primary);
                    // Loot and Items may bind different fallback holder sets; store every
                    // resolved answer for listening items so an unchanged listener still
                    // overrides a differing loot fallback.
                    answers
                        .entry(item.clone())
                        .or_default()
                        .insert(enchantment.id.clone(), primary);
                }
            }
        }
        for table in self.primary_answer_tables() {
            table.install(answers.clone());
        }
        if let Some(loot) = self.server_loot.get() {
            loot.primary_answers().install(answers);
        }
    }

    /// Copy the server's currently resolved enchantment support and primary answers onto a
    /// freshly loaded `LootData` snapshot without re-dispatching to parts.
    pub(in crate::game) fn sync_loot_enchantment_answers(
        &self,
        loot: &horizon_world::loot::LootData,
    ) {
        let enchantments = &self.stations().enchantments;
        loot.support_answers()
            .install(enchantments.support_answers().snapshot());
        loot.primary_answers()
            .install(enchantments.primary_answers().snapshot());
    }

    /// Leave the world's parts as its world closes (`clear_game_parts`), with what was resolved
    /// from them: this side's enchantment support answers and the server's primary answers are
    /// retired.
    pub(in crate::game) fn clear_world_parts(&self) {
        for table in self.support_answer_tables() {
            table.clear();
        }
        if self.is_logical_server() {
            for table in self.primary_answer_tables() {
                table.clear();
            }
            if let Some(loot) = self.server_loot.get() {
                loot.support_answers().clear();
                loot.primary_answers().clear();
            }
        }
        mod_api::__private::clear_game_parts();
    }

    /// The support answer tables of the enchantment snapshots this side reads with.
    fn support_answer_tables(&self) -> Vec<&horizon_items::primary_items::EnchantmentAnswerTable> {
        if !self.is_logical_server()
            && let Some(remote) = self.remote.as_ref().and_then(|r| r.enchantments.as_ref())
        {
            return vec![remote.support_answers()];
        }
        let stations = &self.stations().enchantments;
        let items = &self.items().enchantments;
        let mut out = vec![stations.support_answers()];
        if !std::sync::Arc::ptr_eq(stations, items) {
            out.push(items.support_answers());
        }
        out
    }

    /// The answer tables of the enchantment snapshots this server selects with: its stations'
    /// and its items' (loot), once when they are one registry.
    fn primary_answer_tables(
        &self,
    ) -> impl Iterator<Item = &horizon_items::primary_items::PrimaryAnswerTable> {
        let stations = &self.stations().enchantments;
        let items = &self.items().enchantments;
        let other = (!std::sync::Arc::ptr_eq(stations, items)).then_some(items);
        std::iter::once(stations)
            .chain(other)
            .map(|enchantments| enchantments.primary_answers())
    }
}
