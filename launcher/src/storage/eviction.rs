//! Automatic cleanup uses the same capability-bounded inventory as explicit Clear.
use super::*;
use crate::backend;
use std::sync::Mutex;
use std::time::SystemTime;
static TOAST: Mutex<Option<String>> = Mutex::new(None);
pub fn take_toast() -> Option<String> {
    TOAST.lock().unwrap_or_else(|e| e.into_inner()).take()
}
fn announce(report: &Report) {
    if let Some(message) = freed_message(report) {
        *TOAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
    }
}

impl Storage {
    /// Run inside the existing build lease, never briefly releasing its exclusion.
    /// Only stamps shared build caches directly so build completion returns promptly
    /// without walking or evicting across profiles. The moved Cargo home is stamped
    /// too when this build used it, so a later cleanup can free it unless a build of
    /// another build folder still holds it.
    pub(crate) fn after_build(cache: &Cache) -> Result<(), Error> {
        let root = backend::build_dir().canonicalize()?;
        let storage = Self {
            directory: Dir::open_ambient_dir(&root, cap_std::ambient_authority())?,
            root,
            lease: cache.share()?,
            moved_cargo: crate::rust_toolchain::moved_cargo_home(),
        };
        storage.stamp_build()
    }

    /// Stamp shared build caches directly under `self.root` without walking inventory or profiles.
    pub(super) fn stamp_build(&self) -> Result<(), Error> {
        let build_root = inventory::Root::open(&self.root)?;
        let Some(root_dir) = &build_root.directory else {
            return Ok(());
        };
        let stamp_dir = |relative: &Path| -> Result<(), Error> {
            let mut path = self.root.clone();
            let mut directory = root_dir.try_clone()?;
            for component in relative.components() {
                let std::path::Component::Normal(part) = component else {
                    return Err(Error::Unsafe(relative.to_owned()));
                };
                path.push(part);
                match fs::symlink_metadata(&path) {
                    Ok(meta) if linked(&meta) => return Err(Error::Unsafe(path)),
                    Ok(meta) if meta.is_dir() => {
                        directory = directory.open_dir_nofollow(part)?;
                    }
                    Ok(_) => return Ok(()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(error) => return Err(error.into()),
                }
            }
            use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
            let mut options = cap_std::fs::OpenOptions::new();
            options
                .write(true)
                .create(true)
                .truncate(true)
                .follow(FollowSymlinks::No);
            directory.open_with(".last-used", &options)?;
            Ok(())
        };

        stamp_dir(Path::new("cargo"))?;
        stamp_dir(Path::new("tmp"))?;

        let rust_dir = self.root.join("rust");
        if checked(&rust_dir, true)?.is_some() {
            for child in fs::read_dir(&rust_dir)? {
                let child = child?;
                let name = child.file_name();
                if inventory::usage_stamp(Path::new(&name))
                    || !name
                        .to_string_lossy()
                        .starts_with(crate::rust_toolchain::VERSION)
                {
                    continue;
                }
                stamp_dir(&Path::new("rust").join(name))?;
            }
        }
        // The Cargo home kept outside the build folder, when this build used it.
        if let Some(home) = &self.moved_cargo {
            if home.is_dir() && crate::rust_toolchain::cargo_home() == *home {
                mark_used(home)?;
            }
        }
        Ok(())
    }

    pub fn evict(&self) -> Result<Report, Error> {
        let report = self.evict_inventory(SystemTime::now())?;
        announce(&report);
        Ok(report)
    }
}

fn finish_background_cleanup(result: Result<Report, Error>, mut warn: impl FnMut(&str)) {
    match result {
        Ok(report) => {
            for kept in report.rows.iter().flat_map(|row| &row.kept) {
                warn(&format!("{} ({} bytes)", kept.reason, kept.bytes));
            }
        }
        Err(error) => warn(&crate::native_mods::cache_error(error)),
    }
}

/// A lifecycle trigger is best effort, never a retry of a busy unit.
/// Storage::open acquires the exclusive build lock before inventory: concurrent
/// triggers cannot both measure and free the same unit.
pub fn request_cleanup() {
    #[cfg(not(test))]
    std::thread::spawn(|| {
        finish_background_cleanup(cleanup(), |message| eprintln!("{message}"));
    });
}

/// After a build, inside its lease: stamp shared build caches directly and warn if stamping fails.
pub(crate) fn after_build_logged(cache: &Cache, warn: impl Fn(&str)) {
    if let Err(error) = Storage::after_build(cache) {
        warn(&crate::native_mods::cache_error(error));
    }
}

/// A minute after the launcher starts, once: the launch-time trigger, off the UI thread.
pub fn cleanup_after_start() {
    #[cfg(not(test))]
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(60));
        // Busy is a refusal, not a retry loop. Keep the held build untouched.
        finish_background_cleanup(cleanup(), |message| eprintln!("{message}"));
    });
}

pub fn cleanup() -> Result<Report, Error> {
    Storage::open()?.evict()
}

