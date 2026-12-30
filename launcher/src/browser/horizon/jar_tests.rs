use super::*;
use horizon_platform::mod_package::{manifest::JarRef, Package};
use sha2::Digest;
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn registry_install_and_update_fetch_listed_jars_and_leave_old_entry_untouched_on_failure() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let files_dir = dir.path().join("files");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&files_dir).unwrap();

    let make_jar = |id: &str, version: &str, payload: &[u8]| -> (JarRef, Vec<u8>) {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file(
            "assets/example/test.txt",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        std::io::Write::write_all(&mut zip, payload).unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let hash = format!("{:x}", sha2::Sha512::digest(&bytes));
        (JarRef::new(id.into(), version.into(), hash).unwrap(), bytes)
    };
    let make_hmod = |version: &str, jar: &JarRef| -> (PathBuf, String, u64) {
        let manifest = format!(
            "id = 'coords_hud'\nname = 'Coords HUD'\nversion = '{version}'\napi = '0.2'\ncapabilities = ['registries']\n\
             [[jar]]\nid = '{}'\nversion = '{}'\nsha512 = '{}'\n",
            jar.id(),
            jar.version(),
            jar.sha512()
        );
        let bytes = Package::write_files(&manifest, &[]).unwrap();
        let sha256 = format!("{:x}", sha2::Sha256::digest(&bytes));
        let size = bytes.len() as u64;
        let path = files_dir.join(format!("coords_hud-{version}.hmod"));
        fs::write(&path, &bytes).unwrap();
        (path, sha256, size)
    };

    let (jar_v1, jar_v1_bytes) = make_jar("orig_one", "1.0", b"original-v1");
    let (jar_v2, jar_v2_bytes) = make_jar("orig_two", "2.0", b"original-v2");
    let (hmod_v1, sha_v1, size_v1) = make_hmod("0.1.0", &jar_v1);
    let (hmod_v2, sha_v2, size_v2) = make_hmod("0.2.0", &jar_v2);

    let mut index = super::tests::sample();
    let project = index
        .projects
        .iter_mut()
        .find(|p| p.id == "coords_hud")
        .unwrap();
    project.key = None;
    let mut v1 = project.versions[0].clone();
    v1.version = "0.1.0".into();
    v1.file.name = "coords_hud-0.1.0.hmod".into();
    v1.file.url = format!("file://{}", hmod_v1.display());
    v1.file.sha256 = sha_v1;
    v1.file.size = size_v1;
    v1.file.signature = None;
    let mut v2 = v1.clone();
    v2.version = "0.2.0".into();
    v2.file.name = "coords_hud-0.2.0.hmod".into();
    v2.file.url = format!("file://{}", hmod_v2.display());
    v2.file.sha256 = sha_v2;
    v2.file.size = size_v2;
    project.versions = vec![v2, v1];

    let p = index.project("coords_hud").unwrap();
    let v1_ref = &p.versions[1];
    let v2_ref = &p.versions[0];

    // 1. Fresh install fetches listed jar before saving the entry.
    let entry = install_version_with_jars(
        Install {
            dependencies: DependencySource::Registry,
            index: &index,
            files: &Files::LOCAL,
            project: p,
            version: v1_ref,
        },
        &home,
        |_| Ok(Some(true)),
        &|_, _| {},
        |cache_home, reqs| {
            crate::jars::prepare_with(
                cache_home,
                reqs,
                &BTreeSet::new(),
                crate::jars::Permission::Allow,
                |missing| {
                    Ok(missing
                        .iter()
                        .map(|j| (j.sha512().to_owned(), "fake://jar".into()))
                        .collect())
                },
                |_, _, _, dest| fs::write(dest, &jar_v1_bytes).map_err(|e| e.to_string()),
            )
        },
        false,
    )
    .unwrap();
    assert_eq!(entry.version, "0.1.0");
    let jar_v1_path = jar_v1.cache_path(&home.join("jars"));
    assert_eq!(fs::read(&jar_v1_path).unwrap(), jar_v1_bytes);
    let mod_v1_bytes = fs::read(home.join(&entry.file)).unwrap();

    // 2. Same-version shortcut fetches missing cached jar and aborts clearly on failure.
    fs::remove_file(&jar_v1_path).unwrap();
    let err = install_version_with_jars(
        Install {
            dependencies: DependencySource::Registry,
            index: &index,
            files: &Files::LOCAL,
            project: p,
            version: v1_ref,
        },
        &home,
        |_| Ok(Some(true)),
        &|_, _| {},
        |cache_home, reqs| {
            crate::jars::prepare_with(
                cache_home,
                reqs,
                &BTreeSet::new(),
                crate::jars::Permission::Allow,
                |_| Ok(BTreeMap::new()),
                |_, _, _, _| panic!("must not download when lookup misses"),
            )
        },
        false,
    )
    .unwrap_err();
    assert!(err.contains("orig_one"), "{err}");
    assert!(err.contains(&jar_v1_path.display().to_string()), "{err}");

    install_version_with_jars(
        Install {
            dependencies: DependencySource::Registry,
            index: &index,
            files: &Files::LOCAL,
            project: p,
            version: v1_ref,
        },
        &home,
        |_| Ok(Some(true)),
        &|_, _| {},
        |cache_home, reqs| {
            crate::jars::prepare_with(
                cache_home,
                reqs,
                &BTreeSet::new(),
                crate::jars::Permission::Allow,
                |missing| {
                    Ok(missing
                        .iter()
                        .map(|j| (j.sha512().to_owned(), "fake://jar".into()))
                        .collect())
                },
                |_, _, _, dest| fs::write(dest, &jar_v1_bytes).map_err(|e| e.to_string()),
            )
        },
        false,
    )
    .unwrap();
    assert!(jar_v1_path.is_file());

    // 3. Failed jar fetch during update aborts with jar + cache path and leaves v1 untouched.
    let jar_v2_path = jar_v2.cache_path(&home.join("jars"));
    let err = install_version_with_jars(
        Install {
            dependencies: DependencySource::Registry,
            index: &index,
            files: &Files::LOCAL,
            project: p,
            version: v2_ref,
        },
        &home,
        |_| Ok(Some(true)),
        &|_, _| {},
        |cache_home, reqs| {
            crate::jars::prepare_with(
                cache_home,
                reqs,
                &BTreeSet::new(),
                crate::jars::Permission::Allow,
                |missing| {
                    Ok(missing
                        .iter()
                        .map(|j| (j.sha512().to_owned(), "fake://jar".into()))
                        .collect())
                },
                |_, _, _, _| Err("network down".into()),
            )
        },
        false,
    )
    .unwrap_err();
    assert!(err.contains("orig_two"), "{err}");
    assert!(err.contains(&jar_v2_path.display().to_string()), "{err}");
    let after = installed::Installed::load(&home).unwrap();
    assert_eq!(after.entries.len(), 1);
    assert_eq!(after.entries[0], entry);
    assert_eq!(fs::read(home.join(&entry.file)).unwrap(), mod_v1_bytes);
    assert!(jar_v1_path.is_file());
    assert!(!jar_v2_path.exists());

    // 4. Commit guard runs after jar fetch so external locks are not held across jar downloads.
    let order = std::cell::RefCell::new(Vec::new());
    let err = install_version_with_jars_and_commit(
        Install {
            dependencies: DependencySource::Registry,
            index: &index,
            files: &Files::LOCAL,
            project: p,
            version: v2_ref,
        },
        &home,
        |_| {
            order.borrow_mut().push("guard");
            Ok(Some(true))
        },
        || {
            order.borrow_mut().push("before_publish");
            Err("pin changed during jar fetch".into())
        },
        &|_, _| {},
        |cache_home, reqs| {
            order.borrow_mut().push("prepare_jars");
            crate::jars::prepare_with(
                cache_home,
                reqs,
                &BTreeSet::new(),
                crate::jars::Permission::Allow,
                |missing| {
                    Ok(missing
                        .iter()
                        .map(|j| (j.sha512().to_owned(), "fake://jar".into()))
                        .collect())
                },
                |_, _, _, dest| fs::write(dest, &jar_v2_bytes).map_err(|e| e.to_string()),
            )
        },
        false,
    )
    .unwrap_err();
    assert_eq!(*order.borrow(), ["guard", "prepare_jars", "before_publish"]);
    assert!(err.contains("pin changed"), "{err}");
    let after = installed::Installed::load(&home).unwrap();
    assert_eq!(after.entries.len(), 1);
    assert_eq!(after.entries[0], entry);
    assert_eq!(fs::read(home.join(&entry.file)).unwrap(), mod_v1_bytes);
}
