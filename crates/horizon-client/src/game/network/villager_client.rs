//! Villager data: thin `Game` integration over `horizon_client_gameplay::remote_mob_data::villager`.
use horizon_client::mobs::villager::ResolvedProfessions;
#[cfg(test)]
pub(super) use horizon_client_gameplay::remote_mob_data::villager::server_meta;
pub(super) use horizon_client_gameplay::remote_mob_data::villager::{
    builtin_registries, receive, server_meta_sync,
};
use std::sync::Arc;

impl super::Game<'_> {
    pub(super) fn client_professions(&self) -> super::Result<Arc<ResolvedProfessions>> {
        use mod_api::__private::game::RegistrationContextNew;
        self.install_client_villager_types()?;
        let declarations = self.mods.profession_declarations.get_or_init(|| {
            let mut registrar = mod_api::ProfessionDeclarations::default();
            Self::native_register_villager_professions(
                &mod_api::RegistrationContext::new(),
                &mut registrar,
            );
            registrar.into_entries()
        });
        // The client consumes only identity slots. World-dependent POI/trade references
        // are validated by the authoritative server's complete world preparation.
        let table = ResolvedProfessions::prepare(declarations.clone(), |_, _| true)
            .map_err(|errors| format!("client villager professions refused: {errors:?}"))?;
        horizon_client::mobs::render::villager_client::install(
            &table,
            &self
                .res
                .mob_data()
                .villager_hats
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        Ok(Arc::new(table))
    }
}

#[cfg(test)]
#[path = "villager_client/tests.rs"]
pub(in crate::game) mod tests;
