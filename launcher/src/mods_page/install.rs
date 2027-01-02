use super::*;

pub(super) fn current_offers(
    found: HashMap<(SourceId, String), UpdateOffer>,
    installed: &installed::Installed,
) -> HashMap<(SourceId, String), installed::Offer> {
    found
        .into_iter()
        .filter_map(|((source, id), offer)| {
            installed
                .find(source, &id)
                .filter(|entry| entry.version == offer.installed_version)
                .map(|_| ((source, id), offer.offer))
        })
        .collect()
}

/// The offer a lookup leaves. A site that can't be asked now says nothing about the one it gave
/// before; Horizon's list is read from its copy, so there a failure can be a mod taken down.
pub(super) fn offer_after(
    source: SourceId,
    newer: Result<Option<installed::Offer>, String>,
    shown: Option<installed::Offer>,
) -> Option<installed::Offer> {
    newer.unwrap_or_else(|_| shown.filter(|_| source != SourceId::Horizon))
}

/// Whether Update all updates `entry`.
pub(super) fn goes_forward(
    updates: &HashMap<(SourceId, String), installed::Offer>,
    entry: &installed::Entry,
) -> bool {
    updates
        .get(&(entry.source, entry.project.clone()))
        .is_some_and(|offer| !offer.back && offer.held_by.is_none())
}

pub(super) fn confirm_pack(
    tx: &Sender<Event>,
    title: String,
    reason: &str,
    action: &'static str,
) -> bool {
    let (reply, answer) = channel();
    tx.send(Event::ConfirmPack {
        title,
        reason: reason.to_owned(),
        action,
        reply,
    })
    .is_ok()
        && answer.recv().unwrap_or(false)
}

/// Whether to put the older version `number` in place of `old`, all in the title: Linux's dialog
/// cuts a long detail off.
pub(super) fn go_back_question(old: &installed::Entry, number: &str) -> String {
    trf(
        "Go back from {mod} {installed} to {version}? This can lose what {installed} added to your worlds, such as its blocks and items.",
        &[
            ("mod", old.title.as_str()),
            ("installed", old.number.as_str()),
            ("version", number),
        ],
    )
}

