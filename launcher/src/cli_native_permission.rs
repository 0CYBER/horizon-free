use super::*;

pub(super) fn native_permission(trust: bool) -> Result<(), String> {
    if trust {
        backend::Settings::load().allow_native_mods()?;
        // This invocation's explicit trust, bound to the mods it builds as they stand.
        native_mods::trust_native_code();
    }
    native_mods::require_consent().map_err(String::from)
}

pub(super) fn github_native(
    home: &Path,
    java: bool,
    found: &github_mods::Resolved,
    only: Option<&str>,
    all: bool,
    trust: bool,
) -> Result<(), String> {
    if java {
        return Err("Native mods from GitHub are for Horizon instances.".into());
    }
    println!("{}", found.label());
    println!("Source, to read: {}", found.source_url());
    eprintln!("{}", github_mods::WARNING);
    native_permission(trust)?;
    let mods = github_mods::fetch(found)?;
    let done = github_mods::choose(&mods, only, all).and_then(|chosen| {
        let chosen: Vec<github_mods::Packed> = chosen.into_iter().cloned().collect();
        let plan = github_mods::plan_for(home, &chosen)?;
        for dep in &plan.install {
            println!(
                "Also installing {} {} from the Horizon registry (required), sha256 {}.",
                dep.id, dep.version, dep.sha256
            );
        }
        for on in &plan.enable {
            println!("Turning on {} {} (required).", on.id, on.version);
        }
        let installed = github_mods::install_planned(home, found, &chosen, &plan, &|_, _| {})?;
        Ok((installed, plan))
    });
    github_mods::discard(found);
    let (done, _plan) = done?;
    for o in done {
        println!(
            "Installed {} {} from GitHub ({}), sha256 {}.",
            o.id,
            o.version,
            o.label(),
            o.sha256
        );
    }
    println!("Build it next: horizon-launcher native-build --trust-native-code");
    Ok(())
}

pub(super) fn registry_consent(inventory: &native_mods::RegistryInventory) -> bool {
    eprintln!("{}\n{}", inventory.label(), inventory.detail());
    // The headless native route has already required explicit native-code permission.
    true
}
