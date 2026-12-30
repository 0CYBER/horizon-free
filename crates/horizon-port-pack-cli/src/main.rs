//! `horizon-port-pack`: port a Java modpack to Horizon (`docs/modpacks.md`).
//!
//! - `import <pack> <work>`: a `.mrpack`, CurseForge zip or instance folder
//!   to `<work>/pack.json`.
//! - `inventory <work> [--offline]`: Modrinth metadata (cached in
//!   `<work>/modrinth.json`), the jars in the instance or `<work>/jars/`,
//!   classes, tiers and dependency layers in `<work>/inventory.json` and
//!   `inventory.csv`.
//! - `fetch <work> [--from <folder>] [<mod id>...]`: the jars of the
//!   portable mods (content, data tier; or the ones named) into
//!   `<work>/jars/`: copied from the player's folder, or downloaded from the
//!   pack's own links or Modrinth's CDN, hash checked. What only CurseForge
//!   has needs a key and is listed in `<work>/fetch.json`.
//! - `carry <work> [--resources <prepared>] [<mod id>...]`: the content
//!   mods' data and assets into `<work>/mods/<id>/carry/`, a folder mod for
//!   local use. With the NeoForge oracle's `<work>/oracle/facts.json`
//!   (`tools/neoforge_oracle.py`), blocks and items come from its facts;
//!   `--resources` limits templates to the blocks Horizon's tables have.
//! - `report <work>`: the coverage report, per mod ported, partial, not yet
//!   or not needed with the reason, in `<work>/coverage.json` and
//!   `coverage.md`.
//! - `check <jar> <out>`: one mod jar on its own, as the launcher's mod
//!   browser installs it: carried over into `<out>/carry/`, its classes
//!   read, and the verdict (Works, Partly, Doesn't run) in
//!   `<out>/check.json`.
//! - `events <jar or folder> [--hooks <hook-counterparts.json>]`: the NeoForge
//!   events a mod listens to and the capabilities it uses, each with the
//!   hooks for it (the catalog's `neoforge` names, built in or `--hooks`);
//!   over a folder of jars, ranked by how many mods use each.
//! - `port <pack> <work> [--from <folder>] [--resources <prepared>]`: every
//!   step for the portable mods, as the launcher's "Import modpack" runs it.
//!   A jar that is only a data pack goes to the profile's packs for new worlds
//!   (`<work>/home/new-world-datapacks/`), not through the carry.
//! - `upgrade-datapack <pack> <out> | --world <world> [--resourcepack <name>] [--config <file>]`:
//!   a 26.2 data pack (zip or folder) with its world generation rewritten in
//!   26.3's formats (`docs/datapack-upgrade.md`), into `<out>` or the world.
//!   `--resourcepack` selects a pack embedded at `resourcepacks/<name>/` in a
//!   mod jar; `--config` supplies Tectonic's `config/tectonic.json` values.
//!
//! The work folder belongs to the user: jars and carried-over files stay
//! there and are never uploaded or committed.
use horizon_port_pack::{events, fetch, inventory::Record, pipeline, upgrade};
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "usage: horizon-port-pack import <pack> <work> | inventory <work> [--offline] | fetch <work> [--from <folder>] [<mod id>...] | carry <work> [--resources <prepared>] [<mod id>...] | report <work> | check <jar> <out> | port <pack> <work> [--from <folder>] [--resources <prepared>] | upgrade-datapack <pack> (<out> | --world <world>) [--resourcepack <name>] [--config <file>] | events <jar or folder> [--hooks <hook-counterparts.json>]";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let result = (|| {
        let from = option(&mut args, "--from")?;
        let resources = option(&mut args, "--resources")?;
        let world = option(&mut args, "--world")?;
        let resourcepack = option(&mut args, "--resourcepack")?;
        let config = option(&mut args, "--config")?;
        let hooks = option(&mut args, "--hooks")?;
        let offline = take_flag(&mut args, "--offline");
        let given: Vec<&str> = [
            ("--from", from.is_some()),
            ("--resources", resources.is_some()),
            ("--world", world.is_some()),
            ("--resourcepack", resourcepack.is_some()),
            ("--config", config.is_some()),
            ("--hooks", hooks.is_some()),
            ("--offline", offline),
        ]
        .into_iter()
        .filter_map(|(name, given)| given.then_some(name))
        .collect();
        check_words(&args, &given)?;
        let config = config
            .as_deref()
            .map(|path| {
                let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
                serde_json::from_slice::<serde_json::Value>(&bytes)
                    .map_err(|e| format!("{}: {e}", path.display()))
            })
            .transpose()?;
        let path = |i: usize| args.get(i).map(Path::new).ok_or(USAGE.to_owned());
        let rest = || args.get(2..).unwrap_or_default().to_vec();
        let log = &|line: String| println!("{line}");
        match args.first().map(String::as_str) {
            Some("import") => pipeline::import(path(1)?, path(2)?, log).map(drop),
            Some("inventory") => pipeline::inventory(path(1)?, offline, log).map(drop),
            Some("fetch") => {
                let work = path(1)?;
                let records: Vec<Record> = pipeline::read_json(&work.join("inventory.json"))?;
                let only = rest();
                pipeline::check_named(&records, &only)?;
                let want = |r: &Record| {
                    if only.is_empty() {
                        pipeline::portable(r)
                    } else {
                        only.contains(&r.key)
                    }
                };
                fetch::fetch(
                    work,
                    &records,
                    from.as_deref(),
                    &want,
                    horizon_addresses::MODPACK_DOWNLOAD_HOSTS,
                    log,
                )
                .map(drop)
            }
            Some("carry") => {
                pipeline::carry(path(1)?, resources.as_deref(), &rest(), log).map(drop)
            }
            Some("report") => {
                let work = path(1)?;
                pipeline::report(work, log)?;
                println!("{}", work.join("coverage.md").display());
                Ok(())
            }
            Some("check") => {
                let c = horizon_port_pack::check::check(path(1)?, path(2)?)?;
                println!("{}: {}. {}", c.mod_id, c.verdict.label(), c.summary);
                for p in &c.ports {
                    println!("  ports: {p}");
                }
                for s in &c.skipped {
                    println!("  skipped: {s}");
                }
                Ok(())
            }
            Some("port") => {
                let work = path(2)?;
                pipeline::import(path(1)?, work, log)?;
                pipeline::inventory(work, offline, log)?;
                pipeline::port(
                    work,
                    resources.as_deref(),
                    from.as_deref(),
                    horizon_addresses::MODPACK_DOWNLOAD_HOSTS,
                    log,
                )?;
                println!("{}", work.join("coverage.md").display());
                Ok(())
            }
            Some("upgrade-datapack") => {
                let pack = path(1)?;
                let out = match &world {
                    Some(world) => {
                        let name = resourcepack
                            .as_ref()
                            .map(|name| name.as_os_str())
                            .or_else(|| pack.file_stem())
                            .unwrap_or_default()
                            .to_string_lossy();
                        world.join("datapacks").join(format!("{name}-26.3"))
                    }
                    None => path(2)?.to_path_buf(),
                };
                let report = match &resourcepack {
                    Some(name) => upgrade::upgrade_resourcepack_into_with_config(
                        pack,
                        &name.to_string_lossy(),
                        &out,
                        config.as_ref(),
                    )?,
                    None => upgrade::upgrade_into_with_config(pack, &out, config.as_ref())?,
                };
                for line in report.lines() {
                    println!("{line}");
                }
                println!("{}", out.display());
                Ok(())
            }
            Some("events") => {
                let catalog = match &hooks {
                    Some(file) => std::fs::read_to_string(file)
                        .map_err(|e| format!("{}: {e}", file.display()))?,
                    None => events::CATALOG.to_owned(),
                };
                print!("{}", events::report(path(1)?, &catalog)?);
                Ok(())
            }
            _ => Err(USAGE.to_owned()),
        }
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Removes `--name <value>` from `args`.
fn option(args: &mut Vec<String>, name: &str) -> Result<Option<PathBuf>, String> {
    match args.iter().position(|a| a == name) {
        Some(i) if i + 1 < args.len() => {
            let value = args.remove(i + 1);
            args.remove(i);
            Ok(Some(PathBuf::from(value)))
        }
        Some(_) => Err(USAGE.to_owned()),
        None => Ok(None),
    }
}

fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    let before = args.len();
    args.retain(|a| a != name);
    args.len() != before
}

/// Refuses what the command doesn't take, with the options already out of `args` and named in `given`: a
/// mistyped option, another command's option, or a word too many.
fn check_words(args: &[String], given: &[&str]) -> Result<(), String> {
    if let Some(option) = args.iter().find(|a| a.starts_with("--")) {
        return Err(format!("unknown option {option}\n{USAGE}"));
    }
    // `fetch` and `carry` take any number of mod ids.
    let (most, takes): (usize, &[&str]) = match args.first().map(String::as_str) {
        Some("import" | "check") => (2, &[]),
        Some("inventory") => (1, &["--offline"]),
        Some("fetch") => (usize::MAX - 1, &["--from"]),
        Some("carry") => (usize::MAX - 1, &["--resources"]),
        Some("report") => (1, &[]),
        Some("port") => (2, &["--from", "--resources", "--offline"]),
        // The world is where it goes, instead of `<out>`.
        Some("upgrade-datapack") => (
            if given.contains(&"--world") { 1 } else { 2 },
            &["--world", "--resourcepack", "--config"],
        ),
        Some("events") => (1, &["--hooks"]),
        // An unknown command has its own answer.
        _ => return Ok(()),
    };
    if let Some(option) = given.iter().find(|option| !takes.contains(option)) {
        return Err(format!("{} takes no {option}\n{USAGE}", args[0]));
    }
    match args.get(1 + most) {
        Some(word) => Err(format!("unknown argument {word}\n{USAGE}")),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_a_command_does_not_take_are_refused() {
        let given = |args: &[&str], given: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            check_words(&args, given).map_err(|e| e.lines().next().unwrap().to_owned())
        };
        let check = |args: &[&str]| given(args, &[]);
        assert_eq!(
            check(&["inventory", "work", "--ofline"]),
            Err("unknown option --ofline".into())
        );
        assert_eq!(
            check(&["import", "pack.zip", "work", "more"]),
            Err("unknown argument more".into())
        );
        for fine in [
            &["import", "pack.zip", "work"][..],
            &["inventory", "work"],
            &["fetch", "work", "jei", "create"],
            &["upgrade-datapack", "pack.zip"],
            &["import"],
            &[],
        ] {
            assert_eq!(check(fine), Ok(()), "{fine:?}");
        }
        for (args, option) in [
            (&["carry", "work"][..], "--from"),
            (&["fetch", "work"], "--resources"),
            (&["import", "pack.zip", "work"], "--offline"),
        ] {
            let refused = format!("{} takes no {option}", args[0]);
            assert_eq!(given(args, &[option]), Err(refused));
        }
        let port = ["--from", "--resources", "--offline"];
        assert_eq!(given(&["port", "pack.zip", "work"], &port), Ok(()));
        let world = ["--world", "--config"];
        assert_eq!(given(&["upgrade-datapack", "pack.zip"], &world), Ok(()));
        assert_eq!(
            given(&["upgrade-datapack", "pack.zip", "out"], &world),
            Err("unknown argument out".into())
        );
    }
}
