//! Native mod build pipeline, retry isolation, client/server entry points, and export.
use super::*;

/// What a build of `folder`'s mods came out as: the version it installed and what it did.
#[derive(Clone, Debug)]
pub(super) struct Built {
    pub(super) version: String,
    /// Which case the build was, said before anything ran.
    pub(super) plan: Plan,
    /// The profile it compiled with.
    pub(super) profile: Profile,
    /// How long the whole build took.
    pub(super) secs: u64,
    /// The mods turned on that it was built without.
    pub(super) left_out: Vec<LeftOut>,
}

/// Isolation and jar-download choices for an explicit build.
#[derive(Default)]
pub(super) struct BuildOptions<'a> {
    pub(super) allow_jar_downloads: bool,
    /// An explicitly selected source folder is independent of the instance's mod list.
    pub(super) external_source: bool,
    /// A window can present a second prompt for newly resolved code.
    pub(super) interactive: bool,
    /// A pending update's staged dependency replacements.
    pub(super) replacements: Option<&'a Path>,
    /// Shared only by the automatic retries within one client build.
    pub(super) first_attempt: Option<&'a mut Option<approval::BuildAuthorization>>,
    pub(super) requirements: Option<&'a isolate::Requirements>,
    pub(super) skip: &'a [LeftOut],
    pub(super) registry_consent: Option<&'a dyn Fn(&RegistryInventory) -> bool>,
    /// The game folder whose worlds a mod switched off for this build must not be lost from:
    /// the instance's ([`guard_worlds`]).
    pub(super) worlds: Option<&'a Path>,
    /// The worlds the player chose to back up, to build without the mods saved in them.
    pub(super) back_up: BackUp,
    pub(super) diagnostics: Diagnostics,
}

