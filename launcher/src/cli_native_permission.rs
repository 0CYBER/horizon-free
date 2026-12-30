use super::*;

pub(super) fn native_permission(trust: bool) -> Result<(), String> {
    if trust {
        backend::Settings::load().allow_native_mods()?;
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
    approved: &[String],
) -> Result<(), String> {
    if java {
        return Err("Native mods from GitHub are for Horizon instances.".into());
    }
    println!("{}", found.label());
    println!("Source, to read: {}", found.source_url());
    eprintln!("{}", github_mods::WARNING);
    native_permission(trust)?;
    let mods = github_mods::fetch(found, only)?;
    let chosen = github_mods::choose(&mods, only, all)?;
    let chosen: Vec<github_mods::Packed> = chosen.into_iter().cloned().collect();
    let plan = github_mods::plan_for(home, &chosen)?;
    approve_dependencies(&plan, approved)?;
    for dep in &plan.install {
        println!(
            "Also installing {} {} from the Horizon registry (required), sha256 {}.",
            dep.id, dep.version, dep.sha256
        );
    }
    for on in &plan.enable {
        println!("Turning on {} {} (required).", on.id, on.version);
    }
    let done = github_mods::install_planned(home, found, &chosen, &plan, &|_, _| {})?;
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
    // A changed graph reaches this callback only with this build's explicit flag.
    true
}

fn approve_dependencies(plan: &github_mods::Plan, approved: &[String]) -> Result<(), String> {
    // Versions come from packages. Keep copyable CLI arguments unambiguous even
    // when a version contains whitespace, a delimiter or shell punctuation.
    fn token(value: &str) -> String {
        let mut result = String::new();
        for byte in value.bytes() {
            if byte.is_ascii_alphanumeric() || b"._+-".contains(&byte) {
                result.push(char::from(byte));
            } else {
                result.push_str(&format!("%{byte:02X}"));
            }
        }
        result
    }
    let mut required: Vec<_> = plan
        .install
        .iter()
        .map(|dep| {
            format!(
                "{}@{}:{}",
                token(&dep.id),
                token(&dep.version),
                token(&dep.sha256)
            )
        })
        .chain(
            plan.enable
                .iter()
                .map(|dep| format!("{}@{}:enable", token(&dep.id), token(&dep.version))),
        )
        .collect();
    required.sort_unstable();
    let mut approved = approved.to_vec();
    approved.sort_unstable();
    if required == approved {
        return Ok(());
    }
    if required.is_empty() {
        return Err(tr(
            "No additional mods are required. Remove the --approve-dependency options.",
        )
        .to_owned());
    }
    let mut error = tr("Review the required mods and repeat with the listed --approve-dependency options. For update-github, specify one mod ID.").to_owned();
    for pin in required {
        error.push_str(&format!("\n  --approve-dependency {pin}"));
    }
    Err(error)
}

#[test]
fn github_approval_must_match_every_download_and_turn_on() {
    let mut plan = github_mods::Plan {
        install: vec![github_mods::ResolvedDep {
            id: "lib".into(),
            version: "1".into(),
            sha256: "a".repeat(64),
        }],
        enable: vec![github_mods::TurnOn {
            id: "base".into(),
            version: "2; beta".into(),
        }],
        ..Default::default()
    };
    let approved = [
        format!("lib@1:{}", "a".repeat(64)),
        "base@2%3B%20beta:enable".into(),
    ];
    let error = approve_dependencies(&plan, &[]).unwrap_err();
    for pin in &approved {
        assert!(error.contains(pin));
    }
    assert!(approve_dependencies(&plan, &approved[..1]).is_err());
    approve_dependencies(&plan, &approved).unwrap();
    plan.install[0].sha256 = "b".repeat(64);
    assert!(approve_dependencies(&plan, &approved).is_err());
    assert!(approve_dependencies(&github_mods::Plan::default(), &approved).is_err());
}
