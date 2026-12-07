mod kept_sdk;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str) -> Self {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/bounded-{name}-{}",
            std::process::id()
        ));
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn run(&self, args: &[&str]) -> String {
        self.run_launcher(args, "horizon-launcher")
    }
    fn run_launcher(&self, args: &[&str], launcher: &str) -> String {
        let mut child = Command::new(env!("CARGO_BIN_EXE_cargo-horizon-mod"))
            .args(args)
            .env("HORIZON_LAUNCHER", launcher)
            .env("HORIZON_SDK_BASE", self.0.join("no-sdk"))
            .env(kept_sdk::trusted_key().0, kept_sdk::trusted_key().1)
            .env("HORIZON_HOME", self.0.join("home"))
            .current_dir(&self.0)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if start.elapsed() > Duration::from_secs(10) {
                child.kill().unwrap();
                panic!("command hung: {args:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success());
        String::from_utf8(output.stderr).unwrap()
    }
    fn manifest(&self) {
        fs::write(self.0.join("horizon-mod.toml"), format!("id='example'\nname='Test'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n", "a".repeat(40), "b".repeat(40))).unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn large(path: &Path, limit: u64) {
    fs::File::create(path).unwrap().set_len(limit + 1).unwrap();
}
const COMMANDS: &[&[&str]] = &[&["internals", "add", "lower::run"], &["internals", "sync"]];
#[test]
#[ignore = "daily"]
fn bounded_manifest_commands() {
    let f = Fixture::new("manifest");
    let path = f.0.join("horizon-mod.toml");
    let limit = horizon_mod_package::manifest::MAX_MANIFEST;
    large(&path, limit);
    for args in COMMANDS {
        let error = f.run(args);
        assert!(
            error.contains("horizon-mod.toml") && error.contains(&limit.to_string()),
            "{error}"
        );
        assert_eq!(fs::metadata(&path).unwrap().len(), limit + 1);
    }
}
#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn bounded_special_manifests() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new("special");
    let path = f.0.join("horizon-mod.toml");
    symlink("/dev/zero", &path).unwrap();
    for args in COMMANDS {
        assert!(f.run(args).contains("not a regular file"));
    }
    fs::remove_file(&path).unwrap();
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    for args in COMMANDS {
        assert!(f.run(args).contains("not a regular file"));
    }
}
#[test]
#[ignore = "daily"]
fn bounded_catalog_commands() {
    // Since `inject` went (#19625) only `internals add` reads a catalog before anything else runs:
    // the pinned build's internals.json (`internals sync` asks the launcher first).
    let f = Fixture::new("internals");
    f.manifest();
    let entry = f.0.join(".horizon/cache").join("a".repeat(40));
    fs::create_dir_all(&entry).unwrap();
    let path = kept_sdk::keep_index(&entry, &"a".repeat(40)).join("internals.json");
    large(&path, 256 << 20);
    let before = fs::read(f.0.join("horizon-mod.toml")).unwrap();
    let error = f.run(COMMANDS[0]);
    assert!(
        error.contains("internals.json") && error.contains("268435456"),
        "{error}"
    );
    assert_eq!(fs::metadata(&path).unwrap().len(), (256 << 20) + 1);
    assert_eq!(fs::read(f.0.join("horizon-mod.toml")).unwrap(), before);
}

/// `update` reads the old pin's catalog before it repins: an oversized one is refused, and the
/// manifest stays as it was.
#[test]
#[ignore = "daily"]
fn bounded_update_old_catalog() {
    let f = Fixture::new("update");
    f.manifest();
    let manifest = f.0.join("horizon-mod.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    let listed = "internals = [{path='lower::run',hash='stale'}]\n[native]";
    fs::write(&manifest, text.replace("[native]", listed)).unwrap();
    let entry = f.0.join(".horizon/cache").join("a".repeat(40));
    fs::create_dir_all(&entry).unwrap();
    let path = kept_sdk::keep_index(&entry, &"a".repeat(40)).join("internals.json");
    large(&path, 256 << 20);
    let before = fs::read(&manifest).unwrap();
    let newer = "c".repeat(40);
    let error = f.run(&["update", "--horizon", &newer]);
    assert!(
        error.contains("internals.json") && error.contains("268435456"),
        "{error}"
    );
    assert_eq!(fs::metadata(&path).unwrap().len(), (256 << 20) + 1);
    assert_eq!(fs::read(&manifest).unwrap(), before);
}

#[cfg(unix)]
#[test]
#[ignore = "daily"]
fn bounded_discovery_reread() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new("discovery");
    f.manifest();
    let launcher = f.0.join("launcher");
    fs::write(
        &launcher,
        "#!/bin/sh\ntruncate -s 33554433 horizon-mod.toml\necho '[]'\n",
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    let error = f.run_launcher(COMMANDS[1], launcher.to_str().unwrap());
    assert!(
        error.contains("horizon-mod.toml") && error.contains("33554432"),
        "{error}"
    );
    assert_eq!(
        fs::metadata(f.0.join("horizon-mod.toml")).unwrap().len(),
        33554433
    );
}
