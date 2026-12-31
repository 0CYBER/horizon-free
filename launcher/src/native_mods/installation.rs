//! Publish native installations before exposing their completion marker.
use super::*;
use std::io;
use std::time::Duration;

/// How long publishing a build waits in all for a program that holds a file of it. A scanner can
/// hold a native build's libraries for well over half a minute after they are written (#27069).
const HELD_FOR: Duration = Duration::from_secs(180);

#[allow(clippy::too_many_arguments)]
pub(super) fn install(
    base: &str,
    version: &str,
    target: Target,
    binary: &Path,
    libraries: &[PathBuf],
    about: &serde_json::Value,
    mods: &[Bundle],
    progress: &dyn Fn(Step),
) -> Result<(), String> {
    let _publication = crate::run_leases::installation().map_err(cache_error)?;
    let from = backend::version_dir(base);
    // Its own staging folder, as a release install's: two builds of the version never share one.
    let dir = target.directory(version);
    let root = dir.parent().ok_or("no versions folder")?;
    let staging = backend::installation::staging(root, version)?;
    let partial = staging.path().join("build");
    fs::create_dir_all(&partial).map_err(|e| e.to_string())?;
    // The base whole: an install of the same tag meanwhile waits for the copy.
    let copying = backend::version_lock(base, false)?;
    copy_base(&from, &partial, target, target == Target::Client)?;
    drop(copying);
    let installed = partial.join(target.binary());
    fs::copy(binary, &installed).map_err(|e| format!("The built game: {e}"))?;
    // The prebuilt game's libraries load from beside the executable.
    for library in libraries {
        let name = library.file_name().ok_or("invalid library path")?;
        fs::copy(library, partial.join(name)).map_err(|e| format!("{}: {e}", library.display()))?;
    }
    let mut about = about.clone();
    about["libraries"] =
        serde_json::to_value(library_record::collect(libraries)?).map_err(|e| e.to_string())?;
    fs::write(partial.join("native-mods.json"), about.to_string()).map_err(|e| e.to_string())?;
    for bundle in mods {
        package::copy(
            bundle,
            &partial
                .join(horizon_platform::mod_package::mod_list::NATIVE_DIR)
                .join(&bundle.manifest.id),
        )?;
    }
    check_cancelled()?;
    let _replacing = backend::installation::version_lock_in(root, version, true)?;
    check_cancelled()?;
    replace(
        staging,
        &partial,
        &dir,
        |attempt| publish(attempt, &dir, progress),
        || {
            check_cancelled()?;
            crate::run_leases::publish(&dir).map_err(cache_error)?;
            check_cancelled()?;
            fs::write(dir.join(".installed"), "").map_err(|e| e.to_string())
        },
    )?;
    if target == Target::Client {
        backend::version_files_changed();
    }
    Ok(())
}

/// Keep the old installation whole through retries and until both the lease and marker exist.
/// Only undo a move we made; on a failed rollback the staging sweep protects `replaced`.
fn replace(
    staging: backend::installation::Staging,
    partial: &Path,
    dir: &Path,
    move_in: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> Result<(), String>,
    complete: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let aside = staging.path().join(backend::installation::REPLACED);
    let mut saved = false;
    let moved = move_in(&mut || {
        if !saved {
            match fs::rename(dir, &aside) {
                Ok(()) => saved = true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        fs::rename(partial, dir)
    });
    let result = moved.and_then(|()| {
        complete().inspect_err(|_| {
            // Move the unmarked build out whole, just as we moved the old one.
            let _ = fs::rename(dir, partial);
        })
    });
    if let Err(error) = result {
        if saved && fs::rename(&aside, dir).is_err() {
            let kept = staging.keep().join(backend::installation::REPLACED);
            return Err(format!(
                "{error} (the old version is in {})",
                kept.display()
            ));
        }
        return Err(error);
    }
    Ok(())
}

/// Retries the move into `dir`. Windows refuses to rename a folder
/// while another program, usually an antivirus scanning the new libraries, has a file in it open:
/// that is waited out for up to [`HELD_FOR`], told as [`Step::Held`], and the player can stop it.
fn publish(
    attempt: &mut dyn FnMut() -> io::Result<()>,
    dir: &Path,
    progress: &dyn Fn(Step),
) -> Result<(), String> {
    let mut told = false;
    let moved = while_held(HELD_FOR, held, attempt, |pause| {
        if !std::mem::replace(&mut told, true) {
            progress(Step::Held);
            // Only a note: a log that can't be written doesn't end the wait.
            let _ = append_log(&Step::Held.label());
        }
        check_cancelled()?;
        std::thread::sleep(pause);
        check_cancelled()
    });
    let folder = dir.display().to_string();
    match moved {
        Ok(()) => Ok(()),
        Err(Refused::Stopped(why)) => Err(why),
        Err(Refused::Held(error)) => Err(trf(
            "Could not move the new build into {folder}: another program kept a file in it open for {seconds} s. This is usually an antivirus scanning the new game files. Build again once the scan is done, or exclude the Horizon launcher's folder from the scan. ({error})",
            &[
                ("folder", &folder),
                ("seconds", &HELD_FOR.as_secs().to_string()),
                ("error", &error.to_string()),
            ],
        )),
        Err(Refused::Failed(error)) => Err(trf(
            "Could not move the build to {path}: {error}",
            &[("path", &folder), ("error", &error.to_string())],
        )),
    }
}

/// Whether Windows refused a file operation because another program has the file open: access
/// denied (OS error 5) or a sharing violation (32). Elsewhere a refusal is never a held file.
fn held(error: &io::Error) -> bool {
    cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32))
}

