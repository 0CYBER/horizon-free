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
    steps.time("pre_launch", "wrapping launch command");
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
    let detail = consent_detail(&jars);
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

/// Jars the consent prompt names one by one; the rest are counted. The prompt doesn't scroll, so
/// a pack that layers a hundred jars pushed its buttons below the screen (#31623). Every file is
/// still checked against its SHA-512 whether it is listed or not.
const LISTED_JARS: usize = 8;

fn consent_detail(jars: &[JarRef]) -> String {
    let mut detail = tr("Only assets and data are used; Java code is never run. Each file is checked against the manifest's SHA-512.").to_owned();
    for jar in jars.iter().take(LISTED_JARS) {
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
    let hidden = jars.len().saturating_sub(LISTED_JARS);
    if hidden > 0 {
        detail.push_str("\n\n");
        detail.push_str(&trf("…and {count} more", &[("count", &hidden.to_string())]));
    }
    detail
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

    /// `prepare` must not emit `"Starting the game…"` because `launcher_play` emits it when
    /// actually spawning the game process (otherwise the Console shows the line twice, #29619).
    #[test]
    fn prepare_does_not_emit_starting_the_game_before_spawn() {
        let (tx, rx) = mpsc::channel();
        let mut steps = crate::play_step::Steps::new(&tx);
        let mut command = Command::new("game");
        command.arg("--help");
        let prepared = prepare(
            command,
            |_| Ok(()),
            &Launch::default(),
            &Default::default(),
            &tx,
            &mut steps,
        );
        assert!(prepared.is_ok());
        steps.end();
        let said: Vec<String> = rx
            .try_iter()
            .filter_map(|m| match m {
                Msg::PlayStep(step) => Some(step),
                _ => None,
            })
            .collect();
        assert_eq!(
            said,
            [
                tr("Applying the instance's profile…"),
                tr("Preparing Java jars…"),
            ]
        );
    }

    /// A pack layering 107 jars names eight of them and counts the other 99, so the prompt
    /// keeps a height its buttons fit under (#31623).
    #[test]
    fn the_consent_prompt_counts_the_jars_past_the_first_few() {
        let jars: Vec<JarRef> = (0..107)
            .map(|n| JarRef::new(format!("jar{n}"), "1.0".into(), "a".repeat(128)).unwrap())
            .collect();
        let detail = consent_detail(&jars);
        assert_eq!(detail.matches("SHA-512: ").count(), 8);
        assert!(detail.contains("jar7 1.0") && !detail.contains("jar8 1.0"));
        assert!(detail.ends_with("…and 99 more"));
        assert!(!consent_detail(&jars[..8]).contains("more"));
    }
}
