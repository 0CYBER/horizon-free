//! Agent observations are sampled on the game thread, between commands.
//! An integrated server runs independently and returns its own tick.
use super::{Game, event_loop::EventLoopCtl, input_trace::InputOrigin};
use horizon_client::Result;
use serde_json::{Value, json};
use std::path::Path;

fn screenshot_target(home: &Path, path: &Path) -> Result<()> {
    let dir = path.parent().ok_or("missing screenshot directory")?;
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let file = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if file.contains(':')
        || !file.ends_with(".png")
        || !dir.canonicalize()?.starts_with(home.canonicalize()?)
        || !matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Err("use a new .png file inside this session's home".into());
    }
    Ok(())
}

fn observation_options<'a>(args: &[&'a str]) -> Result<(&'a str, i32)> {
    let mut fields = None;
    let mut radius = None;
    for pair in args.chunks(2) {
        match pair {
            ["--fields", list] if fields.is_none() && !list.is_empty() => fields = Some(*list),
            ["--radius", n] if radius.is_none() => radius = Some(n.parse::<i32>()?),
            _ => return Err("observe [--fields LIST] [--radius 1..8]".into()),
        }
    }
    let radius = radius.unwrap_or(3);
    if !(1..=8).contains(&radius) {
        return Err("observe radius must be 1..8".into());
    }
    Ok((fields.unwrap_or("state,render"), radius))
}

