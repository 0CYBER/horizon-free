//! Signed release list snapshots and pinned source/tool archive fetching.
use super::*;

/// The signed lists one native operation (a build, a route or update check, an internals sync)
/// reads from start to end: taken once at its start through the refreshing path. A failed read
/// is kept as it is: a build whose every piece is kept needs no list.
pub(super) type Lists = Result<crate::dist::Snapshot, String>;

thread_local! {
    static LISTS: std::cell::RefCell<Option<std::rc::Rc<Lists>>> =
        const { std::cell::RefCell::new(None) };
}

/// Holds the [`Lists`] of the operation running on this thread until it is dropped. An operation
/// inside another reads the outer one's.
pub struct Operation(bool);

impl Operation {
    /// Refreshes the lists, unless an outer operation on this thread already holds them: an
    /// operation started under the build lease or turn reads, never fetches.
    pub fn start() -> Self {
        Self::starting(crate::backend::release_list)
    }

    pub(super) fn starting(read: impl FnOnce() -> Lists) -> Self {
        match LISTS.with(|held| held.borrow().is_some()) {
            true => Self(false),
            false => Self::with(read()),
        }
    }

    pub(super) fn with(lists: Lists) -> Self {
        Self(LISTS.with(|held| {
            let mut held = held.borrow_mut();
            let outer = held.is_none();
            if outer {
                *held = Some(std::rc::Rc::new(lists));
            }
            outer
        }))
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        if self.0 {
            LISTS.with(|held| *held.borrow_mut() = None);
        }
    }
}

/// This thread's operation's lists; outside one, the records as they are now.
pub(super) fn lists() -> std::rc::Rc<Lists> {
    LISTS
        .with(|held| held.borrow().clone())
        .unwrap_or_else(|| std::rc::Rc::new(crate::dist::snapshot()))
}

/// `read` on [`lists`]'s snapshot, or why there is none.
pub(super) fn listed<T>(
    read: impl FnOnce(&crate::dist::Snapshot) -> Result<T, String>,
) -> Result<T, String> {
    read(lists().as_ref().as_ref().map_err(String::clone)?)
}

/// When the source `key` (`horizon-mixins@<rev>`) was committed (ISO 8601, so it sorts), as the
/// current releases list pins it: a source no list pins is refused.
pub(super) fn committed(key: &str) -> Result<String, String> {
    listed(|snapshot| Ok(pinned_object(snapshot, key)?.date.clone()))
}

/// The source `key` the releases list pins (`horizon@<commit>`, `horizon-mixins@<rev>`).
pub(super) fn pinned_object<'a>(
    snapshot: &'a crate::dist::Snapshot,
    key: &str,
) -> Result<&'a horizon_release_sign::dist::Object, String> {
    snapshot.releases()?.objects.get(key).ok_or_else(|| {
        trf(
            "{key} is a source Horizon's releases list doesn't pin, so it isn't used until a \
             list does.",
            &[("key", key)],
        )
    })
}

/// horizon-mixins at commit `rev`, built once with the launcher's cargo (`cargo install --locked`)
/// from the source the releases list pins; `progress` hears [`Step::Tool`] only when it is built.
pub(super) fn tool(
    rust: &Toolchain,
    rev: &str,
    progress: &impl Fn(Step),
) -> Result<PathBuf, String> {
    let dir = root().join("tools").join(&rev[..12]);
    let bin = dir
        .join("bin")
        .join(format!("horizon-mixins{}", std::env::consts::EXE_SUFFIX));
    let key = format!("horizon-mixins@{rev}");
    let pin = listed(|snapshot| Ok(pinned_object(snapshot, &key)?.sha256.clone()))?;
    if !bin.is_file() || !made_under(&dir, &pin) {
        progress(Step::Tool);
        let _ = fs::remove_file(dir.join(PIN));
        let partial = dir.join(".source");
        let top = unpack_object_until(
            &format!("horizon-mixins@{rev}"),
            &partial,
            256 << 20,
            &|| Ok(()),
        )?;
        let mut cmd = rust.command(&rust.cargo());
        rust_toolchain::low_priority(&mut cmd);
        rust.configure_cargo(&mut cmd);
        cmd.args(["install", "--locked", "--path"])
            .arg(top.join("crates/horizon-mixins-cli"))
            .arg("--root")
            .arg(&dir);
        let built = run(cmd, "Building horizon-mixins", |_| {});
        let _ = fs::remove_dir_all(&partial);
        built?;
        fs::write(dir.join(PIN), &pin).map_err(|e| e.to_string())?;
    }
    crate::storage::mark_used(&dir).map_err(cache_error)?;
    Ok(bin)
}

