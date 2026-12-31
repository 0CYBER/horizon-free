use super::*;

/// Reports a mod turned on or off.
fn switched(e: &horizon_launcher::browser::installed::Entry, on: bool, as_json: bool) {
    match as_json {
        true => {
            let mut value = serde_json::to_value(e).unwrap_or_default();
            value["enabled"] = on.into();
            json(value);
        }
        false => println!("{} is {}.", e.title, if on { "on" } else { "off" }),
    }
}

/// Installs the native mods of `found` (a GitHub link, resolved) into the game folder `home`: the
/// warning and the exact source link first, and nothing downloaded without `trust`.
pub(super) fn run(action: ModsCmd, as_json: bool) -> Result<(), String> {
    use horizon_launcher::browser::{horizon, installed, java_instance, Kind, Query, SourceId};
    use horizon_launcher::modpacks;
    // What the browser installs goes into an instance's game folder; Java mods' checks are kept
    // in the default one, shared by all.
    let instance = match &action {
        ModsCmd::List { instance }
        | ModsCmd::Search { instance, .. }
        | ModsCmd::Install { instance, .. }
        | ModsCmd::Update { instance, .. }
        | ModsCmd::Remove { instance, .. }
        | ModsCmd::AddGithub { instance, .. }
        | ModsCmd::UpdateGithub { instance, .. }
        | ModsCmd::Enable { instance, .. }
        | ModsCmd::Disable { instance, .. } => match instance {
            Some(name) => Some(instances::find(name)?),
            None => Some(instances::selected()),
        },
        ModsCmd::Check { .. } => None,
    };
    // A Java instance gets the source's own files, for its version and loader.
    let java = instance
        .as_ref()
        .and_then(|i| i.java.as_ref())
        .map(|j| j.target());
    let home = match (&action, &instance) {
        (ModsCmd::Search { .. }, _) | (_, None) => backend::game_home(),
        (_, Some(i)) => i.home.clone(),
    };
    // What is found, installed and updated is for the game this instance plays.
    let _game = instance
        .as_ref()
        .map(|i| horizon_launcher::game_shader_api::for_home(&i.home));
    let entry_json = |e: &installed::Entry| serde_json::to_value(e).unwrap_or_default();
    let line = |label: &str, f: f32| progress(label.to_string())(f);
    // Search is read-only and looks at the default home: a malformed
    // registry there must not stop it. The strict preflight (and the
    // revocation it feeds) belongs to the commands that act on installs.
    let from_registry = !matches!(action, ModsCmd::Search { .. })
        && installed::Installed::load(&home)?
            .entries
            .iter()
            .any(|e| e.source == SourceId::Horizon);
    if from_registry {
        if let Ok(index) = horizon::index() {
            for said in horizon::turn_off_revoked(&index, &home) {
                eprintln!("{said}");
            }
        }
    }
    let on = matches!(action, ModsCmd::Enable { .. });
    match action {
        ModsCmd::List { .. } => {
            let list = installed::Installed::load(&home)?.entries;
            if as_json {
                json(list.iter().map(entry_json).collect());
            } else if list.is_empty() && github_mods::origins(&home).is_empty() {
                println!(
                    "Nothing installed from the browser yet: horizon-launcher mods search <text>"
                );
            }
            for o in horizon_launcher::github_mods::origins(&home)
                .iter()
                .filter(|_| !as_json && java.is_none())
            {
                println!(
                    "{} {}  (native mod, from GitHub: {})\n  {}",
                    o.id,
                    o.version,
                    o.label(),
                    o.source_url()
                );
            }
            for e in list.iter().filter(|_| !as_json) {
                let off = java.is_some() && !java_instance::is_on(&home, e);
                println!(
                    "{}{}  {}  ({}, {})\n  {}  {}",
                    e.title,
                    if off { " (off)" } else { "" },
                    e.number,
                    e.source.label(),
                    e.slug,
                    e.file,
                    e.checksum
                );
            }
        }
        ModsCmd::Search {
            text,
            kind,
            everything,
            source,
            ..
        } => {
            let kind = match kind {
                KindArg::Resource => Kind::ResourcePack,
                KindArg::Modpack => Kind::Modpack,
                KindArg::Mod => Kind::Mod,
                KindArg::Shader => Kind::Shader,
                KindArg::Datapack => Kind::DataPack,
            };
            if let Some(target) = &java {
                let (source, text) = (source.get()?, text.join(" "));
                let mut found = source.search(&target.query(&text, kind))?;
                if source.id().named(&text).is_some() {
                    target.mark(&mut found, |p| source.versions(p));
                }
                if as_json {
                    json(found.iter().map(|p| serde_json::json!({
                        "id": p.id, "slug": p.slug, "title": p.title, "summary": p.summary,
                        "author": p.author, "downloads": p.downloads, "page": p.page,
                        "license": p.license, "blocked": p.blocked,
                    })).collect());
                }
                for p in found.iter().filter(|_| !as_json) {
                    println!(
                        "{}  ({})  {} downloads\n  {}",
                        p.title, p.slug, p.downloads, p.summary
                    );
                    if let Some(why) = &p.blocked {
                        println!("  {why}");
                    }
                }
                return Ok(());
            }
            let mut query = Query {
                everything,
                ..Query::new(&text.join(" "), kind)
            };
            let source = source.get()?;
            if let Some(i) = &instance {
                query.for_instance(source.id(), i);
            }
            let found = source.search(&query)?;
            let datapack = kind == Kind::DataPack;
            if as_json {
                json(found.iter().map(|p| {
                    let support = p.support();
                    serde_json::json!({
                        "id": p.id, "slug": p.slug, "title": p.title, "summary": p.summary,
                        "author": p.author, "downloads": p.downloads, "page": p.page,
                        "license": p.license, "support": support.label(), "reason": support.reason(),
                        "built_for": p.built_for(),
                        "about": if p.source == SourceId::Horizon { horizon::trust_and_capabilities(&p.id, instance.as_ref()) } else { Vec::new() },
                    })
                }).collect());
            } else {
                if datapack && !found.is_empty() {
                    println!("{}\n", horizon_launcher::browser::datapack_support());
                }
                for p in &found {
                    let support = p.support();
                    if p.source == SourceId::Horizon {
                        println!("{}  ({})  {}\n  {}", p.title, p.slug, p.author, p.summary);
                        if let Some(target) = p.built_for() {
                            println!("  {target}");
                        }
                        for line in horizon::trust_and_capabilities(&p.id, instance.as_ref()) {
                            println!("  {line}");
                        }
                        if let Some(why) = support.reason() {
                            println!("  {} · {why}", support.label());
                        }
                        continue;
                    }
                    let unchecked = p.kind == Kind::Mod && support.installable();
                    println!(
                        "{}  ({})  {} · {} downloads\n  {}",
                        p.title,
                        p.slug,
                        if unchecked {
                            "Not checked"
                        } else {
                            support.label()
                        },
                        p.downloads,
                        p.summary
                    );
                    if unchecked {
                        println!("  horizon-launcher mods check {}", p.slug);
                    } else if datapack {
                        println!("  horizon-launcher mods install {} --world <world>", p.slug);
                    } else if let Some(why) = support.reason() {
                        println!("  {why}");
                    }
                }
            }
        }
        ModsCmd::Check {
            project,
            everything,
            source,
        } => {
            let source = source.get()?;
            let p = source.project(&project)?;
            if p.kind != Kind::Mod {
                return Err(format!("{} isn't a Java mod.", p.title));
            }
            let (version, c) = horizon_launcher::browser::java::check_project(
                &home,
                &*source,
                &p,
                everything,
                &progress(p.title.clone()),
            )?;
            if as_json {
                let mut v = serde_json::to_value(&c).unwrap_or_default();
                v["version"] = version.number.clone().into();
                v["label"] = c.verdict.label().into();
                println!("{v}");
                return Ok(());
            }
            println!(
                "{} {} ({} {}): {}. {}",
                p.title,
                version.number,
                c.loader,
                c.mod_id,
                c.verdict.label(),
                c.summary
            );
            for line in &c.ports {
                println!("  ports: {line}");
            }
            for line in &c.skipped {
                println!("  doesn't: {line}");
            }
        }
        ModsCmd::Install {
            project,
            everything,
            source,
            world,
            go_back,
            instance,
        } => {
            let source = source.get()?;
            let p = source.project(&project)?;
            if let Some(world) = world {
                let world = horizon_launcher::worlds::find(&home, &world)?;
                let done = installed::install_datapack(
                    &*source,
                    &p,
                    everything,
                    &world.path,
                    &progress(p.title.clone()),
                )?;
                if as_json {
                    json(serde_json::json!({
                        "world": world.folder, "file": done.pack.file, "version": done.number,
                        "runs": done.coverage.read, "not_read": done.coverage.unread,
                    }));
                } else {
                    println!(
                        "{} {} is in {}'s data packs as {}: the game turns it on when the world \
                         opens. {}",
                        p.title,
                        done.number,
                        world.name,
                        done.pack.file,
                        done.coverage.summary()
                    );
                }
                return Ok(());
            }
            if p.kind == Kind::DataPack {
                return Err(format!(
                    "{} is a data pack: say which world with --world.",
                    p.title
                ));
            }
            if p.kind == Kind::Modpack && p.source == SourceId::Horizon {
                let pack = horizon::pack::install(&p.id, &line)?;
                let notice = pack
                    .skipped_configs
                    .then(|| tr("Kept existing mod configs. Only missing configs are installed."));
                if as_json {
                    let mut result = serde_json::json!({
                        "pack": pack.id, "version": pack.version, "mods": pack.mods,
                        "home": horizon::pack::home(&pack.work),
                    });
                    if let Some(message) = notice {
                        result["skipped_configs"] = true.into();
                        result["notice"] = message.into();
                    }
                    json(result);
                } else {
                    println!(
                        "{} {} is installed as its own profile, with {}.",
                        pack.name,
                        pack.version,
                        pack.mods.join(", ")
                    );
                    if let Some(message) = notice {
                        println!("{message}");
                    }
                    if !pack.held_off.is_empty() {
                        println!(
                            "{}",
                            trf(
                                "Native mods left off until you allow them: {mods}.",
                                &[("mods", &pack.held_off.join(", "))]
                            )
                        );
                    }
                    println!("Play it: horizon-launcher modpack play {}", pack.id);
                }
                return Ok(());
            }
            if p.kind == Kind::Modpack {
                let folder = modpacks::downloads()?;
                let file = installed::fetch_modpack(
                    &*source,
                    &p,
                    folder.path(),
                    &progress(p.title.clone()),
                )?;
                let log = &|line: String| eprintln!("{line}");
                let resources = backend::resolve_version(None)
                    .ok()
                    .filter(|t| backend::check_prepared(t))
                    .map(|t| backend::resources(&t));
                let pack = modpacks::import_and_port(&file, resources.as_deref(), log)?;
                if as_json {
                    json(content::modpack_json(&pack));
                } else {
                    println!("{} ({})", modpacks::outcome(&pack), pack.summary());
                    println!("Play it: horizon-launcher modpack play {}", pack.slug);
                }
                return Ok(());
            }
            let done = match &java {
                Some(target) => java_instance::install(&*source, target, &p, &home, &line)?,
                None if go_back => installed::install(&*source, &p, everything, &home, &line)?,
                None => {
                    let command = horizon::go_back_command(&p.id, instance.as_deref());
                    let refusal = |old: &installed::Entry, number: &str| {
                        Some(horizon::asks_to_go_back(old, number, &command))
                    };
                    installed::install_forward(&*source, &p, everything, &home, &refusal, &line)?
                }
            };
            if as_json {
                json(done.iter().map(entry_json).collect());
            }
            for e in done.iter().filter(|_| !as_json) {
                println!("{} {}: {} ({})", e.title, e.number, e.file, e.checksum);
                for s in &e.skipped {
                    println!("  not ported: {s}");
                }
            }
        }
        ModsCmd::Update {
            project,
            check,
            instance,
        } => {
            let list = installed::Installed::load(&home)?.entries;
            let chosen: Vec<_> = list
                .iter()
                .filter(|e| {
                    project
                        .as_deref()
                        .is_none_or(|n| e.project == n || e.slug == n)
                })
                .collect();
            if chosen.is_empty() {
                return Err(match project {
                    Some(n) => format!("{n} wasn't installed by the browser."),
                    None => "Nothing installed from the browser yet.".into(),
                });
            }
            let update = |e: &installed::Entry| -> Result<(), String> {
                let Some(source) = horizon_launcher::browser::source(e.source) else {
                    println!("{}: {} isn't available here.", e.title, e.source.label());
                    return Ok(());
                };
                let newer = match &java {
                    Some(target) => java_instance::update_for(&*source, target, &home, e)?,
                    None => installed::update_for(&*source, &home, e)?,
                };
                match newer {
                    None if e.source == SourceId::Horizon && horizon::newer_listed(&home, e) => {
                        println!(
                            "{}",
                            trf(
                                "{mod} {version}: the newest version for this build is installed.",
                                &[("mod", &e.title), ("version", &e.number)],
                            )
                        )
                    }
                    None => println!("{} {}: up to date.", e.title, e.number),
                    // Going back is for the player to ask for, by its own command.
                    Some(v) if installed::Offer::new(e, &v).back => println!(
                        "{} {}: no newer version works here. To go back to {}: {}",
                        e.title,
                        e.number,
                        v.number,
                        horizon::go_back_command(&e.project, instance.as_deref())
                    ),
                    Some(v) if check => {
                        println!("{} {}: {} is available.", e.title, e.number, v.number)
                    }
                    Some(_) => {
                        let p = source.project(&e.project)?;
                        let done = match &java {
                            Some(target) => {
                                java_instance::install(&*source, target, &p, &home, &line)?
                            }
                            None => installed::update(&*source, &p, &home, &line)?,
                        };
                        for done in done {
                            println!("{} {}: {}", done.title, done.number, done.file);
                        }
                    }
                }
                Ok(())
            };
            // One mod that can't be updated doesn't hold up the others.
            let failed: Vec<_> = chosen.into_iter().filter_map(|e| update(e).err()).collect();
            if !failed.is_empty() {
                return Err(failed.join("\n"));
            }
        }
        ModsCmd::AddGithub {
            url,
            mod_id,
            all,
            approve_dependency,
            trust_native_code,
            ..
        } => {
            let link = github_mods::parse(&url)?;
            let found = github_mods::resolve(&link, &github_mods::api)?;
            github_native(
                &home,
                java.is_some(),
                &found,
                mod_id.as_deref(),
                all,
                trust_native_code,
                &approve_dependency,
            )?;
        }
        ModsCmd::UpdateGithub {
            id,
            check,
            approve_dependency,
            trust_native_code,
            ..
        } => {
            if java.is_some() {
                return Err("Native mods from GitHub are for Horizon instances.".into());
            }
            let mut origins = github_mods::origins(&home);
            origins.retain(|o| id.as_deref().is_none_or(|i| o.id == i));
            if origins.is_empty() {
                return Err(match id {
                    Some(i) => format!("{i} wasn't installed from GitHub."),
                    None => "No native mod was installed from GitHub: horizon-launcher mods add-github <url>".into(),
                });
            }
            let mut failed = Vec::new();
            for o in origins {
                let latest = match github_mods::resolve(&o.follows(), &github_mods::api) {
                    Ok(latest) => latest,
                    Err(error) => {
                        failed.push(format!("{}: {error}", o.id));
                        continue;
                    }
                };
                if !github_mods::is_update(&o, &latest) {
                    println!("{} {}: up to date ({}).", o.id, o.version, o.label());
                    continue;
                }
                println!(
                    "{}",
                    trf(
                        "Found {source}. Availability for {id} is unverified (installed {installed}).",
                        &[("source", &latest.label()), ("id", &o.id), ("installed", &o.label())],
                    )
                );
                if !check {
                    if let Err(error) = github_native(
                        &home,
                        false,
                        &latest,
                        Some(&o.id),
                        false,
                        trust_native_code,
                        &approve_dependency,
                    ) {
                        failed.push(format!("{}: {error}", o.id));
                    }
                }
            }
            if !failed.is_empty() {
                return Err(failed.join("\n"));
            }
        }
        ModsCmd::Remove { project, .. }
            if java.is_none() && github_mods::origin(&home, &project).is_some() =>
        {
            github_mods::remove(&home, &project)?;
            match as_json {
                true => json(serde_json::json!({ "removed": project })),
                false => println!("Removed {project} (installed from GitHub)."),
            }
        }
        ModsCmd::Remove { project, .. } => {
            let e = match java {
                Some(_) => java_instance::remove(&home, &project)?,
                None => installed::remove(&home, &project)?,
            };
            match as_json {
                true => json(serde_json::json!({ "removed": entry_json(&e) })),
                false => println!("Removed {} ({}).", e.title, e.file),
            }
        }
        ModsCmd::Enable { project, .. } | ModsCmd::Disable { project, .. } if java.is_some() => {
            let e = installed::Installed::load(&home)?
                .lookup(&project)
                .cloned()
                .ok_or_else(|| format!("{project} wasn't installed by the browser."))?;
            if let Some(warning) = java_instance::set_on(&home, &e, on)? {
                eprintln!("{warning}");
            }
            switched(&e, on, as_json);
        }
        ModsCmd::Enable { project, .. } | ModsCmd::Disable { project, .. } => {
            let e = installed::Installed::load(&home)?
                .lookup(&project)
                .cloned()
                .ok_or_else(|| format!("{project} wasn't installed by the browser."))?;
            let id = horizon::mod_id(&e)
                .filter(|_| e.kind == Kind::Mod)
                .ok_or_else(|| format!("{} isn't a mod: only mods turn on and off.", e.title))?;
            if on {
                if let Some(r) = horizon::index()
                    .ok()
                    .filter(|_| e.source == SourceId::Horizon)
                    .and_then(|i| {
                        i.revoked(&e.project, e.checksum.trim_start_matches("SHA-256:"))
                            .cloned()
                    })
                {
                    return Err(format!("{} was taken down: {}", e.title, r.reason));
                }
            }
            horizon_launcher::browser::java::set_enabled(&home, id, on)?;
            switched(&e, on, as_json);
        }
    }
    Ok(())
}