/// Installs with `put`, which stops where a mod would go back to an older version: `ask`
/// decides about each, and only what the player agreed to is
/// replaced. `offered` is the step back that was asked for, known before anything is downloaded.
pub(super) fn install_asking(
    offered: Option<(&installed::Entry, &str)>,
    ask: &dyn Fn(&installed::Entry, &str) -> bool,
    put: &dyn Fn(horizon::Refusal<'_>) -> Result<Vec<installed::Entry>, String>,
) -> Result<Vec<installed::Entry>, String> {
    let mut agreed: Vec<(String, String)> = Vec::new();
    let mut next = offered.map(|(old, to)| (old.clone(), to.to_owned()));
    loop {
        if let Some((old, to)) = next.take() {
            if !ask(&old, &to) {
                return Err(tr("Installation canceled.").into());
            }
            agreed.push((old.project, to));
        }
        let stopped = std::cell::RefCell::new(None);
        let done = put(&|old, to| {
            if agreed
                .iter()
                .any(|(id, number)| *id == old.project && number == to)
            {
                return None;
            }
            *stopped.borrow_mut() = Some((old.clone(), to.to_owned()));
            Some(horizon::only_older(old, to))
        });
        next = stopped.into_inner();
        if next.is_none() {
            return done;
        }
    }
}

impl Launcher {
    /// Looks for newer versions of what the browser installed.
    pub(super) fn mods_check_updates(&mut self) {
        let entries = self.mods.installed.clone();
        let check = self.mods.update_check;
        if entries.is_empty() {
            return;
        }
        let tx = self.mods.tx.clone();
        let java = self.mods.java.clone();
        let home = self.mods.home();
        let mut shown = self.mods.updates.clone();
        std::thread::spawn(move || {
            // One for all of them: each would read the game's mod calls again.
            let _game = java
                .is_none()
                .then(|| horizon_launcher::game_shader_api::for_home(&home));
            let mut found = HashMap::new();
            for e in entries {
                // A Horizon row whose file is missing offers Remove, not an update. (A Java
                // instance's jar turned off is renamed: its recorded file isn't there.)
                if java.is_none() && installed::file_missing(&home, &e) {
                    continue;
                }
                let Some(source) = browser::source(e.source) else {
                    continue;
                };
                let newer = match &java {
                    Some(target) => java_instance::offer_for(&*source, target, &home, &e),
                    None => installed::update_for(&*source, &home, &e)
                        .map(|v| v.map(|v| installed::Offer::new(&e, &v))),
                };
                let key = (e.source, e.project);
                let shown = shown.remove(&key).filter(|o| o.number != e.number);
                if let Some(offer) = offer_after(e.source, newer, shown) {
                    found.insert(
                        key,
                        UpdateOffer {
                            installed_version: e.version,
                            offer,
                        },
                    );
                }
            }
            let _ = tx.send(Event::Updates(check, found));
        });
    }

    /// What Update all updates and what its button counts: each installed pack a newer version
    /// was found for, but not a Horizon mod whose file is gone now (its row offers Remove), nor
    /// one that could only go back to an older version (its row offers that).
    pub(crate) fn mods_updatable(&self) -> Vec<&installed::Entry> {
        if self.mods.updates.is_empty() {
            return Vec::new();
        }
        let home = self.mods.home();
        let mut todo: Vec<_> = self
            .mods
            .installed
            .iter()
            .filter(|e| goes_forward(&self.mods.updates, e))
            .filter(|e| self.mods.java.is_some() || !installed::file_missing(&home, e))
            .collect();
        todo.dedup_by(|a, b| a.source == b.source && a.project == b.project);
        todo
    }

    /// Updates every installed pack a newer version was found for, one after the other on a
    /// thread, each checked as an install is. One failing doesn't stop the others.
    pub(crate) fn mods_update_all(&mut self) {
        self.mods_load();
        let todo = self.mods_updatable().into_iter().cloned().collect();
        self.mods_update_entries(todo);
    }

    pub(super) fn mods_update_entries(&mut self, todo: Vec<installed::Entry>) {
        if self.mods.busy.is_some() || todo.is_empty() {
            return;
        }
        self.mods.message = None;
        self.mods.busy = Some(("all".into(), tr("Updating…").into(), 0.));
        let tx = self.mods.tx.clone();
        let home = self.mods.home();
        let java = self.mods.java.clone();
        let instance = self
            .selected_instance()
            .map_or_else(|| tr("Horizon").to_owned(), |i| i.name.clone());
        std::thread::spawn(move || {
            let count = todo.len();
            let (mut done, mut failed) = (Vec::new(), Vec::new());
            for (i, entry) in todo.into_iter().enumerate() {
                let step = |line: &str, f: f32| {
                    let overall = (i as f32 + f) / count as f32;
                    let _ = tx.send(Event::Progress(
                        trf(
                            "{current} of {count}: {line}",
                            &[
                                ("current", &(i + 1).to_string()),
                                ("count", &count.to_string()),
                                ("line", line),
                            ],
                        ),
                        overall,
                    ));
                };
                let updated = browser::source(entry.source)
                    .ok_or_else(|| {
                        trf(
                            "{source} isn't set up.",
                            &[("source", entry.source.label())],
                        )
                    })
                    .and_then(|source| {
                        if reviews_resource_pack(entry.kind, entry.source, java.as_ref()) {
                            return installed::update_modrinth_resource_pack(
                                &*source,
                                &entry,
                                &home,
                                &|version, reason| {
                                    let title = trf(
                                        "Update {pack} to {version} in {instance}?",
                                        &[
                                            ("pack", &entry.title),
                                            ("version", &version.number),
                                            ("instance", &instance),
                                        ],
                                    );
                                    confirm_pack(&tx, title, reason, tr("Update"))
                                },
                                &step,
                            );
                        }
                        let p = source.project(&entry.project)?;
                        if p.kind != entry.kind || !can_install_in(p.kind, p.source, java.as_ref())
                        {
                            return Err(tr(
                                "This pack cannot be installed in the selected instance.",
                            )
                            .into());
                        }
                        match &java {
                            Some(target) => {
                                java_instance::install(&*source, target, &p, &home, &step)
                            }
                            None => installed::update(&*source, &p, &home, &step),
                        }
                    });
                match updated {
                    Ok(entries) => {
                        done.extend(
                            entries
                                .into_iter()
                                .filter(|e| e.project == entry.project)
                                .map(|e| format!("{} {}", e.title, e.number)),
                        );
                        let _ = tx.send(Event::UpdateApplied(
                            home.clone(),
                            (entry.source, entry.project),
                        ));
                    }
                    Err(e) => failed.push(trf(
                        "{pack}: {reason}",
                        &[("pack", &entry.title), ("reason", &e)],
                    )),
                }
            }
            let updated = match done.is_empty() {
                true => String::new(),
                false => trf(
                    "Updated {packs}, checksums checked.",
                    &[("packs", &done.join(", "))],
                ),
            };
            let result = match failed.is_empty() {
                true if updated.is_empty() => Ok(tr("Already up to date.").into()),
                true => Ok(updated),
                false => Err(format!(
                    "{updated}\n{}",
                    trf("Not updated: {packs}", &[("packs", &failed.join("\n"))])
                )
                .trim()
                .to_string()),
            };
            let _ = tx.send(Event::Done(result, false, None));
        });
    }

    /// Installs (or updates) a project on a thread: a pack into its folder, a modpack into
    /// Modpacks.
    pub(crate) fn mods_install(&mut self, request: InstallRequest) {
        if self.mods.busy.is_some() {
            return;
        }
        self.mods_load();
        let Some(kind) = self.mods.install_kind(&request) else {
            return;
        };
        let (source, id) = request.item();
        if !can_install_in(kind, source, self.mods.java.as_ref()) {
            self.mods.message = Some(Err(tr(
                "This pack cannot be installed in the selected instance.",
            )
            .into()));
            return;
        }
        if matches!(request, InstallRequest::Installed(..))
            && reviews_resource_pack(kind, source, self.mods.java.as_ref())
        {
            if let Some(entry) = self
                .mods
                .installed
                .iter()
                .find(|e| e.source == source && e.project == id)
            {
                self.mods_update_entries(vec![entry.clone()]);
            }
            return;
        }
        let pack = match &request {
            InstallRequest::Browse(p) if self.mods.needs_pack_review(p) => Some(p.as_ref()),
            _ => None,
        };
        let mut reviewed_pack = None;
        if let Some(p) = pack {
            let open = self
                .mods
                .browse
                .open
                .as_ref()
                .filter(|o| o.project.source == p.source && o.project.id == p.id);
            match open.and_then(|o| o.pack_review.as_ref()) {
                Some(Ok(review)) if review.support.installable() => {
                    reviewed_pack = Some(review.clone());
                }
                _ => {
                    if open.is_none() {
                        self.mods_open(p.clone());
                    }
                    return;
                }
            }
        }
        let mut offer = None;
        if source == SourceId::Horizon && kind == PackKind::Mod {
            offer = match &request {
                InstallRequest::Browse(p) | InstallRequest::Companion(p) => {
                    self.mods.about(p).and_then(|a| a.offer.clone())
                }
                InstallRequest::Earlier(_, offer) => Some(offer.as_ref().clone()),
                InstallRequest::Palette(_) => self.mods.palette_offers.get(id).cloned(),
                InstallRequest::Installed(..) => None,
            };
            if offer.is_none() && !matches!(request, InstallRequest::Installed(..)) {
                self.mods.message = Some(Err(tr(
                    "Horizon couldn't verify this release against the selected build.",
                )
                .into()));
                return;
            }
        }
        // The first native mod: the trust notice, before anything is installed.
        let first_native = source == SourceId::Horizon
            && self.settings.native_mods_allowed_at.is_none()
            && offer
                .as_ref()
                .map_or_else(|| horizon::is_native_mod(id), horizon::fit::Offer::native);
        if first_native {
            self.pending_consent = Some(PendingConsent::Install(request));
            self.content_scroll
                .handle
                .set_offset(gpui::point(px(0.), px(0.)));
            return;
        }
        let id = id.to_owned();
        let known = match request {
            InstallRequest::Browse(p)
            | InstallRequest::Earlier(p, _)
            | InstallRequest::Companion(p)
            | InstallRequest::Palette(p) => Some(*p),
            InstallRequest::Installed(..) => None,
        };
        self.mods.message = None;
        self.mods.busy = Some((
            id.clone(),
            trf("Asking {source}…", &[("source", source.label())]),
            0.,
        ));
        // A new install: its fill starts from nothing, not where the last one stopped.
        motion::forget("mods-detail-wait");
        motion::forget(&format!("mods-row-install-{id}"));
        // An older version than the installed one is only installed once the player says so.
        let update = known.is_none();
        let key = (source, id.clone());
        let offered = self.mods.update_offer(&key).filter(|_| update);
        let back = offered.filter(|offer| offer.back).and_then(|offer| {
            let mut entries = self.mods.installed.iter();
            let entry = entries.find(|e| e.source == source && e.project == id)?;
            Some((entry.clone(), offer.number.clone()))
        });
        // Offered until it is installed: the player can still say no.
        if back.is_none() {
            self.mods.updates.remove(&key);
        }
        let everything = self.mods.everything || self.mods.browse.filters.other_version();
        // A modpack is ported for the selected version as soon as it is imported.
        let resources = self
            .selected()
            .filter(|tag| backend::is_prepared(tag))
            .map(|tag| backend::resources(tag));
        let tx = self.mods.tx.clone();
        let home = self.mods.home();
        let java = self.mods.java.clone();
        let instance = self
            .selected_instance()
            .map_or_else(|| "Horizon".to_string(), |i| i.name.clone());
        let world = self.mods.selected_world().cloned();
        std::thread::spawn(move || {
            let last = std::cell::Cell::new(-1);
            let progress = |line: &str, f: f32| {
                let pct = (f * 100.) as i32;
                if last.replace(pct) != pct {
                    let _ = tx.send(Event::Progress(line.to_string(), f));
                }
            };
            let mut modpack = false;
            let mut registry_pack = None;
            let result = browser::source(source)
                .ok_or_else(|| trf("{source} isn't set up.", &[("source", source.label())]))
                .and_then(|source| {
                    let p = match known {
                        Some(p) => p,
                        None => source.project(&id)?,
                    };
                    if p.kind != kind || !can_install_in(p.kind, p.source, java.as_ref()) {
                        return Err(
                            tr("This pack cannot be installed in the selected instance.").into(),
                        );
                    }
                    if let Some(target) = java.as_ref().filter(|t| t.takes(p.kind)) {
                        let done = java_instance::install(&*source, target, &p, &home, &progress)?;
                        let (main, deps) = split_installed_names(&done, &p.id);
                        return Ok(match deps {
                            Some(deps) => trf(
                                "Installed {main} and dependencies ({deps}), checksums checked.",
                                &[("main", &main), ("deps", &deps)],
                            ),
                            None => trf(
                                "Installed {mods}, checksums checked.",
                                &[("mods", &main)],
                            ),
                        });
                    }
                    if p.kind == PackKind::DataPack {
                        let (world, name) = world.ok_or_else(|| {
                            tr("Pick the world the data pack goes into first.").to_string()
                        })?;
                        let done =
                            installed::install_datapack(&*source, &p, everything, &world, &|f| {
                                progress(&p.title, f)
                            })?;
                        return Ok(trf(
                            "Put {pack} {version} in {world}'s data packs, checksum checked: the \
                             game turns it on when the world opens. {coverage}",
                            &[
                                ("pack", &p.title),
                                ("version", &done.number),
                                ("world", &name),
                                ("coverage", &done.coverage.summary()),
                            ],
                        ));
                    }
                    modpack = p.kind == PackKind::Modpack;
                    if modpack && p.source == SourceId::Horizon {
                        let pack = horizon::pack::install(&p.id, &progress)?;
                        registry_pack = Some(pack.work.clone());
                        if let Some(url) = &p.icon {
                            horizon_launcher::instances::adopt_icon(
                                &horizon::pack::home(&pack.work),
                                url,
                            );
                        }
                        let instance = format!("{} {}", pack.name, pack.version);
                        let mut text =
                            trf("Installed in {instance}", &[("instance", &instance)]).to_string();
                        if pack.skipped_configs {
                            text.push(' ');
                            text.push_str(tr(
                                "Kept existing mod configs. Only missing configs are installed.",
                            ));
                        }
                        if !pack.held_off.is_empty() {
                            text.push_str(&format!(
                                " {}",
                                trf(
                                    "Native mods left off until you allow them: {mods}.",
                                    &[("mods", &pack.held_off.join(", "))]
                                )
                            ));
                        }
                        return Ok(text);
                    }
                    if modpack {
                        let folder = modpacks::downloads()?;
                        let file = installed::fetch_modpack(&*source, &p, folder.path(), &|f| {
                            progress(&p.title, f)
                        })?;
                        let log = |line: String| progress(&line, 1.);
                        let pack = modpacks::import_and_port(&file, resources.as_deref(), &log)?;
                        if let Some(url) = &p.icon {
                            horizon_launcher::instances::adopt_icon(
                                &modpacks::profile_home(&pack.work),
                                url,
                            );
                        }
                        return Ok(format!(
                            "{} {}",
                            modpacks::outcome(&pack),
                            tr("Play it from the list above.")
                        ));
                    }
                    let done = match (reviewed_pack, offer) {
                        (Some(review), _) => {
                            if !review.confirm_optional_mods(|version, reason| {
                                let title = trf(
                                    "Install {pack} {version} in {instance}?",
                                    &[
                                        ("pack", &p.title),
                                        ("version", &version.number),
                                        ("instance", &instance),
                                    ],
                                );
                                confirm_pack(&tx, title, reason, tr("Install"))
                            }) {
                                return Err(tr("Installation canceled.").into());
                            }
                            installed::install_reviewed_resource_pack(
                                &*source, review, &home, &progress,
                            )
                        }
                        (None, None) if update && back.is_none() => {
                            installed::update(&*source, &p, &home, &progress)
                        }
                        (None, offer) => {
                            if let Some((version, game)) =
                                offer.as_ref().and_then(horizon::fit::Offer::earlier_release)
                            {
                                let title = trf(
                                    "Install {mod} {version}, made for Minecraft {game}?",
                                    &[("mod", &p.title), ("version", version), ("game", game)],
                                );
                                if !confirm_pack(&tx, title, "", tr("Install")) {
                                    return Err(tr("Installation canceled.").into());
                                }
                            }
                            let ask = |old: &installed::Entry, to: &str| {
                                confirm_pack(&tx, go_back_question(old, to), "", tr("Go back"))
                            };
                            let put = |refusal: horizon::Refusal<'_>| match &offer {
                                Some(offer) => {
                                    horizon::fit::install(offer, &home, refusal, &progress)
                                }
                                None => installed::install_forward(
                                    &*source, &p, everything, &home, refusal, &progress,
                                ),
                            };
                            let offered = back.as_ref().map(|(old, to)| (old, to.as_str()));
                            let done = install_asking(offered, &ask, &put)?;
                            if back.is_some() {
                                let _ = tx.send(Event::UpdateApplied(home.clone(), key));
                            }
                            Ok(done)
                        }
                    }?;
                    let (main, deps) = split_installed_names(&done, &p.id);
                    let mods = done
                        .iter()
                        .map(|e| format!("{} {}", e.title, e.number))
                        .collect::<Vec<_>>()
                        .join(", ");
                    if done.iter().any(|e| native_status::is_native_file(&e.file)) {
                        return Ok(match deps {
                            Some(deps) => trf(
                                "Installed {main} and dependencies ({deps}) into {instance}. Build to play with it.",
                                &[("main", &main), ("deps", &deps), ("instance", &instance)],
                            ),
                            None => trf(
                                "Installed {mods} into {instance}. Build to play with it.",
                                &[("mods", &mods), ("instance", &instance)],
                            ),
                        });
                    }
                    if p.source == SourceId::Horizon && p.kind == PackKind::Mod {
                        return Ok(match deps {
                            Some(deps) => trf(
                                "Installed {main} and dependencies ({deps}) into horizon-mods and turned them on, checksum checked (Options > Mods in the game).",
                                &[("main", &main), ("deps", &deps)],
                            ),
                            None => trf(
                                "Installed {mods} into horizon-mods and turned it on, checksum \
                                 checked (Options > Mods in the game).",
                                &[("mods", &mods)],
                            ),
                        });
                    }
                    if p.kind == PackKind::Mod {
                        let skipped = done.last().map_or(0, |e| e.skipped.len());
                        let ported = match deps {
                            Some(deps) => trf(
                                "Ported {main} and dependencies ({deps}) into horizon-mods and turned on (Options > Mods in the game).",
                                &[("main", &main), ("deps", &deps)],
                            ),
                            None => trf(
                                "Ported {mods} into horizon-mods and turned on (Options > Mods in \
                                 the game).",
                                &[("mods", &mods)],
                            ),
                        };
                        return Ok(if skipped > 0 {
                            format!(
                                "{ported} {}",
                                tr("What didn't port is listed under Installed.")
                            )
                        } else {
                            ported
                        });
                    }
                    Ok(pack_install_notice(p.kind, p.source, &mods))
                });
            let _ = tx.send(Event::Done(result, modpack, registry_pack));
        });
    }
}

