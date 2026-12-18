//! Commands that act on the player and the hosted game rather than the world:
//! `/spectate` (SpectateCommand), `/waypoint` (WaypointCommand), `/dialog`
//! (DialogCommand), `/posteffect` (PostEffectCommand), `/kick`,
//! `/fetchprofile`, `/publish`, `/unpublish`, `/debug`, `/jfr` and
//! `/version`, with vanilla's feedback and failures.
use super::{Arg, Context, Game, R, Target, err};
use horizon_client::actions::Action;
use horizon_client::{
    command::CommandError,
    lan::waypoints::Icon,
    skins::{NameOrId, Resolve, ResolvedProfile},
    snbt,
    text::{self, ClickEvent, InlineObject, Style, Text},
};
use horizon_core::{identifier::Identifier, nbt::Tag};
use horizon_gameplay::commands::profiler::filename_date_time;
use horizon_protocol::packets::{
    Empty,
    play::{self, Clientbound as C, DialogHolder},
};
use std::{
    collections::HashMap,
    io::Write,
    time::{Duration, Instant},
};

/// A `/fetchprofile` lookup in flight: what it resolves, the message ids it
/// answers with (`commands.fetchprofile.<kind>.success|failure`), the
/// argument they show, and the source to answer.
pub(in crate::game) struct ProfileFetch {
    key: NameOrId,
    kind: &'static str,
    argument: Text,
    source: Option<super::execute::Source>,
}

/// A running `/perf` recording (`ActiveMetricsRecorder`): it ends by
/// itself ten seconds after it began, or at `/perf stop` — which only
/// sets `kill` (`end()`'s kill switch); the finish itself, with its
/// lines, happens at the tick's end (`endTick`).
pub(in crate::game) struct PerfRecording {
    started: Instant,
    ticks: u64,
    source: super::execute::Source,
    /// The recording was started from the dedicated server's console:
    /// its lines go to the console log, wherever they are told at the
    /// tick's end, not to a player's chat.
    console: bool,
    /// Started over RCON (`RconConsoleSource`): its buffer is cleared
    /// per command, so the tick-end lines are lost, as vanilla loses
    /// them — the recording and its report still happen.
    rcon: bool,
    kill: bool,
}

/// A `/perf start` waiting for its tick (`willStartRecordingMetrics`):
/// the source that asked, and whether it was the console or RCON.
pub(in crate::game) struct PerfStart {
    source: super::execute::Source,
    console: bool,
    rcon: bool,
}

/// `PerfCommand.saveResults`' two failures: allocating the report name
/// (`FileUtil.findAvailableName`'s `IOException`, the one its catch
/// answers with `commands.perf.reportFailed`) and writing the zip
/// (uncaught there).
enum PerfReportError {
    NameAllocation,
    Write(String),
}

/// `ResolvableProfile.CODEC` of a resolved profile as NBT (`id` as an int
/// array, `name`, and `properties` only when there are some, each with its
/// `signature` only when signed).
fn encode_profile(profile: &ResolvedProfile) -> Tag {
    let ints = [
        (profile.id >> 96) as i32,
        (profile.id >> 64) as i32,
        (profile.id >> 32) as i32,
        profile.id as i32,
    ];
    let mut fields = vec![
        ("id", Tag::IntArray(ints.to_vec())),
        ("name", Tag::String(profile.name.as_str().into())),
    ];
    if !profile.properties.is_empty() {
        let list = profile
            .properties
            .iter()
            .map(|(name, value, signature)| {
                let mut entry = vec![
                    ("name", Tag::String(name.as_str().into())),
                    ("value", Tag::String(value.as_str().into())),
                ];
                if let Some(signature) = signature {
                    entry.push(("signature", Tag::String(signature.as_str().into())));
                }
                Tag::compound(entry)
            })
            .collect();
        fields.push(("properties", Tag::List(list)));
    }
    Tag::compound(fields)
}
/// `PlayerSprite.defaultFallback`: `[<name> head]`, or `[unknown player head]`
/// for a profile with no name.
fn head_fallback(profile: &Tag) -> String {
    match profile.get("name") {
        Some(Tag::String(name)) => format!("[{} head]", name.to_string_lossy()),
        _ => "[unknown player head]".to_owned(),
    }
}
#[cfg(test)]
mod fetchprofile_tests {
    use super::*;
    #[test]
    fn unsigned_profile_without_properties_omits_them() {
        let profile = ResolvedProfile {
            id: 0x0000_0001_0000_0002_0000_0003_0000_0004,
            name: "Steve".into(),
            properties: Vec::new(),
        };
        let tag = encode_profile(&profile);
        assert_eq!(snbt::to_snbt(&tag), "{id:[I;1,2,3,4],name:\"Steve\"}");
    }
    #[test]
    fn properties_keep_the_signature_only_when_signed() {
        let profile = ResolvedProfile {
            id: 1,
            name: "Alex".into(),
            properties: vec![
                ("textures".into(), "v".into(), Some("s".into())),
                ("other".into(), "w".into(), None),
            ],
        };
        let tag = encode_profile(&profile);
        assert_eq!(
            snbt::to_snbt(&tag),
            "{id:[I;0,0,0,1],name:\"Alex\",properties:[{name:\"textures\",signature:\"s\",value:\"v\"},{name:\"other\",value:\"w\"}]}"
        );
    }
}
/// Server-side player and server state these commands keep.
#[derive(Default)]
pub(in crate::game) struct CommandExtras {
    /// ServerPlayer.camera: the entity `/spectate` attached the view to.
    pub camera: Option<Target>,
    /// The cameras of the guests of a server, by connection
    /// (game/network/lan_camera.rs).
    pub guest_cameras: HashMap<u32, super::super::lan_camera::GuestCamera>,
    /// `/spectate` for a guest: connection and the camera's network id
    /// (None to stop), taken in the guests' tick.
    pub camera_requests: Vec<(u32, Option<i32>)>,
    /// The spectators of entities that went through a portal, taken along in
    /// the guests' tick (`Entity.teleportSpectators`).
    pub camera_travels: Vec<super::super::server_travel::CameraTravel>,
    /// ServerPlayer.postEffects, in insertion order.
    pub post_effects: Vec<String>,
    /// MinecraftServer's tick profiler (`/debug start`): when it started and
    /// the tick count then.
    pub profiler: Option<(Instant, u64)>,
    /// `debugCommandProfilerDelayStart`: the profiler starts with the next tick.
    pub profiler_delay: bool,
    /// `/fetchprofile name|id` lookups still running.
    pub profile_fetches: Vec<ProfileFetch>,
    /// The `/jfr start` recording: when it started and the tick count then.
    pub jfr: Option<(Instant, u64, String)>,
    /// `/perf start` (`MinecraftServer.willStartRecordingMetrics`): the
    /// recording starts with the next tick, from the source that asked.
    pub perf_delay: Option<PerfStart>,
    /// The running `/perf` recording: when it started (the tick it began
    /// on), the tick count then, and the source its stopped and report
    /// lines go to (`PerfCommand`'s captured consumers).
    pub perf: Option<PerfRecording>,
    /// Local player and entity icons. Guests carry their own across region transfers.
    pub waypoint_icons: HashMap<Target, Icon>,
    /// `/datapack disable vanilla` took the built-in pack out of the selection.
    pub vanilla_disabled: bool,
    /// The waypoint manager's tracked transmitters (None until first used).
    pub waypoints: Option<Vec<Target>>,
    /// Entities whose waypoint transmit range changed since they last ticked.
    pub waypoint_dirty: Vec<Target>,
    /// Attribute maps of living entities whose attributes Horizon does not
    /// model (an armor stand's, a mob's beyond its modelled three).
    pub attributes: HashMap<Target, horizon_world::attributes::entity::EntityAttributes>,
    /// The `CommandResultCallback` results of the outermost source, when a
    /// harness records them.
    pub results: Option<Vec<(bool, i32)>>,
    /// How many of `adv.announced` a command's own `broadcastChanges` had
    /// made: the harness records those with the command, and leaves what
    /// `run_command`'s check after it earns for the next tick, as vanilla
    /// does for a command that calls no `broadcastChanges` (`/loot give`).
    pub broadcast_announced: usize,
    /// The running `/pregen` task.
    pub pregen: Option<super::pregen::PregenTask>,
}

