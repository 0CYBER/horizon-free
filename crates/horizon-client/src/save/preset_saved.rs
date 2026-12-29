/// Saved preset/editor stems fill the levels that mods' code and enabled packs did not define, and win
/// over content mods' files.
pub fn merge_saved_world_gen_dimensions_from(
    settings: Option<&Tag>,
    overrides: &mut horizon_world::worldgen::overrides::WorldgenOverrides,
) {
    use horizon_world::worldgen::overrides::DIMENSIONS;
    let Some(Tag::Compound(dimensions)) = settings.and_then(|s| s.get("dimensions")) else {
        return;
    };
    keep_saved_levels(settings, overrides);
    for (id, stem) in dimensions {
        let id = id.to_string_lossy();
        if valid_dimension_key(&id) && !overrides.entries(DIMENSIONS).any(|(level, _)| level == id)
        {
            overrides.set(DIMENSIONS, &id, saved_stem_json(stem).to_string());
        }
    }
}

/// Lets the stems `settings` saved win over content mods' files for the same levels.
pub fn keep_saved_levels(
    settings: Option<&Tag>,
    overrides: &mut horizon_world::worldgen::overrides::WorldgenOverrides,
) {
    let saved = settings.and_then(|s| s.get("dimensions"));
    overrides.keep_saved_levels(|level| {
        valid_dimension_key(level) && saved.is_some_and(|saved| saved.get(level).is_some())
    });
}

/// [`merge_saved_world_gen_dimensions_from`] with the settings of the world folder `world`.
pub fn merge_saved_world_gen_dimensions(
    world: &Path,
    overrides: &mut horizon_world::worldgen::overrides::WorldgenOverrides,
) {
    let settings = world_gen_settings(world);
    merge_saved_world_gen_dimensions_from(settings.as_ref(), overrides);
}
