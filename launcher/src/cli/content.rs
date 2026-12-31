use super::*;

pub(super) fn pack_json(p: &horizon_launcher::packs::Pack) -> serde_json::Value {
    serde_json::json!({
        "kind": format!("{:?}", p.kind).to_lowercase(), "file": p.file, "title": p.title,
        "description": p.description, "enabled": p.enabled, "path": p.path,
    })
}

pub(super) fn game_packs(action: PacksCmd, as_json: bool) -> Result<(), String> {
    use horizon_launcher::packs::{self, Kind};
    let home = |instance: Option<String>| -> Result<PathBuf, String> {
        Ok(match instance {
            Some(name) => instances::find(&name)?.home,
            None => instances::selected().home,
        })
    };
    let set = |home: PathBuf, kind: Kind, query: &str, on: bool| -> Result<(), String> {
        let mut pack = packs::find(&home, kind, query)?;
        packs::set_enabled(&home, &pack, on)?;
        pack.enabled = on;
        match as_json {
            true => json(pack_json(&pack)),
            false => println!("{} is {}.", pack.title, if on { "on" } else { "off" }),
        }
        Ok(())
    };
    match action {
        PacksCmd::List { kind, instance } => {
            let home = home(instance)?;
            let kinds = match kind {
                Some(k) => vec![Kind::from(k)],
                None => vec![Kind::Resource, Kind::Shader],
            };
            let all: Vec<packs::Pack> = kinds.iter().flat_map(|k| packs::list(&home, *k)).collect();
            if as_json {
                json(all.iter().map(pack_json).collect());
            }
            for k in kinds.iter().filter(|_| !as_json) {
                println!("{}:", k.folder());
                let these: Vec<_> = all.iter().filter(|p| p.kind == *k).collect();
                if these.is_empty() {
                    println!("    none");
                }
                for p in these {
                    let on = if p.enabled { "on " } else { "off" };
                    match p.title == p.file {
                        true => println!("  {on} {}", p.file),
                        false => println!("  {on} {} ({})", p.title, p.file),
                    }
                }
            }
        }
        PacksCmd::Add { file, instance } => {
            let pack = packs::add(&home(instance)?, &file)?;
            match as_json {
                true => json(pack_json(&pack)),
                false => println!("Added {} to {} (off).", pack.file, pack.kind.folder()),
            }
        }
        PacksCmd::On {
            pack,
            kind,
            instance,
        } => set(home(instance)?, kind.into(), &pack, true)?,
        PacksCmd::Off {
            pack,
            kind,
            instance,
        } => set(home(instance)?, kind.into(), &pack, false)?,
        PacksCmd::Remove {
            pack,
            kind,
            instance,
        } => {
            let home = home(instance)?;
            let p = packs::find(&home, kind.into(), &pack)?;
            packs::remove(&home, &p)?;
            trashed(&p.file, &p.file, &p.path, as_json);
        }
    }
    Ok(())
}

/// Reports what went to the trash: `id` is what the commands take.
fn trashed(id: &str, name: &str, path: &std::path::Path, as_json: bool) {
    match as_json {
        true => json(serde_json::json!({ "deleted": id, "trashed": path })),
        false => println!("{name} is in the trash."),
    }
}

pub(super) fn screenshots(action: ScreenshotsCmd, as_json: bool) -> Result<(), String> {
    use horizon_launcher::screenshots;
    let home = |instance: Option<String>| -> Result<PathBuf, String> {
        Ok(match instance {
            Some(name) => instances::find(&name)?.home,
            None => instances::selected().home,
        })
    };
    match action {
        ScreenshotsCmd::List { instance } => {
            let home = home(instance)?;
            let shots = screenshots::list(&home);
            if as_json {
                json(
                    shots
                        .iter()
                        .map(|s| {
                            let millis = s
                                .taken
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |d| d.as_millis() as u64);
                            serde_json::json!({ "name": s.name, "path": s.path, "taken_ms": millis, "size": s.size })
                        })
                        .collect(),
                );
            } else if shots.is_empty() {
                println!("No screenshots in {}", screenshots::folder(&home).display());
            }
            for s in shots.iter().filter(|_| !as_json) {
                println!("{}", s.path.display());
            }
        }
        ScreenshotsCmd::Delete {
            screenshot,
            instance,
        } => {
            let shot = screenshots::find(&home(instance)?, &screenshot)?;
            screenshots::delete(&shot)?;
            trashed(&shot.name, &shot.name, &shot.path, as_json);
        }
    }
    Ok(())
}

