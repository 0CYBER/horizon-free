//! Safe to share separately from the private run. Never copy log lines, paths,
//! request arguments, arbitrary strings from game replies or endpoint contents.
use crate::{Failure, commands, secure_temp};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::Write,
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Instant,
};

const HISTORY: usize = 16;

pub(super) struct Evidence {
    started: Instant,
    pub stage: &'static str,
    pub frame_available: bool,
    launch: Value,
    last: Value,
    actions: VecDeque<Value>,
    saved: Option<(PathBuf, &'static str, bool)>,
}

impl Evidence {
    pub fn new(logic: bool, world: bool, online: bool, required: usize) -> Self {
        let mode = if logic { "logic" } else { "rendered" };
        let fixture = if online {
            " --server <host:port>"
        } else if world {
            " --world <fixture>"
        } else {
            ""
        };
        Self {
            started: Instant::now(),
            stage: "launch-api",
            frame_available: false,
            launch: json!({
                "controller": horizon_core::release::VERSION,
                "vanilla": horizon_core::VANILLA_VERSION,
                "required_mods": required,
                "mode": mode,
                "rerun_template": format!("horizon-ctl session --mode {mode} --game <build> --resources <prepared>{fixture}"),
            }),
            last: json!({}),
            actions: VecDeque::with_capacity(HISTORY),
            saved: None,
        }
    }

    pub fn hello(&mut self, reply: &Value) {
        self.launch["matching_release"] = json!(reply["release"] == horizon_core::release::VERSION);
        self.launch["enabled_mods"] = json!(
            reply["mods"]
                .as_array()
                .map(|mods| { mods.iter().filter(|m| m["enabled"] == true).count() })
        );
    }

    pub fn note(&mut self, line: &str, result: &Result<Value, Failure>) {
        let name = line
            .split_ascii_whitespace()
            .next()
            .and_then(commands::find)
            .map_or("other", |cmd| cmd.name);
        if self.actions.len() == HISTORY {
            self.actions.pop_front();
        }
        let mut entry = json!({
            "ms": self.started.elapsed().as_millis(),
            "command": name,
            "ok": result.is_ok(),
        });
        if let Ok(reply) = result {
            for field in ["tick", "frame", "input_seq"] {
                if let Some(n) = reply["action"][field]
                    .as_u64()
                    .or_else(|| reply[field].as_u64())
                {
                    entry[field] = json!(n);
                    self.last[field] = json!(n);
                }
            }
            for key in [
                "frames",
                "ticks",
                "fps",
                "chunks",
                "pending_chunks",
                "terrain_loading",
                "render_distance",
                "uptime_seconds",
            ] {
                let value = &reply[key];
                if value.is_number() || value.is_boolean() {
                    self.last[key] = value.clone();
                    if matches!(key, "ticks" | "frames") {
                        entry[key] = value.clone();
                    }
                }
            }
        }
        self.actions.push_back(entry);
    }

    /// Preserve the first failure. A subsequent EOF or forced shutdown is
    /// generally a consequence, and should not erase the original diagnosis.
    pub fn attach(&mut self, root: &Path, status: Option<ExitStatus>, error: &mut Failure) {
        if self.saved.is_none() {
            let kind = match error.reply["kind"].as_str() {
                Some("timeout") => "timeout",
                Some("api") => "api",
                Some("mod") => "mod",
                Some("denied") => "denied",
                _ if status.is_some() => "exit",
                _ => "connection",
            };
            let crashed =
                horizon_client::logging::newest_crash_report(&root.join("game")).is_some();
            error.reply["stage"] = json!(self.stage);
            error.reply["crash_report_available"] = json!(crashed);
            let report = json!({
                "schema": 1,
                "stage": self.stage,
                "kind": kind,
                "elapsed_ms": self.started.elapsed().as_millis(),
                "exit_code": status.and_then(|s| s.code()),
                "launch": self.launch,
                "last_progress": self.last,
                "actions": self.actions,
                "private_png_available": self.frame_available,
                "crash_report_available": crashed,
            });
            if let Ok((path, mut file)) =
                secure_temp::create_new_with_random_retry(&root.join("failure.json"))
                && file.write_all(report.to_string().as_bytes()).is_ok()
            {
                self.saved = Some((path, self.stage, crashed));
            }
        }
        if let Some((path, stage, crashed)) = &self.saved {
            error.reply["stage"] = json!(stage);
            error.reply["crash_report_available"] = json!(crashed);
            error.reply["evidence"] = json!(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_evidence_is_bounded_and_excludes_untrusted_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut evidence = Evidence::new(true, true, false, 1);
        evidence.hello(&json!({"release":"SECRET","mods":[{"id":"SECRET","enabled":true}]}));
        for i in 0..100 {
            evidence.note(
                "status SECRET",
                &Ok(json!({
                    "ticks": i, "frames":"SECRET", "debug":{"clipboard":"SECRET"}
                })),
            );
        }
        evidence.note("SECRET payload", &Err(Failure::unreachable("SECRET")));
        let mut f = Failure::unreachable("SECRET");
        evidence.attach(dir.path(), None, &mut f);
        let first = f.reply["evidence"].clone();
        let mut f = Failure::timeout("a second failure");
        evidence.stage = "shutdown";
        evidence.attach(dir.path(), None, &mut f);
        assert_eq!(f.reply["evidence"], first);
        assert_eq!(f.reply["stage"], "launch-api");
        assert_eq!(f.reply["crash_report_available"], false);
        let contents = std::fs::read_to_string(f.reply["evidence"].as_str().unwrap()).unwrap();
        assert!(!contents.contains("SECRET"));
        assert!(contents.len() < 16 * 1024);
        let report: Value = serde_json::from_str(&contents).unwrap();
        assert_eq!(report["actions"].as_array().unwrap().len(), HISTORY);
        assert_eq!(report["last_progress"]["ticks"], 99);
        assert_eq!(report["stage"], "launch-api");
    }
}
