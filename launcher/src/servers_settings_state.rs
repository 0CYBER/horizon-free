//! Hosting settings state: tracks queued, in-flight, and recently saved values separately from
//! disk `config`, preserves per-key save errors across unrelated successes and reloads, and guards
//! `restart_needed` against stale status polls.
use super::*;
use std::collections::BTreeMap;

/// A setting value saved recently, kept over stale `Details` reads until a fresh post-batch
/// `Details` read confirms it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SavedSetting {
    pub(super) value: String,
    pub(super) saved_at: u64,
}

/// A setting whose save failed, kept until that key succeeds or a fresh `Details` read shows the
/// attempted value on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FailedSetting {
    pub(super) attempted: String,
    pub(super) error: String,
    pub(super) failed_at: u64,
}

/// One in-flight `horizon-server config set` batch, tagged with its id and target server folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ApplyBatch {
    pub(super) id: u64,
    pub(super) dir: PathBuf,
    pub(super) changes: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ApplyFollowup {
    None,
    ApplyNext,
    ReloadDetails,
}

fn config_value_str(config: &Value, full_key: &str) -> Option<String> {
    let (section, key) = full_key.split_once('.')?;
    let value = config.get(section)?.get(key)?;
    match value {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// Async bookkeeping for hosting settings saves, `Details` reloads, and status polls.
#[derive(Default)]
pub(super) struct SettingsSync {
    pub(super) details_seq: u64,
    pub(super) details_applied_seq: u64,
    pub(super) applying_batch: Option<ApplyBatch>,
    pub(super) apply_seq: u64,
    pub(super) recent_settings: BTreeMap<String, SavedSetting>,
    pub(super) failed_settings: BTreeMap<String, FailedSetting>,
    pub(super) problem_from_settings: bool,
    pub(super) poll_seq: u64,
    /// Only the outstanding rule query may change the displayed switch.
    pvp_poll: Option<u64>,
    pub(super) restart_needed_seq: u64,
}

impl Servers {
    pub(super) fn applying(&self) -> bool {
        self.sync.applying_batch.is_some()
    }

    pub(super) fn clear_problem(&mut self) {
        self.problem = None;
        self.sync.problem_from_settings = false;
        self.sync.failed_settings.clear();
    }

    pub(super) fn set_problem(&mut self, problem: Problem) {
        self.problem = Some(problem);
        self.sync.problem_from_settings = false;
    }

    pub(super) fn setting_error(&self, key: &str) -> Option<&str> {
        self.sync.failed_settings.get(key).map(|f| f.error.as_str())
    }

    pub(super) fn sync_settings_problem(&mut self) {
        if !self.sync.problem_from_settings {
            return;
        }
        if self.sync.failed_settings.is_empty() {
            self.problem = None;
            self.sync.problem_from_settings = false;
        } else if let Some(first) = self.sync.failed_settings.values().next() {
            if self.problem.as_ref().is_none_or(|p| {
                !self
                    .sync
                    .failed_settings
                    .values()
                    .any(|f| f.error == p.message)
            }) {
                self.problem = Some(Problem::plain(first.error.clone()));
            }
        }
    }

    /// A setting as shown: queued, currently applying, or recently saved over what server.toml
    /// holds.
    pub(super) fn shown(&self, section: &str, key: &str) -> String {
        let full = format!("{section}.{key}");
        if let Some((_, v)) = self.queued.iter().rev().find(|(k, _)| *k == full) {
            return v.clone();
        }
        if let Some(batch) = &self.sync.applying_batch {
            if let Some((_, v)) = batch.changes.iter().rev().find(|(k, _)| *k == full) {
                return v.clone();
            }
        }
        if let Some(saved) = self.sync.recent_settings.get(&full) {
            return saved.value.clone();
        }
        match self.setting(section, key) {
            Some(Value::String(s)) => s.clone(),
            None => String::new(),
            Some(v) => v.to_string(),
        }
    }

    pub(super) fn shown_bool(&self, section: &str, key: &str) -> Option<bool> {
        match self.shown(section, key).as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    pub(super) fn shown_u64(&self, section: &str, key: &str) -> Option<u64> {
        self.shown(section, key).parse().ok()
    }

    pub(super) fn queue_setting(&mut self, key: &str, value: String) {
        self.queued.retain(|(k, _)| k != key);
        self.queued.push((key.to_string(), value));
        self.note = None;
    }

    pub(super) fn take_apply_batch(&mut self) -> Option<ApplyBatch> {
        if self.sync.applying_batch.is_some() {
            return None;
        }
        let dir = self.open.clone()?;
        let changes = std::mem::take(&mut self.queued);
        if changes.is_empty() {
            return None;
        }
        self.sync.apply_seq += 1;
        let batch = ApplyBatch {
            id: self.sync.apply_seq,
            dir,
            changes,
        };
        self.sync.applying_batch = Some(batch.clone());
        Some(batch)
    }

    pub(super) fn begin_details_load(&mut self) -> Option<(PathBuf, u64)> {
        let dir = self.open.clone()?;
        self.sync.details_seq += 1;
        Some((dir, self.sync.details_seq))
    }

    pub(super) fn begin_poll(&mut self) -> u64 {
        self.sync.poll_seq += 1;
        self.sync.poll_seq
    }

    pub(super) fn on_applied(
        &mut self,
        dir: &Path,
        batch_id: u64,
        result: Result<Applied, Problem>,
    ) -> ApplyFollowup {
        let Some(active) = self.sync.applying_batch.as_ref() else {
            return ApplyFollowup::None;
        };
        if active.id != batch_id || active.dir != dir {
            return ApplyFollowup::None;
        }
        let batch = self.sync.applying_batch.take().unwrap();
        self.sync.details_seq += 1;
        let seq = self.sync.details_seq;
        match result {
            Ok(applied) => {
                for (key, value) in batch.changes {
                    self.sync.recent_settings.insert(
                        key.clone(),
                        SavedSetting {
                            value,
                            saved_at: seq,
                        },
                    );
                    self.sync.failed_settings.remove(&key);
                }
                if applied.running {
                    for key in &applied.applied {
                        self.restart_needed.remove(key);
                    }
                    if !applied.restart.is_empty() {
                        self.restart_needed.extend(applied.restart);
                        self.sync.restart_needed_seq = self.sync.poll_seq;
                    }
                } else {
                    self.restart_needed.clear();
                }
                self.sync_settings_problem();
            }
            Err(problem) => {
                for (key, value) in batch.changes {
                    self.sync.failed_settings.insert(
                        key,
                        FailedSetting {
                            attempted: value,
                            error: problem.message.clone(),
                            failed_at: seq,
                        },
                    );
                }
                self.problem = Some(problem);
                self.sync.problem_from_settings = true;
            }
        }
        if self.queued.is_empty() {
            ApplyFollowup::ReloadDetails
        } else {
            ApplyFollowup::ApplyNext
        }
    }

    pub(super) fn on_details(
        &mut self,
        dir: &Path,
        seq: u64,
        config: Option<Value>,
        backups: Vec<Backup>,
        service: bool,
    ) -> bool {
        if self.open.as_deref() != Some(dir) || seq < self.sync.details_applied_seq {
            return false;
        }
        self.sync.details_applied_seq = seq;
        if let Some(ref cfg) = config {
            self.sync
                .recent_settings
                .retain(|_, saved| seq < saved.saved_at);
            self.sync.failed_settings.retain(|key, failed| {
                seq < failed.failed_at
                    || config_value_str(cfg, key).as_deref() != Some(failed.attempted.as_str())
            });
            self.sync_settings_problem();
        }
        self.config = config;
        self.backups = backups;
        self.service = Some(service);
        true
    }

    pub(super) fn set_pvp(&mut self, on: Option<bool>) {
        self.sync.pvp_poll = None;
        self.pvp = on;
    }

    pub(super) fn on_pvp(&mut self, dir: &Path, seq: u64, on: Option<bool>) -> bool {
        if self.open.as_deref() != Some(dir) || self.sync.pvp_poll != Some(seq) {
            return false;
        }
        self.set_pvp(on);
        true
    }

    pub(super) fn on_polled(
        &mut self,
        dir: PathBuf,
        seq: u64,
        status: Status,
        logs: Option<(u64, Vec<String>)>,
    ) -> (bool, bool) {
        self.polling = false;
        let mut changed = false;
        let prev = self.statuses.get(&dir);
        let current = self.open.as_ref() == Some(&dir);
        let running = current && status.phase == "running";
        let started = running
            && prev.is_none_or(|old| {
                old.phase != "running"
                    || old
                        .uptime
                        .zip(status.uptime)
                        .is_some_and(|(before, after)| after < before)
                    || status.crashes > old.crashes
            });
        let restarted = started && prev.is_some() && seq > self.sync.restart_needed_seq;
        if current && (!running || started) {
            self.set_pvp(None);
        }
        if restarted && !self.restart_needed.is_empty() {
            self.restart_needed.clear();
            changed = true;
        }
        if let Some((next, lines)) = logs {
            if self.log_dir.as_ref() != Some(&dir) {
                self.log.clear();
                self.log_dir = Some(dir.clone());
                changed = true;
            }
            if !lines.is_empty() {
                self.log.extend(lines);
                while self.log.len() > CONSOLE_KEEP {
                    self.log.pop_front();
                }
                self.console_scroll.handle.scroll_to_bottom();
                changed = true;
            }
            self.log_next = next;
        }
        let read_pvp = running && self.pvp.is_none() && self.sync.pvp_poll.is_none();
        if read_pvp {
            self.sync.pvp_poll = Some(seq);
        }
        if self.statuses.get(&dir) != Some(&status) {
            self.statuses.insert(dir, status);
            changed = true;
        }
        (changed, read_pvp)
    }

    pub(super) fn reset_settings_state(&mut self) {
        self.sync.details_seq += 1;
        self.sync.details_applied_seq = self.sync.details_seq;
        self.queued.clear();
        self.sync.applying_batch = None;
        self.sync.recent_settings.clear();
        self.sync.failed_settings.clear();
        self.sync.problem_from_settings = false;
        self.restart_needed.clear();
        self.sync.restart_needed_seq = self.sync.poll_seq;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running_status(uptime: u64) -> Status {
        Status {
            phase: "running".into(),
            uptime: Some(uptime),
            ..Status::default()
        }
    }

    #[test]
    fn late_pvp_and_status_replies_do_not_change_another_servers_rule() {
        let previous = PathBuf::from("previous");
        let current = PathBuf::from("current");
        let mut s = Servers::new();
        s.open = Some(current.clone());

        assert!(!s.on_pvp(&previous, 1, Some(true)));
        assert!(s.pvp.is_none());
        assert!(s.on_polled(current.clone(), 1, running_status(10), None).1);
        assert!(!s.on_pvp(&previous, 1, Some(true)));
        assert!(s.on_pvp(&current, 1, Some(false)));

        assert!(!s.on_polled(previous.clone(), 2, running_status(20), None).1);
        assert!(!s.on_pvp(&previous, 1, None));
        assert!(!s.on_pvp(&previous, 1, Some(true)));
        assert_eq!(s.pvp, Some(false));
    }

    #[test]
    fn pvp_reads_wait_for_a_reply_and_cannot_overwrite_a_toggle() {
        let dir = PathBuf::from("server");
        let mut s = Servers::new();
        s.open = Some(dir.clone());

        assert!(s.on_polled(dir.clone(), 1, running_status(10), None).1);
        assert!(!s.on_polled(dir.clone(), 2, running_status(11), None).1);
        assert!(s.on_pvp(&dir, 1, None));
        assert!(s.on_polled(dir.clone(), 3, running_status(12), None).1);
        assert!(!s.on_pvp(&dir, 1, Some(false)));
        assert!(s.on_pvp(&dir, 3, Some(true)));

        assert!(s.on_polled(dir.clone(), 4, running_status(1), None).1);
        s.set_pvp(Some(false));
        assert!(!s.on_pvp(&dir, 4, Some(true)));
        assert_eq!(s.pvp, Some(false));
    }

    #[test]
    fn queued_and_recently_saved_settings_survive_next_batch_and_stale_details() {
        let dir = PathBuf::from("/tmp/test-server-a");
        let mut s = Servers::new();
        s.open = Some(dir.clone());

        let (_, init_seq) = s.begin_details_load().unwrap();
        let initial = serde_json::json!({
            "world": { "difficulty": "normal" },
            "server": { "max_players": 10, "whitelist": true }
        });
        assert!(s.on_details(&dir, init_seq, Some(initial.clone()), Vec::new(), false));

        // Start batch 1 for world.difficulty.
        s.queue_setting("world.difficulty", "hard".into());
        let batch1 = s.take_apply_batch().unwrap();
        assert_eq!(batch1.dir, dir);
        assert_eq!(s.shown("world", "difficulty"), "hard");

        // While batch 1 is applying, queue batch 2 and start a Details reload that will read stale disk state.
        s.queue_setting("server.max_players", "20".into());
        s.queue_setting("server.whitelist", "false".into());
        let (_, stale_seq) = s.begin_details_load().unwrap();
        assert_eq!(s.shown("server", "max_players"), "20");
        assert_eq!(s.shown_bool("server", "whitelist"), Some(false));

        // Batch 1 succeeds and triggers batch 2.
        let followup = s.on_applied(
            &dir,
            batch1.id,
            Ok(Applied {
                applied: vec!["world.difficulty".into()],
                restart: Vec::new(),
                running: true,
            }),
        );
        assert_eq!(followup, ApplyFollowup::ApplyNext);
        let batch2 = s.take_apply_batch().unwrap();

        // Stale Details arrives with old disk values while batch 2 is in flight.
        assert!(s.on_details(&dir, stale_seq, Some(initial.clone()), Vec::new(), false));
        assert_eq!(s.shown("world", "difficulty"), "hard");
        assert_eq!(s.shown("server", "max_players"), "20");
        assert_eq!(s.shown_bool("server", "whitelist"), Some(false));

        // Batch 2 succeeds and requests a fresh Details reload.
        let followup = s.on_applied(
            &dir,
            batch2.id,
            Ok(Applied {
                applied: vec!["server.whitelist".into()],
                restart: vec!["server.max_players".into()],
                running: true,
            }),
        );
        assert_eq!(followup, ApplyFollowup::ReloadDetails);

        // Fresh Details confirms all values and clears the recent overlay.
        let (_, fresh_seq) = s.begin_details_load().unwrap();
        let fresh = serde_json::json!({
            "world": { "difficulty": "hard" },
            "server": { "max_players": 20, "whitelist": false }
        });
        assert!(s.on_details(&dir, fresh_seq, Some(fresh), Vec::new(), false));
        assert!(s.sync.recent_settings.is_empty());
        assert_eq!(s.shown("world", "difficulty"), "hard");
        assert_eq!(s.shown("server", "max_players"), "20");
        assert_eq!(s.shown_bool("server", "whitelist"), Some(false));

        // An even later out-of-order stale Details is ignored.
        assert!(!s.on_details(&dir, stale_seq, Some(initial), Vec::new(), false));
        assert_eq!(s.shown("world", "difficulty"), "hard");
    }

    #[test]
    fn failed_setting_stays_outstanding_across_unrelated_success_and_reload() {
        let dir = PathBuf::from("/tmp/test-server-b");
        let mut s = Servers::new();
        s.open = Some(dir.clone());

        let (_, init_seq) = s.begin_details_load().unwrap();
        let initial = serde_json::json!({
            "world": { "difficulty": "normal" },
            "server": { "port": 25565, "motd": "Hello" }
        });
        assert!(s.on_details(&dir, init_seq, Some(initial), Vec::new(), false));

        // Batch 1 fails for server.port.
        s.queue_setting("server.port", "25566".into());
        let batch1 = s.take_apply_batch().unwrap();
        let followup = s.on_applied(
            &dir,
            batch1.id,
            Err(Problem::plain("Port 25566 is already in use")),
        );
        assert_eq!(followup, ApplyFollowup::ReloadDetails);
        assert_eq!(
            s.setting_error("server.port"),
            Some("Port 25566 is already in use")
        );
        assert_eq!(
            s.problem.as_ref().map(|p| p.message.as_str()),
            Some("Port 25566 is already in use")
        );

        // Batch 2 succeeds for an unrelated key (world.difficulty).
        s.queue_setting("world.difficulty", "hard".into());
        let batch2 = s.take_apply_batch().unwrap();
        let followup = s.on_applied(
            &dir,
            batch2.id,
            Ok(Applied {
                applied: vec!["world.difficulty".into()],
                restart: Vec::new(),
                running: true,
            }),
        );
        assert_eq!(followup, ApplyFollowup::ReloadDetails);

        // Reload shows the old port and the new difficulty: server.port error must remain.
        let (_, reload_seq) = s.begin_details_load().unwrap();
        let reloaded = serde_json::json!({
            "world": { "difficulty": "hard" },
            "server": { "port": 25565, "motd": "Hello" }
        });
        assert!(s.on_details(&dir, reload_seq, Some(reloaded), Vec::new(), false));
        assert_eq!(
            s.setting_error("server.port"),
            Some("Port 25566 is already in use")
        );
        assert_eq!(
            s.problem.as_ref().map(|p| p.message.as_str()),
            Some("Port 25566 is already in use")
        );

        // A fresh read that confirms the attempted port clears the failed key and settings problem.
        let (_, confirmed_seq) = s.begin_details_load().unwrap();
        let confirmed = serde_json::json!({
            "world": { "difficulty": "hard" },
            "server": { "port": 25566, "motd": "Hello" }
        });
        assert!(s.on_details(&dir, confirmed_seq, Some(confirmed), Vec::new(), false));
        assert_eq!(s.setting_error("server.port"), None);
        assert!(s.problem.is_none());

        // Succeeding the previously failed key directly also clears it.
        s.queue_setting("server.motd", "New MOTD".into());
        let batch3 = s.take_apply_batch().unwrap();
        s.on_applied(&dir, batch3.id, Err(Problem::plain("Could not write MOTD")));
        assert_eq!(s.setting_error("server.motd"), Some("Could not write MOTD"));

        s.queue_setting("server.motd", "New MOTD".into());
        let batch4 = s.take_apply_batch().unwrap();
        s.on_applied(
            &dir,
            batch4.id,
            Ok(Applied {
                applied: Vec::new(),
                restart: vec!["server.motd".into()],
                running: true,
            }),
        );
        assert_eq!(s.setting_error("server.motd"), None);
        assert!(s.problem.is_none());
    }

    #[test]
    fn restart_needed_survives_late_running_poll_and_clears_on_real_restart() {
        let dir = PathBuf::from("/tmp/test-server-c");
        let mut s = Servers::new();
        s.open = Some(dir.clone());

        // A poll starts before the setting save completes.
        let late_poll = s.begin_poll();

        // Save a restart-requiring setting while the server is running.
        s.queue_setting("server.port", "25566".into());
        let batch1 = s.take_apply_batch().unwrap();
        s.on_applied(
            &dir,
            batch1.id,
            Ok(Applied {
                applied: Vec::new(),
                restart: vec!["server.port".into()],
                running: true,
            }),
        );
        assert!(s.restart_needed.contains("server.port"));

        // The late poll observing `running` (predating the save) must NOT clear restart_needed.
        s.on_polled(dir.clone(), late_poll, running_status(120), None);
        assert!(s.restart_needed.contains("server.port"));

        // A post-save poll while still running continuously must NOT clear restart_needed.
        let steady_poll = s.begin_poll();
        s.on_polled(dir.clone(), steady_poll, running_status(125), None);
        assert!(s.restart_needed.contains("server.port"));

        // A real restart transition (restarting -> running) after the save clears restart_needed.
        let restarting_poll = s.begin_poll();
        s.on_polled(
            dir.clone(),
            restarting_poll,
            Status {
                phase: "restarting".into(),
                ..Status::default()
            },
            None,
        );
        assert!(s.restart_needed.contains("server.port"));

        let restarted_poll = s.begin_poll();
        s.on_polled(dir.clone(), restarted_poll, running_status(1), None);
        assert!(s.restart_needed.is_empty());

        // A fast restart between polls (uptime drops) after a save also clears restart_needed.
        s.queue_setting("server.max_players", "20".into());
        let batch2 = s.take_apply_batch().unwrap();
        s.on_applied(
            &dir,
            batch2.id,
            Ok(Applied {
                applied: Vec::new(),
                restart: vec!["server.max_players".into()],
                running: true,
            }),
        );
        assert!(s.restart_needed.contains("server.max_players"));

        let fast_restart_poll = s.begin_poll();
        s.on_polled(dir.clone(), fast_restart_poll, running_status(0), None);
        assert!(s.restart_needed.is_empty());
    }
}
