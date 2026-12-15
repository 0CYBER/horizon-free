//! Modpacks: import a Java modpack (a Modrinth `.mrpack`, a CurseForge zip, an instance folder),
//! show what Horizon runs of it, port that on this computer from the player's own downloads, and
//! play it as a profile of its own (docs/modpacks.md).
//!
//! Each pack lives in `ports/<slug>/` in the game's home: the work folder `horizon-port-pack`
//! writes (pack.json, inventory, the jars, the carried-over mods, the coverage report) and
//! `home/`, the profile's own saves and options. Nothing is uploaded or shared: mod jars are
//! often All Rights Reserved, so the ports stay on the player's machine.
use crate::backend;
use crate::browser::horizon::pack as horizon_pack;
use crate::other_launchers::{self, Found};
use crate::sources::{Folders, Os};
use horizon_port_pack::{
    datapacks,
    fetch::{Fetched, How},
    import::Pack,
    pipeline::{self, Log},
    report::{self, Row, Status},
    resourcepacks::{self, Report as ResourceReport, State},
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where imported packs live.
pub fn ports_dir() -> PathBuf {
    backend::game_home().join("ports")
}

/// Stage downloads in the system temp folder so relocation never copies them.
pub fn downloads() -> Result<tempfile::TempDir, String> {
    tempfile::Builder::new()
        .prefix("horizon-modpack-download-")
        .tempdir()
        .map_err(|e| e.to_string())
}

/// A pack's folder name: its name in lowercase words joined by dashes.
pub fn slug(name: &str) -> String {
    let words: Vec<String> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let slug = if words.is_empty() {
        "pack".to_string()
    } else {
        words.join("-")
    };
    if crate::servers::device_slug(&slug) {
        format!("{slug}-1")
    } else {
        slug
    }
}

/// An imported pack, as its work folder has it.
pub struct Imported {
    pub slug: String,
    pub work: PathBuf,
    pub pack: Pack,
    pub rows: Vec<Row>,
    pub fetched: Fetched,
    /// The carried-over mods the profile loads.
    pub mods: Vec<PathBuf>,
    /// Mods left off, with why: a ported one an earlier one owns a namespace of, or one whose
    /// jar only CurseForge serves (CurseForge downloads coming soon).
    pub left_off: Vec<String>,
    /// The mods the port step gets and carries over (content, data tier).
    pub portable: usize,
    /// Ordinary resource packs staged for this profile; enabling them is the player's choice.
    pub resourcepacks: usize,
    /// Index-listed resource packs the port step can obtain (separate from Java mods).
    pub indexed_resources: usize,
    /// Data packs from jars that hold nothing else; new worlds in the profile start with them.
    pub datapacks: usize,
}

impl Imported {
    pub fn can_play(&self) -> bool {
        !self.mods.is_empty() || self.resourcepacks > 0 || self.datapacks > 0
    }
    pub fn can_port(&self) -> bool {
        self.portable > 0 || self.indexed_resources > 0
    }
    pub fn title(&self) -> &str {
        if self.pack.name.is_empty() {
            &self.slug
        } else {
            &self.pack.name
        }
    }
    pub fn count(&self, status: Status) -> usize {
        self.rows.iter().filter(|r| r.status == status).count()
    }
    /// "Minecraft 1.21.1 · neoforge 21.1.259 · 496 mods".
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.pack.minecraft.is_empty() {
            parts.push(format!("Minecraft {}", self.pack.minecraft));
        }
        if !self.pack.loader.is_empty() {
            parts.push(format!("{} {}", self.pack.loader, self.pack.loader_version));
        }
        parts.push(crate::i18n::trf(
            "{count} files",
            &[(
                "count",
                &self.rows.len().max(self.pack.files.len()).to_string(),
            )],
        ));
        parts.join("  ·  ")
    }
    /// The plain headline above the numbers, in the launcher's language: how much of the pack
    /// comes over and what does not. The same lines as `horizon_port_pack::report::Summary::lines`
    /// (a test keeps the English equal); none for a pack with no mod to port.
    pub fn headline(&self) -> Vec<String> {
        use crate::i18n::{tr, trf};
        let s = report::summary(&self.rows);
        let n = |count: usize| count.to_string();
        let mut lines = Vec::new();
        if s.needing == 0 {
            return lines;
        }
        lines.push(trf(
            "{carried} of {total} mods that need porting come over as content (blocks, items and \
             structures); their own code does not run.",
            &[("carried", &n(s.carried)), ("total", &n(s.needing))],
        ));
        if s.ready + s.blocked + s.later > 0 {
            lines.push(trf(
                "Not yet: {ready} are content mods Port can carry over, {blocked} need mod support \
                 Horizon does not have yet (machines, menus, behaviour, mobs, dimensions, client \
                 features), {later} are not sorted yet (not identified, or waiting on other mods or \
                 other work).",
                &[
                    ("ready", &n(s.ready)),
                    ("blocked", &n(s.blocked)),
                    ("later", &n(s.later)),
                ],
            ));
        }
        if s.partial > 0 {
            lines.push(
                tr("Partial means part of a mod came over, but something is left out, differs from \
                    the original or has not been checked yet.")
                .to_string(),
            );
        }
        lines
    }
    /// What getting the jars did, in one line, or None before it ran.
    pub fn jars(&self) -> Option<String> {
        if self.fetched.files.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        for (how, what) in [
            (How::Downloaded, "downloaded"),
            (How::Local, "copied from your folder"),
            (How::Present, "already here"),
            (
                How::NeedsKey,
                "only on CurseForge (CurseForge downloads coming soon: choose your installed \
                 instance instead)",
            ),
            (How::NotFound, "not found"),
            (How::Failed, "failed"),
        ] {
            let n = self.fetched.count(how);
            if n > 0 {
                parts.push(format!("{n} {}", crate::i18n::tr(what)));
            }
        }
        Some(crate::i18n::trf(
            "Jars: {summary}.",
            &[("summary", &parts.join(", "))],
        ))
    }
}

