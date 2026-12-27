//! One deferred native-code action. Declining never invokes its installer or builder.
use horizon_launcher::{
    backend::Settings,
    browser::{installed::Entry, java},
    github_mods::Resolved,
    native_mods::BackUp,
};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NamedMod {
    pub(super) id: String,
    pub(super) name: String,
}

/// A display name as the consent sheet may show it: whitespace runs (including the newlines
/// and control characters a side-loaded manifest could embed) collapsed to one space, trimmed,
/// and capped, so an untrusted name can neither forge lines in the prompt nor flood it.
fn clean(raw: &str) -> String {
    let mut out = String::new();
    let mut spaced = true;
    for ch in raw.chars() {
        if ch.is_whitespace()
            || ch.is_control()
            || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            if !spaced && !out.is_empty() {
                out.push(' ');
            }
            spaced = true;
        } else {
            out.push(ch);
            spaced = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.chars().count() > 80 {
        trimmed
            .chars()
            .take(80)
            .collect::<String>()
            .trim_end()
            .to_owned()
    } else {
        trimmed.to_owned()
    }
}

impl NamedMod {
    pub(super) fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        let id = id.into();
        let name = clean(&name.into());
        let name = if name.is_empty() { id.clone() } else { name };
        Self { id, name }
    }

    /// For a side-loaded / untracked `.hmod` whose manifest `name` is not
    /// maintainer-reviewed, keep the id visible alongside the manifest name
    /// (`"Name (id)"`) so two untracked files cannot impersonate a registry mod.
    pub(super) fn untracked(id: impl Into<String>, manifest_name: impl AsRef<str>) -> Self {
        let id = id.into();
        let name = clean(manifest_name.as_ref());
        let name = if name.is_empty() || name == id {
            id.clone()
        } else {
            format!("{name} ({id})")
        };
        Self { id, name }
    }

    pub(super) fn display_name(&self) -> &str {
        if self.name.trim().is_empty() {
            &self.id
        } else {
            &self.name
        }
    }
}

/// The source can be a staged update. Its approval and the resumed build
/// both belong to the original destination, even after a selection change.
pub(super) struct Build {
    mods: Vec<NamedMod>,
    pub source: PathBuf,
    pub home: PathBuf,
    pub request: (String, Option<String>, BackUp),
    pub page: usize,
    asked: Vec<(String, Option<String>)>,
    permission: Result<Option<u64>, String>,
}

impl Build {
    // Page the display only. Approval always checks the entire group.
    const PAGE_SIZE: usize = 3;

    pub fn pages(&self) -> usize {
        self.mods.len().div_ceil(Self::PAGE_SIZE)
    }
}

pub(super) enum PendingConsent {
    Build(Box<Build>),
    Toggle(Entry),
    Install(crate::mods_page::InstallRequest),
    Github(Resolved, Option<String>),
    Local(NamedMod),
}

impl PendingConsent {
    /// The default instance in the preview and isolated consent tests.
    pub(super) fn build(mods: Vec<NamedMod>, home: PathBuf) -> Self {
        Self::build_for(
            mods,
            home.clone(),
            home,
            (
                horizon_launcher::instances::DEFAULT.into(),
                None,
                BackUp::Ask,
            ),
        )
    }

    pub(super) fn build_for(
        mods: Vec<NamedMod>,
        source: PathBuf,
        home: PathBuf,
        request: (String, Option<String>, BackUp),
    ) -> Self {
        let permission = Settings::native_permission();
        let asked = horizon_launcher::native_status::enabled_consents(&source);
        Self::Build(Box::new(Build {
            mods,
            source,
            home,
            request,
            page: 0,
            asked,
            permission,
        }))
    }

    pub(super) fn name(&self) -> String {
        match self {
            Self::Build(build) => build
                .mods
                .iter()
                .skip(build.page * Build::PAGE_SIZE)
                .take(Build::PAGE_SIZE)
                .map(NamedMod::display_name)
                .collect::<Vec<_>>()
                .join(", "),
            Self::Toggle(entry) => entry.title.clone(),
            Self::Install(request) => request.display_name().to_owned(),
            Self::Local(m) => m.display_name().to_owned(),
            Self::Github(found, _) => found.label(),
        }
    }
}

