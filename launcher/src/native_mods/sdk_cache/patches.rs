//! Per-comparison cache. A slice stamp proves file sizes only. Always unpack
//! the original archive against its signed index into a private directory.
use super::*;
use crate::native_mods as native;
use horizon_platform::{
    mod_build::api_gen::functions::{FunctionIndex, ModuleFile},
    mod_package::{build_data, manifest::Native},
    patch_fit::{self, Refusal as Block},
};
use std::rc::Rc;
mod historical;
use historical::Historical;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PatchError {
    Refused(Block),
    Transport,
}

impl From<Block> for PatchError {
    fn from(block: Block) -> Self {
        Self::Refused(block)
    }
}

#[derive(Default)]
pub(crate) struct Patches {
    historical: Historical,
    indexes: BTreeMap<String, Option<Rc<FunctionIndex>>>,
    target: Archives,
    originals: Archives,
}

#[derive(Default)]
struct Archives(BTreeMap<String, Option<(PathBuf, tempfile::TempDir)>>);

impl Archives {
    // A check may run beside a build. Never write into the build checkout.
    fn get(&mut self, commit: &str, stop: &dyn Fn() -> Result<(), String>) -> Option<&Path> {
        self.0
            .entry(commit.to_owned())
            .or_insert_with(|| {
                let dir = tempfile::tempdir().ok()?;
                let path = native::unpack_object_until(
                    &format!("horizon@{commit}"),
                    &dir.path().join("source"),
                    1 << 30,
                    stop,
                )
                .ok()?;
                Some((path, dir))
            })
            .as_ref()
            .map(|(p, _)| p.as_path())
    }
}

pub(super) fn functions(
    sdk: &Sdk,
    base: &Base,
    stop: &dyn Fn() -> Result<(), String>,
) -> Option<Rc<FunctionIndex>> {
    let name = build_data::ARCHIVE;
    trusted(sdk, base, name).ok()?;
    let archive = sdk.dir.join(name);
    if !archive.is_file() {
        fetch_into(
            sdk,
            base,
            name,
            &sdk.dir.join("build-data"),
            true,
            &mut Fetched::default(),
            &|_| {},
            stop,
        )
        .ok()?;
    }
    stop().ok()?;
    let dir = tempfile::tempdir().ok()?;
    let into = dir.path().join("data");
    sdk::unpack(&sdk.index, name, &archive, &into, UNPACKED_LIMIT).ok()?;
    native::patch::function_index(&into, sdk.commit())
        .ok()
        .map(Rc::new)
}

impl Patches {
    pub(crate) fn check(
        &mut self,
        n: &Native,
        sdk: &Sdk,
        base: &Base,
        online: bool,
        stop: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), PatchError> {
        let missing = || Block::Unverified(known_name(&n.horizon));
        let target = self
            .indexes
            .entry(sdk.commit().into())
            .or_insert_with(|| functions(sdk, base, stop))
            .clone()
            .ok_or_else(|| Block::Unverified(sdk.shown()))?;
        let old = self
            .indexes
            .entry(n.horizon.clone())
            .or_insert_with(|| {
                stop().ok()?;
                let original = index(base, &n.horizon).ok()?;
                if original.index.build.game != n.game {
                    return None;
                }
                functions(&original, base, stop)
            })
            .clone()
            .ok_or_else(missing)?;
        let network = online && matches!(&base.from, Source::Listed(bases) if !bases.is_empty());
        compare(
            n,
            &old,
            &target,
            |new| {
                let commit = if new { sdk.commit() } else { &n.horizon };
                let path = native::root().join("source").join(commit);
                if path.is_dir() {
                    return Some(path);
                }
                // The old archive is the next fallback even for an incomplete checkout.
                if !new || !online {
                    return None;
                }
                self.target.get(commit, stop).map(Path::to_owned)
            },
            |file| {
                if !historical::plain(&file.path) {
                    return Ok(None);
                }
                let archive = online
                    .then(|| self.originals.get(&n.horizon, stop))
                    .flatten();
                if let Some(bytes) = archive
                    .and_then(|root| fs::read(root.join(&file.path)).ok())
                    .filter(|bytes| sha256(bytes) == file.sha256)
                {
                    return Ok(Some(bytes));
                }
                let cache = native::root().join("patch-files");
                if crate::native_cache::checked_tree(&crate::backend::build_dir(), &cache).is_err()
                {
                    return Ok(None);
                }
                self.historical
                    .read(&cache, &n.horizon, file, network, stop, historical::get)
            },
        )
    }
}

fn compare(
    n: &Native,
    old: &FunctionIndex,
    target: &FunctionIndex,
    source: impl FnMut(bool) -> Option<PathBuf>,
    mut historical: impl FnMut(&ModuleFile) -> Result<Option<Vec<u8>>, historical::Transport>,
) -> Result<(), PatchError> {
    let mut transport = false;
    let result = patch_fit::check_with_fallback(n, old, target, source, |f| {
        let file = old
            .crates
            .values()
            .flat_map(|c| c.modules.values())
            .flatten()
            .find(|file| file.path == f.file)?;
        match historical(file) {
            Ok(bytes) => bytes,
            Err(historical::Transport) => {
                transport = true;
                None
            }
        }
    });
    if transport {
        Err(PatchError::Transport)
    } else {
        result.map_err(Into::into)
    }
}

#[cfg(test)]
mod tests;
