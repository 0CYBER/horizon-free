//! Registry discovery, not a build or an update. The index vouches for a native release's
//! exact pin, not for compatibility with any other build: that takes the release's own file.
//! The newest eligible releases are checked in turn, up to [`compared`]'s bound, until one fits:
//! an install gets that one. Every other row is a read of known results.
use super::*;
use crate::instances::Instance;
use crate::native_mods::{fit::NoFit, sdk_cache::LocalFit};
use horizon_platform::mod_package::manifest;
use std::collections::BTreeMap;
use std::sync::{LazyLock, OnceLock};

/// Only the rows the Versions tab displays need a report.
pub const VISIBLE_VERSIONS: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Fits,
    /// A native trial build or a check of the downloaded Wasm file is still needed.
    Untested,
    Incompatible,
    Unchecked,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fits => tr("Fits this game"),
            Self::Untested => crate::native_mods::fit::untested(),
            Self::Incompatible => tr("Doesn't fit this game"),
            Self::Unchecked => tr("Unchecked"),
        }
    }

    /// Whether an install may take a release with this answer.
    pub(super) fn installs(self) -> bool {
        matches!(self, Self::Fits | Self::Untested)
    }
}

fn pin(v: &index::Version) -> Option<&str> {
    v.native_pin()
}

fn exact_pin(v: &index::Version, build: &str, game: Option<&str>) -> bool {
    pin(v) == Some(build) && ordinary_game(&v.game, game.unwrap_or(GAME))
}

fn target(p: &index::Project, v: &index::Version) -> BuildTarget {
    match p.kind {
        index::Kind::NativeMod => pin(v)
            .map(|id| BuildTarget::Native(Build::read(id)))
            .unwrap_or(BuildTarget::Unknown),
        _ => BuildTarget::Content(v.api.clone()),
    }
}

/// At most this many releases of a mod are downloaded to find one that fits.
const MOST_COMPARED: usize = 8;
/// And no older one once this much would be downloaded for the mod.
const MOST_BYTES: u64 = 32 << 20;

/// The releases of `offered` (newest first) worth comparing by their files. An exact pin needs no
/// file, so it is found however old it is ([`exact`]).
pub(super) fn compared<'a>(
    offered: &[&'a index::Version],
) -> impl Iterator<Item = &'a index::Version> {
    let mut bytes = 0u64;
    let offered: Vec<_> = offered.iter().copied().take(MOST_COMPARED).collect();
    offered.into_iter().enumerate().map_while(move |(i, v)| {
        bytes = bytes.saturating_add(v.file.size);
        (i == 0 || bytes <= MOST_BYTES).then_some(v)
    })
}

/// The newest of `offered` made for exactly this build.
pub(super) fn exact<'a>(
    offered: &[&'a index::Version],
    build: &LocalFit,
) -> Option<&'a index::Version> {
    let mut offered = offered.iter().copied();
    let game = build.game_release();
    offered.find(|v| exact_pin(v, &build.commit, game.as_deref()))
}

/// Whether the game this operation is for takes the installed release `v`, whose file is `path`.
/// One that can't be compared now isn't said to be broken.
pub(super) fn plays(p: &index::Project, v: &index::Version, path: PathBuf) -> bool {
    let target = crate::game_shader_api::wasm_target();
    let build = target.as_ref().and_then(|target| target.native());
    build.is_none_or(|build| {
        !matches!(
            fits(p, v, build, || Ok(path)),
            Ok(Some(Verdict::Incompatible | Verdict::Unchecked))
        )
    })
}

/// The build native mods are compared with in this operation; None when they can't be.
pub(super) fn game<'a>(mut offered: impl Iterator<Item = &'a index::Version>) -> Option<String> {
    let target = crate::game_shader_api::wasm_target()?;
    let build = target.native()?;
    build.prepare();
    let game = build.sdk_game()?;
    if offered.any(|v| !ordinary_game(&v.game, &game)) {
        return None;
    }
    Some(format!(
        "{} {} {:?}",
        build.commit,
        build.sdk_id()?,
        build.not_built
    ))
}