/// The current list's digest of the Horizon source at `revision`.
pub(super) fn source_pin(revision: &str) -> Result<String, String> {
    listed(|snapshot| {
        Ok(pinned_object(snapshot, &format!("horizon@{revision}"))?
            .sha256
            .clone())
    })
}

/// The file in a cache folder naming the list's digest of what the folder was made from.
pub(super) const PIN: &str = ".pin";

/// The pin recorded in a source folder unpacked from a developer install's own snapshot.
pub(super) const DEVELOPER_PIN: &str = "developer-source";

/// Whether the cache folder `dir` was made from what the current list pins at `pin`: one made
/// before the lists, or under another pin, is made again, never reused.
pub(super) fn made_under(dir: &Path, pin: &str) -> bool {
    fs::read_to_string(dir.join(PIN)).is_ok_and(|made| made == pin)
}

/// External mixins traverse ordinary module declarations, not generated OUT_DIR includes.
/// Prepare their input separately so neither the downloaded source nor a cached snapshot changes.
pub(super) fn prepare_mixins_source(source: &Path, prepared: &Path) -> Result<(), String> {
    // sync removes old files, not their directories. A leftover area directory without its
    // marker would make module discovery refuse the next revision after an interrupted build.
    if prepared.exists() {
        fs::remove_dir_all(prepared).map_err(|e| format!("{}: {e}", prepared.display()))?;
    }
    let result = sync(source, prepared)
        .and_then(|()| horizon_platform::mod_build::api_gen::materialize_game_modules(prepared));
    if result.is_err() {
        let _ = fs::remove_dir_all(prepared);
    }
    result
}

/// `horizon-mixins apply`: the mods in `mods` applied to `source`, into `out`. It runs
/// `cargo metadata`, so it gets the launcher's toolchain like a build does: on a computer with no
/// Rust of its own, a plain command found no cargo (E_METADATA).
pub(super) fn apply(
    rust: &Toolchain,
    tool: &Path,
    source: &Path,
    mods: &Path,
    out: &Path,
) -> Command {
    let mut cmd = rust.command(tool);
    cmd.arg("apply").arg("--workspace").arg(source);
    cmd.arg("--mods").arg(mods).arg("--out").arg(out);
    cmd
}

/// The launcher's cargo running `subcommand` on the workspace `dir`, at low priority, with only
/// the workspace's own Cargo configuration ([`compile`]).
pub(super) fn cargo(rust: &Toolchain, dir: &Path, subcommand: &str) -> Command {
    let mut cmd = rust.command(&rust.cargo());
    rust_toolchain::low_priority(&mut cmd);
    rust.configure_cargo(&mut cmd);
    cmd.arg(subcommand);
    let config = dir.join(".cargo").join("config.toml");
    if config.is_file() {
        cmd.arg("--config").arg(config);
    }
    cmd.arg("--manifest-path").arg(dir.join("Cargo.toml"));
    cmd
}

pub(super) fn read_lock(dir: &Path) -> Result<String, String> {
    let path = dir.join("Cargo.lock");
    fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
}

pub(super) fn source(revision: &str) -> Result<PathBuf, String> {
    source_until(revision, &|| Ok(()), &|_| {})
}

