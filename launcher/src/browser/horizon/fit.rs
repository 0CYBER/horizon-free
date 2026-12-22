//! Registry discovery, not a build or an update. The index vouches for a native release's
//! exact pin, not for compatibility with any other build. Only the newest eligible release
//! may fill that gap by downloading anything. Every older row is a read of known results.
use super::*;
use crate::instances::Instance;
use crate::native_mods::sdk_cache::{self, LocalFit};
use horizon_platform::mod_package::manifest;
use std::collections::BTreeMap;
use std::sync::{LazyLock, OnceLock};

/// Only the rows the Versions tab displays need a report.
pub const VISIBLE_VERSIONS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Fits,
    Incompatible,
    Unchecked,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fits => tr("Fits this game"),
            Self::Incompatible => tr("Doesn't fit this game"),
            Self::Unchecked => tr("Unchecked"),
        }
    }
}

fn pin(v: &index::Version) -> Option<&str> {
    let (build, mixins) = v.api.strip_prefix("native-1/")?.split_once('/')?;
    (manifest::revision(build) && manifest::revision(mixins)).then_some(build)
}

fn name(build: &str) -> String {
    sdk_cache::name_of(build).unwrap_or_else(|| build[..7].to_owned())
}

fn target(p: &index::Project, v: &index::Version) -> String {
    match p.kind {
        index::Kind::NativeMod => pin(v)
            .map(|id| trf("Built for {build}", &[("build", &name(id))]))
            .unwrap_or_else(|| tr("Unknown build").to_owned()),
        _ => trf("Built for content API {api}", &[("api", &v.api)]),
    }
}

/// Session only: a disk cache edited by another process must not supply a positive answer.
/// Include the checked file's identity and signing context as well as both SHA-256s.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    project: String,
    native: bool,
    version: String,
    api: String,
    sha256: String,
    size: u64,
    author: Option<String>,
    signature: Option<String>,
    build: String,
    sdk: Option<String>,
}

impl Key {
    fn new(p: &index::Project, v: &index::Version, build: &str, sdk: Option<&str>) -> Self {
        Self {
            project: p.id.clone(),
            native: p.kind == index::Kind::NativeMod,
            version: v.version.clone(),
            api: v.api.clone(),
            sha256: v.file.sha256.clone(),
            size: v.file.size,
            author: p.key.clone(),
            signature: v.file.signature.clone(),
            build: build.to_owned(),
            sdk: sdk.map(str::to_owned),
        }
    }
}

type Answers = Mutex<HashMap<Key, Arc<OnceLock<Option<bool>>>>>;
static ANSWERS: LazyLock<Answers> = LazyLock::new(Default::default);

fn cached(key: &Key) -> Option<bool> {
    *ANSWERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)?
        .get()?
}

fn check(key: &Key, read: impl FnOnce() -> Option<bool>) -> Option<bool> {
    let cell = ANSWERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key.clone())
        .or_default()
        .clone();
    let result = *cell.get_or_init(read);
    // An interrupted download or missing build data is not a verdict. Let a new search retry.
    if result.is_none() {
        let mut answers = ANSWERS.lock().unwrap_or_else(|e| e.into_inner());
        if answers.get(key).is_some_and(|c| Arc::ptr_eq(c, &cell)) {
            answers.remove(key);
        }
    }
    result
}

fn judge(
    loaded: &Loaded,
    p: &index::Project,
    v: &index::Version,
    build: &LocalFit,
) -> Option<bool> {
    if !build.ready() {
        return None;
    }
    let dir = tempfile::tempdir().ok()?;
    let file = &version_of(&loaded.index, p, v).files[0];
    let path = fetch(file, dir.path(), &loaded.files, &|_| {}).ok()?;
    index::check_file(&loaded.index, p, v, &path).ok()?;
    build.judge(index::native::Bundle::read(&path).ok()?)
}

fn verdict(answer: Option<bool>) -> Verdict {
    match answer {
        Some(true) => Verdict::Fits,
        Some(false) => Verdict::Incompatible,
        None => Verdict::Unchecked,
    }
}

/// Native facts have no side, capabilities or pack requirements in the registry. Never
/// reuse an answer when the listed manifest differs from the one the package check read.
fn native_release(p: &index::Project, v: &index::Version) -> bool {
    p.kind == index::Kind::NativeMod
        && v.side.is_none()
        && v.capabilities.is_empty()
        && v.requires.is_empty()
        && pin(v).is_some()
}

fn known(
    p: &index::Project,
    v: &index::Version,
    build: &str,
    sdk: Option<&str>,
    api: Option<&str>,
) -> Verdict {
    match p.kind {
        index::Kind::Mod => verdict(api.map(|line| v.api == line && line == manifest::API)),
        index::Kind::NativeMod if !native_release(p, v) => Verdict::Unchecked,
        index::Kind::NativeMod if pin(v) == Some(build) => Verdict::Fits,
        index::Kind::NativeMod if sdk.is_some() => verdict(cached(&Key::new(p, v, build, sdk))),
        _ => Verdict::Unchecked,
    }
}

