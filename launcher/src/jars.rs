//! Resolve a mod set's passive Java jars before a launcher-managed launch.
mod launch;
use crate::i18n::{tr, trf};
use horizon_platform::mod_package::{
    manifest::{JarRef, JarRequirement, MissingJar, Rules, MANIFEST},
    mod_list, Package,
};
use horizon_port_pack::{fetch, modrinth};
pub use launch::{prepare_launch, stage_isolated, LaunchError};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs, io,
    path::{Path, PathBuf},
};

/// Download consent for this mod set, never a permission to execute Java code.
#[non_exhaustive]
pub enum Permission<'a> {
    Refuse,
    Allow,
    Ask(&'a dyn Fn(&[&JarRef]) -> bool),
}

impl Permission<'static> {
    /// Headless managed launches never ask: downloading needs an explicit per-call opt-in.
    pub fn headless(allow_downloads: bool) -> Self {
        if allow_downloads {
            Self::Allow
        } else {
            Self::Refuse
        }
    }
}

/// Preparation failures retain their kind; callers never inspect error text.
#[derive(Debug)]
#[non_exhaustive]
pub enum PrepareError {
    Refused {
        missing: Vec<MissingJar>,
    },
    /// One metadata request failed for this complete missing set.
    Lookup {
        missing: Vec<MissingJar>,
        reason: String,
    },
    Download {
        jar: Box<JarRef>,
        path: PathBuf,
        reason: String,
    },
    HashMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    Io {
        path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for PrepareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { missing } => {
                f.write_str(tr("Jar downloads were not allowed. Supply the original files at these exact cache paths, or pass --allow-jar-downloads:\n"))?;
                write_missing_jars(f, missing)
            }
            Self::Lookup { missing, reason } => {
                f.write_str(&trf(
                    "Jar metadata lookup failed: {reason}. Put the original files at these exact cache paths, then retry:\n",
                    &[("reason", reason)],
                ))?;
                write_missing_jars(f, missing)
            }
            Self::Download { jar, path, reason } => f.write_str(&trf(
                "Jar {id} {version}: {reason}. Put the original file with this exact SHA-512 at {path}, then retry.",
                &[("id", jar.id()), ("version", jar.version()), ("reason", reason), ("path", &path.display().to_string())],
            )),
            Self::HashMismatch { path, expected, actual } => f.write_str(&trf(
                "SHA-512 mismatch at {path}: expected {expected}, got {actual}. Replace this cache entry with the exact original file, or remove it and retry with --allow-jar-downloads.",
                &[("path", &path.display().to_string()), ("expected", expected), ("actual", actual)],
            )),
            Self::Io { path, source } => f.write_str(&trf(
                "Cannot read or write jar cache {path}: {error}. Check the file and its permissions before retrying.",
                &[("path", &path.display().to_string()), ("error", &source.to_string())],
            )),
        }
    }
}
fn write_missing_jars(f: &mut fmt::Formatter<'_>, missing: &[MissingJar]) -> fmt::Result {
    for entry in missing {
        writeln!(f, "{entry}")?;
    }
    Ok(())
}

impl std::error::Error for PrepareError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Cache hits work offline. Missing jars are resolved by exact SHA-512 and
/// downloaded only after one consent decision for the complete mod set.
pub fn prepare(
    home: &Path,
    jars: &[JarRequirement],
    permission: Permission<'_>,
) -> Result<(), PrepareError> {
    prepare_for_registry(home, jars, &BTreeSet::new(), permission)
}

/// Like [`prepare`], except jars owned by an installed Horizon registry mod in
/// `registry_owners` download without prompting when `permission` is [`Permission::Ask`].
/// Jars listed only by other mods still prompt and are named alone.
pub fn prepare_for_registry(
    home: &Path,
    jars: &[JarRequirement],
    registry_owners: &BTreeSet<String>,
    permission: Permission<'_>,
) -> Result<(), PrepareError> {
    prepare_with(
        home,
        jars,
        registry_owners,
        permission,
        modrinth::jar_urls,
        fetch::download_jar,
    )
}

