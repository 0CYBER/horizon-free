//! The debug keys in the game (26.4 `KeyboardHandler.keyPress`,
//! `handleDebugKeys` and `tick`): F3 combinations, F3+Escape, the held
//! debug-crash keys, and the debug renderers they switch on.
use super::{Game, Screen};
use horizon_client::{
    Result,
    command::args::GameMode,
    debug_entries::Status,
    debug_keys::{CrashNotice, DebugAction, DebugHost, KeyAction, OpenScreen},
    debug_layout::{Displayer, Fact, Group},
    debug_overlay,
    gizmos::Gizmos,
    hud::HudBatch,
    hud_layout, keybinds,
    text::{ClickEvent, Style, Text},
};
use horizon_core::geometry::{Axis, Vec3};
use horizon_core::nbt::Tag;
use horizon_protocol::packets::play::{BlockEntityTagQuery, EntityTagQuery, Serverbound};
use std::time::{Duration, Instant};
use winit::keyboard::KeyCode;

/// `ChatFormatting.YELLOW` and `RED`.
const YELLOW: u32 = 0xFF_FF55;
const RED: u32 = 0xFF_5555;

fn filtering_fact(settings: &horizon_client::settings::Settings, anisotropic: bool) -> Fact {
    let mode = settings.file.int("textureFiltering").clamp(0, 2);
    let caption =
        Fact::default().value(horizon_client::lang::get(settings.texture_filtering_key()));
    if mode != 2 {
        return caption;
    }
    let samples = if anisotropic {
        horizon_client::gfx::sampler_anisotropy(settings.file.int("maxAnisotropyBit"))
    } else {
        1
    };
    caption.text(" ").value(samples).text("x")
}

/// The overlay's CPU name. Reading it can start a process (`reg`, `sysctl`), which the render
/// thread shouldn't wait for, so [`warm_debug_cpu`] reads it ahead.
static DEBUG_CPU: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Reads the overlay's CPU name in the background when the window opens, for F3's first frame.
pub(super) fn warm_debug_cpu() {
    // A thread that can't start only leaves the read to that first frame.
    let _ = std::thread::Builder::new()
        .name("debug-cpu-name".into())
        .spawn(|| {
            DEBUG_CPU.get_or_init(horizon_client::crash::cpu);
        });
}

/// `InputConstants.Key.getNumericKeyValue`: the digit of a top-row or keypad number key.
fn numeric_key_value(key: KeyCode) -> Option<u8> {
    use KeyCode::*;
    Some(match key {
        Digit0 | Numpad0 => 0,
        Digit1 | Numpad1 => 1,
        Digit2 | Numpad2 => 2,
        Digit3 | Numpad3 => 3,
        Digit4 | Numpad4 => 4,
        Digit5 | Numpad5 => 5,
        Digit6 | Numpad6 => 6,
        Digit7 | Numpad7 => 7,
        Digit8 | Numpad8 => 8,
        Digit9 | Numpad9 => 9,
        _ => return None,
    })
}

/// The game as `KeyboardHandler` sees it while it runs one key event.
struct Host<'g, 'a> {
    game: &'g mut Game<'a>,
}

impl DebugHost for Host<'_, '_> {
    fn screen(&self) -> OpenScreen {
        self.game.open_screen()
    }
    fn toggle_overlay(&mut self) {
        self.game.set_debug_overlay(!self.game.debug);
    }
    fn pause_game(&mut self, without_menu: bool) {
        // Gui.setPauseScreen: PauseScreen(false) only when the game really
        // pauses (single player, not open to the network). Escape alone opens
        // the menu as it always has (key_pressed).
        let g = &mut *self.game;
        if without_menu && g.screen == Screen::Playing {
            g.pause_menu = !g.has_singleplayer_server() || g.is_published();
            g.pause_focus = None;
            g.set_screen(Screen::Paused);
            g.capture(false);
            g.mining = None;
        }
    }
    fn debug_action(&mut self, action: DebugAction, shift: bool) -> bool {
        self.game.run_debug_action(action, shift)
    }
}

