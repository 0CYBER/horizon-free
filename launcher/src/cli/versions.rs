use super::*;

pub(super) fn installed(as_json: bool) -> Result<(), String> {
    let installed = backend::installed();
    let selected = instances::selected().resolve_version(None).ok();
    if as_json {
        json(serde_json::json!({ "installed": installed, "selected": selected }));
    } else if installed.is_empty() {
        println!("No version is installed.");
    }
    for tag in installed.iter().filter(|_| !as_json) {
        let mark = if selected.as_ref() == Some(tag) {
            "*"
        } else {
            " "
        };
        let state = if !backend::check_prepared(tag) {
            "not prepared"
        } else if backend::has_sounds(tag) {
            "prepared"
        } else {
            "prepared, no sounds (prepare again)"
        };
        let label = horizon_launcher::developer_install::label(tag).unwrap_or_else(|| tag.clone());
        println!("{mark} {label}  {state}");
    }
    Ok(())
}
pub(super) fn available(as_json: bool) -> Result<(), String> {
    let releases = backend::releases()?;
    if as_json {
        json(releases.iter().map(release_json).collect());
        return Ok(());
    }
    let installed = backend::installed();
    for r in &releases {
        let state = match (installed.contains(&r.tag), r.asset.is_some()) {
            (true, _) => tr("installed"),
            (false, true) => "",
            (false, false) if r.withdrawn => tr("This version can no longer be downloaded."),
            (false, false) => tr("No build for this platform"),
        };
        println!("{:<15} {}  {}", r.tag, r.date, state);
    }
    Ok(())
}
pub(super) fn install(tag: String, download_only: bool, as_json: bool) -> Result<(), String> {
    let label = format!("Installing {tag}");
    let mode = if download_only {
        InstallMode::DownloadOnly
    } else {
        InstallMode::Select
    };
    let tag = backend::install_tag(&tag, mode, progress(label))?;
    if !download_only {
        say_held();
    }
    if as_json {
        json(serde_json::json!({ "installed": tag, "prepared": backend::check_prepared(&tag) }));
    } else if backend::check_prepared(&tag) {
        println!("Installed {tag}. It is prepared already, from another installed version.");
    } else {
        println!("Installed {tag}. Prepare it next: horizon-launcher prepare --version {tag}");
    }
    Ok(())
}
pub(super) fn notes(tag: Option<String>, as_json: bool) -> Result<(), String> {
    let r = backend::release_notes(tag.as_deref())?;
    if as_json {
        json(serde_json::json!({ "tag": r.tag, "name": r.name, "date": r.date, "notes": r.body }));
    } else {
        let title = if r.name.is_empty() { &r.tag } else { &r.name };
        println!(
            "{title}\n{}  {}\n\n{}",
            r.tag,
            r.date,
            backend::markdown_to_text(&r.body)
        );
    }
    Ok(())
}
