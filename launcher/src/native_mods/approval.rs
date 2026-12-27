//! Native code executes together. Name the exact operation, instance and set of
//! inputs in a grant.
use super::{backend, check_cancelled, tr, RegistryInventory, Target};
use sha2::{Digest, Sha256};
use std::path::Path;

fn field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn scope(operation: &str, home: &Path) -> Option<String> {
    let mut hash = Sha256::new();
    // Use the intended installation path, independent of whether it exists yet.
    let home = std::path::absolute(home).ok()?;
    field(&mut hash, home.as_os_str().as_encoded_bytes());
    Some(format!("!native-v1:{operation}:{:x}", hash.finalize()))
}

/// A build approves exactly this group, including the sources and lockfiles
/// staged by the package reader. A change in a sibling gets a new decision
/// even if the changed mod was authorized separately in some other group.
pub(super) fn build_grant(
    home: &Path,
    target: Target,
    external: bool,
    mods: &[(String, Option<String>)],
) -> Option<(String, String)> {
    let key = scope(
        match (target, external) {
            (Target::Client, false) => "installed",
            (Target::Client, true) => "folder",
            (Target::Server, _) => "server-build",
        },
        home,
    )?;
    let mut hash = Sha256::new();
    field(&mut hash, key.as_bytes());
    let mut group: Vec<_> = mods.iter().collect();
    group.sort_unstable();
    for (id, digest) in group {
        field(&mut hash, id.as_bytes());
        field(&mut hash, digest.as_ref()?.as_bytes());
    }
    Some((key, format!("{:x}", hash.finalize())))
}

pub(super) fn granted(settings: &backend::Settings, grant: &(String, String)) -> bool {
    settings.native_mods_allowed_at.is_some() && settings.native_mod_consented(&grant.0, &grant.1)
}

pub(super) type DependencyConsent<'a> =
    dyn Fn(&RegistryInventory, &str, &str) -> Result<(), String> + 'a;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Compilation {
    Build,
    Diagnostic,
}

#[derive(Debug)]
pub(super) struct BuildAuthorization {
    pub grant: (String, String),
    pub explicit: std::cell::Cell<bool>,
}

impl BuildAuthorization {
    /// A fit or manifest failure can cause a retry before Cargo asks about
    /// dependencies. Keep the first decision for this one build, after the
    /// caller has checked the staged sources and current settings again.
    pub fn for_attempt(self, first: &mut Option<Self>) -> Option<&Self> {
        if first
            .as_ref()
            .is_some_and(|prior| prior.grant != self.grant)
        {
            return None;
        }
        Some(first.get_or_insert(self))
    }