pub(crate) fn prepare_with(
    home: &Path,
    jars: &[JarRequirement],
    registry_owners: &BTreeSet<String>,
    permission: Permission<'_>,
    mut lookup: impl FnMut(&[&JarRef]) -> Result<BTreeMap<String, String>, String>,
    mut download: impl FnMut(&str, &str, &JarRef, &Path) -> Result<(), String>,
) -> Result<(), PrepareError> {
    let cache = home.join("jars");
    let mut hashes = Hashes::load(&cache);
    let mut missing = Vec::new();
    for requirement in jars {
        let jar = &requirement.jar;
        let path = jar.cache_path(&cache);
        match fs::File::open(&path) {
            Ok(file) => {
                let stamp = Stamp::of(&file);
                let actual = match hashes.known(&path, stamp) {
                    Some(known) => known.to_owned(),
                    None => {
                        let hash = fetch::hash_reader::<sha2::Sha512>(file, io::sink()).map_err(
                            |source| PrepareError::Io {
                                path: path.clone(),
                                source,
                            },
                        )?;
                        let actual = format!("{hash:x}");
                        hashes.remember(&path, stamp, &actual);
                        actual
                    }
                };
                if actual != jar.sha512() {
                    hashes.save(&cache);
                    return Err(PrepareError::HashMismatch {
                        path,
                        expected: jar.sha512().into(),
                        actual,
                    });
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => missing.push(requirement),
            Err(source) => return Err(PrepareError::Io { path, source }),
        }
    }
    if missing.is_empty() {
        hashes.save(&cache);
        return Ok(());
    }
    let missing_entries = |items: &[&JarRequirement]| -> Vec<MissingJar> {
        items
            .iter()
            .map(|requirement| MissingJar {
                owners: requirement.owners.clone(),
                jar: requirement.jar.clone(),
                path: requirement.jar.cache_path(&cache),
            })
            .collect()
    };
    if matches!(permission, Permission::Refuse) {
        return Err(PrepareError::Refused {
            missing: missing_entries(&missing),
        });
    }
    if let Permission::Ask(ask) = permission {
        let prompt_items: Vec<_> = missing
            .iter()
            .copied()
            .filter(|requirement| {
                !requirement
                    .owners
                    .iter()
                    .any(|owner| registry_owners.contains(owner))
            })
            .collect();
        if !prompt_items.is_empty() {
            let prompt_refs: Vec<_> = prompt_items.iter().map(|r| &r.jar).collect();
            if !ask(&prompt_refs) {
                return Err(PrepareError::Refused {
                    missing: missing_entries(&prompt_items),
                });
            }
        }
    }
    // A jar whose manifest names a `url` (a CurseForge file) is downloaded from that address; the
    // rest are looked up by their SHA-512 on Modrinth, and only those can be missing from it.
    let unpinned: Vec<&JarRef> = missing
        .iter()
        .filter(|requirement| requirement.url.is_none())
        .map(|requirement| &requirement.jar)
        .collect();
    let urls = if unpinned.is_empty() {
        BTreeMap::new()
    } else {
        lookup(&unpinned).map_err(|reason| PrepareError::Lookup {
            missing: missing_entries(&missing),
            reason,
        })?
    };
    let downloads: Vec<(String, &str, &JarRef, PathBuf)> = missing
        .iter()
        .map(|requirement| {
            let jar = &requirement.jar;
            let path = jar.cache_path(&cache);
            let url = match requirement.url.as_ref().or_else(|| urls.get(jar.sha512())) {
                Some(url) => url.clone(),
                None => {
                    return Err(PrepareError::Download {
                        jar: Box::new(jar.clone()),
                        path,
                        reason: tr("no exact file on Modrinth").into(),
                    });
                }
            };
            let host = match requirement.url.as_deref() {
                Some(pinned) => horizon_port_pack::net::host_of(pinned).ok_or_else(|| {
                    PrepareError::Download {
                        jar: Box::new(jar.clone()),
                        path: path.clone(),
                        reason: tr("the pinned address has no host").into(),
                    }
                })?,
                None => horizon_port_pack::fetch::CDN_HOST,
            };
            Ok((url, host, jar, path))
        })
        .collect::<Result<_, _>>()?;
    fs::create_dir_all(&cache).map_err(|source| PrepareError::Io {
        path: cache.clone(),
        source,
    })?;
    for (url, host, jar, path) in downloads {
        let downloaded =
            download(&url, host, jar, &path).map_err(|reason| PrepareError::Download {
                jar: Box::new(jar.clone()),
                path: path.clone(),
                reason,
            });
        if let Err(error) = downloaded {
            hashes.save(&cache);
            return Err(error);
        }
        // The download checked its SHA-512 as it wrote it.
        if let Ok(file) = fs::File::open(&path) {
            hashes.remember(&path, Stamp::of(&file), jar.sha512());
        }
    }
    hashes.save(&cache);
    Ok(())
}

/// What the cache remembers of a jar it hashed: its size and modification time then. The same
/// size and time are taken to mean the same bytes, as build tools take them; any change is
/// hashed again.
#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
struct Stamp {
    size: u64,
    /// Nanoseconds since the Unix epoch.
    modified: u128,
}

impl Stamp {
    fn of(file: &fs::File) -> Option<Self> {
        let meta = file.metadata().ok()?;
        let modified = meta.modified().ok()?;
        let modified = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(Self {
            size: meta.len(),
            modified: modified.as_nanos(),
        })
    }
}

/// The SHA-512 of each cached jar, by file name, with the [`Stamp`] it had when hashed: Play
/// hashes a jar once, not on every start (hundreds of megabytes on a modded instance).
/// `jars/.hashes.json`, beside the jars; a missing or unreadable list only means hashing again.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Hashes {
    jars: BTreeMap<String, (Stamp, String)>,
    #[serde(skip)]
    changed: bool,
}

/// The list's name in the jar cache: Storage doesn't count it as an unused jar.
pub(crate) const HASHES: &str = ".hashes.json";

impl Hashes {
    fn load(cache: &Path) -> Self {
        fs::read(cache.join(HASHES))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn name(path: &Path) -> Option<String> {
        path.file_name()?.to_str().map(str::to_owned)
    }

    /// The SHA-512 remembered for `path`, if it still has the `stamp` it was hashed with: a
    /// same-size, same-mtime rewrite of the bytes is taken for the jar that was hashed ([`Stamp`]).
    fn known(&self, path: &Path, stamp: Option<Stamp>) -> Option<&str> {
        let (kept, hash) = self.jars.get(&Self::name(path)?)?;
        (Some(*kept) == stamp).then_some(hash.as_str())
    }

    fn remember(&mut self, path: &Path, stamp: Option<Stamp>, sha512: &str) {
        if let (Some(name), Some(stamp)) = (Self::name(path), stamp) {
            self.jars.insert(name, (stamp, sha512.to_owned()));
            self.changed = true;
        }
    }

    /// Writes the list when it changed: a new file renamed over the old one.
    fn save(&self, cache: &Path) {
        if !self.changed || fs::create_dir_all(cache).is_err() {
            return;
        }
        let Ok(text) = serde_json::to_vec(self) else {
            return;
        };
        // A counter beside the pid: two saves in one process can't meet on one `.part` file.
        static SAVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SAVES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let part = cache.join(format!("{HASHES}.{}.{n}.part", std::process::id()));
        if fs::write(&part, text)
            .and_then(|()| fs::rename(&part, cache.join(HASHES)))
            .is_err()
        {
            let _ = fs::remove_file(&part);
        }
    }
}

/// The original jars listed by a mod package at `path`, or empty if it cannot be read as one.
pub(crate) fn listed_in_package(path: &Path) -> Vec<JarRef> {
    Package::read_with(path, Rules::Built)
        .map(|package| package.manifest.jar)
        .unwrap_or_default()
}

/// Delete cached jars from `candidates` that no remaining mod package in `home` still lists.
pub(crate) fn prune_unused(home: &Path, candidates: &[JarRef]) {
    if candidates.is_empty() {
        return;
    }
    prune_in(
        home,
        candidates,
        &[
            &crate::backend::version_dir(""),
            &crate::native_mods::root().join("server-builds"),
        ],
    );
}

// Unlike discovery, deletion cannot treat an unreadable directory or package as absent.
fn visit(dir: &Path, mut entry: impl FnMut(&Path) -> io::Result<()>) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !dir.is_symlink() => return Ok(()),
        Err(e) => return Err(e),
    };
    for item in entries {
        entry(&item?.path())?;
    }
    Ok(())
}