impl Game<'_> {
    fn session_mods(&self) -> Vec<Value> {
        let applied = self.applied_mods();
        let refused = self.mods.refused.lock().unwrap();
        let content = self.mods.content_refused.lock().unwrap();
        mod_api::__private::loaded_mods()
            .iter()
            .map(|package| {
                let id = package.id();
                let row = self.settings.mods.installed.iter().find(|m| m.id == id);
                let rejected = content.iter().any(|(owner, _)| owner == id)
                    || refused
                        .iter()
                        .any(|jar| jar.owners.iter().any(|owner| owner == id))
                    || row.is_some_and(|m| m.problem.is_some());
                let code = package.kind() == mod_api::PackageKind::Code;
                let enabled = !rejected
                    && if code {
                        self.mods.code_owner_enabled(id)
                    } else {
                        applied.contains(id) || row.is_some_and(|m| m.dev)
                    };
                json!({"id":id, "version":package.version(), "side":package.side(),
                   "code":code, "enabled":enabled, "refused":rejected})
            })
            .collect()
    }

    /// A modded save must never start with a missing required mod, even on a
    /// slow controller. Leave the client at the title so hello can report why.
    pub(super) fn check_session_packages(&mut self) -> Result<()> {
        if self.missing_session_package()?.is_some() {
            self.options.world = None;
            self.options.server = None;
        }
        Ok(())
    }

    fn missing_session_package(&self) -> Result<Option<String>> {
        let required: Vec<String> =
            serde_json::from_str(&std::env::var("HORIZON_AGENT_REQUIRE_MODS")?)?;
        if required.is_empty() {
            return Ok(None);
        }
        let mods = self.session_mods();
        Ok(required
            .into_iter()
            .find(|id| !horizon_client::control::enabled_package(&mods, id)))
    }

    /// Title selection, control commands and deferred entry all converge
    /// here before touching a save or connecting to a server.
    pub(super) fn require_session_packages(&self) -> Result<()> {
        if self.options.agent_session.is_some()
            && let Some(id) = self.missing_session_package()?
        {
            return Err(
                format!("required mod {id} is missing, disabled or the wrong version").into(),
            );
        }
        Ok(())
    }

    pub(super) fn session_hello(&self, mut hello: Value) -> Value {
        if self.options.agent_session.is_some() {
            let rendered = self.options.agent_rendered() && self.renderer.is_some();
            hello["session_id"] = json!(std::env::var("HORIZON_AGENT_SESSION_ID").ok());
            hello["mode"] = json!(if self.options.agent_rendered() {
                "rendered"
            } else {
                "logic"
            });
            hello["mods"] = json!(self.session_mods());
            hello["capabilities"] = json!({
                "window":false, "physical_input":false, "system_clipboard":false, "audio_output":false,
                "virtual_input":true, "render":rendered, "screenshot":rendered,
                "ui":rendered, "viewport":rendered, "observe":true,
                "integrated_server": self.integrated.is_some(),
                "max_radius":8, "max_entities":128,
            });
        }
        hello
    }

    pub(super) fn action_stamp(&self) -> Value {
        json!({"tick":self.ticks, "frame":self.frames, "input_seq":self.input_trace.events()})
    }

    pub(super) fn note_button_cancel(
        &mut self,
        origin: InputOrigin,
        hook: &str,
        button: i32,
        pressed: bool,
    ) {
        if origin == InputOrigin::Agent && self.options.agent_session.is_some() {
            self.events.note(
                self.ticks,
                json!({
                    "event":"input-canceled", "hook":hook, "button":button, "pressed":pressed,
                    "input_seq":self.input_trace.events(), "frame":self.frames
                }),
            );
        }
    }

    /// The render request is installed on the client thread and consumed on a later
    /// draw. Reject a future sequence instead of returning an unrelated frame.
    pub(super) fn control_screenshot_path<'a>(&self, line: &'a str) -> Result<&'a str> {
        let mut path = line.trim_start()["screenshot".len()..].trim();
        if self.options.agent_session.is_some() {
            if let Some(args) = path.strip_prefix("--after-input ") {
                let (n, rest) = args
                    .trim_start()
                    .split_once(char::is_whitespace)
                    .ok_or("screenshot --after-input N PATH")?;
                if n.parse::<u64>()? > self.input_trace.events() {
                    return Err("input sequence not yet received by this session".into());
                }
                path = rest.trim();
            }
            screenshot_target(&std::env::current_dir()?, Path::new(path))?;
        }
        Ok(path)
    }

    pub(super) fn session_restriction(&self, words: &[&str]) -> Result<Option<&'static str>> {
        if self.options.headless
            && (matches!(
                words[0],
                "screenshot"
                    | "panorama"
                    | "screenshot-sequence"
                    | "render-capture"
                    | "export"
                    | "viewport"
                    | "gpu-passes"
            ) || words.starts_with(&["wait-for", "widget"]))
        {
            return Ok(Some("this command needs a rendered viewport"));
        }
        if self.options.agent_session.is_none() {
            return Ok(None);
        }
        match words[0] {
            "open"
                if !words
                    .get(1)
                    .is_some_and(|name| super::launch_options::session_world(name)) =>
            {
                return Err("use one world folder inside the session".into());
            }
            "profile" if words.contains(&"--bench") => {
                return Ok(Some(
                    "external benchmark files are unavailable in a session",
                ));
            }
            "trace" => {
                if let Some(&file) = words.get(1)
                    && file != "stop"
                    && (!file.starts_with("agent-")
                        || !file.ends_with(".hzperf")
                        || !super::launch_options::session_world(file)
                        || !matches!(Path::new(file).symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound))
                {
                    return Err("trace needs a fresh agent-NAME.hzperf in this session".into());
                }
            }
            "record-replay" | "repro-export" => {
                // Names resolve under recordings/. Let Horizon select its own
                // output in repro/ instead of accepting a destination path.
                if words[1..].iter().any(|arg| {
                    !super::launch_options::session_world(arg)
                        || arg.ends_with([' ', '.'])
                        || arg.ends_with(".zip")
                }) {
                    return Err("use a session recording name without a path".into());
                }
            }
            "panorama"
            | "screenshot-sequence"
            | "render-capture"
            | "export"
            | "connect"
            | "friends"
            | "lan"
            | "audio" => {
                return Ok(Some("this command is unavailable in an isolated session"));
            }
            _ => {}
        }
        Ok(None)
    }

    pub(super) fn resize_viewport(
        &mut self,
        args: &[&str],
        event_loop: &dyn EventLoopCtl,
    ) -> Result<Value> {
        if !self.options.agent_rendered() {
            return Err("viewport needs an isolated rendered session".into());
        }
        let [w, h] = args else {
            return Err("viewport WIDTH HEIGHT".into());
        };
        let size = [w.parse::<u32>()?, h.parse::<u32>()?];
        let max = self
            .renderer
            .as_ref()
            .ok_or("no renderer")?
            .max_texture_side()
            .min(8192);
        if size.iter().any(|v| !(1..=max).contains(v)) {
            return Err(format!("viewport dimensions must be in 1..={max}").into());
        }
        let id = self.virtual_window_id().ok_or("no viewport")?;
        self.options.window_size = size;
        self.handle_window_event(
            event_loop,
            id,
            winit::event::WindowEvent::Resized(size.into()),
            InputOrigin::Agent,
        );
        self.ui_wait.clicked();
        Ok(json!({"ok":true, "size":size}))
    }

    fn observed_blocks(&self, lo: [i32; 3], hi: [i32; 3], server: bool) -> Value {
        let mut missing = Vec::new();
        for x in (lo[0] >> 4)..=(hi[0] >> 4) {
            for z in (lo[2] >> 4)..=(hi[2] >> 4) {
                if !self.world.chunks.contains_key(&(x, z)) {
                    missing.push([x, z]);
                }
            }
        }
        let mut result = if server {
            self.server_blocks_json(lo, hi)
        } else {
            self.blocks_json(lo, hi)
        };
        result["missing_chunks"] = json!(missing);
        result
    }

    pub(super) fn observe(&mut self, args: &[&str]) -> Result<Value> {
        let (fields, radius) = observation_options(args)?;
        let mut result = self.action_stamp();
        let mut data = json!({});
        for field in fields.split(',') {
            if data.get(field).is_some() {
                continue;
            }
            let value = match field {
                "state" => self.state_value(),
                "screen" => self.screen_value(),
                "inventory" => self.inventory_value(),
                "mods" => json!(self.session_mods()),
                "events" => self.events.recent(0, Some(32)),
                "input" => self.input_trace.summary(),
                "render" => json!({
                    "packs":self.settings.resource_packs,
                    "gui_scale":self.pointer_metrics().map(|metrics|metrics.scale),
                    "pending_chunks":self.streaming.pending()+self.pending_uploads.len()+self.remote_backlog(),
                    "loaded_chunks":self.world.chunks.len(),
                    "loaded":self.loaded(), "widget_frame":horizon_client::widgets::generation(),
                    "renderer": self.renderer.as_ref().map(|r| json!({
                        "size":[r.config.width,r.config.height],"backend":format!("{:?}",r.info.backend),
                        "gpu":r.info.name
                    }))
                }),
                "ui" if self.options.headless => json!({"kind":"unsupported"}),
                "ui" if self.ui_wait.stale() => json!({"kind":"pending"}),
                "ui" => self.ui_value(),
                "entities" => {
                    let mut value = self.entities_value(f64::from(radius), None);
                    if let Some(list) = value["entities"].as_array_mut() {
                        let omitted = list.len().saturating_sub(128);
                        list.truncate(128);
                        value["omitted"] = json!(omitted);
                    }
                    value
                }
                "blocks" | "server" => {
                    let Some(player) = self.player.as_ref() else {
                        data[field] = json!({"kind":"no-player"});
                        continue;
                    };
                    let p = player.position;
                    let center = [p.x, p.y, p.z].map(|x| x.floor() as i32);
                    let lo = center.map(|x| x.saturating_sub(radius));
                    let hi = center.map(|x| x.saturating_add(radius));
                    if field == "blocks" {
                        self.observed_blocks(lo, hi, false)
                    } else if let Some(server) = &self.integrated {
                        server
                            .call(move |game| {
                                game.in_owner_level(|game| {
                                    json!({
                                        "tick":game.ticks, "blocks":game.observed_blocks(lo,hi,true)
                                    })
                                })
                            })
                            .unwrap_or_else(|| json!({"kind":"timeout"}))
                    } else {
                        json!({"kind":"unavailable"})
                    }
                }
                _ => return Err(format!("unknown observation field: {field}").into()),
            };
            data[field] = value;
        }
        result["data"] = data;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_bounded_and_unambiguous() {
        assert_eq!(
            observation_options(&["--radius", "8", "--fields", "blocks"]).unwrap(),
            ("blocks", 8)
        );
        for args in [
            &["--radius", "0"][..],
            &["--radius", "9"],
            &["--fields"],
            &["--radius", "1", "--radius", "2"],
        ] {
            assert!(observation_options(args).is_err());
        }
    }

    #[test]
    fn captures_cannot_replace_existing_files_or_escape_the_run() {
        let root = std::env::temp_dir().join(format!("horizon-shot-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let image = root.join("new.png");
        let relative = format!("unused-shot-{}.png", std::process::id());
        let cwd = std::env::current_dir().unwrap();
        assert!(screenshot_target(&cwd, Path::new(&relative)).is_ok());
        assert!(screenshot_target(&root, Path::new(&relative)).is_err());
        assert!(screenshot_target(&root, &image).is_ok());
        std::fs::write(&image, []).unwrap();
        assert!(screenshot_target(&root, &image).is_err());
        assert!(screenshot_target(&root, &root.join("../outside.png")).is_err());
        std::fs::remove_file(image).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
