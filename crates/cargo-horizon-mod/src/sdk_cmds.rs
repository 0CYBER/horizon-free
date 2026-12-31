//! The commands that read the SDK's data (design §4, design-fit.md 10.2): `check` of a mod
//! folder, `hooks <text>`, `sdk diff <a> <b>`, `fits` and the report `update` prints before it
//! repins. Each reads the pinned build's `surface.json` from `.horizon/sdk/`, or another build's
//! small files through [`crate::sdk_fetch::fetch_build`]; none links the generator's catalog.
use crate::sdk_fetch::{
    Base, PinnedSdk, Trust, ensure_sdk, fetch_build, fetch_predecessor, prepared_sdk,
};
use crate::uses_table::{self, Scanned, surface_of};
use horizon_mod_package::{
    Manifest, Package,
    index::native,
    manifest::{self, MANIFEST, MAX_USES, WasmImports},
    sdk::ChangeNote,
};
use mod_surface::child::ChildEntry;
use mod_surface::uses::{Change, Fit, USES_FILE, UsesTable, fits_with_game};
use mod_surface::{Surface, leaf};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, ExitCode};

/// One searchable record: its id, its doc text and its names in other mod APIs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Record<'s> {
    pub id: &'s str,
    pub doc: &'s str,
    pub counterparts: Vec<String>,
}

/// Every record of `surface` a search reads: hooks only, or every kind with its members.
fn records(surface: &Surface, hooks_only: bool) -> Vec<Record<'_>> {
    let mut out: Vec<Record<'_>> = surface
        .hooks
        .iter()
        .map(|hook| {
            let names = &hook.counterparts;
            let counterparts = names
                .neoforge
                .iter()
                .map(|name| format!("NeoForge: {name}"))
                .chain(names.fabric.iter().map(|name| format!("Fabric: {name}")))
                .chain(names.paper.iter().map(|name| format!("Paper: {name}")))
                .collect();
            Record {
                id: &hook.id,
                doc: &hook.doc,
                counterparts,
            }
        })
        .collect();
    if hooks_only {
        return out;
    }
    for item in &surface.traits {
        out.push(Record {
            id: &item.id,
            doc: &item.doc,
            counterparts: vec![],
        });
        for method in &item.methods {
            out.push(Record {
                id: &method.id,
                doc: &method.doc,
                counterparts: vec![],
            });
        }
    }
    for function in surface.handles.iter().chain(&surface.functions) {
        out.push(Record {
            id: &function.id,
            doc: &function.doc,
            counterparts: vec![],
        });
    }
    for item in &surface.macros {
        out.push(Record {
            id: &item.id,
            doc: &item.doc,
            counterparts: vec![],
        });
    }
    for item in &surface.types {
        out.push(Record {
            id: &item.id,
            doc: &item.doc,
            counterparts: vec![],
        });
    }
    for item in &surface.parts {
        out.push(Record {
            id: &item.id,
            doc: &item.doc,
            counterparts: vec![],
        });
    }
    for item in &surface.capabilities {
        out.push(Record {
            id: &item.id,
            doc: &item.doc,
            counterparts: vec![],
        });
    }
    out
}

/// The records every word of `text` occurs in (id, doc or counterparts, any case): those whose
/// id holds every word first, then those a counterpart completes, then the rest, each by id.
pub(crate) fn search<'s>(surface: &'s Surface, text: &str, hooks_only: bool) -> Vec<Record<'s>> {
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return vec![];
    }
    let mut found: Vec<(u8, Record<'s>)> = records(surface, hooks_only)
        .into_iter()
        .filter_map(|record| {
            let id = record.id.to_lowercase();
            let doc = record.doc.to_lowercase();
            let counterparts = record.counterparts.join(" ").to_lowercase();
            let rank = if words.iter().all(|w| id.contains(w)) {
                0
            } else if words
                .iter()
                .all(|w| id.contains(w) || counterparts.contains(w))
            {
                1
            } else if words
                .iter()
                .all(|w| id.contains(w) || counterparts.contains(w) || doc.contains(w))
            {
                2
            } else {
                return None;
            };
            Some((rank, record))
        })
        .collect();
    found.sort_by(|a, b| (a.0, a.1.id).cmp(&(b.0, b.1.id)));
    found.into_iter().map(|(_, record)| record).collect()
}

/// The first line of a doc text.
fn first_line(doc: &str) -> &str {
    doc.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

const HOOKS_SPEC: crate::cli::Spec = crate::cli::Spec {
    command: "hooks",
    usage: "cargo horizon-mod hooks <text> [--all]",
    flags: &[crate::cli::Flag::bool("--all")],
    positionals: crate::cli::Positionals::at_least(1),
    passthrough: false,
};

const SDK_DIFF_SPEC: crate::cli::Spec = crate::cli::Spec {
    command: "sdk diff",
    usage: "cargo horizon-mod sdk diff <build> <build>",
    flags: &[],
    positionals: crate::cli::Positionals::exact(2),
    passthrough: false,
};

const FITS_SPEC: crate::cli::Spec = crate::cli::Spec {
    command: "fits",
    usage: "cargo horizon-mod fits [<file.hmod>] [--build <name>]…",
    flags: &[crate::cli::Flag::multi("--build")],
    positionals: crate::cli::Positionals::at_most(1),
    passthrough: false,
};

/// `hooks <text> [--all]`: the pinned build's hooks (with `--all`, every record) whose id, doc
/// or counterparts hold every word, offline.
pub(crate) fn hooks(args: &[String]) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    hooks_in(Path::new("."), args, prepared_sdk, &mut out)
}

