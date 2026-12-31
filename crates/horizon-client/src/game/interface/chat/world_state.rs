// World clocks, game rules syncing, world state persistence, and screenshot capture.

impl Game<'_> {
    /// Advance every registered clock (ServerClockManager.init makes one per
    /// WORLD_CLOCK element and tick ticks them all) when `advance_time` allows
    /// it: each at its own rate, unless paused. The active clock's total is World.day_time.
    pub(super) fn advance_clock(&mut self) {
        self.sky_darken_memo.set(None);
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ADVANCE_TIME)
        {
            // The rule may have just been turned off: tell the guests the clock stopped.
            self.sync_hub_clocks();
            return;
        }
        for name in world_clock_names(
            self.ui.registries.ids("minecraft:world_clock"),
            &self.ui.command_clocks,
            self.active_clock(),
        ) {
            // A dimension type with a held time runs on a clock that stands still at it.
            if horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(&name).is_some() {
                continue;
            }
            let state = self.command_clock_state(&name);
            if state.paused {
                continue;
            }
            state.partial += state.rate;
            let whole = state.partial.floor();
            state.partial -= whole;
            let total = self.command_clock_time(&name) + whole as i64;
            self.set_command_clock_time(&name, total);
        }
        self.sync_hub_clocks();
    }
    /// The clock `World.day_time` follows (`UiState::active_clock`).
    pub(in crate::game) fn active_clock(&self) -> &str {
        if self.ui.active_clock.is_empty() {
            OVERWORLD_CLOCK
        } else {
            &self.ui.active_clock
        }
    }
    /// `ServerClockManager.getTotalTicks` of `clock`: the active one's is the world's day time,
    /// another's the table's (0 for a clock the world has not met), and a clock a level's type
    /// holds at a time is always that time.
    pub(in crate::game) fn command_clock_time(&self, clock: &str) -> i64 {
        if let Some(time) =
            horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(clock)
        {
            return time;
        }
        clock_total(
            clock,
            self.active_clock(),
            self.world.day_time,
            self.world.end_clock,
            &self.ui.command_clocks,
        )
    }
    /// Every clock this world has met with its total, for a loot roll's `time_check`.
    pub(in crate::game) fn loot_clocks(&self) -> Vec<(String, i64)> {
        [self.active_clock(), "minecraft:the_end"]
            .into_iter()
            .chain(self.ui.command_clocks.keys().map(String::as_str))
            .map(|clock| (clock.to_owned(), self.command_clock_time(clock)))
            .collect()
    }
    /// The named clock's total the sky samples a timeline on: a remote
    /// client's `ClientClockManager` total, else the integrated server's.
    pub(in crate::game) fn named_clock_time(&self, clock: &str) -> i64 {
        if let Some(time) =
            horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(clock)
        {
            return time;
        }
        match &self.remote {
            Some(remote) => remote.clock_time_by_name(clock),
            None => self.command_clock_time(clock),
        }
    }
    pub(in crate::game) fn set_command_clock_time(&mut self, clock: &str, total: i64) {
        // A held time is the dimension type's, not the world's: `/time` and a clock's tick
        // leave it where it is.
        if horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(clock).is_some() {
            return;
        }
        if clock == "minecraft:the_end" {
            self.world.end_clock = total;
        }
        if clock == self.active_clock() {
            self.world.day_time = total;
        } else {
            self.ui
                .command_clocks
                .entry(clock.to_owned())
                .or_default()
                .0 = total;
        }
    }
    /// `ServerClockManager.getInstance`: the rate, partial tick and pause of `clock`.
    pub(in crate::game) fn command_clock_state(&mut self, clock: &str) -> &mut WorldClock {
        if clock == OVERWORLD_CLOCK {
            &mut self.ui.clock
        } else if clock == "minecraft:the_end" {
            &mut self.ui.end_clock
        } else {
            &mut self
                .ui
                .command_clocks
                .entry(clock.to_owned())
                .or_default()
                .1
        }
    }
    /// The clock the day time of `dim`'s level follows: its dimension type's default clock, else
    /// the Overworld's.
    pub(in crate::game) fn level_clock_name(&self, dim: crate::game::Dim) -> String {
        self.dimension_type_of(dim)
            .default_clock
            .clone()
            .unwrap_or_else(|| OVERWORLD_CLOCK.to_owned())
    }
    /// What the LAN hub's time packets need: the Overworld's total while `World.day_time` follows
    /// another clock, that clock with its rate, and every known world clock's full-sync state
    /// (`ServerClockInstance.packNetworkState`).
    pub(in crate::game) fn sync_hub_clocks(&mut self) {
        if self.lan.is_none() {
            return;
        }
        let advancing = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ADVANCE_TIME);
        let synced = collect_hub_clocks(
            self.active_clock(),
            self.world.day_time,
            self.world.end_clock,
            self.ui.clock,
            self.ui.end_clock,
            &self.ui.command_clocks,
            self.ui.registries.ids("minecraft:world_clock"),
            advancing,
        );
        if let Some(host) = self.lan.as_mut() {
            host.hub.overworld_partial = synced.overworld_partial;
            host.hub.end_partial = synced.end_partial;
            host.hub.overworld_day = synced.overworld_day;
            host.hub.level_clock = synced.level_clock;
            host.hub.clocks = synced.clocks;
        }
    }
    /// A `/time` mutation of a clock instance (`ServerClockManager.modifyClock`):
    /// refresh what the hub would tell and bump its clock revision for the next
    /// publication to each audience, partial resets included — the jump threshold
    /// in `sync_world` alone would swallow a reset whose total barely moved.
    pub(in crate::game) fn note_clock_mutation(&mut self) {
        self.sky_darken_memo.set(None);
        self.sync_hub_clocks();
        if let Some(host) = self.lan.as_mut() {
            host.hub.clock_revision = host.hub.clock_revision.wrapping_add(1);
        }
    }
    /// Makes `to` the clock `World.day_time` follows, as the level entered has it as its default
    /// clock: the clock that was followed keeps its total in the table. Returns the total
    /// `World.day_time` takes.
    pub(in crate::game) fn switch_clock(&mut self, to: &str) -> i64 {
        let from = self.active_clock().to_owned();
        if from == to {
            return self.world.day_time;
        }
        // A level whose type holds its time answers that time, whatever the table holds.
        if let Some(time) = horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(to) {
            let total = self.world.day_time;
            if from == "minecraft:the_end" {
                self.world.end_clock = total;
            }
            self.ui.command_clocks.entry(from).or_default().0 = total;
            self.ui.active_clock = to.to_owned();
            return time;
        }
        let total = self.world.day_time;
        if from == "minecraft:the_end" {
            self.world.end_clock = total;
        }
        self.ui.command_clocks.entry(from).or_default().0 = total;
        self.ui.active_clock = to.to_owned();
        if to == "minecraft:the_end" {
            self.world.end_clock
        } else {
            self.ui.command_clocks.entry(to.to_owned()).or_default().0
        }
    }
    /// `ServerClockInstance.packNetworkState`: the rate players' clients
    /// advance the overworld clock at, 0 while it is paused (`/time pause`)
    /// or `advance_time` is off.
    pub(super) fn network_clock_rate(&self) -> f32 {
        if self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ADVANCE_TIME)
            && !self.ui.clock.paused
        {
            self.ui.clock.rate
        } else {
            0.0
        }
    }
    /// The engine-side rule values (block behaviour and health).
    pub(super) fn level_rules(&self) -> horizon_world::level::GameRules {
        let r = &self.ui.rules;
        horizon_world::level::GameRules {
            water_source_conversion: r
                .bool_at(horizon_client::gamerules::vanilla::WATER_SOURCE_CONVERSION),
            lava_source_conversion: r
                .bool_at(horizon_client::gamerules::vanilla::LAVA_SOURCE_CONVERSION),
            random_tick_speed: r.int_at(horizon_client::gamerules::vanilla::RANDOM_TICK_SPEED),
            block_drops: r.bool_at(horizon_client::gamerules::vanilla::BLOCK_DROPS),
            mob_griefing: r.bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING),
            max_snow_accumulation_height: r
                .int_at(horizon_client::gamerules::vanilla::MAX_SNOW_ACCUMULATION_HEIGHT),
            spawn_mobs: r.bool_at(horizon_client::gamerules::vanilla::SPAWN_MOBS),
            spawn_monsters: r.bool_at(horizon_client::gamerules::vanilla::SPAWN_MONSTERS),
            fire_spread_radius_around_player: r
                .int_at(horizon_client::gamerules::vanilla::FIRE_SPREAD_RADIUS_AROUND_PLAYER),
            spread_vines: r.bool_at(horizon_client::gamerules::vanilla::SPREAD_VINES),
            tnt_explodes: r.bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES),
        }
    }
    /// Apply rules mirrored in other state (natural regeneration, difficulty).
    pub(super) fn sync_rules(&mut self) {
        self.world.health_rules.natural_regeneration = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::NATURAL_HEALTH_REGENERATION);
        // Player.isInvulnerableTo: the damage-type rules.
        self.world.health_rules.drowning_damage = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::DROWNING_DAMAGE);
        self.world.health_rules.fall_damage = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::FALL_DAMAGE);
        self.world.health_rules.fire_damage = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::FIRE_DAMAGE);
        self.world.health_rules.freeze_damage = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::FREEZE_DAMAGE);
        horizon_client::mobs::sulfur_cube::set_tnt_explodes(
            self.ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES),
        );
        use horizon_world::food::Difficulty;
        self.world.health_rules.difficulty = match self.ui.difficulty {
            0 => Difficulty::Peaceful,
            1 => Difficulty::Easy,
            3 => Difficulty::Hard,
            _ => Difficulty::Normal,
        };
    }
    /// `ServerClockManager.ServerClockInstance.loadFrom`: restore the existing
    /// Overworld state when a world opens; clear the other command-state cache.
    /// The carrier store's open-time state settles here too, before the
    /// first tick and any player: a refusal fails the open.
    pub(super) fn load_world_state(&mut self) -> crate::Result<()> {
        self.ui.dispatcher = SessionDispatcher(Arc::new(
            horizon_client::command::vanilla::session_dispatcher(
                &self.level.rule_registry,
                &self.level.enabled_features,
            ),
        ));
        self.restore_native_commands();
        self.ui.clock = WorldClock::default();
        self.ui.end_clock = WorldClock::default();
        self.ui.command_clocks.clear();
        // PrimaryLevelData: the difficulty comes back from level.dat's difficulty_settings.
        self.ui.difficulty = self.level.difficulty_id();
        self.ui.active_clock = OVERWORLD_CLOCK.to_owned();
        if let Ok(bytes) = std::fs::read(self.world_root.join("data/minecraft/world_clocks.dat"))
            && let Ok(raw) = horizon_world::compression::Compression::Gzip.decode(&bytes, 1 << 20)
            && let Ok((root, _)) =
                horizon_core::nbt::read_named(&raw, horizon_core::nbt::Limits::default())
            && let Some(horizon_core::nbt::Tag::Compound(clocks)) = root.tag.get("data")
        {
            use horizon_core::nbt::Tag;
            for (name, c) in clocks {
                let mut state = WorldClock::default();
                if let Some(Tag::Float(r)) = c.get("rate") {
                    state.rate = f32::from_bits(*r);
                }
                if let Some(Tag::Float(p)) = c.get("partial_tick") {
                    state.partial = f32::from_bits(*p);
                }
                if let Some(Tag::Byte(p)) = c.get("paused") {
                    state.paused = *p != 0;
                }
                let total = match c.get("total_ticks") {
                    Some(Tag::Long(t)) => *t,
                    _ => 0,
                };
                let name = name.to_string_lossy();
                if name == OVERWORLD_CLOCK {
                    self.ui.clock = state;
                } else if name == "minecraft:the_end" {
                    self.ui.end_clock = state;
                } else {
                    self.ui.command_clocks.insert(name, (total, state));
                }
            }
        }
        // The level the world opens in follows its own default clock; the Overworld's total
        // (level.dat's day time, already in World.day_time) goes to the table.
        let clock = self.level_clock_name(self.dim);
        self.world.day_time = self.switch_clock(&clock);
        self.sync_hub_clocks();
        self.clear_chat_for_new_session(false);
        self.build_registries();
        self.load_scoreboard();
        // `ServerClockManager.init`: one instance per registered world clock,
        // loaded above where the save had it; the rest start at 0 here and
        // tick from the first tick, never-met clocks included.
        for name in self.ui.registries.ids("minecraft:world_clock").to_vec() {
            if name != OVERWORLD_CLOCK && name != "minecraft:the_end" {
                self.ui.command_clocks.entry(name).or_default();
            }
        }
        // The world opens with its test instances (`Registries.TEST_INSTANCE`).
        self.snapshot_test_defs()?;
        self.sync_rules();
        self.carrier_world_opened()
    }
    /// Save the clock beside level.dat (Level.write saves the game rules: a
    /// second writer of game_rules.dat could leave it with the rules loaded
    /// when the world opened).
    pub(super) fn save_world_state(&mut self) {
        if self.world_root.as_os_str().is_empty() {
            return;
        }
        use horizon_core::nbt::Tag;
        // Every clock the world has met is saved; the fields of a clock Horizon does not model
        // stay as saved, and (like vanilla's codec) rate, partial tick and pause are omitted
        // while they have their defaults.
        let path = self.world_root.join("data/minecraft/world_clocks.dat");
        let existing = horizon_client::save::read_dat(&path);
        let mut data = match existing.as_ref().and_then(|r| r.get("data")) {
            Some(d @ Tag::Compound(_)) => d.clone(),
            _ => Tag::Compound(Default::default()),
        };
        let mut clocks = vec![(
            OVERWORLD_CLOCK.to_owned(),
            self.command_clock_time(OVERWORLD_CLOCK),
            self.ui.clock,
        )];
        clocks.push((
            "minecraft:the_end".to_owned(),
            self.command_clock_time("minecraft:the_end"),
            self.ui.end_clock,
        ));
        for (name, (_, state)) in &self.ui.command_clocks {
            if name != OVERWORLD_CLOCK && name != "minecraft:the_end" {
                clocks.push((name.clone(), self.command_clock_time(name), *state));
            }
        }
        for (name, total, c) in clocks {
            let mut clock = match data.get(&name) {
                Some(c @ Tag::Compound(_)) => c.clone(),
                _ => Tag::Compound(Default::default()),
            };
            if let Tag::Compound(map) = &mut clock {
                map.insert("total_ticks".into(), Tag::Long(total));
                for (key, value, default) in [
                    (
                        "partial_tick",
                        Tag::Float(c.partial.to_bits()),
                        c.partial == 0.0,
                    ),
                    ("rate", Tag::Float(c.rate.to_bits()), c.rate == 1.0),
                    ("paused", Tag::Byte(i8::from(c.paused)), !c.paused),
                ] {
                    if default {
                        map.remove(&key.into());
                    } else {
                        map.insert(key.into(), value);
                    }
                }
            }
            if let Tag::Compound(map) = &mut data {
                map.insert(name.as_str().into(), clock);
            }
        }
        let root = Tag::compound([
            ("data", data),
            ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
        ]);
        if let Err(e) = horizon_client::save::write_dat(&path, root) {
            log::warn!("the world clocks were not written: {e}");
        }
    }
    /// F1 hides the HUD (see `hud`); the screenshot key still works.
    pub(super) fn toggle_hide_gui(&mut self) {
        self.ui.toggle_hide_gui();
    }
    /// F2: ScreenShot.grab into `screenshots/` with vanilla's file name.
    pub(super) fn take_screenshot(&mut self) -> Option<std::path::PathBuf> {
        if self.screenshot_sequence.is_some() {
            return None;
        }
        let dir = horizon_client::logging::player_dir().join("screenshots");
        if std::fs::create_dir_all(&dir).is_err() {
            return None;
        }
        let name = screenshot_name(&dir, &self.ui.screenshot_messages);
        let renderer = self.renderer.as_mut()?;
        let path = dir.join(name);
        // A second shortcut before rendering replaces the queued frame. Release
        // that request's name: no readback will arrive to finish it.
        if let Some(replaced) = renderer.screenshot.as_ref() {
            self.ui.screenshot_messages.retain(|p| *p != replaced.path);
        }
        renderer.screenshot = Some(horizon_client::gfx::ScreenshotRequest {
            path: path.clone(),
            size: None,
            scaled: true,
            background: true,
        });
        self.ui.screenshot_messages.push(path.clone());
        Some(path)
    }
    /// `Minecraft.handleGlobalKeyPress`'s screenshot branch: the
    /// `key.screenshot` mapping (F2 by default) takes the picture before a
    /// screen or a text box sees the key, and the debug modifier suppresses it.
    pub(super) fn screenshot_shortcut(&mut self, key: KeyCode, repeat: bool) -> bool {
        if repeat
            || horizon_client::keybinds::key_name(key)
                != Some(self.settings.keys.get("key.screenshot"))
        {
            return false;
        }
        self.screenshot_action()
    }
    /// key.screenshot from any device: not while F3 is down, where F3+F2 is a
    /// debug key.
    pub(super) fn screenshot_action(&mut self) -> bool {
        if self.debug_keys.modifier_down {
            return false;
        }
        let _ = self.take_screenshot();
        true
    }
    /// Readback is complete: fire the client hook, then save the image it left.
    pub(super) fn save_screenshot(
        &mut self,
        mut pending: horizon_client::gfx::PendingScreenshot,
    ) -> Option<std::result::Result<[u32; 2], String>> {
        if self.options.agent_session.is_some() {
            pending.no_replace = true;
        }
        if !self.ui.screenshot_messages.contains(&pending.path) {
            if !pending.background {
                return Some(pending.save().map_err(|e| e.to_string()));
            }
            self.ui
                .screenshot_writes
                .push(super::screenshot_writer::ScreenshotWrite::start(
                    pending, None, None, false,
                ));
            return None;
        }
        let at = self
            .ui
            .screenshot_messages
            .iter()
            .position(|p| *p == pending.path)
            .unwrap();
        let mut file_name = pending
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut message = None;
        let mut cancel = false;
        let hook = super::native_screenshot_request::HookRunning::start(&self.ui.screenshot_hook);
        self.native_screenshot(
            pending.image_mut(),
            &mut file_name,
            &mut message,
            &mut cancel,
        );
        drop(hook);
        let by_mod = self
            .ui
            .mod_screenshot
            .take_if(|path| *path == pending.path)
            .is_some();
        if cancel {
            self.ui.screenshot_messages.remove(at);
            // A listener that cancels with an empty message took the pixels for itself (an in-memory capture
            // started by `request_screenshot`): it writes no file and posts no line.
            if let Some(line) = screenshot_cancel_line(message) {
                self.post_screenshot_chat(line);
            }
            return None;
        }
        if by_mod {
            // Charged before the writer starts, at no less than the minimum, so a hook that
            // shrinks the image can't make captures free.
            let charge =
                super::native_screenshot_request::mod_screenshot_charge(pending.raw_bytes());
            if !super::native_screenshot_request::within_budget(
                self.ui.mod_screenshot_bytes,
                charge,
            ) {
                self.ui.screenshot_messages.remove(at);
                self.post_screenshot_chat(Text::translate(
                    "screenshot.failure",
                    &[Text::literal(
                        "mod screenshots have used this session's budget",
                    )],
                ));
                return None;
            }
            pending.no_replace = true;
            self.ui.mod_screenshot_bytes += charge;
        }
        let root = horizon_client::logging::player_dir().join("screenshots");
        self.ui
            .screenshot_writes
            .push(super::screenshot_writer::ScreenshotWrite::start(
                pending,
                Some((root, file_name)),
                message,
                true,
            ));
        None
    }
    /// After a frame: report a finished F2 screenshot in chat.
    pub(super) fn finish_screenshot(
        &mut self,
        result: &std::result::Result<[u32; 2], String>,
        message: Option<Text>,
    ) {
        if self.ui.screenshot_messages.is_empty() {
            return;
        }
        let path = self.ui.screenshot_messages.remove(0);
        let message = match result {
            Ok(_) => {
                log::info!("Saved screenshot to {}", path.display());
                message.unwrap_or_else(|| screenshot_saved_line(&path, None))
            }
            Err(e) => Text::translate("screenshot.failure", &[Text::literal(e.clone())]),
        };
        self.post_screenshot_chat(message);
    }

    fn post_screenshot_chat(&mut self, message: Text) {
        let focused = self.chat_focused();
        self.ui.chat.add(
            &self.gui.atlas,
            message,
            None,
            ChatSource::Client,
            self.visual_ticks(),
            focused,
        );
    }
}