pub fn freed_message(report: &Report) -> Option<String> {
    // The report's totals count a unit listed under two rows once; the rows' sum would not.
    let bytes = report.total_bytes.saturating_sub(report.remaining_bytes);
    (bytes > 0).then(|| {
        crate::i18n::trf(
            "Freed {size} of old caches",
            &[("size", &super::format_bytes(bytes))],
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #19481: a `.trash-*` freed through two rows is announced once.
    #[test]
    fn freed_space_counts_a_unit_in_two_rows_once() {
        let row = |category| Row {
            category,
            bytes: 300_000_000,
            freed_bytes: 300_000_000,
            remaining_bytes: 0,
            kept: Vec::new(),
        };
        let report = Report {
            rows: vec![row(Category::PrebuiltGames), row(Category::OtherCaches)],
            total_bytes: 300_000_000,
            remaining_bytes: 0,
        };
        let message = freed_message(&report).unwrap();
        assert!(message.contains(&format_bytes(300_000_000)), "{message}");
        assert!(!message.contains(&format_bytes(600_000_000)), "{message}");
        let nothing = Report {
            rows: Vec::new(),
            total_bytes: 300_000_000,
            remaining_bytes: 300_000_000,
        };
        assert_eq!(freed_message(&nothing), None);
    }

    #[test]
    fn after_build_stamps_caches_without_evicting_and_cleanup_evicts() {
        if std::env::var_os("HORIZON_TEST_AFTER_BUILD_STAMP_ONLY").is_none() {
            let root = tempfile::tempdir().unwrap();
            assert!(std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "storage::eviction::tests::after_build_stamps_caches_without_evicting_and_cleanup_evicts",
                ])
                .env("HORIZON_TEST_AFTER_BUILD_STAMP_ONLY", "1")
                .env("HORIZON_LAUNCHER_HOME", root.path().join("launcher"))
                .env("HORIZON_HOME", root.path().join("game"))
                .env(
                    "HORIZON_LAUNCHER_LOCATION_FILE",
                    root.path().join("location.json"),
                )
                .status()
                .unwrap()
                .success());
            return;
        }

        let build_dir = backend::build_dir();
        let seed = |rel: &str| {
            let path = build_dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, vec![7u8; 8192]).unwrap();
            path
        };
        let current_rust = format!("rust/{}-host", crate::rust_toolchain::VERSION);
        let cargo_payload = seed("cargo/payload");
        let tmp_payload = seed("tmp/payload");
        let rust_current_payload = seed(&format!("{current_rust}/payload"));
        let rust_old_payload = seed("rust/0.0.0-old/payload");

        let expired = SystemTime::now() - std::time::Duration::from_secs(30 * 86400);
        let stamp = fs::File::create(build_dir.join("rust/0.0.0-old/.last-used")).unwrap();
        stamp.set_modified(expired).unwrap();

        let cache = Cache::acquire(&build_dir).unwrap();
        let _ = take_toast();
        inventory::reset_entries_calls();

        Storage::after_build(&cache).unwrap();

        assert_eq!(inventory::entries_calls(), 0);
        assert!(build_dir.join("cargo/.last-used").is_file());
        assert!(build_dir.join("tmp/.last-used").is_file());
        assert!(build_dir.join(&current_rust).join(".last-used").is_file());
        assert!(rust_old_payload.exists());
        assert_eq!(take_toast(), None);
        assert!(matches!(cleanup(), Err(Error::Busy)));

        drop(cache);

        let report = cleanup().unwrap();
        assert!(report.total_bytes > report.remaining_bytes);
        assert!(!rust_old_payload.exists());
        assert!(cargo_payload.exists());
        assert!(tmp_payload.exists());
        assert!(rust_current_payload.exists());
        assert!(take_toast().is_some());
    }

    #[test]
    fn background_cleanup_reports_kept_units_and_errors() {
        let mut warnings = Vec::new();
        let report = Report {
            rows: vec![Row {
                category: Category::OtherCaches,
                bytes: 4096,
                freed_bytes: 0,
                remaining_bytes: 4096,
                kept: vec![inventory::Kept {
                    bytes: 4096,
                    reason: "In use".into(),
                }],
            }],
            total_bytes: 4096,
            remaining_bytes: 4096,
        };
        finish_background_cleanup(Ok(report), |message| warnings.push(message.to_owned()));
        assert_eq!(warnings, vec!["In use (4096 bytes)"]);

        warnings.clear();
        finish_background_cleanup(Err(Error::Busy), |message| {
            warnings.push(message.to_owned())
        });
        assert_eq!(warnings, vec![crate::native_mods::cache_error(Error::Busy)]);
    }

    #[test]
    fn stamp_build_refuses_symlinks_without_inventory() {
        let home = crate::storage::tests::Home::new();
        let outside = crate::storage::tests::Home::new();
        crate::storage::tests::link_dir(&outside.0, &home.0.join("cargo"));
        let storage = Storage::at(&home.0).unwrap();
        inventory::reset_entries_calls();
        assert!(matches!(storage.stamp_build(), Err(Error::Unsafe(_))));
        assert_eq!(inventory::entries_calls(), 0);
        assert!(!outside.0.join(".last-used").exists());
    }
}
