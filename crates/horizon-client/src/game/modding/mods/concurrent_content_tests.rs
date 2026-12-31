use super::*;
#[test]
fn mods_read_at_once_keep_their_order_and_their_own_errors() {
    let dir = std::env::temp_dir().join(format!("horizon-read-at-once-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths: Vec<PathBuf> = (0..12).map(|i| dir.join(format!("m{i}"))).collect();
    for (i, path) in paths.iter().enumerate() {
        std::fs::create_dir_all(path).unwrap();
        std::fs::write(
            path.join("horizon-mod.toml"),
            format!(
                "id = \"m{i}\"\nname = \"M\"\nversion = \"0.1.0\"\napi = \"0.2\"\n\
                 side = \"both\"\ncapabilities = [\"registries\"]\n"
            ),
        )
        .unwrap();
        // Mod i has i + 1 language files; mod 5 also writes into another mod's namespace.
        let lang = path.join(format!("assets/m{i}/lang"));
        std::fs::create_dir_all(&lang).unwrap();
        for n in 0..=i {
            std::fs::write(lang.join(format!("l{n}.json")), "{}").unwrap();
        }
        if i == 5 {
            std::fs::create_dir_all(path.join("assets/m0/lang")).unwrap();
            std::fs::write(path.join("assets/m0/lang/x.json"), "{}").unwrap();
        }
    }
    let packages: Vec<(&PathBuf, horizon_mod_package::Package)> = paths
        .iter()
        .map(|p| (p, horizon_mod_package::Package::read(p).unwrap()))
        .collect();
    let requests: Vec<_> = packages
        .iter()
        .map(|(path, package)| (path.as_path(), &package.manifest, Vec::new()))
        .collect();
    let read = read_contents(&requests);
    assert_eq!(read.len(), 12);
    for (i, content) in read.iter().enumerate() {
        if i == 5 {
            assert!(content.as_ref().unwrap_err().contains("own namespaces"));
            continue;
        }
        let files = &content.as_ref().unwrap().files;
        assert_eq!(files.len(), i + 1, "mod {i}");
        assert!(
            files
                .iter()
                .all(|f| f.starts_with(&format!("assets/m{i}/")))
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
