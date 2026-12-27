//! `/anticheat` moderator commands: `top [minutes]`, `alerts on|off`, `status`,
//! `cases [check]`, `case <id> [samples]`, `history <player>`, `spectate <id>`, and `label`.
use super::{Arg, Context, Game, R, Text, err};
use horizon_anticheat::{
    Case, CheckEvidence, ExportEvent, HistorySample, LabelDecision, RecommendedAction, Severity,
};
use horizon_client::command::{
    Dispatcher,
    args::{ArgType, GameMode},
};
use horizon_client::lang::{self, Language};
use std::fmt::Display;
use std::sync::{LazyLock, PoisonError};
use std::time::Duration;

const DEFAULT_MINUTES: i32 = 15;
const MAX_MINUTES: i32 = 60;
const TOP_PLAYERS: usize = 10;

/// `key` in the reader's language, and in English for a client without Horizon's texts.
fn say(key: &str, args: &[&dyn Display]) -> Text {
    let args: Vec<Text> = args.iter().map(|a| Text::literal(a.to_string())).collect();
    say_with(key, &args)
}

fn say_with(key: &str, args: &[Text]) -> Text {
    static ENGLISH: LazyLock<Language> = LazyLock::new(|| Language::load(&[], lang::DEFAULT));
    Text::translate_with_fallback(key, ENGLISH.get(key).unwrap_or(key), args)
}

fn severity(severity: Severity) -> Text {
    let key = match severity {
        Severity::Low => "horizon.anticheat.severity.low",
        Severity::Medium => "horizon.anticheat.severity.medium",
        Severity::High => "horizon.anticheat.severity.high",
        Severity::Critical => "horizon.anticheat.severity.critical",
    };
    say(key, &[])
}

fn action(action: RecommendedAction) -> Text {
    let key = match action {
        RecommendedAction::Monitor => "horizon.anticheat.action.monitor",
        RecommendedAction::Spectate => "horizon.anticheat.action.spectate",
        RecommendedAction::Investigate => "horizon.anticheat.action.investigate",
        RecommendedAction::HighConfidence => "horizon.anticheat.action.high_confidence",
    };
    say(key, &[])
}

fn decision(decision: Option<LabelDecision>) -> Text {
    let key = match decision {
        Some(LabelDecision::Cheat) => "horizon.anticheat.label.cheat",
        Some(LabelDecision::Legit) => "horizon.anticheat.label.legit",
        Some(LabelDecision::Unsure) => "horizon.anticheat.label.unsure",
        None => "horizon.anticheat.label.none",
    };
    say(key, &[])
}

fn percent(share: f32) -> Text {
    Text::literal(format!("{:.0}", share * 100.0))
}

/// What the check measured at the case's flag, and what it allows.
fn evidence(evidence: &CheckEvidence) -> Text {
    let n = |x: f64| format!("{x:.2}");
    let line = |key, args: &[&dyn Display]| say(key, args);
    match evidence {
        CheckEvidence::Reach {
            observed_blocks,
            allowed_blocks,
            eye_height,
            target_half_width,
        } => line(
            "horizon.anticheat.evidence.reach",
            &[
                &n(*observed_blocks),
                &n(*allowed_blocks),
                &format!("{eye_height:.2}"),
                &format!("{target_half_width:.2}"),
            ],
        ),
        CheckEvidence::Movement {
            observed_offset,
            expected_limit,
            ..
        } => line(
            "horizon.anticheat.evidence.movement",
            &[&n(*observed_offset), &n(*expected_limit)],
        ),
        CheckEvidence::Timer {
            ahead_ms,
            tolerance_ms,
        } => line(
            "horizon.anticheat.evidence.timer",
            &[&n(*ahead_ms), &n(*tolerance_ms)],
        ),
        CheckEvidence::Combat {
            observed, expected, ..
        }
        | CheckEvidence::Generic { observed, expected } => line(
            "horizon.anticheat.evidence.other",
            &[&n(*observed), &n(*expected)],
        ),
        CheckEvidence::Autoclicker {
            mean_ms,
            variance_ms2,
            entropy,
            consistency,
        } => line(
            "horizon.anticheat.evidence.autoclicker",
            &[
                &n(*mean_ms),
                &n(*variance_ms2),
                &n(*entropy),
                &n(*consistency),
            ],
        ),
        CheckEvidence::Rotation {
            mean_dyaw,
            max_snap_deg,
            gcd_anomaly,
        } => line(
            "horizon.anticheat.evidence.rotation",
            &[&n(*mean_dyaw), &n(*max_snap_deg), &n(*gcd_anomaly)],
        ),
        CheckEvidence::WorldInteraction {
            observed_ticks,
            expected_ticks,
            same_tick_actions,
        } => line(
            "horizon.anticheat.evidence.world",
            &[&n(*observed_ticks), &n(*expected_ticks), same_tick_actions],
        ),
        CheckEvidence::Inventory {
            clicks_in_window,
            moving_while_open,
        } => line(
            if *moving_while_open {
                "horizon.anticheat.evidence.inventory_moving"
            } else {
                "horizon.anticheat.evidence.inventory"
            },
            &[clicks_in_window],
        ),
    }
}