pub(super) fn multiplayer(action: MultiplayerCmd, as_json: bool) -> Result<(), String> {
    let home = |instance: Option<String>| -> Result<PathBuf, String> {
        Ok(match instance {
            Some(name) => instances::find(&name)?.home,
            None => instances::selected().home,
        })
    };
    let value = |s: &server_list::Server| serde_json::json!({ "name": s.name, "address": s.ip, "icon": s.icon.is_some() });
    match action {
        MultiplayerCmd::List { instance } => {
            let home = home(instance)?;
            let servers = server_list::List::load(&home).servers();
            if as_json {
                json(servers.iter().map(value).collect());
            } else if servers.is_empty() {
                println!("No servers in {}", home.join("servers.dat").display());
            }
            for (i, s) in servers.iter().enumerate().filter(|_| !as_json) {
                println!("{}. {} ({})", i + 1, s.name, s.ip);
            }
        }
        MultiplayerCmd::Add {
            address,
            name,
            instance,
        } => {
            let home = home(instance)?;
            let mut list = server_list::List::load(&home);
            list.add(name.as_deref().unwrap_or(""), &address)?;
            list.save(&home)?;
            // `add` puts it last.
            let added = list.servers().pop();
            match added.filter(|_| as_json) {
                Some(server) => json(value(&server)),
                None => println!("Added {}.", address.trim()),
            }
        }
        MultiplayerCmd::Remove { server, instance } => {
            let home = home(instance)?;
            let mut list = server_list::List::load(&home);
            let (i, _) = server_list::find(&list, &server)?;
            let gone = list.remove(i)?;
            list.save(&home)?;
            match as_json {
                true => json(serde_json::json!({ "removed": value(&gone) })),
                false => println!("Removed {} ({}).", gone.name, gone.ip),
            }
        }
    }
    Ok(())
}

pub(super) fn worlds(action: WorldsCmd, as_json: bool) -> Result<(), String> {
    use horizon_launcher::datapacks;
    use horizon_launcher::worlds::{self, World};
    let home = |instance: Option<String>| -> Result<PathBuf, String> {
        Ok(match instance {
            Some(name) => instances::find(&name)?.home,
            None => instances::selected().home,
        })
    };
    let value = |w: &World| {
        let millis = w
            .last_played
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        serde_json::json!({
            "folder": w.folder, "name": w.name, "mode": w.mode, "version": w.version,
            "last_played_ms": millis, "size": w.size, "path": w.path, "icon": w.icon,
        })
    };
    let pack_value = |p: &datapacks::DataPack| serde_json::json!({ "file": p.file, "description": p.description, "enabled": p.enabled, "path": p.path });
    match action {
        WorldsCmd::List { instance } => {
            let home = home(instance)?;
            let all = worlds::list(&home);
            if as_json {
                json(all.iter().map(value).collect());
            } else if all.is_empty() {
                println!("No worlds in {}", home.join("saves").display());
            }
            for w in all.iter().filter(|_| !as_json) {
                let version = w.version.as_deref().unwrap_or("unknown version");
                let mb = w.size as f64 / 1_000_000.0;
                println!(
                    "{} ({})\n    {}, {version}, {mb:.1} MB",
                    w.name, w.folder, w.mode
                );
            }
        }
        WorldsCmd::Backup { world, instance } => {
            let home = home(instance)?;
            let zip = worlds::backup(&home, &worlds::find(&home, &world)?)?;
            match as_json {
                true => json(serde_json::json!({ "backup": zip })),
                false => println!("{}", zip.display()),
            }
        }
        WorldsCmd::Copy { world, instance } => {
            let home = home(instance)?;
            let copy = worlds::copy(&worlds::find(&home, &world)?)?;
            match as_json {
                true => json(value(&copy)),
                false => println!("Copied to {} ({})", copy.name, copy.folder),
            }
        }
        WorldsCmd::Delete { world, instance } => {
            let home = home(instance)?;
            let w = worlds::find(&home, &world)?;
            worlds::delete(&w)?;
            trashed(&w.folder, &w.name, &w.path, as_json);
        }
        WorldsCmd::DatapackList { world, instance } => {
            let w = worlds::find(&home(instance)?, &world)?;
            let packs = datapacks::list(&w.path);
            if as_json {
                json(packs.iter().map(pack_value).collect());
            } else if packs.is_empty() {
                println!("No data packs in {}", w.name);
            }
            for p in packs.iter().filter(|_| !as_json) {
                let on = if p.enabled { "on " } else { "off" };
                println!("  {on} {}  {}", p.file, p.description);
            }
        }
        WorldsCmd::DatapackAdd {
            world,
            file,
            instance,
        } => {
            let w = worlds::find(&home(instance)?, &world)?;
            let p = datapacks::add(&w.path, &file)?;
            match as_json {
                true => json(pack_value(&p)),
                false => println!(
                    "Added {} to {}: the game turns it on when the world opens.",
                    p.file, w.name
                ),
            }
        }
        WorldsCmd::DatapackRemove {
            world,
            pack,
            instance,
        } => {
            let w = worlds::find(&home(instance)?, &world)?;
            let p = datapacks::find(&w.path, &pack)?;
            datapacks::remove(&w.path, &p)?;
            trashed(&p.file, &p.file, &p.path, as_json);
        }
    }
    Ok(())
}