fn hooks_in(
    project: &Path,
    args: &[String],
    load_sdk: impl FnOnce(&Path) -> Result<PinnedSdk, String>,
    out: &mut impl std::io::Write,
) -> Result<(), String> {
    let parsed = HOOKS_SPEC.parse(args)?;
    let all = parsed.has("--all");
    let text = parsed.positionals().join(" ");
    if text.trim().is_empty() {
        return Err(HOOKS_SPEC.usage.into());
    }
    let sdk = load_sdk(project)?;
    let surface = surface_of(&sdk)?;
    let found = search(surface, &text, !all);
    if found.is_empty() {
        let what = if all { "item" } else { "hook" };
        writeln!(out, "No {what} of {} matches `{text}`.", sdk.name).map_err(|e| e.to_string())?;
        return Ok(());
    }
    for record in &found {
        let names = if record.counterparts.is_empty() {
            String::new()
        } else {
            format!("  ({})", record.counterparts.join(", "))
        };
        writeln!(out, "{}{names}", record.id).map_err(|e| e.to_string())?;
        let line = first_line(record.doc);
        if !line.is_empty() {
            writeln!(out, "    {line}").map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// `sdk diff <a> <b>`: what changed in the surface from build `a` to build `b` (Nightly names
/// or shas). Only each build's small files are read, so a pruned build still answers.
pub(crate) fn sdk(args: &[String]) -> Result<(), String> {
    let Some((command, rest)) = args.split_first() else {
        return Err(SDK_DIFF_SPEC.usage.into());
    };
    if command != "diff" {
        return Err(format!(
            "unknown subcommand `{command}` for `cargo horizon-mod sdk` (expected `diff`)"
        ));
    }
    let parsed = SDK_DIFF_SPEC.parse(rest)?;
    let [a, b] = parsed.positionals() else {
        unreachable!("exact(2) positionals");
    };
    let project = Path::new(".");
    let old = fetch_build(project, a)?;
    let mut new = fetch_build(project, b)?;
    let notes = history(project, &old.build, &mut new);
    println!("{} to {}", old.name, new.name);
    print!(
        "{}",
        diff_text(surface_of(&old)?, surface_of(&new)?, &notes)
    );
    Ok(())
}

/// One verified comparison, named for the SDK carrying it.
struct ReleaseNotes {
    name: String,
    notes: Vec<ChangeNote>,
}

type History = Result<Vec<ReleaseNotes>, String>;

/// Follow exact signed links, not the current release list's order. Only a chain reaching
/// `old` establishes that its notes belong to this move (in particular, not a downgrade).
/// Keep only notes, never all the intervening surfaces. A gap is not an endpoint failure.
fn history(project: &Path, old: &str, new: &mut PinnedSdk) -> History {
    if old == new.build {
        return Ok(Vec::new());
    }
    let base = Base::from_env();
    let trust = std::cell::LazyCell::new(|| Trust::read_stored(&base));
    let mut seen = BTreeSet::from([new.build.clone()]);
    let mut current = new.build.clone();
    let mut previous = new.index.surface.previous.clone();
    let mut step = ReleaseNotes {
        name: new.name.clone(),
        notes: std::mem::take(&mut new.index.surface.notes),
    };
    let mut steps = Vec::new();
    // Bound the expanded report, not just the input: a single long note can name many ids.
    let mut remaining = 16_usize << 20;
    loop {
        for note in &step.notes {
            if note.ids.is_empty() {
                return Err(format!("note without an item in sdk-{current}"));
            }
            let per_id = 128
                + step.name.len()
                + note.why.len()
                + note.migrate.as_ref().map_or(0, String::len);
            for id in &note.ids {
                remaining = remaining
                    .checked_sub(per_id + id.len())
                    .ok_or("migration notes exceed the 16 MiB report limit")?;
            }
        }
        steps.push(step);
        let Some(build) = previous else {
            return Err(format!(
                "sdk-{current} has no predecessor leading to sdk-{old}"
            ));
        };
        if build == old {
            steps.reverse();
            return Ok(steps);
        }
        if !manifest::revision(&build) {
            return Err(format!("invalid predecessor of sdk-{current}"));
        }
        if !seen.insert(build.clone()) {
            return Err(format!("cycle at sdk-{build}"));
        }
        if steps.len() >= 128 {
            return Err(format!("more than 128 SDK comparisons before sdk-{old}"));
        }
        // Both endpoints have already read the lists. Reuse one snapshot, including its
        // kept-only keys offline, while verifying each intermediate entry.
        let trust = trust.as_ref().map_err(Clone::clone)?;
        let sdk = fetch_predecessor(&base, trust, project, &build)
            .map_err(|why| format!("cannot verify sdk-{build}: {why}"))?;
        current = build;
        previous = sdk.index.surface.previous;
        step = ReleaseNotes {
            name: sdk.name,
            notes: sdk.index.surface.notes,
        };
    }
}

/// Keep the endpoint diff's classification and member folding. Deduplicate by text per
/// change, not by build label: the same advice may have been carried forward.
fn diff_text(old: &Surface, new: &Surface, history: &History) -> String {
    let mut diff = mod_surface::diff(old, new);
    let steps = match history {
        Ok(steps) => steps,
        Err(why) => return format!("SDK migration history gap: {why}.\n{}", diff.to_text()),
    };
    for change in &mut diff.changes {
        let mut seen = BTreeSet::new();
        for step in steps {
            for note in &step.notes {
                if note
                    .ids
                    .iter()
                    .any(|id| id == &change.id || change.members.contains(id))
                    && seen.insert((&note.why, &note.migrate))
                {
                    change.notes.push(mod_surface::diff::Note {
                        file: step.name.clone(),
                        why: note.why.clone(),
                        migrate: note.migrate.clone(),
                        refuses_wasm: None,
                        breaks_published: None,
                    });
                }
            }
        }
    }
    diff.to_text()
}

/// What `fits` judges: the package's or the folder's table, or why the question does not apply.
enum Subject {
    Table {
        name: String,
        table: UsesTable,
        wasm: Option<(WasmImports, Option<String>)>,
    },
    /// The answer to print, with exit status 2.
    NotApplicable(String),
}

/// The table of the `.hmod` at `path`.
fn package_subject(path: &Path) -> Result<Subject, String> {
    let package = Package::read(path)?;
    let name = package.manifest.name.clone();
    if let Some(reason) = uses_table::fits_limit(&package.manifest, path) {
        return Ok(Subject::NotApplicable(reason));
    }
    if package.manifest.native.is_none() && package.manifest.wasm.is_none() {
        return Ok(Subject::NotApplicable(content_text(&name)));
    }
    let converter = uses_table::converter_advice(&package.manifest);
    let Some(bytes) = Package::entry(path, USES_FILE, MAX_USES)? else {
        let advice = converter
            .as_deref()
            .unwrap_or("Rebuild the original project against its pinned SDK.");
        return Ok(Subject::NotApplicable(format!(
            "{name}'s package has no uses.json. Compatibility with other builds is unknown. {advice}"
        )));
    };
    let table = UsesTable::read(&bytes).map_err(|e| format!("{USES_FILE}: {e}"))?;
    let wasm = if package.manifest.wasm.is_some() {
        if !manifest::revision(&table.made_for) {
            return Err(format!("{USES_FILE}: invalid Wasm SDK build"));
        }
        let imports =
            manifest::inspect_wasm_imports(&package.wasm(path)?).map_err(|e| e.to_string())?;
        Some((imports, converter))
    } else {
        None
    };
    Ok(Subject::Table { name, table, wasm })
}

/// The table of the mod folder at `root`, scanned against its pinned build.
fn folder_subject(entry: ChildEntry, root: &Path) -> Result<Subject, String> {
    let parsed = Manifest::read_file(&root.join(MANIFEST))?;
    let name = parsed.name.clone();
    if parsed.native.is_none() && parsed.wasm.is_none() {
        return Ok(Subject::NotApplicable(content_text(&name)));
    }
    if let Some(reason) = uses_table::fits_limit(&parsed, root) {
        return Ok(Subject::NotApplicable(reason));
    }
    let sdk = ensure_sdk(root)?;
    match uses_table::scan_for_sdk(entry, root, &sdk)? {
        Scanned::Uses(uses) => Ok(Subject::Table {
            name,
            table: uses.table(sdk.build),
            wasm: None,
        }),
        Scanned::Exact(why) => Ok(Subject::NotApplicable(format!(
            "Cannot judge {name} because {why}."
        ))),
        Scanned::Unread(why) => Err(why),
    }
}

fn content_text(name: &str) -> String {
    format!("{name} is a content mod, with no code to check against a build; `fits` doesn't apply.")
}

/// `fits [<file.hmod>] [--build <name>]…`: one line per build (the current Nightly unless
/// `--build` names others) saying whether the mod fits it. Exits 0 when every build fits, 1 when
/// one does not, and 2 when the question cannot be answered or does not apply.
pub(crate) fn fits(entry: ChildEntry, args: &[String]) -> ExitCode {
    match fits_lines(entry, args) {
        Ok(Answer::Fits) => ExitCode::SUCCESS,
        Ok(Answer::DoesNotFit) => ExitCode::from(1),
        // An answer, not a failure: printed plainly.
        Ok(Answer::NotApplicable(text)) => {
            println!("{text}");
            ExitCode::from(2)
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

/// What `fits` answered, once its lines are printed.
enum Answer {
    Fits,
    DoesNotFit,
    /// The question does not apply: why, not yet printed.
    NotApplicable(String),
}

fn fits_lines(entry: ChildEntry, args: &[String]) -> Result<Answer, String> {
    let parsed = FITS_SPEC.parse(args)?;
    let package = parsed.positionals().first().copied().map(Path::new);
    let mut builds: Vec<&str> = parsed.values("--build").to_vec();
    if builds.is_empty() {
        builds.push("nightly");
    }
    let project = Path::new(".");
    let subject = match package {
        Some(path) => package_subject(path)?,
        None => folder_subject(entry, project)?,
    };
    let (name, mut table, wasm) = match subject {
        Subject::Table { name, table, wasm } => (name, table, wasm),
        Subject::NotApplicable(text) => return Ok(Answer::NotApplicable(text)),
    };
    println!("{name}:");
    let mut built = None;
    let mut all = true;
    let mut unknown = false;
    for build in builds {
        let target = fetch_build(project, build)?;
        if let Some((imports, converter)) = &wasm {
            match wasm_mismatch(project, imports, &table, &target, &mut built) {
                Ok(Some(reason)) => {
                    let advice = converter.as_deref().unwrap_or("Rebuild for this game.");
                    println!("{}  does not fit: {reason}. {advice}", target.name);
                    all = false;
                    continue;
                }
                Err(reason) => {
                    println!("{}  unknown: {reason}", target.name);
                    unknown = true;
                    continue;
                }
                Ok(None) => {}
            }
        }
        if target.build == table.made_for {
            println!("{}  made for", target.name);
            continue;
        }
        // The game loads the package's binary; whether its source still compiles is no question.
        if wasm.is_some() {
            println!("{}  fits", target.name);
            continue;
        }
        let surface = surface_of(&target)?;
        if table.needs_hook_history(surface) {
            let origin = fetch_build(project, &table.made_for)?;
            table.restore_hook_versions(surface_of(&origin)?);
            if table.needs_hook_history(surface) {
                println!(
                    "{}  unknown: cannot verify the original hook contracts",
                    target.name
                );
                unknown = true;
                continue;
            }
        }
        let game = uses_table::game_fingerprints_for(
            project,
            &target.build,
            table.entries.iter().map(|e| e.id.as_str()),
        )?;
        match fits_with_game(&table.entries, surface, &game) {
            Fit::Fits => println!("{}  fits", target.name),
            Fit::DoesNotFit(misfits) => {
                all = false;
                let count = misfits
                    .iter()
                    .map(|m| m.id.as_str())
                    .collect::<std::collections::BTreeSet<_>>()
                    .len();
                let items = if count == 1 { "item" } else { "items" };
                println!("{}  does not fit: {count} {items} changed", target.name);
                for misfit in misfits {
                    println!("    {misfit}");
                }
            }
        }
    }
    Ok(if !all {
        Answer::DoesNotFit
    } else if unknown {
        Answer::NotApplicable("Could not verify every build.".into())
    } else {
        Answer::Fits
    })
}

fn wasm_mismatch(
    project: &Path,
    imports: &WasmImports,
    table: &UsesTable,
    target: &PinnedSdk,
    built: &mut Option<mod_surface::boundary::Boundary>,
) -> Result<Option<String>, String> {
    let made_for = table.made_for.as_str();
    let uses = table.calls();
    if let Some(key) = imports.refused_calls(Some(&uses)).first() {
        return Ok(Some(format!("the current Wasm sandbox blocks {key}")));
    }
    let source = match built {
        Some(source) => source,
        None => {
            let source = if made_for == target.build {
                crate::sdk_fetch::boundary(target)?
            } else {
                crate::sdk_fetch::boundary(&fetch_build(project, made_for)?)?
            };
            built.insert(source)
        }
    };
    if made_for == target.build {
        return Ok(imports.mismatch(made_for, source, source, Some(&uses)));
    }
    let target = crate::sdk_fetch::boundary(target)?;
    Ok(imports.mismatch(made_for, source, &target, Some(&uses)))
}

/// What the mod nearest to a removed item may use now, in `new`: the hook with one of the same
/// counterparts first, then the first record whose id holds every word of the item's name.
pub(crate) fn closest<'s>(old: &Surface, new: &'s Surface, id: &str) -> Option<Record<'s>> {
    let old_names: Vec<String> = records(old, true)
        .into_iter()
        .find(|record| record.id == id)
        .map(|record| record.counterparts)
        .unwrap_or_default();
    if !old_names.is_empty()
        && let Some(record) = records(new, true)
            .into_iter()
            .find(|record| record.counterparts.iter().any(|n| old_names.contains(n)))
    {
        return Some(record);
    }
    let words = leaf(id)
        .rsplit("::")
        .next()
        .unwrap_or(id)
        .split(['_', '.'])
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    search(new, &words, false)
        .into_iter()
        .find(|record| record.id != id)
}

/// What moving the pin from the build the mod is pinned to to `to` (the current Nightly when
/// `None`) breaks in this mod, item by item with the lines that use it; printed before `update`
/// repins: the build reported. Unscannable declarations are checked during the move.
pub(crate) fn update_report(
    entry: ChildEntry,
    root: &Path,
    to: Option<&str>,
    strict: bool,
) -> Result<Option<horizon_mod_package::sdk::Index>, String> {
    let parsed = Manifest::read_file(&root.join(MANIFEST))?;
    if strict {
        let cargo = std::fs::read_to_string(root.join("Cargo.toml"))
            .map_err(|e| format!("Cargo.toml: {e}"))?
            .parse::<toml::Table>()
            .map_err(|e| format!("Cargo.toml: {e}"))?;
        if !native::portable_source(&parsed, &cargo) {
            return Err(format!(
                "{} is not an API-only project. Review the port manually. SDK pins unchanged.",
                parsed.name
            ));
        }
        for (key, value) in native::all_dependencies(&cargo) {
            native::check_sdk_dependency(key, value)
                .map_err(|reason| format!("{reason}. SDK pins unchanged."))?;
        }
    }
    let name = parsed.name.clone();
    let skipped_line =
        || println!("{name} has no scan to compare. Its declarations are checked as it moves.");
    // Known from the manifest: such a mod has no table to compare, so nothing is fetched for it.
    if parsed.exact_build_reason().is_some() {
        skipped_line();
        return Ok(None);
    }
    let old = match ensure_sdk(root) {
        Ok(old) => old,
        // Nothing is left to compare with, which must not keep the mod on that build for good.
        Err(gone) if gone.missing => {
            println!(
                "{name}: what the move breaks isn't known, because the SDK of the build it is \
                 made for can't be fetched any more ({}).",
                gone.why
            );
            return Ok(None);
        }
        Err(e) => return Err(e.why),
    };
    let old_surface = surface_of(&old)?;
    let uses = match uses_table::scan_for_sdk(entry, root, &old)? {
        Scanned::Uses(uses) => uses,
        Scanned::Exact(_) => {
            skipped_line();
            return Ok(None);
        }
        Scanned::Unread(why) => return Err(why),
    };
    let mut new = fetch_build(root, to.unwrap_or("nightly"))?;
    if strict {
        let from = &old.index.build.game;
        let to = &new.index.build.game;
        if old.index.content_api != new.index.content_api
            || (from != to && !horizon_mod_package::index::earlier_release(from, to))
            || uses.items.is_empty()
            || uses
                .entries()
                .any(|e| mod_surface::uses::is_game_code_id(&e.id))
        {
            return Err(
                "Cannot verify an API-only upgrade to that build. SDK pins unchanged.".into(),
            );
        }
    }
    let notes = history(root, &old.build, &mut new);
    let new_surface = surface_of(&new)?;
    let game =
        uses_table::game_fingerprints_for(root, &new.build, uses.entries().map(|e| e.id.as_str()))?;
    let (text, compatible) = report(
        &name,
        &old,
        &new,
        &uses,
        old_surface,
        new_surface,
        &notes,
        &game,
    );
    print!("{text}");
    if strict && !compatible {
        return Err("This update changes APIs the mod uses. SDK pins unchanged.".into());
    }
    Ok(Some(new.index))
}

/// Each changed id's distinct migration steps, in publication and inventory order.
fn migrate_notes(steps: &[ReleaseNotes]) -> BTreeMap<&str, Vec<&str>> {
    let mut out = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for note in steps.iter().flat_map(|step| &step.notes) {
        if let Some(migrate) = note.migrate.as_deref() {
            for id in &note.ids {
                if seen.insert((id, migrate)) {
                    out.entry(id.as_str())
                        .or_insert_with(Vec::new)
                        .push(migrate);
                }
            }
        }
    }
    out
}

/// The text of [`update_report`].
fn report(
    name: &str,
    old: &PinnedSdk,
    new: &PinnedSdk,
    uses: &mod_surface::uses::Uses,
    old_surface: &Surface,
    new_surface: &Surface,
    notes: &History,
    game: &std::collections::BTreeMap<String, String>,
) -> (String, bool) {
    let total = uses.items.len();
    let misfits = match fits_with_game(uses.entries(), new_surface, game) {
        Fit::Fits => vec![],
        Fit::DoesNotFit(misfits) => misfits,
    };
    let mut changed: Vec<&str> = misfits.iter().map(|m| m.id.as_str()).collect();
    changed.dedup();
    let mut text = if changed.is_empty() {
        format!(
            "{name}, from {} to {}: none of the {total} items it uses changed.\n",
            old.name, new.name
        )
    } else {
        format!(
            "{name}, from {} to {}: {} of the {total} items it uses changed.\n\n",
            old.name,
            new.name,
            changed.len()
        )
    };
    let mut migrations = match notes {
        Ok(steps) => migrate_notes(steps),
        Err(why) => {
            text.push_str(&format!("SDK migration history gap: {why}.\n"));
            BTreeMap::new()
        }
    };
    for misfit in &misfits {
        let id = &misfit.id;
        text.push_str(&format!("  {misfit}\n"));
        if let Some(used) = uses.items.iter().find(|used| &used.entry.id == id) {
            text.push_str(&format!("      {}\n", uses_table::place(&used.origin)));
        }
        if misfit.change == Change::Removed
            && !mod_surface::uses::is_game_code_id(id)
            && let Some(record) = closest(old_surface, new_surface, id)
        {
            let names = if record.counterparts.is_empty() {
                String::new()
            } else {
                format!(" ({})", record.counterparts.join(", "))
            };
            text.push_str(&format!("      closest now: {}{names}\n", record.id));
        }
        if let Some(lines) = migrations.remove(id.as_str()) {
            for migrate in lines {
                text.push_str(&format!("      note from the change: \"{migrate}\"\n"));
            }
        }
    }
    (text, misfits.is_empty())
}

/// `check [--uses]` in a mod folder: `cargo check` for the host and for wasm32, the package
/// rules, then what the mod uses of its pinned build (with `--uses`, each item and the line that
/// brought it in).
pub(crate) fn check_mod(entry: ChildEntry, show_uses: bool) -> Result<(), String> {
    let root = Path::new(".");
    let (package, mut files, unbuilt) = read_project(root)?;
    // Printed now, before the reference errors, the SDK fetch and `cargo check`
    // below can return early: the warning is already computed, so it is never lost.
    for warning in crate::check::renamed_folder_warnings(files.keys().map(String::as_str)) {
        eprintln!("warning: {warning}");
    }
    let cargo_toml = files.remove("Cargo.toml");
    let content = horizon_mod_package::Content::read(root, &package.manifest)?;
    let report = horizon_mod_package::content::references::check(&content, &package.manifest)?;
    let warnings = report.format_warnings();
    if !warnings.is_empty() {
        eprintln!("{warnings}");
    }
    if report.has_errors() {
        return Err(report.format_errors());
    }
    let code = package.manifest.native.is_some() || package.manifest.wasm.is_some() || unbuilt;
    if !code {
        println!("{}: the package rules hold.", package.manifest.name);
        return Ok(());
    }
    // The mod's `horizon-mod-api` is a path into `.horizon/sdk/`: fetch it before Cargo looks.
    let sdk = ensure_sdk(root)?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let (targets, skipped) = check_targets(&package.manifest);
    match skipped {
        Some(why) => println!("{why}"),
        None => crate::wasm::add_target(root),
    }
    for target in targets {
        let mut command = Command::new(&cargo);
        command.arg("check").current_dir(root);
        if let Some(target) = target {
            command.args(["--target", target]);
        }
        let status = command.status().map_err(|e| format!("cargo check: {e}"))?;
        if !status.success() {
            let on = target.unwrap_or("this computer");
            return Err(format!("cargo check for {on} failed"));
        }
    }
    let uses = match uses_table::scan_for_sdk(entry, root, &sdk)? {
        Scanned::Uses(uses) => {
            print!(
                "{}",
                uses_table::summary(&package.manifest.name, &uses, &sdk.name)
            );
            if show_uses {
                print!("{}", uses_table::list(&uses));
            }
            if package.manifest.native.is_some() && crate::sdk_fetch::game_tree(root)?.is_none() {
                Ok(Some(uses.table(sdk.build).to_json()))
            } else {
                Ok(None)
            }
        }
        Scanned::Exact(_) => Ok(None),
        Scanned::Unread(why) => Err(format!(
            "cannot produce uses.json: {why}. Fix the source scan issue, then run `cargo horizon-mod check` and rebuild."
        )),
    };
    if let Ok(table) = &uses
        && package.manifest.native.is_some()
        && let Some(hint) = uses_table::compatibility_hint(
            &package.manifest,
            cargo_toml.as_deref(),
            Ok(table.as_deref().map(str::as_bytes)),
        )
    {
        eprintln!("{hint}");
    }
    if unbuilt {
        println!("Not built yet: `cargo horizon-mod build --wasm` makes its mod.wasm.");
    }
    uses.map(|_| ())
}

/// The targets `check` runs `cargo check` for (None is this computer), and why wasm32 is not one
/// of them: a mod that declares a table only a native mod can have could not be loaded as wasm.
fn check_targets(manifest: &Manifest) -> (Vec<Option<&'static str>>, Option<String>) {
    let native = manifest.native.as_ref();
    let table = [
        ("[[internals]]", !manifest.internals.is_empty()),
        (
            "[[native.mixin]]",
            native.is_some_and(|n| !n.mixin.is_empty()),
        ),
        (
            "[[native.loop]]",
            native.is_some_and(|n| !n.r#loop.is_empty()),
        ),
        (
            "[[native.bridge]]",
            native.is_some_and(|n| !n.bridge.is_empty()),
        ),
        (
            "[[native.state]]",
            native.is_some_and(|n| !n.state.is_empty()),
        ),
        (
            "[[native.module]]",
            native.is_some_and(|n| !n.module.is_empty()),
        ),
    ]
    .into_iter()
    .find_map(|(table, declared)| declared.then_some(table));
    match table {
        Some(table) => (
            vec![None],
            Some(format!(
                "Skipping cargo check for {}: the mod declares {table}, which a wasm mod can't have.",
                crate::wasm::TARGET
            )),
        ),
        None => (vec![None, Some(crate::wasm::TARGET)], None),
    }
}

/// The mod at `root` and its files under the package rules, and whether it is a wasm mod that
/// `build --wasm` hasn't built yet: a crate that pins an SDK in its `Cargo.toml`, with neither
/// `[native]` nor the `[wasm]` table that build writes. Only that table and `mod.wasm` may be
/// missing then.
fn read_project(root: &Path) -> Result<(Package, BTreeMap<String, Vec<u8>>, bool), String> {
    manifest::check_folder_file(root, MANIFEST)?;
    let manifest = Manifest::read_file(&root.join(MANIFEST))?;
    let unbuilt = manifest.native.is_none()
        && manifest.wasm.is_none()
        && std::fs::symlink_metadata(root.join("Cargo.toml"))
            .is_ok_and(|m| m.is_file() && m.len() <= manifest::MAX_SOURCE_BYTES)
        && crate::sdk_fetch::pin(root).is_ok();
    if unbuilt {
        let (package, files) = Package::read_unbuilt(root)?;
        return Ok((package, files, true));
    }
    let package = Package::read(root)?;
    let files = package.directory_files(root)?;
    Ok((package, files, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_surface::{Counterparts, Hook, HookContract, HookEngine, HookKind, Side};

    fn hook(id: &str, doc: &str, neoforge: &[&str]) -> Hook {
        Hook::new(
            id,
            doc,
            HookEngine::default(),
            Counterparts {
                neoforge: neoforge.iter().map(|n| n.to_string()).collect(),
                ..Default::default()
            },
            HookContract {
                version: 1,
                side: Side::Server,
                contract: HookKind::Listen,
                scope: None,
                cancellable: None,
                context: None,
                host: None,
                owner: None,
                answered_by_mod: false,
                arguments: vec![],
                output: None,
                refs: vec![],
            },
        )
    }

    fn surface(hooks: Vec<Hook>) -> Surface {
        Surface::new(
            hooks,
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
        )
    }

    #[test]
    fn a_native_only_mod_is_checked_for_this_computer_alone() {
        let pin = "0".repeat(40);
        let native = format!(
            "id = 'm'\nname = 'M'\nversion = '1.0.0'\napi = '{}'\ncapabilities = ['registries']\n\
             [native]\ngame = '26.3'\n\
             horizon = '{pin}'\nmixins = '{pin}'\n",
            manifest::API
        );
        let targets =
            |rest: &str| check_targets(&Manifest::parse(&format!("{native}{rest}")).unwrap());
        let both = vec![None, Some(crate::wasm::TARGET)];
        assert_eq!(targets(""), (both, None));
        for (rest, table) in [
            ("[[internals]]\npath = 'Game::world'\n", "[[internals]]"),
            (
                "[[native.mixin]]\nid = 'slow'\ntarget = 'game::Game::f'\nkind = 'HEAD'\n\
                 helper = 'src/h.rs'\n",
                "[[native.mixin]]",
            ),
        ] {
            let (targets, why) = targets(rest);
            assert_eq!(targets, [None], "{table}");
            let why = why.expect("check says why");
            assert!(why.contains("wasm32") && why.contains(table), "{why}");
        }
    }

    #[test]
    fn an_unbuilt_wasm_mod_may_lack_only_its_build() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
        write(
            MANIFEST,
            "id='m'\nname='M'\nversion='0.1.0'\napi='0.2'\ncapabilities=['registries']\n",
        );
        assert!(!read_project(root).unwrap().2, "a content mod");
        write(
            "Cargo.toml",
            "[package]\nname='m'\n[package.metadata.horizon]\nsdk='0123456789abcdef0123456789abcdef01234567'\n",
        );
        std::fs::create_dir(root.join("src")).unwrap();
        write("src/lib.rs", "");
        let (_, files, unbuilt) = read_project(root).unwrap();
        assert!(unbuilt && files.contains_key("src/lib.rs"));
        for (name, error) in [
            ("icon.png", "icon.png"),
            ("mod.wasm", "wasm"),
            ("horizon-mixin.toml", "horizon-mixin.toml"),
            ("stray.rs", "stray.rs"),
        ] {
            write(name, "not one");
            let refused = read_project(root).map(|_| ()).expect_err(name);
            assert!(refused.contains(error), "{name}: {refused}");
            std::fs::remove_file(root.join(name)).unwrap();
        }
        std::fs::remove_dir_all(root.join("src")).unwrap();
        assert!(read_project(root).is_err(), "a crate without src/");
        // Refused by its type, unread: this one's text isn't even a manifest.
        #[cfg(unix)]
        {
            write("elsewhere", "not one");
            std::fs::remove_file(root.join(MANIFEST)).unwrap();
            std::os::unix::fs::symlink("elsewhere", root.join(MANIFEST)).unwrap();
            let refused = read_project(root).map(|_| ()).unwrap_err();
            assert!(refused.contains("type"), "{refused}");
        }
    }

    #[test]
    fn a_search_ranks_id_then_counterpart_then_doc_matches() {
        let surface = surface(vec![
            hook(
                "hook:living_damage_post",
                "After a hit lands.",
                &["LivingDamageEvent.Post"],
            ),
            hook("hook:player_hurt", "When damage reaches a player.", &[]),
            hook(
                "hook:block_broken",
                "A block breaks.",
                &["BlockEvent.BreakEvent"],
            ),
        ]);
        let ids = |text: &str| -> Vec<&str> {
            search(&surface, text, true)
                .into_iter()
                .map(|r| r.id)
                .collect()
        };
        assert_eq!(
            ids("damage"),
            ["hook:living_damage_post", "hook:player_hurt"]
        );
        assert_eq!(ids("breakevent"), ["hook:block_broken"]);
        assert_eq!(ids("DAMAGE post"), ["hook:living_damage_post"]);
        assert!(ids("teleport").is_empty());
    }

    fn note(ids: &[&str], why: &str, migrate: Option<&str>) -> ChangeNote {
        ChangeNote {
            ids: ids.iter().map(|id| id.to_string()).collect(),
            why: why.into(),
            migrate: migrate.map(str::to_owned),
        }
    }

    #[test]
    fn the_update_report_takes_each_ids_migrate_line() {
        let steps = [
            ReleaseNotes {
                name: "B".into(),
                notes: vec![
                    note(&["hook:x"], "only why", None),
                    note(&["hook:y"], "Parts", Some("use Parts")),
                    note(&["hook:y"], "Transaction", Some("open a transaction")),
                ],
            },
            ReleaseNotes {
                name: "C".into(),
                notes: vec![
                    note(&["hook:y"], "Repeated", Some("use Parts")),
                    note(&["hook:y"], "Finish", Some("commit it")),
                ],
            },
        ];
        let notes = migrate_notes(&steps);
        assert_eq!(
            notes["hook:y"],
            ["use Parts", "open a transaction", "commit it"]
        );
        assert!(!notes.contains_key("hook:x"));
    }

    #[test]
    fn sdk_diff_prints_the_newer_builds_notes_under_the_changes_they_name() {
        let old = surface(vec![hook("hook:gone", "", &[])]);
        let new = surface(vec![]);
        let text = diff_text(
            &old,
            &new,
            &Ok(vec![ReleaseNotes {
                name: "42c5f70".into(),
                notes: vec![note(
                    &["hook:gone"],
                    "It fired twice.",
                    Some("Listen to hook:once."),
                )],
            }]),
        );
        assert!(text.contains("0 breaking without a note"), "{text}");
        assert!(
            text.contains("    why (42c5f70): It fired twice.\n"),
            "{text}"
        );
        assert!(text.contains("Listen to hook:once."), "{text}");
    }

    #[test]
    fn the_closest_record_shares_a_counterpart_first() {
        let old = surface(vec![hook(
            "hook:block_broken",
            "",
            &["BlockEvent.BreakEvent"],
        )]);
        let new = surface(vec![
            hook("hook:block_broken_v", "", &[]),
            hook("hook:block_break", "", &["BlockEvent.BreakEvent"]),
        ]);
        assert_eq!(
            closest(&old, &new, "hook:block_broken").map(|r| r.id),
            Some("hook:block_break")
        );
    }

    #[test]
    fn hooks_reads_prepared_sdk_offline_and_refuses_missing_sdk_without_writing() {
        let project = tempfile::tempdir().unwrap();
        let surface_json = serde_json::to_vec(&surface(vec![hook(
            "hook:living_damage_post",
            "After a hit lands.",
            &["LivingDamageEvent.Post"],
        )]))
        .unwrap();
        let trust =
            crate::sdk_fetch::tests::prepare_project_with_surface(project.path(), &surface_json);
        let mut out = Vec::new();
        hooks_in(
            project.path(),
            &["damage".into()],
            |p| crate::sdk_fetch::prepared_sdk_with(&trust, p),
            &mut out,
        )
        .unwrap();
        let printed = String::from_utf8(out).unwrap();
        assert!(printed.contains("hook:living_damage_post"), "{printed}");
        assert!(printed.contains("After a hit lands."), "{printed}");

        // Without a prepared SDK, hooks fails naming the preparation step without creating .horizon/sdk.
        let missing = tempfile::tempdir().unwrap();
        std::fs::write(
            missing.path().join(MANIFEST),
            "id = 'm'\nname = 'M'\nversion = '0.1.0'\napi = '0.2'\ncapabilities = ['registries']\n\
             [native]\ngame = '26.3'\nhorizon = '0123456789abcdef0123456789abcdef01234567'\n\
             mixins = '0123456789abcdef0123456789abcdef01234567'\n",
        )
        .unwrap();
        let mut out = Vec::new();
        let err = hooks_in(
            missing.path(),
            &["damage".into()],
            |p| crate::sdk_fetch::prepared_sdk_with(&trust, p),
            &mut out,
        )
        .unwrap_err();
        assert!(err.contains("cargo horizon-mod check"), "{err}");
        assert!(!missing.path().join(".horizon").exists());
    }
}
