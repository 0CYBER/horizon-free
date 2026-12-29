//! Several games at once: starting another instance puts the game that runs behind the new one.
//! The window follows one game (`Launcher::client`: its log, its crash and its recovery); those
//! behind keep running with their row, their play time, their post-exit command and their Stop.
use super::*;
use horizon_launcher::refusals::ExitError;
use std::time::Duration;

/// A running game that a newer one took the window from.
pub(crate) struct GameBehind {
    running: Running,
    run: (String, Instant),
    home: Option<std::path::PathBuf>,
    vars: horizon_launcher::launch::Vars,
    started: Option<std::time::SystemTime>,
    stop_pressed: bool,
}

/// How long a game that has drawn no frame yet keeps the window: until then a failed start can
/// still be repaired, and its session file may be unread.
const START_WATCHED: Duration = Duration::from_secs(30);

/// Whether the running game can go behind another one: its instance has a Home page, where its
/// Stop is, and its start is over (`drawing`: how long its first frame has been waited for).
fn makes_room(has_home: bool, drawing: Option<Duration>) -> bool {
    has_home && drawing.is_none_or(|waited| waited >= START_WATCHED)
}

/// Whether `home` is one of the folders in `running`, by whatever link each is named.
fn same_folder<'a>(
    home: &std::path::Path,
    running: impl IntoIterator<Item = &'a std::path::Path>,
) -> bool {
    let real = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_owned());
    let home = real(home);
    running.into_iter().any(|other| real(other) == home)
}

impl Launcher {
    /// Whether any game runs, in front or behind.
    pub(crate) fn game_running(&self) -> bool {
        self.client.is_some() || !self.clients_behind.is_empty()
    }

    /// The instances whose games run.
    pub(crate) fn running_instances(&self) -> Vec<&str> {
        let mut ids = frame::running_ids(self.client.is_some(), self.client_run.as_ref());
        ids.extend(self.clients_behind.iter().map(|game| game.run.0.as_str()));
        ids
    }

