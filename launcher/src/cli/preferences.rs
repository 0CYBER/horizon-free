use super::*;

pub(super) fn storage(clear: Option<ClearStorage>) -> Result<(), String> {
    let storage = Storage::open().map_err(native_mods::cache_error)?;
    let (row, all) = match clear {
        Some(ClearStorage::Row(row)) => (Some(row), false),
        Some(ClearStorage::All) => (None, true),
        None => (None, false),
    };
    let report = storage.report(row, all).map_err(native_mods::cache_error)?;
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    if row.is_some() || all {
        if let Some(kept) = report.rows.iter().flat_map(|row| &row.kept).next() {
            return Err(kept.reason.clone());
        }
    }
    Ok(())
}
pub(super) fn settings(
    key: Option<String>,
    value: Option<String>,
    as_json: bool,
) -> Result<(), String> {
    let settings = if let Some(key) = key {
        let value = value.ok_or("settings KEY VALUE: the value is missing")?;
        if key == "selected-version" {
            let settings = backend::Settings::load();
            instances::use_version(&value)?;
            settings
        } else {
            let settings = backend::Settings::edit(|settings| {
                set_setting(settings, &key, &value)?;
                Ok(true)
            })?;
            horizon_launcher::proxy::announce(
                settings.proxy.clone(),
                settings.custom_cert_path.clone(),
            );
            settings
        }
    } else {
        backend::Settings::load()
    };
    let all = settings_json(&settings);
    if as_json {
        json(all);
    } else {
        for (key, value) in all.as_object().into_iter().flatten() {
            println!("{key}: {value}");
        }
    }
    Ok(())
}
pub(super) fn game_args(args: Option<String>, as_json: bool) -> Result<(), String> {
    let settings = if let Some(line) = args {
        backend::Settings::edit(|settings| {
            settings.game_args = line;
            Ok(true)
        })?
    } else {
        backend::Settings::load()
    };
    let line = settings.game_args;
    if as_json {
        json(serde_json::json!({
            "game_args": line,
            "parsed": backend::split_args(&line),
        }));
    } else if line.is_empty() {
        println!("No extra game arguments.");
    } else {
        println!("Game arguments: {line}");
    }
    Ok(())
}
pub(super) fn no_ai(state: Option<String>, as_json: bool) -> Result<(), String> {
    if let Some(state) = state {
        backend::set_no_ai(state == "on")?;
    }
    let on = backend::no_ai();
    if as_json {
        json(serde_json::json!({ "no_ai": on }));
    } else if on {
        println!("No AI is on: every AI feature is hidden and off.");
    } else {
        println!("No AI is off: AI features are available.");
    }
    Ok(())
}