/// A row's plain explanation in the launcher's language. Unknown sentences from older or
/// newer reports keep their text; technical details remain untouched.
pub fn row_plain(row: &Row) -> String {
    use crate::i18n::{tr, trf};
    let plain = match row.plain.as_str() {
        "Its blocks and items came over and passed Horizon's checks; the mod's own code is not run." => {
            tr(
                "Its blocks and items came over and passed Horizon's checks; the mod's own code is not run.",
            )
        }
        "Part of it came over, but something is left out, differs from the original or has not been checked yet; the technical detail says what." => {
            tr(
                "Part of it came over, but something is left out, differs from the original or has not been checked yet; the technical detail says what.",
            )
        }
        "It does not come over yet." => tr("It does not come over yet."),
        "Nothing to port: Horizon has it built in or does not need it." => {
            tr("Nothing to port: Horizon has it built in or does not need it.")
        }
        "Horizon cannot tell yet what this mod does (it needs its jar or a reviewed entry), so it cannot say whether it will come over." => {
            tr(
                "Horizon cannot tell yet what this mod does (it needs its jar or a reviewed entry), so it cannot say whether it will come over.",
            )
        }
        "It joins other mods together, so it waits until those are ported." => {
            tr("It joins other mods together, so it waits until those are ported.")
        }
        "Content only (blocks, items, structures). Its jar is here, but it has not been carried over yet." => {
            tr(
                "Content only (blocks, items, structures). Its jar is here, but it has not been carried over yet.",
            )
        }
        "Content only (blocks, items, structures). It can come over once its jar is here." => {
            tr("Content only (blocks, items, structures). It can come over once its jar is here.")
        }
        "Needs what blocks and items do when used, placed, broken or ticked, which Horizon's mod API cannot run from a mod yet, so it does not come over." => {
            tr(
                "Needs what blocks and items do when used, placed, broken or ticked, which Horizon's mod API cannot run from a mod yet, so it does not come over.",
            )
        }
        "Needs machine-style features (block entities, menus, item, fluid and energy handling, networking) that Horizon's mod API does not have yet, so it does not come over." => {
            tr(
                "Needs machine-style features (block entities, menus, item, fluid and energy handling, networking) that Horizon's mod API does not have yet, so it does not come over.",
            )
        }
        "Needs mobs, custom rendering and models, dimensions or new game hooks that Horizon's mod API does not have yet, so it does not come over." => {
            tr(
                "Needs mobs, custom rendering and models, dimensions or new game hooks that Horizon's mod API does not have yet, so it does not come over.",
            )
        }
        "Needs the game's client interfaces (keys, targeting, inventory reading, interface, rendering), so it does not come over yet." => {
            tr(
                "Needs the game's client interfaces (keys, targeting, inventory reading, interface, rendering), so it does not come over yet.",
            )
        }
        "Horizon has not worked out what this mod needs yet." => {
            tr("Horizon has not worked out what this mod needs yet.")
        }
        "A library other mods build on. Horizon's mod API and SDK take its place, so there is nothing to port." => {
            tr(
                "A library other mods build on. Horizon's mod API and SDK take its place, so there is nothing to port.",
            )
        }
        "It makes the game faster. Horizon's own engine does that, so there is nothing to port." => {
            tr(
                "It makes the game faster. Horizon's own engine does that, so there is nothing to port.",
            )
        }
        "Pack tooling or a game feature that Horizon already has, so there is nothing to port." => {
            tr(
                "Pack tooling or a game feature that Horizon already has, so there is nothing to port.",
            )
        }
        "Built into Horizon already, so there is nothing to port." => {
            tr("Built into Horizon already, so there is nothing to port.")
        }
        "Nothing to port." => tr("Nothing to port."),
        "Made for Minecraft 1.20 or older: Horizon ports mods made for 1.21 and later." => {
            tr("Made for Minecraft 1.20 or older: Horizon ports mods made for 1.21 and later.")
        }
        "Shader packs are not converted yet." => tr("Shader packs are not converted yet."),
        "Copied as a resource pack; Horizon has not checked how it renders. Turn it on in the game's Resource Packs screen." => {
            tr(
                "Copied as a resource pack; Horizon has not checked how it renders. Turn it on in the game's Resource Packs screen.",
            )
        }
        "Not downloaded yet; Port gets it." => tr("Not downloaded yet; Port gets it."),
        "Horizon could not use this resource pack yet; the technical detail says why." => {
            tr("Horizon could not use this resource pack yet; the technical detail says why.")
        }
        other => other,
    };
    let waiting = match row.waiting {
        0 => return plain.to_owned(),
        1 => tr("It also waits for 1 mod it depends on that is not ported yet.").to_owned(),
        n => trf(
            "It also waits for {count} mods it depends on that are not ported yet.",
            &[("count", &n.to_string())],
        ),
    };
    format!("{plain} {waiting}")
}