/// [`source`] that asks `stop` before the download and for each file unpacked (a build passes
/// [`check_cancelled`]; internals sync, outside a build, never stops). `progress` hears
/// [`Step::Source`] only when it isn't already here.
pub(super) fn source_until(
    revision: &str,
    stop: &dyn Fn() -> Result<(), String>,
    progress: &dyn Fn(Step),
) -> Result<PathBuf, String> {
    let dir = root().join("source").join(revision);
    // A developer install's commit is in no releases list: its own snapshot is the source.
    if let Some(snapshot) = crate::developer_install::source_snapshot(revision) {
        if !made_under(&dir, DEVELOPER_PIN) {
            let partial = root().join("source").join(format!(".{revision}.partial"));
            let _ = fs::remove_dir_all(&partial);
            let made = (|| {
                fs::create_dir_all(&partial).map_err(|e| e.to_string())?;
                let file = fs::File::open(&snapshot)
                    .map_err(|e| format!("{}: {e}", snapshot.display()))?;
                unpack_source(file, &partial, stop)?;
                fs::write(partial.join(PIN), DEVELOPER_PIN).map_err(|e| e.to_string())?;
                let _ = fs::remove_dir_all(&dir);
                fs::rename(&partial, &dir).map_err(|e| e.to_string())
            })();
            if made.is_err() {
                let _ = fs::remove_dir_all(&partial);
            }
            made?;
        }
        crate::storage::mark_used(&dir).map_err(cache_error)?;
        return Ok(dir);
    }
    let key = format!("horizon@{revision}");
    let pin = source_pin(revision)?;
    if made_under(&dir, &pin) {
        crate::storage::mark_used(&dir).map_err(cache_error)?;
        return Ok(dir);
    }
    progress(Step::Source(revision.to_owned()));
    let partial = root().join("source").join(format!(".{revision}.partial"));
    let top = unpack_object_until(&key, &partial, u64::MAX, stop)?;
    fs::write(top.join(PIN), &pin).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&top, &dir).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&partial);
    crate::storage::mark_used(&dir).map_err(cache_error)?;
    Ok(dir)
}

/// GitHub's archive (`.tar.gz`) at `url`, unpacked into the fresh folder `partial`: the archive's
/// one top folder, which is returned. Links are left out; at most `limit` bytes are unpacked.
/// Unpacks the tar `reader` into `partial`, asking `stop` before each entry: its error ends the
/// unpack word for word.
pub(super) fn unpack_source(
    reader: impl std::io::Read,
    partial: &Path,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let mut archive = tar::Archive::new(reader);
    for entry in archive.entries().map_err(|e| e.to_string())? {
        stop()?;
        let mut entry =
            entry.map_err(|e| trf("Source interrupted: {error}", &[("error", &e.to_string())]))?;
        let kind = entry.header().entry_type();
        // Match downloaded sources: horizon-mixins refuses links, which the build does not need.
        if !(kind.is_file() || kind.is_dir()) {
            continue;
        }
        if !entry.unpack_in(partial).map_err(|e| {
            trf(
                "Could not unpack the source: {error}",
                &[("error", &e.to_string())],
            )
        })? {
            return Err(tr("The source archive contains a path outside its folder.").into());
        }
    }
    Ok(())
}

pub(crate) fn unpack_archive(url: &str, partial: &Path, limit: u64) -> Result<PathBuf, String> {
    unpack_archive_until(url, partial, limit, &|| Ok(()))
}