/// The chat line for a saved screenshot: vanilla's, linking the file, or with its HDR copy
/// (`hdr`) Horizon's, linking both.
pub(super) fn screenshot_saved_line(path: &std::path::Path, hdr: Option<&std::path::Path>) -> Text {
    let link = |path: &std::path::Path| {
        Text::styled(
            path.file_name().unwrap_or_default().to_string_lossy(),
            Style {
                underlined: Some(true),
                click: Some(ClickEvent::OpenFile(path.to_string_lossy().into_owned())),
                ..Style::default()
            },
        )
    };
    match hdr {
        Some(hdr) => Text::translate("horizon.screenshot.success_hdr", &[link(path), link(hdr)]),
        None => Text::translate("screenshot.success", &[link(path)]),
    }
}

/// `ScreenshotEvent.getCancelMessage`: the listener's line, or the default reason. An empty literal is
/// no line at all: a mod that took the pixels for itself leaves nothing in chat.
pub(super) fn screenshot_cancel_line(message: Option<Text>) -> Option<Text> {
    // The empty literal itself, by component: `Text` compares by rendered spans, which would also take a
    // translation or other component that happens to render to nothing.
    let empty = Text::literal("").component();
    if message.as_ref().is_some_and(|m| m.component() == empty) {
        return None;
    }
    Some(message.unwrap_or_else(|| {
        Text::translate(
            "screenshot.failure",
            &[Text::translate("horizon.screenshot.canceled", &[])],
        )
    }))
}
/// `yyyy-MM-dd_HH.mm.ss[_n].png` (Util.getFilenameFormattedDateTime, in local time).
pub fn screenshot_name(dir: &std::path::Path, pending: &[std::path::PathBuf]) -> String {
    // Util.getFilenameFormattedDateTime: the local date and time.
    let base = chrono::Local::now().format("%Y-%m-%d_%H.%M.%S").to_string();
    let mut n = 1;
    loop {
        let name = if n == 1 {
            format!("{base}.png")
        } else {
            format!("{base}_{n}.png")
        };
        let path = dir.join(&name);
        if !path.exists() && !pending.contains(&path) {
            return name;
        }
        n += 1;
    }
}

