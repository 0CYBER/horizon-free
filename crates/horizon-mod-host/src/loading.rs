//! Installed native and wasm code loading.
use mod_api::__private::game::Fields;
use std::path::Path;
use std::sync::Mutex;

/// A built-in mod compiled directly into the game executable.
#[derive(Clone, Copy)]
pub struct BuiltinMod {
    pub built: mod_api::__private::native::BuiltMod,
    pub manifest_toml: &'static str,
    pub entry: fn() -> mod_api::ModEntry,
    pub legacy_preferences: fn(&str, &mut dyn FnMut(&str, bool), &mut dyn FnMut(&str, String)),
}

static BUILTINS: Mutex<Vec<BuiltinMod>> = Mutex::new(Vec::new());

/// Register a built-in mod before `main_with` starts the game.
pub fn register_builtin(builtin: BuiltinMod) {
    let mut guard = BUILTINS.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.iter().any(|b| b.built.id == builtin.built.id) {
        guard.push(builtin);
    }
}

/// Import only on the first opt-in. Write the switch last so a failed import
/// can be retried without overwriting already stored settings or bindings.
fn carry_legacy_builtin_opt_ins(
    game_dir: &Path,
    player_dir: &Path,
    manifests: &[&horizon_mod_package::Manifest],
    builtins: &[BuiltinMod],
) -> std::io::Result<()> {
    use horizon_mod_package::mod_list::{DIR, FILE, ModList};
    let mut list = ModList::load(game_dir);
    let mut changed = false;
    for manifest in manifests {
        let id = &manifest.id;
        if !manifest.builtin
            || manifest.default_enabled
            || list.enabled.contains(id)
            || list.disabled.contains(id)
        {
            continue;
        }
        for entry in &manifest.legacy_enabled_from {
            let text = match std::fs::read_to_string(player_dir.join(&entry.file)) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let enabled = text.lines().rev().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                (key.trim() == entry.key)
                    .then(|| value.trim().parse::<bool>().ok())
                    .flatten()
            });
            if enabled != Some(true) {
                continue;
            }
            if let Some(builtin) = builtins.iter().find(|b| b.built.id == id) {
                let dir = game_dir.join(DIR).join(".horizon-mod-data").join(id);
                std::fs::create_dir_all(&dir)?;
                let mut settings = Vec::new();
                (builtin.legacy_preferences)(
                    &text,
                    &mut |key, value| settings.push((dir.join(key), value)),
                    &mut |key, value| {
                        list.keys
                            .entry(id.clone())
                            .or_default()
                            .entry(key.to_owned())
                            .or_insert(value);
                    },
                );
                for (path, value) in settings {
                    if !path.try_exists()? {
                        std::fs::write(path, value.to_string())?;
                    }
                }
            }
            list.enabled.insert(id.clone());
            changed = true;
            break;
        }
    }
    if changed {
        let temp = game_dir.join(format!("{FILE}.{}.tmp", std::process::id()));
        std::fs::write(&temp, list.serialize())?;
        std::fs::rename(temp, game_dir.join(FILE))?;
    }
    Ok(())
}