/// One move before the flag, its tick counted from the last one's.
fn sample(s: &HistorySample, last_tick: u64) -> Text {
    let three = |v: [f64; 3]| format!("{:.2} {:.2} {:.2}", v[0], v[1], v[2]);
    say(
        if s.on_ground {
            "horizon.anticheat.sample.ground"
        } else {
            "horizon.anticheat.sample.air"
        },
        &[
            &(s.tick as i64 - last_tick as i64),
            &three(s.pos),
            &three(s.vel.map(f64::from)),
            &format!("{:.1} {:.1}", s.yaw, s.pitch),
            &format!("{:.1} {:.1}", s.dyaw, s.dpitch),
        ],
    )
}

/// `/anticheat case <id>`. The check's reason, what it ruled out and the state of its data are
/// the log's own text.
fn case_lines(c: &Case) -> Vec<Text> {
    let mut lines = vec![
        say_with(
            "horizon.anticheat.case.title",
            &[
                Text::literal(c.id.to_string()),
                Text::literal(&c.player_name),
                Text::literal(&c.check),
                severity(c.severity),
                percent(c.confidence),
                action(c.recommended_action),
            ],
        ),
        say(
            "horizon.anticheat.case.flags",
            &[
                &c.flag_count,
                &format!("{:.1}", c.total_vl),
                &format!("{:.1}", c.peak_vl),
                &c.ping_ms,
                &c.jitter_ms,
                &format!("{:.1}", c.server_tick_ms),
            ],
        ),
        say("horizon.anticheat.case.why", &[&c.why]),
        evidence(&c.evidence),
        say("horizon.anticheat.case.ruled_out", &[&c.ruled_out]),
        say("horizon.anticheat.case.data", &[&c.data_reliability]),
        say(
            "horizon.anticheat.case.location",
            &[
                &c.dimension,
                &format!(
                    "{:.2} {:.2} {:.2}",
                    c.flag_pos[0], c.flag_pos[1], c.flag_pos[2]
                ),
            ],
        ),
    ];
    if !c.samples.is_empty() {
        lines.push(say(
            "horizon.anticheat.case.samples",
            &[&c.samples.len(), &c.id],
        ));
    }
    if c.updated_ms > c.flagged_ms {
        lines.push(say(
            "horizon.anticheat.case.latest",
            &[&c.last_check, &c.last_why],
        ));
    }
    if let Some(l) = &c.label {
        lines.push(say_with(
            "horizon.anticheat.case.label",
            &[
                decision(Some(l.decision)),
                Text::literal(&l.moderator),
                Text::literal(&l.note),
            ],
        ));
    }
    lines
}

/// `/anticheat case <id> samples`: the moves up to the flag, oldest first.
fn sample_lines(c: &Case) -> Vec<Text> {
    let last = c.samples.last().map_or(0, |s| s.tick);
    let header = say(
        "horizon.anticheat.sample.header",
        &[&c.id, &c.samples.len()],
    );
    std::iter::once(header)
        .chain(c.samples.iter().map(|s| sample(s, last)))
        .collect()
}