fn num(n: impl std::fmt::Display) -> Text {
    Text::literal(n.to_string())
}
fn tr_error(key: &str, args: &[Text]) -> CommandError {
    CommandError::new(Text::translate(key, args))
}

impl Game<'_> {
    /// CommandSourceStack.getPlayerOrException.
    pub(in crate::game) fn source_player(&self) -> R<Target> {
        match self.command_source.map(|s| s.entity) {
            None | Some(Some(Target::Player)) => Ok(Target::Player),
            _ => Err(err("permissions.requires.player", &[])),
        }
    }
    /// EntityArgument.getEntity / getPlayer.
    fn one_entity(&mut self, ctx: &Context, name: &str, player: bool) -> R<Target> {
        Ok(self.entities(ctx, name, player)?[0])
    }

    // ---- /spectate ------------------------------------------------------

    /// `SpectateCommand.spectate`.
    pub(super) fn cmd_spectate(&mut self, ctx: &Context) -> R<i32> {
        let target = if ctx.get("target").is_some() {
            Some(self.one_entity(ctx, "target", false)?)
        } else {
            None
        };
        let player = if ctx.get("player").is_some() {
            self.one_entity(ctx, "player", true)?
        } else {
            self.source_player()?
        };
        if target == Some(player) {
            return Err(err("commands.spectate.self", &[]));
        }
        if !self.target_spectator(player) {
            return Err(tr_error(
                "commands.spectate.not_spectator",
                &[self.target_name(player)],
            ));
        }
        // EntityType.clientTrackingRange: only a marker's is zero.
        if let Some(t) = target
            && self.target_type(t) == "minecraft:marker"
        {
            return Err(tr_error(
                "commands.spectate.cannot_spectate",
                &[self.target_name(t)],
            ));
        }
        // A guest's camera is the hub's: the view moves in the guests' tick.
        let guest = match player {
            Target::Player => self.lan_acting,
            Target::Guest(conn) => Some(conn),
            _ => None,
        };
        match guest {
            Some(conn) => {
                let camera = target.and_then(|t| self.network_entity_id(t));
                self.cmds.camera_requests.push((conn, camera));
            }
            None => self.set_camera(target),
        }
        match target {
            Some(t) => {
                let name = self.target_name(t);
                self.feedback(Text::translate(
                    "commands.spectate.success.started",
                    &[name],
                ));
            }
            None => self.feedback(Text::translate("commands.spectate.success.stopped", &[])),
        }
        Ok(1)
    }
    /// `ServerPlayer.setCamera`: a new camera moves the player to it.
    pub(in crate::game) fn set_camera(&mut self, target: Option<Target>) {
        let target = target.filter(|t| *t != Target::Player);
        if self.cmds.camera == target {
            return;
        }
        self.cmds.camera = target;
        if let Some(t) = target
            && let Some(p) = self.target_position(t)
            && let Some(player) = self.player.as_mut()
        {
            player.position = horizon_core::geometry::Vec3::new(p[0], p[1], p[2]);
            self.previous_position = player.position;
        }
    }
    /// Per-tick server work of these commands: the delayed tick profiler
    /// start, queued messages and the spectator camera.
    pub(in crate::game) fn tick_command_extras(&mut self) {
        if self.cmds.profiler_delay {
            self.cmds.profiler_delay = false;
            self.cmds.profiler = Some((Instant::now(), self.ticks));
        }
        // `MinecraftServer.createProfiler`: a `/perf start` begins with
        // this tick (`willStartRecordingMetrics`).
        if let Some(start) = self.cmds.perf_delay.take() {
            self.cmds.perf = Some(PerfRecording {
                started: Instant::now(),
                ticks: self.ticks,
                source: start.source,
                console: start.console,
                rcon: start.rcon,
                kill: false,
            });
        }
        // `ActiveMetricsRecorder.endTick`: the recording ends here, at
        // the tick's end — its ten seconds (`PROFILING_MAX_DURATION_SECONDS`)
        // run out, or `/perf stop` set the kill switch (`end()`).
        if self.cmds.perf.as_ref().is_some_and(|rec| {
            rec.kill || rec.started.elapsed() >= Duration::from_secs(10)
        }) {
            self.finish_perf_recording();
        }
        self.tick_profile_fetches();
        self.tick_camera();
        self.tick_waypoints();
    }
    /// The camera part of `ServerPlayer.tick`: follow a living camera, drop a
    /// removed one, and stop when the player sneaks or leaves spectator mode.
    fn tick_camera(&mut self) {
        let Some(t) = self.cmds.camera else {
            return;
        };
        if !self.spectator() {
            self.set_camera(None);
            return;
        }
        let sneaking = self.keys.held(Action::Sneak) && self.screen == super::Screen::Playing;
        match self.target_position(t) {
            Some(p) if !sneaking => {
                let rot = self.target_rotation(t);
                if let Some(player) = self.player.as_mut() {
                    player.position = horizon_core::geometry::Vec3::new(p[0], p[1], p[2]);
                }
                self.yaw = rot[0];
                self.pitch = rot[1];
            }
            _ => self.set_camera(None),
        }
    }

    // ---- /waypoint ------------------------------------------------------

    /// A guest's body is only `Player` during its turn; retained command state
    /// must use its connection so the next server tick still finds that body.
    pub(super) fn waypoint_target(&self, t: Target) -> Target {
        match t {
            Target::Player => self.lan_acting.map_or(t, Target::Guest),
            _ => t,
        }
    }

    /// A living entity's `waypoint_transmit_range` (`isTransmittingWaypoint`).
    fn transmit_range(&mut self, t: Target) -> f64 {
        if matches!(t, Target::Guest(_)) {
            return self
                .for_player(t, |g| g.transmit_range(Target::Player))
                .unwrap_or(0.0);
        }
        if t == Target::Player {
            return self
                .player
                .as_mut()
                .and_then(|p| {
                    let k = p.attributes.key("minecraft:waypoint_transmit_range")?;
                    p.attributes
                        .value(Some(k), horizon_world::attribute_map::ValueKind::Computed)
                        .ok()
                })
                .unwrap_or(0.0);
        }
        let catalog = self.motion.attributes.clone();
        let Some(key) = catalog.id("minecraft:waypoint_transmit_range") else {
            return 0.0;
        };
        match self.cmds.attributes.get_mut(&t) {
            Some(map) => map.value(key).unwrap_or(0.0),
            None => 0.0,
        }
    }
    /// `ServerWaypointManager.transmitters()`: the tracked set. The player
    /// joins tracked when transmitting; a changed range takes effect when the
    /// entity next ticks (`LivingEntity.onAttributeUpdated`), and
    /// `/waypoint modify` re-tracks its waypoint whatever its range.
    fn refresh_waypoint_transmitters(&mut self) {
        let mut tracked = self.cmds.waypoints.take().unwrap_or_else(|| {
            if self.transmit_range(Target::Player) > 0.0 {
                vec![self.waypoint_target(Target::Player)]
            } else {
                Vec::new()
            }
        });
        tracked.retain(|t| self.target_position(*t).is_some());
        self.cmds.waypoints = Some(tracked);
    }

    fn waypoint_transmitters(&mut self) -> Vec<Target> {
        self.refresh_waypoint_transmitters();
        self.cmds
            .waypoints
            .as_deref()
            .unwrap_or_default()
            .iter()
            .copied()
            .map(|t| match t {
                Target::Guest(conn) if self.lan_acting == Some(conn) => Target::Player,
                _ => t,
            })
            .collect()
    }
    /// The waypoint part of a living entity's tick: dirty transmit ranges
    /// track or untrack it.
    pub(in crate::game) fn tick_waypoints(&mut self) {
        let dirty = std::mem::take(&mut self.cmds.waypoint_dirty);
        if dirty.is_empty() {
            return;
        }
        self.refresh_waypoint_transmitters();
        for t in dirty {
            let on = self.transmit_range(t) > 0.0;
            if let Some(tracked) = self.cmds.waypoints.as_mut() {
                tracked.retain(|x| *x != t);
                if on {
                    tracked.push(t);
                }
            }
        }
    }
    pub(in crate::game) fn waypoint_icon(&self, t: Target) -> Icon {
        match self.waypoint_target(t) {
            Target::Guest(conn) => self.command_guest(conn).map(|g| &g.waypoint_icon),
            other => self.cmds.waypoint_icons.get(&other),
        }
        .cloned()
        .unwrap_or_default()
    }
    /// `WaypointArgument.getWaypoint`.
    fn waypoint_arg(&mut self, ctx: &Context) -> R<Target> {
        let t = self.one_entity(ctx, "waypoint", false)?;
        if !self.is_living(t) {
            return Err(err("argument.waypoint.invalid", &[]));
        }
        Ok(t)
    }
    fn is_living(&self, t: Target) -> bool {
        matches!(t, Target::Player | Target::Mob(_) | Target::Stand(_))
    }
    pub(super) fn cmd_waypoint(&mut self, id: &str, ctx: &Context) -> R<i32> {
        if id == "waypoint.list" {
            let dimension = self.dim.id();
            let waypoints = self.waypoint_transmitters();
            if waypoints.is_empty() {
                self.feedback(Text::translate(
                    "commands.waypoint.list.empty",
                    &[Text::literal(dimension)],
                ));
                return Ok(0);
            }
            let mut names = Text::empty();
            for (i, t) in waypoints.iter().enumerate() {
                if i > 0 {
                    names.push(", ");
                }
                let pos = self
                    .target_position(*t)
                    .unwrap_or_default()
                    .map(|v| v.floor() as i32);
                let color = self.waypoint_icon(*t).color.unwrap_or(-1) as u32 & 0xFF_FFFF;
                let style = Style {
                    color: Some(color),
                    click: Some(text::ClickEvent::SuggestCommand(format!(
                        "/execute in {dimension} run tp @s {} {} {}",
                        pos[0], pos[1], pos[2]
                    ))),
                    hover: Some(std::sync::Arc::new(Text::translate(
                        "chat.coordinates.tooltip",
                        &[],
                    ))),
                    ..Style::default()
                };
                // getFeedbackDisplayName().copy().withStyle(color): the
                // waypoint colour replaces the team colour of the name.
                let name = match (
                    *t,
                    self.score
                        .board
                        .players_team(super::super::chat::PLAYER_NAME),
                ) {
                    (Target::Player, Some(team)) => {
                        let mut n = Text::empty();
                        n.push(horizon_client::scoreboard::comp_text(&team.prefix));
                        n.push(super::super::chat::PLAYER_NAME);
                        n.push(horizon_client::scoreboard::comp_text(&team.suffix));
                        n
                    }
                    _ => self.target_name(*t),
                };
                names.push(name.with_style(&style));
            }
            let n = waypoints.len() as i32;
            self.feedback(Text::translate(
                "commands.waypoint.list.success",
                &[num(n), Text::literal(dimension), names],
            ));
            return Ok(n);
        }
        let t = self.waypoint_arg(ctx)?;
        let mut icon = self.waypoint_icon(t);
        let style_literal = ctx.literals.iter().any(|l| l == "style");
        let message = if style_literal {
            icon.style = if ctx.literals.iter().any(|l| l == "reset") {
                Icon::default().style
            } else {
                let Some(Arg::Resource(style)) = ctx.get("style") else {
                    return Err(err("argument.id.invalid", &[]));
                };
                Identifier::parse(style).map_err(|_| err("argument.id.invalid", &[]))?
            };
            Text::translate("commands.waypoint.modify.style", &[])
        } else if ctx.literals.iter().any(|l| l == "reset") {
            icon.color = None;
            Text::translate("commands.waypoint.modify.color.reset", &[])
        } else if ctx.literals.iter().any(|l| l == "hex") {
            let rgb = match ctx.get("color") {
                Some(Arg::Int(v)) => *v,
                _ => 0,
            };
            icon.color = Some(rgb);
            let hex = format!("{:06X}", rgb as u32 & 0xFF_FFFF);
            Text::translate(
                "commands.waypoint.modify.color",
                &[Text::colored(hex, rgb as u32 & 0xFF_FFFF)],
            )
        } else {
            let name = match ctx.get("color") {
                Some(Arg::Str(s)) => s.clone(),
                _ => "white".into(),
            };
            let rgb = text::named_color(&name).unwrap_or(0xFF_FFFF);
            icon.color = Some(rgb as i32);
            Text::translate(
                "commands.waypoint.modify.color",
                &[Text::colored(name, rgb)],
            )
        };
        self.set_waypoint_icon(t, icon);
        self.feedback(message);
        Ok(0)
    }
    /// `WaypointCommand.mutateIcon`: untrack, change, track again.
    pub(in crate::game) fn set_waypoint_icon(&mut self, t: Target, icon: Icon) {
        let t = self.waypoint_target(t);
        if let Target::Guest(conn) = t {
            // The guest's saved compound is lent out during a turn. Project the live
            // icon when saving the guest, not into whichever compound is here now.
            if let Some(host) = self.lan.as_mut() {
                host.hub.update_guest(conn, |g| g.waypoint_icon = icon);
            }
        } else {
            if t == Target::Player {
                Self::save_waypoint_icon(&icon, &mut self.level.player_extra);
            }
            self.cmds.waypoint_icons.insert(t, icon);
        }
        self.refresh_waypoint_transmitters();
        if let Some(tracked) = self.cmds.waypoints.as_mut() {
            tracked.retain(|x| *x != t);
            tracked.push(t);
        }
    }

    // ---- /dialog --------------------------------------------------------

    pub(super) fn cmd_dialog(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let targets = self.entities(ctx, "targets", true)?;
        let n = targets.len() as i32;
        if id == "dialog.show" {
            let Some(Arg::Resource(dialog)) = ctx.get("dialog").cloned() else {
                return Ok(0);
            };
            self.show_dialog_to(&targets, &dialog);
        } else {
            self.clear_dialog_to(&targets);
        }
        let (single, multiple) = if id == "dialog.show" {
            (
                "commands.dialog.show.single",
                "commands.dialog.show.multiple",
            )
        } else {
            (
                "commands.dialog.clear.single",
                "commands.dialog.clear.multiple",
            )
        };
        let message = if n == 1 {
            Text::translate(single, &[self.target_name(targets[0])])
        } else {
            Text::translate(multiple, &[num(n)])
        };
        self.feedback(message);
        Ok(n)
    }

    // ---- /posteffect ----------------------------------------------------

    /// `ServerPlayer.postEffects` of a player target: a connected player's
    /// (told to their client at the end of their tick), or the host's own.
    fn post_effects_of(&self, t: Target) -> Vec<String> {
        let conn = match t {
            Target::Guest(conn) => Some(conn),
            Target::Player => self.lan_acting,
            _ => return Vec::new(),
        };
        match conn {
            Some(conn) => self
                .command_guest(conn)
                .map(|g| g.post_effects.clone())
                .unwrap_or_default(),
            None => self.cmds.post_effects.clone(),
        }
    }

    /// Changes a player target's `postEffects`; whether `change` did, which
    /// sets `postEffectsDirty` for the packet.
    fn change_post_effects(
        &mut self,
        t: Target,
        change: impl FnOnce(&mut Vec<String>) -> bool,
    ) -> bool {
        let conn = match t {
            Target::Guest(conn) => Some(conn),
            Target::Player => self.lan_acting,
            _ => return false,
        };
        match conn {
            Some(conn) => self
                .lan
                .as_mut()
                .and_then(|h| {
                    h.hub.update_guest(conn, |g| {
                        let changed = change(&mut g.post_effects);
                        g.post_effects_dirty |= changed;
                        changed
                    })
                })
                .unwrap_or(false),
            None => change(&mut self.cmds.post_effects),
        }
    }

    pub(super) fn cmd_posteffect(&mut self, id: &str, ctx: &Context) -> R<i32> {
        if id == "posteffect.list" {
            let t = self.one_entity(ctx, "target", true)?;
            let name = self.target_name(t);
            let effects = self.post_effects_of(t);
            if effects.is_empty() {
                self.feedback(Text::translate("commands.posteffect.list.empty", &[name]));
            } else {
                self.feedback(Text::translate(
                    "commands.posteffect.list.success",
                    &[name, num(effects.len()), Text::literal(effects.join(", "))],
                ));
            }
            return Ok(effects.len() as i32);
        }
        let targets = self.entities(ctx, "targets", true)?;
        let effect = match ctx.get("posteffect") {
            Some(Arg::Resource(s)) => s.clone(),
            _ => String::new(),
        };
        let mut changed: Vec<Target> = Vec::new();
        for t in &targets {
            let done = self.change_post_effects(*t, |list| match id {
                // ServerPlayer.addPostEffect.
                "posteffect.add" => {
                    if list.contains(&effect) {
                        false
                    } else {
                        list.push(effect.clone());
                        true
                    }
                }
                // ServerPlayer.removePostEffect.
                "posteffect.remove" => match list.iter().position(|e| *e == effect) {
                    Some(i) => {
                        list.remove(i);
                        true
                    }
                    None => false,
                },
                // ServerPlayer.clearPostEffects.
                _ => !std::mem::take(list).is_empty(),
            });
            if done {
                changed.push(*t);
            }
        }
        let key = id.trim_start_matches("posteffect.");
        if changed.is_empty() {
            return Err(err(&format!("commands.posteffect.{key}.failed"), &[]));
        }
        let n = changed.len() as i32;
        let effect_text = Text::literal(effect);
        let message = match (key, n) {
            ("clear", 1) => Text::translate(
                "commands.posteffect.clear.success.single",
                &[self.target_name(changed[0])],
            ),
            ("clear", _) => {
                Text::translate("commands.posteffect.clear.success.multiple", &[num(n)])
            }
            (_, 1) => Text::translate(
                &format!("commands.posteffect.{key}.success.single"),
                &[effect_text, self.target_name(changed[0])],
            ),
            _ => Text::translate(
                &format!("commands.posteffect.{key}.success.multiple"),
                &[effect_text, num(n)],
            ),
        };
        self.feedback(message);
        Ok(n)
    }

    // ---- /test ----------------------------------------------------------

    /// `TestCommand`: running, resetting and clearing tests is
    /// `test_runs`; `locate`, `pos` and `create` are `test_locate`.
    pub(super) fn cmd_test(&mut self, id: &str, ctx: &Context) -> R<i32> {
        match id {
            "test.run" | "test.run.found" | "test.clear" | "test.stop" => {
                self.cmd_test_runs(id, ctx)
            }
            "test.verify" => self.test_verify(ctx),
            "test.create" => self.test_create(ctx),
            "test.locate" => self.test_locate(ctx),
            _ => self.test_show_pos(ctx),
        }
    }
    /// `Entity.pick(10, 1, false)`: the first non-air block on the view ray,
    /// else the block at the ray's end.
    pub(super) fn test_pick_block(&self) -> [i32; 3] {
        use horizon_core::{
            geometry::{Vec3, traverse_blocks},
            position::BlockPos,
        };
        let Some(p) = self.player.as_ref() else {
            return [0; 3];
        };
        let eye = Vec3::new(
            p.position.x,
            p.position.y + f64::from(p.dimensions.eye_height),
            p.position.z,
        );
        let (yaw, pitch) = (
            f64::from(self.yaw).to_radians(),
            f64::from(self.pitch).to_radians(),
        );
        let dir = [
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        ];
        let end = Vec3::new(
            eye.x + dir[0] * 10.0,
            eye.y + dir[1] * 10.0,
            eye.z + dir[2] * 10.0,
        );
        let hit = traverse_blocks(eye, end, 256, |b: BlockPos| {
            let state = self.world.block(b.x, b.y, b.z);
            (!self.res.facts().is_air(state)).then_some([b.x, b.y, b.z])
        });
        hit.ok().flatten().unwrap_or([
            end.x.floor() as i32,
            end.y.floor() as i32,
            end.z.floor() as i32,
        ])
    }

    // ---- /kick ----------------------------------------------------------

    /// `KickCommand.kickPlayers`: the players the selector finds, only on a
    /// published world, and the owner never.
    pub(super) fn cmd_kick(&mut self, ctx: &Context) -> R<i32> {
        let selector = match ctx.get("targets") {
            Some(Arg::Entity(s)) => Some(s.clone()),
            _ => None,
        };
        // EntityArgument.getPlayers, and its not-found error, run before the
        // published check.
        let mut targets = self.entities(ctx, "targets", true).unwrap_or_default();
        // A connectionless player a mod made (`Host::fake_player`) is no
        // selector's player (`PlayerList`), though `/kick` reaches it as it
        // reaches a guest. For a named target this is only a fallback: when
        // the selector already found a real player of that name, a fake
        // sharing the name is a different identity and is not kicked too.
        let named_hit = selector
            .as_ref()
            .is_some_and(|s| s.player_name.is_some())
            && !targets.is_empty();
        if let (Some(s), false) = (&selector, named_hit) {
            targets.extend(
                self.lan
                    .iter()
                    .flat_map(|lan| lan.hub.guests.iter())
                    .filter(|g| g.is_fake())
                    .filter(|g| match &s.player_name {
                        Some(name) => g.name.eq_ignore_ascii_case(name),
                        None => s.kind == 'a' || s.kind == 'e',
                    })
                    .map(|g| Target::Guest(g.conn)),
            );
        }
        if targets.is_empty() {
            return Err(err("argument.entity.notfound.player", &[]));
        }
        if self.lan.is_none() || (self.serving() && self.published_port().is_none()) {
            return Err(err("commands.kick.singleplayer.failed", &[]));
        }
        let reason_raw = match ctx.get("reason") {
            Some(Arg::Str(s)) => Some(s.clone()),
            _ => None,
        };
        let reason = match &reason_raw {
            Some(raw) => self.expand_selectors(raw),
            None => Text::translate("multiplayer.disconnect.kicked", &[]),
        };
        let tag = match &reason_raw {
            Some(_) => horizon_core::nbt::Tag::String(reason.plain().as_str().into()),
            None => horizon_core::nbt::Tag::compound([(
                "translate",
                horizon_core::nbt::Tag::String("multiplayer.disconnect.kicked".into()),
            )]),
        };
        let mut count = 0;
        for target in targets {
            // A target is a guest of the hub: the one whose turn it is for the
            // player in place, and none while the host's own player is in
            // place (a LAN world's is the singleplayer owner).
            let conn = match target {
                Target::Guest(conn) => Some(conn),
                Target::Player => self.lan_acting,
                _ => None,
            };
            let Some(conn) = conn else { continue };
            let Some((name, uuid)) = self.command_guest(conn).map(|g| (g.name.clone(), g.uuid))
            else {
                continue;
            };
            // KickCommand.kickPlayers: `isSingleplayerOwner` is never kicked,
            // and a selector that found only them fails as if it found nobody.
            if self
                .lan
                .as_ref()
                .is_some_and(|l| l.hub.singleplayer_owner == Some(uuid))
            {
                continue;
            }
            if self.is_dedicated_server() {
                // The dedicated server's kick event, as its console recorded
                // it (`Game::kick_conn`).
                self.kick_conn(conn, tag.clone());
            } else if let Some(lan) = self.lan.as_mut() {
                lan.hub.kick(conn, tag.clone());
            }
            // `KickCommand.kickPlayers` names them by `Player.getDisplayName`.
            self.feedback(Text::translate(
                "commands.kick.success",
                &[self.player_text(&name, uuid), reason.clone()],
            ));
            count += 1;
        }
        if count == 0 {
            return Err(err("commands.kick.owner.failed", &[]));
        }
        Ok(count)
    }

    // ---- /fetchprofile --------------------------------------------------

    /// `FetchProfileCommand.resolveName` and `resolveId`: the lookup runs on
    /// background threads (`Util.nonCriticalIoPool`, here the cached profile
    /// resolver's), and the answer is reported by a later tick;
    /// `printForEntity` reports an avatar's own profile at once.
    pub(super) fn cmd_fetchprofile(&mut self, ctx: &Context) -> R<i32> {
        if ctx.literals.iter().any(|l| l == "name") {
            let name = match ctx.get("name") {
                Some(Arg::Str(s)) => s.clone(),
                _ => String::new(),
            };
            self.cmds.profile_fetches.push(ProfileFetch {
                key: NameOrId::Name(name.clone()),
                kind: "name",
                argument: Text::literal(name),
                source: self.command_source,
            });
            return Ok(1);
        }
        if ctx.literals.iter().any(|l| l == "id") {
            let id = match ctx.get("id") {
                Some(Arg::Str(s)) => horizon_core::text::parse_java_uuid(s),
                _ => None,
            }
            .unwrap_or_default();
            // `Component.translationArg(id)`: the UUID's string form.
            self.cmds.profile_fetches.push(ProfileFetch {
                key: NameOrId::Id(id),
                kind: "id",
                argument: Text::literal(horizon_protocol::crypto::uuid_string(id)),
                source: self.command_source,
            });
            return Ok(1);
        }
        let t = self.one_entity(ctx, "entity", false)?;
        self.print_for_entity(t)
    }
    /// `FetchProfileCommand.printForEntity`: an avatar (a player or a
    /// mannequin) reports its own profile; any other entity has none.
    fn print_for_entity(&mut self, t: Target) -> R<i32> {
        if !self.print_for_avatar(t) {
            return Err(tr_error(
                "commands.fetchprofile.no_profile",
                &[self.target_name(t)],
            ));
        }
        Ok(1)
    }
    /// `Avatar.getProfile` as `ResolvableProfile.CODEC` encodes it, or None for
    /// an entity that is no avatar. A player's is its resolved login profile
    /// (`ResolvableProfile.createResolved(getGameProfile())`: id, name and the
    /// skin's signed properties); a mannequin's is the `DATA_PROFILE` it was
    /// given, as it saves it (`{}` for `DEFAULT_PROFILE`).
    pub(super) fn avatar_profile(&self, t: Target) -> Option<Tag> {
        // A guest's `getGameProfile`: the properties its player list entry publishes, which
        // for the integrated server's owner (who logs in with none) are the signed-in
        // account's, with a mod's overrides by name.
        let guest_profile = |conn: u32| {
            let host = self.lan.as_ref()?;
            let i = host.hub.guests.iter().position(|g| g.conn == conn)?;
            let g = &host.hub.guests[i];
            Some(ResolvedProfile {
                id: g.uuid,
                name: g.name.clone(),
                properties: host
                    .hub
                    .listed_profile_properties(i)
                    .into_iter()
                    .map(|p| (p.name, p.value, p.signature))
                    .collect(),
            })
        };
        let profile = match t {
            // The player in place: a guest's own login profile while their
            // command runs.
            Target::Player => match self.lan_acting.and_then(guest_profile) {
                Some(profile) => profile,
                None => ResolvedProfile {
                    id: horizon_client::lan::playerdata::ints_uuid(self.acting_uuid()),
                    name: self.acting_player_name().to_owned(),
                    properties: Vec::new(),
                },
            },
            Target::Guest(conn) => guest_profile(conn)?,
            Target::Mob(id) => {
                let m = self.mobs.iter().find(|m| m.id == id)?;
                if m.species() != horizon_client::mobs::Species::Mannequin {
                    return None;
                }
                return Some(m.profile.as_ref().map_or_else(
                    || Tag::Compound(Default::default()),
                    horizon_client::entity_nbt::profile_nbt,
                ));
            }
            _ => return None,
        };
        Some(encode_profile(&profile))
    }
    /// `FetchProfileCommand.printForAvatar`: an avatar's own profile under its
    /// display name (`Avatar.getDisplayName`), reported as
    /// `reportResolvedProfile` does. False for an entity that is no avatar.
    pub(super) fn print_for_avatar(&mut self, t: Target) -> bool {
        let Some(profile) = self.avatar_profile(t) else {
            return false;
        };
        let name = self.target_name(t);
        self.report_resolved_profile("commands.fetchprofile.entity.success", name, profile);
        true
    }
    /// The answers of the profile lookups that have come in
    /// (`server.execute(() -> result.ifPresentOrElse(...))`).
    /// Whether a `/fetchprofile` lookup is still in flight (the command
    /// harness waits for them, as vanilla's oracle resolves at once).
    pub(in crate::game) fn profile_fetches_pending(&mut self) -> bool {
        let mut resolver = self.skin_profiles.borrow_mut();
        self.cmds
            .profile_fetches
            .iter()
            .any(|f| matches!(resolver.state_for_game(&f.key), Resolve::Pending))
    }
    fn tick_profile_fetches(&mut self) {
        let fetches = std::mem::take(&mut self.cmds.profile_fetches);
        for fetch in fetches {
            let state = self.skin_profiles.borrow_mut().state_for_game(&fetch.key);
            match state {
                Resolve::Pending => self.cmds.profile_fetches.push(fetch),
                Resolve::Done(result) => {
                    let outer = std::mem::replace(&mut self.command_source, fetch.source);
                    match result {
                        Some(profile) => self.report_resolved_profile(
                            &format!("commands.fetchprofile.{}.success", fetch.kind),
                            fetch.argument,
                            encode_profile(&profile),
                        ),
                        None => self.command_failure(Text::translate(
                            &format!("commands.fetchprofile.{}.failure", fetch.kind),
                            &[fetch.argument],
                        )),
                    }
                    self.command_source = outer;
                }
            }
        }
    }
    /// The profile of the guest `conn`, a player an operator picked with
    /// `include_data` (`handlePickItemFromEntity` calls `printForAvatar`).
    pub(in crate::game) fn report_guest_avatar_profile(&mut self, conn: u32) {
        self.print_for_avatar(Target::Guest(conn));
    }
    /// `FetchProfileCommand.reportResolvedProfile`: the profile as
    /// `ResolvableProfile.CODEC` encodes it (`id`, `name`, and `properties`
    /// only when there are some), four clickable actions and the head object,
    /// sent with `sendSuccess(..., false)`.
    fn report_resolved_profile(&mut self, message_id: &str, argument: Text, profile_tag: Tag) {
        let json = horizon_client::scoreboard::tag_to_json(&profile_tag);
        let fallback = head_fallback(&profile_tag);
        let encoded_profile = snbt::to_snbt(&profile_tag);
        // `Component.object(new PlayerSprite(profile, true))`, encoded: `hat`
        // is left out at its default.
        let encoded_component = snbt::to_snbt(&Tag::compound([("player", profile_tag)]));
        let head = Text::styled(
            "\u{FFFC}",
            Style {
                inline_object: Some(InlineObject::Player {
                    profile: json.into(),
                    hat: true,
                    fallback,
                }),
                ..Style::default()
            },
        );
        let item = |key: &str, args: &[Text], click: ClickEvent| {
            let inner = Text::translate(key, args)
                .with_color(text::GREEN)
                .with_style(&Style {
                    click: Some(click),
                    ..Style::default()
                });
            Text::translate("chat.square_brackets", &[inner])
        };
        let mut clickable = item(
            "commands.fetchprofile.copy_component",
            &[],
            ClickEvent::CopyToClipboard(encoded_profile.clone()),
        );
        clickable.push(" ");
        clickable.push(item(
            "commands.fetchprofile.give_item",
            &[],
            ClickEvent::RunCommand(format!(
                "give @s minecraft:player_head[profile={encoded_profile}]"
            )),
        ));
        clickable.push(" ");
        clickable.push(item(
            "commands.fetchprofile.summon_mannequin",
            &[],
            ClickEvent::RunCommand(format!(
                "summon minecraft:mannequin ~ ~ ~ {{profile:{encoded_profile}}}"
            )),
        ));
        clickable.push(" ");
        clickable.push(item(
            "commands.fetchprofile.copy_text",
            &[head.with_color(text::WHITE)],
            ClickEvent::CopyToClipboard(encoded_component),
        ));
        self.feedback_unbroadcast(Text::translate(message_id, &[argument, clickable]));
    }

    // ---- /publish, /unpublish -------------------------------------------

    /// `PublishCommand.publish` with `IntegratedServer.publishServer`.
    pub(super) fn cmd_publish(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::publish::publish(self, ctx)
    }
    pub(super) fn cmd_unpublish(&mut self) -> R<i32> {
        horizon_gameplay::commands::publish::unpublish(self)
    }

    // ---- /debug, /jfr, /version -----------------------------------------

    pub(super) fn cmd_debug(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::profiler::debug(self, ctx)
    }
    /// `DebugCommand.TraceCustomExecutor`: run the functions with a tracer
    /// writing to `debug/debug-trace-<time>.txt`.
    pub(super) fn cmd_debug_function(&mut self, ctx: &Context) -> R<i32> {
        if !self.exec.functions.is_empty() {
            return Err(err("commands.debug.function.noRecursion", &[]));
        }
        let Some(Arg::Resource(id)) = ctx.get("name").cloned() else {
            return Ok(0);
        };
        let functions = self.functions_named(&id)?;
        let output = format!("debug-trace-{}.txt", filename_date_time());
        let dir = std::env::current_dir().unwrap_or_default().join("debug");
        let mut trace = String::new();
        let mut total = 0;
        let mut traced: Vec<String> = Vec::new();
        for f in &functions {
            let lines = match f.instantiate(None) {
                Ok(lines) => lines,
                Err((key, args)) => {
                    let args: Vec<&dyn std::fmt::Display> =
                        args.iter().map(|s| s as &dyn std::fmt::Display).collect();
                    let reason = Text::tr(&key, &args);
                    self.command_failure(Text::translate(
                        "commands.function.instantiationFailure",
                        &[Text::literal(f.id.clone()), reason],
                    ));
                    continue;
                }
            };
            total += lines.len() as i32;
            traced.push(f.id.clone());
            trace.push_str(&f.id);
            trace.push('\n');
            self.trace_function(&f.id, &lines, 0, &mut trace);
        }
        let written = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(dir.join(&output), trace))
            .is_ok();
        if !written {
            self.command_failure(Text::translate("commands.debug.function.traceFailed", &[]));
        }
        let message = if traced.len() == 1 {
            Text::translate(
                "commands.debug.function.success.single",
                &[
                    num(total),
                    Text::literal(traced[0].clone()),
                    Text::literal(output),
                ],
            )
        } else {
            Text::translate(
                "commands.debug.function.success.multiple",
                &[num(total), num(traced.len()), Text::literal(output)],
            )
        };
        self.feedback(message);
        Ok(total)
    }
    /// The tracer's `[F]`/`[C]` lines for one function, running its commands.
    fn trace_function(&mut self, id: &str, lines: &[String], depth: usize, out: &mut String) {
        let indent = |d: usize| "    ".repeat(d + 1);
        out.push_str(&format!("{}[F] {id} size={}\n", indent(depth), lines.len()));
        let source = super::execute::Source {
            silent: true,
            ..self.player_source()
        };
        for line in lines {
            out.push_str(&format!("{}[C] {line}", indent(depth + 1)));
            match self.execute_line(line, source) {
                Ok(v) => out.push_str(&format!(" -> {v}\n")),
                Err(e) => {
                    out.push('\n');
                    out.push_str(&format!("{}[E] {}", indent(depth + 2), e.message.plain()));
                }
            }
        }
    }

    /// `/jfr start|stop` (JfrCommand). Horizon has no JVM flight recorder:
    /// the recording is its own tick timing, dumped as JSON.
    pub(super) fn cmd_jfr(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::profiler::jfr(self, ctx)
    }

    /// `/perf start|stop` (PerfCommand, dedicated servers). Both return 0.
    /// `startProfilingDedicatedServer` asks only whether a recording is
    /// active (`isRecordingMetrics`): one still waiting for its first tick
    /// has not begun, so starting again merely replaces its consumers, and
    /// `stopProfilingDedicatedServer` before that tick fails notRunning
    /// while the pending start stands. `stopProfilingDedicatedServer`
    /// calls `finishRecordingMetrics`, whose `end()` only sets the kill
    /// switch: the recording — kill switch set or its stop asked twice —
    /// is still active until the tick's end finishes it, so a same-tick
    /// `/perf start` still fails alreadyRunning and a second stop still
    /// answers 0. The recording itself runs on the tick profiler's
    /// timing (Horizon has no metric samplers); the tick-end finish
    /// reports the run and saves the `debug/profiling` zip to the source
    /// that started it.
    pub(super) fn cmd_perf(&mut self, id: &str) -> R<i32> {
        if id == "perf.start" {
            if self.cmds.perf.is_some() {
                return Err(err("commands.perf.alreadyRunning", &[]));
            }
            // A guest's typed command runs with the guest's body swapped
            // in and `lan_acting` set, but no `command_source`: capture
            // falls back to the player-shaped source, so the recording
            // names the guest from `lan_acting` itself — the tick-end
            // lines go to that guest's connection, not the local chat.
            // Only then: an explicit source already names its guest —
            // `/execute as <guest B> run perf start` under guest A's turn
            // forks `with_source(Guest(B))` without entering B's turn,
            // and clobbering it with `lan_acting` (A) would send B's
            // lines to A. (A quiet guest's silent source behaves the
            // same: captured as-is, its lines stay suppressed.)
            let source = match self.command_source {
                Some(explicit) => explicit,
                None => {
                    let mut source = self.player_source();
                    if let Some(conn) = self.lan_acting {
                        source.entity = Some(Target::Guest(conn));
                    }
                    source
                }
            };
            self.cmds.perf_delay = Some(PerfStart {
                source,
                console: self.console_broadcast.is_some(),
                rcon: self.rcon_source,
            });
            self.feedback(Text::translate("commands.perf.started", &[]));
            return Ok(0);
        }
        let Some(rec) = self.cmds.perf.as_mut() else {
            return Err(err("commands.perf.notRunning", &[]));
        };
        rec.kill = true;
        Ok(0)
    }

    /// `ActiveMetricsRecorder.endTick`'s finish: `PerfCommand.whenStopped`
    /// then `saveResults`, at the tick's end. The lines are gathered
    /// under the starting source and then delivered on its own channel —
    /// there is no command running now to carry them: the console log
    /// for a console start, the guest's connection for a guest's, and
    /// the player's chat (an outer capture, else the local chat) for a
    /// player's. `commands.perf.reportFailed` is only for allocating
    /// the report name (`saveResults`' catch); a zip that cannot be
    /// written goes nowhere, as its exception propagates in vanilla.
    fn finish_perf_recording(&mut self) {
        let Some(rec) = self.cmds.perf.take() else {
            return;
        };
        let seconds = rec.started.elapsed().as_nanos() as f64 / 1.0e9;
        let ticks = self.ticks.saturating_sub(rec.ticks) as f64;
        let outer_source = self.command_source.replace(rec.source);
        let outer_capture = self.chat_capture.take();
        self.chat_capture = Some(Vec::new());
        // A console source accepts success whatever `send_command_feedback`
        // says (`console_line_telling` marks it for the command's run);
        // at the tick's end the mark has to be set again to gather its lines.
        let outer_console = rec
            .console
            .then(|| self.console_broadcast.replace(true))
            .flatten();
        self.feedback(Text::translate(
            "commands.perf.stopped",
            &[
                Text::literal(horizon_core::java_number::format_fixed(seconds, 2)),
                num(ticks as i64),
                Text::literal(horizon_core::java_number::format_fixed(
                    ticks / seconds,
                    2,
                )),
            ],
        ));
        match self.save_perf_report(seconds, ticks) {
            Ok(name) => self.feedback(Text::translate(
                "commands.perf.reportSaved",
                &[Text::literal(name)],
            )),
            Err(PerfReportError::NameAllocation) => {
                self.command_failure(Text::translate("commands.perf.reportFailed", &[]))
            }
            Err(PerfReportError::Write(e)) => {
                log::error!("Horizon: could not save the perf report: {e}");
            }
        }
        let lines = self.chat_capture.take().unwrap_or_default();
        self.chat_capture = outer_capture;
        self.command_source = outer_source;
        if rec.console {
            self.console_broadcast = outer_console;
        }
        self.deliver_perf_lines(&rec, lines);
    }

    /// The tick-end finish lines on the starting source's channel: see
    /// [`finish_perf_recording`](Self::finish_perf_recording).
    fn deliver_perf_lines(&mut self, rec: &PerfRecording, lines: Vec<Text>) {
        use horizon_protocol::packets::play::{Clientbound as C, SystemChat};

        if rec.rcon {
            // `RconConsoleSource` clears its buffer per command: the
            // tick-end lines were told to it after its command ended,
            // and are lost — the finish and its report still happened.
            return;
        }
        if rec.console {
            // `console_run_line` logs a console command's captured lines
            // the same way; at the tick's end no command owns the capture.
            for line in &lines {
                crate::game::dedicated::log(
                    "INFO",
                    &format!("System chat: {}", line.plain()),
                );
            }
            return;
        }
        if let Some(Target::Guest(conn)) = rec.source.entity
            && self.lan_acting != Some(conn)
            && let Some(host) = &self.lan
        {
            for line in &lines {
                host.hub.send_to(
                    conn,
                    &C::SystemChat(SystemChat {
                        content: horizon_client::lan::data::component_nbt(&line.component()),
                        overlay: false,
                    }),
                );
            }
            return;
        }
        match self.chat_capture.as_mut() {
            Some(capture) => capture.extend(lines),
            None => {
                for line in lines {
                    self.system_message_local(line);
                }
            }
        }
    }

    /// `PerfCommand.saveResults`: `debug/profiling/<date>-<level>-<version>.zip`,
    /// the name from `FileUtil.findAvailableName` (sanitized — dots
    /// included — with the ` (n)` counter), holding `system.txt` and the
    /// run's timing, and the file's name back. Horizon records no metric
    /// samplers, so the timing stands in for the recorder's file, as
    /// `/jfr`'s dump stands in for a JFR file; and `system.txt` carries
    /// `/version`'s lines where vanilla writes its `SystemReport`.
    fn save_perf_report(&self, seconds: f64, ticks: f64) -> Result<String, PerfReportError> {
        use horizon_core::version::VERSION_ID;

        let dir = std::env::current_dir()
            .map_err(|_| PerfReportError::NameAllocation)?
            .join("debug")
            .join("profiling");
        std::fs::create_dir_all(&dir).map_err(|_| PerfReportError::NameAllocation)?;
        let base = format!(
            "{}-{}-{VERSION_ID}",
            filename_date_time(),
            self.level.name
        );
        let name = crate::title::world_folder::available_file_name(&base, ".zip", |f| {
            dir.join(f).exists()
        })
        .ok_or(PerfReportError::NameAllocation)?;
        let mut system = String::new();
        for line in self.version_lines() {
            system.push_str(&line.plain());
            system.push('\n');
        }
        let timing = serde_json::json!({
            "environment": "server",
            "seconds": seconds,
            "ticks": ticks as u64,
        })
        .to_string();
        let write = |zip: &mut zip::ZipWriter<std::fs::File>| -> Result<(), String> {
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("system.txt", options)
                .map_err(|e| e.to_string())?;
            zip.write_all(system.as_bytes()).map_err(|e| e.to_string())?;
            zip.start_file("metrics.json", options)
                .map_err(|e| e.to_string())?;
            zip.write_all(timing.as_bytes()).map_err(|e| e.to_string())?;
            Ok(())
        };
        let mut zip = zip::ZipWriter::new(
            std::fs::File::create(dir.join(&name)).map_err(|e| PerfReportError::Write(e.to_string()))?,
        );
        write(&mut zip).map_err(PerfReportError::Write)?;
        zip.finish().map_err(|e| PerfReportError::Write(e.to_string()))?;
        Ok(name)
    }

    /// `VersionCommand.dumpVersion`'s lines: Horizon reports the version it
    /// implements.
    pub(in crate::game) fn version_lines(&self) -> Vec<Text> {
        horizon_gameplay::commands::version::version_lines(horizon_protocol::PROTOCOL_VERSION)
    }
    /// `VersionCommand`.
    pub(super) fn cmd_version(&mut self) -> R<i32> {
        horizon_gameplay::commands::version::version(self)
    }
}