/// Whether this session's checks already showed that no release of native mod `p` an install
/// would consider fits the game played.
pub(super) fn ruled_out(
    index: &Index,
    p: &index::Project,
    plays: &crate::native_fit::Plays,
) -> bool {
    let target = crate::game_shader_api::wasm_target();
    let build = target.as_ref().and_then(|target| target.native());
    let Some(build) = build.filter(|build| build.commit == plays.revision) else {
        return false;
    };
    let Some(sdk) = build.sdk_id() else {
        return false;
    };
    let game = build.sdk_game();
    let offered: Vec<_> = eligible(index, p).collect();
    // Older releases past the bound weren't read: they may fit.
    !offered.is_empty()
        && compared(&offered).count() == offered.len()
        && exact(&offered, build).is_none()
        && compared(&offered).all(|v| {
            let answer = known(p, v, &build.commit, Some(&sdk), None, game.as_deref());
            found(p, v, build, answer) == Verdict::Incompatible
        })
}

/// Why no release of `p` can be installed on `build`; `newest` is the newest one offered.
pub(super) fn none_fits(p: &index::Project, newest: &index::Version, build: &LocalFit) -> String {
    NoFit::read(&p.name, pin(newest).unwrap_or_default(), &build.commit).text()
}

/// Why nothing is installed when no release of `p` can be compared with the game.
pub(super) fn not_checked(p: &index::Project) -> String {
    trf(
        "Couldn't check whether {mod} fits this Horizon version. Try again when you are online.",
        &[("mod", &p.name)],
    )
}

/// Why nothing is installed when the newest `read` releases of `p` don't fit `build` and there are
/// more ([`compared`]).
pub(super) fn none_found(p: &index::Project, read: usize, build: &LocalFit) -> String {
    trf(
        "None of the newest {count} versions of {mod} fits {build}. Older ones weren't checked.",
        &[
            ("count", &read.to_string()),
            ("mod", &p.name),
            ("build", &build.shown()),
        ],
    )
}

/// Session only: a disk cache edited by another process must not supply a positive answer.
/// Include the checked file's identity and signing context as well as both SHA-256s.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    project: String,
    native: bool,
    version: String,
    game: String,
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
            game: v.game.clone(),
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

/// [`Verdict::Unchecked`] here is an answer too: the package doesn't say what it uses, so it can't
/// be compared and a build leaves it out. None: the check failed, and is made again.
type Answers = Mutex<HashMap<Key, Arc<OnceLock<Option<Verdict>>>>>;
static ANSWERS: LazyLock<Answers> = LazyLock::new(Default::default);

fn cached(key: &Key) -> Option<Verdict> {
    *ANSWERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(key)?
        .get()?
}

fn check(key: &Key, read: impl FnOnce() -> Option<Verdict>) -> Option<Verdict> {
    let cell = ANSWERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(key.clone())
        .or_default()
        .clone();
    let result = *cell.get_or_init(read);
    // Later searches can retry interrupted downloads.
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
) -> Option<Verdict> {
    let dir = tempfile::tempdir().ok()?;
    let file = &version_of(&loaded.index, p, v).files[0];
    let path = fetch(file, dir.path(), &loaded.files, &|_| {}).ok()?;
    index::check_file(&loaded.index, p, v, &path).ok()?;
    judge_file(&path, build)
}

fn judge_file(path: &Path, build: &LocalFit) -> Option<Verdict> {
    use crate::native_mods::fit::Verdict as Native;
    let verdict = build.judge(index::native::Bundle::read(path).ok()?)?;
    Some(match verdict {
        Native::NoList { .. }
        | Native::Patch {
            unchecked: true, ..
        } => Verdict::Unchecked,
        Native::Untested { .. } => Verdict::Untested,
        v if v.usable() => Verdict::Fits,
        _ => Verdict::Incompatible,
    })
}