fn owners(home: &Path, builds: &[&Path]) -> io::Result<BTreeSet<String>> {
    let mut hashes = BTreeSet::new();
    let mut scan = |dir: &Path| {
        visit(dir, |path| {
            if !path.extension().is_some_and(|ext| ext == "hmod") {
                if !path.metadata()?.is_dir() {
                    return Ok(());
                }
                match path.join(MANIFEST).symlink_metadata() {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                    Err(e) => return Err(e),
                    Ok(_) => {}
                }
            }
            let package = Package::read_with(path, Rules::Built).map_err(io::Error::other)?;
            for jar in package.manifest.jar {
                hashes.insert(jar.sha512().to_owned());
            }
            Ok(())
        })
    };
    scan(&home.join(mod_list::DIR))?;
    scan(&home.join(mod_list::NATIVE_DIR))?;
    for root in builds {
        visit(root, |build| {
            if build.metadata()?.is_dir() {
                scan(&build.join(mod_list::NATIVE_DIR))?;
            }
            Ok(())
        })?;
    }
    Ok(hashes)
}

fn prune_in(home: &Path, candidates: &[JarRef], builds: &[&Path]) {
    let cache = home.join("jars");
    if !cache.is_dir() {
        return;
    }
    let Ok(kept_hashes) = owners(home, builds) else {
        return;
    };
    let mut seen = BTreeSet::new();
    for jar in candidates {
        if !seen.insert(jar.sha512()) || kept_hashes.contains(jar.sha512()) {
            continue;
        }
        let path = jar.cache_path(&cache);
        if let Err(error) = fs::remove_file(&path) {
            if error.kind() != io::ErrorKind::NotFound {
                eprintln!(
                    "Could not remove unused cached jar {}: {error}",
                    path.display()
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "jars_tests.rs"]
mod tests;