    /// Cargo may unify the mods' dependencies with the game's. Bind consent
    /// to the resolved lock, including checksums, and to the active scripts
    /// and macros, before the first build command executes them.
    pub fn registry(
        &self,
        inventory: &RegistryInventory,
        lock: &str,
        (commit, index_sha256): (&str, Option<&str>),
        purpose: Compilation,
        interactive: bool,
        prompt: Option<&dyn Fn(&RegistryInventory) -> bool>,
    ) -> Result<(), String> {
        check_cancelled()?;
        let explicit = self.explicit.replace(false);
        let mut hash = Sha256::new();
        field(&mut hash, self.grant.1.as_bytes());
        // SDK path patches do not have registry checksums in Cargo.lock.
        // The same commit may be published again with different files.
        // A local developer SDK has no published index.
        field(&mut hash, commit.as_bytes());
        field(&mut hash, index_sha256.unwrap_or_default().as_bytes());
        field(&mut hash, lock.as_bytes());
        field(&mut hash, &(inventory.added_crates as u64).to_le_bytes());
        for list in [&inventory.build_scripts, &inventory.proc_macros] {
            field(&mut hash, &(list.len() as u64).to_le_bytes());
            for name in list {
                field(&mut hash, name.as_bytes());
            }
        }
        let dependency = (
            format!("{}:registry", self.grant.0),
            format!("{:x}", hash.finalize()),
        );
        let settings = backend::Settings::load();
        if !granted(&settings, &self.grant) {
            return Err(inventory.refusal());
        }
        if granted(&settings, &dependency) {
            return Ok(());
        }
        // Headless callers have no prompt. A previous source approval alone
        // cannot auto-approve a newly resolved dependency graph.
        if !interactive && !explicit {
            return Err(format!(
                "{}\n{}\n{}: --trust-native-code",
                inventory.detail(),
                inventory.refusal(),
                tr("Allow and build")
            ));
        }
        if !prompt.is_some_and(|ask| ask(inventory)) {
            return Err(inventory.refusal());
        }
        backend::Settings::edit(|saved| {
            check_cancelled()?;
            if !granted(saved, &self.grant) {
                return Err(inventory.refusal());
            }
            // A diagnostic subset can have a different lock. Approval for
            // that probe expires here. Preserve the main build's decision.
            if purpose == Compilation::Diagnostic {
                return Ok(false);
            }
            saved.record_consents(&[dependency]);
            Ok(true)
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        arm_cancel, cancel, check_mod_consents, tests::in_own_home, trust_native_code,
    };
    use super::*;
    use Compilation::{Build, Diagnostic};

    #[test]
    fn cli_trust_survives_only_same_source_retries_until_the_first_graph() {
        use super::super::{isolate, isolated, Built, Failed, LeftOut, Plan, Profile};

        if !in_own_home("native_mods::approval::tests::cli_trust_survives_only_same_source_retries_until_the_first_graph") {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let mods = [
            ("gems".into(), Some("1".repeat(64))),
            ("broken".into(), Some("2".repeat(64))),
        ];
        let inventory = RegistryInventory {
            added_crates: 1,
            build_scripts: vec!["forge v1".into()],
            proc_macros: Vec::new(),
        };
        let sdk = ("sdk", Some("index"));
        let check = || check_mod_consents(home.path(), Target::Client, true, &mods);
        backend::Settings::load().allow_native_mods().unwrap();
        let mut first = None;
        trust_native_code();
        let result = isolated(
            |skip| {
                let approval = check()?.for_attempt(&mut first).unwrap();
                if skip.is_empty() {
                    // A fit check fails before the registry can be resolved.
                    return Err(Failed::Mods {
                        left: vec![LeftOut {
                            id: "broken".into(),
                            version: "1.0.0".into(),
                            why: isolate::Why::OtherVersion,
                        }],
                        error: "wrong version".into(),
                        compiling: false,
                        grouped: false,
                    });
                }
                approval.registry(&inventory, "first", sdk, Build, false, Some(&|_| true))?;
                Ok(Built {
                    version: "test".into(),
                    plan: Plan::Prebuilt,
                    profile: Profile::default(),
                    secs: 0,
                    left_out: skip.to_vec(),
                })
            },
            &|_| {},
        )
        .unwrap();
        assert_eq!(result.left_out[0].id, "broken");
        let retry = check().unwrap().for_attempt(&mut first).unwrap();
        retry
            .registry(&inventory, "first", sdk, Build, false, None)
            .unwrap();
        assert!(retry
            .registry(&inventory, "other", sdk, Build, false, Some(&|_| true))
            .is_err());

        // Even another independently approved snapshot cannot inherit a
        // pending command-line decision while the retry loop is running.
        let mut first = None;
        trust_native_code();
        check().unwrap().for_attempt(&mut first).unwrap();
        let mut changed = mods.clone();
        changed[0].1 = Some("3".repeat(64));
        let grant = build_grant(home.path(), Target::Client, true, &changed).unwrap();
        backend::Settings::load()
            .record_native_mod_consents(&[grant])
            .unwrap();
        let other = check_mod_consents(home.path(), Target::Client, true, &changed).unwrap();
        assert!(other.for_attempt(&mut first).is_none());
    }

    #[test]
    fn approving_a_diagnostic_subset_preserves_the_full_graph() {
        if !in_own_home(
            "native_mods::approval::tests::approving_a_diagnostic_subset_preserves_the_full_graph",
        ) {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let mods = [
            ("gems".into(), Some("1".repeat(64))),
            ("tools".into(), Some("2".repeat(64))),
        ];
        let sdk = ("sdk", Some("index"));
        let full = RegistryInventory {
            added_crates: 2,
            build_scripts: vec!["forge v1".into()],
            proc_macros: vec!["derive v1".into()],
        };
        let subset = RegistryInventory {
            added_crates: 1,
            build_scripts: Vec::new(),
            proc_macros: full.proc_macros.clone(),
        };
        let check = || check_mod_consents(home.path(), Target::Client, false, &mods).unwrap();
        backend::Settings::load().allow_native_mods().unwrap();
        trust_native_code();
        let approved = check();
        approved
            .registry(&full, "both", sdk, Build, false, Some(&|_| true))
            .unwrap();
        assert!(approved
            .registry(&subset, "one", sdk, Diagnostic, false, Some(&|_| true))
            .is_err());
        approved
            .registry(&subset, "one", sdk, Diagnostic, true, Some(&|_| true))
            .unwrap();
        // Only the full graph can build unattended on the next invocation.
        let later = check();
        later
            .registry(&full, "both", sdk, Build, false, None)
            .unwrap();
        assert!(later
            .registry(&subset, "one", sdk, Build, false, None)
            .is_err());
    }

    #[test]
    fn dependencies_recheck_the_resolved_lock_and_active_build_code() {
        if !in_own_home("native_mods::approval::tests::dependencies_recheck_the_resolved_lock_and_active_build_code") {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let mods = [("gems".into(), Some("1".repeat(64)))];
        let sdk = ("sdk", Some("index-a"));
        let mut inventory = RegistryInventory {
            added_crates: 1,
            build_scripts: vec!["forge v1".into()],
            proc_macros: Vec::new(),
        };
        let check = || check_mod_consents(home.path(), Target::Client, true, &mods).unwrap();
        backend::Settings::load().allow_native_mods().unwrap();
        // Keep the registry package name, version, scripts and count constant.
        // Only the checksum of the locked dependency changes.
        let lock = |digit: &str| {
            format!(
                "version = 4\n[[package]]\nname = 'forge'\nversion = '1.0.0'\nchecksum = '{}'\n",
                digit.repeat(64)
            )
        };
        let (first, changed) = (lock("a"), lock("b"));
        trust_native_code();
        let cli = check();
        cli.registry(&inventory, &first, sdk, Build, false, Some(&|_| true))
            .unwrap();
        assert!(cli
            .registry(&inventory, &changed, sdk, Build, false, Some(&|_| true))
            .is_err());
        let approved = check();
        approved
            .registry(&inventory, &first, sdk, Build, false, None)
            .unwrap();
        assert!(approved
            .registry(&inventory, &first, ("new sdk", sdk.1), Build, false, None)
            .is_err());
        // The SDK was republished at the same commit. A local developer SDK
        // has no verified index and must not inherit a published approval.
        for index in [Some("index-b"), None] {
            assert!(approved
                .registry(&inventory, &first, (sdk.0, index), Build, false, None)
                .is_err());
        }
        // A headless callback returning true cannot approve a different lock.
        assert!(approved
            .registry(&inventory, &changed, sdk, Build, false, Some(&|_| true))
            .is_err());
        assert!(approved
            .registry(&inventory, &changed, sdk, Build, true, Some(&|_| false))
            .is_err());
        approved
            .registry(&inventory, &changed, sdk, Build, true, Some(&|_| true))
            .unwrap();
        assert!(approved
            .registry(&inventory, &first, sdk, Build, false, None)
            .is_err());
        inventory.build_scripts.clear();
        assert!(approved
            .registry(&inventory, &changed, sdk, Build, false, None)
            .is_err());
        inventory.build_scripts.push("forge v1".into());
        inventory.proc_macros.push("derive v1".into());
        assert!(approved
            .registry(&inventory, &changed, sdk, Build, false, None)
            .is_err());

        let stop = |_: &RegistryInventory| {
            cancel();
            true
        };
        assert!(approved
            .registry(&inventory, &changed, sdk, Build, true, Some(&stop))
            .is_err());
        arm_cancel();
        assert!(approved
            .registry(&inventory, &changed, sdk, Build, false, None)
            .is_err());
        // Revocation while the GUI is open must not reinstate a stale decision.
        let revoke = |_: &RegistryInventory| {
            backend::Settings::load()
                .edit_consents(|s| s.native_mod_consents.clear())
                .unwrap();
            true
        };
        assert!(approved
            .registry(&inventory, &changed, sdk, Build, true, Some(&revoke))
            .is_err());
        assert!(backend::Settings::load().native_mod_consents.is_empty());
    }
}
