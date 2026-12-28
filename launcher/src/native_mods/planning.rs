//! Read-only classification of a native mod set, without executing mod or game code.
use super::*;

/// Plan enabled native mods for an instance. Worker-only filesystem and release reads.
pub fn routes(home: &Path, base: Option<&str>) -> Result<Routes, Failed> {
    require_consent()?;
    let _lists = Operation::start();
    let _turn = check_turn()?;
    let Some(folder) = stage_installed(home, root().join(CHECKED))? else {
        return Ok(Routes::default());
    };
    classify(&folder, base)
}

/// Where the checks stage the installed mods. Not `installed.routes`, which an older launcher
/// stages into under the build lease and would delete beside a check of this one.
pub(super) const CHECKED: &str = "installed.checked";

/// The route and update checks' own lock: they stage the installed mods into one folder, one
/// check at a time. They never take the build lease, so a check fetching the SDK's files can't
/// make a Build the player starts meanwhile wait or fail (#19294); the SDK's files are kept so
/// that a check and a build can fetch them at once.
fn check_turn() -> Result<crate::native_cache::Locked, Failed> {
    crate::native_cache::side_lock(&backend::build_dir(), "installed.checked.lock")
        .map_err(|error| cache_error(error).into())
}

/// Each mod's route. The SDK's index and surface it reads and keeps need no build lease.
pub(super) fn classify(folder: &Path, base: Option<&str>) -> Result<Routes, Failed> {
    let found = scan_bundles(folder)?;
    let mut result = Routes::default();
    let mut projects = Vec::new();
    for bundle in &found {
        let route = match api::Project::read(bundle) {
            Ok(project) => {
                let route = prebuilt::project_refusal(&project).map_or(Route::Prebuilt, |reason| {
                    Route::Invalid {
                        reason: reason.plain(),
                    }
                });
                projects.push(project);
                route
            }
            Err(error) => Route::Invalid {
                reason: error.to_string(),
            },
        };
        result.mods.push((bundle.manifest.id.clone(), route));
    }
    if projects.is_empty() {
        return Ok(result);
    }
    let base = base.ok_or_else(|| tr("Install Horizon first.").to_string())?;
    let built_on = checked_about(base)?;
    let origin = built_on.as_ref().map_or(base, |about| about.base.as_str());
    let revision = build_revision(base, built_on.as_ref())?;
    // A developer install's checkout has no published surface: its mods are made for it exactly.
    if crate::developer_install::is_developer(origin) {
        if let Some(list) = mismatch(&found, &revision) {
            return Err(Failed::Mismatch(list));
        }
        return Ok(result);
    }
    let sdk_base = sdk_cache::reader();
    let sdk = match sdk_cache::index(&sdk_base, &revision) {
        Ok(sdk) => sdk,
        Err(refusal) => {
            result.unavailable = Some(Refusal::Sdk(refusal));
            return Ok(result);
        }
    };
    let shown = sdk.shown();
    let mut said = |id: &str, route: Route| {
        let (_, slot) = result
            .mods
            .iter_mut()
            .find(|(mod_id, _)| mod_id == id)
            .expect("parsed project has a route");
        if matches!(slot, Route::Prebuilt) {
            *slot = route;
        }
    };
    match judge_all(&projects, &sdk, &sdk_base, true, &|| Ok(())) {
        Err(sdk_cache::Refusal::Cancelled) => return Err(Failed::Other(CANCELLED.into())),
        Ok(verdicts) => {
            for (id, verdict) in verdicts {
                let route = match &verdict {
                    fit::Verdict::MadeFor => continue,
                    fit::Verdict::Fits { .. } => Route::Fits {
                        line: fit::line(&id, &verdict, &shown),
                    },
                    fit::Verdict::Untested { misfits, .. } => Route::Untested {
                        line: match misfits.as_slice() {
                            [] => fit::line(&id, &verdict, &shown),
                            changed => format!(
                                "{}\n{}",
                                fit::line(&id, &verdict, &shown),
                                fit::changes(changed)
                            ),
                        },
                    },
                    _ => {
                        let mut route = fit::unfit_route(&id, &verdict, &shown);
                        // The preview never writes the build log, so the
                        // changed items are named here instead (#24312).
                        if let fit::Verdict::DoesNotFit { misfits, .. } = &verdict {
                            if let Route::Unfit { line, .. } = &mut route {
                                *line = format!("{line}\n{}", fit::changes(misfits));
                            }
                        }
                        route
                    }
                };
                said(id.as_str(), route);
            }
        }
        // Nothing is guessed: without the build's files, no mod made for another build "fits".
        Err(refusal) => {
            for project in &projects {
                let id = &project.bundle.manifest.id;
                if project.bundle.native().horizon != revision {
                    said(
                        id.as_str(),
                        Route::Invalid {
                            reason: trf(
                                "Can't check {mod} against {build}. {why}",
                                &[
                                    ("mod", id),
                                    ("build", &shown),
                                    ("why", &refusal.to_string()),
                                ],
                            ),
                        },
                    );
                }
            }
        }
    }
    Ok(result)
}