/// Reads the pack in `work`.
pub fn load(work: &Path) -> Result<Imported, String> {
    #[cfg(test)]
    tests::LOADS.with(|loads| loads.set(loads.get() + 1));
    let pack: Pack = pipeline::read_json(&work.join("pack.json"))?;
    let rows: Vec<Row> = pipeline::read_json(&work.join("coverage.json")).unwrap_or_default();
    let records: Vec<horizon_port_pack::inventory::Record> =
        pipeline::read_json(&work.join("inventory.json")).unwrap_or_default();
    let (mods, mut left_off) = pipeline::loadable(&carried(work));
    let fetched = Fetched::load(work);
    left_off.extend(
        fetched
            .files
            .iter()
            .filter(|o| o.how == How::NeedsKey)
            .map(|o| format!("{}: CurseForge downloads coming soon", o.key)),
    );
    let resources = ResourceReport::load(work);
    let profile: ResourceReport =
        pipeline::read_json(&work.join("profile-resourcepacks.json")).unwrap_or_default();
    for (path, outcome) in resources.files.iter().chain(&profile.files) {
        if matches!(
            outcome.state,
            State::Conflict | State::Failed | State::Missing | State::Unsupported
        ) {
            left_off.push(format!("{path}: {:?}: {}", outcome.state, outcome.detail));
        }
    }
    left_off.sort();
    left_off.dedup();
    let resourcepacks = resourcepacks::available(work).len();
    let indexed_resources = pack
        .files
        .iter()
        .filter(|f| f.kind() == "resourcepacks" && f.client != "unsupported")
        .count();
    // A mod the carry found made for 1.20 or older is not one the port step can carry over.
    let old: std::collections::BTreeSet<&str> = rows
        .iter()
        .filter(|r| r.old_layout)
        .map(|r| r.key.as_str())
        .collect();
    let portable = records
        .iter()
        .filter(|r| pipeline::portable(r) && !old.contains(r.key.as_str()))
        .count();
    Ok(Imported {
        resourcepacks,
        indexed_resources,
        datapacks: datapacks::installed(work),
        slug: work
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        work: work.to_path_buf(),
        pack,
        rows,
        fetched,
        mods,
        left_off,
        portable,
    })
}

/// Every imported pack, by name.
pub fn list() -> Vec<Imported> {
    list_in(&ports_dir())
}

pub(crate) fn list_in(ports: &Path) -> Vec<Imported> {
    let mut packs: Vec<Imported> = fs::read_dir(ports)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| load(&e.path()).ok())
        .collect();
    packs.sort_by_key(|p| p.title().to_ascii_lowercase());
    packs
}

/// An imported pack as a list of instances names it.
pub(crate) struct Listed {
    pub slug: String,
    pub title: String,
    pub work: PathBuf,
}