struct HubClockSync {
    overworld_day: Option<i64>,
    level_clock: Option<(String, f32, f32)>,
    overworld_partial: f32,
    end_partial: f32,
    clocks: BTreeMap<String, (i64, f32, f32)>,
}

fn world_clock_names(
    registered: &[String],
    command_clocks: &BTreeMap<String, (i64, WorldClock)>,
    active: &str,
) -> Vec<String> {
    let mut names: Vec<String> = command_clocks.keys().cloned().collect();
    for name in registered {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    for name in [OVERWORLD_CLOCK, "minecraft:the_end", active] {
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
    }
    names
}

fn clock_total(
    clock: &str,
    active: &str,
    day_time: i64,
    end_clock: i64,
    command_clocks: &BTreeMap<String, (i64, WorldClock)>,
) -> i64 {
    if let Some(time) = horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(clock) {
        return time;
    }
    if clock == active {
        day_time
    } else if clock == "minecraft:the_end" {
        end_clock
    } else {
        command_clocks.get(clock).map_or(0, |c| c.0)
    }
}

fn collect_hub_clocks(
    active: &str,
    day_time: i64,
    end_clock: i64,
    overworld_state: WorldClock,
    end_state: WorldClock,
    command_clocks: &BTreeMap<String, (i64, WorldClock)>,
    registered: &[String],
    advancing: bool,
) -> HubClockSync {
    // A paused clock, a clock a level's type holds at a time, or `advance_time` off, is a
    // rate of 0 to the guests, as for the Overworld's.
    let effective_rate = |name: &str, state: WorldClock| {
        if advancing
            && !state.paused
            && horizon_world::dimension_type::DimensionFacts::fixed_time_of_clock(name).is_none()
        {
            state.rate
        } else {
            0.0
        }
    };
    let read_state = |name: &str| {
        if name == OVERWORLD_CLOCK {
            overworld_state
        } else if name == "minecraft:the_end" {
            end_state
        } else {
            command_clocks
                .get(name)
                .map_or_else(WorldClock::default, |c| c.1)
        }
    };

    let mut clocks = BTreeMap::new();
    for name in world_clock_names(registered, command_clocks, active) {
        let state = read_state(&name);
        let total = clock_total(&name, active, day_time, end_clock, command_clocks);
        clocks.insert(
            name.clone(),
            (total, state.partial, effective_rate(&name, state)),
        );
    }

    let active_state = read_state(active);
    let active_rate = effective_rate(active, active_state);
    let (overworld_day, level_clock) = if active == OVERWORLD_CLOCK {
        (None, None)
    } else {
        (
            Some(clock_total(
                OVERWORLD_CLOCK,
                active,
                day_time,
                end_clock,
                command_clocks,
            )),
            Some((active.to_owned(), active_rate, active_state.partial)),
        )
    };

    HubClockSync {
        overworld_day,
        level_clock,
        overworld_partial: overworld_state.partial,
        end_partial: end_state.partial,
        clocks,
    }
}