/// What updating an instance's native mods to a newer release or Nightly would do, told before
/// anything is downloaded but the build's small SDK files (design-fit §10.1).
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateCheck {
    /// The newer installed release or Nightly the update builds on.
    pub to: String,
    /// What the player reads: how many mods fit, and each one switched off and why.
    pub summary: String,
    /// The worlds saved with a mod the update would switch off: then backing them up is the
    /// other choice to staying.
    pub worlds: Vec<String>,
    /// What backing them up agrees to: those worlds, for the mods named.
    pub agreed: super::BackUp,
    /// The mods that change with the update, when any does or a mod that isn't native is left out.
    pub along: Option<crate::held_update::Check>,
    /// What else the player should know: a line each.
    pub notes: Vec<String>,
}

/// [`UpdateCheck`] for the native mods turned on in game folder `home`, on the installed release
/// or Nightly `to`, `on` being what it plays. Worker-only: it reads releases.
pub fn update_check(home: &Path, on: &str, to: &str) -> Result<UpdateCheck, Failed> {
    require_consent()?;
    let _lists = Operation::start();
    let _turn = check_turn()?;
    let found = match stage_installed(home, root().join(CHECKED))? {
        Some(folder) => scan_bundles(&folder)?,
        None => Vec::new(),
    };
    let found: Vec<Bundle> = found
        .into_iter()
        .filter(|bundle| bundle.manifest.native.is_some())
        .collect();
    let projects: Vec<_> = found
        .iter()
        .filter_map(|bundle| api::Project::read(bundle).ok())
        .collect();
    let revision = build_revision(to, None)?;
    let sdk_base = sdk_cache::reader();
    let sdk = sdk_cache::index(&sdk_base, &revision).map_err(|r| r.to_string())?;
    let verdicts =
        judge_all(&projects, &sdk, &sdk_base, true, &|| Ok(())).map_err(|r| r.to_string())?;
    let shown = sdk.shown();
    // Without the registry's answer the update is offered as it is, and that is said.
    let (plan, mut notes) = match crate::held_update::Check::of(home, on, to) {
        Ok(plan) => (Some(plan), Vec::new()),
        Err(why) => (None, vec![crate::held_update::unknown(&shown, &why)]),
    };
    let replaced = |id: &str| {
        let plan = plan.as_ref();
        plan.is_some_and(|plan| plan.mods.fitting.iter().any(|m| m.id == id))
    };
    let unfit: Vec<LeftOut> = verdicts
        .iter()
        .filter(|(id, verdict)| !verdict.usable() && !replaced(id))
        .filter_map(|(id, verdict)| {
            let bundle = found.iter().find(|b| &b.manifest.id == id)?;
            Some(LeftOut::new(bundle, fit::update_why(verdict)))
        })
        .collect();
    let declared: Vec<Vec<dependencies::Dependency>> = found
        .iter()
        .map(|bundle| {
            dependencies::from_manifest(
                &bundle.manifest.dependencies,
                horizon_platform::mod_package::manifest::Side::Both,
            )
        })
        .collect();
    let pairs: Vec<(&Bundle, &[dependencies::Dependency])> = found
        .iter()
        .zip(&declared)
        .map(|(b, d)| (b, d.as_slice()))
        .collect();
    let left = isolate::with_dependents_kept(&unfit, &pairs, replaced);
    let mut ids: Vec<String> = left.iter().map(|l| l.id.clone()).collect();
    // The other mods it leaves out, and those only a new version's needs leave out.
    let others: Vec<_> = (plan.iter().flat_map(|plan| &plan.mods.unfit))
        .filter(|m| !ids.contains(&m.id))
        .collect();
    notes.extend(others.iter().map(|m| crate::held_update::left_out(m)));
    let others: Vec<String> = others.iter().map(|m| m.id.clone()).collect();
    ids.extend(others.iter().cloned());
    let untested: Vec<String> = verdicts
        .iter()
        .filter(|(id, v)| matches!(v, fit::Verdict::Untested { .. }) && !ids.contains(id))
        .map(|(id, _)| id.clone())
        .collect();
    let trials = untested
        .iter()
        .filter(|id| {
            found.iter().any(|b| {
                &b.manifest.id == *id
                    && (!b.native().mixin.is_empty()
                        || !b.native().module.is_empty()
                        || !b.native().bridge.is_empty())
            })
        })
        .cloned();
    // A check without a plan cannot promise the trial backups at the switch.
    for id in trials {
        if !plan
            .as_ref()
            .is_some_and(|p| p.mods.trials.iter().any(|(m, _)| m == &id))
        {
            return Err(Failed::Other(
                notes
                    .first()
                    .cloned()
                    .unwrap_or_else(|| crate::held_update::changed().into()),
            ));
        }
        ids.push(id);
    }
    let all = crate::worlds::list(home);
    let at_stake = crate::worlds::saved_with(&all, &ids);
    let along = plan.and_then(|plan| plan.for_native(!others.is_empty()));
    let worlds = match &along {
        Some(along) => crate::held_update::world_names(&along.worlds),
        None => at_stake.iter().map(|(w, _)| w.name.clone()).collect(),
    };
    Ok(UpdateCheck {
        to: to.to_owned(),
        summary: fit::update_summary(&shown, found.len(), &left, &untested),
        agreed: match at_stake.is_empty() {
            true => super::BackUp::Ask,
            false => super::BackUp::shown(&at_stake),
        },
        worlds,
        along,
        notes,
    })
}