impl Game<'_> {
    /// `DebugScreenOverlay.showLightmapTexture`.
    fn lightmap_shown(&self) -> bool {
        self.debug_entries
            .enabled("lightmap_texture", self.debug, self.reduced_debug_info())
    }

    /// `DebugScreenEntryList.setOverlayVisible`: rebuild on each visibility transition.
    pub(super) fn set_debug_overlay(&mut self, visible: bool) {
        if self.debug != visible {
            self.debug = visible;
            self.debug_entries.invalidate();
        }
    }

    fn open_screen(&self) -> OpenScreen {
        if self.title.is_some() {
            return OpenScreen::Other;
        }
        match self.screen {
            Screen::GameModeSwitcher => OpenScreen::GameModeSwitcher,
            Screen::Playing if self.book.is_none() && self.sign_edit.is_none() => OpenScreen::None,
            Screen::Paused if !self.pause_menu => OpenScreen::PauseWithoutMenu,
            _ => OpenScreen::Other,
        }
    }
    /// A physical key event (already in `physical_keys`) before the game's
    /// own handling. Returns true when it is used up (a debug combination,
    /// F3 itself, F3+Escape).
    pub(super) fn debug_key(&mut self, key: KeyCode, action: KeyAction) -> bool {
        let Some(name) = keybinds::key_name(key) else {
            return false;
        };
        let pressed = action != KeyAction::Release;
        let switcher_open = self.screen == Screen::GameModeSwitcher;
        if switcher_open && pressed {
            if name == self.settings.keys.get("key.debug.switchGameMode") {
                if let Some(switcher) = &mut self.gamemode_switcher {
                    switcher.cycle();
                }
            } else if key == KeyCode::Escape {
                self.close_gamemode_switcher(false);
            } else if name == self.settings.keys.get("key.debug.debugOptions") {
                // The debug options screen interrupts the switcher too
                // (`canInterruptScreen`): it closes, then F6 opens over the game.
                self.close_gamemode_switcher(false);
                self.toggle_debug_options();
            } else if matches!(key, KeyCode::F2 | KeyCode::F11) {
                return false;
            }
            return true;
        }
        // Vanilla types into a focused EditBox through charTyped, which no
        // debug key can swallow. Here the character comes with the key press,
        // so a screen with a focused text box takes every press first;
        // releases still reach KeyboardHandler.
        let typing = matches!(
            self.screen,
            Screen::Chat
                | Screen::Options
                | Screen::WorldOptions
                | Screen::CommandBlock
                | Screen::BlockEditor
        ) || self.sign_edit.is_some()
            || self.book.is_some()
            || (self.screen == Screen::Creative && self.creative_screen.tab().search)
            || self.recipe_search_focused()
            || self.station_typing()
            || (self.title_input_active()
                && self
                    .title
                    .as_mut()
                    .is_some_and(|t| t.focused_field().is_some()));
        // Container screens use Escape, the inventory key and the hotbar and
        // drop keys first; any other screen closes on Escape.
        let screen_key = match self.screen {
            Screen::Inventory | Screen::Creative => matches!(
                key,
                KeyCode::Escape
                    | KeyCode::KeyE
                    | KeyCode::KeyF
                    | KeyCode::KeyQ
                    | KeyCode::Digit1
                    | KeyCode::Digit2
                    | KeyCode::Digit3
                    | KeyCode::Digit4
                    | KeyCode::Digit5
                    | KeyCode::Digit6
                    | KeyCode::Digit7
                    | KeyCode::Digit8
                    | KeyCode::Digit9
            ),
            Screen::Playing => false,
            _ => key == KeyCode::Escape,
        };
        if pressed && (typing || screen_key) {
            return false;
        }
        let crash_down = keybinds::key_code(self.settings.keys.get("key.debug.crash"))
            .is_some_and(|k| self.physical_keys.contains(&k));
        let shift = self.physical_keys.contains(&KeyCode::ShiftLeft)
            || self.physical_keys.contains(&KeyCode::ShiftRight);
        let now = self.debug_millis();
        let binds = self.settings.keys.clone();
        let mut keys = std::mem::take(&mut self.debug_keys);
        let modifier_was_down = keys.modifier_down;
        let to_game = keys.key_press(
            &mut Host { game: self },
            &binds,
            name,
            action,
            shift,
            crash_down,
            now,
        );
        self.debug_keys = keys;
        if switcher_open {
            if name == binds.get("key.debug.modifier") {
                self.close_gamemode_switcher(true);
                return true;
            }
            return false;
        }
        if !pressed {
            return false;
        }
        // A number key (top row or keypad) opens a section of the profiler's pie chart while
        // it shows and the debug modifier is up; the key still reaches the game (the hotbar).
        if !modifier_was_down
            && self.debug_charts.profiler.collects(self.debug)
            && let Some(digit) = numeric_key_value(key)
        {
            self.debug_charts.profiler.key_press(digit);
        }
        // The debug modifier does nothing else.
        if name == binds.get("key.debug.modifier") || name == binds.get("key.debug.overlay") {
            return true;
        }
        if self.open_screen() == OpenScreen::None {
            !to_game
        } else {
            modifier_was_down
        }
    }
    /// `Util.getMillis` (positive: KeyboardHandler treats 0 as unset).
    pub(super) fn debug_millis(&self) -> i64 {
        self.started.elapsed().as_millis() as i64 + 1_000_000
    }
    /// `KeyboardHandler.tick`: the debug crash countdown.
    pub(super) fn tick_debug_keys(&mut self) -> Result<()> {
        let now = self.debug_millis();
        match self.debug_keys.tick(now) {
            None => {}
            Some(CrashNotice::Message) => {
                let args = [
                    self.key_text("key.debug.modifier"),
                    self.key_text("key.debug.crash"),
                ];
                self.debug_feedback(Text::translate("debug.crash.message", &args));
            }
            Some(CrashNotice::Warning(seconds)) => self.debug_warning(Text::translate(
                "debug.crash.warning",
                &[Text::literal(seconds.to_string())],
            )),
            Some(CrashNotice::Crash) => {
                // Minecraft.emergencySaveAndCrash: the world is saved, then the
                // game stops; main writes the crash report.
                let crash = horizon_client::crash::DebugCrash::new();
                if let Err(e) = self.save_game() {
                    log::error!("the emergency save before the crash failed: {e}");
                }
                return Err(crash.into());
            }
        }
        Ok(())
    }
    /// The network charts' samples each tick: `PingDebugMonitor.tick` while
    /// they show, `BandwidthDebugMonitor.tick` always.
    pub(super) fn tick_debug_charts(&mut self) {
        // ClientDebugSubscriber.tick: purge expired values every tick, and
        // tell a remote server when the requested set changes. In the
        // integrated server there is no wire to send it on (the values the
        // renderers read are computed locally), so only the purge runs.
        let requested = horizon_client::debug_subscriber::DebugSubscriber::requested_subscriptions(
            self.debug_charts.fps,
        );
        if let Some(request) = self.debug_subscriber.tick(self.world.game_time, &requested)
            && self.remote.is_some()
        {
            self.send(Serverbound::DebugSubscriptionRequest(request));
        }
        let shown = self.debug && self.debug_charts.network;
        let Some(r) = &self.remote else {
            // The integrated server answers within the tick.
            if shown {
                self.debug_charts.ping.log(0);
            }
            return;
        };
        let received = r.session.counters.lock().unwrap().as_ref().map(|c| {
            let order = std::sync::atomic::Ordering::Relaxed;
            [
                c.bytes_in.load(order),
                c.sent.load(order),
                c.received.load(order),
            ]
        });
        if let Some([bytes, sent, received]) = received {
            self.debug_charts.log_bandwidth(bytes);
            self.debug_charts.log_packets([sent, received]);
        }
        if shown {
            use horizon_protocol::packets::status::Ping;
            let time = self.debug_millis();
            self.send(Serverbound::PingRequest(Ping { time }));
        }
    }
    /// The overlay's chart lines (`DebugScreenOverlay`'s "Debug charts").
    pub(super) fn debug_chart_lines(&self) -> [String; 3] {
        let keys = &self.settings.keys;
        let modifier = keys.get("key.debug.modifier");
        let key = |mapping: &str| {
            let prefix = if modifier == "key.keyboard.unknown" {
                String::new()
            } else {
                format!("{}+", keybinds::display_name(modifier).plain())
            };
            format!(
                "[{prefix}{}]",
                keybinds::display_name(keys.get(mapping)).plain()
            )
        };
        let chart = |mapping: &str, name: &str, on: bool| {
            format!(
                "{} {name} {}",
                key(mapping),
                if on { "visible" } else { "hidden" }
            )
        };
        // `DebugScreenOverlay`: the single-player variants for a local server.
        let remote = !self.has_singleplayer_server();
        let c = &self.debug_charts;
        [
            format!(
                "Debug charts: {}; {};",
                chart("key.debug.profilingChart", "Profiler", c.profiler.shown),
                chart(
                    "key.debug.fpsCharts",
                    if remote { "fps" } else { "fps + tps" },
                    c.fps
                ),
            ),
            format!(
                "{}; {}",
                chart(
                    "key.debug.networkCharts",
                    if remote { "Bandwidth + Ping" } else { "Ping" },
                    c.network
                ),
                chart(
                    "key.debug.lightmapTexture",
                    "Lightmap",
                    self.lightmap_shown()
                ),
            ),
            format!("To edit: press {}", key("key.debug.debugOptions")),
        ]
    }
    /// `Gui.extractRenderState`'s debug overlay, over everything the frame
    /// drew (menus too); the debug options screen draws it under itself.
    pub(super) fn draw_debug_overlay(&self, batch: &mut HudBatch, size: [u32; 2]) {
        if self.screen != Screen::DebugOptions {
            self.draw_debug_overlay_under(batch, size);
        }
    }
    /// `DebugScreenOverlay.extractRenderState`: the enabled entries' lines
    /// (`debug-profile.json`), at the debug GUI scale, and the charts while
    /// the overlay is open. F1 hides it unless a screen is open. Horizon paints
    /// it 20 times a second and draws that copy in between.
    pub(super) fn draw_debug_overlay_under(&self, batch: &mut HudBatch, size: [u32; 2]) {
        if !self.debug_overlay_visible() {
            self.debug_columns.borrow_mut().clear();
            // Nothing reads the server's lines now: it stops computing them each tick.
            if let Some(server) = &self.integrated {
                server.request_debug(None, false);
            }
            return;
        }
        let now = Instant::now();
        let layout = (size, batch.scale.to_bits(), self.gui.atlas.font.epoch());
        if self.debug_paint.borrow().replay(now, layout, batch) {
            return;
        }
        let first_vertex = batch.vertices.len();
        let framebuffer = size.map(|v| v as i32);
        let (scale, [width, height]) = debug_overlay::scale(
            framebuffer,
            batch.scale as i32,
            self.settings.file.int("debugGuiScale"),
            self.settings.force_unicode,
            [batch.width as i32, batch.height as i32],
        );
        let mut d = Displayer::default();
        self.debug_entry_lines(&mut d, framebuffer);
        // The chart keys and the charts only while the overlay is open.
        if self.debug {
            d.lines(Group::Help, self.debug_chart_lines());
        }
        let atlas = &self.gui.atlas;
        let entries = (
            self.debug_entries.enabled_version(),
            self.debug,
            self.reduced_debug_info(),
        );
        let mut draws = vec![hud_layout::GuiDraw::Push(vec![hud_layout::PoseOp::Scale(
            scale, scale,
        )])];
        draws.extend(self.debug_columns.borrow_mut().extract(
            d,
            entries,
            &|t| atlas.font.width_text(t) as i32,
            width,
            height,
        ));
        draws.push(hud_layout::GuiDraw::Pop);
        if self.debug {
            let charts = self.debug_charts.draw(
                &atlas.font,
                width,
                height,
                self.settings.max_fps,
                1000.0 / self.clock.rate(),
                !self.has_singleplayer_server(),
            );
            draws.push(hud_layout::GuiDraw::Push(vec![hud_layout::PoseOp::Scale(
                scale, scale,
            )]));
            draws.extend(charts);
            draws.push(hud_layout::GuiDraw::Pop);
        }
        hud_layout::paint(batch, atlas, &draws);
        self.debug_paint
            .borrow_mut()
            .store(now, layout, batch, first_vertex);
    }
    /// Whether the overlay is listing GPU pass times (its `system_specs` lines), the only reason
    /// it has to time passes.
    pub(super) fn debug_lists_gpu_passes(&self) -> bool {
        self.debug
            && self.title.is_none()
            && !(self.ui.hide_gui && self.screen == Screen::Playing)
            && self.debug_entry("system_specs")
    }
    /// The monitor's refresh rate in millihertz, asked of the OS at most once a second (on
    /// Windows, winit calls `EnumDisplaySettingsExW` each time).
    pub(super) fn debug_refresh_rate(&self) -> Option<u32> {
        if let Some((at, rate)) = self.debug_refresh.get()
            && at.elapsed() < Duration::from_secs(1)
        {
            return rate;
        }
        let rate = self
            .window
            .as_ref()
            .and_then(|w| w.current_monitor())
            .and_then(|m| m.refresh_rate_millihertz());
        self.debug_refresh.set(Some((Instant::now(), rate)));
        rate
    }
    /// `DebugEntryFps`.
    pub(super) fn debug_fps_line(&self, d: &mut Displayer) {
        let limit = self.frame_limit_and_cap_answer();
        let present = self
            .renderer
            .as_ref()
            .map_or("", |r| match r.config.present_mode {
                wgpu::PresentMode::Immediate => " (immediate)",
                wgpu::PresentMode::Mailbox => " (mailbox)",
                wgpu::PresentMode::Fifo => " (fifo)",
                wgpu::PresentMode::FifoRelaxed => " (fifo relaxed)",
                _ => "",
            });
        let refresh = self.debug_refresh_rate().map_or("0".into(), |mhz| {
            debug_overlay::refresh_rate_label(f64::from(mhz) / 1000.0)
        });
        // Horizon: with frame generation running, the frames reaching the screen too.
        let generated = self
            .renderer
            .as_ref()
            .and_then(|r| r.frame_generation_share())
            .map_or(String::new(), |(share, by_mod)| {
                format!(
                    " ({} fps{})",
                    (self.fps * (1.0 + share)).round() as i32,
                    if by_mod { "" } else { " FSR 3.1" }
                )
            });
        d.priority(format!(
            "{} fps{generated} T: {limit}{present} @{refresh}Hz",
            self.fps.round() as i32,
        ));
    }
    /// `DebugEntrySimplePerformanceImpactors`.
    pub(super) fn debug_performance_lines(&self, d: &mut Displayer) {
        let s = &self.settings;
        let on = |on: bool| Fact::default().value(if on { "On" } else { "Off" });
        let mut fact = |name: &str, value: Fact| d.fact(Group::PerformanceImpactors, name, value);
        fact("OIT", on(s.improved_transparency));
        let clouds = match s.clouds.as_str() {
            "false" => "Off",
            "fast" => "Fast",
            _ => "Fancy",
        };
        fact("Clouds", Fact::default().value(clouds));
        fact("Biome Blend", Fact::default().value(s.biome_blend));
        fact(
            "Filtering",
            filtering_fact(
                s,
                self.renderer
                    .as_ref()
                    .is_some_and(|r| r.anisotropic_filtering),
            ),
        );
        fact(
            "Multi-draw",
            on(self.renderer.as_ref().is_some_and(|r| r.multi_draw)),
        );
    }
    /// `DebugEntrySystemSpecs` (no Java fact: Horizon has no JVM).
    pub(super) fn debug_system_lines(&self, d: &mut Displayer, framebuffer: [i32; 2]) {
        if let Some(r) = self.renderer.as_ref() {
            let cpu = DEBUG_CPU.get_or_init(horizon_client::crash::cpu);
            d.fact(Group::SystemSpecs, "CPU", Fact::default().value(cpu));
            let info = &r.info;
            // Metal adapters report no PCI vendor.
            let vendor = if info.vendor == 0 && info.backend == wgpu::Backend::Metal {
                "Apple".into()
            } else {
                debug_overlay::vendor_name(info.vendor)
            };
            let display = Fact::default()
                .value(framebuffer[0])
                .text("x")
                .value(framebuffer[1])
                .text(" (")
                .value(vendor)
                .text(")");
            d.fact(Group::SystemSpecs, "Display", display);
            if let Some(w) = self.window.as_ref() {
                let density = w.scale_factor();
                let logical = winit::dpi::PhysicalSize::new(framebuffer[0], framebuffer[1])
                    .to_logical::<f64>(density);
                let window = Fact::default()
                    .value(logical.width.round() as i32)
                    .text("x")
                    .value(logical.height.round() as i32)
                    .text(" (")
                    .value(format_args!("{density:.2}"))
                    .text("x pixel density)");
                d.fact(Group::SystemSpecs, "Window", window);
            }
            if cfg!(windows) {
                let dxgi = match r.swapchain_route() {
                    Some("DXGI") => "On",
                    Some(_) => "Off",
                    None => "Unknown",
                };
                d.fact(Group::SystemSpecs, "DXGI", Fact::default().value(dxgi));
            }
            // Horizon's own: Dynamic Resolution's scale, which moves on its own.
            if self.settings.horizon.dynamic_resolution {
                let scale = super::frame_autotune::world_scale(
                    &self.settings.horizon,
                    &self.dynamic_resolution,
                );
                d.fact(
                    Group::SystemSpecs,
                    "Resolution Scale",
                    Fact::default()
                        .value(format_args!("{scale}%"))
                        .text(" (dynamic)"),
                );
            }
            let kind = match info.device_type {
                wgpu::DeviceType::IntegratedGpu => " (iGPU)",
                wgpu::DeviceType::DiscreteGpu => " (dGPU)",
                wgpu::DeviceType::VirtualGpu => " (vGPU)",
                wgpu::DeviceType::Cpu => " (software)",
                wgpu::DeviceType::Other => "",
            };
            let driver = format!("{} {}", info.driver, info.driver_info);
            d.lines(
                Group::SystemSpecs,
                [
                    format!("{}{kind}", info.name),
                    format!(
                        "{:?} {}",
                        info.backend,
                        driver.trim().lines().next().unwrap_or("")
                    )
                    .trim_end()
                    .to_owned(),
                ],
            );
        }
        // Horizon's own: HDR's output while the setting is on, under the GPU.
        if let Some(r) = self.renderer.as_ref()
            && r.output().requests_hdr(self.settings.horizon.hdr)
        {
            d.lines(Group::SystemSpecs, [r.hdr_line()]);
        }
    }
    /// `DebugEntryTps` for local and remote connections.
    pub(super) fn debug_tps_line(&self, d: &mut Displayer) {
        if self.player.is_none() {
            return;
        }
        let [tx, rx] = self.debug_charts.packet_rates.map(|n| n.round() as i64);
        let target_ms =
            || horizon_core::java_number::format_fixed(f64::from(1000.0 / self.clock.rate()), 1);
        let (target, status) = if self.clock.sprinting() {
            ("-".to_owned(), "sprinting")
        } else if self.clock.stepping() {
            (target_ms(), "frozen - stepping")
        } else if self.clock.frozen() {
            (target_ms(), "frozen")
        } else {
            (target_ms(), "")
        };
        let mut server = if self.remote.is_none() || self.integrated.is_some() {
            let tick_ms = self
                .integrated
                .as_ref()
                .map_or(self.debug_charts.smoothed_tick_ms, |server| {
                    server.smoothed_tick_ms()
                });
            let tick_ms = horizon_core::java_number::format_fixed(f64::from(tick_ms), 1);
            Fact::default()
                .value("Integrated")
                .text(" @ ")
                .value(tick_ms)
                .text("/")
                .value(target)
                .text(" ms")
        } else {
            let brand = self.remote.as_ref().map_or("", |r| r.brand.as_str());
            Fact::default().text("\"").value(brand).text("\"")
        };
        if !status.is_empty() {
            server = server.text(" (").value(status).text(")");
        }
        d.fact(Group::Misc, "Server", server);
        let packets = Fact::default()
            .value(tx)
            .text(" tx, ")
            .value(rx)
            .text(" rx");
        d.fact(Group::Misc, "Packets", packets);
    }
    /// `KeyMapping.getTranslatedKeyMessage`.
    pub(super) fn key_text(&self, mapping: &str) -> Text {
        keybinds::display_name(self.settings.keys.get(mapping))
    }
    /// `KeyboardHandler.decorateDebugComponent`: `[Debug]:` in bold, a space,
    /// the message, shown with `Minecraft.showDebugChat`.
    fn debug_decorated(&mut self, color: u32, message: Text) {
        let prefix = Text::translate("debug.prefix", &[])
            .with_color(color)
            .bold();
        self.show_debug_chat(
            Text::empty()
                .append(prefix)
                .append(Text::literal(" "))
                .append(message),
        );
    }
    /// `Minecraft.showDebugChat`: a client system message
    /// (`ChatComponent.addClientSystemMessage`, `SYSTEM_CLIENT`, which the
    /// Chat option never hides) the narrator says.
    fn show_debug_chat(&mut self, message: Text) {
        self.say_system_queued(&message);
        self.chat_line(message);
    }
    fn debug_feedback(&mut self, message: Text) {
        self.debug_decorated(YELLOW, message);
    }
    fn debug_warning(&mut self, message: Text) {
        self.debug_decorated(RED, message);
    }
    fn debug_translated(&mut self, key: &str) {
        self.debug_feedback(Text::translate(key, &[]));
    }
    /// `LocalPlayer.isReducedDebugInfo`: the server's rule or the option.
    pub(super) fn reduced_debug_info(&self) -> bool {
        self.settings.reduced_debug_info
            || self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::REDUCED_DEBUG_INFO)
            || self.remote.as_ref().is_some_and(|r| r.reduced_debug_info)
    }
    /// `DebugScreenEntryList.isCurrentlyEnabled` for an entry's path.
    pub(super) fn debug_entry(&self, path: &str) -> bool {
        self.debug_entries
            .enabled(path, self.debug, self.reduced_debug_info())
    }
    /// The `3d_crosshair` entry.
    pub(super) fn debug_crosshair(&self) -> bool {
        self.debug_entry("3d_crosshair")
    }
    /// `Permissions.COMMANDS_GAMEMASTER` (`GameModeCommand.PERMISSION_CHECK`).
    pub(super) fn gamemaster(&self) -> bool {
        self.ui.registries.permission >= 2
    }
    fn toggle_option(&mut self, key: &str) -> bool {
        let on = !self.settings.file.bool(key);
        self.settings
            .file
            .set(key, horizon_client::options_file::V::Bool(on));
        self.settings.save(&Self::options_path());
        on
    }
    /// One matching mapping of `handleDebugKeys`; whether it counts.
    fn run_debug_action(&mut self, action: DebugAction, shift: bool) -> bool {
        let player = self.player.is_some() && !self.reduced_debug_info();
        match action {
            DebugAction::ReloadChunks => {
                self.all_sections_changed();
                self.debug_translated("debug.reload_chunks.message");
                true
            }
            DebugAction::ShowHitboxes if player => {
                let on = self
                    .debug_entries
                    .toggle_status("entity_hitboxes", self.debug);
                self.debug_translated(if on {
                    "debug.show_hitboxes.on"
                } else {
                    "debug.show_hitboxes.off"
                });
                true
            }
            DebugAction::ClearChat => {
                // ChatComponent.clearMessages(false): sent history stays.
                self.clear_chat_unless_kept(false);
                true
            }
            DebugAction::ShowChunkBorders if player => {
                let on = self
                    .debug_entries
                    .toggle_status("chunk_borders", self.debug);
                self.debug_translated(if on {
                    "debug.chunk_boundaries.on"
                } else {
                    "debug.chunk_boundaries.off"
                });
                true
            }
            DebugAction::AdvancedTooltips => {
                // The message comes before Options.save here.
                let on = !self.settings.file.bool("advancedItemTooltips");
                self.debug_translated(if on {
                    "debug.advanced_tooltips.on"
                } else {
                    "debug.advanced_tooltips.off"
                });
                self.toggle_option("advancedItemTooltips");
                true
            }
            DebugAction::CopyRecreateCommand => {
                if player {
                    self.copy_recreate_command(self.gamemaster(), !shift);
                }
                true
            }
            DebugAction::Spectate => {
                if self.player.is_none() || !self.gamemaster() {
                    self.debug_translated("debug.creative_spectator.error");
                } else if self.mode != GameMode::Spectator {
                    self.change_game_mode(GameMode::Spectator);
                } else {
                    let back = self.previous_mode.unwrap_or(GameMode::Creative);
                    self.change_game_mode(back);
                }
                true
            }
            DebugAction::SwitchGameMode if self.open_screen() == OpenScreen::None => {
                if self.player.is_none() || !self.gamemaster() {
                    self.debug_translated("debug.gamemodes.error");
                } else {
                    self.open_gamemode_switcher();
                }
                true
            }
            DebugAction::FocusPause => {
                let on = self.toggle_option("pauseOnLostFocus");
                self.debug_translated(if on {
                    "debug.pause_focus.on"
                } else {
                    "debug.pause_focus.off"
                });
                true
            }
            DebugAction::ReloadResourcePacks => {
                self.debug_translated("debug.reload_resourcepacks.message");
                self.reload_packs();
                true
            }
            DebugAction::CopyLocation if player => {
                self.debug_translated("debug.copy_location.message");
                if let Some(p) = &self.player {
                    use horizon_core::java_number::format_fixed2 as f2;
                    let command = format!(
                        "/execute in {} run tp @s {} {} {} {} {}",
                        self.dim.id(),
                        f2(p.position.x),
                        f2(p.position.y),
                        f2(p.position.z),
                        f2(f64::from(self.yaw)),
                        f2(f64::from(self.pitch)),
                    );
                    self.set_clipboard(&command);
                }
                true
            }
            DebugAction::DumpVersion => {
                self.debug_translated("debug.version.header");
                for line in self.version_lines() {
                    self.show_debug_chat(line);
                }
                true
            }
            DebugAction::ImprovedTransparency => {
                self.settings.improved_transparency = !self.settings.improved_transparency;
                self.settings.save(&Self::options_path());
                self.apply_settings();
                self.debug_translated(if self.settings.improved_transparency {
                    "debug.improvedTransparency.on"
                } else {
                    "debug.improvedTransparency.off"
                });
                true
            }
            DebugAction::FpsCharts => {
                let mut visible = self.debug;
                self.debug_charts.toggle_fps(&mut visible);
                self.set_debug_overlay(visible);
                true
            }
            DebugAction::NetworkCharts => {
                let mut visible = self.debug;
                self.debug_charts.toggle_network(&mut visible);
                self.set_debug_overlay(visible);
                true
            }
            DebugAction::ProfilingChart => {
                let mut visible = self.debug;
                self.debug_charts.profiler.toggle(&mut visible);
                self.set_debug_overlay(visible);
                true
            }
            DebugAction::LightmapTexture => {
                // `DebugScreenOverlay.toggleLightmapTexture`.
                let enable = !self.lightmap_shown();
                let status = if enable {
                    Status::InOverlay
                } else {
                    Status::Never
                };
                self.debug_entries.set_status("lightmap_texture", status);
                if enable {
                    self.set_debug_overlay(true);
                }
                true
            }
            // Other title submenus still need their own interruption/close policy.
            DebugAction::DebugOptions
                if self.title.as_ref().is_some_and(|title| {
                    !matches!(title.mode, horizon_client::title::Mode::Main)
                }) =>
            {
                false
            }
            DebugAction::DebugOptions => {
                self.toggle_debug_options();
                true
            }
            // Horizon's own: a repro recording for a bug report (game/runtime/repro.rs).
            // Off unless the AI Agent page enables the shortcuts.
            DebugAction::RecordSession if !self.settings.extras.repro_keys => false,
            DebugAction::ExportRepro if !self.settings.extras.repro_keys => false,
            DebugAction::RecordSession => {
                self.toggle_recording_key();
                true
            }
            DebugAction::ExportRepro => {
                self.export_repro_key();
                true
            }
            DebugAction::DumpDynamicTextures => {
                // `KeyboardHandler`: `TextureUtil.getDebugTexturePath` is the game
                // folder's `screenshots/debug`; `TextureManager.dumpAllSheets` then
                // writes every dumpable texture there and the chat names the folder.
                let dir = horizon_client::logging::player_dir()
                    .join("screenshots")
                    .join("debug");
                match self
                    .gui
                    .atlas
                    .dump_contents(&dir, "minecraft_textures_atlas_gui")
                {
                    Ok(_) => {
                        log::info!("Dumped dynamic textures to {}", dir.display());
                        let link = Text::styled(
                            "screenshots/debug",
                            Style {
                                underlined: Some(true),
                                click: Some(ClickEvent::OpenFile(
                                    dir.to_string_lossy().into_owned(),
                                )),
                                ..Style::default()
                            },
                        );
                        self.debug_feedback(Text::translate(
                            "debug.dump_dynamic_textures",
                            &[link],
                        ));
                    }
                    Err(e) => log::error!("Failed to dump dynamic textures: {e}"),
                }
                true
            }
            // The profiler's recording (F3+L) Horizon does not have yet: the key is
            // used up as in vanilla.
            DebugAction::Profiling => true,
            DebugAction::ShowHitboxes
            | DebugAction::ShowChunkBorders
            | DebugAction::SwitchGameMode
            | DebugAction::CopyLocation => false,
        }
    }
    /// `ServerboundChangeGameModePacket` handled by the integrated server:
    /// `GameModeCommand.setGameMode` with its feedback.
    pub(super) fn change_game_mode(&mut self, mode: GameMode) {
        if self.remote.is_some() {
            use horizon_protocol::packets::play::ChangeGameMode;
            let mode = match mode {
                GameMode::Survival => 0,
                GameMode::Creative => 1,
                GameMode::Adventure => 2,
                GameMode::Spectator => 3,
            };
            self.send(Serverbound::ChangeGameMode(ChangeGameMode { mode }));
            return;
        }
        if self.set_game_mode_because(mode, "switcher") {
            let name = Text::translate(&format!("gameMode.{}", mode.name()), &[]);
            self.feedback(Text::translate("commands.gamemode.success.self", &[name]));
        }
    }
    /// `KeyboardHandler.copyRecreateCommand`: the targeted block or mob as a
    /// `/setblock` or `/summon` command. The server's data (no Shift) comes
    /// from the server the game is connected to, the integrated one included
    /// (`DebugQueryHandler`); without one, the game's own data is the server's.
    fn copy_recreate_command(&mut self, add_nbt: bool, from_server: bool) {
        let query = add_nbt && from_server && self.remote.is_some();
        let side = if add_nbt && from_server {
            "server"
        } else {
            "client"
        };
        if self.entity_targeted()
            && let Some((index, _, _)) = self.mob_hit()
        {
            let (kind, position, id) = {
                let m = &self.mobs[index];
                (m.kind.id.clone(), m.position, m.id)
            };
            if query {
                // DebugQueryHandler.queryEntityTag: the answer copies it.
                let reply = QueryReply::Entity { id, kind, position };
                if let Some(transaction) = self.remote.as_mut().map(|r| r.debug_query.start(reply))
                {
                    self.send(Serverbound::EntityTagQuery(EntityTagQuery {
                        transaction,
                        entity: id as i32,
                    }));
                }
                return;
            }
            // Entity.saveWithoutId.
            let tag = if add_nbt {
                self.command_target_nbt(super::commands::Target::Mob(id))
                    .map(|mut tag| {
                        if let Tag::Compound(c) = &mut tag {
                            c.remove(&"id".into());
                        }
                        tag
                    })
            } else {
                None
            };
            self.copy_create_entity_command(&kind, position, tag);
            self.debug_translated(&format!("debug.inspect.{side}.entity"));
            return;
        }
        let Some(hit) = self.pick() else {
            return;
        };
        let pos = hit.pos;
        let state = self.state_string(self.world.block(pos[0], pos[1], pos[2]));
        if query {
            // DebugQueryHandler.queryBlockEntityTag: the answer copies it.
            let reply = QueryReply::Block { pos, state };
            if let Some(transaction) = self.remote.as_mut().map(|r| r.debug_query.start(reply)) {
                self.send(Serverbound::BlockEntityTagQuery(BlockEntityTagQuery {
                    transaction,
                    pos,
                }));
            }
            return;
        }
        let tag = if add_nbt {
            self.block_entity_tag(pos)
        } else {
            None
        };
        self.copy_create_block_command(pos, &state, tag.as_ref());
        self.debug_translated(&format!("debug.inspect.{side}.block"));
    }
    /// `BlockEntity.saveWithoutMetadata` of the block entity at `pos`, if
    /// there is one: its data without the id or the position.
    pub(super) fn block_entity_tag(&self, pos: [i32; 3]) -> Option<Tag> {
        let e = self.world.block_entities.get(&(pos[0], pos[1], pos[2]))?;
        let name = self.data_block_name(pos);
        let mut tag =
            horizon_client::save::block_entity_encode::encode((pos[0], pos[1], pos[2]), e, &name);
        if let Tag::Compound(c) = &mut tag {
            for key in ["id", "x", "y", "z", "keepPacked"] {
                c.remove(&key.into());
            }
        }
        Some(tag)
    }
    /// `ClientPacketListener.handleTagQueryPacket`: the server's answer to
    /// the last debug query (`DebugQueryHandler.handleResponse`) completes
    /// it; an answer to an older query is ignored.
    pub(super) fn answer_tag_query(&mut self, transaction: i32, tag: Tag) {
        let Some(reply) = self
            .remote
            .as_mut()
            .and_then(|r| r.debug_query.answer(transaction))
        else {
            return;
        };
        // FriendlyByteBuf.readNbt: an End tag is no compound.
        let tag = match tag {
            Tag::End => None,
            tag => Some(tag),
        };
        match reply {
            QueryReply::Block { pos, state } => {
                self.copy_create_block_command(pos, &state, tag.as_ref());
                self.debug_translated("debug.inspect.server.block");
            }
            QueryReply::Entity { id, kind, position } => {
                // Entity.position() when the answer comes: where it is now,
                // else where it was last.
                let position = self
                    .mobs
                    .iter()
                    .find(|m| m.id == id)
                    .map_or(position, |m| m.position);
                self.copy_create_entity_command(&kind, position, tag);
                self.debug_translated("debug.inspect.server.entity");
            }
        }
    }
    /// `KeyboardHandler.copyCreateBlockCommand`.
    fn copy_create_block_command(&mut self, pos: [i32; 3], state: &str, tag: Option<&Tag>) {
        let mut description = state.to_owned();
        if let Some(tag) = tag {
            description.push_str(&horizon_client::snbt::to_snbt(tag));
        }
        self.set_clipboard(&format!(
            "/setblock {} {} {} {description}",
            pos[0], pos[1], pos[2]
        ));
    }
    /// `KeyboardHandler.copyCreateEntityCommand`: the data without its UUID
    /// or position.
    fn copy_create_entity_command(&mut self, kind: &str, pos: Vec3, tag: Option<Tag>) {
        use horizon_core::java_number::format_fixed2 as f2;
        let mut command = format!("/summon {kind} {} {} {}", f2(pos.x), f2(pos.y), f2(pos.z));
        if let Some(mut tag) = tag {
            if let Tag::Compound(c) = &mut tag {
                for key in ["UUID", "Pos"] {
                    c.remove(&key.into());
                }
            }
            command.push(' ');
            command.push_str(&horizon_client::snbt::pretty(&tag).plain());
        }
        self.set_clipboard(&command);
    }
    /// `KeyboardHandler.setClipboard`.
    fn set_clipboard(&mut self, text: &str) {
        use horizon_client::clipboard::Clipboard;
        self.clipboard.set(text);
    }
    /// The debug renderers' gizmos for a frame (`DebugRenderer.emitGizmos`), added to `g`:
    /// the last frame's emptied lists, so hitboxes don't grow new ones every frame.
    pub(super) fn debug_gizmos(
        &self,
        alpha: f32,
        camera: [f64; 3],
        show_entity_hitboxes: bool,
        mut g: Gizmos,
    ) -> Gizmos {
        self.bounding_box_gizmos(camera, &mut g);
        self.debug_renderer_gizmos(&mut g);
        if self.debug_entry("chunk_borders")
            && let Some(p) = &self.player
        {
            let block = [
                p.position.x.floor() as i32,
                p.position.y.floor() as i32,
                p.position.z.floor() as i32,
            ];
            let min_y = self.world.bottom_y();
            g.chunk_borders(block, min_y, min_y + self.world.layout().height() - 1);
        }
        if show_entity_hitboxes {
            g.hitboxes = self.hitbox_look();
            let singleplayer_server = self.has_singleplayer_server();
            let show_local_server = show_local_server_entity_hitboxes();
            self.for_each_debug_hitbox(alpha, |_, _, part_of, shape| {
                let [min, max] = shape.bounds;
                if part_of.is_some() {
                    draw_dragon_part(&mut g, shape.bounds);
                } else if let Some(delta) = shape.mob_motion {
                    for view in mob_hitbox_views(
                        min,
                        max,
                        shape.position,
                        shape.eye,
                        shape.view,
                        delta,
                        shape.vehicle_slab,
                        singleplayer_server,
                        show_local_server,
                    ) {
                        g.show_hitboxes(&view);
                    }
                } else {
                    g.entity_box(
                        min,
                        max,
                        shape.position,
                        shape.eye,
                        shape.living,
                        shape.view,
                    );
                }
            });
        }
        g
    }

    /// The entity set and interpolation used by the built-in F3+B draw and replacement renderers.
    pub(in crate::game) fn for_each_debug_hitbox(
        &self,
        alpha: f32,
        mut emit: impl FnMut(u32, bool, Option<u32>, HitboxShape),
    ) {
        macro_rules! entity_box {
            ($id:expr, $min:expr, $max:expr, $pos:expr, $eye:expr, $living:expr, $view:expr $(,)?) => {
                emit(
                    $id,
                    false,
                    None,
                    HitboxShape {
                        bounds: [$min, $max],
                        position: $pos,
                        eye: $eye,
                        living: $living,
                        view: $view,
                        mob_motion: None,
                        vehicle_slab: None,
                        vehicle_attachment: None,
                    },
                )
            };
        }
        macro_rules! hitbox {
            ($id:expr, $pos:expr, $size:expr, $eye:expr, $living:expr, $view:expr $(,)?) => {
                hitbox!(@emit false, $id, $pos, $size, $eye, $living, $view)
            };
            (@emit $projectile:expr, $id:expr, $pos:expr, $size:expr, $eye:expr, $living:expr, $view:expr) => {
                emit($id, $projectile, None, HitboxShape::sized($pos, $size, $eye, $living, $view))
            };
        }
        macro_rules! projectile_box {
            ($id:expr, $pos:expr, $size:expr, $eye:expr, $living:expr, $view:expr $(,)?) => {
                hitbox!(@emit true, $id, $pos, $size, $eye, $living, $view)
            };
        }
        let lerp = |a: f64, b: f64| a + f64::from(alpha) * (b - a);
        let lerpf = |a: f32, b: f32| a + alpha * (b - a);
        let at = |previous: Vec3, now: Vec3| {
            [
                lerp(previous.x, now.x),
                lerp(previous.y, now.y),
                lerp(previous.z, now.z),
            ]
        };
        for m in self.mobs.iter() {
            if m.removed || m.is_invisible() {
                continue;
            }
            let pose = m.presentation_pose();
            let feet = pose.position(alpha);
            let pos = feet.components();
            let view = (
                lerpf(m.previous_head_pitch, m.head_pitch),
                lerpf(m.previous_head_yaw, m.head_yaw),
            );
            // `EntityHitboxDebugRenderer.showHitboxes` draws the entity's AABB,
            // not its dimensions: an open shulker's box grows past the 1x1x1
            // that its width and height describe.
            let b = m.bounds_at(feet);
            let (min, max) = (b.min_position(), b.max_position());
            // The slab under a rider: `vehicle.getPassengerRidingPosition(this)`
            // plus this entity's trip offset, from the seat `positionRider`
            // last put it on; half the narrower width, 0.0625 high.
            let vehicle_slab =
                m.extra
                    .seat
                    .filter(|s| m.extra.mount == Some(s.0))
                    .map(|(_, y_off, vbox)| {
                        let (vmin, vmax) = (vbox.min_position(), vbox.max_position());
                        let riding = [
                            (vmin.x + vmax.x) / 2.0 + (pos[0] - pose.current().x),
                            pos[1] + y_off,
                            (vmin.z + vmax.z) / 2.0 + (pos[2] - pose.current().z),
                        ];
                        (riding, (vmax.x - vmin.x) as f32, (max.x - min.x) as f32)
                    });
            emit(
                m.id,
                false,
                None,
                HitboxShape {
                    bounds: [[min.x, min.y, min.z], [max.x, max.y, max.z]],
                    position: pos,
                    eye: m.eye_height() as f32,
                    living: true,
                    view,
                    mob_motion: Some([m.velocity.x, m.velocity.y, m.velocity.z]),
                    vehicle_slab,
                    vehicle_attachment: m.extra.seat.map(|(vehicle, offset, _)| (vehicle, offset)),
                },
            );
        }
        let copy_dims = |id: u32, vanilla: [f32; 3]| -> ((f32, f32), f32) {
            let [w, h, e] = self.client_copy_answer(id, vanilla).unwrap_or(vanilla);
            ((w, h), e)
        };
        for item in &self.dropped {
            let pos = at(item.previous, item.position);
            // EntityType.ITEM: 0.25 by 0.25, eyes at 0.2125.
            let (size, eye) = copy_dims(item.id, [0.25, 0.25, 0.2125]);
            hitbox!(item.id, pos, size, eye, false, (0.0, 0.0));
        }
        // The other entities (EntityTypes sizes; eyes at 0.85 of the height
        // unless the type sets one).
        for p in &self.paintings {
            let (min, max) = p.bounds();
            let centre = std::array::from_fn(|i| (min[i] + max[i]) / 2.0);
            let eye = self
                .client_copy_eye_height_for_id(p.id)
                .map_or(0.425, |e| e as f32);
            entity_box!(p.id, min, max, centre, eye, false, step_view(p.step()));
        }
        for f in self.item_frames.iter().filter(|f| !f.invisible) {
            let (min, max) = f.bounds();
            let centre = std::array::from_fn(|i| (min[i] + max[i]) / 2.0);
            let eye = self
                .client_copy_eye_height_for_id(f.id)
                .map_or(0.0, |e| e as f32);
            entity_box!(f.id, min, max, centre, eye, false, step_view(f.step()));
        }
        for c in &self.cushions {
            let (min, max) = c.bounds();
            let p = c.position;
            entity_box!(c.id, min, max, [p.x, p.y, p.z], 0.2125, false, (0.0, c.yaw));
        }
        // Interaction: EntityDimensions.scalable(width, height), so its eyes
        // are at 0.85 of the height. Its rotation is not kept here.
        for (&id, i) in &self.interactions {
            let vanilla = super::entity_sizes::interaction_vanilla_dims(i.width, i.height);
            let b = self.client_interaction_bounds(id as u32, i);
            let eye = self
                .client_copy_answer(id as u32, vanilla)
                .unwrap_or(vanilla)[2];
            let p = i.position;
            entity_box!(
                id as u32,
                [b.min(Axis::X), b.min(Axis::Y), b.min(Axis::Z)],
                [b.max(Axis::X), b.max(Axis::Y), b.max(Axis::Z)],
                [p.x, p.y, p.z],
                eye,
                false,
                (0.0, 0.0),
            );
        }
        for a in self.armor_stands.iter().filter(|a| !a.invisible) {
            // ArmorStand.getDimensions: a marker has none, a small one is
            // half scale with its eyes at 0.9875; both times its `minecraft:scale`.
            let pose = self
                .remote
                .as_ref()
                .and_then(|r| r.entities.get(&(a.id as i32)))
                .map_or(mod_api::Pose::Standing, |t| t.pose);
            let vanilla = super::entity_sizes::armor_stand_vanilla_dims(a, pose);
            let [w, h, eye] = self.client_copy_answer(a.id, vanilla).unwrap_or_else(|| {
                super::entity_sizes::armor_stand_vanilla_dims(a, mod_api::Pose::Standing)
            });
            let size = (w, h);
            hitbox!(
                a.id,
                at(a.previous, a.position),
                size,
                eye,
                true,
                (0.0, a.render_yaw(alpha)),
            );
        }
        for b in &self.boats {
            let h = super::boats::HEIGHT as f32;
            let (size, eye) = copy_dims(b.id, [super::boats::WIDTH as f32, h, h]);
            hitbox!(
                b.id,
                at(b.previous, b.position),
                size,
                eye,
                false,
                (0.0, b.yaw),
            );
        }
        for c in &self.carts {
            let (w, h) = (
                super::minecarts::WIDTH as f32,
                super::minecarts::HEIGHT as f32,
            );
            let (size, eye) = copy_dims(c.id, [w, h, h * 0.85]);
            hitbox!(
                c.id,
                at(c.previous, c.position),
                size,
                eye,
                false,
                (0.0, c.yaw),
            );
        }
        for o in &self.orbs {
            let (size, eye) = copy_dims(o.id, [0.5, 0.5, 0.425]);
            hitbox!(
                o.id,
                at(o.previous, o.position),
                size,
                eye,
                false,
                (0.0, 0.0),
            );
        }
        for f in &self.falling {
            let (size, eye) = copy_dims(f.id, f.vanilla_dims());
            hitbox!(
                f.id,
                at(f.previous, f.position),
                size,
                eye,
                false,
                (0.0, 0.0),
            );
        }
        for t in &self.tnts {
            let (size, eye) = copy_dims(t.id, [0.98, 0.98, 0.15]);
            hitbox!(
                t.id,
                at(t.previous, t.position),
                size,
                eye,
                false,
                (0.0, 0.0),
            );
        }
        for c in &self.crystals {
            let p = c.position;
            let (size, eye) = copy_dims(c.id, [2.0, 2.0, 1.7]);
            hitbox!(c.id, [p.x, p.y, p.z], size, eye, false, (0.0, 0.0));
        }
        for p in &self.creatures.projectiles {
            let vanilla = super::entity_sizes::projectile_vanilla_dims(&p.kind);
            let eye = self.client_copy_answer(p.id, vanilla).unwrap_or(vanilla)[2];
            let bounds = self.client_projectile_bounds(p);
            let pos = at(p.previous, p.position);
            let offset = |v: Vec3| {
                [
                    pos[0] + (v.x - p.position.x),
                    pos[1] + (v.y - p.position.y),
                    pos[2] + (v.z - p.position.z),
                ]
            };
            emit(
                p.id,
                true,
                None,
                HitboxShape {
                    bounds: [offset(bounds.min_position()), offset(bounds.max_position())],
                    position: pos,
                    eye,
                    living: false,
                    view: (p.pitch, p.yaw),
                    mob_motion: None,
                    vehicle_slab: None,
                    vehicle_attachment: None,
                },
            );
        }
        for t in &self.tridents {
            let (size, eye) = copy_dims(t.id, [0.5, 0.5, 0.13]);
            projectile_box!(
                t.id,
                at(t.previous, t.position),
                size,
                eye,
                false,
                (t.pitch, t.yaw),
            );
        }
        for t in &self.potions.thrown {
            projectile_box!(
                t.id,
                at(t.previous, t.position),
                (0.25, 0.25),
                0.2125,
                false,
                (0.0, 0.0),
            );
        }
        // EntityType.EYE_OF_ENDER: 0.25 by 0.25, never turned; extends Entity, not Projectile.
        for (id, previous, now) in self.end.eye_motions() {
            let v = |p: glam::DVec3| Vec3::new(p.x, p.y, p.z);
            hitbox!(
                id,
                at(v(previous), v(now)),
                (0.25, 0.25),
                0.2125,
                false,
                (0.0, 0.0),
            );
        }
        for r in &self.rockets {
            // Projectile.updateRotation: the look follows the motion.
            let v = r.velocity;
            let yaw = v.x.atan2(v.z).to_degrees() as f32;
            let pitch = v.y.atan2(v.x.hypot(v.z)).to_degrees() as f32;
            let (size, eye) = copy_dims(r.id, [0.25, 0.25, 0.2125]);
            projectile_box!(
                r.id,
                at(r.previous, r.position),
                size,
                eye,
                false,
                (pitch, yaw),
            );
        }
        for h in self
            .hook
            .iter()
            .map(|h| (h.id(), h.previous, h.position))
            .chain(
                self.remote_hooks
                    .iter()
                    .map(|h| (h.id(), h.previous, h.position)),
            )
        {
            let (size, eye) = copy_dims(h.0, [0.25, 0.25, 0.2125]);
            projectile_box!(h.0, at(h.1, h.2), size, eye, false, (0.0, 0.0));
        }
        for b in &self.bolts {
            hitbox!(b.id, b.at, (0.0, 0.0), 0.0, false, (0.0, 0.0));
        }
        // AreaEffectCloud.getDimensions: diameter follows synced radius,
        // height is 0.5; EntityDimensions.scalable gives eyes at 85% height.
        for c in &self.potions.clouds {
            let (size, eye) = copy_dims(c.id, super::entity_sizes::cloud_vanilla_dims(c.radius));
            hitbox!(c.id, c.at, size, eye, false, (0.0, 0.0));
        }
        // The dragon: 16 by 8, a living entity; its parts follow
        // (`EnderDragon.getSubEntities`, in `showHitboxes`' own order).
        for d in self.dragon.iter() {
            let (size, eye) = copy_dims(d.id, [16.0, 8.0, 6.8]);
            hitbox!(
                d.id,
                at(d.previous, d.position),
                size,
                eye,
                true,
                (0.0, d.yaw),
            );
        }
        for d in self.dragon.iter().filter(|d| d.alive()) {
            for (index, bounds) in d.part_boxes_at(alpha).into_iter().enumerate() {
                let (min, max) = (bounds.min_position(), bounds.max_position());
                emit(
                    d.id + index as u32 + 1,
                    false,
                    Some(d.id),
                    HitboxShape {
                        bounds: [[min.x, min.y, min.z], [max.x, max.y, max.z]],
                        position: [(min.x + max.x) * 0.5, min.y, (min.z + max.z) * 0.5],
                        eye: 0.0,
                        living: false,
                        view: (0.0, 0.0),
                        mob_motion: None,
                        vehicle_slab: None,
                        vehicle_attachment: None,
                    },
                );
            }
        }
        // The player's own, unless the camera is in its head.
        if !self.camera_type.is_first_person()
            && let Some(p) = &self.player
        {
            let player_id = self.remote.as_ref().map_or(0, |r| r.entity_id as u32);
            let d = p.dimensions;
            let pos = [
                lerp(self.previous_position.x, p.position.x),
                lerp(self.previous_position.y, p.position.y),
                lerp(self.previous_position.z, p.position.z),
            ];
            hitbox!(
                player_id,
                pos,
                (d.width, d.height),
                d.eye_height,
                true,
                (self.pitch, self.yaw),
            );
        }
    }
}