impl Game<'_> {
    /// `ServerPlayer.openDialog` for every target of `/dialog show`: a guest
    /// is sent `ClientboundShowDialogPacket`, the window's own player opens
    /// the dialog on its screen.
    fn show_dialog_to(&mut self, targets: &[Target], dialog: &str) {
        let Some(holder) = self.dialog_holder(dialog) else {
            return;
        };
        self.send_dialog(targets, &holder);
    }
    /// `ServerPlayer.openDialog` for the dialog of a `show_dialog` click
    /// event (a sign's): a registry id or the dialog itself, opened for the
    /// player the game acts for.
    pub(in crate::game) fn show_click_dialog(&mut self, dialog: &horizon_core::nbt::Tag) {
        let holder = match dialog {
            horizon_core::nbt::Tag::String(id) => self.dialog_holder(&id.to_string_lossy()),
            direct => Some(DialogHolder::Direct(direct.clone())),
        };
        if let Some(holder) = holder {
            self.send_dialog(&[Target::Player], &holder);
        }
    }
    /// `ServerPlayer.openDialog` for each target: the packet to a guest, the
    /// screen to the window's own player.
    fn send_dialog(&mut self, targets: &[Target], holder: &DialogHolder) {
        let packet = C::ShowDialog(play::ShowDialog {
            dialog: holder.clone(),
        });
        for &t in targets {
            match t {
                Target::Player if self.lan_acting.is_some() => {
                    self.guest_packets.push(packet.clone());
                }
                Target::Player => self.show_play_dialog(holder),
                Target::Guest(conn) => {
                    if let Some(host) = self.lan.as_ref() {
                        host.hub.send_to(conn, &packet);
                    }
                }
                _ => {}
            }
        }
    }
    /// `ServerPlayer.closeDialog` for every target of `/dialog clear`.
    fn clear_dialog_to(&mut self, targets: &[Target]) {
        let packet = C::ClearDialog(Empty);
        for &t in targets {
            match t {
                Target::Player if self.lan_acting.is_some() => {
                    self.guest_packets.push(packet.clone());
                }
                Target::Player => self.clear_dialog(),
                Target::Guest(conn) => {
                    if let Some(host) = self.lan.as_ref() {
                        host.hub.send_to(conn, &packet);
                    }
                }
                _ => {}
            }
        }
    }
    /// `ServerPlayer.openDialog`'s dialog: an entry of the `minecraft:dialog`
    /// registry, or the dialog an inline `ResourceOrIdArgument` carries.
    fn dialog_holder(&self, dialog: &str) -> Option<DialogHolder> {
        let text = dialog.trim();
        if text.starts_with('{') {
            return horizon_client::command::snbt::parse_fully(text)
                .ok()
                .map(DialogHolder::Direct);
        }
        self.registry_dialog(text)
    }
    /// An entry of the `minecraft:dialog` registry, by its id written with or
    /// without its namespace.
    pub(in crate::game) fn registry_dialog(&self, text: &str) -> Option<DialogHolder> {
        let id = if text.contains(':') {
            text.to_owned()
        } else {
            format!("minecraft:{text}")
        };
        let index = self
            .ui
            .registries
            .ids("minecraft:dialog")
            .iter()
            .position(|name| *name == id);
        match index {
            Some(i) => Some(DialogHolder::Registry(i as i32)),
            None => {
                log::warn!("Horizon: no dialog {id} in the registry");
                None
            }
        }
    }
}