/// Resolve and prepare the chosen pack before the CLI's jar preparation and game launch.
pub(super) fn pack_play_command(
    pack: &str,
    version: Option<&str>,
    client: impl FnOnce(&str) -> Result<(Command, Option<String>), String>,
) -> Result<(Command, Option<String>), String> {
    use horizon_launcher::{browser::horizon, modpacks};
    let registry = horizon::pack::packs_dir().join(pack);
    let work = match std::fs::symlink_metadata(&registry) {
        Ok(_) => registry,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => modpacks::ports_dir().join(pack),
        Err(e) => return Err(format!("{}: {e}", registry.display())),
    };
    let instance = instances::pack_for_launch(&work)?;
    let tag = instance.resolve_version(version)?;
    let (mut cmd, recheck) = client(&tag)?;
    instances::apply(&mut cmd, &instance)?;
    Ok((cmd, recheck))
}

pub(super) fn modpack_json(p: &horizon_launcher::modpacks::Imported) -> serde_json::Value {
    use horizon_port_pack::report::Status;
    serde_json::json!({
        "pack": p.slug, "name": p.title(), "summary": p.summary(),
        "counts": Status::ALL.iter().map(|s| (s.label(), p.count(*s))).collect::<std::collections::BTreeMap<_, _>>(),
        "portable": p.portable, "ported_mods": p.mods.len(), "jars": p.jars(),
        "report": p.work.join("coverage.md"),
    })
}

pub(super) fn modpack(action: ModpackCmd, as_json: bool) -> Result<i32, String> {
    use horizon_launcher::browser::horizon;
    use horizon_launcher::modpacks::{self, Imported};
    use horizon_port_pack::report::Status;
    let log = &|line: String| eprintln!("{line}");
    let work = |pack: &str| {
        let registry = horizon::pack::packs_dir().join(pack);
        if horizon::pack::is_pack(&registry) {
            return Ok(registry);
        }
        let work = modpacks::ports_dir().join(pack);
        modpacks::load(&work).map(|_| work)
    };
    let show = |p: &Imported| {
        let counts: Vec<String> = Status::ALL
            .iter()
            .map(|s| format!("{} {}", p.count(*s), s.label()))
            .collect();
        if as_json {
            json(modpack_json(p));
        } else {
            println!(
                "{}  ({})\n  {}\n  {}",
                p.title(),
                p.slug,
                p.summary(),
                counts.join(", ")
            );
            println!(
                "  {} portable, {} carried over, {} data packs for new worlds",
                p.portable,
                p.mods.len(),
                p.datapacks
            );
            if let Some(jars) = p.jars() {
                println!("  {jars}");
            }
            println!("  {}", p.work.join("coverage.md").display());
        }
    };
    match action {
        ModpackCmd::List => {
            let packs = modpacks::list();
            let registry = horizon::pack::list();
            if as_json {
                let listed = registry.iter().map(|p| {
                    serde_json::json!({
                        "pack": p.id, "name": p.name, "version": p.version, "source": "horizon",
                        "mods": p.mods,
                    })
                });
                json(packs.iter().map(modpack_json).chain(listed).collect());
                return Ok(0);
            }
            if packs.is_empty() && registry.is_empty() {
                println!("No modpack imported yet: horizon-launcher modpack import <pack>");
            }
            packs.iter().for_each(show);
            for p in &registry {
                println!(
                    "{} {}  ({}, from Horizon's registry)\n  {}",
                    p.name,
                    p.version,
                    p.id,
                    p.mods.join(", ")
                );
            }
        }
        ModpackCmd::Import { path } => show(&modpacks::import(&path, log)?),
        ModpackCmd::Port {
            pack,
            from,
            version,
        } => {
            let tag = backend::resolve_version(version.as_deref()).ok();
            let resources = tag
                .filter(|t| backend::check_prepared(t))
                .map(|t| backend::resources(&t));
            show(&modpacks::port(
                &work(&pack)?,
                resources.as_deref(),
                from.as_deref(),
                log,
            )?)
        }
        ModpackCmd::Play {
            pack,
            version,
            allow_jar_downloads,
        } => {
            let (mut cmd, recheck) =
                pack_play_command(&pack, version.as_deref(), backend::client_with_recheck)?;
            horizon_launcher::jars::prepare_launch(
                &mut cmd,
                &Default::default(),
                horizon_launcher::jars::Permission::headless(allow_jar_downloads),
            )
            .map_err(|error| error.to_string())?;
            return attached_with_recheck(cmd, recheck);
        }
        ModpackCmd::Remove { pack } => instances::remove_pack(&work(&pack)?)?,
    }
    Ok(0)
}
