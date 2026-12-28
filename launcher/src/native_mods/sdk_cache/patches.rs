//! Per-comparison cache. A slice stamp proves file sizes only. Always unpack
//! the original archive against its signed index into a private directory.
use super::*;
use crate::native_mods as native;
use horizon_platform::{
    mod_build::api_gen::functions::FunctionIndex,
    mod_package::{build_data, manifest::Native},
    patch_fit::{self, Refusal as Block},
};
use std::rc::Rc;

#[derive(Default)]
pub(crate) struct Patches {
    indexes: BTreeMap<String, Option<Rc<FunctionIndex>>>,
    sources: BTreeMap<String, Option<(PathBuf, Option<tempfile::TempDir>)>>,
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
    ) -> Result<(), Block> {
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
        patch_fit::check(n, &old, &target, |new| {
            let commit = if new { sdk.commit() } else { &n.horizon };
            self.sources
                .entry(commit.to_owned())
                .or_insert_with(|| {
                    let path = native::root().join("source").join(commit);
                    // Only indexed spans whose SHA-256 matches are ever read.
                    if path.is_dir() {
                        return Some((path, None));
                    }
                    if !online {
                        return None;
                    }
                    // A registry check may run beside a build. Never write into
                    // the build's checkout or race its in-progress download.
                    let dir = tempfile::tempdir().ok()?;
                    let path = native::unpack_object_until(
                        &format!("horizon@{commit}"),
                        &dir.path().join("source"),
                        1 << 30,
                        stop,
                    )
                    .ok()?;
                    Some((path, Some(dir)))
                })
                .as_ref()
                .map(|(p, _)| p.clone())
        })
    }
}
