//! Build inputs and reuse checks. The pipeline keeps the cache lease through publication.
use super::*;
use horizon_platform::mod_package::selection::SelectedPackage;

/// The private source tree and the digests checked for this build attempt.
pub(super) struct Snapshot {
    pub(super) incoming: PathBuf,
    pub(super) requested: Vec<Bundle>,
    pub(super) digests: std::collections::HashMap<String, String>,
}

impl Snapshot {
    pub(super) fn read(
        folder: &Path,
        target: Target,
        external_source: bool,
    ) -> Result<Self, Failed> {
        // An installed build already unpacked a private snapshot under this lease. An explicit
        // folder (and every server export) still needs an isolated copy before it can be judged.
        let incoming = root().join("mods.incoming");
        let staged = target == Target::Client && !external_source && folder == incoming;
        if !staged {
            clear_incoming(&incoming)?;
        }
        let mut digests = std::collections::HashMap::new();
        let copy_to = (!staged).then_some(incoming.as_path());
        let requested = scan_with(folder, |dir| package::snapshot(dir, copy_to, &mut digests))?;
        if requested.is_empty() {
            return Err(Failed::Nothing);
        }
        Ok(Self {
            incoming,
            requested,
            digests,
        })
    }

    pub(super) fn authorize<'a>(
        &self,
        home: &Path,
        target: Target,
        external_source: bool,
        first: &'a mut Option<approval::BuildAuthorization>,
    ) -> Result<&'a approval::BuildAuthorization, Failed> {
        let inputs: Vec<_> = self
            .requested
            .iter()
            .filter(|bundle| bundle.manifest.native.is_some())
            .map(|bundle| {
                let id = &bundle.manifest.id;
                (id.clone(), Some(self.digests[id].clone()))
            })
            .collect();
        check_mod_consents(home, target, external_source, &inputs)?
            .for_attempt(first)
            .ok_or_else(|| Failed::Unconsented(inputs.into_iter().map(|(id, _)| id).collect()))
    }
}

pub(super) struct EnabledPackages {
    pub(super) content: Vec<SelectedPackage>,
    pub(super) wasm_mods: Vec<SelectedPackage>,
}

impl EnabledPackages {
    pub(super) fn load(
        instance: &Path,
        worlds: Option<&Path>,
        requirements: Option<&isolate::Requirements>,
        replacements: Option<&Path>,
    ) -> Result<Self, String> {
        let content = live_content(instance, requirements.filter(|_| worlds == Some(instance)))?;
        // The wasm mods a native mod may depend on are beside its folder or the instance's: a build of
        // installed mods stages them outside it, so its game folder is `worlds`, not the staging
        // folder's parent.
        let mut wasm_mods = content.clone();
        if let Some(home) = worlds.filter(|home| *home != instance) {
            wasm_mods.extend(live_content(home, requirements)?.into_iter().filter(|m| {
                let id = &m.package.manifest.id;
                !content.iter().any(|c| c.package.manifest.id == *id)
            }));
        }
        if let Some(after) = replacements {
            let enabled = horizon_platform::mod_package::mod_list::ModList::load(after).enabled;
            for new in
                horizon_platform::mod_package::selection::content_packages(after, &enabled, &[])
            {
                wasm_mods.retain(|old| old.package.manifest.id != new.package.manifest.id);
                wasm_mods.push(new);
            }
        }
        Ok(Self { content, wasm_mods })
    }
}

pub(super) fn lookup(
    directory: &Path,
    marker: &Path,
    target: Target,
    revision: &str,
    left_out: &[LeftOut],
) -> Option<About> {
    (marker.is_file() && directory.join(target.binary()).is_file())
        .then(|| about_in(directory))
        .flatten()
        .filter(|record| {
            record.target == target
                && record.horizon == revision
                && left_out
                    .iter()
                    .all(|left| record.left_out.iter().any(|old| old.id == left.id))
                // A failed compile is remembered until the inputs change. Fit exclusions,
                // on the other hand, must still be warranted by today's SDK check.
                && record.left_out.iter().all(|old| {
                    // One without its reason is from a launcher that refused more mods.
                    !matches!(old.why, Why::Unfit(_) | Why::Newer(_) | Why::DidNotBuild(None))
                        || left_out.iter().any(|left| left.id == old.id)
                })
        })
}