/// Splits installed entries into the requested project (`main_id`) and any auto-installed
/// dependencies so the install notice can name both clearly.
pub(super) fn split_installed_names(
    done: &[installed::Entry],
    main_id: &str,
) -> (String, Option<String>) {
    let mut main = Vec::new();
    let mut deps = Vec::new();
    for e in done {
        let label = format!("{} {}", e.title, e.number);
        if e.project == main_id {
            main.push(label);
        } else {
            deps.push(label);
        }
    }
    if main.is_empty() {
        let all = done
            .iter()
            .map(|e| format!("{} {}", e.title, e.number))
            .collect::<Vec<_>>()
            .join(", ");
        return (all, None);
    }
    let deps = (!deps.is_empty()).then(|| deps.join(", "));
    (main.join(", "), deps)
}

pub(super) fn pack_install_notice(kind: PackKind, source: SourceId, mods: &str) -> String {
    if kind == PackKind::Shader && source == SourceId::Modrinth {
        trf(
            "Installed {mods}, checksums checked. Turn it on in the game under Options > Video Settings > Shaders > Shader Packs.",
            &[("mods", mods)],
        )
    } else {
        trf(
            "Installed {mods}, checksums checked. Turn it on in the game: Options > Resource Packs.",
            &[("mods", mods)],
        )
    }
}

