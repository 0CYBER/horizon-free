//! Account and unsigned-developer policy for CLI Play.
use super::*;

/// [`client`], playing as `who` for this launch only (`play --account`).
pub fn client_as(tag: &str, who: Option<&account::Player>) -> Result<Command, String> {
    Ok(client_as_with_recheck(tag, who)?.0)
}

/// [`client_as`] with the account to recheck once the game runs (its kept ownership answer
/// started it, [`account::GameSession::recheck`]): the caller runs it only after the command
/// spawned, so a start that never happens asks nothing. Prints a renewed sign-in that wasn't kept,
/// also when the game can't start.
pub fn client_as_with_recheck(
    tag: &str,
    who: Option<&account::Player>,
) -> Result<(Command, Option<String>), String> {
    let client = client_leaving_unsaved(tag, who);
    if let Some(e) = account::take_unsaved() {
        eprintln!("{e}");
    }
    client
}

/// [`client_as_with_recheck`] for a caller that says [`account::take_unsaved`] itself.
pub fn client_leaving_unsaved(
    tag: &str,
    who: Option<&account::Player>,
) -> Result<(Command, Option<String>), String> {
    client_with_refusal(tag, who, |refused| match refused.keyring {
        Some(why) => why,
        None => hint(refused.to_string()),
    })
}

fn hint(refused: String) -> String {
    format!("{refused} {}", crate::i18n::tr(SIGN_IN_HINT))
}

/// Like [`client_leaving_unsaved`], but let a graphical caller explain a
/// failed sign-in without sending the player to the terminal.
pub fn client_with_refusal(
    tag: &str,
    who: Option<&account::Player>,
    explain: impl FnOnce(account::NoOwner) -> String,
) -> Result<(Command, Option<String>), String> {
    if let Some(error) = game_architecture_launch_error(tag) {
        return Err(error);
    }
    let sign_in_step = PlayStepTimer::start("reading the sign-in");
    let session = if crate::developer_offline::enabled(tag) && who.is_none() {
        match crate::developer_offline::require_capability(tag) {
            Ok(()) => {
                sign_in_step.done_with("offline");
                None
            }
            Err(e) => {
                sign_in_step.failed(PlayStepFailure::Unavailable);
                return Err(e);
            }
        }
    } else {
        let session = match who {
            // Horizon-free: no owner is needed to start the game.
            None => account::session_for_game(&game_home(), OFFLINE_PLAY).map_err(|refused| {
                let category = if refused.keyring.is_some() {
                    PlayStepFailure::Keyring
                } else {
                    PlayStepFailure::Account
                };
                // A keyring that didn't answer isn't a missing sign-in (#12179).
                (category, explain(refused))
            }),
            Some(who) => account::session_for_game_as(&game_home(), who)
                .map_err(|refused| (PlayStepFailure::Account, hint(refused))),
        };
        match session {
            Ok(session) => {
                sign_in_step.done();
                Some(session)
            }
            Err((category, msg)) => {
                sign_in_step.failed(category);
                return Err(msg);
            }
        }
    };
    let prepared_step = PlayStepTimer::start("checking prepared files");
    if let Err(e) = need_prepared(tag) {
        prepared_step.failed(PlayStepFailure::Unavailable);
        account::discard_unread_sessions();
        return Err(e);
    }
    prepared_step.done();
    let assets_step = PlayStepTimer::start("checking the game's assets");
    complete_assets(tag);
    assets_step.done();
    let index_step = PlayStepTimer::start("syncing the registry index");
    crate::browser::horizon::before_play(&game_home());
    index_step.done();
    let mut cmd = client_command(tag);
    let mut recheck = None;
    if let Some(session) = session {
        recheck = session.recheck;
        if let Some(file) = session.file {
            cmd.arg("--session-file").arg(file);
        }
        cmd.envs(session.env);
        if let Some(e) = session.offline {
            eprintln!("Playing offline: {e}");
        }
    } else {
        crate::developer_offline::mark(&mut cmd);
        eprintln!("{}", crate::i18n::tr(crate::developer_offline::NOTICE));
    }
    append_game_args(&mut cmd);
    Ok((cmd, recheck))
}