pub(in crate::game) fn register(tree: &mut Dispatcher, level: u8) {
    if let Some(root) = tree.find("anticheat") {
        let has = |command| {
            tree.nodes[root]
                .children
                .iter()
                .any(|&child| tree.nodes[child].command == Some(command))
        };
        if has("anticheat.status") {
            return;
        }
        tree.nodes[0].children.retain(|&child| child != root);
    }
    let root = tree.literal(0, "anticheat");
    tree.requires(root, level);

    let top = tree.literal(root, "top");
    tree.executes(top, "anticheat.top");
    let minutes = tree.argument(
        top,
        "minutes",
        ArgType::Integer {
            min: 1,
            max: MAX_MINUTES,
        },
    );
    tree.executes(minutes, "anticheat.top");

    let alerts = tree.literal(root, "alerts");
    for (word, id) in [
        ("on", "anticheat.alerts.on"),
        ("off", "anticheat.alerts.off"),
    ] {
        let node = tree.literal(alerts, word);
        tree.executes(node, id);
    }

    let status = tree.literal(root, "status");
    tree.executes(status, "anticheat.status");

    let cases = tree.literal(root, "cases");
    tree.executes(cases, "anticheat.cases");
    let filter = tree.argument(cases, "check", ArgType::Word);
    tree.executes(filter, "anticheat.cases");

    let case = tree.literal(root, "case");
    let case_id = tree.argument(
        case,
        "id",
        ArgType::Integer {
            min: 1,
            max: i32::MAX,
        },
    );
    tree.executes(case_id, "anticheat.case");
    let samples = tree.literal(case_id, "samples");
    tree.executes(samples, "anticheat.case.samples");

    let history = tree.literal(root, "history");
    let player = tree.argument(history, "player", ArgType::Word);
    tree.executes(player, "anticheat.history");

    let spectate = tree.literal(root, "spectate");
    let spec_id = tree.argument(
        spectate,
        "id",
        ArgType::Integer {
            min: 1,
            max: i32::MAX,
        },
    );
    tree.executes(spec_id, "anticheat.spectate");

    let label = tree.literal(root, "label");
    let label_id = tree.argument(
        label,
        "id",
        ArgType::Integer {
            min: 1,
            max: i32::MAX,
        },
    );
    let decision = tree.argument(label_id, "decision", ArgType::Word);
    tree.executes(decision, "anticheat.label");
    let note = tree.argument(decision, "note", ArgType::Greedy);
    tree.executes(note, "anticheat.label");
}

