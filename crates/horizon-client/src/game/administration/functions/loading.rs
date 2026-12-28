//! Admit a complete candidate before changing the live functions, tables or pack selection.
use super::{DataStore, Game, PackStack, overlay_files, pack_filters, registry_graph};
use horizon_client::{
    crafting::mod_recipes::{SkippedRecipes, check_file},
    items::Items,
};
use horizon_items::recipe_sources::{ItemsAndTags, collect_sources};
use horizon_world::{
    conditions::{ItemFacts, LoadConditions},
    loot::PackOverlay,
    pack_filter::PackFilter,
};
use mod_api::__private::reload::ReloadStageError;
use std::{cell::OnceCell, collections::BTreeMap};

/// The items and item tags of a stack not admitted yet, read when a load condition asks.
struct StackItems<'a> {
    stack: &'a PackStack,
    conditions: &'a LoadConditions,
    root: &'a std::path::Path,
    facts: OnceCell<Option<ItemsAndTags>>,
}

impl StackItems<'_> {
    fn facts(&self) -> Option<&ItemsAndTags> {
        self.facts
            .get_or_init(|| {
                let overlay = PackOverlay {
                    conditions: self.conditions,
                    files: &overlay_files(self.stack, Vec::new()),
                    hidden: &pack_filters(self.stack),
                };
                ItemsAndTags::read(self.root, &overlay)
            })
            .as_ref()
    }
}

impl ItemFacts for StackItems<'_> {
    fn item_exists(&self, id: &str) -> Option<bool> {
        self.facts()?.item_exists(id)
    }

    fn item_tag_empty(&self, tag: &str) -> Option<bool> {
        self.facts()?.item_tag_empty(tag)
    }
}

/// The lines vanilla logs for a refused registry: an error when a reference does not bind, a
/// warning for the validation problems after it.
fn report_failure(error: &registry_graph::Error) {
    for line in &error.lines {
        if error.binding {
            log::error!("{line}");
        } else {
            log::warn!("{line}");
        }
    }
}

fn slot_source_lines(errors: Vec<(String, String)>) -> impl Iterator<Item = String> {
    (errors.into_iter()).map(|(id, error)| format!("slot_source {id}: {error}"))
}

impl PackStack {
    /// `ReloadableServerRegistries.reload`: bind the selected resources before
    /// publishing the library or running any listener's apply step. The content mods' invalid files
    /// are taken out of `store`.
    pub(in crate::game) fn validate(
        &self,
        game: &Game<'_>,
        store: &mut DataStore,
        conditions: &LoadConditions,
        root: &std::path::Path,
    ) -> Result<(), ReloadStageError> {
        let packs = self.selected_packs();
        let mut errors = Vec::new();
        let items = StackItems {
            stack: self,
            conditions,
            root,
            facts: OnceCell::new(),
        };
        let mod_data = registry_graph::ModData {
            source: self.content.source(),
            root,
            items: Some(&items),
        };
        let mut refused = BTreeMap::new();
        let mut prepared = (self.prepared.lock())
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let mut warnings = Default::default();
        loop {
            let (registries, mut slot_errors) = game.check_slot_sources(store);
            match registry_graph::check(
                &packs,
                prepared.take(),
                registries,
                conditions,
                &mod_data,
                &refused,
                &mut warnings,
            ) {
                Ok((tags, skipped)) => {
                    // What the mods' files break is gone with them: only the rest is at fault.
                    if !skipped.is_empty() {
                        skipped.repair(store);
                        slot_errors = game.check_slot_sources(store).1;
                    }
                    let known = refused.len();
                    let mods =
                        (slot_errors.iter()).filter(|(id, _)| skipped.slot_sources.contains(id));
                    refused.extend(mods.cloned());
                    if refused.len() > known {
                        continue;
                    }
                    errors.extend(slot_source_lines(slot_errors));
                    self.tags.get_or_init(|| tags);
                    self.skipped_files.get_or_init(|| skipped);
                }
                Err(error) => {
                    errors.extend(slot_source_lines(slot_errors));
                    report_failure(&error);
                    errors.extend(error.lines);
                }
            }
            break;
        }

        for line in registry_graph::warning_lines(&warnings) {
            log::warn!("{line}");
        }

        // Validate selected recipe files alongside registry binding, without
        // firing mod recipe hooks, so a recipe-only failure is refused before
        // native server-reload listener apply callbacks run on the candidate.
        errors.extend(self.check_recipes(root, conditions, &store.filters, game.res.items()));
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ReloadStageError::DataSource(errors.join("\n")))
        }
    }

    /// Why the selected recipe files refuse the load. A content mod's invalid file does not: it is
    /// skipped, here and in every table built from this stack. A file a pack above the mods
    /// supplies counts as that pack's.
    pub(super) fn check_recipes(
        &self,
        root: &std::path::Path,
        conditions: &LoadConditions,
        hidden: &[PackFilter],
        items: &Items,
    ) -> Vec<String> {
        let (mut packs, above) = self.overlay_layers();
        // The content mods are the highest of the lower layers.
        let content = packs.len() - 1;
        packs.extend(above);
        let DataStore {
            files,
            mut suppliers,
            ..
        } = DataStore::load(&packs);
        let mut files: Vec<_> = files.into_iter().collect();
        let mut skipped = SkippedRecipes::default();
        loop {
            let winner = |id: &str| suppliers.get(&format!("recipe/{id}"))?.last().copied();
            let from_mod = |id: &str| {
                winner(id).is_some_and(|at| at == content || packs[at].registering_mod().is_some())
            };
            let overlay = PackOverlay {
                files: &files,
                hidden,
                conditions,
            };
            let owner = |id: &str, path: &str| {
                let registered = winner(id).and_then(|at| packs[at].registering_mod());
                registered
                    .or_else(|| self.content.source().owner_of(path))
                    .map(str::to_owned)
            };
            let pass = match SkippedRecipes::find(root, &overlay, items, owner, from_mod) {
                Ok(pass) => pass,
                Err(error) => return vec![error.to_string()],
            };
            if pass.is_empty() {
                break;
            }
            // The next exposed version may itself belong to a different mod.
            files.retain_mut(|(key, versions)| {
                if pass.contains(key) {
                    suppliers.get_mut(key).unwrap().pop();
                }
                pass.retain(key, versions)
            });
            skipped.record(pass);
        }
        self.skipped_recipes.get_or_init(|| skipped);
        let overlay = PackOverlay {
            files: &files,
            hidden,
            conditions,
        };
        let mut errors = Vec::new();
        match collect_sources(root, &overlay, &mut errors) {
            Ok(files) => errors.extend(
                files
                    .iter()
                    .filter_map(|(name, file)| check_file(name, file, items).err()),
            ),
            Err(error) => errors.push(error.to_string()),
        }
        errors
    }
}