    /// How the running or starting games relate to instance `id`: `Idle` when it can start now,
    /// beside a game of another instance too.
    pub(crate) fn game_state_of(&self, id: Option<&str>) -> SelectedGameState<'_> {
        if let Some(game) = self
            .clients_behind
            .iter()
            .find(|g| Some(g.run.0.as_str()) == id)
        {
            return SelectedGameState::SelectedRunning { since: game.run.1 };
        }
        let state = selected_game_state(
            id,
            self.client.is_some(),
            self.client_run.as_ref(),
            self.starting_client.is_some(),
            self.starting_instance.as_deref(),
        );
        match state {
            SelectedGameState::OtherRunning { id }
                if makes_room(
                    other_game_info(&self.instances.list, id).1,
                    self.play_spawned.map(|spawned| spawned.elapsed()),
                ) =>
            {
                SelectedGameState::Idle
            }
            state => state,
        }
    }

    /// Puts the running game, if any, behind the one about to start. False when it just ended:
    /// its end is still to be read, as the game in front.
    pub(crate) fn put_game_behind(&mut self) -> bool {
        let Some(client) = &self.client else {
            return true;
        };
        if self.client_run.is_none() || !client.go_behind(&self.tx) {
            return false;
        }
        self.behind_lines += 1;
        if let (Some(running), Some(run)) = (self.client.take(), self.client_run.take()) {
            self.play_spawned = None;
            self.clients_behind.push(GameBehind {
                running,
                run,
                home: self.client_home.take(),
                vars: std::mem::take(&mut self.client_vars),
                started: self.client_started.take(),
                stop_pressed: std::mem::take(&mut self.client_stop_pressed),
            });
        }
        true
    }

    /// Whether a running game plays in `home`, through another instance linked to the same folder:
    /// two would write the same saves.
    pub(crate) fn plays_in(&self, home: &std::path::Path) -> bool {
        let running = (self
            .client
            .is_some()
            .then_some(self.client_home.as_deref())
            .flatten())
        .into_iter()
        .chain(self.clients_behind.iter().filter_map(|g| g.home.as_deref()));
        same_folder(home, running)
    }

    /// Lets go of the session files of a start that failed or a game that ended. A game behind may
    /// not have read its own yet; those go when no game would take them any more.
    pub(crate) fn discard_unread_sessions(&self) {
        if self.clients_behind.is_empty() {
            account::discard_unread_sessions();
        }
    }

    /// Home's Stop: the selected instance's game, in front or behind.
    pub(crate) fn stop_selected(&mut self) {
        let id = self.selected_instance().map(|i| i.id.clone());
        match (self.clients_behind.iter_mut()).find(|g| Some(&g.run.0) == id.as_ref()) {
            Some(game) => {
                game.stop_pressed = true;
                game.running.kill();
            }
            None => self.stop_client(),
        }
    }

    /// A game behind ended: its play time and its post-exit command, and why if it crashed.
    pub(crate) fn game_behind_ended(
        &mut self,
        game: u32,
        error: Option<ExitError>,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self
            .clients_behind
            .iter()
            .position(|g| g.running.id() == game)
        else {
            return;
        };
        let game = self.clients_behind.remove(at);
        horizon_launcher::launcher_log::outcome("Game exit", error.is_none() || game.stop_pressed);
        self.run_ended(Some(game.run), &game.vars);
        if self.client.is_none() && self.starting_client.is_none() {
            self.come_back(cx);
            // A game in front, or starting, may not have read its own yet; its end sees to them.
            self.discard_unread_sessions();
        }
        self.update_registry_after_exit();
        let home = game.home.unwrap_or_else(backend::game_home);
        let report = (game.started).and_then(|since| backend::crash_report_since(&home, since));
        // The game in front keeps the notice of its own crash.
        if game.stop_pressed || (error.is_none() && report.is_none()) || self.crash.is_some() {
            return;
        }
        let summary = report
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| backend::crash_summary(&text))
            .or_else(|| {
                let code = game.running.exit_code();
                (error.as_ref())
                    .map(|e| horizon_launcher::refusals::crash_text(e, code, std::iter::empty()))
            })
            .unwrap_or_default();
        self.crash = Some(Crash {
            recovery: None,
            home,
            report,
            summary,
            copied: false,
            leases_refused: false,
            prepare: None,
        });
    }

    /// What every game's end changes: the lists it saved to, its instance's play time, and the
    /// post-exit command it runs.
    pub(crate) fn run_ended(
        &mut self,
        run: Option<(String, Instant)>,
        vars: &horizon_launcher::launch::Vars,
    ) {
        // The game saved: last played, sizes and pictures changed.
        self.worlds.stale();
        self.multiplayer.stale();
        self.screenshots.stale();
        self.game_packs.stale();
        let Some((id, started)) = run else { return };
        if let Err(e) = instances::record_play(&id, started.elapsed()) {
            eprintln!("Play time not saved: {e}");
        }
        if let Some(i) = instances::list().into_iter().find(|i| i.id == id) {
            horizon_launcher::launch::run_after_exit(&i.launch, &i.home, vars);
        }
        self.reload_instances();
    }

    /// The registry update a start stopped, once no game reads the mods folders or is about to.
    pub(crate) fn update_registry_after_exit(&mut self) {
        if !self.game_running()
            && self.starting_client.is_none()
            && std::mem::take(&mut self.registry_after_exit)
        {
            self.mods_auto_update();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_goes_behind_once_its_start_is_over_and_its_stop_is_reachable() {
        assert!(makes_room(true, None), "it draws");
        assert!(!makes_room(true, Some(Duration::from_secs(5))), "starting");
        assert!(
            makes_room(true, Some(Duration::from_secs(90))),
            "never said it draws"
        );
        assert!(
            !makes_room(false, None),
            "a modpack's Stop is only on the button"
        );
    }

    #[cfg(unix)]
    #[test]
    fn two_links_to_one_folder_are_one_game_folder() {
        let dir = tempfile::tempdir().unwrap();
        let [world, other, link] = ["world", "other", "link"].map(|name| dir.path().join(name));
        std::fs::create_dir(&world).unwrap();
        std::fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&world, &link).unwrap();
        assert!(same_folder(&link, [world.as_path()]));
        assert!(!same_folder(&other, [world.as_path()]));
    }
}
