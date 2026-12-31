#[test]
fn an_unlisted_vanilla_provider_file_does_not_refuse_startup() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let source = horizon_assets::resource_source::ResourceSource::indexed(
        [(
            "assets/minecraft/particles/ambient_entity_effect.json".into(),
            horizon_assets::resource_source::Resource::bytes(Vec::new()),
        )]
        .into(),
    );
    super::resolve_particle_providers(&source).unwrap();
}

#[test]
fn repeated_particle_content_load_keeps_the_published_keys() {
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let source = horizon_assets::resource_source::ResourceSource::indexed(
        [(
            "assets/invalid namespace/particles/bad name.json".into(),
            horizon_assets::resource_source::Resource::bytes(Vec::new()),
        )]
        .into(),
    );
    super::resolve_particle_providers(&source).unwrap();
    let first = mod_api::__private::particle_vanilla_key(
        horizon_client::particles::ParticleType::Smoke as u32,
    )
    .unwrap();
    super::resolve_particle_providers(&source).unwrap();
    assert_eq!(
        mod_api::__private::particle_vanilla_key(
            horizon_client::particles::ParticleType::Smoke as u32
        ),
        Some(first)
    );
}