/// A candidate belongs to a specific checked release, not just a search result's project id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer(Key);

impl Offer {
    pub fn native(&self) -> bool {
        self.0.native
    }
}

pub struct About {
    pub lines: Vec<String>,
    pub verdict: Verdict,
    pub offer: Option<Offer>,
    pub checking: bool,
    reports: Vec<Arc<Report>>,
}

impl About {
    pub fn report(&self, version: &Version) -> Option<&Arc<Report>> {
        let sha = version.file()?.sha256.as_ref()?;
        self.reports
            .iter()
            .find(|r| r.sha256 == *sha && r.version == version.id)
    }
}

pub struct Report {
    version: String,
    sha256: String,
    pub target: String,
    pub verdict: Verdict,
    groups: [Vec<String>; 3],
}

impl Report {
    pub fn details(&self) -> String {
        let names = |group: &[String]| {
            if group.is_empty() {
                tr("None").to_owned()
            } else {
                group.join(", ")
            }
        };
        [
            self.target.clone(),
            trf("Fits: {builds}", &[("builds", &names(&self.groups[0]))]),
            trf(
                "Doesn't fit: {builds}",
                &[("builds", &names(&self.groups[1]))],
            ),
            trf(
                "Unchecked: {builds}",
                &[("builds", &names(&self.groups[2]))],
            ),
        ]
        .join("\n\n")
    }
}

/// Snapshot for a search page. Share the verified local surface between its checks.
pub struct Browser {
    loaded: Loaded,
    build: Option<LocalFit>,
    others: std::cell::OnceCell<BTreeMap<String, (String, String)>>,
}

impl Browser {
    pub fn new(instance: Option<&Instance>) -> Result<Self, String> {
        Ok(Self {
            loaded: loaded()?,
            build: instance.and_then(LocalFit::for_instance),
            others: Default::default(),
        })
    }

    fn candidate(
        &self,
        p: &index::Project,
        v: &index::Version,
        download: bool,
    ) -> (Verdict, Option<Offer>, bool) {
        let Some(build) = &self.build else {
            return (Verdict::Unchecked, None, false);
        };
        let sdk = build.sdk_id();
        let mut answer = known(p, v, &build.commit, sdk, build.content_api.as_deref());
        let key = || Key::new(p, v, &build.commit, sdk);
        // An arbitrary HTTPS test index isn't a verified list. Only a pinned registry or
        // a deliberately local fixture with local files may initiate background downloads.
        let files = &self.loaded.files;
        let allowed = files.list.is_some() || (files.local && v.file.url.starts_with("file://"));
        if answer == Verdict::Unchecked && native_release(p, v) && sdk.is_some() && allowed {
            if !download {
                return (answer, None, true);
            }
            answer = verdict(check(&key(), || judge(&self.loaded, p, v, build)));
        }
        (
            answer,
            (answer == Verdict::Fits).then(|| Offer(key())),
            false,
        )
    }

    /// The command palette never starts a download while the player types.
    pub fn offer(&self, id: &str) -> Option<Offer> {
        let p = self.loaded.index.project(id)?;
        let v = installable(&self.loaded.index, p)?;
        self.candidate(p, v, false).1
    }

    /// The palette matches titles in download order. Apply its cap to commands, not
    /// matches: an unchecked result is only actionable if it can be removed.
    pub fn palette(
        &self,
        query: &str,
        installed: &std::collections::HashSet<String>,
    ) -> (Vec<Project>, HashMap<String, Offer>) {
        let index = &self.loaded.index;
        let mut matches: Vec<_> = index
            .projects
            .iter()
            .filter(|p| {
                kind_of(&p.kind) == Some(Kind::Mod) && p.name.to_lowercase().contains(query)
            })
            .collect();
        matches.sort_by_key(|p| std::cmp::Reverse(p.downloads));
        let mut found = Vec::new();
        let mut offers = HashMap::new();
        for p in matches {
            if !installed.contains(&p.id) {
                let Some(offer) = installable(index, p).and_then(|v| self.candidate(p, v, false).1)
                else {
                    continue;
                };
                offers.insert(p.id.clone(), offer);
            }
            found.push(project_of(index, p).expect("filtered to registry mods"));
            if found.len() == 4 {
                break;
            }
        }
        (found, offers)
    }

    pub fn about(&self, id: &str, download: bool) -> Option<About> {
        let index = &self.loaded.index;
        let p = index.project(id)?;
        let mut lines = trust(index, p);
        if !matches!(p.kind, index::Kind::NativeMod | index::Kind::Mod) {
            return Some(About {
                lines,
                verdict: Verdict::Unchecked,
                offer: None,
                checking: false,
                reports: Vec::new(),
            });
        }
        let v = installable(index, p)?;
        let (verdict, offer, checking) = self.candidate(p, v, download);
        lines.push(target(p, v));
        let reports = self.reports(p);
        Some(About {
            lines,
            verdict,
            offer,
            reports,
            checking,
        })
    }