/// `answer` for release `v`, given what the build played found: one it was tried with and left out
/// doesn't fit.
fn found(p: &index::Project, v: &index::Version, build: &LocalFit, answer: Verdict) -> Verdict {
    match answer {
        Verdict::Untested if build.did_not_build(&p.id, &v.version) => Verdict::Incompatible,
        answer => answer,
    }
}

/// Whether native release `v` fits `build`, for an install: by its pin, by an answer known this
/// session, else by the file `get` gives, already checked against the index. `Ok(None)`: `build`
/// can't be compared with now.
pub(super) fn fits(
    p: &index::Project,
    v: &index::Version,
    build: &LocalFit,
    get: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<Option<Verdict>, String> {
    if exact_pin(v, &build.commit, build.game_release().as_deref()) {
        return Ok(Some(Verdict::Fits));
    }
    if !build.prepare() {
        return Ok(None);
    }
    if !build
        .sdk_game()
        .is_some_and(|game| ordinary_game(&v.game, &game))
    {
        // Its comparison may depend on historical SDK evidence. A later install must
        // compare the verified file again using that operation's current SDK evidence.
        let path = get()?;
        return Ok(judge_file(&path, build).map(|answer| found(p, v, build, answer)));
    }
    let key = Key::new(p, v, &build.commit, build.sdk_id().as_deref());
    let answer = match cached(&key) {
        Some(answer) => Some(answer),
        None => {
            let path = get()?;
            check(&key, || judge_file(&path, build))
        }
    };
    Ok(answer.map(|answer| found(p, v, build, answer)))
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

pub(super) fn known(
    p: &index::Project,
    v: &index::Version,
    build: &str,
    sdk: Option<&str>,
    api: Option<&str>,
    game: Option<&str>,
) -> Verdict {
    match p.kind {
        index::Kind::Mod => match api {
            // Older entries can contain Wasm even when the index has no Wasm metadata.
            // The install can still be offered, with inspect() checking the downloaded package.
            Some(line)
                if v.api == line
                    && line == manifest::API
                    && !ordinary_game(&v.game, game.unwrap_or(GAME)) =>
            {
                Verdict::Untested
            }
            Some(line) if v.api == line && line == manifest::API => Verdict::Fits,
            Some(_) => Verdict::Incompatible,
            None => Verdict::Unchecked,
        },
        index::Kind::NativeMod if !native_release(p, v) => Verdict::Unchecked,
        index::Kind::NativeMod if exact_pin(v, build, game) => Verdict::Fits,
        index::Kind::NativeMod
            if sdk.is_some() && game.is_some_and(|g| ordinary_game(&v.game, g)) =>
        {
            cached(&Key::new(p, v, build, sdk)).unwrap_or(Verdict::Unchecked)
        }
        _ => Verdict::Unchecked,
    }
}

/// A candidate belongs to a specific checked release, not just a search result's project id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer(Key);

impl Offer {
    /// Use the selected build's verified release and, for content and Wasm, its content API.
    /// The staged install checks the package manifest against the index's API.
    fn for_earlier(p: &index::Project, v: &index::Version, build: &LocalFit) -> Option<Self> {
        let target_game = build.game_release()?;
        (index::earlier_release(&v.game, &target_game)
            && (p.kind != index::Kind::Mod || build.content_api.as_deref() == Some(v.api.as_str())))
        .then(|| Self(Key::new(p, v, &build.commit, None)))
    }

    pub fn native(&self) -> bool {
        self.0.native
    }

    /// The exact release to name before a player agrees to an earlier-release install.
    pub fn earlier_release(&self) -> Option<(&str, &str)> {
        needs_api_match(&self.0.game).then_some((self.0.version.as_str(), self.0.game.as_str()))
    }
}

pub struct About {
    pub lines: Vec<String>,
    /// The release the selected build would get, which can be older than the
    /// first eligible release in the index.
    pub dependencies: Vec<Dependency>,
    pub verdict: Verdict,
    pub offer: Option<Offer>,
    pub checking: bool,
    reports: Vec<Arc<Report>>,
    labels: Vec<Line>,
}

impl About {
    /// Repaint a cached search result without another download, SDK lookup or
    /// compatibility check. A row can still be held by the previous frame.
    pub fn refresh_language(&mut self) {
        self.lines = self.labels.iter().map(Line::text).collect();
        for report in &mut self.reports {
            let report = Arc::make_mut(report);
            report.target = report.label.label();
        }
    }

    pub fn report(&self, version: &Version) -> Option<&Arc<Report>> {
        let sha = version.file()?.sha256.as_ref()?;
        self.reports
            .iter()
            .find(|r| r.sha256 == *sha && r.version == version.id)
    }

    /// An earlier-release action belongs to both the displayed version and its exact file.
    pub fn earlier_offer(&self, version: &Version) -> Option<&Offer> {
        self.report(version)?.earlier_offer.as_ref()
    }
}

#[derive(Clone)]
pub struct Report {
    version: String,
    sha256: String,
    pub target: String,
    label: BuildTarget,
    pub verdict: Verdict,
    groups: [Vec<ReportBuild>; 3],
    earlier_offer: Option<Offer>,
}

#[derive(Clone)]
enum ReportBuild {
    Other(Build),
    Selected(Build),
    Unknown,
}

impl ReportBuild {
    fn label(&self) -> String {
        match self {
            Self::Other(build) => build.label(),
            Self::Selected(build) => trf("{build} (selected)", &[("build", &build.label())]),
            Self::Unknown => tr("Selected build").to_owned(),
        }
    }
}

impl Report {
    pub fn details(&self) -> String {
        let names = |group: &[ReportBuild]| {
            if group.is_empty() {
                tr("None").to_owned()
            } else {
                group
                    .iter()
                    .map(ReportBuild::label)
                    .collect::<Vec<_>>()
                    .join(", ")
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

/// The release [`Browser::candidate`] picked, and what an install may go by.
struct Candidate<'a> {
    version: &'a index::Version,
    verdict: Verdict,
    offer: Option<Offer>,
    /// A download can still answer this.
    checking: bool,
}

/// The releases of `p` this game may get, newest first ([`installable`] is the first).
fn eligible<'a>(
    index: &'a Index,
    p: &'a index::Project,
) -> impl Iterator<Item = &'a index::Version> {
    p.versions
        .iter()
        .filter(|v| super::fits(index, p, v) && missing_dependency_for(index, p, v).is_none())
}

/// Snapshot for a search page. Share the verified local surface between its checks.
pub struct Browser {
    loaded: Loaded,
    build: Option<LocalFit>,
    others: std::cell::OnceCell<BTreeMap<String, (String, String, String)>>,
}

impl Browser {
    pub fn new(instance: Option<&Instance>) -> Result<Self, String> {
        Ok(Self {
            loaded: loaded()?,
            build: instance.and_then(LocalFit::for_instance),
            others: Default::default(),
        })
    }

    /// What is known of release `v` for the selected build, or found out now with `download`.
    /// None: not known.
    fn answer(&self, p: &index::Project, v: &index::Version, download: bool) -> Option<Verdict> {
        let build = self.build.as_ref()?;
        let sdk = build.sdk_id();
        let sdk = sdk.as_deref();
        let game = build.game_release();
        match known(
            p,
            v,
            &build.commit,
            sdk,
            build.content_api.as_deref(),
            game.as_deref(),
        ) {
            Verdict::Unchecked
                if native_release(p, v)
                    && ordinary_game(&v.game, game.as_deref().unwrap_or(GAME)) => {}
            known => return Some(found(p, v, build, known)),
        }
        // With no signed release yet, an ordinary candidate can still be checked after prepare.
        // Do not consult the session cache until we know which release this SDK describes.
        game.as_deref()?;
        let key = Key::new(p, v, &build.commit, Some(sdk?));
        let answer = cached(&key).or_else(|| {
            download
                .then(|| check(&key, || judge(&self.loaded, p, v, build)))
                .flatten()
        });
        answer.map(|answer| found(p, v, build, answer))
    }

    /// The release an install would get: of a native mod, the newest that fits the selected
    /// build, else the newest that only a build can tell about. When there is neither, the
    /// newest one and why.
    fn candidate<'a>(&'a self, p: &'a index::Project, download: bool) -> Option<Candidate<'a>> {
        let index = &self.loaded.index;
        let newest = installable(index, p)?;
        let found = |version, verdict: Verdict, checking| {
            let offer = self.build.as_ref().filter(|_| verdict.installs());
            Some(Candidate {
                version,
                verdict,
                offer: offer.map(|b| Offer(Key::new(p, version, &b.commit, b.sdk_id().as_deref()))),
                checking,
            })
        };
        let Some(build) = &self.build else {
            return found(newest, Verdict::Unchecked, false);
        };
        if p.kind != index::Kind::NativeMod {
            let answer = self.answer(p, newest, false);
            return found(newest, answer.unwrap_or(Verdict::Unchecked), false);
        }
        let offered: Vec<_> = eligible(index, p)
            .filter(|v| native_release(p, v))
            .collect();
        // An arbitrary HTTPS test index isn't a verified list. Only a pinned registry or
        // a deliberately local fixture with local files may initiate background downloads.
        let files = &self.loaded.files;
        let allowed = |v: &index::Version| {
            files.list.is_some() || (files.local && v.file.url.starts_with("file://"))
        };
        // Older releases past the bound aren't read: that isn't an answer.
        let mut untested = None;
        let mut unknown = compared(&offered).count() < offered.len() || offered.is_empty();
        for v in compared(&offered) {
            let Some(verdict) = self.answer(p, v, download && allowed(v)) else {
                let comparable = build.sdk_id().is_some() || build.fetchable();
                if !download && allowed(v) && comparable {
                    return found(newest, Verdict::Unchecked, true);
                }
                // Nothing older stands in for a release that couldn't be read.
                if build.sdk_id().is_some() {
                    return match untested {
                        Some(v) => found(v, Verdict::Untested, false),
                        None => found(newest, Verdict::Unchecked, false),
                    };
                }
                unknown = true;
                break;
            };
            if verdict == Verdict::Fits {
                return found(v, verdict, false);
            }
            if verdict == Verdict::Untested {
                untested.get_or_insert(v);
            }
            unknown |= verdict != Verdict::Incompatible;
        }
        match exact(&offered, build) {
            Some(v) => found(v, Verdict::Fits, false),
            None if untested.is_some() => {
                found(untested.unwrap_or(newest), Verdict::Untested, false)
            }
            None if unknown => found(newest, Verdict::Unchecked, false),
            None => found(newest, Verdict::Incompatible, false),
        }
    }

    /// Opening a project can offer a named earlier release without downloading it.
    fn earlier_offer(&self, p: &index::Project, v: &index::Version) -> Option<Offer> {
        let build = self.build.as_ref()?;
        let index = &self.loaded.index;
        if !needs_api_match(&v.game)
            || !fits_explicitly(index, p, v)
            || missing_dependency_for(index, p, v).is_some()
        {
            return None;
        }
        Offer::for_earlier(p, v, build)
    }

    fn earlier_candidate<'a>(&'a self, p: &'a index::Project) -> Option<Candidate<'a>> {
        p.versions.iter().find_map(|version| {
            self.earlier_offer(p, version).map(|offer| Candidate {
                version,
                verdict: Verdict::Untested,
                offer: Some(offer),
                checking: false,
            })
        })
    }

    /// Fetches what comparing mods with the selected build reads, once there is one to compare.
    pub fn prepare(&self) {
        if let Some(build) = &self.build {
            build.prepare();
        }
    }

    /// The command palette never starts a download while the player types.
    pub fn offer(&self, id: &str) -> Option<Offer> {
        let p = self.loaded.index.project(id)?;
        self.candidate(p, false)?.offer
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
                let Some(offer) = self.candidate(p, false).and_then(|c| c.offer) else {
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
        self.about_project(id, download, false)
    }

    pub fn about_opened(&self, id: &str, download: bool) -> Option<About> {
        self.about_project(id, download, true)
    }

    fn about_project(&self, id: &str, download: bool, opened: bool) -> Option<About> {
        let index = &self.loaded.index;
        let p = index.project(id)?;
        let mut labels = trust(index, p);
        if !matches!(p.kind, index::Kind::NativeMod | index::Kind::Mod) {
            let lines = labels.iter().map(Line::text).collect();
            return Some(About {
                lines,
                dependencies: details_dependencies(index, p),
                verdict: Verdict::Unchecked,
                offer: None,
                checking: false,
                reports: Vec::new(),
                labels,
            });
        }
        let ordinary = self.candidate(p, download);
        let candidate = if opened
            && ordinary
                .as_ref()
                .is_none_or(|c| !c.checking && c.offer.is_none())
        {
            self.earlier_candidate(p).or(ordinary)
        } else {
            ordinary
        };
        let Candidate {
            version,
            verdict,
            offer,
            checking,
        } = candidate?;
        labels.push(Line::Target(target(p, version)));
        if installable(index, p).is_some_and(|newest| newest.version != version.version) {
            labels.push(Line::Fallback(version.version.clone(), verdict));
        }
        if let (index::Kind::NativeMod, Verdict::Incompatible, Some(build)) =
            (&p.kind, verdict, &self.build)
        {
            labels.push(Line::Incompatible(Box::new(NoFit::read(
                &p.name,
                pin(version).unwrap_or_default(),
                &build.commit,
            ))));
        }
        let reports = self.reports(p, opened);
        let lines = labels.iter().map(Line::text).collect();
        Some(About {
            lines,
            dependencies: dependencies_of(index, version),
            verdict,
            offer,
            reports,
            labels,
            checking,
        })
    }

    fn reports(&self, p: &index::Project, opened: bool) -> Vec<Arc<Report>> {
        let others = self.others.get_or_init(|| {
            self.build
                .as_ref()
                .map(LocalFit::other_builds)
                .unwrap_or_default()
        });
        let mut builds: BTreeMap<_, _> = others
            .keys()
            .map(|id| (id.clone(), ReportBuild::Other(Build::read(id))))
            .collect();
        if p.kind == index::Kind::NativeMod {
            for id in p.versions.iter().filter_map(pin) {
                builds
                    .entry(id.to_owned())
                    .or_insert_with(|| ReportBuild::Other(Build::read(id)));
            }
        }
        if let Some(build) = &self.build {
            builds.insert(
                build.commit.clone(),
                ReportBuild::Selected(Build::read(&build.commit)),
            );
        }
        let selected = self.build.as_ref();
        let selected_sdk = selected.and_then(LocalFit::sdk_id);
        let selected_game = selected.and_then(LocalFit::game_release);
        p.versions
            .iter()
            .take(VISIBLE_VERSIONS)
            .map(|v| {
                let mut groups: [Vec<ReportBuild>; 3] = Default::default();
                let mut verdict = Verdict::Unchecked;
                if selected.is_none() {
                    groups[2].push(ReportBuild::Unknown);
                }
                let blocked = !v.targets_explicitly(&p.kind, GAME)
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
                        let sdk = match current {
                            Some(_) => selected_sdk.as_deref(),
                            None => other.map(|(sdk, _, _)| sdk.as_str()),
                        };
                        let api = current
                            .and_then(|b| b.content_api.as_deref())
                            .or_else(|| other.map(|(_, api, _)| api.as_str()));
                        let game = match current {
                            Some(_) => selected_game.as_deref(),
                            None => other.map(|(_, _, game)| game.as_str()),
                        };
                        let known = known(p, v, id, sdk, api, game);
                        current.map_or(known, |build| found(p, v, build, known))
                    };
                    if current.is_some() {
                        verdict = result;
                    }
                    groups[match result {
                        Verdict::Fits => 0,
                        Verdict::Incompatible => 1,
                        Verdict::Untested | Verdict::Unchecked => 2,
                    }]
                    .push(label.clone());
                }
                let label = target(p, v);
                Arc::new(Report {
                    version: v.version.clone(),
                    sha256: v.file.sha256.clone(),
                    target: label.label(),
                    label,
                    verdict,
                    groups,
                    earlier_offer: if opened {
                        self.earlier_offer(p, v)
                    } else {
                        None
                    },
                })
            })
            .collect()
    }
}

/// Re-resolve the instance and revalidate the offer against the current verified index before
/// installation. Never silently substitute another release, build or a different kind of mod.
/// A content mod's own file decides whether this build loads it: when it can't, the newest
/// older release that can is installed. `refusal` is asked before an installed mod
/// is replaced by an older version of it.
pub fn install(
    offer: &Offer,
    home: &Path,
    refusal: Refusal<'_>,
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
    let loaded = &browser.loaded;
    let p = loaded.index.project(&offer.0.project).ok_or_else(changed)?;
    let earlier = offer.earlier_release().is_some();
    let target = earlier.then(crate::game_shader_api::wasm_target).flatten();
    let v = if earlier {
        p.versions
            .iter()
            .find(|v| {
                v.version == offer.0.version
                    && v.file.sha256 == offer.0.sha256
                    && fits_explicitly(&loaded.index, p, v)
            })
            .ok_or_else(changed)?
    } else if offer.native() {
        // The release offered, even when a newer one came out since: that is an update.
        eligible(&loaded.index, p)
            .find(|v| v.version == offer.0.version && v.file.sha256 == offer.0.sha256)
            .ok_or_else(changed)?
    } else {
        if browser.offer(&offer.0.project).as_ref() != Some(offer) {
            return Err(changed());
        }
        newest(&loaded.index, p)?
    };
    if earlier
        && !browser
            .build
            .as_ref()
            .is_some_and(|build| Offer::for_earlier(p, v, build).as_ref() == Some(offer))
    {
        return Err(changed());
    }
    let check_fit = |current: &crate::instances::Instance| -> Result<(), String> {
        if current.id != instance.id || current.home != home {
            return Err(changed());
        }
        let build = LocalFit::cached_instance(current).ok_or_else(changed)?;
        let sdk = build.sdk_id();
        if earlier {
            if Offer::for_earlier(p, v, &build).as_ref() != Some(offer) {
                return Err(changed());
            }
            if offer.native() {
                let compared = target
                    .as_ref()
                    .and_then(|t| t.native())
                    .and_then(LocalFit::sdk_id);
                if compared.is_none() || compared != sdk {
                    return Err(changed());
                }
            }
            return Ok(());
        }
        let sdk = sdk.as_deref();
        let game = build.game_release();
        let known = known(
            p,
            v,
            &build.commit,
            sdk,
            build.content_api.as_deref(),
            game.as_deref(),
        );
        if Key::new(p, v, &build.commit, sdk) != offer.0 || !found(p, v, &build, known).installs() {
            return Err(changed());
        }
        Ok(())
    };
    if offer.native() && !earlier {
        check_fit(&instance)?;
    }
    // Checked again right before publishing, with the instances store locked so that pin changes
    // stay serialized with the file, settings and receipt commit.
    let unchanged = || {
        let (lock, current) = crate::instances::lock_selected()?;
        check_fit(&current).map(|()| lock)
    };
    let pick = Pick {
        exact: (earlier || offer.native()).then_some(v),
        back: Some(refusal),
    };
    let (index, files) = (&loaded.index, &loaded.files);
    install_planned(index, files, p, home, pick, unchanged, progress)
}

#[cfg(test)]
pub(super) mod tests;