fn draw_dragon_part(gizmos: &mut Gizmos, [min, max]: [[f64; 3]; 2]) {
    gizmos.cuboid(
        min,
        max,
        horizon_client::gizmos::DRAGON_PART,
        gizmos.hitboxes.line_width(),
    );
}

/// Geometry shared by the original debug draw and the native frame projection.
pub(in crate::game) struct HitboxShape {
    pub(in crate::game) bounds: [[f64; 3]; 2],
    pub(in crate::game) position: [f64; 3],
    pub(in crate::game) eye: f32,
    pub(in crate::game) living: bool,
    pub(in crate::game) view: (f32, f32),
    mob_motion: Option<[f64; 3]>,
    vehicle_slab: Option<([f64; 3], f32, f32)>,
    pub(in crate::game) vehicle_attachment: Option<(u32, f64)>,
}

impl HitboxShape {
    fn sized(
        position: [f64; 3],
        size: (f32, f32),
        eye: f32,
        living: bool,
        view: (f32, f32),
    ) -> Self {
        let [x, y, z] = position;
        let half = f64::from(size.0) / 2.0;
        Self {
            bounds: [
                [x - half, y, z - half],
                [x + half, y + f64::from(size.1), z + half],
            ],
            position,
            eye,
            living,
            view,
            mob_motion: None,
            vehicle_slab: None,
            vehicle_attachment: None,
        }
    }
}

