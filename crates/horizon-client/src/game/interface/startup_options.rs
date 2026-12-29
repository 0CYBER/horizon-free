//! The game-owned, side-effect-free startup validation boundary.
use super::*;

impl Options {
    /// The complete game-owned command-line boundary, before leases or native hooks.
    /// A bad command line is a [`launch_api::UsageError`] (exit code 2, no crash report).
    pub(crate) fn validate(launch: LaunchArguments) -> Result<Option<Self>> {
        // Help and capability queries don't start a game and have no owner.
        let Some(mut o) =
            Self::from_launch(launch.clone()).map_err(|e| launch_api::UsageError(e.to_string()))?
        else {
            return Ok(None);
        };
        if o.agent_session.is_some() {
            validate_session_owner(&launch)?;
        }
        // Paths given on the command line stay relative to where the game was started.
        if o.game_dir.is_some() {
            o.control = o.control.map(std::path::absolute).transpose()?;
            o.resources = std::path::absolute(&o.resources)?;
            o.report = o.report.map(std::path::absolute).transpose()?;
            if let Some(convert) = &mut o.convert {
                convert.world = std::path::absolute(&convert.world)?;
            }
        }
        // Refused here, before the account's file is used up or anything loads.
        if let Some(path) = &o.control {
            horizon_client::control::check_path(path).map_err(|e| {
                launch_api::UsageError(format!("--control-socket {}: {e}", path.display()))
            })?;
        }
        Ok(Some(o))
    }
}

/// Validate the supervisor's private directory layout before opening a log, acquiring
/// a build lease or executing any mod. A bare mode flag must never use caller defaults.
fn validate_session_owner(launch: &LaunchArguments) -> Result<()> {
    use std::{env, path::Path};
    const USAGE: &str =
        "start agent sessions through horizon-ctl session or horizon-ctl mcp --isolated";
    let game = &launch.context.game_dir;
    let id = env::var("HORIZON_AGENT_SESSION_ID").map_err(|_| USAGE)?;
    let root = game.parent().ok_or(USAGE)?;
    let original = env::var_os("HORIZON_AGENT_NO_AI_HOME")
        .map(PathBuf::from)
        .ok_or(USAGE)?;
    let mut player = false;
    let mut socket = false;
    for arg in &launch.rest {
        if let Argument::Value(name, value) = arg {
            match name.as_str() {
                "--player-dir" if !player && Path::new(value) == game => player = true,
                "--control-socket"
                    if !socket
                        && Path::new(value).parent() == Some(root)
                        && Path::new(value).file_stem()
                            == Some(std::ffi::OsStr::new(&format!("hz-agent-{id}"))) =>
                {
                    socket = true
                }
                "--player-dir" | "--control-socket" => return Err(USAGE.into()),
                _ => {}
            }
        }
    }
    if !player
        || !socket
        || id.len() != 32
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
        || env::var("HORIZON_NO_AUDIO").as_deref() != Ok("1")
        || env::var("HORIZON_NO_COMMAND_PROBES").as_deref() != Ok("1")
        || env::var("HORIZON_AGENT_OWNER_STDIN").as_deref() != Ok("1")
        || game.file_name().is_none_or(|s| s != "game")
        || !root
            .file_name()
            .is_some_and(|s| s.to_string_lossy().starts_with("hz-"))
        || game != &launch.context.home
        || !original.is_absolute()
        || original == *game
        || env::var_os("HORIZON_HOME").as_deref() != Some(game.as_os_str())
        || env::current_dir()?.canonicalize()? != game.canonicalize()?
    {
        return Err(USAGE.into());
    }
    horizon_core::no_ai::check(&original)?;
    horizon_core::no_ai::check(game)?;
    Ok(())
}

#[cfg(test)]
mod agent_startup_tests {
    use super::*;

    #[test]
    fn agent_information_requests_need_no_owner_but_play_does() {
        let cwd = std::env::current_dir().unwrap();
        for flag in ["--help", "--launch-api", "--no-pause"] {
            let launch = LaunchArguments::parse(
                [
                    "--agent-session",
                    "rendered",
                    "--control-socket",
                    "test.sock",
                    flag,
                ]
                .into_iter()
                .map(String::from),
                &cwd,
                &cwd,
                None,
            )
            .unwrap();
            let result = Options::validate(launch);
            if flag == "--no-pause" {
                assert!(result.is_err());
            } else {
                assert!(matches!(result, Ok(None)), "{flag}");
            }
        }
    }
}
