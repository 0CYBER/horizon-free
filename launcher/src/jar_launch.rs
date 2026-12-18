//! The GUI bridge: preparation off the UI thread, one consent for the complete missing set.
use gpui::{AnyWindowHandle, AppContext, Context, PromptLevel};
use horizon_launcher::{
    backend::Msg,
    i18n::{tr, trf},
    jars::{self, Permission},
    launch::{self, Launch},
};
use horizon_platform::mod_package::manifest::JarRef;
use std::{
    process::Command,
    sync::mpsc::{self, Sender},
};

/// The game's command made the instance's and launch-ready, on Play's start thread: `profile`
/// turns the command into the instance's first (a modpack's carried mods are read whole for it,
/// tens of thousands of files in a large pack, #18074), then the Java jars, then the pre-launch
/// wrapper, each step said and timed.
pub(crate) fn prepare(
    mut command: Command,
    profile: impl FnOnce(&mut Command) -> Result<(), String>,
    launch: &Launch,
    stop: &std::sync::atomic::AtomicBool,
    tx: &Sender<Msg>,
    steps: &mut crate::play_step::Steps<'_>,
) -> Result<Command, String> {
    // Main's per-step stderr timers (#23001) ride on `steps` now: a failed sub-step fails its
    // timer (category only) instead of logging a done line when the start ends.
    steps.say(
        "profile",
        "applying the instance's profile",
        tr("Applying the instance's profile…").into(),
    );
    if let Err(error) = profile(&mut command) {
        steps.fail(horizon_launcher::backend::PlayStepFailure::Failed);
        return Err(error);
    }
    steps.say(
        "jars",
        "preparing Java jars",
        tr("Preparing Java jars…").into(),
    );
    let jars = with_consent(tx, |permission| {
        jars::prepare_launch(&mut command, launch, permission)
    })
    .map_err(|error| error.to_string());
    if let Err(error) = jars {
        steps.fail(horizon_launcher::backend::PlayStepFailure::Failed);
        return Err(error);
    }
    steps.say(
        "pre_launch",
        "starting the game",
        tr("Starting the game…").into(),
    );
    match launch::wrap_stoppable(command, launch, stop) {
        Ok(cmd) => Ok(cmd),
        Err(error) => {
            steps.fail(horizon_launcher::backend::PlayStepFailure::Failed);
            Err(error)
        }
    }
}

/// Used only from background jobs: the UI owns the one complete-set prompt.
pub fn with_consent<T>(tx: &Sender<Msg>, prepare: impl FnOnce(Permission<'_>) -> T) -> T {
    let ask = |missing: &[&JarRef]| {
        let (reply, answer) = mpsc::channel();
        let jars = missing.iter().map(|jar| (*jar).clone()).collect();
        crate::play_step::send_now(tx, Msg::JarConsent { jars, reply })
            && answer.recv().unwrap_or(false)
    };
    prepare(Permission::Ask(&ask))
}

pub fn consent(
    window: AnyWindowHandle,
    jars: Vec<JarRef>,
    reply: Sender<bool>,
    cx: &mut Context<crate::Launcher>,
) {
    let message = trf(
        "Download {count} original Java jars from Modrinth?",
        &[("count", &jars.len().to_string())],
    );
    let mut detail = tr("Only assets and data are used; Java code is never run. Each file is checked against the manifest's SHA-512.").to_owned();
    for jar in jars {
        detail.push_str("\n\n");
        detail.push_str(&trf(
            "{id} {version}\nSHA-512: {hash}",
            &[
                ("id", jar.id()),
                ("version", jar.version()),
                ("hash", jar.sha512()),
            ],
        ));
    }
    match cx.update_window(window, |_, window, cx| {
        window.prompt(
            PromptLevel::Warning,
            &message,
            Some(&detail),
            &[tr("Cancel"), tr("Download jars")],
            cx,
        )
    }) {
        Ok(answer) => cx
            .spawn(async move |_, _| {
                let _ = reply.send(matches!(answer.await, Ok(1)));
            })
            .detach(),
        Err(_) => {
            let _ = reply.send(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The profile comes first and its error ends the start like any other, as the message the
    /// window shows, before any jar is looked at.
    #[test]
    fn a_profile_error_ends_the_start_before_the_jars() {
        let (tx, rx) = mpsc::channel();
        let profile = |_: &mut Command| -> Result<(), String> { Err("port the pack first".into()) };
        let mut steps = crate::play_step::Steps::new(&tx);
        let prepared = prepare(
            Command::new("game"),
            profile,
            &Launch::default(),
            &Default::default(),
            &tx,
            &mut steps,
        );
        assert_eq!(prepared.unwrap_err(), "port the pack first");
        let said: Vec<String> = rx
            .try_iter()
            .filter_map(|m| match m {
                Msg::PlayStep(step) => Some(step),
                _ => None,
            })
            .collect();
        assert_eq!(said, [tr("Applying the instance's profile…")]);
    }
}
