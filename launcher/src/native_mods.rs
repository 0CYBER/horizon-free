//! Native mods compile against the pinned prebuilt game with the managed Rust toolchain.
//! Function-replacement mixins copy target functions from pinned source into a patch library.
//! Native code runs with the player's rights and is not sandboxed.
use crate::backend;
use crate::i18n::{tr, trf};
use crate::instances::Instance;
use crate::rust_toolchain::{self, Toolchain};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use horizon_platform::mod_package::dependencies;
use horizon_platform::mod_package::mod_surface;

mod api;
mod api_route;
mod approval;
mod build_phases;
mod planning;
pub use planning::{routes, update_check, UpdateCheck};
mod crates;
mod culprit;
mod diagnostics;
mod installation;
mod internals;
mod internals_sync;
mod library_record;
mod metadata;
mod pipeline;
mod recovery;
pub use recovery::Recovery;
mod registry_compile;
mod registry_generate;
mod registry_inventory;
mod registry_lock;
mod registry_plan;
mod registry_runtime;
mod registry_rustc;
mod renames;
mod runner;
mod source_fetch;
mod stopped;
mod types;
mod world_guard;
pub use internals_sync::{pinned_catalog_with_modules, DiscoveryCatalog};
pub mod fit;
mod isolate;
mod mixins_patch;
mod package;
mod patch;
mod picker;
mod pipe;
mod prebuilt;
pub mod prepare_first;
pub mod sdk_cache;

use installation::install;
pub(crate) use isolate::needing;
pub use isolate::{LeftOut, Why};
pub use metadata::{
    about, base_for, bundles, digest, installed_mods, newer_than, registry_lock, revision_of,
    stage_for_build, update_for, version_for, About, Bundle, INSTALLED, MISMATCH,
};
pub(crate) use metadata::{
    about_in, bundle_in, checked_about, newest_installed, resource_dependent, resource_dependents,
    stage_installed,
};
use metadata::{
    across_targets, build_revision, clear_incoming, files, installed_incoming, is_revision,
    mismatch, newest, scan_bundles, scan_with, source_digest, unlisted_mixins, version_by,
    warn_legacy, MANIFEST,
};
#[cfg(test)]
use metadata::{installed_files, NATIVE_MANIFEST};
pub use picker::{Route, Routes};
pub(crate) use pipeline::copy_base;
pub use pipeline::{build, build_installed, build_server, build_then, playing, Switch};
#[cfg(test)]
use pipeline::{carried_over, export, isolated, BuildOptions, Built, BUILD_TURN, COMPILE_RETRIES};
pub(crate) use prebuilt::RULES;
pub use prebuilt::{compiling as compiling_mod, Refusal};
pub use registry_inventory::Inventory as RegistryInventory;
pub(crate) use runner::check_cancelled;
#[cfg(all(test, unix))]
use runner::run_checked_inner;
pub use runner::{
    append_log, arm_cancel, begin_log, cache_error, cancel, clear_log, compile_failed_mod,
    deliver_once, failure, log_path, refused_mod, CANCELLED,
};
use runner::{
    clean_up, lease, log_warning, logged, logged_then, mod_id_from_file, run,
    run_checked_streaming, run_verbose, timed, write_verbose_block, Ran, CANCEL,
};
#[cfg(test)]
use runner::{diagnostic, holding_cargo_home};
pub(crate) use source_fetch::unpack_archive;
pub use source_fetch::Operation;
use source_fetch::{
    apply, cargo, committed, copy_bundle, listed, lists, made_under, pinned_object,
    prepare_mixins_source, read_lock, source, source_pin, source_until, stage_mixins, sync, tool,
    unpack_object_until, PIN,
};
#[cfg(test)]
use source_fetch::{unpack_archive_until, unpack_source};
use stopped::Stopped;
#[cfg(test)]
pub(crate) use types::pe_machine;
#[cfg(test)]
use types::windows_build_platform;
use types::{log_text, platform_for_game};
pub use types::{
    parse_cargo, Asked, AtStake, BackUp, Caller, Cargo, Diagnostics, Failed, Plan, Profile,
    Progress, ServerExport, Stage, Step, Target,
};
use world_guard::{
    check_mod_consents, guard_reused, guard_worlds, judge_all, live_content, sdk_failed, trial_key,
};
pub use world_guard::{installed_build_grant, require_consent, trust_native_code};
#[cfg(test)]
use world_guard::{refused, refused_unless_stopped};

// Settings and logs are shared by native-build and diagnostics tests.
#[cfg(test)]
pub(crate) static TEST_STATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

const PREFIX: &str = "native-";
// A staging change invalidates both installed builds and patched-source snapshots.
const STAGING: &str = "area-aware-mixins-input-v1";
pub const MIXINS_REV: &str = horizon_platform::mod_package::mixins_tool::REV;

/// `native-build --mixins-from-source`: this process builds the horizon-mixins tool from its
/// pinned source and never looks for the prebuilt one, so CI keeps that path proven.
pub fn mixins_from_source(on: bool) {
    mixins_patch::FROM_SOURCE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether an installed version is a native-mods build.
pub fn is_native(version: &str) -> bool {
    version.starts_with(PREFIX)
}

pub(crate) fn root() -> PathBuf {
    backend::build_dir().join("native")
}

/// Dispatch Cargo's discovery-only rustc wrapper before normal launcher startup.
pub fn internals_rustc_wrapper() -> Option<i32> {
    registry_rustc::wrapper().or_else(internals_sync::rustc_wrapper)
}

pub fn sync_internals(
    folder: &Path,
) -> Result<Vec<horizon_platform::mod_package::internals::ListedInternal>, Failed> {
    require_consent()?;
    let _lists = Operation::start();
    internals_sync::check(folder).map_err(|error| Failed::Other(error.to_string()))
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod registry_binary_tests {
    #[test]
    fn source_preparation_lookup_requires_exact_build_and_target() {
        let index = horizon_platform::mod_package::index::Index::parse(include_str!(
            "../../crates/horizon-mod-package/tests/index/index-v1.json"
        ))
        .unwrap();
        let mut version = index.project("coords_hud").unwrap().versions[0].clone();
        version.native_binaries = vec![horizon_platform::mod_package::index::NativeBinary {
            build: "exact-build".into(),
            target: "aarch64-apple-darwin".into(),
            file: version.file.clone(),
        }];
        assert_eq!(
            version
                .native_binary("exact-build", "aarch64-apple-darwin")
                .unwrap()
                .file
                .name,
            "coords_hud-0.1.0.hmod"
        );
        assert!(version
            .native_binary("other-build", "aarch64-apple-darwin")
            .is_err());
        assert!(version
            .native_binary("exact-build", "x86_64-apple-darwin")
            .is_err());
        version.native_binaries.clear();
        assert!(version
            .native_binary("exact-build", "aarch64-apple-darwin")
            .is_err());
    }
}

#[cfg(all(test, unix))]
#[path = "native_mods/tests/runtime_leases.rs"]
mod runtime_leases_tests;