impl Game<'_> {
    /// `LivingEntity.readAdditionalSaveData`: a missing or invalid icon leaves the default.
    pub(in crate::game) fn waypoint_icon_from_saved(entity: Option<&Tag>) -> Option<Icon> {
        Icon::from_nbt(entity?.get(Icon::SAVE_KEY)?)
    }

    /// `LivingEntity.addAdditionalSaveData`: resetting the owner's icon removes the
    /// key without creating a player compound just to hold the default.
    fn save_waypoint_icon(icon: &Icon, entity: &mut Option<Tag>) {
        if let Some(value) = icon.to_nbt() {
            let tag = entity.get_or_insert_with(|| Tag::Compound(Default::default()));
            if let Tag::Compound(map) = tag {
                map.insert(Icon::SAVE_KEY.into(), value);
            }
        } else if let Some(Tag::Compound(map)) = entity {
            map.remove(&Icon::SAVE_KEY.into());
        }
    }
}

#[cfg(test)]
mod waypoint_icon_save_tests {
    use super::*;
    use crate::save::Level;

    fn icon(style: &str, color: Option<i32>) -> Icon {
        Icon {
            style: Identifier::parse(style).unwrap(),
            color,
        }
    }

    #[test]
    fn an_icon_set_by_waypoint_modify_survives_a_save_and_a_load() {
        let mut level = Level::default();
        Game::save_waypoint_icon(
            &icon("minecraft:bowtie", Some(0x00FF_0000)),
            &mut level.player_extra,
        );
        // The player's file: `locator_bar_icon` is `{style, color}`.
        let saved = level.player_tag();
        assert_eq!(
            saved.get("locator_bar_icon"),
            Some(&Tag::compound([
                ("style", Tag::String("minecraft:bowtie".into())),
                ("color", Tag::Int(0x00FF_0000)),
            ]))
        );
        // Loaded again: the same icon.
        assert_eq!(
            Game::waypoint_icon_from_saved(Some(&saved)),
            Some(icon("minecraft:bowtie", Some(0x00FF_0000)))
        );
    }