/// Load installed native and wasm code, register its dependency-ordered entries,
/// and start the engine. Keep the validated startup lease alive for the whole run.
pub fn main_with(
    mods: Vec<mod_api::ModEntry>,
    // Always empty: the injection points were removed (#19576).
    _slots: &[crate::SlotListener],
    built: &'static [mod_api::__private::native::BuiltMod],
    startup: horizon_client::entry::Startup,
) {
    // OptiFine's and Polytone's pack formats (platform, docs/layers.md), before any pack loads:
    // every client entry point (the game, native mod executables, hot-paths and dimension games)
    // starts through here.
    horizon_pack_formats::install();
    horizon_chunk_native::install();
    install_native_profile_spans();
    // Platform instrumentation must precede registration and the first mod guard.
    if let Err(error) = mod_api::__private::initialize() {
        eprintln!("Horizon: refusing startup because mod instrumentation is unavailable: {error}");
        std::process::exit(1);
    }
    if let Err(error) = horizon_engine_slots::install_platform(horizon_engine_slots::Platform {
        install_packages: mod_api::__private::install_packages,
        install_registration_data: mod_api::__private::install_registration_data,
        install_parts: mod_api::__private::install_parts,
        profiler_is_enabled: mod_api::__private::profiler::is_enabled,
        profiler_start: mod_api::__private::profiler::start,
        profiler_stop: mod_api::__private::profiler::stop,
        profiler_summary: mod_api::__private::profiler::summary,
        profiler_firefox_profile: mod_api::__private::profiler::firefox_profile,
        profiler_rotate: mod_api::__private::profiler::rotate,
        profiler_trace_set: mod_api::__private::profiler::trace_set,
        profiler_trace_take: mod_api::__private::profiler::trace_take,
        profiler_set_turn: mod_api::__private::profiler::set_turn,
    }) {
        eprintln!("Horizon: {error}");
        std::process::exit(1);
    }
    let exe = std::env::current_exe();
    let native: Result<_, Box<dyn std::error::Error + Send + Sync>> = exe
        .as_ref()
        .map_err(|e| e.to_string().into())
        .and_then(|exe| {
            horizon_mod_package::runtime::Runtime::load(exe, built).map_err(Into::into)
        });
    let mut native = match native {
        Ok(native) => native,
        Err(error) => {
            eprintln!("Horizon: {error}");
            std::process::exit(1);
        }
    };
    let mut mods = mods;
    let builtins: Vec<BuiltinMod> = BUILTINS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for builtin in &builtins {
        match horizon_mod_package::Manifest::parse(builtin.manifest_toml) {
            Ok(manifest) => {
                if !mods.iter().any(|entry| entry.fields().id == manifest.id) {
                    native.push_builtin(builtin.built, manifest);
                    mods.push((builtin.entry)());
                }
            }
            Err(error) => {
                eprintln!(
                    "Horizon: built-in mod {} manifest invalid: {error}",
                    builtin.built.id
                );
                std::process::exit(1);
            }
        }
    }
    mod_render::render::install();
    horizon_antidupe::install();
    // The chat filter's word list, before the engine seals its lists: every executable that
    // starts the game goes through here, the game binary and the SDK ones alike.
    horizon_chat_filter::install();
    crate::mods_button::register();
    horizon_client::entry::start(
        native,
        |native, launch| {
            let builtin_manifests: Vec<_> = native
                .packages()
                .iter()
                .map(|p| &p.manifest)
                .filter(|m| m.builtin)
                .collect();
            if let Err(error) = carry_legacy_builtin_opt_ins(
                &launch.context.game_dir,
                &horizon_client::logging::player_dir(),
                &builtin_manifests,
                &builtins,
            ) {
                eprintln!("Horizon: cannot migrate built-in mod preferences: {error}");
                std::process::exit(1);
            }
            let (mut wasm, packages) =
                horizon_mod_wasm::load_installed(launch, &horizon_client::logging::player_dir());
            let mut mods = mods;
            mods.extend(std::mem::take(&mut wasm.mods));
            // One installed dispatch order for both targets; ties retain bundle order.
            let code_manifests: Vec<_> = native
                .packages()
                .iter()
                .map(|p| &p.manifest)
                .chain(wasm.manifests.iter())
                .filter(|m| mods.iter().any(|entry| entry.fields().id == m.id))
                .collect();
            assert_eq!(
                code_manifests.len(),
                mods.len(),
                "loaded code has checked manifests"
            );
            let side = launch.installation_side();
            let declared: Vec<_> = code_manifests
                .iter()
                .map(|m| horizon_mod_package::dependencies::from_manifest(&m.dependencies, side))
                .collect();
            let inputs: Vec<_> = code_manifests
                .iter()
                .zip(&declared)
                .map(|(m, dependencies)| horizon_mod_package::dependencies::Mod {
                    id: &m.id,
                    version: &m.version,
                    has_api: true,
                    code: true,
                    dependencies,
                })
                .collect();
            let code_ids: std::collections::HashSet<_> =
                mods.iter().map(|entry| entry.fields().id).collect();
            let settings = horizon_mod_package::mod_list::ModList::load(&launch.context.game_dir);
            let content: Vec<_> = horizon_mod_package::selection::content_packages_with_snapshot(
                &launch.context.game_dir,
                &settings.enabled,
                &launch.context.dev_mods,
                Some(&packages),
            )
            .collect();
            let manifests: Vec<_> = code_manifests
                .iter()
                .copied()
                .chain(
                    content
                        .iter()
                        .filter(|source| {
                            let manifest = &source.package.manifest;
                            let code = manifest.native.is_some() || manifest.wasm.is_some();
                            !code || !code_ids.contains(manifest.id.as_str())
                        })
                        .map(|source| &source.package.manifest),
                )
                .collect();
            let order = horizon_mod_package::dependencies::Overrides::read(
                &launch
                    .context
                    .game_dir
                    .join(horizon_mod_package::mod_list::DIR),
            )
            .and_then(|overrides| {
                let resolution = horizon_mod_package::dependencies::resolve_manifests(
                    &manifests, side, &overrides,
                )
                .map_err(|error| error.to_string())?;
                horizon_mod_package::dependencies::resolve_links(&inputs)
                    .map_err(|error| format!("code link requirements refused: {error}"))?;
                Ok(resolution)
            })
            .unwrap_or_else(|error| {
                eprintln!("Horizon: mod load refused: {error}");
                horizon_client::logging::flush();
                std::process::exit(1);
            });
            for warning in &order.warnings {
                log::warn!("Horizon: {warning}");
            }
            // What every level.dat this game saves records (`fml.LoadingModList`).
            horizon_client::save::level_mods::set_loaded(Some(
                order
                    .order
                    .iter()
                    .filter(|&&i| code_ids.contains(manifests[i].id.as_str()))
                    .map(|&i| horizon_client::save::level_mods::ModRecord {
                        id: manifests[i].id.clone(),
                        version: manifests[i].version.clone(),
                    })
                    .collect(),
            ));
            let mut entries: std::collections::BTreeMap<_, _> = mods
                .into_iter()
                .map(|entry| (entry.fields().id, entry))
                .collect();
            let mods: Vec<_> = order
                .order
                .into_iter()
                .filter(|&i| code_ids.contains(manifests[i].id.as_str()))
                .map(|i| entries.remove(manifests[i].id.as_str()).unwrap())
                .collect();
            mod_api::__private::install(mods.into());
            (packages, wasm)
        },
        horizon_client::entry::CodeRuntime {
            initialize: horizon_mod_wasm::initialize,
            refusal: |id| {
                horizon_mod_wasm::refusal(id).map(|reason| {
                use horizon_client::text::Text;
                match reason {
                    horizon_mod_wasm::Refusal::CompileTimeout { member, budget } => {
                        let source = match budget.threads {
                            Some(threads) => Text::translate_with_fallback("horizon.wasm.compile_default", "default for %s threads", &[Text::literal(threads.to_string())]),
                            None => Text::translate_with_fallback("horizon.wasm.compile_setting", "setting %s", &[Text::literal(horizon_mod_wasm::compile_budget::SETTING)]),
                        };
                        Text::translate_with_fallback("horizon.wasm.compile_timeout", "%s: compilation exceeded %s seconds (%s). Increase %s to allow more compile time.", &[
                            Text::literal(member),
                            Text::literal(budget.limit.as_secs_f64().to_string()),
                            source,
                            Text::literal(horizon_mod_wasm::compile_budget::SETTING),
                        ]).plain()
                    }
                    horizon_mod_wasm::Refusal::CompileSetting(error) => {
                        use horizon_mod_wasm::compile_budget::{SETTING, SettingError};
                        match error {
                            SettingError::InvalidValue(value) => Text::translate_with_fallback(
                                "horizon.wasm.compile_setting_invalid",
                                "Invalid %s=%s: expected positive finite seconds.",
                                &[Text::literal(SETTING), Text::literal(format!("{value:?}"))],
                            ).plain(),
                            SettingError::File { path, why } => Text::translate_with_fallback(
                                "horizon.wasm.compile_setting_file",
                                "Cannot read %s from %s: %s",
                                &[Text::literal(SETTING), Text::literal(path.display().to_string()), Text::literal(why)],
                            ).plain(),
                        }
                    }
                    horizon_mod_wasm::Refusal::CompileUnavailable { member, budget, why } => {
                        Text::translate_with_fallback(
                            "horizon.wasm.compile_unavailable",
                            "%s: cannot enforce the %s second compilation budget: %s. Restore a private writable .horizon-cache/wasm directory and a working compiler executable.",
                            &[Text::literal(member), Text::literal(budget.limit.as_secs_f64().to_string()), Text::literal(why)],
                        ).plain()
                    }
                    other => other.to_string(),
                }
            })
            },
            startup_refused: |id| {
                horizon_mod_wasm::refused()
                    .iter()
                    .any(|(owner, _)| owner == id)
            },
        },
        startup,
    );
}