/// Vanilla's `MC_DEBUG_SHOW_LOCAL_SERVER_ENTITY_HIT_BOXES` (default off):
/// Horizon's debug-flag channel is the `HORIZON_…` environment flag the
/// sibling debug toggles read, presence meaning on. The other half of
/// vanilla's gate, `MC_DEBUG_ENABLED`, is the hitboxes debug entry this
/// is built under — the same entry every other debug draw here checks.
fn show_local_server_entity_hitboxes() -> bool {
    std::env::var_os("HORIZON_DEBUG_SHOW_LOCAL_SERVER_ENTITY_HIT_BOXES").is_some()
}

/// The `EntityHitboxDebugRenderer.showHitboxes` views for one mob: its
/// client entity always, and — where this window runs its own server
/// and the show-local-server flag is on — the local-server entity too,
/// green (`-16711936`) and with the yellow delta-movement arrow. Both
/// carry the rider slab when the mob is seated. Debug-only: built only
/// under the hitboxes entry above.
fn mob_hitbox_views(
    min: [f64; 3],
    max: [f64; 3],
    position: [f64; 3],
    eye_height: f32,
    view: (f32, f32),
    delta_movement: [f64; 3],
    vehicle_slab: Option<([f64; 3], f32, f32)>,
    singleplayer_server: bool,
    show_local_server: bool,
) -> impl Iterator<Item = horizon_client::gizmos::HitboxView<'static>> {
    use horizon_client::gizmos::HitboxView;
    let client = HitboxView {
        min,
        max,
        position,
        eye_height,
        living: true,
        view,
        server_entity: false,
        delta_movement,
        vehicle_slab,
        dragon_parts: &[],
    };
    std::iter::once(client).chain((singleplayer_server && show_local_server).then_some(
        HitboxView {
            server_entity: true,
            ..client
        },
    ))
}