    #[test]
    fn a_style_alone_or_a_colour_alone_is_data_and_is_saved() {
        let mut only_style = None;
        Game::save_waypoint_icon(&icon("minecraft:bowtie", None), &mut only_style);
        let tag = only_style.unwrap();
        assert_eq!(
            tag.get("locator_bar_icon"),
            Some(&Tag::compound([(
                "style",
                Tag::String("minecraft:bowtie".into())
            )]))
        );
        let mut only_color = None;
        Game::save_waypoint_icon(&icon("minecraft:default", Some(7)), &mut only_color);
        assert_eq!(
            Game::waypoint_icon_from_saved(only_color.as_ref()),
            Some(icon("minecraft:default", Some(7)))
        );
    }

    #[test]
    fn a_player_with_no_icon_saves_no_key_and_a_reset_takes_it_out() {
        let mut level = Level::default();
        assert!(level.player_tag().get("locator_bar_icon").is_none());
        // The default icon on a player with no file writes nothing, not even a file.
        Game::save_waypoint_icon(&Icon::default(), &mut level.player_extra);
        assert!(level.player_extra.is_none());
        Game::save_waypoint_icon(&icon("minecraft:default", Some(1)), &mut level.player_extra);
        assert!(level.player_tag().get("locator_bar_icon").is_some());
        // `/waypoint modify ... reset` leaves the default icon: the key goes.
        Game::save_waypoint_icon(&Icon::default(), &mut level.player_extra);
        assert!(level.player_tag().get("locator_bar_icon").is_none());
    }

