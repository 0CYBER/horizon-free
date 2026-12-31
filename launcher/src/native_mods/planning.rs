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

/// What updating an instance's native mods would do, before anything is installed.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateCheck {
    /// The newer installed release or Nightly the update builds on.
    pub to: String,
    /// What the player reads: how many mods fit, and each one switched off and why.
    pub summary: String,
    /// A temporary failure left mods out of this plan.
    pub retry: bool,
    /// The worlds saved with a mod the update would switch off: then backing them up is the
    /// other choice to staying.
    pub worlds: Vec<String>,
    /// What backing them up agrees to: those worlds, for the mods named.
    pub agreed: super::BackUp,
    /// The plan to recheck before applying replacements, trials or exclusions.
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
    let history = sdk_cache::History::default();
    let mut verdicts = super::world_guard::judge_all_with_history(
        &projects,
        &sdk,
        &sdk_base,
        true,
        &history,
        &|| Ok(()),
    )
    .map_err(|r| r.to_string())?;
    let shown = sdk.shown();
    let patches = found.iter().any(|bundle| {
        let n = bundle.native();
        n.horizon != revision
            && (!n.mixin.is_empty() || !n.module.is_empty() || !n.bridge.is_empty())
    });
    let checked = crate::browser::horizon::next_build::check(home, to, history);
    let (mods, mut notes) = checked_plan(checked, patches, &shown)?;
    // Registry failures can fall back to a direct build. An incomplete save scan cannot.
    let plan = mods
        .map(|mods| crate::held_update::Check::from_mods(home, on, to, mods))
        .transpose()?;
    if let Some(plan) = &plan {
        align_trials(&mut verdicts, &plan.mods);
    }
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
    ids.extend(others.iter().map(|m| m.id.clone()));
    let untested: Vec<String> = verdicts
        .iter()
        .filter(|(id, v)| matches!(v, fit::Verdict::Untested { .. }) && !ids.contains(id))
        .map(|(id, _)| id.clone())
        .collect();
    let trials = untested.iter().filter(|id| {
        found.iter().any(|b| {
            &b.manifest.id == *id
                && (!b.native().mixin.is_empty()
                    || !b.native().module.is_empty()
                    || !b.native().bridge.is_empty())
        })
    });
    // Without a plan the switch can't check which mods the build only tries.
    for id in trials {
        if !plan
            .as_ref()
            .is_some_and(|p| p.mods.trials.iter().any(|(m, _)| m == id))
        {
            return Err(Failed::Other(
                notes
                    .first()
                    .cloned()
                    .unwrap_or_else(|| crate::held_update::changed().into()),
            ));
        }
    }
    let all = crate::worlds::for_update(home, &ids)?;
    let at_stake = crate::worlds::saved_with(&all, &ids);
    let retry = verdicts.iter().any(|(id, v)| v.retry() && !replaced(id));
    if let Some(check) = &plan {
        notes.extend(crate::held_update::unchanged_lines(&check.mods));
        notes.extend(crate::held_update::patch_warning(&check.mods));
    }
    let along = plan.and_then(crate::held_update::Check::for_native);
    let worlds = match &along {
        Some(along) => crate::held_update::world_names(&along.worlds),
        None => at_stake.iter().map(|(w, _)| w.name.clone()).collect(),
    };
    let retry = retry || along.as_ref().is_some_and(|p| p.mods.retry());
    Ok(UpdateCheck {
        retry,
        to: to.to_owned(),
        summary: fit::update_preview(&shown, found.len(), &left, &untested, retry),
        agreed: match at_stake.is_empty() {
            true => super::BackUp::Ask,
            false => super::BackUp::shown(&at_stake),
        },
        worlds,
        along,
        notes,
    })
}

// A source transport failure yields a plan with retryable exclusions. If
// another error prevents planning at all, a direct build cannot enforce the
// patch choices. Keep the existing fallback for updates without patches.
fn checked_plan(
    checked: Result<crate::held_update::Mods, String>,
    patches: bool,
    shown: &str,
) -> Result<(Option<crate::held_update::Mods>, Vec<String>), Failed> {
    match checked {
        Ok(plan) => Ok((Some(plan), Vec::new())),
        Err(why) if patches => Err(Failed::Other(crate::held_update::unknown(shown, &why))),
        Err(why) => Ok((None, vec![crate::held_update::unknown(shown, &why)])),
    }
}