/// The pipeline both targets build with ([`build`], [`build_server`]): `folder`'s mods on the
/// Horizon revision they pin (else `base`'s, the installed version whose game files the build
/// reuses: a native build's own revision when it is one, [`base_for`]), compiled as `target`
/// (the game, or the headless engine) and installed as its own version,
/// `native-<revision>-<key>` (the key hashes the revision, the mods' files, the tool's commit,
/// the profile and the target). A build already made is used again. A mod pinned to another
/// Horizon revision is refused: [`Failed::Mismatch`] names the mismatched pins.
/// Building never changes a mod's Horizon pin to match the installed game. Isolation leaves out
/// only a mod blamed by mixin or compiler diagnostics and its required dependents; servers refuse
/// failures without leaving anything out.
/// Nothing of the player's outside the launcher's data is touched: no instance is edited and
/// no version selected here.
pub(super) fn pipeline(
    lease: &crate::native_cache::Cache,
    base: &str,
    folder: &Path,
    profile: Profile,
    target: Target,
    options: BuildOptions<'_>,
    progress: &impl Fn(Step),
) -> Result<Built, Failed> {
    let started = std::time::Instant::now();
    let _lists = Operation::start();
    let built_on = checked_about(base)?;
    backend::ready(base).map_err(|not| match not {
        backend::NotReady::Unprepared(tag) => Failed::NotPrepared(tag),
        not => Failed::Other(not.into()),
    })?;
    let platform = platform_for_game(base)?;
    fs::create_dir_all(root()).map_err(|e| e.to_string())?;
    timed("native.base", started)?;
    let scanning = std::time::Instant::now();
    let snapshot = build_phases::Snapshot::read(folder, target, options.external_source)?;
    timed("native.snapshot", scanning)?;
    // A native build starts from the release or Nightly it was made from, on its own revision.
    let origin = built_on.as_ref().map_or(base, |a| a.base.as_str());
    let consenting = std::time::Instant::now();
    let mut single_attempt = None;
    let authorization = snapshot.authorize(
        options.worlds.unwrap_or(folder),
        target,
        options.external_source,
        options.first_attempt.unwrap_or(&mut single_attempt),
    )?;
    let build_phases::Snapshot {
        requested,
        digests,
        incoming,
    } = snapshot;
    timed("native.consent", consenting)?;
    let resolving = std::time::Instant::now();
    // The cache identifies every requested input, including a mod left out after a failure:
    // replacing its files must retry it rather than reuse a build that excluded the old copy.
    let mods: Vec<Bundle> = requested
        .iter()
        .filter(|b| b.manifest.native.is_some())
        .cloned()
        .collect();
    let side = match target {
        Target::Client => horizon_platform::mod_package::manifest::Side::Client,
        Target::Server => horizon_platform::mod_package::manifest::Side::Server,
    };
    let instance = folder.parent().unwrap_or_else(|| Path::new("."));
    let build_phases::EnabledPackages { content, wasm_mods } = build_phases::EnabledPackages::load(
        instance,
        options.worlds,
        options.requirements,
        options.replacements,
    )?;
    let declared: Vec<Vec<dependencies::Dependency>> = mods
        .iter()
        .map(|bundle| {
            let mut declared = dependencies::from_manifest(&bundle.manifest.dependencies, side);
            declared.retain(|dependency| !across_targets(&dependency.id, &requested, &wasm_mods));
            declared
        })
        .collect();
    let requested_ids: std::collections::HashSet<_> = requested
        .iter()
        .map(|bundle| bundle.manifest.id.as_str())
        .collect();
    let applicable: Vec<_> = requested
        .iter()
        .map(|bundle| &bundle.manifest)
        .chain(
            content
                .iter()
                .filter(|source| {
                    let manifest = &source.package.manifest;
                    let code = manifest.native.is_some() || manifest.wasm.is_some();
                    !code || !requested_ids.contains(manifest.id.as_str())
                })
                .map(|source| &source.package.manifest),
        )
        .chain(
            // The instance's wasm mods, when it isn't the staging folder's parent: a native
            // mod's wasm dependency is checked against them.
            wasm_mods
                .iter()
                .map(|source| &source.package.manifest)
                .filter(|manifest| {
                    manifest.wasm.is_some()
                        && !requested_ids.contains(manifest.id.as_str())
                        && !content.iter().any(|c| c.package.manifest.id == manifest.id)
                }),
        )
        .collect();
    let cross_target_key = isolate::cross_target_key(&applicable, side);
    // Installed content-only packages are checked by the game. Include them
    // in the world warning even when this build stages only native code.
    let mut all = applicable.clone();
    all.extend(
        wasm_mods
            .iter()
            .map(|m| &m.package.manifest)
            .filter(|m| m.wasm.is_none() && !applicable.iter().any(|a| a.id == m.id)),
    );
    let excluded = isolate::affected(options.skip, &all, side);
    // Disk records identify only the inputs hashed for this native build. External
    // Wasm packages are selected again by the game when it loads the instance.
    let requested_only = |excluded: &[LeftOut]| {
        excluded
            .iter()
            .filter(|m| requested_ids.contains(m.id.as_str()))
            .cloned()
            .collect::<Vec<_>>()
    };
    let left_out = requested_only(&excluded);
    all.retain(|m| !excluded.iter().any(|l| l.id == m.id));
    let applicable = applicable
        .into_iter()
        .filter(|m| !excluded.iter().any(|l| l.id == m.id))
        .collect::<Vec<_>>();
    let (mods, declared): (Vec<Bundle>, Vec<Vec<dependencies::Dependency>>) = mods
        .into_iter()
        .zip(declared)
        .filter(|(b, _)| !left_out.iter().any(|l| l.id == b.manifest.id))
        .unzip();
    // A retry that left every native mod out (the player chose to build
    // without what doesn't fit) still builds the stock game, recording
    // them as left out; only a build that never had native mods to begin
    // with has nothing to do (#24310).
    if mods.is_empty()
        && options.skip.is_empty()
        && requested.iter().all(|b| b.manifest.wasm.is_none())
    {
        return Err(Failed::Nothing);
    }
    let inputs: Vec<_> = mods
        .iter()
        .zip(&declared)
        .map(|(bundle, deps)| dependencies::Mod {
            id: &bundle.manifest.id,
            version: &bundle.manifest.version,
            has_api: true,
            code: true,
            dependencies: deps,
        })
        .collect();
    // Native sources live beside the instance's horizon-mods directory. Read
    // its policy before compiling, but never use dispatch overrides to stage
    // an incomplete or reversed Cargo library graph.
    let overrides = dependencies::Overrides::read(
        &instance.join(horizon_platform::mod_package::mod_list::DIR),
    )?;
    dependencies::resolve_manifests(&applicable, side, &overrides)
        .map_err(|error| error.to_string())?;
    let resolution = dependencies::resolve_links(&inputs)
        .map_err(|error| format!("code link requirements refused: {error}"))?;
    // The build goes on without the mods `left`, which stopped it with `error`: nothing after this
    // says so.
    let leave_out = |left: Vec<LeftOut>, error: &str, compiling, build: &str| -> Failed {
        let ids: Vec<&str> = left.iter().map(|l| l.id.as_str()).collect();
        let _ = append_log(&format!("[{}] stopped the build: {error}", ids.join(", ")));
        if let Some(home) = options.worlds {
            let going = isolate::affected(&left, &all, side);
            let guarded = guard_worlds(home, &going, &[], build, &options.back_up, progress);
            if let Err(stop) = guarded {
                return stop;
            }
        }
        let labels: Vec<String> = left.iter().map(LeftOut::label).collect();
        Failed::Mods {
            error: format!("{}\n\n{error}", labels.join("\n")),
            compiling,
            left,
            grouped: false,
        }
    };
    if let Some(retry) = options.back_up.recovery() {
        let left = retry.exclusions(origin, &digests)?;
        if options.skip.is_empty() && !left.is_empty() {
            let mut stop = leave_out(left, tr("The game failed to start."), false, origin);
            if let (Failed::Worlds(stake), Some(home)) = (&mut stop, options.worlds) {
                let worlds = crate::worlds::for_update(home, &stake.mods)?;
                let saved = crate::worlds::saved_with(&worlds, &stake.mods);
                // Only for exactly what the player agrees to: a world can change in between.
                if options.back_up.and(BackUp::shown(&saved)) == stake.agreed {
                    stake.text = fit::worlds_after_failed_start(&saved);
                }
            }
            return Err(stop);
        }
    }
    let mut projects = Vec::with_capacity(mods.len());
    for bundle in &mods {
        match api::Project::read(bundle) {
            Ok(project) => projects.push(project),
            Err(error) if target == Target::Server => return Err(error.to_string().into()),
            Err(error) => {
                let error = error.to_string();
                let build = sdk_cache::shown(&build_revision(base, built_on.as_ref())?, None);
                let why = isolate::Why::DidNotBuild(Some(error.clone()));
                let left = vec![LeftOut::new(bundle, why)];
                return Err(leave_out(left, &error, false, &build));
            }
        }
    }
    for &index in &resolution.order {
        let bundle = &mods[index];
        if !bundle.manifest.internals.is_empty() {
            let paths = bundle
                .manifest
                .internals
                .iter()
                .map(|internal| internal.path.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            append_log(&trf(
                "{mod} uses {count} game internals: {paths}",
                &[
                    ("mod", &bundle.manifest.id),
                    ("count", &bundle.manifest.internals.len().to_string()),
                    ("paths", &paths),
                ],
            ))?;
        }
    }
    timed("native.dependencies", resolving)?;
    let checking = std::time::Instant::now();
    let revision = build_revision(base, built_on.as_ref())?;
    let developer = crate::developer_install::is_developer(origin);
    let sdk_base = sdk_cache::reader();
    // A developer install's checkout has no published surface to test against: its mods are
    // made for it exactly. Any other build tests each mod made for another build (SDK design §10).
    // Android's app has a kit of its own instead of a published SDK (horizon-android-launcher's
    // kit.rs): there the compile is the only test, and a mod that fails it is left out.
    let compile_tells = cfg!(target_os = "android") && developer;
    let sdk = if developer {
        if let Some(list) = mismatch(&mods, &revision).filter(|_| !compile_tells) {
            return Err(Failed::Mismatch(list));
        }
        None
    } else {
        check_cancelled()?;
        Some(sdk_cache::index(&sdk_base, &revision).map_err(sdk_failed)?)
    };
    timed("native.sdk", checking)?;
    let judging = std::time::Instant::now();
    let mut fitted: Vec<String> = Vec::new();
    let mut untested: Vec<String> = mods
        .iter()
        .filter(|bundle| compile_tells && bundle.native().horizon != revision)
        .map(|bundle| bundle.manifest.id.clone())
        .collect();
    // Only the window can offer recovery after startup fails.
    let can_recover = target == Target::Client && options.interactive && !options.external_source;
    if let Some(sdk) = &sdk {
        progress(Step::Checking(projects.len()));
        let verdicts = judge_all(&projects, sdk, &sdk_base, can_recover, &check_cancelled)
            .map_err(sdk_failed)?;
        let mut unusable = Vec::new();
        for (id, verdict) in verdicts {
            match verdict {
                fit::Verdict::MadeFor => {}
                fit::Verdict::Fits { .. } => fitted.push(id),
                fit::Verdict::Untested { ref misfits, .. } => {
                    append_log(&format!("{id}: {}", fit::line(&id, &verdict, &sdk.shown())))?;
                    for misfit in misfits {
                        append_log(&format!("{id}: {}", fit::change(misfit)))?;
                    }
                    untested.push(id);
                }
                unfit => unusable.push((id, unfit)),
            }
        }
        if !unusable.is_empty() {
            let shown = sdk.shown();
            let texts: Vec<String> = unusable
                .iter()
                .map(|(id, verdict)| fit::refusal(id, verdict, &shown))
                .collect();
            for (id, verdict) in &unusable {
                // The log has every changed item; messages name at most a few.
                if let fit::Verdict::DoesNotFit { misfits, .. } = verdict {
                    for misfit in misfits {
                        append_log(&format!("{id}: {}", fit::change(misfit)))?;
                    }
                }
            }
            for text in &texts {
                append_log(text)?;
            }
            // A server has no Mods page: the refusal and what to do are printed, and nothing is
            // switched off for it.
            if target == Target::Server {
                return Err(texts.join("\n\n").into());
            }
            let unfit: Vec<LeftOut> = unusable
                .iter()
                .filter_map(|(id, verdict)| {
                    let bundle = mods.iter().find(|b| &b.manifest.id == id)?;
                    let line = fit::line(id, verdict, &shown);
                    let why = if verdict.newer_build().is_some() {
                        isolate::Why::Newer(line)
                    } else {
                        isolate::Why::Unfit(line)
                    };
                    Some(LeftOut::new(bundle, why))
                })
                .collect();
            let left = isolate::affected(&unfit, &all, side);
            if let Some(home) = options.worlds {
                guard_worlds(home, &left, &unusable, &shown, &options.back_up, progress)?;
            }
            // Several mods that don't fit read as one refusal, not one
            // paragraph per mod (#24312); mixed verdicts keep theirs.
            let (error, grouped) = if unusable.len() > 1
                && unusable
                    .iter()
                    .all(|(_, verdict)| matches!(verdict, fit::Verdict::DoesNotFit { .. }))
            {
                (fit::refusal_grouped(&unusable, &shown), true)
            } else {
                (texts.join("\n\n"), false)
            };
            return Err(Failed::Mods {
                left: requested_only(&left),
                error,
                compiling: false,
                grouped,
            });
        }
    }
    timed("native.fit", judging)?;
    if target == Target::Server {
        let preparing = std::time::Instant::now();
        // The server export never carries a jar that takes no `data/`: no server opens it.
        let jars = horizon_platform::mod_package::manifest::jar_requirements_for(
            horizon_platform::mod_package::manifest::Side::Server,
            mods.iter()
                .map(|bundle| (bundle.manifest.id.as_str(), bundle.manifest.jar.as_slice())),
        )
        .map_err(|error| crate::jars::LaunchError::Conflict(error).to_string())?;
        crate::jars::prepare(
            &backend::game_home(),
            &jars,
            crate::jars::Permission::headless(options.allow_jar_downloads),
        )
        .map_err(|error| error.to_string())?;
        timed("native.jars", preparing)?;
    }
    let pinning = std::time::Instant::now();
    // A mod made for another build that doesn't compile on this one is switched off here, and the
    // others build: the compile is the final check.
    // Switching it off follows the world rules like any other switch-off: when worlds were saved
    // with it (or with a mod that needs it), the build stops unless the player chose to back
    // them up.
    let (worlds, back_up) = (options.worlds, &options.back_up);
    let shown = sdk
        .as_ref()
        .map_or_else(|| sdk_cache::shown(&revision, None), |sdk| sdk.shown());
    let blame_on = |e: Stopped, found: culprit::Found| -> Failed {
        let failed = found.mods;
        let left: Vec<LeftOut> = mods
            .iter()
            .filter(|b| failed.contains(&b.manifest.id))
            .map(|b| {
                let own = found.error.as_ref().unwrap_or(&e);
                let why = culprit::reason(own, &b.manifest.id);
                // A successful retry still needs the compiler error for the
                // Nightly comparison. Attribute it only to a single culprit.
                let id = &b.manifest.id;
                let can_record = failed.len() == 1
                    && (1..=64).contains(&id.len())
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_');
                if let Some(diagnostic) =
                    can_record.then(|| culprit::compile_excerpt(own)).flatten()
                {
                    // A successful retry can add arbitrarily much output to build.log.
                    let dir = root().join("compile-diagnostics");
                    if let Err(error) = fs::create_dir_all(&dir)
                        .and_then(|()| fs::write(dir.join(format!("mod-{id}")), diagnostic))
                    {
                        log_warning(&error.to_string());
                    }
                }
                LeftOut::new(b, isolate::Why::DidNotBuild(Some(why)))
            })
            .collect();
        if left.is_empty() {
            return e.into();
        }
        // Every mod that is only tried may fail; one that fits failing is the exception,
        // unless the launcher itself refused it or gave it other versions of its crates.
        let compiling = !e.is_refusal()
            && left
                .iter()
                .any(|l| fitted.contains(&l.id) && !e.moved.contains(&l.id));
        leave_out(left, &e, compiling, &shown)
    };
    // Mods in the order they compile, for telling which one stopped it.
    let suspects: Vec<culprit::Mod<'_>> = resolution
        .order
        .iter()
        .map(|&index| {
            let id = mods[index].manifest.id.as_str();
            let place = |id: &str| {
                let mut order = resolution.order.iter();
                order.position(|&other| mods[other].manifest.id == id)
            };
            let untested = untested.iter().any(|m| m == id);
            culprit::Mod {
                id,
                package: &projects[index].package,
                blameable: untested || fitted.iter().any(|m| m == id),
                untested,
                needs: declared[index]
                    .iter()
                    .filter(|dependency| !dependency.optional)
                    .filter_map(|dependency| place(&dependency.id))
                    .collect(),
            }
        })
        .collect();
    // A server export leaves nothing out.
    if target == Target::Client {
        // Without the list nothing is known about a revision, and the build says so below.
        let known = |revision: &str| {
            let key = format!("horizon-mixins@{revision}");
            let has = listed(|lists| Ok(lists.releases()?.objects.contains_key(&key)));
            revision == MIXINS_REV || has.unwrap_or(true)
        };
        if let Some(bundle) = unlisted_mixins(&mods, known) {
            let id = &bundle.manifest.id;
            let why = trf(
                "{mod} is switched off here: it was made with mod tools that Horizon doesn't know, so it can't be built together with your other mods. Its author has to build it again with the current ones.",
                &[("mod", id)],
            );
            let found = culprit::Found {
                mods: vec![id.clone()],
                error: None,
            };
            return Err(blame_on(Stopped::because(id, why), found));
        }
    }
    let mixins = newest(
        &mods,
        "horizon-mixins",
        |b| Some(&b.native().mixins),
        || Ok(MIXINS_REV.into()),
        Some(MIXINS_REV),
        |r| committed(&format!("horizon-mixins@{r}")),
    )
    .map_err(Stopped::fetching)?;
    timed("native.pins", pinning)?;
    let lookup = std::time::Instant::now();
    // Keep developer provenance distinct from a signed base at the same source commit.
    let developer_key = crate::developer_install::is_developer(origin)
        .then(|| format!("{}:{origin}", platform.cache_key().unwrap_or_default()));
    let sdk_key = sdk.as_ref().map(|sdk| sdk.sha256());
    let recovery_key = options
        .back_up
        .recovery()
        .map(|retry| retry.cache_key(sdk_key.unwrap_or_default()));
    let platform_key = developer_key.as_deref().or(platform.cache_key());
    let linked =
        cross_target_key.map(|edges| format!("{}:wasm:{edges}", platform_key.unwrap_or_default()));
    // A window trial and a strict command-line build can compile different
    // executables from the same requested files, even after an isolation retry.
    let trial_build = can_recover
        && requested.iter().any(|m| {
            m.manifest.native.as_ref().is_some_and(|n| {
                n.horizon != revision
                    && (!n.mixin.is_empty() || !n.module.is_empty() || !n.bridge.is_empty())
            })
        });
    let key = linked.as_deref().or(platform_key);
    let trial_key = trial_build.then(|| trial_key(key.unwrap_or_default(), &left_out));
    let version = version_by(
        RULES,
        &revision,
        &mixins,
        profile,
        target,
        trial_key.as_deref().or(key),
        recovery_key.as_deref().or(sdk_key),
        options.external_source,
        &requested,
    )?;
    if let Some(reason) = prebuilt::refusal(&projects, &declared) {
        let refused = suspects
            .iter()
            .filter(|m| m.blameable && Some(m.id) == reason.mod_id())
            .map(|m| m.id.to_owned())
            .collect();
        let found = culprit::Found {
            mods: refused,
            error: None,
        };
        return Err(blame_on(reason.to_string().into(), found));
    }
    // Reuse only after the current policy, fit and consent checks. The version covers every
    // requested mod, but isolation can change which of them the executable actually contains.
    let directory = target.directory(&version);
    let marker = directory.join(".installed");
    let kept = build_phases::lookup(&directory, &marker, target, &revision, &left_out);
    timed("native.lookup", lookup)?;
    check_cancelled()?;
    if !approval::granted(&backend::Settings::load(), &authorization.grant) {
        return Err(Failed::NoConsent);
    }
    if let Some(record) = kept {
        if let Some(home) = worlds {
            let going = isolate::affected(&record.left_out, &all, side);
            guard_reused(home, &going, &excluded, &shown, back_up, progress)?;
        }
        timed("native.reuse", started)?;
        progress(Step::Plan(Plan::UpToDate, profile));
        // Used again: it counts as the newest of the builds kept (`prune`).
        let _ = fs::write(marker, "");
        if options.diagnostics.timings {
            let step = Step::Timings(None);
            let _ = append_log(&step.label());
            progress(step);
        }
        let _ = fs::remove_dir_all(&incoming);
        return Ok(Built {
            version,
            plan: Plan::UpToDate,
            profile,
            secs: started.elapsed().as_secs(),
            left_out: record.left_out,
        });
    }
    timed("Planning the build", started)?;
    let fetching = std::time::Instant::now();
    let (game, sdk_index_sha256) = {
        #[cfg(target_os = "android")]
        let local = Some(crate::android::kit()?.join("sdk"));
        #[cfg(not(target_os = "android"))]
        let local = developer_key
            .is_some()
            .then(|| std::env::var_os(prebuilt::DEVELOPER_SDK))
            .flatten()
            .map(PathBuf::from);
        match (local, &sdk) {
            (Some(local), _) => (prebuilt::developer(&revision, target, &local)?, None),
            (None, sdk) => {
                // A developer install without its own prebuilt game uses its commit's SDK
                // release, when one is published.
                let fetched;
                let sdk = match sdk {
                    Some(sdk) => sdk,
                    None => {
                        check_cancelled()?;
                        fetched = sdk_cache::index(&sdk_base, &revision).map_err(sdk_failed)?;
                        &fetched
                    }
                };
                let shown = sdk.shown();
                let package = sdk_cache::slices(
                    lease,
                    sdk,
                    &sdk_base,
                    prebuilt::Route::of(&projects),
                    target,
                    // Nothing to fetch (every slice kept from an earlier build) is said as such,
                    // never as a download of nothing.
                    &|got: sdk_cache::Fetched| {
                        progress(match got.total {
                            0 => Step::ToolsKept {
                                build: shown.clone(),
                            },
                            total => Step::Tools {
                                build: shown.clone(),
                                done: got.done,
                                total,
                            },
                        })
                    },
                    &check_cancelled,
                )
                .map_err(sdk_failed)?;
                // Include the index actually used for these slices, even when
                // a developer checkout fell back to the published SDK.
                (package, Some(sdk.sha256().to_owned()))
            }
        }
    };
    timed("Checking the prebuilt game", fetching)?;
    check_cancelled()?;
    progress(Step::Plan(Plan::Prebuilt, profile));
    // The record carries each declaration's hash as the build checked it: an absent one from
    // the pinned catalog (`internals::Catalog::pinned`).
    let about = |route: &str, catalog: &internals::Catalog, renamed: &[String]| {
        serde_json::json!({
            "base": origin,
            "horizon": revision,
            "horizon_mixins": mixins,
            "rust": rust_toolchain::VERSION,
            "profile": profile.name(),
            "route": route,
            "external_source": options.external_source,
            "rules": RULES,
            "trial_build": trial_build,
            "startup_retry": options.back_up.recovery().is_some(),
            "left_out": left_out.iter().map(|left| {
                let mut json = left.to_json();
                json["sha256"] = serde_json::json!(digests.get(&left.id));
                json
            }).collect::<Vec<_>>(),
            "target": target.name(),
            "rust_target": platform.target,
            "secs": started.elapsed().as_secs(),
            "mods": requested.iter().filter(|m| !left_out.iter().any(|l| l.id == m.manifest.id)).map(|m| {
                let pinned = catalog.pinned(&m.manifest);
                serde_json::json!({
                    "id": m.manifest.id,
                    "version": m.manifest.version,
                    "sha256": digests.get(&m.manifest.id),
                    "internals": pinned.internals,
                    "renamed": renamed.contains(&m.manifest.id),
                    "trial": trial_build && untested.contains(&m.manifest.id) && m.manifest.native.as_ref().is_some_and(|n| !n.mixin.is_empty() || !n.module.is_empty() || !n.bridge.is_empty()),
                })
            }).collect::<Vec<_>>(),
        })
    };
    let linker = || match target {
        // The headless build links none of the sound or controller libraries: it needs
        // only a C compiler and the C library's headers ([`rust_toolchain::linker_server`]).
        Target::Client => rust_toolchain::linker(),
        Target::Server => rust_toolchain::linker_server(),
    };
    {
        let game = &game;
        let checking = std::time::Instant::now();
        linker()?;
        let rust = rust_toolchain::install_until(|f| progress(Step::Rust(f)), &check_cancelled)?;
        timed("Checking the Rust toolchain", checking)?;
        progress(Step::PrebuiltMods(None));
        let compiling = std::time::Instant::now();
        let route = prebuilt::Route::of(&projects);
        append_log(&trf(
            "Native mods route: {route}.",
            &[("route", route.name())],
        ))?;
        // What compiles: the mods, those with new names in this SDK as the renamed copies.
        let renames::Sources {
            bundles: mods,
            renamed,
            as_written,
            held,
        } = renames::sources(&projects, &game.api, &root().join("renamed-mods"))?;
        for (id, name, called) in &held {
            append_log(&format!(
                "{id}: {}",
                trf(
                    "The name {name} inside the macro {macro} stays as written.",
                    &[("name", name), ("macro", called)]
                )
            ))?;
        }
        for (id, name) in &as_written {
            append_log(&format!(
                "{id}: {}",
                trf(
                    "Not adjusted to this Nightly: it uses the name {name} for something of its own.",
                    &[("name", name)]
                )
            ))?;
        }
        for id in &renamed {
            append_log(&format!(
                "{id}: {}",
                tr("Made for an earlier Nightly, adjusted to this one.")
            ))?;
        }
        let projects = mods
            .iter()
            .map(api::Project::read)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        let compile = |purpose: approval::Compilation,
                       projects: &[api::Project<'_>],
                       declared: &[Vec<dependencies::Dependency>],
                       resolution: &dependencies::Resolution,
                       progress: &dyn Fn(Step)| {
            check_cancelled()?;
            if !approval::granted(&backend::Settings::load(), &authorization.grant) {
                return Err(Failed::NoConsent.to_string().into());
            }
            prebuilt::compile(
                &rust,
                game,
                &root().join("prebuilt-build"),
                folder,
                route,
                projects,
                declared,
                resolution,
                &|inventory, lock, commit| {
                    authorization.registry(
                        inventory,
                        lock,
                        (commit, sdk_index_sha256.as_deref()),
                        purpose,
                        options.interactive,
                        options.registry_consent,
                    )
                },
                options.diagnostics,
                &|report| {
                    let step = Step::Timings(report);
                    let _ = append_log(&step.label());
                    progress(step);
                },
                &|id, done, total| {
                    progress(Step::Mod {
                        id: id.to_owned(),
                        done,
                        total,
                    })
                },
                &|done, total| progress(Step::PrebuiltMods(Some((done, total)))),
                progress,
            )
        };
        // Some of the mods, given as places in `resolution.order`, on the same route and into
        // the same folders, so that only what changed compiles again.
        let compile_some = |places: &[usize]| -> Result<(), Stopped> {
            check_cancelled()?;
            let chosen: Vec<usize> = places.iter().map(|&at| resolution.order[at]).collect();
            let names: Vec<&str> = chosen
                .iter()
                .map(|&index| mods[index].manifest.id.as_str())
                .collect();
            append_log(&format!(
                "Finding the mod that stops the build: trying [{}]",
                names.join(", ")
            ))?;
            // One step for all the tries: each one's own would fill the bar again.
            progress(Step::Finding);
            let projects = chosen
                .iter()
                .map(|&index| api::Project::read(&mods[index]))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())?;
            let declared: Vec<_> = chosen.iter().map(|&i| declared[i].clone()).collect();
            let resolution = dependencies::Resolution {
                order: (0..chosen.len()).collect(),
                warnings: Vec::new(),
            };
            // The timing report is this try's now: it took the place of the last one.
            let timings = |step: Step| {
                if matches!(step, Step::Timings(_)) {
                    progress(step);
                }
            };
            let built = compile(
                approval::Compilation::Diagnostic,
                &projects,
                &declared,
                &resolution,
                &timings,
            )
            .map(drop);
            if let Err(error) = &built {
                append_log(&format!("That build failed too: {error}"))?;
            }
            built
        };
        let (binary, libraries) = match compile(
            approval::Compilation::Build,
            &projects,
            &declared,
            &resolution,
            progress,
        ) {
            Ok(built) => built,
            // A server export leaves nothing out.
            Err(error) if target == Target::Server => return Err(error.into()),
            Err(error) => {
                let found = culprit::find(&error, &suspects, compile_some);
                check_cancelled()?;
                return Err(blame_on(error, found));
            }
        };
        // The whole step; the tool's own build and the function replacement have their lines.
        append_log(&trf(
            "Mods compiled against the prebuilt game in {seconds} s",
            &[(
                "seconds",
                &format!("{:.1}", compiling.elapsed().as_secs_f64()),
            )],
        ))?;
        check_cancelled()?;
        progress(Step::Install);
        let installing = std::time::Instant::now();
        let ordered: Vec<_> = resolution.order.iter().map(|&i| mods[i].clone()).collect();
        install(
            base,
            &version,
            target,
            &binary,
            &libraries,
            &about(
                route.name(),
                &internals::Catalog::read(&game.api)?,
                &renamed,
            ),
            &ordered,
            progress,
        )?;
        timed("Installing the build", installing)?;
    }
    let _ = fs::remove_dir_all(&incoming);
    Ok(Built {
        version,
        plan: Plan::Prebuilt,
        profile,
        secs: started.elapsed().as_secs(),
        left_out,
    })
}

/// How many times a build compiles again without the mods the compiler's errors were traced to:
/// each costs a compile, where a mod that doesn't apply costs only horizon-mixins' run.
pub(super) const COMPILE_RETRIES: usize = 3;

/// Runs `pipeline` until it builds, each time without the mods that stopped it before (they
/// are said with `progress` as they are left out, and those needing them once it built). The
/// error, when it can't, starts with the mods already left out.
pub(super) fn isolated(
    mut pipeline: impl FnMut(&[LeftOut]) -> Result<Built, Failed>,
    progress: &impl Fn(Step),
) -> Result<Built, Failed> {
    let mut skip: Vec<LeftOut> = Vec::new();
    let mut compiles = 0;
    let mut last = String::new();
    let mut last_grouped = false;
    let labelled = |skip: &[LeftOut], error: String| {
        let labels: Vec<String> = skip.iter().map(LeftOut::label).collect();
        match labels.is_empty() {
            true => error,
            false => format!("{}\n\n{error}", labels.join("\n")),
        }
    };
    let said = |skip: &[LeftOut], error: String| Failed::Other(labelled(skip, error));
    loop {
        match pipeline(&skip) {
            Ok(built) => {
                for left in built.left_out.iter().filter(|l| !skip.contains(l)) {
                    log_warning(&left.label());
                    progress(Step::LeftOut(left.clone()));
                }
                return Ok(built);
            }
            Err(Failed::Mods {
                left,
                error,
                compiling,
                grouped,
            }) => {
                compiles += usize::from(compiling);
                let new: Vec<LeftOut> = left
                    .into_iter()
                    .filter(|l| !skip.iter().any(|s| s.id == l.id))
                    .collect();
                if new.is_empty() || compiles > COMPILE_RETRIES {
                    // A grouped refusal already names every mod left out;
                    // labels above it would say the same thing twice.
                    return Err(if grouped {
                        Failed::Other(error)
                    } else {
                        said(&skip, error)
                    });
                }
                for left in new {
                    log_warning(&left.label());
                    progress(Step::LeftOut(left.clone()));
                    skip.push(left);
                }
                last_grouped = grouped;
                last = error;
            }
            // Nothing was left out yet: there is no earlier diagnostic to repeat.
            Err(Failed::Nothing) if skip.is_empty() => return Err(Failed::Nothing),
            Err(Failed::Nothing) if last_grouped => return Err(Failed::Other(last)),
            Err(Failed::Nothing) => return Err(said(&skip, last)),
            Err(failure @ Failed::Mismatch(_)) if !skip.is_empty() => {
                return Err(said(&skip, failure.to_string()))
            }
            Err(Failed::Unfetched(error)) => return Err(Failed::Unfetched(labelled(&skip, error))),
            Err(Failed::Other(error)) if error != CANCELLED => return Err(said(&skip, error)),
            Err(other) => return Err(other),
        }
    }
}

/// Builds `folder`'s mods on the Horizon revision they pin (else `base`'s, the installed version
/// whose game files the build reuses: a native build's own revision when it is one, [`base_for`])
/// and points `instance` at the build, the default one included. Returns the build's version; a
/// build already made is used again. Mods pinning different revisions cannot build together:
/// [`Failed::Mismatch`] names them; `cargo horizon-mod update --horizon
/// <commit>` in each mod's folder pins it to the installed game, then build again.
/// `profile` is an explicit override; None applies the instance's choice only when needed.
pub fn build(
    base: &str,
    folder: &Path,
    instance: &Instance,
    profile: Option<Profile>,
    asked: Asked,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
) -> Result<String, Failed> {
    arm_cancel();
    build_then(
        base,
        || Ok(folder.to_owned()),
        folder == installed_incoming(),
        instance,
        profile,
        asked,
        progress,
        registry_consent,
        None,
        |result| result,
    )
}

/// [`build`] of the native mods turned on in `instance`, staged once the build has its turn and
/// lease ([`build_then`]): a build queued behind another never replaces the shared staging folder
/// that one builds from (#19294).
pub fn build_installed(
    base: &str,
    instance: &Instance,
    profile: Option<Profile>,
    asked: Asked,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
) -> Result<String, Failed> {
    arm_cancel();
    build_then(
        base,
        || stage_for_build(&instance.home),
        true,
        instance,
        profile,
        asked,
        progress,
        registry_consent,
        None,
        |result| result,
    )
}

/// Held by a build from start to the end of its cleanup, within this launcher (#18669).
pub(super) static BUILD_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What [`build_turn`] hands a build: its turn in this launcher, and the build lease (or why
/// there is none).
pub(super) type Turn = (
    std::sync::MutexGuard<'static, ()>,
    Result<crate::native_cache::Cache, String>,
);

/// Waits for this launcher's last build to end its cleanup: it hands its result on before the
/// cleanup ends, so a build started meanwhile (Try again, or backing up worlds) waits instead
/// of being refused as busy. Then waits for the build lease ([`lease`]) another launcher's
/// build, a cache cleanup or Settings → Storage may hold (#19294). Stop ends either wait.
/// Native mods turned off meanwhile are checked again once both are taken, before any build
/// step. Every wait a window build needs before it starts belongs here.
pub(super) fn build_turn(progress: &impl Fn(Step)) -> Result<Turn, Failed> {
    let mut waiting = false;
    let turn = loop {
        match BUILD_TURN.try_lock() {
            Ok(turn) => break turn,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        if !waiting {
            waiting = true;
            progress(Step::Waiting);
        }
        check_cancelled()?;
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    // A Stop pressed before this build's worker ran ends it here, not at its first command.
    check_cancelled()?;
    let cache = lease(progress)?;
    require_consent()?;
    Ok((turn, cache))
}

/// Moves an instance to the build of the version it is given.
pub type Switch<'a> = dyn Fn(&str) -> Result<(), String> + 'a;

/// [`build`], handing its result to `deliver` before the old-build cleanup runs (under the same
/// build lease), so the window need not wait for the cleanup. Returns what `deliver` returned,
/// once the cleanup has ended. `stage` gives the folder of mods to build; it runs once this build
/// has its turn and its lease, so what it writes (the shared [`stage_for_build`] folder) is not
/// replaced by a build it waited for. `installed` says whether those are the instance's
/// installed mods ([`stage_for_build`]), whose old-format files the log warns of.
/// With `switch` it ends with that instead of only pointing the instance at the build: an update
/// whose mods change with it. The backups the player agreed to are then `switch`'s to make, once the
/// build is there.
#[allow(clippy::too_many_arguments)]
pub fn build_then<R>(
    base: &str,
    stage: impl FnOnce() -> Result<PathBuf, String>,
    installed: bool,
    instance: &Instance,
    profile: Option<Profile>,
    asked: Asked,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
    switch: Option<(&Path, &Switch<'_>)>,
    deliver: impl FnOnce(Result<String, Failed>) -> R,
) -> R {
    let Asked {
        caller,
        mut back_up,
        diagnostics,
    } = asked;
    if let Some(retry) = back_up.recovery() {
        if switch.is_some()
            || !installed
            || !retry.applies(instance)
            || crate::held_update::unchanged(instance).is_err()
        {
            return deliver(Err(Failed::Other(crate::held_update::changed().into())));
        }
    }
    if switch.is_some() {
        back_up = BackUp::Later(Box::new(back_up));
    }
    if let Err(error) = require_consent() {
        return deliver(Err(error));
    }
    // Refreshed before the turn and lease are taken: nothing waits behind its fetch.
    let _lists = Operation::start();
    let (_turn, cache) = match build_turn(&progress) {
        Ok(turn) => turn,
        Err(error) => return deliver(Err(error)),
    };
    if let Some(error) = backend::native_mod_architecture_error() {
        return deliver(Err(Failed::Other(error)));
    }
    let said = |error: &Failed| error.said(caller);
    let attempt = |cache: Result<&crate::native_cache::Cache, &str>| {
        // After `logged` empties the log: the player reads it to learn why a mod is missing.
        if installed {
            warn_legacy(&instance.home)?;
        }
        let lease = cache.map_err(|error| Failed::Other(error.into()))?;
        let staging = std::time::Instant::now();
        let folder = stage()?;
        timed("native.stage", staging)?;
        let folder = folder.as_path();
        // The only automatic profile is Optimized. Let the pipeline check the copied mods
        // once, rather than first judging the unprotected source folder for a route preview.
        check_cancelled()?;
        let profile = profile.unwrap_or_default();
        let mut first_attempt = None;
        let requirements = isolate::Requirements::default();
        let built = isolated(
            |skip| {
                pipeline(
                    lease,
                    base,
                    folder,
                    profile,
                    Target::Client,
                    BuildOptions {
                        external_source: !installed,
                        interactive: caller == Caller::Window,
                        replacements: switch.map(|(folder, _)| folder),
                        first_attempt: Some(&mut first_attempt),
                        requirements: Some(&requirements),
                        skip,
                        registry_consent: Some(&registry_consent),
                        worlds: Some(&instance.home),
                        back_up: back_up.clone(),
                        diagnostics,
                        ..BuildOptions::default()
                    },
                    &progress,
                )
            },
            &progress,
        )
        .map_err(|failed| match failed {
            // "Stay" keeps the build the instance plays now.
            Failed::Worlds(stake) => Failed::Worlds(Box::new(AtStake {
                stay: playing(instance),
                base: base.to_owned(),
                ..*stake
            })),
            other => other,
        })?;
        check_cancelled()?;
        if back_up.recovery().is_some() {
            crate::held_update::unchanged(instance)?;
            if !back_up.current_for_retry(&instance.home) {
                return Err(Failed::Other(crate::held_update::changed().into()));
            }
        }
        // A planned switch revalidates the graph under the install lock.
        // Manual builds also need to catch changes during the last compile.
        if switch.is_none() && !built.left_out.is_empty() {
            live_content(&instance.home, Some(&requirements))?;
        }
        // A version or channel the player saved while this built wins: the build stays
        // available, the instance keeps their choice.
        match switch {
            Some((_, switch)) => switch(&built.version)?,
            None => {
                if installed
                    && caller == Caller::Window
                    && !crate::native_status::trial_current(&instance.home, &built.version)
                {
                    return Err(Failed::Other(crate::held_update::changed().into()));
                }
                crate::held_update::play_native(instance, &built.version)?;
            }
        }
        // logged_then() stamps shared build caches under the retained build lease.
        if built.plan != Plan::UpToDate {
            progress(Step::Done {
                secs: built.secs,
                profile: built.profile,
                plan: built.plan,
            });
        }
        Ok(built.version)
    };
    logged_then(said, cache, attempt, deliver, clean_up)
}

/// The release or Nightly `instance` plays now (the one a native build of it started from).
pub fn playing(instance: &Instance) -> String {
    let Ok(version) = instance.resolve_version(None) else {
        return String::new();
    };
    about(&version).map_or(version, |about| about.base)
}

/// Builds `folder`'s mods as the headless engine a dedicated server runs (`horizon-engine`,
/// docs/server.md): the same pipeline as [`build`] on the same revision, compiled with
/// `--no-default-features`, installed as its own version (its key distinct from the game's, so
/// the two never stand in for each other) and exported into `output` as a standalone runtime
/// folder: the built engine, the base version's resources and the build's record. The folder
/// lives outside the launcher's managed versions, where nothing of the launcher's can remove
/// it; nothing of it is overwritten, and a folder already at `output`
/// is refused before anything is downloaded or compiled. No instance is edited and no version
/// selected: a server build changes nothing the launcher's window plays. Returns the absolute
/// path of the exported engine binary.
pub fn build_server(
    base: &str,
    folder: &Path,
    output: &Path,
    profile: Option<Profile>,
    options: ServerExport,
    progress: impl Fn(Step),
    registry_consent: impl Fn(&RegistryInventory) -> bool,
) -> Result<PathBuf, Failed> {
    require_consent()?;
    CANCEL.store(false, Ordering::Relaxed);
    let _lists = Operation::start();
    // Only the command line exports a server: its errors are already the command line's words.
    logged(String::clone, &progress, |cache| {
        // Native mods turned off while this waited for the lease end it before anything.
        require_consent().map_err(String::from)?;
        if output.symlink_metadata().is_ok() {
            return Err(trf(
                "{path} already exists. Move it away, or build into another folder.",
                &[("path", &output.display().to_string())],
            ));
        }
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let output = parent.canonicalize().map_err(|e| e.to_string())?.join(
            output
                .file_name()
                .ok_or_else(|| tr("Choose a new folder for the server export."))?,
        );
        for managed in [backend::version_dir(""), root()] {
            if managed
                .canonicalize()
                .is_ok_and(|dir| output.starts_with(dir))
            {
                return Err(tr("Export the server outside the launcher's managed folders.").into());
            }
        }
        let lease = cache.map_err(str::to_owned)?;
        check_cancelled()?;
        let profile = profile.unwrap_or_default();
        let built = pipeline(
            lease,
            base,
            folder,
            profile,
            Target::Server,
            BuildOptions {
                allow_jar_downloads: options.allow_jar_downloads,
                registry_consent: Some(&registry_consent),
                diagnostics: options.diagnostics,
                ..BuildOptions::default()
            },
            &progress,
        )
        .map_err(String::from)?;
        export(&Target::Server.directory(&built.version), &output)?;
        // logged() stamps shared build caches under the retained build lease.
        if built.plan != Plan::UpToDate {
            progress(Step::Done {
                secs: built.secs,
                profile: built.profile,
                plan: built.plan,
            });
        }
        let engine = output.join(Target::Server.binary());
        Ok(std::path::absolute(&engine).unwrap_or(engine))
    })
    .map_err(Failed::Other)
}

/// Copies the built version folder `from` into `output` (outside the managed versions) as one
/// piece: staged in a hidden folder beside `output`, then renamed into place, so an interrupted
/// export leaves nothing half-written at `output` and overwrites nothing already there.
/// Executable files keep their permissions ([`backend::copy_dir`], a clone where the disk can).
pub(super) fn export(from: &Path, output: &Path) -> Result<(), String> {
    let name = output.file_name().ok_or_else(|| {
        trf(
            "{path} is not a folder to build into.",
            &[("path", &output.display().to_string())],
        )
    })?;
    let parent = output.parent().unwrap_or(output);
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let staging = parent.join(format!(
        ".{}.{}.exporting",
        name.to_string_lossy(),
        std::process::id()
    ));
    fs::create_dir(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    if let Err(e) = copy_runtime(from, &staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(trf(
            "Could not copy the build: {error}",
            &[("error", &e.to_string())],
        ));
    }
    if output.symlink_metadata().is_ok() {
        let _ = fs::remove_dir_all(&staging);
        return Err(trf(
            "{path} already exists. Move it away, or build into another folder.",
            &[("path", &output.display().to_string())],
        ));
    }
    fs::rename(&staging, output).map_err(|e| {
        let _ = fs::remove_dir_all(&staging);
        trf(
            "Could not move the build to {path}: {error}",
            &[
                ("path", &output.display().to_string()),
                ("error", &e.to_string()),
            ],
        )
    })
}

/// Reflinks are independent files but may not preserve executable permissions.
pub(super) fn copy_runtime(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let destination = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_runtime(&entry.path(), &destination)?;
        } else {
            horizon_platform::prepare::clone_or_copy(&entry.path(), &destination)?;
            fs::set_permissions(&destination, entry.metadata()?.permissions())?;
        }
    }
    Ok(())
}

/// Copies version folder `from` into `to` but for what a new build of `target` makes its own
/// ([`carried_over`]), cloned where the disk can. Also an imported build's start (`build_import`).
pub(crate) fn copy_base(
    from: &Path,
    to: &Path,
    target: Target,
    share_resources: bool,
) -> Result<(), String> {
    for entry in fs::read_dir(from).map_err(|e| e.to_string())?.flatten() {
        let name = entry.file_name();
        if !carried_over(&name, target) || (share_resources && name == ".local") {
            continue;
        }
        let to = to.join(&name);
        let copied = if entry.path().is_dir() {
            backend::copy_dir(&entry.path(), &to)
        } else {
            // A clone is a new file: horizon-ctl and horizon-server keep their permissions.
            horizon_platform::prepare::clone_or_copy(&entry.path(), &to)
                .and_then(|()| fs::set_permissions(&to, entry.metadata()?.permissions()))
        };
        copied.map_err(|e| format!("Could not copy {}: {e}", entry.path().display()))?;
        backend::installation::step("copied")?;
    }
    Ok(())
}

/// Whether a file of the version a build starts from goes into the new build. The game (the
/// target's own binary), its record, and unsupported `native-data/` artifacts are not carried
/// over. A server build is the headless engine: it keeps neither the game's own binary
/// nor any `horizon-engine` the base shipped, which would run unmodded beside its own.
pub(super) fn carried_over(name: &std::ffi::OsStr, target: Target) -> bool {
    let mut own: Vec<String> = [
        "Horizon.app",
        "native-mods.json",
        "native-data",
        // A developer version's source, which only that version is asked for.
        "developer-source.tar",
        horizon_platform::mod_package::mod_list::NATIVE_DIR,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    own.push(backend::CLIENT.to_string());
    own.push(".installed".to_string());
    own.push(backend::installation::PICKER_PENDING.to_string());
    if target == Target::Server {
        own.push("horizon-engine".to_string());
    }
    let named = |n: &str| name == std::ffi::OsStr::new(n);
    !own.iter()
        .any(|n| named(n) || named(&format!("{n}{}", std::env::consts::EXE_SUFFIX)))
}
