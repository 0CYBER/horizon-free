use super::{data_dir, PlayStepFailure, PlayStepTimer};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::atomic::AtomicBool;

/// Launcher-owned tree-lock primitives and optional Windows runtime state.
pub struct RuntimeGuard {
    _leases: Vec<crate::run_leases::Claim>,
    /// Why the command starts without its leases, for the launch log.
    pub warning: Option<String>,
    #[cfg(windows)]
    _windows: Option<crate::windows_runtime::Guard>,
}

pub fn prepare_command(cmd: Command) -> Result<(Command, RuntimeGuard), String> {
    crate::developer_offline::validate(&cmd)?;
    let mut warning = None;
    let lock_step = PlayStepTimer::start("locking the game's folders");
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut leases = match crate::run_leases::shared(&cmd) {
        Ok(leases) => {
            lock_step.done();
            leases
        }
        // Leases keep cleanup away from what a running game uses, and only Horizon's own game
        // runs from what the launcher cleans up: Java Edition starts without them (#18018).
        // A busy tree is a cleanup that ends soon, and its message says to wait for it.
        Err(error)
            if !crate::run_leases::is_horizon(&cmd)
                && !matches!(error, crate::native_cache::Error::Busy) =>
        {
            lock_step.done_with("skipped");
            warning = Some(crate::i18n::trf(
                "Starting without marking the game's folders as in use: {error}",
                &[("error", &crate::native_mods::cache_error(error))],
            ));
            Vec::new()
        }
        Err(error @ crate::native_cache::Error::Io(_)) => {
            lock_step.failed(PlayStepFailure::from_cache_error(&error));
            return Err(crate::refusals::unwritable(
                &crate::native_mods::cache_error(error),
                cmd.get_current_dir(),
                &data_dir(),
            ));
        }
        Err(error) => {
            lock_step.failed(PlayStepFailure::from_cache_error(&error));
            return Err(crate::native_mods::cache_error(error));
        }
    };
    #[cfg(windows)]
    let cmd = crate::windows_runtime::redirect(cmd);
    #[cfg(windows)]
    let guard = {
        let step = PlayStepTimer::start("setting up the game's run folder");
        match crate::windows_runtime::prepare(&cmd) {
            Ok(guard) => {
                step.done();
                guard
            }
            Err(e) => {
                step.failed(PlayStepFailure::from_io(&e));
                return Err(crate::i18n::trf(
                    "Could not run {program}: {error}",
                    &[
                        ("program", &cmd.get_program().to_string_lossy()),
                        ("error", &e.to_string()),
                    ],
                ));
            }
        }
    };
    // The staged copy is a new unit: the game can lease it only once it is registered.
    #[cfg(windows)]
    {
        let step = PlayStepTimer::start("locking the game's run copy");
        match crate::windows_runtime::leases(&cmd) {
            Ok(staged) => {
                step.done();
                leases.extend(staged);
            }
            Err(e) => {
                step.failed(PlayStepFailure::from_cache_error(&e));
                return Err(crate::native_mods::cache_error(e));
            }
        }
    }
    Ok((
        cmd,
        RuntimeGuard {
            _leases: leases,
            warning,
            #[cfg(windows)]
            _windows: guard,
        },
    ))
}

pub(super) fn spawn(
    cmd: &mut Command,
    stop: Option<&AtomicBool>,
) -> Result<(Child, Option<PathBuf>), String> {
    starting(cmd, |cmd| {
        crate::run_leases::spawn_captured(cmd, true, stop).map_err(|error| {
            crate::i18n::trf(
                "Could not complete game launch: {error}",
                &[("error", &error.to_string())],
            )
        })
    })
}

/// Writes `cmd`'s session files and `start`s it. When Windows refused to run Horizon's own game, its
/// error is led by what to do: Windows' words name no way on (#10354). A wrapper's block is its own.
pub fn starting<T>(
    cmd: &mut Command,
    start: impl FnOnce(&mut Command) -> Result<T, String>,
) -> Result<T, String> {
    // Asked first: starting it takes the record this goes by out of the command.
    let game = crate::refusals::runs_horizon_directly(cmd);
    crate::account::write_sessions(cmd)?;
    start(cmd).map_err(|error| {
        match game && crate::rust_toolchain::blocked_by_app_control(&error) {
            true => format!("{}\n\n{error}", crate::rust_toolchain::app_control_game()),
            false => error,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #10354: what to do comes first, and Windows' own error stays for a report. Only Horizon's
    /// own game is said to be blocked, and only when that is why it didn't start.
    #[test]
    fn a_game_windows_blocked_says_what_to_do() {
        let blocked = "An Application Control policy has blocked this file. (os error 4551); \
                       diagnostic log: launch-failure.log";
        // Every start takes the game's record out of the command, as `run_leases::spawn` does.
        let fail = |cmd: &mut Command, why: &str| {
            let start = |cmd: &mut Command| {
                cmd.env_remove(crate::run_leases::GAME);
                Err::<(), _>(why.to_owned())
            };
            starting(cmd, start).unwrap_err()
        };
        let game = |program: &str| {
            let mut game = Command::new(crate::backend::CLIENT);
            crate::run_leases::mark(&mut game, std::path::Path::new("versions/nightly"));
            crate::run_leases::snapshot(&mut game);
            let mut cmd = Command::new(program);
            cmd.envs(game.get_envs().filter_map(|(k, v)| Some((k, v?))));
            cmd
        };
        let said = fail(&mut game(crate::backend::CLIENT), blocked);
        // The PC's administrator is named before a protection of the whole PC is turned off.
        let admin = said.find("ask its administrator").unwrap();
        assert!(admin < said.find("turn Smart App Control off").unwrap());
        assert!(said.ends_with(blocked), "{said}");
        let missing = "The system cannot find the file specified. (os error 2)";
        assert_eq!(fail(&mut game(crate::backend::CLIENT), missing), missing);
        assert_eq!(fail(&mut game("wrapper"), blocked), blocked);
        assert_eq!(fail(&mut Command::new("java"), blocked), blocked);
    }
}
