//! Applying account or unsigned-developer sessions to GUI Play, on the start's thread: what the
//! window knew when Play was pressed ([`Plan`]) and the owner gate's answer make the game's
//! command, and the window hears back once, when the game can start.
use super::*;
use horizon_launcher::backend::PlayFound;

/// What Play takes from the window when it is pressed.
pub(crate) struct Plan {
    pub(crate) tag: String,
    pub(crate) instance_id: Option<String>,
    /// A pack's Play button plays that pack; Play plays the selected instance.
    pub(crate) pack: Option<std::path::PathBuf>,
    pub(crate) joining: Option<String>,
    pub(crate) quick_play: Option<(&'static str, String)>,
}

/// What turns the game's command into the instance's, on the start's thread.
pub(crate) type Profile = Box<dyn FnOnce(&mut std::process::Command) -> Result<(), String> + Send>;

/// The game's command past the gate, before the instance's profile is applied to it.
pub(crate) struct Ready {
    pub(crate) cmd: std::process::Command,
    pub(crate) launch: horizon_launcher::launch::Launch,
    pub(crate) profile: Profile,
    pub(crate) run: Option<String>,
}

/// The game's command for `plan` with the owner gate's `session`; what the window shows and
/// keeps goes in `found`. An error is what the window says instead of starting.
pub(crate) fn command(
    plan: Plan,
    session: std::result::Result<Option<account::GameSession>, account::NoOwner>,
    found: &mut PlayFound,
) -> Result<Ready, String> {
    let Plan {
        tag,
        instance_id,
        pack,
        joining,
        quick_play,
    } = plan;
    let mut cmd = backend::client_command(&tag);
    let pass = match session {
        Ok(pass) => pass,
        Err(refused) => {
            // A keyring that didn't answer isn't a missing owner (#12179).
            if refused.keyring.is_none() {
                found.owner = Some(false);
            }
            return Err(refused.in_window());
        }
    };
    if let Some(account::GameSession {
        file,
        offline,
        env,
        recheck,
    }) = pass
    {
        found.owner = Some(true);
        found.recheck = recheck;
        if let Some(file) = file {
            cmd.arg("--session-file").arg(file);
        }
        cmd.envs(env);
        // Still play, offline, and say why.
        found.notice = match offline {
            Some(e) => Some(format!("Playing offline: {e}")),
            None => account::take_unsaved(),
        };
    } else {
        horizon_launcher::developer_offline::require_capability(&tag)?;
        horizon_launcher::developer_offline::mark(&mut cmd);
        found.notice = Some(tr(horizon_launcher::developer_offline::NOTICE).into());
    }
    // Horizon-free: the window plays the name and look the player picked, as the CLI does;
    // without this the game started under its own made-up name (`Player50696`) and the default
    // skin whatever the Accounts page showed.
    apply_offline_look(&mut cmd, &Accounts::load());
    let instance = match (&pack, instance_id.as_deref()) {
        (Some(work), _) => instances::pack_for_launch(work),
        (None, Some(id)) => instances::for_launch_id(id),
        (None, None) => {
            Err(tr("This instance no longer exists. Choose another instance to play.").into())
        }
    }
    .and_then(|instance| {
        if instance.resolve_version(None)? != tag {
            return Err(tr("The instance's version changed. Press Play again.").into());
        }
        Ok(instance)
    });
    let instance = match instance {
        Ok(instance) => instance,
        Err(e) => {
            account::discard_unread_sessions();
            return Err(e);
        }
    };
    let run = Some(instance.id.clone());
    // What follows the profile's own arguments, in the same order: the player's extra
    // arguments come last, to add to the launcher's or override them.
    let mut after = std::process::Command::new("");
    if let Some(code) = joining {
        if let Err(e) = backend::join_friend(&mut after, &code) {
            found.notice = Some(e);
        }
    }
    if let Some((flag, value)) = quick_play {
        after.arg(flag).arg(value);
    }
    backend::append_game_args(&mut after);
    let after: Vec<_> = after.get_args().map(ToOwned::to_owned).collect();
    // Last, around every argument: the instance's pre-launch command, wrapper and variables.
    found.vars = instance.vars(cmd.get_program());
    let vars = found.vars.clone();
    let launch = instance.launch.clone();
    // A pack's carried mods are read whole for its profile.
    let profile = move |cmd: &mut std::process::Command| {
        match &pack {
            Some(work) => horizon_launcher::modpacks::apply_profile(cmd, work)?,
            None => instances::apply(cmd, &instance)?,
        }
        cmd.args(after);
        cmd.envs(vars.iter().map(|(k, v)| (k, v)));
        Ok(())
    };
    Ok(Ready {
        cmd,
        launch,
        profile: Box::new(profile),
        run,
    })
}

/// Horizon-free: `cmd` plays an offline name as that name and with its look — `--name` and the
/// `HORIZON_OFFLINE_SKIN*` skin and cape, what the CLI passes ([`crate::cli`]). A Microsoft
/// account plays under its own name and skin, so neither is set for it.
fn apply_offline_look(cmd: &mut std::process::Command, accounts: &Accounts) {
    if let Some(name) = accounts.name_arg() {
        cmd.arg("--name").arg(name);
    }
    cmd.envs(accounts.look_env());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refused sign-in makes no command, so the caller never prepares one: preparation is
    /// what announces the game starting, and on refusal the failed sign-in stays the last step
    /// in both the log and the window.
    #[test]
    fn a_refused_session_never_prepares_a_command() {
        let mut found = PlayFound::default();
        let plan = Plan {
            tag: "nightly-2026-11-19".into(),
            instance_id: None,
            pack: None,
            joining: None,
            quick_play: None,
        };
        let ready = command(plan, Err(Default::default()), &mut found);
        assert!(ready.is_err(), "a refused session must not start the game");
        assert_eq!(found.owner, Some(false));
    }

    /// The window started a picked offline name under the game's made-up one, as only the CLI
    /// passed `--name`: the Accounts page said "Feryaz", the server saw `Player50696`
    /// (0CYBER/horizon-free#20).
    #[test]
    fn the_window_starts_an_offline_name_as_that_name() {
        let accounts = Accounts {
            offline: vec!["Feryaz".into()],
            offline_selected: Some("Feryaz".into()),
            ..Accounts::default()
        };
        let mut cmd = std::process::Command::new("horizon-client");
        apply_offline_look(&mut cmd, &accounts);
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["--name", "Feryaz"]);
    }
}