/// The (x, y) rotations whose view vector is the step of a direction.
fn step_view(step: [i32; 3]) -> (f32, f32) {
    let [x, y, z] = step.map(f64::from);
    (
        (-y).asin().to_degrees() as f32,
        (-x.atan2(z)).to_degrees() as f32,
    )
}

/// `DebugQueryHandler`: the last debug NBT query (F3+I) sent to the server
/// and what its answer completes. Only the newest query is answered.
#[derive(Debug)]
pub(super) struct DebugQuery {
    transaction: i32,
    pending: Option<QueryReply>,
}
impl Default for DebugQuery {
    fn default() -> Self {
        Self {
            transaction: -1,
            pending: None,
        }
    }
}
/// What a debug query's answer is copied into: the block command
/// (`copyCreateBlockCommand`) or the entity's (`copyCreateEntityCommand`).
#[derive(Clone, Debug, PartialEq)]
pub(super) enum QueryReply {
    Block {
        pos: [i32; 3],
        state: String,
    },
    Entity {
        id: u32,
        kind: String,
        position: Vec3,
    },
}
impl DebugQuery {
    /// `DebugQueryHandler.startTransaction`: the next transaction id, which
    /// replaces any query still waiting.
    fn start(&mut self, reply: QueryReply) -> i32 {
        self.pending = Some(reply);
        self.transaction = self.transaction.wrapping_add(1);
        self.transaction
    }
    /// `DebugQueryHandler.handleResponse`: what the answer to `transaction`
    /// completes, once, when it answers the newest query.
    fn answer(&mut self, transaction: i32) -> Option<QueryReply> {
        if transaction == self.transaction {
            self.pending.take()
        } else {
            None
        }
    }
}

