//! Prepare server listeners against the new packs before publishing any data.
use mod_api::__private::game::*;

#[cfg(test)]
#[path = "server_reload_tests.rs"]
mod tests;
use super::packs::reload_files;
use super::{Game, functions::PackStack};
use horizon_client::datapack::DataStore;
use mod_api::{
    __private::reload::{ReloadStageError, apply_listeners, prepare_listeners},
    FileToIdConverter, Identifier, ServerReloadContext, ServerReloadListener,
    ServerReloadResources, VanillaServerListeners,
};

pub(super) type PreparedReload = PreparedStep<Box<DataStore>>;

use mod_api::__private::reload::PreparedStep;

/// Everything one successful reload publishes: its apply steps, then the
/// retained listeners' store.
pub(super) struct PreparedServerReload {
    pub(super) steps: Vec<PreparedReload>,
    pub(super) resources: mod_api::RetainedListeners,
}

/// Loads the vanilla function library from `stack`, logging per-file failures.
fn functions_store(
    stack: &PackStack,
    conditions: &horizon_world::conditions::LoadConditions,
) -> DataStore {
    let packs = stack.selected_packs();
    let store = DataStore::load_with_conditions(&packs, conditions);
    for (id, e) in &store.errors {
        log::warn!("Horizon: failed to load function {id}: {e}");
    }
    store
}

impl PackStack {
    fn reload_context(
        &self,
        listener: &Identifier,
        converter: &FileToIdConverter,
    ) -> ServerReloadContext {
        let packs = self.selected_packs();
        ServerReloadContext::new(reload_files("data", &packs, listener, converter))
    }
}

impl Game<'_> {
    /// `RegistryDataLoader.load`: validate every slot source against the
    /// candidate, retaining its registries for the other codecs even on failure.
    pub(in crate::game) fn check_slot_sources(
        &self,
        store: &DataStore,
    ) -> (horizon_client::command::args::Registries, Vec<String>) {
        let registries = self.candidate_slot_source_registries(store);
        let mut errors: Vec<_> = store
            .slot_source_errors
            .iter()
            .map(|(id, error)| format!("slot_source {id}: {error}"))
            .collect();
        // Ids and tags already walked: shared by every source, so the check stays linear.
        let mut checked = std::collections::BTreeSet::new();
        for (id, value) in &store.slot_sources {
            let tag = horizon_client::lan::data::json_to_nbt(value);
            // SlotSources.TYPED_CODEC only accepts an object with a `type`,
            // not a holder id or an inline list.
            if !value.is_object() {
                errors.push(format!(
                    "slot_source {id}: {}",
                    horizon_client::command::codec::not_map(&tag)
                ));
                continue;
            }
            if let Err(error) =
                horizon_client::command::codec::decode("minecraft:slot_source", &tag, &registries)
                    .and_then(|_| {
                        super::commands::items::slot_sources::check_references(
                            store,
                            &serde_json::Value::String(id.clone()),
                            &mut std::collections::BTreeSet::new(),
                            &mut checked,
                        )
                    })
            {
                errors.push(format!("slot_source {id}: {error}"));
            }
        }
        (registries, errors)
    }

    pub(super) fn prepare_server_reload(
        &self,
        stack: &PackStack,
        resources: &std::path::Path,
    ) -> Result<PreparedServerReload, ReloadStageError> {
        let _reload = self
            .mod_phase
            .reloading()
            .expect("server reload on its owning thread");
        horizon_client::mod_content::check_jars(
            &self.options.resources,
            &horizon_client::logging::game_home().join("jars"),
            self.options.mods.jar_side,
        )
        .map_err(|error| {
            ReloadStageError::OriginalJars(
                crate::game::api_values::TryIntoApi::try_into_api(&error).unwrap(),
            )
        })?;
        let inventory = horizon_mod_package::enabled::EnabledMods::read(resources)
            .map_err(|error| ReloadStageError::DataSource(error.to_string()))?;
        let conditions = self
            .registered_load_conditions(&inventory, stack)
            .map_err(ReloadStageError::DataSource)?;
        // Nobody listens: no registration graph, only the vanilla function library.
        if !mod_api::__private::listened(mod_api::HookId::AddServerReloadListeners) {
            let store = functions_store(stack, &conditions);
            stack.validate(self, &store, &conditions, resources)?;
            conditions
                .check_errors()
                .map_err(ReloadStageError::DataSource)?;
            return Ok(PreparedServerReload {
                steps: vec![PreparedStep::Vanilla(Box::new(store))],
                resources: mod_api::RetainedListeners::default(),
            });
        }
        let mut listeners = <mod_api::ServerListenerRegistry as mod_api::__private::game::ServerReloadListenersOrder>::new();
        self.native_add_server_reload_listeners(&mut listeners);
        let mut retained = mod_api::RetainedListeners::default();
        let ordered = listeners.finish().map_err(ReloadStageError::Order)?;
        retained.install(ordered.retained);
        let steps = prepare_listeners(
            ordered.listeners,
            "server_reload_prepare",
            |listener| {
                (listener.id == VanillaServerListeners::functions())
                    .then(|| Box::new(functions_store(stack, &conditions)))
            },
            |id, converter| stack.reload_context(id, converter),
            ServerReloadListener::prepare,
        )?;
        for step in &steps {
            if let PreparedStep::Vanilla(store) = step {
                stack.validate(self, store, &conditions, resources)?;
            }
        }
        conditions
            .check_errors()
            .map_err(ReloadStageError::DataSource)?;
        Ok(PreparedServerReload {
            steps,
            resources: retained,
        })
    }
    pub(super) fn apply_server_reload_callbacks(
        &mut self,
        prepared: PreparedServerReload,
    ) -> PreparedServerReload {
        let phase = self.mod_phase.clone();
        let _reload = phase
            .reloading()
            .expect("server apply on its owning thread");
        let mut vanilla = Vec::new();
        apply_listeners(prepared.steps, "server_reload_apply", |store| {
            vanilla.push(PreparedStep::Vanilla(store))
        });
        PreparedServerReload {
            steps: vanilla,
            resources: prepared.resources,
        }
    }
    pub(super) fn apply_server_reload(
        &mut self,
        prepared: PreparedServerReload,
        stack: &PackStack,
    ) {
        let phase = self.mod_phase.clone();
        let _reload = phase
            .reloading()
            .expect("server apply on its owning thread");
        apply_listeners(prepared.steps, "server_reload_apply", |store| {
            self.admit_store(*store, stack);
        });
        self.reload_resources = prepared.resources;
        self.structure_templates.clear();
        self.forget_stand_rests();
    }
    /// The retained server reload listeners of the last successful reload.
    pub(super) fn reload_resources(&self) -> &dyn ServerReloadResources {
        &self.reload_resources
    }
}