/// [`unpack_archive`] that asks `stop` before the download and for each file unpacked: its
/// error ends it word for word, and `partial` is removed with what was unpacked so far.
pub(super) fn unpack_archive_until(
    url: &str,
    partial: &Path,
    limit: u64,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<PathBuf, String> {
    stop()?;
    let _ = fs::remove_dir_all(partial);
    fs::create_dir_all(partial).map_err(|e| e.to_string())?;
    let unpacked = backend::get(url).and_then(|response| {
        let reader = flate2::read::GzDecoder::new(response.into_reader()).take(limit);
        unpack_source(reader, partial, stop)
    });
    if let Err(error) = unpacked {
        let _ = fs::remove_dir_all(partial);
        // A request that failed while Stop was pending ends as the stop, not as its error.
        stop()?;
        return Err(error);
    }
    // The archive's one top folder (<repo>-<commit>/) is the source's root.
    fs::read_dir(partial)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .ok_or_else(|| "The source archive is empty.".into())
}

/// The source `key` the releases list pins, downloaded whole from its bases and checked, then
/// unpacked as [`unpack_archive_until`] does.
pub(super) fn unpack_object_until(
    key: &str,
    partial: &Path,
    limit: u64,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<PathBuf, String> {
    stop()?;
    let lists = lists();
    let snapshot = lists.as_ref().as_ref().map_err(String::clone)?;
    let object = pinned_object(snapshot, key)?;
    let _ = fs::remove_dir_all(partial);
    fs::create_dir_all(partial).map_err(|e| e.to_string())?;
    // Downloaded whole and checked before anything is unpacked.
    let archive = partial.with_extension("tar.gz");
    let unpacked = crate::dist::download(
        &snapshot.releases()?.bases,
        "objects",
        (&object.sha256, &object.sha256, Some(object.size)),
        &archive,
        &|_| {},
        stop,
    )
    .and_then(|()| fs::File::open(&archive).map_err(|e| e.to_string()))
    .and_then(|file| {
        let reader = flate2::read::GzDecoder::new(file).take(limit);
        unpack_source(reader, partial, stop)
    });
    let _ = fs::remove_file(&archive);
    if let Err(error) = unpacked {
        let _ = fs::remove_dir_all(partial);
        // A request that failed while Stop was pending ends as the stop, not as its error.
        stop()?;
        return Err(error);
    }
    // The archive's one top folder (<repo>-<commit>/) is the source's root.
    fs::read_dir(partial)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .ok_or_else(|| "The source archive is empty.".into())
}

/// Makes `to` hold `from`'s files, writing only those that changed, so Cargo, which goes by file
/// times, recompiles only what the mods changed. A file written gets the current time, not
/// `from`'s: a copy keeps the original's time on Windows and macOS, and an unpacked source has
/// its commit's, which can be older than the last build. Cargo would take that file for one it
/// already compiled and link the older crate (#10421).
pub(super) fn sync(from: &Path, to: &Path) -> Result<(), String> {
    let new = files(from)?;
    let old = if to.is_dir() { files(to)? } else { Vec::new() };
    for (name, path) in &new {
        let target = to.join(name);
        if fs::read(&target).ok() != fs::read(path).ok() {
            fs::create_dir_all(target.parent().unwrap_or(to)).map_err(|e| e.to_string())?;
            fs::copy(path, &target)
                .and_then(|_| fs::File::options().write(true).open(&target))
                .and_then(|file| file.set_modified(std::time::SystemTime::now()))
                .map_err(|e| format!("{}: {e}", target.display()))?;
        }
    }
    for (name, path) in old {
        if new.binary_search_by(|(n, _)| n.cmp(&name)).is_err() {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

/// Copy a bundle without its API package's Cargo build output.
pub(super) fn copy_bundle(bundle: &Bundle, to: &Path) -> Result<(), String> {
    package::copy(bundle, to)
}

/// Stage supporting modules for horizon-mixins, before applying mixins.
pub(super) fn stage_mixins(mods: &[Bundle], to: &Path) -> Result<Vec<Bundle>, String> {
    if to.exists() {
        fs::remove_dir_all(to).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    let mut staged = Vec::new();
    for bundle in mods.iter().filter(|bundle| bundle.needs_mixins()) {
        let dir = to.join(&bundle.manifest.id);
        package::copy_tool_input(bundle, &dir)?;
        let copied = Bundle {
            dir,
            ..bundle.clone()
        };
        package::tool_manifest(&copied)?;
        staged.push(copied);
    }
    Ok(staged)
}