/// The chunk generation facts, by name.
type DebugFacts = Vec<(String, String)>;

/// `DebugEntryChunkGeneration`'s `lastPos` and `result`: F3's density and biome builder
/// lines are sampled again only when the feet block or the dimension changes. Vanilla adds the group only inside its
/// server-level branch, so with no generator (a remote server, a LAN world joined, the server
/// thread not there yet) nothing is drawn and nothing of the last world is kept.
#[derive(Default)]
pub(super) struct DensityCache(Option<(&'static str, [i32; 3], DebugFacts)>);
impl DensityCache {
    /// The generator's lines to draw; `None` (and `sample` is `None`) without a generator.
    pub(super) fn facts(
        &mut self,
        dim: &'static str,
        feet: [i32; 3],
        sample: Option<impl FnOnce() -> DebugFacts>,
    ) -> Option<&[(String, String)]> {
        let Some(sample) = sample else {
            self.0 = None;
            return None;
        };
        if !self
            .0
            .as_ref()
            .is_some_and(|(d, f, _)| *d == dim && *f == feet)
        {
            self.0 = Some((dim, feet, sample()));
        }
        self.0.as_ref().map(|(_, _, facts)| facts.as_slice())
    }
    /// Another world: its generator, not the last one's line.
    pub(super) fn clear(&mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtering_shows_the_localized_mode_and_supported_multiplier() {
        use horizon_client::{lang, options_file::V, settings::Settings};

        let language = lang::Language::of(
            "de_de",
            [
                ("options.textureFiltering.none".into(), "Keine".into()),
                ("options.textureFiltering.rgss".into(), "RGSS".into()),
                (
                    "options.textureFiltering.anisotropic".into(),
                    "Anisotrop".into(),
                ),
            ],
        );
        lang::scoped(language, || {
            let mut settings = Settings::default();
            for (mode, bit, supported, expected) in [
                (1, 3, true, "RGSS"),
                (2, 2, true, "Anisotrop 4x"),
                (2, 3, true, "Anisotrop 8x"),
                (2, 3, false, "Anisotrop 1x"),
                (0, 3, true, "Keine"),
            ] {
                settings.file.set("textureFiltering", V::Int(mode));
                settings.file.set("maxAnisotropyBit", V::Int(bit));
                assert_eq!(
                    filtering_fact(&settings, supported).result().plain(),
                    expected
                );
            }
        });
    }

    fn block(x: i32) -> QueryReply {
        QueryReply::Block {
            pos: [x, 64, 0],
            state: "minecraft:chest[facing=north,type=single,waterlogged=false]".into(),
        }
    }

    /// `showHitboxes`: a mob is drawn twice — the white client box and
    /// the green (`-16711936`) local-server box with its yellow
    /// delta-movement arrow; both carry the rider slab — only where
    /// this window runs its own server *and* the show-local-server flag
    /// is on. With either off (a remote server, or the flag's default)
    /// there is no local-server pass and no delta arrow.
    #[test]
    fn a_local_server_mob_gets_a_green_hitbox_with_its_delta_arrow() {
        use horizon_client::gizmos::{WHITE, YELLOW};
        let slab = Some(([0.5, 64.7, 0.5], 1.4, 0.6));
        let views = |singleplayer_server: bool, show_local_server: bool| {
            mob_hitbox_views(
                [0.2, 64.0, 0.2],
                [0.8, 65.8, 0.8],
                [0.5, 64.0, 0.5],
                1.62,
                (0.0, 0.0),
                [0.0, 0.0, 0.25],
                slab,
                singleplayer_server,
                show_local_server,
            )
        };
        let draw = |singleplayer_server: bool, show_local_server: bool| {
            let mut g = Gizmos::default();
            for v in views(singleplayer_server, show_local_server) {
                g.show_hitboxes(&v);
            }
            g
        };
        // Client pass: box, slab, eye slab, view arrow (12+12+12+5).
        // Server pass: the same plus the delta arrow (41+5).
        let g = draw(true, true);
        assert_eq!(g.lines.len(), 41 + 46);
        assert_eq!(g.lines[0].color, WHITE);
        assert_eq!(g.lines[41].color, 0xFF00_FF00, "-16711936 server box");
        let delta = g.lines[41 + 41];
        assert_eq!(delta.color, YELLOW, "-256 delta arrow");
        assert_eq!(delta.start, [0.5, 64.0, 0.5]);
        assert_eq!(delta.end, [0.5, 64.0, 0.75]);
        // The rider slab is drawn in both passes.
        assert_eq!(
            g.lines.iter().filter(|l| l.color == YELLOW).count(),
            12 + 12 + 5
        );
        // Flag off (its default), or no local server: client view only.
        for both in [(true, false), (false, true), (false, false)] {
            let g = draw(both.0, both.1);
            assert_eq!(g.lines.len(), 41, "{both:?}");
        }
        let g = draw(true, false);
        assert_eq!(
            g.lines.iter().filter(|l| l.color == YELLOW).count(),
            12,
            "only the rider slab, no delta arrow"
        );
    }

    /// `KeyboardHandler`: F3+1 shows the profiler's pie chart (and the overlay); while it
    /// shows, a number key without F3 opens a section and still reaches the game, 0 goes back,
    /// and with F3 held a number key is a debug key, not the chart's.
    #[test]
    fn f3_1_shows_the_pie_chart_and_number_keys_open_its_sections() {
        use horizon_client::spans::Span;
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.debug_key(KeyCode::F3, KeyAction::Press);
        assert!(game.debug_key(KeyCode::Digit1, KeyAction::Press));
        game.debug_key(KeyCode::Digit1, KeyAction::Release);
        game.debug_key(KeyCode::F3, KeyAction::Release);
        assert!(game.debug && game.debug_charts.profiler.shown);
        assert!(game.debug_chart_lines()[0].contains("Profiler visible"));
        let spans = [
            Span {
                name: "tick",
                ms: 12.0,
                cpu_ms: None,
                depth: 0,
            },
            Span {
                name: "renderer",
                ms: 4.0,
                cpu_ms: None,
                depth: 0,
            },
        ];
        // The first frame turns the render thread's spans on; the second is collected.
        for _ in 0..2 {
            let overlay = game.debug;
            game.debug_charts
                .profiler
                .frame(overlay, Duration::from_millis(20), &spans);
        }
        // [1] tick, [2] unspecified, [3] renderer (a tie goes by name, backwards).
        assert!(!game.debug_key(KeyCode::Digit1, KeyAction::Press));
        game.debug_key(KeyCode::Digit1, KeyAction::Release);
        assert_eq!(game.debug_charts.profiler.path(), ["tick"]);
        game.debug_key(KeyCode::Numpad0, KeyAction::Press);
        game.debug_key(KeyCode::Numpad0, KeyAction::Release);
        assert!(game.debug_charts.profiler.path().is_empty());
        game.debug_key(KeyCode::F3, KeyAction::Press);
        game.debug_key(KeyCode::Digit2, KeyAction::Press);
        game.debug_key(KeyCode::Digit2, KeyAction::Release);
        game.debug_key(KeyCode::F3, KeyAction::Release);
        assert!(game.debug_charts.profiler.path().is_empty());
        horizon_client::spans::record_for_chart(false);
    }

    #[test]
    fn a_debug_query_is_answered_once_and_only_the_newest() {
        let mut q = DebugQuery::default();
        // The first transaction is 0 (the handler starts at -1).
        assert_eq!(q.start(block(1)), 0);
        assert_eq!(q.answer(0), Some(block(1)));
        assert_eq!(q.answer(0), None);
        // A second press before the first answer: the older answer is ignored
        // and the newer one copies the newer target.
        assert_eq!(q.start(block(2)), 1);
        assert_eq!(q.start(block(3)), 2);
        assert_eq!(q.answer(1), None);
        assert_eq!(q.answer(2), Some(block(3)));
    }

    #[test]
    fn the_density_line_is_sampled_when_the_block_or_the_dimension_changes() {
        let mut cache = DensityCache::default();
        let samples = std::cell::Cell::new(0);
        let at = |cache: &mut DensityCache, dim, feet, present: bool| {
            let sample = || {
                samples.set(samples.get() + 1);
                vec![("Final Density".to_owned(), samples.get().to_string())]
            };
            cache
                .facts(dim, feet, present.then_some(sample))
                .and_then(|facts| facts.first().map(|f| f.1.clone()))
        };
        // Standing still draws the first sample again and again.
        assert_eq!(at(&mut cache, "o", [0, 70, 0], true).as_deref(), Some("1"));
        assert_eq!(at(&mut cache, "o", [0, 70, 0], true).as_deref(), Some("1"));
        // A new block, then a new dimension at the same block, sample again.
        assert_eq!(at(&mut cache, "o", [1, 70, 0], true).as_deref(), Some("2"));
        assert_eq!(at(&mut cache, "n", [1, 70, 0], true).as_deref(), Some("3"));
        // No generator: nothing is drawn, nothing is kept, even on the same block.
        assert_eq!(at(&mut cache, "n", [1, 70, 0], false), None);
        assert_eq!(at(&mut cache, "n", [1, 70, 0], true).as_deref(), Some("4"));
        // Another world clears it too.
        cache.clear();
        assert_eq!(at(&mut cache, "n", [1, 70, 0], true).as_deref(), Some("5"));
    }

    /// `Minecraft.showDebugChat`: a client system message
    /// (`ChatComponent.addClientSystemMessage`, `GuiMessageSource.SYSTEM_CLIENT`)
    /// the Chat option never hides, while a server system message is taken
    /// at Commands Only (`ChatVisibility::System` keeps system messages)
    /// and Hidden.
    #[test]
    #[ignore = "daily"]
    fn debug_chat_shows_at_every_chat_visibility() {
        use crate::game::native_entity_refs::tests::with_game;
        use horizon_client::chat::{ChatAbilities, ChatVisibility};
        with_game(|game| {
            for (visibility, server_shows) in [(0u8, 1u64), (1, 1), (2, 0)] {
                game.ui.chat.set_abilities(
                    &game.gui.atlas.font,
                    ChatAbilities::new(ChatVisibility::from_option(visibility)),
                );
                let before = game.ui.chat.received;
                game.show_debug_chat(Text::literal("debug probe"));
                assert_eq!(
                    game.ui.chat.received,
                    before + 1,
                    "a debug line shows at chat visibility {visibility}"
                );
                let before = game.ui.chat.received;
                game.system_message(Text::literal("server probe"));
                assert_eq!(
                    game.ui.chat.received,
                    before + server_shows,
                    "a server line at chat visibility {visibility}"
                );
            }
        });
    }
}