/// The packs [`list_in`] loads, by their `pack.json` alone: an instance list is read on the
/// window's thread, and a pack's reports and carried mods can be tens of thousands of files
/// (#18074).
pub(crate) fn listed_in(ports: &Path) -> Vec<Listed> {
    listed_results(ports)
        .into_iter()
        .flatten()
        .flatten()
        .collect()
}

pub(crate) fn listed_checked_in(ports: &Path) -> Result<Vec<Listed>, String> {
    listed_results(ports)?.collect()
}

fn listed_results(
    ports: &Path,
) -> Result<impl Iterator<Item = Result<Listed, String>> + '_, String> {
    Ok(pack_folders(ports)?.map(|work| read_listed(work?)))
}

pub(crate) fn read_listed(work: PathBuf) -> Result<Listed, String> {
    let pack: Pack = pipeline::read_json(&work.join("pack.json"))?;
    let slug = work
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let title = if pack.name.is_empty() {
        slug.clone()
    } else {
        pack.name
    };
    Ok(Listed { slug, title, work })
}

/// Missing pack roots are empty. A directory belongs to the scan once it has a manifest.
/// Use symlink metadata so a dangling manifest link still reaches the reader and reports an error.
pub(crate) fn pack_folders(
    dir: &Path,
) -> Result<impl Iterator<Item = Result<PathBuf, String>> + '_, String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => Some(entries),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !dir.is_symlink() => None,
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    };
    Ok(entries.into_iter().flatten().filter_map(move |entry| {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => return Some(Err(format!("{}: {e}", dir.display()))),
        };
        let path = entry.path();
        match fs::metadata(&path) {
            Ok(meta) if !meta.is_dir() => return None,
            Ok(_) => {}
            Err(e) => return Some(Err(format!("{}: {e}", path.display()))),
        }
        let manifest = path.join("pack.json");
        match fs::symlink_metadata(&manifest) {
            Ok(_) => Some(Ok(path)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => Some(Err(format!("{}: {e}", manifest.display()))),
        }
    }))
}

