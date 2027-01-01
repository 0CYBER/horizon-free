//! Native code consent checks, SDK fit judging, and world backup guards.
use super::*;

/// Refuse before staging, fetching a prebuilt game or downloading a compiler.
pub fn require_consent() -> Result<(), Failed> {
    if backend::Settings::load().native_mods_allowed_at.is_some() {
        Ok(())
    } else {
        Err(Failed::NoConsent)
    }
}

thread_local! {
    /// This process's command line passed `--trust-native-code`: an explicit, per-invocation
    /// consent to a single build snapshot. Window builds ask separately.
    static CLI_TRUSTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Record that this process's command line explicitly trusted native code
/// (`--trust-native-code`) for the next staged group on this thread.
pub fn trust_native_code() {
    CLI_TRUSTED.with(|trusted| trusted.set(true));
}

/// Installed and explicitly selected folders both need a decision for the
/// exact group in the private snapshot. Automatic retries cannot add a
/// changed dependency to what the command line trusted.
pub(super) fn check_mod_consents(
    home: &Path,
    target: Target,
    external: bool,
    mods: &[(String, Option<String>)],
) -> Result<approval::BuildAuthorization, Failed> {
    let explicit = CLI_TRUSTED.with(|trusted| trusted.replace(false));
    if mods.is_empty() {
        return Err(Failed::Nothing);
    }
    check_cancelled()?;
    if let Some(grant) = approval::build_grant(home, target, external, mods) {
        // Each installed mod's own record too, as the window keeps: a pack turns a mod on by it.
        // It never permits a build, only the group's grant does.
        let mut records = vec![grant.clone()];
        if target == Target::Client && !external {
            let own = |(id, digest): &(_, Option<_>)| Some((String::clone(id), digest.clone()?));
            records.extend(mods.iter().filter_map(own));
        }
        let settings = if explicit {
            // An administrator or another window may have revoked native builds
            // while this one was waiting. Never restore that switch here.
            backend::Settings::edit(|saved| {
                check_cancelled()?;
                if saved.native_mods_allowed_at.is_none()
                    || records.iter().all(|r| approval::granted(saved, r))
                {
                    return Ok(false);
                }
                saved.record_consents(&records);
                saved.native_consents_migrated = true;
                Ok(true)
            })?
        } else {
            backend::Settings::load()
        };
        if settings.native_mods_allowed_at.is_none() {
            return Err(Failed::NoConsent);
        }
        if approval::granted(&settings, &grant) {
            return Ok(approval::BuildAuthorization {
                grant,
                explicit: explicit.into(),
            });
        }
    }
    Err(Failed::Unconsented(
        mods.iter().map(|(id, _)| id.clone()).collect(),
    ))
}

/// The installed build's permission. An update reads the new files from
/// a temporary folder but asks for the original instance.
pub fn installed_build_grant(
    home: &Path,
    mods: &[(String, Option<String>)],
) -> Option<(String, String)> {
    approval::build_grant(home, Target::Client, false, mods)
}

pub(super) fn live_content(
    home: &Path,
    requirements: Option<&isolate::Requirements>,
) -> Result<Vec<horizon_platform::mod_package::selection::SelectedPackage>, String> {
    use horizon_platform::mod_package::{mod_list::ModList, selection::content_packages};
    let enabled = ModList::load(home).enabled;
    let packages: Vec<_> = content_packages(home, &enabled, &[]).collect();
    if let Some(first) = requirements {
        first.check(packages.iter().map(|m| &m.package.manifest))?;
    }
    Ok(packages)
}

/// Each project's fit to `sdk`'s build, by mod id, in `projects`' order; the surface and build
/// data are read only when a mod made for another build asks.
pub(super) fn judge_all(
    projects: &[api::Project<'_>],
    sdk: &sdk_cache::Sdk,
    base: &sdk_cache::Base,
    can_recover: bool,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<(String, fit::Verdict)>, sdk_cache::Refusal> {
    judge_all_with_history(
        projects,
        sdk,
        base,
        can_recover,
        &sdk_cache::History::default(),
        stop,
    )
}

/// Reuses historical lookups if another pass checks the same native update.
pub(super) fn judge_all_with_history(
    projects: &[api::Project<'_>],
    sdk: &sdk_cache::Sdk,
    base: &sdk_cache::Base,
    can_recover: bool,
    history: &sdk_cache::History,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<(String, fit::Verdict)>, sdk_cache::Refusal> {
    let mut surface: Option<std::rc::Rc<mod_surface::Surface>> = None;
    let mut game_fingerprints: Option<std::rc::Rc<std::collections::BTreeMap<String, String>>> =
        None;
    let mut patches = sdk_cache::Patches::default();
    let mut verdicts = Vec::new();
    for project in projects {
        let verdict = fit::judge_with_game_loader(
            project,
            sdk.commit(),
            &sdk.index.build.game,
            &sdk.index.content_api,
            &mut || {
                if surface.is_none() {
                    surface = Some(std::rc::Rc::new(sdk_cache::surface(sdk, base)?));
                }
                Ok(surface.clone().expect("read above"))
            },
            &mut |pin| history.read(base, pin, stop),
            &mut || {
                if game_fingerprints.is_none() {
                    game_fingerprints = Some(std::rc::Rc::new(sdk_cache::game_fingerprints(
                        sdk, base, stop,
                    )?));
                }
                Ok(game_fingerprints.clone().expect("read above"))
            },
        )?;
        let verdict = if can_recover {
            fit::trial(project, sdk.commit(), &sdk.index.build.game, verdict, |n| {
                patches.check(n, sdk, base, true, stop)
            })
        } else {
            verdict
        };
        // A stopped fetch is not evidence that a patch cannot be verified.
        stop().map_err(|_| sdk_cache::Refusal::Cancelled)?;
        verdicts.push((project.bundle.manifest.id.clone(), verdict));
    }
    Ok(verdicts)
}

/// [`refused`], unless the player stopped the build while the request ran: then [`CANCELLED`],
/// so the card shows no error for it.
pub(super) fn refused_unless_stopped(refusal: sdk_cache::Refusal) -> String {
    match check_cancelled() {
        Err(stopped) => stopped,
        Ok(()) => refused(refusal),
    }
}

/// [`refused_unless_stopped`], as a build fails with it: whether asking for the lists and the mod
/// tools again can help.
pub(super) fn sdk_failed(refusal: sdk_cache::Refusal) -> Failed {
    use sdk_cache::Refusal::{NoSdk, Offline, Refused, Unsigned};
    let fetching = matches!(
        refusal,
        NoSdk { .. } | Offline { .. } | Unsigned { .. } | Refused { .. }
    );
    let said = refused_unless_stopped(refusal);
    match fetching {
        true => Stopped::fetching(said).into(),
        false => said.into(),
    }
}

/// A build's refusal of the mod tools, as the player reads it. A refused signature is short on
/// screen, so its reason goes to the build log, where a report can quote it.
pub(super) fn refused(refusal: sdk_cache::Refusal) -> String {
    if let sdk_cache::Refusal::Unsigned { build, why } = &refusal {
        let _ = append_log(&trf(
            "The mod tools for {build} were refused: {why}",
            &[("build", build), ("why", why)],
        ));
    }
    refusal.to_string()
}

/// Never switch a mod off silently in a game folder with worlds (SDK design §10.1, "Worlds"):
/// when a world in `home` was saved with a mod of `left`, the build stops with
/// [`Failed::Worlds`] naming them, unless `back_up` covers them; then each of those worlds
/// is backed up first, and a backup that fails stops the build with nothing switched off.
pub(super) fn guard_worlds(
    home: &Path,
    left: &[LeftOut],
    verdicts: &[(String, fit::Verdict)],
    build: &str,
    back_up: &BackUp,
    progress: &impl Fn(Step),
) -> Result<(), Failed> {
    let ids: Vec<String> = left.iter().map(|l| l.id.clone()).collect();
    let all = crate::worlds::for_update(home, &ids)?;
    let at_stake = crate::worlds::saved_with(&all, &ids);
    if at_stake.is_empty() {
        return Ok(());
    }
    if !at_stake
        .iter()
        .all(|(world, mods)| back_up.covers(&world.path, mods))
    {
        // One paragraph per world holding several plainly-unfit mods, instead
        // of repeating the warning once per mod (#24312). Mods of mixed kinds
        // (made for a newer build, or failed to build) keep their per-mod
        // paragraphs, which say why each was left out.
        let plain =
            |l: &LeftOut| !matches!(l.why, isolate::Why::Newer(_) | isolate::Why::DidNotBuild(_));
        let grouped: Vec<_> = at_stake
            .iter()
            .filter_map(|(world, saved)| {
                let mods: Vec<String> = left
                    .iter()
                    .filter(|l| plain(l) && saved.contains(&l.id))
                    .map(|l| l.id.clone())
                    .collect();
                (mods.len() > 1).then_some((world, mods))
            })
            .collect();
        // A mod in a grouped world is still warned about for its other
        // worlds: suppression is per world (keyed by path so two folders
        // sharing a LevelName don't collide) and only for plain mods
        // (Newer/DidNotBuild mods aren't in the grouped paragraph).
        let mut paragraphs: Vec<String> = grouped
            .iter()
            .map(|(world, mods)| fit::worlds_at_stake_grouped(mods, build, &world.name))
            .collect();
        paragraphs.extend(left.iter().filter_map(|l| {
            let worlds: Vec<String> = at_stake
                .iter()
                .filter(|(world, mods)| {
                    mods.contains(&l.id)
                        && (!plain(l) || !grouped.iter().any(|(other, _)| other.path == world.path))
                })
                .map(|(world, _)| world.name.clone())
                .collect();
            (!worlds.is_empty()).then(|| match l.why {
                isolate::Why::DidNotBuild(_) => fit::worlds_at_stake_unbuilt(&l.id, build, &worlds),
                isolate::Why::Newer(_) => {
                    let pinned = verdicts
                        .iter()
                        .find(|(id, _)| id == &l.id)
                        .and_then(|(_, verdict)| verdict.newer_build());
                    match pinned {
                        Some(made_for) => {
                            fit::worlds_at_stake_newer(&l.id, build, &worlds, made_for)
                        }
                        None => fit::worlds_at_stake(&l.id, build, &worlds),
                    }
                }
                _ => fit::worlds_at_stake(&l.id, build, &worlds),
            })
        }));
        let text = paragraphs.join("\n\n");
        return Err(Failed::Worlds(Box::new(AtStake {
            text,
            worlds: at_stake
                .iter()
                .map(|(world, _)| world.name.clone())
                .collect(),
            mods: left
                .iter()
                .filter(|l| at_stake.iter().any(|(_, mods)| mods.contains(&l.id)))
                .map(|l| l.id.clone())
                .collect(),
            unbuilt: left
                .iter()
                .filter(|l| matches!(l.why, isolate::Why::DidNotBuild(_)))
                .filter(|l| at_stake.iter().any(|(_, mods)| mods.contains(&l.id)))
                .map(|l| l.id.clone())
                .collect(),
            agreed: back_up.and(BackUp::shown(&at_stake)),
            backups: home.join("backups"),
            stay: String::new(),
            base: String::new(),
        })));
    }
    if matches!(back_up, BackUp::Later(_)) {
        return Ok(());
    }
    for (world, _) in &at_stake {
        let made = crate::worlds::backup(home, world).map_err(|error| {
            Failed::Other(trf(
                "Backing up {world} failed, so nothing was switched off or updated: {error}",
                &[("world", &world.name), ("error", &error)],
            ))
        })?;
        let said = trf(
            "Backed up {world} to {path}",
            &[
                ("world", &world.name),
                ("path", &made.display().to_string()),
            ],
        );
        append_log(&said)?;
        progress(Step::BackedUp(said));
    }
    Ok(())
}

/// The part of a trial build's key that says what its check left out: that can differ between two
/// builds of the same files, and one must not replace the other for the instances that play it. A
/// mod that didn't compile isn't in it: the build that remembers that is looked up without it.
pub(super) fn trial_key(key: &str, left_out: &[LeftOut]) -> String {
    let mut off: Vec<&str> = (left_out.iter())
        .filter(|l| matches!(l.why, Why::Unfit(_) | Why::Newer(_)))
        .map(|l| l.id.as_str())
        .collect();
    off.sort_unstable();
    match off.is_empty() {
        true => format!("{key}:trial"),
        false => format!("{key}:trial:without:{}", off.join(":")),
    }
}

/// [`guard_worlds`] for a build kept from earlier, perhaps from another instance: what it left out
/// (`kept`) is switched off here too, so the worlds of this instance are asked about unless this
/// build already did, for the mods in `asked`.
pub(super) fn guard_reused(
    home: &Path,
    kept: &[LeftOut],
    asked: &[LeftOut],
    build: &str,
    back_up: &BackUp,
    progress: &impl Fn(Step),
) -> Result<(), Failed> {
    let new: Vec<LeftOut> = kept
        .iter()
        .filter(|left| !asked.iter().any(|a| a.id == left.id))
        .cloned()
        .collect();
    guard_worlds(home, &new, &[], build, back_up, progress)
}
