//! `cargo horizon-mod registry build|review|check|list`: the registry repository's CI
//! (`horizon-rust/horizon-mods`, docs/modding/src/reference/registry-index.md). Network-free: the
//! workflow downloads the files and publishes what this writes.
use horizon_mod_package::index::{
    FILE_HOST, license_notice_warning,
    registry::{self, Sources},
};
use std::path::Path;

/// Where the registry's site is published (its icons).
const SITE: &str = "https://horizon-rust.github.io/horizon-mods/";

const USAGE: &str = "usage: cargo horizon-mod registry build <checkout> --files <dir> --out <index.json> [--release <url>] [--site <url>] [--generated <time>]
       cargo horizon-mod registry review <base checkout> <head checkout> --author <login> [--json]
       cargo horizon-mod registry check <base checkout> <head checkout> --files <dir>
       cargo horizon-mod registry list <checkout>
       cargo horizon-mod registry release <checkout> <id> <file> --tag <tag> --published <YYYY-MM-DD> [--notes <file>] [--signature <file>] [--game <version>]
       cargo horizon-mod registry page <checkout> <id> <horizon-registry.toml>";

use crate::cli::{Flag, Positionals, Spec};

const BUILD_SPEC: Spec = Spec {
    command: "registry build",
    usage: USAGE,
    flags: &[
        Flag::value("--files"),
        Flag::value("--out"),
        Flag::value("--release"),
        Flag::value("--site"),
        Flag::value("--generated"),
    ],
    positionals: Positionals::exact(1),
    passthrough: false,
};

const REVIEW_SPEC: Spec = Spec {
    command: "registry review",
    usage: USAGE,
    flags: &[Flag::value("--author"), Flag::bool("--json")],
    positionals: Positionals::exact(2),
    passthrough: false,
};

const CHECK_SPEC: Spec = Spec {
    command: "registry check",
    usage: USAGE,
    flags: &[Flag::value("--files")],
    positionals: Positionals::exact(2),
    passthrough: false,
};

const LIST_SPEC: Spec = Spec {
    command: "registry list",
    usage: USAGE,
    flags: &[],
    positionals: Positionals::exact(1),
    passthrough: false,
};

const RELEASE_SPEC: Spec = Spec {
    command: "registry release",
    usage: USAGE,
    flags: &[
        Flag::value("--tag"),
        Flag::value("--published"),
        Flag::value("--notes"),
        Flag::value("--signature"),
        Flag::value("--name"),
        Flag::value("--game"),
    ],
    positionals: Positionals::exact(3),
    passthrough: false,
};

const PAGE_SPEC: Spec = Spec {
    command: "registry page",
    usage: USAGE,
    flags: &[],
    positionals: Positionals::exact(3),
    passthrough: false,
};

fn lines(errors: Vec<String>) -> String {
    format!("{} problem(s):\n  {}", errors.len(), errors.join("\n  "))
}

