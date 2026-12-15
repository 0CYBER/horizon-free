use super::*;

/// Resolve one validated generator-settings snapshot after migration and install it on `level`.
/// Valid saved settings (including seed 0) are preserved; missing or unusable settings get a
/// fresh seed and resolve the enabled data packs' dimensions.
pub(super) fn resolve_world_gen_snapshot(
    save_root: &std::path::Path,
    level: &mut Level,
    created: bool,
    fallback_seed: impl FnOnce() -> i64,
    res: &Resources,
    pack: &PackResources,
    options: &Options,
) {
    let gen_settings = match horizon_client::save::world_gen_settings(save_root) {
        Some(settings) => {
            if let Some(saved_seed) = horizon_client::save::world_gen_seed(&settings) {
                level.seed = saved_seed;
            }
            settings
        }
        None => {
            if !created {
                level.seed = fallback_seed();
            }
            let saved_packs = level
                .data_packs
                .clone()
                .or_else(|| horizon_client::save::data_pack_selection(save_root));
            let packs = super::pack_finders::data_repository(
                save_root,
                &options.resources,
                &pack.additional_data,
            );
            let ids = horizon_client::datapack::enabled_ids(
                saved_packs.as_ref(),
                &packs,
                &level.enabled_features,
            );
            let enabled: Vec<_> = ids
                .iter()
                .filter_map(|id| packs.iter().find(|p| &p.id == id))
                .collect();
            let biomes =
                super::world_loading::biomes_for_packs(&options.resources, res.biomes(), &enabled);
            let (overrides, _) =
                horizon_client::datapack::worldgen_overrides(&enabled, |b| biomes.contains(b));
            horizon_client::save::fallback_world_gen_settings(level.seed, &overrides)
        }
    };
    level.world_gen_settings = Some(gen_settings);
}

/// The worldgen entries of the world's enabled data packs using an explicit pack selection.
pub(super) fn worldgen_overrides_with_selection(
    world_root: &std::path::Path,
    resources: &std::path::Path,
    biomes: &horizon_client::biome::Biomes,
    enabled_features: &[String],
    saved: Option<&horizon_client::datapack::Selection>,
    additional: &[Arc<horizon_client::datapack::DataPack>],
) -> (
    horizon_world::worldgen::overrides::WorldgenOverrides,
    Vec<String>,
) {
    let packs = super::pack_finders::data_repository(world_root, resources, additional);
    let enabled = horizon_client::datapack::enabled_ids(saved, &packs, enabled_features);
    let enabled: Vec<_> = enabled
        .iter()
        .filter_map(|id| packs.iter().find(|p| &p.id == id))
        .collect();
    horizon_client::datapack::worldgen_overrides(&enabled, |b| biomes.contains(b))
}