/// The registry plan is checked again at the switch. Show its answer if
/// access to an old source file changed since the local comparison.
fn align_trials(verdicts: &mut [(String, fit::Verdict)], mods: &crate::held_update::Mods) {
    use fit::Verdict;
    for (id, verdict) in verdicts {
        let patch = matches!(verdict, Verdict::Patch { .. } | Verdict::Untested { .. });
        let made_for = match verdict {
            Verdict::Patch { made_for, .. }
            | Verdict::Untested { made_for, .. }
            | Verdict::DoesNotFit { made_for, .. }
            | Verdict::Exact { made_for, .. }
            | Verdict::Fits { made_for }
            | Verdict::NoList { made_for, .. } => made_for,
            Verdict::MadeFor => continue,
        };
        if mods.trials.iter().any(|(m, _)| m == id) {
            *verdict = Verdict::Untested {
                made_for: made_for.clone(),
                misfits: Vec::new(),
            };
        } else if let Some(left) = mods
            .unfit
            .iter()
            .find(|m| m.id == *id && (patch || m.retry))
        {
            *verdict = Verdict::Patch {
                made_for: made_for.clone(),
                why: left.why.clone(),
                unchecked: left.retry,
                retry: left.retry,
                age: fit::Age::Unknown,
            };
        }
    }
}

#[test]
fn historical_recovery_shows_the_trial_the_update_will_actually_make() {
    let mut verdicts = [(
        "hud".into(),
        fit::Verdict::Patch {
            made_for: "original".into(),
            why: "offline".into(),
            unchecked: true,
            retry: true,
            age: fit::Age::Older,
        },
    )];
    let mut plan = crate::held_update::Mods {
        trials: vec![("hud".into(), "1".into())],
        ..Default::default()
    };
    align_trials(&mut verdicts, &plan);
    assert!(matches!(verdicts[0].1, fit::Verdict::Untested { .. }));
    plan.trials.clear();
    plan.unfit.push(crate::held_update::Unfit {
        id: "hud".into(),
        name: "HUD".into(),
        version: "1".into(),
        why: "offline".into(),
        retry: true,
    });
    align_trials(&mut verdicts, &plan);
    assert!(verdicts[0].1.retry());
    assert!(!verdicts[0].1.usable());
}

#[test]
fn historical_files_cached_by_the_first_pass_can_free_the_budget_for_more_trials() {
    // When this file was beyond the first request budget, the first answer
    // was unverified, without a transport error. The second pass has it.
    let mut verdicts = [(
        "hud".into(),
        fit::Verdict::Patch {
            made_for: "original".into(),
            why: "unverified".into(),
            unchecked: true,
            retry: false,
            age: fit::Age::Older,
        },
    )];
    let plan = crate::held_update::Mods {
        trials: vec![("hud".into(), "1".into())],
        ..Default::default()
    };
    align_trials(&mut verdicts, &plan);
    assert!(matches!(verdicts[0].1, fit::Verdict::Untested { .. }));
}

#[test]
fn historical_verified_change_replaces_an_inconclusive_preview() {
    let mut verdicts = [(
        "hud".into(),
        fit::Verdict::Patch {
            made_for: "original".into(),
            why: "unverified".into(),
            unchecked: true,
            retry: false,
            age: fit::Age::Older,
        },
    )];
    let plan = crate::held_update::Mods {
        unfit: vec![crate::held_update::Unfit {
            id: "hud".into(),
            name: "HUD".into(),
            version: "1".into(),
            why: "changed function".into(),
            retry: false,
        }],
        ..Default::default()
    };
    align_trials(&mut verdicts, &plan);
    assert_eq!(
        fit::left_out_why(&verdicts[0].1).as_deref(),
        Some("changed function")
    );
}

#[test]
fn historical_exclusions_cannot_bypass_the_switch_if_the_registry_also_fails() {
    let absent = || Err("registry offline".into());
    assert!(
        matches!(checked_plan(absent(),true,"next"),Err(Failed::Other(why)) if why.contains("registry offline"))
    );
    let (plan, notes) = checked_plan(absent(), false, "next").unwrap();
    assert!(plan.is_none() && notes[0].contains("registry offline"));
}
