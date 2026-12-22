use super::*;

#[test]
fn filter_sections_match_each_browse_context() {
    let registry = FilterSections {
        tags: true,
        ..FilterSections::default()
    };
    let external = FilterSections {
        loader: true,
        game_version: true,
        environment: true,
        ..FilterSections::default()
    };
    for everything in [false, true] {
        let grouped = FilterSections {
            group_categories: true,
            ..FilterSections::default()
        };
        let resource_packs = FilterSections {
            game_version: everything,
            hide_modded: !everything,
            ..grouped
        };
        let data_packs = FilterSections {
            game_version: everything,
            ..FilterSections::default()
        };
        let java_mods = FilterSections {
            environment: true,
            ..FilterSections::default()
        };
        for (kind, modrinth, java_instance) in [
            (PackKind::Mod, &external, &java_mods),
            (PackKind::Modpack, &external, &FilterSections::default()),
            (PackKind::ResourcePack, &resource_packs, &grouped),
            (PackKind::Shader, &grouped, &FilterSections::default()),
            (PackKind::DataPack, &data_packs, &FilterSections::default()),
        ] {
            for (source, horizon, java_instance) in [
                (SourceId::Horizon, &registry, &registry),
                (SourceId::Modrinth, modrinth, java_instance),
                (SourceId::CurseForge, &external, java_instance),
            ] {
                for (java, expected) in [(false, horizon), (true, java_instance)] {
                    assert_eq!(
                        &FilterSections::for_browse(source, kind, java, everything),
                        expected,
                        "{source:?} {kind:?}, Java={java}, Show everything={everything}"
                    );
                }
            }
        }
    }
}

#[test]
fn reopening_the_same_project_rejects_the_old_versions_response() {
    let project = Project {
        source: SourceId::Modrinth,
        id: "pack".into(),
        slug: "pack".into(),
        title: "Pack".into(),
        summary: String::new(),
        author: String::new(),
        downloads: 0,
        page: String::new(),
        icon: None,
        license: String::new(),
        kind: PackKind::ResourcePack,
        game_versions: Vec::new(),
        loaders: Vec::new(),
        built_for: None,
        blocked: None,
    };
    let mut browse = Browse {
        open: Some(Opened::new(project.clone(), 1)),
        ..Browse::default()
    };
    browse.open = Some(Opened::new(project, 2));
    browse.load_versions(2, Ok(Vec::new()));
    browse.load_versions(1, Err("stale response".into()));
    assert!(matches!(browse.open.unwrap().versions, Some(Ok(_))));
}