pub fn main(args: &[String]) -> Result<(), String> {
    let Some((command, rest)) = args.split_first() else {
        return Err(USAGE.into());
    };
    match command.as_str() {
        "build" => {
            let parsed = BUILD_SPEC.parse(rest)?;
            let checkout = parsed.positionals()[0];
            let (Some(files), Some(out)) = (parsed.value("--files"), parsed.value("--out")) else {
                return Err(USAGE.into());
            };
            let generated = parsed
                .value("--generated")
                .map(str::to_owned)
                .or_else(|| std::env::var("REGISTRY_GENERATED").ok())
                .unwrap_or_default();
            let index = registry::build(&Sources {
                registry: Path::new(checkout),
                files: Path::new(files),
                release: parsed.value("--release").unwrap_or(FILE_HOST),
                site: parsed.value("--site").unwrap_or(SITE),
                generated,
            })
            .map_err(lines)?;
            let text = registry::encode(&index)?;
            std::fs::write(out, text).map_err(|e| format!("{out}: {e}"))?;
            println!(
                "Wrote {out}: {} project(s), {} taken down",
                index.projects.len(),
                index.revoked.len()
            );
            Ok(())
        }
        "review" => {
            let parsed = REVIEW_SPEC.parse(rest)?;
            let [base, head] = parsed.positionals() else {
                unreachable!("exact(2) positionals");
            };
            let author = parsed.value("--author").ok_or(USAGE)?;
            let (base, _) = registry::load(Path::new(base)).map_err(lines)?;
            let (head, revoked) = registry::load(Path::new(head)).map_err(lines)?;
            let review = registry::review_with_revoked(&base, &head, &revoked, author);
            if parsed.has("--json") {
                let json = serde_json::json!({"errors": review.errors, "notes": review.notes});
                println!("{json}");
            } else {
                for n in &review.notes {
                    println!("note: {n}");
                }
                for e in &review.errors {
                    println!("error: {e}");
                }
            }
            if review.errors.is_empty() {
                Ok(())
            } else {
                Err(format!(
                    "{} change(s) the registry refuses",
                    review.errors.len()
                ))
            }
        }
        // `check` (and its trial run) on each file `head` lists and `base`
        // doesn't: a pull request's new files.
        "check" => {
            let parsed = CHECK_SPEC.parse(rest)?;
            let [base, head] = parsed.positionals() else {
                unreachable!("exact(2) positionals");
            };
            let files = Path::new(parsed.value("--files").ok_or(USAGE)?);
            let old: Vec<String> = match registry::load(Path::new(base)) {
                Ok((entries, _)) => entries
                    .iter()
                    .flat_map(|e| e.versions.iter().map(|v| v.sha256.clone()))
                    .collect(),
                // The first pull request has no entries to compare with.
                Err(_) => Vec::new(),
            };
            let (entries, _) = registry::load(Path::new(head)).map_err(lines)?;
            let mut failed = 0;
            for e in &entries {
                for v in e.versions.iter().filter(|v| !old.contains(&v.sha256)) {
                    println!("{} {} ({}):", e.id, v.version, v.file);
                    let report = crate::check::check(
                        &files.join(&v.sha256),
                        e.kind.clone(),
                        e.key.as_deref(),
                        v.signature.as_deref(),
                    );
                    match report {
                        Ok(mut r) => {
                            entry_warning(&mut r, &e.license, &files.join(&v.sha256));
                            print!("{}", r.text());
                        }
                        Err(err) => {
                            failed += 1;
                            println!("  error: {err}");
                        }
                    }
                }
            }
            if failed == 0 {
                Ok(())
            } else {
                Err(format!("{failed} file(s) failed their check"))
            }
        }
        // The files CI must download for `build`: `<sha256> <id> <version> <file>`.
        "list" => {
            let parsed = LIST_SPEC.parse(rest)?;
            let checkout = parsed.positionals()[0];
            let (entries, _) = registry::load(Path::new(checkout)).map_err(lines)?;
            for e in &entries {
                for v in &e.versions {
                    println!("{} {} {} {}", v.sha256, e.id, v.version, v.file);
                }
            }
            Ok(())
        }
        // A release of a project's repository, downloaded: the checks of a submission, then the
        // version as the index lists it (JSON on stdout), for the registry's release sync.
        "release" => {
            let parsed = RELEASE_SPEC.parse(rest)?;
            let [checkout, id, file] = parsed.positionals() else {
                unreachable!("exact(3) positionals");
            };
            let (tag, published) = (
                parsed.value("--tag").ok_or(USAGE)?,
                parsed.value("--published").ok_or(USAGE)?,
            );
            let read = |name: &str| {
                parsed
                    .value(name)
                    .map(|p| std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}")))
                    .transpose()
            };
            let (notes, signature) = (read("--notes")?, read("--signature")?);
            let (entries, revoked) = registry::load(Path::new(checkout)).map_err(lines)?;
            let entry = entries
                .iter()
                .find(|e| e.id == *id && e.repo.is_some())
                .ok_or_else(|| format!("{id}: no entry with a repo"))?;
            let path = Path::new(file);
            let cache = registry::Cache::read(Path::new(checkout), id)?;
            let entry = entry.resolved(&cache.page);
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let report = crate::check::check(
                path,
                entry.kind.clone(),
                entry.key.as_deref(),
                signature.as_deref(),
            )?;
            for jar in &report.jars {
                if let crate::check::JarStatus::Unchecked(reason) = &jar.status {
                    eprintln!(
                        "warning: jar {} {} ({}) unchecked ({reason})",
                        jar.jar.id(),
                        jar.jar.version(),
                        &jar.jar.sha512()[..12]
                    );
                }
            }
            let version = registry::release_version(
                &entry,
                &registry::Release {
                    tag,
                    published,
                    notes: notes.as_deref().unwrap_or(""),
                    asset: parsed.value("--name").unwrap_or(name),
                    game: parsed
                        .value("--game")
                        .unwrap_or(horizon_mod_package::index::PINNED_GAME),
                    signature: signature.as_deref(),
                },
                path,
            )?;
            registry::check_release_dependencies(
                Path::new(checkout),
                &entries,
                &revoked,
                &version,
            )?;
            println!(
                "{}",
                serde_json::to_string(&version).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        // The page file of a project's repository, checked against its entry: the page as JSON.
        "page" => {
            let parsed = PAGE_SPEC.parse(rest)?;
            let [checkout, id, file] = parsed.positionals() else {
                unreachable!("exact(3) positionals");
            };
            let entry = entry_of(checkout, id)?;
            let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            let page = registry::page(&entry, &text)?;
            println!(
                "{}",
                serde_json::to_string(&page).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        other => Err(format!(
            "unknown subcommand `{other}` for `cargo horizon-mod registry`\n{USAGE}"
        )),
    }
}

/// The warning the entry's licence adds to `report`: a modpack or a zip pack declares no
/// licence of its own, so the entry's is the declared one there. A report that already
/// warns from the bundle's own manifest keeps only that warning.
fn entry_warning(report: &mut crate::check::Report, license: &str, path: &Path) {
    if report.warnings.is_empty()
        && let Some(warning) = license_notice_warning(license, path)
    {
        report.warnings.push(warning);
    }
}

/// `mods/<id>.toml` of the checkout, which must name a repository.
fn entry_of(checkout: &str, id: &str) -> Result<registry::Entry, String> {
    let (entries, _) = registry::load(Path::new(checkout)).map_err(lines)?;
    entries
        .into_iter()
        .find(|e| e.id == id && e.repo.is_some())
        .ok_or_else(|| format!("{id}: no entry with a repo"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_mod_package::index::{Facts, Kind};
    use std::io::Write;

    fn report(warnings: Vec<String>) -> crate::check::Report {
        crate::check::Report {
            kind: Kind::Modpack,
            facts: Facts::default(),
            sha256: "0".repeat(64),
            size: 1,
            signed: false,
            wasm: false,
            warnings,
            jars: Vec::new(),
        }
    }

    #[test]
    fn the_entrys_licence_fills_only_a_report_without_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let zip = |name: &str, files: &[(&str, &str)]| {
            let path = dir.path().join(name);
            let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            for (entry, text) in files {
                writer
                    .start_file(*entry, zip::write::SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(text.as_bytes()).unwrap();
            }
            writer.finish().unwrap();
            path
        };
        let bare = zip("bare", &[("overrides/options.txt", "x")]);
        // The entry's permissive licence warns where the bundle declared none.
        let mut warned = report(vec![]);
        entry_warning(&mut warned, "MIT", &bare);
        assert_eq!(warned.warnings.len(), 1);
        assert!(warned.warnings[0].contains("MIT"), "{:?}", warned.warnings);
        assert!(warned.text().contains("warning:"));
        // A copyleft entry licence adds nothing.
        let mut quiet = report(vec![]);
        entry_warning(&mut quiet, "GPL-3.0-only", &bare);
        assert!(quiet.warnings.is_empty());
        // A bundle carrying its notice stays quiet under a permissive entry licence.
        let with_notice = zip("noticed", &[("LICENSE", "MIT License\n")]);
        let mut silenced = report(vec![]);
        entry_warning(&mut silenced, "MIT", &with_notice);
        assert!(silenced.warnings.is_empty());
        // A report already warned (from the bundle's manifest) is left as it is.
        let mut own = report(vec!["warning: its own".into()]);
        entry_warning(&mut own, "MIT", &bare);
        assert_eq!(own.warnings, ["warning: its own"]);
    }

    /// The file a pull request's entry names is looked for by its hash in `--files` only.
    #[test]
    fn check_and_list_refuse_a_hash_that_is_a_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        for folder in ["base/mods", "head/mods", "files"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        let outside = path("outside");
        std::fs::write(&outside, "not a package").unwrap();
        let entry = |sha256: &str| {
            format!(
                "id = \"cozy\"\nkind = \"modpack\"\nname = \"Cozy\"\nsummary = \"s\"\ndescription = \"d\"\n\
                 authors = [\"a\"]\nowners = [\"a\"]\nlicense = \"MIT\"\nsource = \"https://example.test/a\"\n\
                 categories = []\nicon = \"\"\n\n[[versions]]\nversion = \"1.0.0\"\npublished = \"2026-10-24\"\n\
                 game = \"26.4.1\"\nfile = \"cozy-1.0.0.hpack\"\nsha256 = {sha256:?}\n"
            )
        };
        let run = |args: &[&str]| main(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        let (base, head, files) = (path("base"), path("head"), path("files"));
        for sha256 in ["../outside", &outside] {
            std::fs::write(dir.path().join("head/mods/cozy.toml"), entry(sha256)).unwrap();
            for error in [
                run(&["check", &base, &head, "--files", &files]).unwrap_err(),
                run(&["list", &head]).unwrap_err(),
            ] {
                assert!(error.contains("is not a lowercase hex SHA-256"), "{error}");
            }
        }
        // A plain hash is looked for in `--files`, where this one's file is missing.
        std::fs::write(
            dir.path().join("head/mods/cozy.toml"),
            entry(&"1".repeat(64)),
        )
        .unwrap();
        run(&["list", &head]).unwrap();
        let error = run(&["check", &base, &head, "--files", &files]).unwrap_err();
        assert_eq!(error, "1 file(s) failed their check");
        // Once it is there, the check passes, so no other folder was looked in.
        let file = std::fs::File::create(dir.path().join("files").join("1".repeat(64))).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file(
                "horizon-modpack.toml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer
            .write_all(b"format = 1\nid = \"cozy\"\nname = \"Cozy\"\nversion = \"1.0.0\"\ngame = \"26.4.1\"\n")
            .unwrap();
        writer.finish().unwrap();
        run(&["check", &base, &head, "--files", &files]).unwrap();
    }
}