/// The carried-over mods in a work folder (`mods/<id>/carry/` with its manifest).
pub fn carried(work: &Path) -> Vec<PathBuf> {
    let mut mods: Vec<PathBuf> = fs::read_dir(work.join("mods"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join("carry"))
        .filter(|c| c.join("horizon-mod.toml").is_file())
        .collect();
    mods.sort();
    mods
}

/// The work folder for importing `name`: `ports/<slug>/`, except that an
/// import laid down before slugs avoided Windows device names keeps its
/// folder (`ports/con`) when its recorded pack name matches — or recorded
/// only a fallback (`modlist` or empty, the names `import` replaces with the
/// file stem) — re-importing it retains its jars and ports instead of
/// starting a second profile at `ports/con-1`. Fresh imports always take
/// the safe slug.
fn work_dir_in(ports: &Path, name: &str) -> PathBuf {
    let slug = slug(name);
    if let Some(legacy) = slug.strip_suffix("-1") {
        if crate::servers::device_slug(legacy) {
            let dir = ports.join(legacy);
            let existing: Option<Pack> = pipeline::read_json(&dir.join("pack.json")).ok();
            if existing.is_some_and(|pack| {
                pack.name == name || pack.name.is_empty() || pack.name == "modlist"
            }) {
                return dir;
            }
        }
    }
    ports.join(slug)
}

/// Imports the pack at `path` into `ports/<slug>/` and writes its coverage report from
/// metadata (Modrinth answers by file hash; nothing is downloaded yet). Importing the same pack
/// again keeps the jars and ports it already has.
pub fn import(path: &Path, log: Log) -> Result<Imported, String> {
    let pack = horizon_port_pack::import::import(path)?;
    let name = if pack.name.is_empty() || pack.name == "modlist" {
        path.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        pack.name.clone()
    };
    let work = work_dir_in(&ports_dir(), &name);
    log(format!("Importing {name} into {}", work.display()));
    pipeline::import(path, &work, log)?;
    pipeline::inventory(&work, false, log)?;
    pipeline::report(&work, log)?;
    prepare_resourcepacks(&work);
    load(&work)
}

/// Ports what this computer can: the portable mods' jars (from `from` when the player has them,
/// else the pack's links or Modrinth), carried over for `resources`, then the report again.
pub fn port(
    work: &Path,
    resources: Option<&Path>,
    from: Option<&Path>,
    log: Log,
) -> Result<Imported, String> {
    pipeline::port(
        work,
        resources,
        from,
        horizon_addresses::MODPACK_DOWNLOAD_HOSTS,
        log,
    )?;
    prepare_resourcepacks(work);
    load(work)
}

/// What the mod browser does with a modpack: imports it, then ports what this computer can
/// (from the pack's links and Modrinth), so it plays straight away. A port that fails leaves the
/// pack imported; the error says so.
pub fn import_and_port(
    path: &Path,
    resources: Option<&Path>,
    log: Log,
) -> Result<Imported, String> {
    let pack = import(path, log)?;
    if !pack.can_port() {
        return Ok(pack);
    }
    port(&pack.work, resources, None, log)
        .map_err(|e| format!("{} is imported, but porting it failed: {e}", pack.title()))
}

/// One line on what an import and port gave: the mods carried over and the ones that weren't.
pub fn outcome(pack: &Imported) -> String {
    let not = pack.count(Status::NotYet);
    format!(
        "{} is imported{}: {} of its {} files carried over ({} ported, {} partly), {} don't \
         yet, {} aren't needed{}. {} resource packs available; enable them in Resource Packs. {} data packs on in new worlds. Its list says why.",
        pack.title(),
        if pack.mods.is_empty() && pack.datapacks == 0 {
            ""
        } else {
            " and ported"
        },
        pack.count(Status::Ported) + pack.count(Status::Partial),
        pack.rows.len(),
        pack.count(Status::Ported),
        pack.count(Status::Partial),
        not,
        pack.count(Status::NotNeeded),
        match pack.left_off.len() {
            0 => String::new(),
            n => format!("; {n} are left off (listed under the pack)"),
        },
        pack.resourcepacks,
        pack.datapacks,
    )
}

/// Removes an imported pack: its jars, ports and the profile's saves.
pub fn remove(work: &Path) -> Result<(), String> {
    if horizon_pack::is_pack(work) {
        return horizon_pack::remove(work);
    }
    if work.parent() != Some(ports_dir().as_path()) {
        return Err(format!("{} is not an imported pack", work.display()));
    }
    fs::remove_dir_all(work).map_err(|e| format!("{}: {e}", work.display()))
}

/// The profile's own game home: saves, options.txt, logs.
pub fn profile_home(work: &Path) -> PathBuf {
    work.join("home")
}

/// Turns the game's command into this pack's profile: its own home (the player's options.txt
/// copied in the first time, so keys and video settings carry over) and its carried-over mods.
/// A modpack from Horizon's registry (`horizon-packs/<id>/`) plays its own profile the same way.
pub fn apply_profile(cmd: &mut Command, work: &Path) -> Result<(), String> {
    let parent = work.parent();
    if parent == Some(ports_dir().as_path()) {
        read_listed(work.to_owned())?;
    } else if parent == Some(horizon_pack::packs_dir().as_path()) || horizon_pack::is_pack(work) {
        return horizon_pack::apply(cmd, work);
    }
    // Only mods that load together: the game would refuse the later of two sharing a namespace.
    let (mods, _) = pipeline::loadable(&carried(work));
    if mods.is_empty()
        && resourcepacks::available(work).is_empty()
        && datapacks::installed(work) == 0
    {
        return Err(
            "No content mods, data packs or resource packs are available: port the pack first."
                .into(),
        );
    }
    prepare_resourcepacks(work);
    let home = profile_home(work);
    fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    let options = home.join("options.txt");
    let own = backend::game_home().join("options.txt");
    if !options.exists() && own.is_file() {
        let _ = fs::copy(own, &options);
    }
    cmd.current_dir(&home).env("HORIZON_HOME", &home);
    for m in mods {
        cmd.arg("--dev-mod").arg(m);
    }
    Ok(())
}

/// Installs the staged resource packs into the profile. A pack that cannot be installed
/// is logged and left off; it never blocks importing, porting or launching the mods.
fn prepare_resourcepacks(work: &Path) {
    let result = resourcepacks::install(work, &profile_home(work))
        .and_then(|report| pipeline::write_json(&work.join("profile-resourcepacks.json"), &report));
    if let Err(e) = result {
        eprintln!("resource packs not installed: {e}");
    }
}

/// The modpacks other launchers keep on this computer, for the Modpacks page to offer: each
/// instance with a `mods` folder of its own. A profile of the official launcher that plays in the
/// launcher's own folder is the player's everyday game, not a pack, and is left out.
pub fn found_on_this_computer(os: Os, folders: &Folders) -> Vec<Found> {
    other_launchers::scan(os, folders)
        .into_iter()
        .filter(|f| !f.shared && f.game.join("mods").is_dir())
        .collect()
}

/// The folder "Import an instance folder…" takes for `found`: a Prism or MultiMC instance's own
/// folder, whose `mmc-pack.json` names its versions, else its game folder.
pub fn found_folder(found: &Found) -> PathBuf {
    match found.game.parent() {
        Some(dir) if dir.join("mmc-pack.json").is_file() => dir.to_path_buf(),
        _ => found.game.clone(),
    }
}

/// The slug [`import`] gives `found`: imported once, the page opens it instead.
pub fn found_slug(found: &Found) -> String {
    let folder = found_folder(found);
    slug(&folder.file_name().unwrap_or_default().to_string_lossy())
}

/// One line on `found`, in the order of [`Imported::summary`]: the app it came from, then its
/// Minecraft version and loader when its launcher records them.
pub fn found_summary(found: &Found) -> String {
    let mut parts = vec![other_launchers::app_name(found.launcher).to_string()];
    if let Some(minecraft) = &found.minecraft {
        parts.push(format!("Minecraft {minecraft}"));
    }
    if let Some(l) = &found.loader {
        parts.push(format!("{} {}", l.name, l.version));
    }
    parts.join("  ·  ")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    thread_local! {
        /// How many packs [`load`] read on this thread.
        pub(crate) static LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn found_packs_are_other_launchers_instances_with_mods() {
        let root = std::env::temp_dir().join(format!("horizon-found-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let write = |path: &Path, text: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let folders = Folders {
            home: root.join("home"),
            data: root.join("data"),
            config: root.join("config"),
        };
        let cf = root.join("home/Documents/curseforge/minecraft/Instances");
        write(
            &cf.join("All the Mods 10/minecraftinstance.json"),
            r#"{"gameVersion": "1.21.1", "baseModLoader": {"name": "neoforge-21.1.133"}}"#,
        );
        write(&cf.join("All the Mods 10/mods/a.jar"), "jar");
        // Resource packs only: not a modpack.
        write(&cf.join("Packs only/resourcepacks/p.zip"), "zip");
        let prism = root.join("data/PrismLauncher/instances/fabric-1.21");
        write(
            &prism.join("mmc-pack.json"),
            r#"{"components": [{"uid": "net.minecraft", "version": "1.21.1"}]}"#,
        );
        write(
            &prism.join("instance.cfg"),
            "name=My Fabric
",
        );
        write(&prism.join("minecraft/mods/b.jar"), "jar");
        // The official launcher's default profile plays in its own folder, mods and all.
        let official = root.join("data/minecraft");
        write(
            &official.join("launcher_profiles.json"),
            r#"{"profiles": {"a": {"type": "latest-release"}}}"#,
        );
        write(&official.join("mods/c.jar"), "jar");

        let found = found_on_this_computer(Os::MacOs, &folders);
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["My Fabric", "All the Mods 10"]);
        // A Prism instance imports from its own folder, which names its version.
        assert_eq!(found_folder(&found[0]), prism);
        assert_eq!(found_slug(&found[0]), "fabric-1-21");
        assert_eq!(found_folder(&found[1]), cf.join("All the Mods 10"));
        assert_eq!(found_slug(&found[1]), "all-the-mods-10");
        // The slug is the one importing it gives.
        for f in &found {
            let pack = horizon_port_pack::import::import(&found_folder(f)).unwrap();
            assert_eq!(found_slug(f), slug(&pack.name));
        }
        assert_eq!(
            found_summary(&found[0]),
            "Prism Launcher  ·  Minecraft 1.21.1"
        );
        assert_eq!(
            found_summary(&found[1]),
            "CurseForge  ·  Minecraft 1.21.1  ·  neoforge 21.1.133"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn downloads_use_separate_temporary_folders_and_clean_up_on_drop() {
        let first = downloads().unwrap();
        let second = downloads().unwrap();
        assert_eq!(first.path().parent(), Some(std::env::temp_dir().as_path()));
        assert_ne!(first.path(), second.path());
        let finished = first.path().to_owned();
        fs::write(finished.join("pack.mrpack"), b"download").unwrap();
        drop(first);
        assert!(!finished.exists());
        assert!(second.path().is_dir(), "another download stays active");
    }

    #[cfg(unix)]
    #[test]
    fn checked_pack_scan_reports_dangling_links() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("pack");
        fs::create_dir(&work).unwrap();
        let manifest = work.join("pack.json");
        symlink(work.join("missing.json"), &manifest).unwrap();
        let error = listed_checked_in(root.path()).err().unwrap();
        assert!(error.contains(&manifest.display().to_string()), "{error}");

        fs::remove_file(manifest).unwrap();
        let dangling = root.path().join("dangling");
        symlink(root.path().join("missing"), &dangling).unwrap();
        let error = listed_checked_in(root.path()).err().unwrap();
        assert!(error.contains(&dangling.display().to_string()), "{error}");
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("All the Mods 10"), "all-the-mods-10");
        assert_eq!(slug("Create: Above & Beyond!"), "create-above-beyond");
        assert_eq!(slug("  "), "pack");
        assert_eq!(slug("CON"), "con-1");
        assert_eq!(slug("Com1"), "com1-1");
        assert_eq!(slug("console"), "console");
        assert_eq!(slug("com10"), "com10");
    }

    #[test]
    fn a_legacy_device_named_import_keeps_its_folder() {
        let ports = tempfile::tempdir().unwrap();
        // A fresh import of a device-named pack takes the safe slug.
        assert_eq!(work_dir_in(ports.path(), "CON"), ports.path().join("con-1"));
        // On Windows the legacy folder cannot even be created (that is the
        // point of the safe slug): legacy device-named imports only exist
        // off Windows.
        #[cfg(not(windows))]
        {
            // An import laid down under the plain device slug resolves to it
            // when its recorded name matches, so re-importing retains its
            // content.
            let legacy = ports.path().join("con");
            fs::create_dir_all(&legacy).unwrap();
            let write_pack = |name: &str| {
                pipeline::write_json(
                    &legacy.join("pack.json"),
                    &Pack {
                        name: name.into(),
                        ..Pack::default()
                    },
                )
                .unwrap();
            };
            write_pack("CON");
            assert_eq!(work_dir_in(ports.path(), "CON"), legacy);
            // A different pack whose slug is also con-1 does not take it over.
            assert_eq!(
                work_dir_in(ports.path(), "Con 1"),
                ports.path().join("con-1")
            );
            // A fallback-recorded name (`modlist`, replaced by the file stem
            // at import) still resolves to the legacy folder for its stem.
            write_pack("modlist");
            assert_eq!(work_dir_in(ports.path(), "CON"), legacy);
        }
    }

    #[test]
    fn jars_only_curseforge_serves_are_left_off_as_coming_soon() {
        use horizon_port_pack::fetch::Outcome;
        let work = std::env::temp_dir().join(format!("horizon-launcher-cf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();
        pipeline::write_json(&work.join("pack.json"), &Pack::default()).unwrap();
        let fetched = Fetched {
            files: vec![Outcome {
                key: "allthemodium".into(),
                file: "mods/allthemodium.jar".into(),
                how: How::NeedsKey,
                detail: String::new(),
            }],
        };
        pipeline::write_json(&work.join("fetch.json"), &fetched).unwrap();
        let pack = load(&work).unwrap();
        assert_eq!(
            pack.left_off,
            ["allthemodium: CurseForge downloads coming soon"]
        );
        assert!(pack
            .jars()
            .unwrap()
            .contains("CurseForge downloads coming soon"));
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn a_profile_has_its_own_home_and_mods() {
        let root =
            std::env::temp_dir().join(format!("horizon-launcher-pack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let work = root.join("ports/small");
        let mut cmd = Command::new("true");
        assert!(apply_profile(&mut cmd, &work).is_err());
        for (id, namespaces) in [("a", ""), ("b", ""), ("d", "\"a\"")] {
            let carry = work.join("mods").join(id).join("carry");
            fs::create_dir_all(&carry).unwrap();
            fs::write(
                carry.join("horizon-mod.toml"),
                format!(
                    "id = \"{id}\"\nname = \"{id}\"\nversion = \"1\"\napi = \"0.2\"\n\
                     capabilities = [\"registries\"]\nnamespaces = [{namespaces}]\n"
                ),
            )
            .unwrap();
        }
        // Left out: no manifest (c), and one owning a namespace of an earlier mod (d).
        fs::create_dir_all(work.join("mods/c/carry")).unwrap();
        apply_profile(&mut cmd, &work).unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args.len(), 4);
        assert_eq!(
            Path::new(&args[1]),
            work.join("mods").join("a").join("carry")
        );
        assert_eq!(
            Path::new(&args[3]),
            work.join("mods").join("b").join("carry")
        );
        assert_eq!(cmd.get_current_dir(), Some(profile_home(&work).as_path()));
        assert!(profile_home(&work).is_dir());
        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn resource_only_profile_can_play_without_enabling_or_overwriting_packs() {
        let root = std::env::temp_dir().join(format!(
            "horizon-launcher-resource-profile-{}",
            std::process::id()
        ));
        let work = root.join("ports/looks");
        fs::create_dir_all(work.join("resourcepacks/Look")).unwrap();
        fs::write(work.join("resourcepacks/Look/pack.mcmeta"), b"{}").unwrap();
        fs::write(work.join("resourcepacks/look.zip"), b"zip").unwrap();
        pipeline::write_json(&work.join("pack.json"), &Pack::default()).unwrap();
        let home = profile_home(&work);
        fs::create_dir_all(home.join("resourcepacks")).unwrap();
        fs::write(home.join("resourcepacks/look.zip"), b"user edit").unwrap();
        fs::write(home.join("options.txt"), b"resourcePacks:[]\n").unwrap();
        let mut cmd = Command::new("true");
        apply_profile(&mut cmd, &work).unwrap();
        assert_eq!(cmd.get_args().count(), 0);
        assert_eq!(cmd.get_current_dir(), Some(home.as_path()));
        assert!(cmd
            .get_envs()
            .any(|(k, v)| k == "HORIZON_HOME" && v == Some(home.as_os_str())));
        assert!(home.join("resourcepacks/Look/pack.mcmeta").is_file());
        assert_eq!(
            fs::read(home.join("resourcepacks/look.zip")).unwrap(),
            b"user edit"
        );
        assert_eq!(
            fs::read(home.join("options.txt")).unwrap(),
            b"resourcePacks:[]\n"
        );
        let pack = load(&work).unwrap();
        assert!(pack.can_play());
        assert!(!pack.can_port());
        assert_eq!(pack.resourcepacks, 2);
        assert!(pack
            .left_off
            .iter()
            .any(|l| l.contains("Conflict") && l.contains("look.zip")));
        assert!(outcome(&pack).contains("2 resource packs available"));
        apply_profile(&mut Command::new("true"), &work).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_profile_with_only_data_packs_plays_and_its_game_folder_holds_them() {
        let root = std::env::temp_dir().join(format!(
            "horizon-launcher-datapack-profile-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let work = root.join("ports/sky");
        fs::create_dir_all(&work).unwrap();
        pipeline::write_json(&work.join("pack.json"), &Pack::default()).unwrap();
        assert!(!load(&work).unwrap().can_play());
        let pack = datapacks::folder(&work).join("void");
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("pack.mcmeta"), b"{}").unwrap();
        let p = load(&work).unwrap();
        assert!(p.can_play());
        assert_eq!(p.datapacks, 1);
        assert!(outcome(&p).contains("1 data packs on in new worlds"));
        let mut cmd = Command::new("true");
        apply_profile(&mut cmd, &work).unwrap();
        assert_eq!(cmd.get_args().count(), 0);
        // The game finds them in its game folder, the profile's home.
        let home = profile_home(&work);
        assert_eq!(cmd.get_current_dir(), Some(home.as_path()));
        assert!(pack.starts_with(&home));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resource_downloads_enable_port_even_when_no_mods_are_portable() {
        let root = std::env::temp_dir().join(format!(
            "horizon-launcher-resource-index-{}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        let pack = Pack {
            files: vec![horizon_port_pack::import::PackFile {
                path: "resourcepacks/look.zip".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        pipeline::write_json(&root.join("pack.json"), &pack).unwrap();
        let p = load(&root).unwrap();
        assert!(p.can_port());
        assert!(!p.can_play());
        assert_eq!(p.portable, 0);
        assert_eq!(p.indexed_resources, 1);
        fs::remove_dir_all(root).unwrap();
    }

    /// Prominence II (Fabric 1.20.1): of its 29 data-tier content mods the port found 24 made
    /// for 1.20 or older. Those are not carried, so the pack does not list them as portable.
    #[test]
    fn mods_made_for_1_20_are_not_portable() {
        let root = std::env::temp_dir().join(format!(
            "horizon-launcher-old-layout-{}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        pipeline::write_json(&root.join("pack.json"), &Pack::default()).unwrap();
        let record = |key: &str| horizon_port_pack::inventory::Record {
            key: key.into(),
            class: "content".into(),
            tier: "data".into(),
            ..Default::default()
        };
        pipeline::write_json(
            &root.join("inventory.json"),
            &vec![record("old"), record("new")],
        )
        .unwrap();
        let row = |key: &str, old_layout: bool| Row {
            key: key.into(),
            name: key.into(),
            class: "content".into(),
            tier: "data".into(),
            license: String::new(),
            license_kind: "unknown".into(),
            status: Status::NotYet,
            reason: String::new(),
            plain: String::new(),
            waiting: 0,
            old_layout,
        };
        pipeline::write_json(
            &root.join("coverage.json"),
            &vec![row("old", true), row("new", false)],
        )
        .unwrap();
        let p = load(&root).unwrap();
        assert_eq!(p.portable, 1);
        assert!(p.can_port());
        fs::remove_dir_all(root).unwrap();
    }
}