/// An instance whose registry projects may update.
pub(crate) struct AutoTarget {
    pub(crate) instance: instances::Instance,
}

/// The context of `instance`'s automatic updates: Horizon's own instances only, never a modpack's
/// profile, whose pack pins its mods.
fn auto_context(instance: &instances::Instance) -> Option<horizon::auto::Context> {
    let pack = instance.id.starts_with("pack:") || instance.id.starts_with("port:");
    let (false, None) = (pack, &instance.java) else {
        return None;
    };
    Some(horizon::auto::Context {
        in_pack: horizon::auto::in_pack(&instance.home),
    })
}

/// Updates the registry projects of `targets` ([`auto_context`]) as `batch`, which a Play stops.
/// Returns what happened for the page's notice. `progress` hears the project each update is
/// downloading.
pub(crate) fn auto_update(
    targets: &[AutoTarget],
    enabled: bool,
    batch: &horizon::auto::Batch,
    progress: &dyn Fn(&str),
) -> Vec<String> {
    let mut lines = Vec::new();
    for t in targets {
        let Some(ctx) = auto_context(&t.instance) else {
            continue;
        };
        let report =
            horizon::auto::run(&t.instance.home, &ctx, enabled, batch.stop(), &|line, _| {
                progress(line)
            });
        if let Some(report) = report {
            lines.extend(report.lines());
        }
    }
    lines
}

/// The registry updates of `target` before its game starts ([`horizon::auto::at_play`]): the
/// lines for the page's notice, and whether the updates run again once the game exits.
pub(crate) fn auto_update_at_play(
    target: &AutoTarget,
    enabled: bool,
    progress: &dyn Fn(&str),
) -> (Vec<String>, bool) {
    let Some(ctx) = auto_context(&target.instance) else {
        return (Vec::new(), false);
    };
    let (report, after_exit) =
        horizon::auto::at_play(&target.instance.home, &ctx, enabled, &|line, _| {
            progress(line)
        });
    (report.map(|r| r.lines()).unwrap_or_default(), after_exit)
}