    fn reports(&self, p: &index::Project) -> Vec<Arc<Report>> {
        let others = self.others.get_or_init(|| {
            self.build
                .as_ref()
                .map(LocalFit::other_builds)
                .unwrap_or_default()
        });
        let mut builds: BTreeMap<_, _> = others.keys().map(|id| (id.clone(), name(id))).collect();
        if p.kind == index::Kind::NativeMod {
            for id in p.versions.iter().filter_map(pin) {
                builds.entry(id.to_owned()).or_insert_with(|| name(id));
            }
        }
        if let Some(build) = &self.build {
            builds.insert(
                build.commit.clone(),
                trf("{build} (selected)", &[("build", &name(&build.commit))]),
            );
        }
        let selected = self.build.as_ref();
        p.versions
            .iter()
            .take(VISIBLE_VERSIONS)
            .map(|v| {
                let mut groups: [Vec<String>; 3] = Default::default();
                let mut verdict = Verdict::Unchecked;
                if selected.is_none() {
                    groups[2].push(tr("Selected build").to_owned());
                }
                let blocked = v.game != GAME
                    || !v.capabilities.unknown().is_empty()
                    || self.loaded.index.revoked(&p.id, &v.file.sha256).is_some();
                for (id, label) in &builds {
                    let current = selected.filter(|b| b.commit == *id);
                    let result = if blocked {
                        Verdict::Unchecked
                    } else if current.is_some() && wasm::listed(v).is_some() {
                        Verdict::Incompatible
                    } else {
                        let other = others.get(id);
                        let sdk = current
                            .and_then(LocalFit::sdk_id)
                            .or_else(|| other.map(|o| o.0.as_str()));
                        let api = current
                            .and_then(|b| b.content_api.as_deref())
                            .or_else(|| other.map(|o| o.1.as_str()));
                        known(p, v, id, sdk, api)
                    };
                    if current.is_some() {
                        verdict = result;
                    }
                    groups[match result {
                        Verdict::Fits => 0,
                        Verdict::Incompatible => 1,
                        Verdict::Unchecked => 2,
                    }]
                    .push(label.clone());
                }
                Arc::new(Report {
                    version: v.version.clone(),
                    sha256: v.file.sha256.clone(),
                    target: target(p, v),
                    verdict,
                    groups,
                })
            })
            .collect()
    }
}

/// Re-resolve the instance and revalidate the offer against the current verified index before
/// installation. Never silently substitute a newer release, build or a different kind of mod.
/// A content mod's own file decides whether this build loads it: when it can't, the newest
/// older release that can is installed.
pub fn install(
    offer: &Offer,
    home: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<installed::Entry>, String> {
    let changed =
        || tr("The mod or game build changed. Search again before installing.").to_owned();
    let instance = crate::instances::selected();
    if instance.home != home {
        return Err(changed());
    }
    let _game = crate::game_shader_api::for_home(home);
    let browser = Browser::new(Some(&instance))?;
    if browser.offer(&offer.0.project).as_ref() != Some(offer) {
        return Err(changed());
    }
    let loaded = &browser.loaded;
    let p = loaded.index.project(&offer.0.project).ok_or_else(changed)?;
    let v = newest(&loaded.index, p)?;
    let check_fit = |current: &crate::instances::Instance| -> Result<(), String> {
        if current.id != instance.id || current.home != home {
            return Err(changed());
        }
        let build = LocalFit::cached_instance(current).ok_or_else(changed)?;
        let sdk = build.sdk_id();
        if Key::new(p, v, &build.commit, sdk) != offer.0
            || known(p, v, &build.commit, sdk, build.content_api.as_deref()) != Verdict::Fits
        {
            return Err(changed());
        }
        Ok(())
    };
    if !offer.native() {
        let unchanged = || {
            let (lock, current) = crate::instances::lock_selected()?;
            check_fit(&current).map(|()| lock)
        };
        return install_planned(&loaded.index, &loaded.files, p, home, unchanged, progress);
    }
    // Check before any original-jar download without holding instances.lock across network I/O,
    // then lock the instances store right before publishing so pin changes stay serialized with
    // the file, settings and receipt commit.
    let mut store = None;
    install_version_before_publish(
        Install {
            index: &loaded.index,
            files: &loaded.files,
            project: p,
            version: v,
        },
        home,
        |_| {
            check_fit(&crate::instances::selected())?;
            Ok(Some(true))
        },
        || {
            let (lock, current) = crate::instances::lock_selected()?;
            store = Some(lock);
            check_fit(&current)
        },
        progress,
    )
    .map(|entry| vec![entry])
}

#[cfg(test)]
mod tests;