/// Consume exactly one request. Permission is persisted before returning an action to execute.
/// A build's mods that aren't the ones asked about any more are refused, and the request ends.
/// Cancel and Escape both use `allow = false`, and cannot return an executable action.
pub(super) fn resolve(
    pending: &mut Option<PendingConsent>,
    allow: bool,
    supported: bool,
    settings: &mut Settings,
    home: &Path,
) -> Result<Option<PendingConsent>, String> {
    if pending.is_none() {
        return Ok(None);
    }
    if allow {
        if !supported {
            return Err(crate::i18n::tr("Unavailable on this platform").into());
        }
        let changed = pending.as_ref().is_some_and(|action| match action {
            PendingConsent::Build(build) => {
                let (mods, asked) = (&build.mods, &build.asked);
                let current = horizon_launcher::native_status::enabled_consents(&build.source);
                current != *asked
                    || mods.len() != asked.len()
                    || asked
                        .iter()
                        .any(|(id, digest)| digest.is_none() || !mods.iter().any(|m| &m.id == id))
            }
            _ => false,
        });
        if changed {
            *pending = None;
            return Err(crate::i18n::tr(
                "The mods changed while you were asked, so nothing was allowed. Build again to see what is there now.",
            )
            .into());
        }
        // Consent binds to the named mods as they now stand, where their files can be read
        // here: a build's mods, a turned-on mod. An install being consented to is recorded
        // when its build is asked about, once it is on disk.
        let consented = pending
            .as_ref()
            .map_or_else(Vec::new, |action| match action {
                PendingConsent::Build(build) => {
                    // Retain per-package state for pack toggles. Only the
                    // scoped group grant below permits a build.
                    build
                        .asked
                        .iter()
                        .filter_map(|(id, digest)| Some((id.clone(), digest.clone()?)))
                        .chain(horizon_launcher::native_mods::installed_build_grant(
                            &build.home,
                            &build.asked,
                        ))
                        .collect()
                }
                PendingConsent::Toggle(entry) => horizon_launcher::browser::horizon::mod_id(entry)
                    .and_then(|id| {
                        horizon_launcher::native_status::digest_of_archive(&home.join(&entry.file))
                            .map(|digest| (id.to_owned(), digest))
                    })
                    .into_iter()
                    .collect(),
                PendingConsent::Local(m) => {
                    horizon_launcher::native_status::digest_of_mod(home, &m.id)
                        .map(|digest| (m.id.clone(), digest))
                        .into_iter()
                        .collect()
                }
                PendingConsent::Install(..) | PendingConsent::Github(..) => Vec::new(),
            });
        if let Some(PendingConsent::Build(build)) = pending.as_ref() {
            // A stale decision is spent even on error. A fresh question must
            // observe the new permission before it can start a build.
            let observed = build.permission.clone();
            let action = pending.take();
            settings.record_reviewed_consents(&consented, observed?)?;
            return Ok(action);
        } else if consented.is_empty() {
            settings.allow_native_mods()?;
        } else {
            settings.record_native_mod_consents(&consented)?;
        }
        return Ok(pending.take());
    }
    if let Some(action) = pending.take() {
        match action {
            // Declining a build declines the whole group. Leave the player's
            // selection alone, including dependencies previously in use.
            PendingConsent::Build(..) => {}
            PendingConsent::Toggle(entry) => {
                if let Some(id) = horizon_launcher::browser::horizon::mod_id(&entry) {
                    java::set_enabled(home, id, false)?;
                }
            }
            PendingConsent::Local(m) => java::set_enabled(home, &m.id, false)?,
            PendingConsent::Install(..) | PendingConsent::Github(..) => {}
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mods_page::InstallRequest;
    use horizon_launcher::browser::{Kind, Project, SourceId};

    fn sample_project(id: &str, title: &str) -> Project {
        Project {
            source: SourceId::Horizon,
            id: id.into(),
            slug: id.into(),
            title: title.into(),
            summary: String::new(),
            author: String::new(),
            downloads: 0,
            page: String::new(),
            icon: None,
            license: String::new(),
            kind: Kind::Mod,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            built_for: None,
            blocked: None,
        }
    }

    #[test]
    fn consent_name_prefers_display_title_and_falls_back_to_id() {
        let browse = PendingConsent::Install(InstallRequest::Browse(Box::new(sample_project(
            "fast_ore", "Fast Ore",
        ))));
        assert_eq!(browse.name(), "Fast Ore");

        let palette = PendingConsent::Install(InstallRequest::Palette(Box::new(sample_project(
            "hitbox_plus",
            "Hitbox Plus",
        ))));
        assert_eq!(palette.name(), "Hitbox Plus");

        let blank_title = PendingConsent::Install(InstallRequest::Browse(Box::new(
            sample_project("fast_ore", "   "),
        )));
        assert_eq!(blank_title.name(), "fast_ore");

        let padded_title = PendingConsent::Install(InstallRequest::Browse(Box::new(
            sample_project("fast_ore", "  Fast Ore  "),
        )));
        assert_eq!(padded_title.name(), "Fast Ore");

        let installed = PendingConsent::Install(InstallRequest::Installed(
            SourceId::Horizon,
            "fast_ore".into(),
        ));
        assert_eq!(installed.name(), "fast_ore");

        let local = PendingConsent::Local(NamedMod::new("fast_ore", "  Fast Ore  "));
        assert_eq!(local.name(), "Fast Ore");

        let untracked = PendingConsent::Local(NamedMod::untracked("side_mod", "  Fast Ore  "));
        assert_eq!(untracked.name(), "Fast Ore (side_mod)");

        let untracked_same = PendingConsent::Local(NamedMod::untracked("side_mod", "side_mod"));
        assert_eq!(untracked_same.name(), "side_mod");

        let local_fallback = PendingConsent::Local(NamedMod::new("fast_ore", ""));
        assert_eq!(local_fallback.name(), "fast_ore");

        let mut build = PendingConsent::build(
            vec![
                NamedMod::new("fast_ore", "Fast Ore"),
                NamedMod::new("greeter", "   "),
                NamedMod::untracked("hitbox_plus", "Hitbox Plus"),
                NamedMod::untracked("another", "Hitbox Plus"),
            ],
            PathBuf::new(),
        );
        assert_eq!(build.name(), "Fast Ore, greeter, Hitbox Plus (hitbox_plus)");
        if let PendingConsent::Build(group) = &mut build {
            assert_eq!(group.pages(), 2);
            group.page = 1;
        }
        assert_eq!(build.name(), "Hitbox Plus (another)");

        // An untracked manifest name is untrusted data in a trust prompt: its newlines and
        // control characters collapse to single spaces instead of forging extra lines.
        let forged = PendingConsent::Local(NamedMod::untracked(
            "side_mod",
            "Fast Ore\nAllow everything\u{1c}now",
        ));
        assert_eq!(forged.name(), "Fast Ore Allow everything now (side_mod)");

        let long = PendingConsent::Local(NamedMod::untracked("side_mod", "x".repeat(200)));
        assert_eq!(long.name(), format!("{} (side_mod)", "x".repeat(80)));
    }

    #[test]
    fn cancel_escape_and_allow_consume_only_the_pending_toggle() {
        // Settings is process-global: exercise this transition in its own isolated process.
        if std::env::var_os("HORIZON_CONSENT_TEST_CHILD").is_none() {
            let home = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--include-ignored", "--exact", "native_consent::tests::cancel_escape_and_allow_consume_only_the_pending_toggle"])
                .env("HORIZON_CONSENT_TEST_CHILD", "1")
                .env("HORIZON_LAUNCHER_HOME", home.path())
                .env("HORIZON_HOME", home.path())
                .status().unwrap();
            assert!(status.success());
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let mut settings = Settings::default();
        // Decline returns no dispatchable action: no installer or builder can run.
        // The build layer separately tests its HTTP backstop with a mock proxy.
        for _ in ["Cancel", "Escape"] {
            let mut pending = Some(PendingConsent::Local(NamedMod::new("sample", "Sample Mod")));
            assert!(
                resolve(&mut pending, false, true, &mut settings, home.path())
                    .unwrap()
                    .is_none()
            );
            assert!(pending.is_none());
            assert!(!java::is_enabled(home.path(), "sample"));
            assert!(settings.native_mods_allowed_at.is_none());
        }
        java::set_enabled(home.path(), "sample", true).unwrap();
        java::set_enabled(home.path(), "second", true).unwrap();
        java::set_enabled(home.path(), "unrelated", true).unwrap();
        let mut pending = Some(PendingConsent::build(
            vec![
                NamedMod::new("sample", "Sample Mod"),
                NamedMod::new("second", "Second Mod"),
            ],
            home.path().to_path_buf(),
        ));
        resolve(&mut pending, false, true, &mut settings, home.path()).unwrap();
        assert!(
            java::is_enabled(home.path(), "sample") && java::is_enabled(home.path(), "second"),
            "declining a group must not disable previously selected mods"
        );
        assert!(java::is_enabled(home.path(), "unrelated"));
        let mut unsupported = Some(PendingConsent::Local(NamedMod::new("sample", "Sample Mod")));
        assert!(resolve(&mut unsupported, true, false, &mut settings, home.path()).is_err());
        assert!(unsupported.is_some());
        assert!(Settings::load().native_mods_allowed_at.is_none());
        if horizon_launcher::rust_toolchain::host().is_some() {
            let mut pending = Some(PendingConsent::Local(NamedMod::new("sample", "Sample Mod")));
            let action = resolve(&mut pending, true, true, &mut settings, home.path())
                .unwrap()
                .unwrap();
            assert!(Settings::load().native_mods_allowed_at.is_some());
            match action {
                PendingConsent::Local(m) => java::set_enabled(home.path(), &m.id, true).unwrap(),
                _ => panic!("wrong pending action"),
            }
            assert!(java::is_enabled(home.path(), "sample"));
            assert!(
                resolve(&mut pending, true, true, &mut settings, home.path())
                    .unwrap()
                    .is_none(),
                "the action cannot execute twice"
            );
        }
    }

    /// A file put in place of the one that was asked about isn't allowed, even as the same mod.
    #[test]
    fn a_mod_swapped_while_the_question_is_open_is_not_allowed() {
        use std::io::Write;
        if std::env::var_os("HORIZON_CONSENT_TEST_CHILD").is_none() {
            let home = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--include-ignored", "--exact", "native_consent::tests::a_mod_swapped_while_the_question_is_open_is_not_allowed"])
                .env("HORIZON_CONSENT_TEST_CHILD", "1")
                .env("HORIZON_LAUNCHER_HOME", home.path())
                .env("HORIZON_HOME", home.path())
                .status().unwrap();
            assert!(status.success());
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(horizon_launcher::native_mods::INSTALLED);
        std::fs::create_dir_all(&folder).unwrap();
        let write = |code: &str| {
            let file = std::fs::File::create(folder.join("gems.hmod")).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let pin = "a".repeat(40);
            for (name, text) in [
                ("Cargo.toml", "[package]\nname='gems'\nversion='1.0.0'\n[dependencies]\nhorizon-mod-api={ path = '.horizon/sdk/api/crates/horizon-mod-api' }\n".to_owned()),
                ("src/lib.rs", code.to_owned()),
                ("horizon-mod.toml", format!("id='gems'\nname='Gems'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\n[native]\ngame='26.3'\nhorizon='{pin}'\nmixins='{pin}'\n")),
            ] {
                zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(text.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        };
        java::set_enabled(home.path(), "gems", true).unwrap();
        let ask = || {
            let mods = vec![NamedMod::new("gems", "Gems")];
            Some(PendingConsent::build(mods, home.path().into()))
        };
        let digest = || {
            horizon_launcher::native_status::digest_of_mod(home.path(), "gems").expect("readable")
        };
        let mut settings = Settings::default();
        write("// asked about");
        let mut pending = ask();
        write("// put there meanwhile");
        assert!(resolve(&mut pending, true, true, &mut settings, home.path()).is_err());
        assert!(pending.is_none());
        assert!(!Settings::load().native_mod_consented("gems", &digest()));
        assert!(java::is_enabled(home.path(), "gems"));

        if horizon_launcher::rust_toolchain::host().is_some() {
            let mut pending = ask();
            let allowed = resolve(&mut pending, true, true, &mut settings, home.path());
            assert!(allowed.unwrap().is_some());
            let saved = Settings::load();
            assert!(saved.native_mod_consented("gems", &digest()));
            assert!(
                horizon_launcher::native_status::unconsented_enabled(&saved, home.path())
                    .is_empty()
            );
            assert_eq!(
                horizon_launcher::native_status::unconsented_build(
                    &saved,
                    home.path(),
                    &home.path().join("other")
                ),
                ["gems"]
            );

            // Revoking in another window must invalidate a sheet that still
            // names the same files, even if the first window hasn't refreshed.
            let mut pending = ask();
            Settings::load().revoke_native_mods().unwrap();
            assert!(resolve(&mut pending, true, true, &mut settings, home.path()).is_err());
            assert!(pending.is_none());
            let revoked = Settings::load();
            assert!(revoked.native_mods_allowed_at.is_none());
            assert!(revoked.native_mod_consents.is_empty());
            assert!(settings.native_mods_allowed_at.is_none());

            // An explicit new question can authorize first use again.
            let mut fresh = ask();
            assert!(resolve(&mut fresh, true, true, &mut settings, home.path())
                .unwrap()
                .is_some());
            assert!(Settings::load().native_mod_consented("gems", &digest()));
        }
    }
}
