use super::*;

pub(super) fn share(instance: Option<String>, as_json: bool) -> Result<(), String> {
    use horizon_launcher::game_log;
    let i = match instance {
        Some(name) => instances::find(&name)?,
        None => instances::selected(),
    };
    let path = i.home.join("logs/latest.log");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let names = game_log::names(&[&i.home, &backend::game_home()]);
    let text = game_log::private(&text, dirs::home_dir().as_deref(), &names);
    let shared = game_log::share(&text)?;
    if as_json {
        json(serde_json::json!({
            "url": shared.url, "delete": format!("{}:{}", shared.id, shared.token),
        }));
    } else {
        println!("{}", shared.url);
        println!(
            "Delete it: horizon-launcher unshare-log {}:{}",
            shared.id, shared.token
        );
    }
    Ok(())
}
pub(super) fn unshare(shared: String) -> Result<(), String> {
    let (id, token) = shared
        .split_once(':')
        .ok_or("Give the \"<id>:<token>\" share-log printed.")?;
    horizon_launcher::game_log::unshare(&horizon_launcher::game_log::Shared {
        url: String::new(),
        id: id.into(),
        token: token.into(),
    })?;
    println!("Deleted the shared log {id}.");
    Ok(())
}
pub(super) fn logs(lines: usize, crash: bool, launcher: bool, as_json: bool) -> Result<(), String> {
    let (path, text) = if launcher {
        backend::read_launcher_log(lines)?
    } else {
        backend::read_logs(lines, crash)?
    };
    if as_json {
        json(serde_json::json!({ "path": path, "text": text }));
    } else {
        print!("{text}");
    }
    Ok(())
}
pub(super) fn bug_report(text: String, log: bool, as_json: bool) -> Result<(), String> {
    if let Some(note) = old_launcher_note() {
        eprintln!("{note}");
    }
    let path = horizon_launcher::bug_report::write(&text, log)?;
    if as_json {
        json(serde_json::json!({ "path": path }));
    } else {
        println!(
            "Wrote {}: read it, then attach it to your issue.",
            path.display()
        );
    }
    Ok(())
}