/// A mod's profiler scope is the game's span, boxed only while something would see it: with
/// spans off and no sampler it costs one check and no allocation.
fn install_native_profile_spans() {
    mod_api::__private::install_profile_spans(|name| {
        use horizon_client::spans;
        spans::observed().then(|| Box::new(spans::guard(name)) as Box<dyn std::any::Any>)
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_mod_scope_reaches_the_game_profiler() {
        use horizon_client::spans;
        super::install_native_profile_spans();
        spans::record_here(true);
        {
            let _outer = spans::guard("outer");
            let _inner = mod_api::profiling::guard("mod_tick_section");
            assert!(spans::take_raw().is_empty());
        }
        let recorded = spans::take_raw();
        spans::record_here(false);
        assert_eq!(recorded.len(), 2);
        assert_eq!(
            (recorded[0].name, recorded[0].depth),
            ("mod_tick_section", 1)
        );
        assert_eq!((recorded[1].name, recorded[1].depth), ("outer", 0));
    }

    #[test]
    fn carry_legacy_builtin_opt_ins_respects_fresh_install_explicit_disable_and_persists_once() {
        let manifest = horizon_mod_package::Manifest::parse(
            "id = 'horizon_inventory'\nname = 'Horizon Inventory'\nversion = '0.1.0'\napi = '0.2'\nside = 'client'\ncapabilities = ['registries']\nbuiltin = true\ndefault_enabled = false\nlegacy_enabled_from = [{ file = 'horizon-extras.txt', key = 'mouseTweaks' }, { file = 'horizon-extras.txt', key = 'sort' }]\n",
        )
        .unwrap();
        let manifests = [&manifest];

        // 1. Fresh install: no extras file -> stays off, no horizon-mods.txt created.
        let fresh =
            std::env::temp_dir().join(format!("horizon-mod-host-fresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&fresh);
        std::fs::create_dir_all(&fresh).unwrap();
        super::carry_legacy_builtin_opt_ins(&fresh, &fresh, &manifests, &[]).unwrap();
        assert!(!fresh.join(horizon_mod_package::mod_list::FILE).exists());
        let _ = std::fs::remove_dir_all(&fresh);

        // 2. Legacy opt-in present -> persists mod.horizon_inventory:true once.
        let legacy =
            std::env::temp_dir().join(format!("horizon-mod-host-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&legacy);
        let player = legacy.join("player");
        std::fs::create_dir_all(&player).unwrap();
        std::fs::write(
            player.join("horizon-extras.txt"),
            "sort:true\nsort:false\nsort:invalid\n",
        )
        .unwrap();
        super::carry_legacy_builtin_opt_ins(&legacy, &player, &manifests, &[]).unwrap();
        assert!(!legacy.join(horizon_mod_package::mod_list::FILE).exists());
        std::fs::write(
            player.join("horizon-extras.txt"),
            "mouseTweaks:true\nsort:false\n",
        )
        .unwrap();
        super::carry_legacy_builtin_opt_ins(&legacy, &player, &manifests, &[]).unwrap();
        let list = horizon_mod_package::mod_list::ModList::load(&legacy);
        assert!(list.enabled.contains("horizon_inventory"));
        assert!(!list.disabled.contains("horizon_inventory"));

        // 3. Explicit disable in horizon-mods.txt is respected even if legacy file still says true.
        std::fs::write(
            legacy.join(horizon_mod_package::mod_list::FILE),
            "mod.horizon_inventory:false\n",
        )
        .unwrap();
        super::carry_legacy_builtin_opt_ins(&legacy, &player, &manifests, &[]).unwrap();
        let list = horizon_mod_package::mod_list::ModList::load(&legacy);
        assert!(!list.enabled.contains("horizon_inventory"));
        assert!(list.disabled.contains("horizon_inventory"));
        let _ = std::fs::remove_dir_all(&legacy);
    }
}