/// Why [`while_held`] gave up.
#[derive(Debug)]
enum Refused {
    /// Still `held` once the time was spent: the last refusal.
    Held(io::Error),
    /// Any other error, returned at once.
    Failed(io::Error),
    /// `pause` stopped waiting (the build was cancelled): its error.
    Stopped(String),
}

/// `attempt`, made again while it fails with an error that is `held`: first after 100 ms, each
/// wait twice the last up to 2 s, until `limit` is spent: by the clock, tries included, or by the
/// waits asked of `pause` (which waits each time and can end the waiting with an error).
fn while_held(
    limit: Duration,
    held: impl Fn(&io::Error) -> bool,
    mut attempt: impl FnMut() -> io::Result<()>,
    mut pause: impl FnMut(Duration) -> Result<(), String>,
) -> Result<(), Refused> {
    let started = std::time::Instant::now();
    let mut waited = Duration::ZERO;
    let mut next = Duration::from_millis(100);
    loop {
        match attempt() {
            Ok(()) => return Ok(()),
            Err(error) if !held(&error) => return Err(Refused::Failed(error)),
            Err(error) => {
                let spent = waited.max(started.elapsed());
                if spent >= limit {
                    return Err(Refused::Held(error));
                }
                let wait = next.min(limit - spent);
                pause(wait).map_err(Refused::Stopped)?;
                waited += wait;
                next = (next * 2).min(Duration::from_secs(2));
            }
        }
    }
}