impl Game<'_> {
    pub(super) fn cmd_anticheat(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let unavailable = || err("command.unknown.command", &[]);
        let host = self.lan.as_mut().ok_or_else(unavailable)?;
        let level = host.hub.anticheat_command_level().ok_or_else(unavailable)?;
        if self.ui.registries.permission < level {
            return Err(unavailable());
        }
        // As `/antidupe`: a silent source gets no output, and only a guest or the console asks
        // (not rcon, a command block, a command-block cart or an entity).
        if self.command_source.is_some_and(|source| source.silent) {
            return Ok(0);
        }
        let from_console = !self.rcon_source
            && self.command_source.is_some_and(|source| {
                !source.origin_player && source.block.is_none() && source.cart.is_none()
            });
        if self.lan_acting.is_none() && !from_console {
            return Err(unavailable());
        }
        let ac = host.hub.anticheat.as_ref().ok_or_else(unavailable)?;
        let mod_name = if let Some(conn) = self.lan_acting {
            host.hub
                .guest(conn)
                .map(|g| g.name.clone())
                .unwrap_or_else(|| "Moderator".to_owned())
        } else {
            "Console".to_owned()
        };
        let not_found = |cid: u64| say("horizon.anticheat.case.none", &[&cid]);

        match id {
            "anticheat.top" => {
                let minutes = match ctx.get("minutes") {
                    Some(Arg::Int(n)) => *n,
                    _ => DEFAULT_MINUTES,
                };
                let lines = ac.top_flags(Duration::from_secs(minutes as u64 * 60), TOP_PLAYERS);
                if lines.is_empty() {
                    self.system_message(Text::tr("horizon.anticheat.top.none", &[&minutes]));
                    return Ok(0);
                }
                self.system_message(Text::tr("horizon.anticheat.top.header", &[&minutes]));
                for line in lines {
                    self.system_message(Text::literal(line));
                }
                Ok(1)
            }
            "anticheat.alerts.on" | "anticheat.alerts.off" => {
                // The alert switch is per player: the console has no chat to quiet.
                let uuid = self
                    .lan_acting
                    .and_then(|conn| host.hub.guest(conn))
                    .map(|g| g.uuid)
                    .ok_or_else(unavailable)?;
                let on = id == "anticheat.alerts.on";
                ac.set_alerts_for(uuid, on);
                self.system_message(Text::tr(
                    if on {
                        "horizon.anticheat.alerts.on"
                    } else {
                        "horizon.anticheat.alerts.off"
                    },
                    &[],
                ));
                Ok(1)
            }
            "anticheat.status" => {
                let case_count = ac
                    .cases
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .list_cases(None, 256)
                    .len();
                let on_off = |on| {
                    let key = if on {
                        "horizon.anticheat.status.on"
                    } else {
                        "horizon.anticheat.status.off"
                    };
                    say(key, &[])
                };
                let export = if ac.config.export.enabled && ac.export_failing() {
                    say("horizon.anticheat.status.failing", &[])
                } else {
                    on_off(ac.config.export.enabled)
                };
                let line = say_with(
                    "horizon.anticheat.status",
                    &[
                        on_off(ac.config.enabled),
                        on_off(ac.config.alerts),
                        Text::literal(ac.budget_skips.to_string()),
                        Text::literal(ac.skips.unstable_jitter.to_string()),
                        Text::literal(case_count.to_string()),
                        export,
                        Text::literal(ac.export_lost().to_string()),
                    ],
                );
                self.feedback_unbroadcast(line);
                Ok(1)
            }
            "anticheat.cases" => {
                let filter = match ctx.get("check") {
                    Some(Arg::Str(s)) => Some(s.as_str()),
                    _ => None,
                };
                let lines: Vec<Text> = {
                    let cases = ac.cases.lock().unwrap_or_else(PoisonError::into_inner);
                    cases
                        .list_cases(filter, 10)
                        .into_iter()
                        .map(|c| {
                            say_with(
                                "horizon.anticheat.cases.line",
                                &[
                                    Text::literal(c.id.to_string()),
                                    Text::literal(&c.player_name),
                                    Text::literal(&c.check),
                                    severity(c.severity),
                                    percent(c.confidence),
                                    Text::literal(format!("{:.1}", c.peak_vl)),
                                    Text::literal(c.flag_count.to_string()),
                                    action(c.recommended_action),
                                    decision(c.label.as_ref().map(|l| l.decision)),
                                ],
                            )
                        })
                        .collect()
                };
                if lines.is_empty() {
                    self.feedback_unbroadcast(say("horizon.anticheat.cases.none", &[]));
                } else {
                    self.feedback_unbroadcast(say("horizon.anticheat.cases.header", &[]));
                    for line in lines {
                        self.feedback_unbroadcast(line);
                    }
                }
                Ok(1)
            }
            "anticheat.case" | "anticheat.case.samples" => {
                let Some(Arg::Int(raw_id)) = ctx.get("id") else {
                    return Err(unavailable());
                };
                let cid = *raw_id as u64;
                let lines = {
                    let cases = ac.cases.lock().unwrap_or_else(PoisonError::into_inner);
                    cases.get_case(cid).map(if id == "anticheat.case" {
                        case_lines
                    } else {
                        sample_lines
                    })
                };
                let Some(lines) = lines else {
                    self.feedback_unbroadcast(not_found(cid));
                    return Ok(0);
                };
                for line in lines {
                    self.feedback_unbroadcast(line);
                }
                Ok(1)
            }
            "anticheat.history" => {
                let Some(Arg::Str(player)) = ctx.get("player") else {
                    return Err(unavailable());
                };
                let summary = {
                    let cases = ac.cases.lock().unwrap_or_else(PoisonError::into_inner);
                    cases.profile_by_name(player).map(|p| {
                        let recent: Vec<String> = p
                            .recent_case_ids
                            .iter()
                            .map(|id| format!("#{id}"))
                            .collect();
                        say(
                            "horizon.anticheat.history",
                            &[
                                &p.player_name,
                                &p.total_flags,
                                &p.total_cases,
                                &p.cheat_labels,
                                &p.legit_labels,
                                &recent.join(", "),
                            ],
                        )
                    })
                };
                self.feedback_unbroadcast(
                    summary.unwrap_or_else(|| say("horizon.anticheat.history.none", &[player])),
                );
                Ok(1)
            }
            "anticheat.spectate" => {
                let Some(Arg::Int(raw_id)) = ctx.get("id") else {
                    return Err(unavailable());
                };
                let cid = *raw_id as u64;
                if self.lan_acting.is_none() {
                    self.feedback_unbroadcast(say("horizon.anticheat.spectate.in_game", &[]));
                    return Ok(0);
                }
                if self.ui.registries.permission < 2 {
                    self.feedback_unbroadcast(say("horizon.anticheat.spectate.permission", &[]));
                    return Ok(0);
                }
                let target = {
                    let cases = ac.cases.lock().unwrap_or_else(PoisonError::into_inner);
                    cases
                        .get_case(cid)
                        .map(|c| (c.flag_pos, c.dimension.clone()))
                };
                let Some((pos, dim)) = target else {
                    self.feedback_unbroadcast(not_found(cid));
                    return Ok(0);
                };
                self.run_command(&format!("gamemode spectator {mod_name}"));
                // A mod may have kept the old mode: a survival moderator would land in the open.
                if self.mode != GameMode::Spectator {
                    self.feedback_unbroadcast(say("horizon.anticheat.spectate.mode", &[&cid]));
                    return Ok(0);
                }
                let at = format!("{:.2} {:.2} {:.2}", pos[0], pos[1], pos[2]);
                if !self.run_command(&format!("execute in {dim} run tp {mod_name} {at}")) {
                    self.feedback_unbroadcast(say(
                        "horizon.anticheat.spectate.failed",
                        &[&cid, &dim],
                    ));
                    return Ok(0);
                }
                self.feedback_unbroadcast(say(
                    "horizon.anticheat.spectate.done",
                    &[&cid, &dim, &at],
                ));
                Ok(1)
            }
            "anticheat.label" => {
                let Some(Arg::Int(raw_id)) = ctx.get("id") else {
                    return Err(unavailable());
                };
                let Some(Arg::Str(raw_decision)) = ctx.get("decision") else {
                    return Err(unavailable());
                };
                let Some(label) = LabelDecision::parse(raw_decision) else {
                    return Err(err("parsing.enum.invalid", &[raw_decision]));
                };
                let note = match ctx.get("note") {
                    Some(Arg::Str(s)) => s.clone(),
                    _ => String::new(),
                };
                let cid = *raw_id as u64;
                let now_ms = ac.now_ms(host.hub.ticks);
                let event = {
                    let mut cases = ac.cases.lock().unwrap_or_else(PoisonError::into_inner);
                    cases
                        .label_case(cid, label, &mod_name, &note, now_ms)
                        .and_then(ExportEvent::from_label)
                };
                let Some(event) = event else {
                    self.feedback_unbroadcast(not_found(cid));
                    return Ok(0);
                };
                let queued = ac.enqueue_export(event);
                let warning = if !ac.config.export.enabled {
                    None
                } else if !queued {
                    Some("horizon.anticheat.label.not_exported")
                } else if ac.export_failing() {
                    Some("horizon.anticheat.label.export_failing")
                } else {
                    None
                };
                self.feedback_unbroadcast(say_with(
                    "horizon.anticheat.label.done",
                    &[
                        Text::literal(cid.to_string()),
                        decision(Some(label)),
                        Text::literal(&mod_name),
                    ],
                ));
                if let Some(key) = warning {
                    self.feedback_unbroadcast(say(key, &[]));
                }
                Ok(1)
            }
            _ => Err(unavailable()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_anticheat::{CaseStore, Check, FlagReport, RuledOutFactors};

    /// A case shows what its check measured and the moves before it, not only that it has them.
    #[test]
    fn a_case_shows_its_evidence_and_moves() {
        let mut store = CaseStore::default();
        let moved = |tick, on_ground| HistorySample {
            tick,
            pos: [1.0, 64.5, 2.0],
            vel: [0.25, 0.0, 0.0],
            on_ground,
            ..HistorySample::default()
        };
        let (id, _) = store.record_flag(FlagReport {
            player_id: 42,
            player_name: "Steve",
            check: Check::Reach,
            now_ms: 10_000.0,
            vl: 3.0,
            confidence: 0.65,
            severity: Severity::High,
            alert: true,
            ping_ms: 40,
            jitter_ms: 5,
            server_tick_ms: 10.0,
            why: "attacked from too far",
            ruled_out: RuledOutFactors::default(),
            data_reliability: "ok",
            flag_pos: [1.0, 64.0, 2.0],
            dimension: "minecraft:overworld",
            evidence: CheckEvidence::Reach {
                observed_blocks: 4.35,
                allowed_blocks: 3.47,
                eye_height: 1.62,
                target_half_width: 0.3,
            },
            samples: vec![moved(98, true), moved(100, false)],
        });
        store.label_case(id, LabelDecision::Cheat, "Mod", "seen", 11_000.0);
        let case = store.get_case(id).unwrap();
        let text = |lines: Vec<Text>| lines.iter().map(Text::plain).collect::<Vec<_>>();
        let shown = text(case_lines(case));
        assert!(
            shown
                .iter()
                .any(|l| l.contains("4.35 blocks") && l.contains("3.47 allowed")),
            "{shown:#?}"
        );
        assert!(shown[0].starts_with("Case #1: Steve, reach, high, confidence 65%"));
        assert_eq!(shown.last().unwrap(), "Label: cheat by Mod (seen)");
        let samples = text(sample_lines(case));
        assert_eq!(samples.len(), 3);
        assert!(samples[1].starts_with("-2: 1.00 64.50 2.00 | moved 0.25 0.00 0.00"));
        assert!(samples[1].ends_with("on the ground") && samples[2].ends_with("in the air"));
        // A client without Horizon's texts reads the English in the component.
        for line in case_lines(case) {
            let component = line.component();
            assert!(
                component["translate"]
                    .as_str()
                    .unwrap()
                    .starts_with("horizon.anticheat")
            );
            assert!(component["fallback"].as_str().unwrap().contains(' '));
        }
    }
}
