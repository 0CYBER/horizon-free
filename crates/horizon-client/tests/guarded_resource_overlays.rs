//! Keep one game's content root live while a second game starts with RedirectionGuard.

#[cfg(windows)]
#[test]
fn guarded_resource_overlays() {
    use horizon_client_lib::mod_content;
    use horizon_mod_package::enabled::EnabledMods;
    use std::{fs, path::Path, process::Command};
    use windows_sys::Win32::System::Threading::{
        ProcessRedirectionTrustPolicy, SetProcessMitigationPolicy,
    };

    const FILE: &str = "assets/test/example";
    const PARENT_ROOT: &str = "HORIZON_TEST_PARENT_ROOT";
    let inventory = EnabledMods::new([("code_only".into(), mod_api::Side::Both)]);
    let build = |dir: &Path| {
        mod_content::resource_root(
            &dir.join("base"),
            Path::new(""),
            &[],
            &dir.join("cache"),
            &inventory,
        )
        .unwrap()
    };
    let Some(parent) = std::env::var_os(PARENT_ROOT) else {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path().join("base");
        fs::create_dir_all(base.join("assets/test")).unwrap();
        fs::write(base.join("horizon-resources.json"), b"{}").unwrap();
        fs::write(base.join(FILE), b"original").unwrap();
        let root = build(scratch.path());
        let _hold = mod_content::retain_root(&root);
        assert!(
            Command::new(std::env::current_exe().unwrap())
                .arg("--nocapture")
                .current_dir(scratch.path())
                .env(PARENT_ROOT, &root)
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(fs::read(root.join(FILE)).unwrap(), b"original");
        assert_eq!(build(scratch.path()), root);
        assert_eq!(fs::read(base.join(FILE)).unwrap(), b"original");
        return;
    };

    let parent = Path::new(&parent);
    let dir = std::env::current_dir().unwrap();
    let strict = std::env::var_os("HORIZON_TEST_REQUIRE_448").is_some();
    let enforce = 1u32;
    // SAFETY: the policy takes a DWORD of flags, valid for the duration of this call.
    let ok = unsafe {
        SetProcessMitigationPolicy(
            ProcessRedirectionTrustPolicy,
            (&raw const enforce).cast(),
            size_of_val(&enforce),
        )
    };
    if ok == 0 && !strict {
        assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(87));
        eprintln!("Windows does not support RedirectionGuard");
        return;
    }
    assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
    let read = fs::read(parent.join(FILE));
    if read.is_ok() && !strict {
        eprintln!("Windows trusts this junction. Run as a standard user to exercise error 448.");
        return;
    }
    assert_eq!(read.unwrap_err().raw_os_error(), Some(448));
    eprintln!("RedirectionGuard refused the active root (os error 448)");
    // The same junction supplied as an input is outside the cache builder's control.
    let source = parent.join("assets");
    let err =
        mod_content::resource_root(&source, Path::new(""), &[], &dir.join("cache"), &inventory)
            .unwrap_err();
    assert!(err.to_string().contains(&*source.to_string_lossy()));

    let root = build(&dir);
    assert_ne!(root, parent);
    assert_eq!(fs::read(root.join(FILE)).unwrap(), b"original");
    assert_eq!(build(&dir), root);
    assert_eq!(
        fs::read(parent.join(FILE)).unwrap_err().raw_os_error(),
        Some(448)
    );
    fs::remove_dir_all(root).unwrap();
}