/// A scanner can hold a newly installed or copied fixture just as it can a real build.
#[cfg(test)]
pub(crate) fn move_fresh_folder(from: &Path, to: &Path) {
    while_held(
        HELD_FOR,
        held,
        || fs::rename(from, to),
        |pause| {
            std::thread::sleep(pause);
            Ok(())
        },
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test stand-in for a refusal Windows gives while a file is held.
    fn busy(error: &io::Error) -> bool {
        error.kind() == io::ErrorKind::PermissionDenied
    }

    fn previous(root: &Path) -> (backend::installation::Staging, PathBuf, PathBuf) {
        let dir = root.join("native-test");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(".installed"), "").unwrap();
        fs::write(dir.join("game"), "working").unwrap();
        let staging = backend::installation::staging(root, "native-test").unwrap();
        let partial = staging.path().join("build");
        (staging, partial, dir)
    }

    #[test]
    fn cancelled_retry_restores_complete_native_build() {
        let root = tempfile::tempdir().unwrap();
        let (staging, partial, dir) = previous(root.path());
        // Missing staged folder forces a real rename error after the old one moved aside.
        let error = replace(
            staging,
            &partial,
            &dir,
            |attempt| {
                let result = while_held(
                    HELD_FOR,
                    |e| e.kind() == io::ErrorKind::NotFound,
                    attempt,
                    |_| {
                        assert!(!dir.exists());
                        Err(CANCELLED.into())
                    },
                );
                let Err(Refused::Stopped(reason)) = result else {
                    panic!("expected an interrupted retry: {result:?}");
                };
                Err(reason)
            },
            || panic!("never moved in"),
        )
        .unwrap_err();
        assert_eq!(error, CANCELLED);
        assert!(dir.join(".installed").is_file());
        assert_eq!(fs::read(dir.join("game")).unwrap(), b"working");
    }

    #[test]
    fn failed_marker_restores_complete_native_build() {
        let root = tempfile::tempdir().unwrap();
        let (staging, partial, dir) = previous(root.path());
        fs::create_dir_all(partial.join(".installed")).unwrap();
        fs::write(partial.join("game"), "replacement").unwrap();
        replace(
            staging,
            &partial,
            &dir,
            |attempt| attempt().map_err(|e| e.to_string()),
            || {
                assert_eq!(fs::read(dir.join("game")).unwrap(), b"replacement");
                fs::write(dir.join(".installed"), "").map_err(|e| e.to_string())
            },
        )
        .unwrap_err();
        assert!(dir.join(".installed").is_file());
        assert_eq!(fs::read(dir.join("game")).unwrap(), b"working");
    }

    #[test]
    fn failed_rollback_keeps_and_names_complete_native_build() {
        let root = tempfile::tempdir().unwrap();
        let (staging, partial, dir) = previous(root.path());
        let kept = staging.path().join(backend::installation::REPLACED);
        fs::create_dir(&partial).unwrap();
        fs::write(partial.join("game"), "replacement").unwrap();
        let error = replace(
            staging,
            &partial,
            &dir,
            |attempt| attempt().map_err(|e| e.to_string()),
            || {
                // A folder with a file in it: Windows lets a rename replace a plain file.
                fs::create_dir(&partial).unwrap();
                fs::write(partial.join("blocked"), "").unwrap();
                Err("publication failed".into())
            },
        )
        .unwrap_err();
        assert!(error.contains(&kept.display().to_string()), "{error}");
        let _next = backend::installation::staging(root.path(), "native-test").unwrap();
        assert!(kept.join(".installed").is_file());
        assert_eq!(fs::read(kept.join("game")).unwrap(), b"working");
    }

    /// A folder held for a while (here 5 refusals) is moved once it is let go, after short waits.
    #[test]
    fn a_held_folder_is_moved_once_it_is_let_go() {
        let mut tries = 0;
        let mut pauses = Vec::new();
        let moved = while_held(
            Duration::from_secs(180),
            busy,
            || {
                tries += 1;
                match tries {
                    ..=5 => Err(io::ErrorKind::PermissionDenied.into()),
                    _ => Ok(()),
                }
            },
            |wait| {
                pauses.push(wait.as_millis());
                Ok(())
            },
        );
        assert!(moved.is_ok(), "{moved:?}");
        assert_eq!(tries, 6);
        assert_eq!(pauses, [100, 200, 400, 800, 1600]);
    }

    /// A file held past the limit ends with the refusal, after waits adding up to the limit.
    #[test]
    fn a_folder_held_too_long_gives_up_with_the_refusal() {
        let mut waited = Duration::ZERO;
        let moved = while_held(
            Duration::from_secs(10),
            busy,
            || Err(io::ErrorKind::PermissionDenied.into()),
            |wait| {
                waited += wait;
                Ok(())
            },
        );
        assert!(
            matches!(&moved, Err(Refused::Held(e)) if e.kind() == io::ErrorKind::PermissionDenied),
            "{moved:?}"
        );
        assert_eq!(waited, Duration::from_secs(10));
    }

    /// On Windows, the refusal of a folder whose library another program holds open is waited
    /// out, and the folder is moved once it lets go.
    #[cfg(windows)]
    #[test]
    fn a_build_held_for_a_moment_is_still_moved() {
        let root = std::env::temp_dir().join(format!("hz-held-publish-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (partial, dir) = (root.join("build"), root.join("version"));
        fs::create_dir_all(&partial).unwrap();
        fs::write(partial.join("horizon_mod_host.dll"), b"library").unwrap();
        let scan = fs::File::open(partial.join("horizon_mod_host.dll")).unwrap();
        assert_eq!(
            fs::rename(&partial, &dir).unwrap_err().raw_os_error(),
            Some(5)
        );
        let scanner = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            drop(scan);
        });
        let mut waits = 0;
        let moved = while_held(
            HELD_FOR,
            held,
            || fs::rename(&partial, &dir),
            |pause| {
                waits += 1;
                std::thread::sleep(pause);
                Ok(())
            },
        );
        scanner.join().unwrap();
        assert!(moved.is_ok(), "{moved:?}");
        assert!(waits > 0);
        assert_eq!(
            fs::read(dir.join("horizon_mod_host.dll")).unwrap(),
            b"library"
        );
        assert!(!partial.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    /// Time spent in the tries counts toward the limit too, not only the waits.
    #[test]
    fn slow_tries_count_toward_the_limit() {
        let mut tries = 0;
        let moved = while_held(
            Duration::from_millis(500),
            busy,
            || {
                tries += 1;
                std::thread::sleep(Duration::from_millis(300));
                Err(io::ErrorKind::PermissionDenied.into())
            },
            |_| Ok(()),
        );
        assert!(matches!(moved, Err(Refused::Held(_))), "{moved:?}");
        assert_eq!(tries, 2, "the second try ends past the limit");
    }

    /// Only a held file is waited for; a cancel ends the waiting at once.
    #[test]
    fn other_errors_and_a_cancel_end_at_once() {
        let mut tries = 0;
        let missing = while_held(
            Duration::from_secs(180),
            busy,
            || {
                tries += 1;
                Err(io::ErrorKind::NotFound.into())
            },
            |_| Ok(()),
        );
        assert!(matches!(missing, Err(Refused::Failed(_))), "{missing:?}");
        assert_eq!(tries, 1);
        let cancelled = while_held(
            Duration::from_secs(180),
            busy,
            || Err(io::ErrorKind::PermissionDenied.into()),
            |_| Err(CANCELLED.to_string()),
        );
        assert!(
            matches!(&cancelled, Err(Refused::Stopped(why)) if why == CANCELLED),
            "{cancelled:?}"
        );
    }
}