    #[test]
    fn a_save_without_the_key_or_with_a_broken_one_loads_the_default_icon() {
        assert_eq!(Game::waypoint_icon_from_saved(None), None);
        let none = Tag::compound([("Health", Tag::Float(20f32.to_bits()))]);
        assert_eq!(Game::waypoint_icon_from_saved(Some(&none)), None);
        // `style` is required by the codec.
        let no_style =
            Tag::compound([("locator_bar_icon", Tag::compound([("color", Tag::Int(5))]))]);
        assert_eq!(Game::waypoint_icon_from_saved(Some(&no_style)), None);
        // Invalid saved style text fails decode so loading falls back to the default icon.
        for bad_style in ["minecraft:UPPER", "..:default", "bad style"] {
            let bad = Tag::compound([(
                "locator_bar_icon",
                Tag::compound([
                    ("style", Tag::String(bad_style.into())),
                    ("color", Tag::Int(5)),
                ]),
            )]);
            assert_eq!(
                Game::waypoint_icon_from_saved(Some(&bad)),
                None,
                "invalid saved style {bad_style:?} should fall back to default"
            );
        }
        // Unqualified saved style normalizes to the default namespace.
        let unqualified = Tag::compound([(
            "locator_bar_icon",
            Tag::compound([("style", Tag::String("bowtie".into()))]),
        )]);
        assert_eq!(
            Game::waypoint_icon_from_saved(Some(&unqualified)),
            Some(icon("minecraft:bowtie", None))
        );
    }
}

#[cfg(test)]
#[path = "spectate_tests.rs"]
mod spectate_tests;

#[cfg(test)]
#[path = "perf_command_tests.rs"]
mod perf_command_tests;

#[cfg(test)]
mod kick_selector_tests;
