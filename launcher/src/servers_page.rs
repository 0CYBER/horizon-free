//! The Servers page: create a server in one dialog, then start, stop and watch it, give friends its
//! address, manage who may join, change its settings, back it up and update it, all with buttons. Every
//! action runs `horizon-server` or calls the running server's control API (`horizon_launcher::servers`).
use super::line_edit::{self, Key, LineEdit};
use super::*;
use horizon_launcher::heads;
use horizon_launcher::servers::{
    self, Applied, Backup, Entry, Fix, NewServer, Problem, Status, World,
};
use horizon_theme::glass::radius;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

#[path = "glass_server_dialog.rs"]
mod glass_server_dialog;
#[path = "glass_servers.rs"]
mod glass_servers;
use glass_servers::glass_setting_row;
#[path = "servers_format.rs"]
mod servers_format;
use servers_format::{backup_label, bytes, uptime};
#[path = "servers_settings_state.rs"]
mod settings_state;
use settings_state::{ApplyFollowup, SettingsSync};

/// One consent boundary for every launcher-managed start/restart route.
fn run_managed_server(
    tx: &std::sync::mpsc::Sender<backend::Msg>,
    dir: &Path,
    args: &[&str],
    log: &dyn Fn(String),
) -> Result<(), Problem> {
    crate::jar_launch::with_consent(tx, |permission| {
        servers::run_managed(dir, args, log, permission)
    })
}

/// The servers this launcher started in this session, stopped when it closes unless they run as a
/// service (`stop_on_quit`).
static STARTED_HERE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// How often the open server's status and log are read, and the list's.
const POLL_OPEN: Duration = Duration::from_millis(1000);
const POLL_LIST: Duration = Duration::from_secs(3);

/// Lines of the server's log kept on the page.
const CONSOLE_KEEP: usize = 1000;

/// The Settings tab's fields for server.toml's `[launch]`, with their keys.
const SERVER_LAUNCH: [(Field, &str); 4] = [
    (Field::ServerBefore, "before"),
    (Field::ServerWrapper, "wrapper"),
    (Field::ServerAfter, "after"),
    (Field::ServerEnv, "env"),
];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Field {
    Name,
    Seed,
    Players,
    Command,
    AddPlayer,
    Motd,
    Port,
    BackupPath,
    Token,
    Email,
    /// The instance dialog's (`instances_page.rs`).
    InstanceName,
    InstanceGroup,
    /// Its search in Mojang's versions (`new_instance.rs`).
    InstanceVersion,
    /// Home's Mods tab's filter (`instance_mods.rs`).
    InstanceModsFilter,
    /// Home's Multiplayer section's (`multiplayer_page.rs`).
    ServerName,
    ServerAddress,
    /// Home's Console's search (`console_page.rs`).
    ConsoleSearch,
    /// The Launch panel's (`launch_page.rs`).
    PreLaunch,
    Wrapper,
    LaunchEnv,
    PostExit,
    /// A server's own commands around its game (Settings tab).
    ServerBefore,
    ServerWrapper,
    ServerAfter,
    ServerEnv,
    /// Home's memory row (`launch_page.rs`).
    MemoryLimit,
    DeleteServer,
    /// Settings' accent as hex (`themes_page.rs`).
    AccentHex,
    /// The Shop's gift recipient (`wardrobe_page/shop/basket.rs`).
    ShopGift,
    /// The Wardrobe's search through what the player owns (`wardrobe_page.rs`).
    WardrobeSearch,
    /// A Java instance's own JVM arguments and window size (the instance sheet's Launch).
    JavaArgs,
    WindowWidth,
    WindowHeight,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Tab {
    Overview,
    Players,
    Settings,
    Backups,
}

const TABS: [(Tab, &str); 4] = [
    (Tab::Overview, "Overview"),
    (Tab::Players, "Players"),
    (Tab::Settings, "Settings"),
    (Tab::Backups, "Backups"),
];

const MODES: [(&str, &str); 3] = [
    ("survival", "Survival"),
    ("creative", "Creative"),
    ("adventure", "Adventure"),
];

const DIFFICULTIES: [(&str, &str); 4] = [
    ("peaceful", "Peaceful"),
    ("easy", "Easy"),
    ("normal", "Normal"),
    ("hard", "Hard"),
];

/// Snapshot the target and log cursor when the UI schedules a refresh.
enum ServerPoll {
    Open { dir: PathBuf, seq: u64, since: u64 },
    List(Vec<PathBuf>),
}

impl ServerPoll {
    fn worker(events: Sender<Event>) -> Sender<Self> {
        let (tx, rx) = channel::<Self>();
        std::thread::spawn(move || {
            for poll in rx {
                if events.send(poll.run()).is_err() {
                    break;
                }
            }
        });
        tx
    }

    fn run(self) -> Event {
        match self {
            Self::Open { dir, seq, since } => {
                let api = servers::Api::open(&dir);
                let status = api
                    .as_ref()
                    .and_then(|a| a.status())
                    .unwrap_or_else(Status::stopped);
                let logs = api.and_then(|a| a.logs(since));
                Event::Polled {
                    dir,
                    seq,
                    status: Box::new(status),
                    logs,
                }
            }
            Self::List(dirs) => Event::Statuses(
                dirs.into_iter()
                    .map(|dir| {
                        let status = servers::status(&dir);
                        (dir, status)
                    })
                    .collect(),
            ),
        }
    }
}

/// What the background work reports.
pub(super) enum Event {
    Polled {
        dir: PathBuf,
        seq: u64,
        status: Box<Status>,
        logs: Option<(u64, Vec<String>)>,
    },
    Statuses(Vec<(PathBuf, Status)>),
    Line(String),
    Done(Result<String, Problem>),
    Created(Result<Entry, Problem>),
    Deleted {
        dir: PathBuf,
        result: Result<(), String>,
    },
    Details {
        dir: PathBuf,
        seq: u64,
        config: Option<Value>,
        backups: Vec<Backup>,
        service: bool,
    },
    Applied {
        dir: PathBuf,
        batch_id: u64,
        result: Result<Applied, Problem>,
    },
    Pvp(PathBuf, u64, Option<bool>),
    UpdateCheck(Result<Value, Problem>),
    Failed(String),
}

/// The Create dialog's answers.
pub(super) struct Create {
    new_world: bool,
    copy: Option<PathBuf>,
    worlds: Vec<(String, PathBuf)>,
    /// The glass dialog's line under each world: its name and "Horizon · mode · size", read
    /// once when the dialog opens.
    details: HashMap<PathBuf, (String, String)>,
    /// The glass dialog's world pictures by folder, made small in the background once it
    /// opens (`worlds_page::icons`); empty until then.
    icons: HashMap<PathBuf, std::sync::Arc<gpui::Image>>,
    mode: &'static str,
    difficulty: &'static str,
    max_players: u32,
    friends_only: bool,
    check_accounts: bool,
    eula: bool,
    /// Create was pressed without the EULA ticked.
    eula_missing: bool,
    /// The glass dialog's friends let in, the first an operator (the light one types them in
    /// `Field::Players`).
    friends: Vec<String>,
}

/// What the sidebar shows of the Servers page: its list once the page has read it, and whether
/// a server answers.
impl Servers {
    fn setup_busy(&self) -> bool {
        self.busy.is_some() || self.creating
    }

    pub(super) fn location_busy(&self) -> bool {
        self.setup_busy()
            || self.applying()
            || !self.queued.is_empty()
            || self
                .statuses
                .values()
                .any(|s| matches!(s.phase.as_str(), "running" | "starting" | "stopping"))
    }

    /// A stopped server's line in the list: "Survival · stopped", as the mockup's. The open
    /// server's mode is the one its settings show now, once read; the others' (and the open one's
    /// until then) come from their files.
    pub(super) fn stopped_line(&mut self, dir: &std::path::Path) -> String {
        let open = Some(self.shown("world", "game_mode"))
            .filter(|m| !m.is_empty() && self.open.as_deref() == Some(dir));
        let mode = open.or_else(|| {
            self.modes
                .entry(dir.to_path_buf())
                .or_insert_with(|| servers::game_mode(dir))
                .clone()
        });
        match mode {
            Some(mode) => {
                let label = MODES
                    .iter()
                    .find(|(id, _)| *id == mode)
                    .map_or(mode.clone(), |(_, label)| tr(label).to_string());
                trf("{mode} · stopped", &[("mode", &label)])
            }
            None => tr("Stopped").to_string(),
        }
    }

    pub(super) fn sidebar_list(&self) -> Option<&[Entry]> {
        self.loaded.then_some(&self.list[..])
    }

    pub(super) fn is_up(&self, dir: &std::path::Path) -> bool {
        self.statuses.get(dir).is_some_and(|s| s.phase == "running")
    }
}

/// A player's face, and its picture at each size (and window scale) it was drawn at.
struct Face {
    pixels: Option<Vec<[u8; 4]>>,
    images: HashMap<(u32, u32), std::sync::Arc<gpui::RenderImage>>,
}

pub(super) struct Servers {
    list: Vec<Entry>,
    loaded: bool,
    pub(super) open: Option<PathBuf>,
    tab: Tab,
    pub(super) statuses: HashMap<PathBuf, Status>,
    /// Each listed server's game mode from its `server.toml`, read once while it is listed.
    modes: HashMap<PathBuf, Option<String>>,
    poll_worker: Option<Sender<ServerPoll>>,
    polling: bool,
    polled: Option<Instant>,
    log: VecDeque<String>,
    log_next: u64,
    log_dir: Option<PathBuf>,
    console_scroll: Scrollbar,
    create_scroll: Scrollbar,
    /// The action under way, and what it printed.
    busy: Option<String>,
    job_log: VecDeque<String>,
    problem: Option<Problem>,
    note: Option<String>,
    pub(super) create: Option<Create>,
    creating: bool,
    config: Option<Value>,
    /// Settings waiting for `config set`.
    queued: Vec<(String, String)>,
    /// Async bookkeeping for settings batches, `Details` reloads, and status polls.
    sync: SettingsSync,
    /// Settings saved while the server ran that wait for its next start.
    restart_needed: BTreeSet<String>,
    backups: Vec<Backup>,
    confirm_restore: Option<String>,
    confirm_delete: bool,
    service: Option<bool>,
    update: Option<Value>,
    /// `update --check` is under way.
    checking: bool,
    pvp: Option<bool>,
    texts: HashMap<Field, LineEdit>,
    focus: HashMap<Field, FocusHandle>,
    focused: Option<Field>,
    /// The field to put the keyboard in on the next frame.
    pub(super) focus_soon: Option<Field>,
    /// A suggested value shown selected: the first key typed replaces it.
    selected: Option<Field>,
    /// A field whose value was refused, and why: shown under it until it's edited.
    invalid: Option<(Field, &'static str)>,
    copied: Option<Instant>,
    faces: HashMap<String, Face>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
}

impl Servers {
    pub(super) fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            list: Vec::new(),
            loaded: false,
            open: None,
            tab: Tab::Overview,
            statuses: HashMap::new(),
            modes: HashMap::new(),
            poll_worker: None,
            polling: false,
            polled: None,
            log: VecDeque::new(),
            log_next: 0,
            log_dir: None,
            console_scroll: Scrollbar::default(),
            create_scroll: Scrollbar::default(),
            busy: None,
            job_log: VecDeque::new(),
            problem: None,
            note: None,
            create: None,
            creating: false,
            config: None,
            queued: Vec::new(),
            sync: SettingsSync::default(),
            restart_needed: BTreeSet::new(),
            backups: Vec::new(),
            confirm_restore: None,
            confirm_delete: false,
            service: None,
            update: None,
            checking: false,
            pvp: None,
            texts: HashMap::new(),
            focus: HashMap::new(),
            focused: None,
            focus_soon: None,
            selected: None,
            invalid: None,
            copied: None,
            faces: HashMap::new(),
            tx,
            rx,
        }
    }

    pub(super) fn text(&mut self, f: Field) -> &mut LineEdit {
        self.texts.entry(f).or_default()
    }

    pub(super) fn value(&self, f: Field) -> &str {
        self.texts.get(&f).map_or("", LineEdit::text)
    }

    /// Mark a field invalid without an explanatory message, or clear its previous error.
    pub(super) fn set_field_invalid(&mut self, field: Field, invalid: bool) {
        if invalid {
            self.invalid = Some((field, ""));
        } else if self.invalid.is_some_and(|(current, _)| current == field) {
            self.invalid = None;
        }
    }

    /// Whether this field has the keyboard, as of this frame.
    pub(super) fn has_focus(&self, f: Field) -> bool {
        self.focused == Some(f)
    }

    /// Which field has the keyboard, read every frame.
    pub(super) fn note_focus(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(h) = self.focus_soon.take().and_then(|f| self.focus.get(&f)) {
            window.focus(h, cx);
        }
        self.focused = self
            .focus
            .iter()
            .find(|(_, h)| h.is_focused(window))
            .map(|(f, _)| *f);
        if self.focused.is_some() && self.focused != self.selected {
            self.selected = None;
        }
    }

    fn status(&self) -> Status {
        self.open
            .as_ref()
            .and_then(|d| self.statuses.get(d).cloned())
            .unwrap_or_else(Status::stopped)
    }

    /// A setting from server.toml (as `config --json` gave it).
    fn setting(&self, section: &str, key: &str) -> Option<&Value> {
        self.config
            .as_ref()
            .map(|c| &c[section][key])
            .filter(|v| !v.is_null())
    }
}

/// Stops the servers this launcher started, unless they run in the background as a service.
pub(super) fn stop_on_quit() {
    for dir in STARTED_HERE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain(..)
    {
        if servers::service_installed(&dir) {
            continue;
        }
        if let Some(api) = servers::Api::open(&dir) {
            let _ = api.call("POST", "/api/v1/stop", None);
        }
    }
}

/// Update closes the window to open the new launcher at once: a server is its own process and the
/// new window finds it running, so an update doesn't end anyone's game. It stays up when that new
/// window closes too, until it is stopped on the Servers page.
pub(super) fn keep_running_through_update() {
    STARTED_HERE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// The player's own name, to let them in on a friends-only server: the Microsoft account that plays.
fn own_name(accounts: &Accounts) -> Option<String> {
    accounts.selected().map(|a| a.name.clone())
}

impl Launcher {
    // ----- Background work ------------------------------------------------------------------

    /// Runs `job` on a thread with the page busy; its lines and result arrive as events.
    fn server_job(
        &mut self,
        label: impl Into<String>,
        job: impl FnOnce(&dyn Fn(String)) -> Result<String, Problem> + Send + 'static,
    ) {
        if self.servers.busy.is_some() {
            return;
        }
        self.servers.busy = Some(label.into());
        self.servers.job_log.clear();
        self.servers.problem = None;
        self.servers.sync.problem_from_settings = false;
        self.servers.note = None;
        let tx = self.servers.tx.clone();
        std::thread::spawn(move || {
            let lines = tx.clone();
            let log = move |l: String| {
                let _ = lines.send(Event::Line(l));
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&log)))
                .unwrap_or_else(|panic| {
                    let error = (panic.downcast_ref::<&str>().map(|s| s.to_string()))
                        .or_else(|| panic.downcast_ref::<String>().cloned())
                        .unwrap_or_default();
                    Err(Problem::plain(trf(
                        "Could not run {program}: {error}",
                        &[("program", "horizon-server"), ("error", &error)],
                    )))
                });
            let _ = tx.send(Event::Done(result));
        });
    }

    /// `horizon-server <args>` on the open server, as a job.
    fn server_command(&mut self, label: &str, args: Vec<String>) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        let tx = self.tx.clone();
        self.server_job(label.to_string(), move |log| {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let result = match args.first().copied() {
                Some("start" | "restart") => {
                    if args[0] == "start" {
                        log(tr("A new world takes a minute the first time").into());
                    }
                    run_managed_server(&tx, &dir, &args, log)
                }
                _ => servers::run_streamed(&dir, &args, log),
            };
            result.map(|_| String::new())
        });
    }

    /// Reads the open server's settings, backups and service state again.
    pub(super) fn load_details(&mut self) {
        let Some((dir, seq)) = self.servers.begin_details_load() else {
            return;
        };
        let tx = self.servers.tx.clone();
        std::thread::spawn(move || {
            let config = servers::config(&dir);
            let backups = servers::backups(&dir).unwrap_or_default();
            let service = servers::service_installed(&dir);
            let _ = tx.send(Event::Details {
                dir,
                seq,
                config,
                backups,
                service,
            });
        });
    }

    pub(super) fn open_server(&mut self, dir: PathBuf) {
        if self.servers.open.as_ref() == Some(&dir) {
            return;
        }
        let s = &mut self.servers;
        s.open = Some(dir);
        // Its settings may have changed while it was open.
        s.modes.clear();
        s.tab = Tab::Overview;
        s.config = None;
        s.reset_settings_state();
        s.backups.clear();
        s.service = None;
        s.update = None;
        s.set_pvp(None);
        s.problem = None;
        s.note = None;
        s.confirm_restore = None;
        s.confirm_delete = false;
        s.texts.remove(&Field::DeleteServer);
        s.texts.remove(&Field::Motd);
        s.texts.remove(&Field::Port);
        s.texts.remove(&Field::BackupPath);
        for (field, _) in SERVER_LAUNCH {
            s.texts.remove(&field);
        }
        s.invalid = None;
        s.polled = None;
        self.load_details();
    }

    /// Called with the launcher's other work: what the background sent, and the next status poll.
    pub(super) fn servers_tick(&mut self) -> bool {
        // The glass page shows how friends reach the server beside it, whatever the tab.
        let overview = self.page == Page::Servers
            && self.servers.open.is_some()
            && (self.servers.tab == Tab::Overview || self.theme.glass);
        let mut changed = self.internet_tick(overview);
        while let Ok(event) = self.servers.rx.try_recv() {
            changed |= self.servers_event_and_ports(event);
        }
        if self.page != Page::Servers {
            // Dropping the sender lets any outstanding poll report back before the worker exits.
            self.servers.poll_worker = None;
            return changed;
        }
        if self.servers.polling || !self.servers.loaded {
            return changed;
        }
        let every = if self.servers.open.is_some() {
            POLL_OPEN
        } else {
            POLL_LIST
        };
        if self.servers.polled.is_some_and(|at| at.elapsed() < every) {
            return changed;
        }
        self.servers.polled = Some(Instant::now());
        let s = &mut self.servers;
        let poll = match s.open.clone() {
            Some(dir) => {
                let seq = s.begin_poll();
                let since = if s.log_dir.as_ref() == Some(&dir) {
                    s.log_next
                } else {
                    0
                };
                ServerPoll::Open { dir, seq, since }
            }
            None => ServerPoll::List(s.list.iter().map(|e| e.dir.clone()).collect()),
        };
        let worker = s
            .poll_worker
            .get_or_insert_with(|| ServerPoll::worker(s.tx.clone()));
        s.polling = worker.send(poll).is_ok();
        if !s.polling {
            s.poll_worker = None;
        }
        changed
    }

    pub(super) fn servers_event(&mut self, event: Event) -> bool {
        let s = &mut self.servers;
        match event {
            Event::Polled {
                dir,
                seq,
                status,
                logs,
            } => {
                let (mut changed, read_pvp) = s.on_polled(dir, seq, *status, logs);
                if read_pvp {
                    self.read_pvp(seq);
                    changed = true;
                }
                changed
            }
            Event::Statuses(all) => {
                s.polling = false;
                let mut changed = false;
                for (dir, status) in all {
                    if s.statuses.get(&dir) != Some(&status) {
                        s.statuses.insert(dir, status);
                        changed = true;
                    }
                }
                changed
            }
            Event::Line(line) => {
                s.job_log.push_back(line);
                while s.job_log.len() > 6 {
                    s.job_log.pop_front();
                }
                true
            }
            Event::Done(result) => {
                s.busy = None;
                s.polled = None;
                match result {
                    Ok(note) if !note.is_empty() => s.note = Some(note),
                    Ok(_) => {}
                    Err(p) => s.set_problem(p),
                }
                self.load_details();
                true
            }
            Event::Created(result) => {
                s.creating = false;
                match result {
                    Ok(entry) => {
                        s.create = None;
                        s.list = servers::list();
                        s.modes.clear();
                        s.modes.clear();
                        self.open_server(entry.dir.clone());
                        self.servers.note = Some(format!(
                            "{} is ready. Press Start, then give your friends the address below.",
                            entry.name
                        ));
                    }
                    Err(p) => s.set_problem(p),
                }
                true
            }
            Event::Details {
                dir,
                seq,
                config,
                backups,
                service,
            } => s.on_details(&dir, seq, config, backups, service),
            Event::Deleted { dir, result } => {
                s.busy = None;
                s.confirm_delete = false;
                s.list = servers::list();
                s.modes.clear();
                s.statuses.remove(&dir);
                STARTED_HERE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|started| started != &dir);
                if !s.list.iter().any(|entry| entry.dir == dir) {
                    s.open = None;
                    self.side_servers = s.list.clone();
                }
                match result {
                    Ok(()) => s.note = Some("Server moved to the trash.".into()),
                    Err(e) => s.set_problem(Problem::plain(e)),
                }
                true
            }
            Event::Applied {
                dir,
                batch_id,
                result,
            } => match s.on_applied(&dir, batch_id, result) {
                ApplyFollowup::None => false,
                ApplyFollowup::ApplyNext => {
                    self.apply_settings();
                    true
                }
                ApplyFollowup::ReloadDetails => {
                    self.load_details();
                    true
                }
            },
            Event::Pvp(dir, seq, on) => s.on_pvp(&dir, seq, on),
            Event::UpdateCheck(result) => {
                s.checking = false;
                match result {
                    Ok(v) => s.update = Some(v),
                    Err(p) => s.set_problem(p),
                }
                true
            }
            Event::Failed(e) => {
                s.set_problem(Problem::plain(e));
                true
            }
        }
    }

    /// The `pvp` game rule, asked of the running game (it's a rule of the world, not a setting).
    fn read_pvp(&self, seq: u64) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        let tx = self.servers.tx.clone();
        std::thread::spawn(move || {
            let on = servers::Api::open(&dir)
                .and_then(|a| a.command("gamerule pvp").ok())
                .and_then(|out| {
                    let text = out.join(" ");
                    let text = text.trim_end();
                    if text.ends_with("true") {
                        Some(true)
                    } else {
                        text.ends_with("false").then_some(false)
                    }
                });
            let _ = tx.send(Event::Pvp(dir, seq, on));
        });
    }

    /// Queues a setting for `horizon-server config set`; they go one batch at a time.
    fn set_setting(&mut self, key: &str, value: String) {
        self.servers.queue_setting(key, value);
        if !self.servers.applying() {
            self.apply_settings();
        }
    }

    fn apply_settings(&mut self) {
        let Some(batch) = self.servers.take_apply_batch() else {
            return;
        };
        let tx = self.servers.tx.clone();
        std::thread::spawn(move || {
            let pairs: Vec<(&str, String)> = batch
                .changes
                .iter()
                .map(|(k, v)| (k.as_str(), v.clone()))
                .collect();
            let result = servers::set_config(&batch.dir, &pairs);
            let _ = tx.send(Event::Applied {
                dir: batch.dir,
                batch_id: batch.id,
                result,
            });
        });
    }

    /// A command for the running game, through the control API; its answer shows in the console.
    fn api_command(&mut self, line: String) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        let tx = self.servers.tx.clone();
        self.servers.log.push_back(format!("> {line}"));
        self.servers.console_scroll.handle.scroll_to_bottom();
        std::thread::spawn(move || {
            let result = servers::Api::open(&dir)
                .ok_or_else(|| "The server isn't running.".to_string())
                .and_then(|a| a.command(&line));
            if let Err(e) = result {
                let _ = tx.send(Event::Failed(e));
            }
        });
    }

    fn start_server(&mut self) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        STARTED_HERE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(dir.clone());
        self.servers.restart_needed.clear();
        let tx = self.tx.clone();
        self.server_job("Starting", move |log| {
            if let Some(api) = servers::Api::open(&dir) {
                if let Ok(status) = api.call("GET", "/api/v1/status", None) {
                    if status["phase"] == "stopped"
                        && api.call("POST", "/api/v1/start", None).is_ok()
                    {
                        return Ok(String::new());
                    }
                }
            }
            log("A new world takes a minute the first time".into());
            run_managed_server(&tx, &dir, &["start"], log).map(|_| String::new())
        });
    }

    fn stop_server(&mut self) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        self.server_job("Stopping", move |log| {
            // The running server's API first; when it can't be reached or refuses, the CLI,
            // whose error is the job's.
            let via_api = servers::Api::open(&dir)
                .is_some_and(|api| api.call("POST", "/api/v1/stop", None).is_ok());
            if via_api {
                return Ok(String::new());
            }
            servers::run_streamed(&dir, &["stop"], log).map(|_| String::new())
        });
    }

    fn restart_server(&mut self) {
        let Some(dir) = self.servers.open.clone() else {
            return;
        };
        let tx = self.tx.clone();
        self.server_job("Restarting", move |log| {
            // The running server's API first; when it can't be reached or refuses, the CLI,
            // whose error is the job's.
            let via_api = servers::Api::open(&dir)
                .is_some_and(|api| api.call("POST", "/api/v1/restart", None).is_ok());
            if via_api {
                return Ok(String::new());
            }
            run_managed_server(&tx, &dir, &["restart"], log).map(|_| String::new())
        });
    }

    fn fix(&mut self, fix: Fix, cx: &mut Context<Self>) {
        if matches!(fix, Fix::Prepare(_)) && self.servers.setup_busy() {
            return;
        }
        self.servers.problem = None;
        match fix {
            Fix::UsePort(port) => {
                self.set_setting("server.port", port.to_string());
                self.servers.texts.remove(&Field::Port);
                self.servers.note = Some(format!(
                    "The server now uses port {port}. Press Start again."
                ));
            }
            Fix::Prepare(version) => match version.or_else(|| self.selected().cloned()) {
                Some(tag) if backend::check_prepared(&tag) => {
                    self.server_job("Copying the game files", move |log| {
                        log(format!("Copying the game files prepared for Horizon {tag}"));
                        servers::set_up(&tag)
                            .map(|_| "The game files are ready. Press Start again.".to_string())
                    });
                }
                version => {
                    self.servers.create = None;
                    self.go(Page::Play);
                    if let Some(tag) = version {
                        self.prepare_version(tag, backend::MinecraftFrom::Install);
                    }
                }
            },
            Fix::AgreeEula => {
                if let Some(c) = &mut self.servers.create {
                    c.eula = true;
                    c.eula_missing = false;
                } else if let Some(dir) = &self.servers.open {
                    if let Err(e) = backend::agree_eula(dir) {
                        self.servers.set_problem(Problem::plain(e));
                    }
                }
            }
            Fix::ShowLog => {
                self.servers.tab = Tab::Overview;
                if let Some(dir) = &self.servers.open {
                    crate::glass_toast::open(cx, &dir.join("logs"));
                }
            }
        }
    }

    // ----- Creating -------------------------------------------------------------------------

    fn open_create(&mut self, cx: &mut Context<Self>) {
        self.focus_handle(Field::Name, cx);
        self.servers.focus_soon = Some(Field::Name);
        let worlds = servers::player_worlds();
        let name = if self.servers.list.is_empty() {
            "My server".to_string()
        } else {
            format!("Server {}", self.servers.list.len() + 1)
        };
        // The glass dialog starts with an empty name (its placeholder says the default) and the
        // player as the first friend.
        let glass = self.theme.glass;
        let own = own_name(&self.accounts).unwrap_or_default();
        self.servers
            .text(Field::Name)
            .set(if glass { String::new() } else { name });
        self.servers.selected = (!glass).then_some(Field::Name);
        self.servers.text(Field::Seed).set(String::new());
        self.servers
            .text(Field::Players)
            .set(if glass { String::new() } else { own.clone() });
        let friends = if glass && !own.is_empty() {
            vec![own]
        } else {
            Vec::new()
        };
        let details = if glass {
            horizon_launcher::worlds::list(&backend::game_home())
                .into_iter()
                .map(|w| {
                    let line = format!("Horizon · {} · {}", tr(w.mode), bytes(w.size));
                    (w.path, (w.name, line))
                })
                .collect()
        } else {
            Default::default()
        };
        // Decoding and shrinking each world's picture reads a file of up to 4096 px a side, so a
        // long saves folder is done off the UI thread; the rows show their pictures when it ends.
        if glass {
            let folders: Vec<PathBuf> = worlds.iter().map(|(_, path)| path.clone()).collect();
            let task = cx.background_executor().spawn(async move {
                let icons = worlds_page::icons(folders.iter().map(PathBuf::as_path));
                (folders, icons)
            });
            cx.spawn(async move |this, cx| {
                let (folders, icons) = task.await;
                let _ = this.update(cx, |this, cx| {
                    // A dialog opened again meanwhile takes these pictures only when it lists
                    // the same worlds, whose pictures they are.
                    let Some(create) = &mut this.servers.create else {
                        return;
                    };
                    if create
                        .worlds
                        .iter()
                        .map(|(_, path)| path)
                        .eq(folders.iter())
                    {
                        create.icons = icons;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.servers.problem = None;
        self.servers.create_scroll = Scrollbar::default();
        self.servers.create = Some(Create {
            new_world: true,
            copy: worlds.first().map(|w| w.1.clone()),
            worlds,
            mode: "survival",
            difficulty: "normal",
            max_players: 10,
            friends_only: true,
            check_accounts: true,
            eula: false,
            eula_missing: false,
            friends,
            details,
            icons: HashMap::new(),
        });
    }

    fn create_server(&mut self) {
        if self.servers.setup_busy() {
            return;
        }
        let Some(c) = &mut self.servers.create else {
            return;
        };
        if !c.eula {
            c.eula_missing = true;
            return;
        }
        let Some(c) = self.servers.create.as_ref() else {
            return;
        };
        let world = match (&c.copy, c.new_world) {
            (Some(dir), false) => World::Copy(dir.clone()),
            _ => World::New {
                seed: self.servers.value(Field::Seed).to_string(),
            },
        };
        let mut players = c.friends.clone();
        for p in self.servers.value(Field::Players).split([',', ' ']) {
            if !p.is_empty() && !players.iter().any(|q| q == p) {
                players.push(p.to_string());
            }
        }
        let name = self.servers.value(Field::Name).trim().to_string();
        let spec = NewServer {
            name: if !name.is_empty() {
                name
            } else if self.servers.list.is_empty() {
                "My server".into()
            } else {
                format!("Server {}", self.servers.list.len() + 1)
            },
            world,
            game_mode: c.mode.into(),
            difficulty: c.difficulty.into(),
            max_players: c.max_players,
            friends_only: c.friends_only,
            check_accounts: c.check_accounts,
            players,
            eula: c.eula,
        };
        let tag = self.selected().cloned();
        let tx = self.servers.tx.clone();
        self.servers.creating = true;
        self.servers.problem = None;
        self.servers.job_log.clear();
        std::thread::spawn(move || {
            let lines = tx.clone();
            let log = move |l: String| {
                let _ = lines.send(Event::Line(l));
            };
            let _ = tx.send(Event::Created(servers::create(&spec, tag.as_deref(), &log)));
        });
    }

    // ----- Building blocks ------------------------------------------------------------------

    fn focus_handle(&mut self, f: Field, cx: &mut Context<Self>) -> FocusHandle {
        self.servers
            .focus
            .entry(f)
            .or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true))
            .clone()
    }

    /// A one-line text field: typing, paste, Backspace, Enter to confirm, Escape, Tab to the next.
    pub(super) fn field(
        &mut self,
        f: Field,
        placeholder: &'static str,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let handle = self.focus_handle(f, cx);
        let focused = self.servers.focused == Some(f);
        let selected = focused && self.servers.selected == Some(f);
        let invalid = self.servers.invalid.is_some_and(|(g, _)| g == f);
        self.servers.text(f).show(((width - 24.) / 7.5) as usize);
        // Home's Add server line is in the glass look already; the other fields follow with
        // their pages.
        // The dark appearance draws every field in the glass look.
        let glass = t.glass;
        let base = if glass {
            // The mods filter and the log search sit by buttons: the mockup's small `FIELD`, as
            // tall as they are.
            crate::glass_ui::field(focused, invalid)
                .when(
                    matches!(
                        f,
                        Field::InstanceModsFilter
                            | Field::ConsoleSearch
                            | Field::WardrobeSearch
                            | Field::Motd
                            | Field::Port
                            | Field::BackupPath
                            | Field::ServerBefore
                            | Field::ServerWrapper
                            | Field::ServerAfter
                            | Field::ServerEnv
                            | Field::Token
                            | Field::AddPlayer
                            | Field::DeleteServer
                    ),
                    |d| d.h(px(36.)).px(px(12.)).rounded(px(radius::CONTROL)),
                )
                // The instance dialog's are the large `FIELD_LG`: 48 px, 15 px text, white at 6 %,
                // 10 % while typed in.
                .when(
                    !invalid
                        && matches!(
                            f,
                            Field::InstanceName
                                | Field::InstanceGroup
                                | Field::InstanceVersion
                                | Field::Name
                                | Field::Seed
                        ),
                    |d| {
                        d.h(px(48.))
                            .text_size(px(15.))
                            .bg(crate::glass_ui::white(if focused { 0.1 } else { 0.06 }))
                    },
                )
                // The accent's hex: `h-9 w-[96px] rounded-[10px] px-3 text-[13px] font-medium`.
                .when(f == Field::AccentHex, |d| {
                    d.h(px(36.))
                        .px(px(12.))
                        .rounded(px(radius::CONTROL))
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                })
                // The friend field sits in its chip, on the chip's fill.
                .when(matches!(f, Field::Players), |d| {
                    d.h_full().px(px(14.)).bg(gpui::transparent_black())
                })
                // The server's command line: the field is the line's middle, on its fill, in mono.
                .when(f == Field::Command, |d| {
                    d.h_full()
                        .px_0()
                        .rounded_none()
                        .bg(gpui::transparent_black())
                        .font_family(theme::MONO)
                        .text_size(px(13.))
                })
        } else {
            div()
                .flex()
                .items_center()
                .h(px(theme::FIELD))
                .px(px(12.))
                .overflow_hidden()
                .rounded(px(theme::RADIUS))
                .bg(if invalid {
                    t.danger.opacity(0.14)
                } else if focused {
                    t.accent.opacity(0.12)
                } else {
                    t.surface
                })
                .text_size(px(theme::UI.px))
        };
        let field = base
            .id(SharedString::from(format!("field-{f:?}")))
            .track_focus(&handle)
            .child(crate::pad_nav::field(&handle))
            .w(px(width))
            .cursor_text()
            .child(line_edit::content(
                self.servers.text(f),
                &t,
                focused,
                selected,
                f == Field::Token,
                placeholder,
            ))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                // A click puts the caret in: the suggestion is no longer selected.
                if matches!(ev, ClickEvent::Mouse(_)) {
                    this.servers.selected = None;
                }
                if let Some(h) = this.servers.focus.get(&f) {
                    window.focus(h, cx);
                }
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key != "enter" && this.servers.invalid.is_some_and(|(g, _)| g == f)
                {
                    this.servers.invalid = None;
                }
                // A suggestion is selected: what's typed or pasted replaces it.
                let selected = this.servers.selected.take() == Some(f);
                if selected {
                    this.servers.text(f).select_all();
                }
                match line_edit::handle(this.servers.text(f), ev, cx) {
                    Key::Enter if matches!(f, Field::InstanceName | Field::InstanceGroup) => {
                        this.save_instance(cx)
                    }
                    Key::Enter => this.field_enter(f),
                    Key::Escape => {
                        this.servers.confirm_delete = false;
                        if this.servers.create.is_some() && !this.servers.creating {
                            this.servers.create = None;
                        }
                        this.instance_escape();
                        window.blur(cx);
                    }
                    // Tab and the rest go on to the window: Tab moves the focus.
                    Key::Pass => return,
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        line_edit::mouse(field, cx, move |this| this.servers.text(f))
    }

    /// Escape closes the Create dialog. Whether it did.
    pub(super) fn servers_escape(&mut self) -> bool {
        if self.page == Page::Servers && self.servers.confirm_delete {
            self.servers.confirm_delete = false;
            return true;
        }
        if self.page != Page::Servers || self.servers.create.is_none() || self.servers.creating {
            return false;
        }
        self.servers.create = None;
        self.servers.problem = None;
        true
    }

    fn field_enter(&mut self, f: Field) {
        match f {
            // The glass dialog's friend field adds the name typed.
            Field::Players if self.theme.glass => self.add_create_friend(),
            Field::Name | Field::Seed | Field::Players => self.create_server(),
            Field::Command => {
                let line = self.servers.text(Field::Command).take();
                let line = line.trim().trim_start_matches('/').to_string();
                if !line.is_empty() {
                    self.api_command(line);
                }
            }
            Field::AddPlayer => self.add_player(),
            Field::Motd => {
                let motd = self.servers.value(Field::Motd).trim().to_string();
                if motd.is_empty() {
                    self.servers
                        .set_problem(Problem::plain("Type the line players see under the name."));
                } else {
                    self.set_setting("server.motd", motd);
                }
            }
            Field::Port => self.save_port(),
            Field::BackupPath => self.save_backup_path(),
            Field::ServerBefore | Field::ServerWrapper | Field::ServerAfter | Field::ServerEnv => {
                let value = self.servers.value(f).trim().to_string();
                if let Some((_, key)) = SERVER_LAUNCH.iter().find(|(field, _)| *field == f) {
                    self.set_setting(&format!("launch.{key}"), value);
                }
            }
            Field::Token => self.save_token(),
            Field::Email => self.invite_friend(),
            Field::InstanceName
            | Field::InstanceGroup
            | Field::InstanceVersion
            | Field::InstanceModsFilter
            | Field::ConsoleSearch
            | Field::WardrobeSearch
            | Field::JavaArgs
            | Field::WindowWidth
            | Field::WindowHeight
            | Field::DeleteServer
            | Field::AccentHex => {}
            Field::PreLaunch | Field::Wrapper | Field::LaunchEnv | Field::PostExit => {
                self.save_launch()
            }
            Field::MemoryLimit => self.memory_enter(),
            Field::ShopGift => self.shop.find_soon = true,
            Field::ServerName | Field::ServerAddress => self.add_server(),
        }
    }

    fn save_port(&mut self) {
        match self.servers.value(Field::Port).trim().parse::<u16>() {
            Ok(port) if port >= 1024 => self.set_setting("server.port", port.to_string()),
            _ => {
                self.servers.invalid = Some((
                    Field::Port,
                    "Use a number from 1024 to 65535 (25565 is Minecraft's own).",
                ))
            }
        }
    }

    fn save_backup_path(&mut self) {
        let path = self.servers.value(Field::BackupPath).trim().to_string();
        if path.is_empty() {
            self.servers.invalid = Some((
                Field::BackupPath,
                "Type a folder for backups, like backups or /mnt/backups.",
            ));
        } else {
            self.servers.invalid = None;
            self.set_setting("backups.path", path);
        }
    }

    fn add_player(&mut self) {
        let name = self.servers.value(Field::AddPlayer).trim().to_string();
        let valid = (3..=16).contains(&name.len())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            self.servers.invalid = Some((
                Field::AddPlayer,
                "A Minecraft name has 3 to 16 letters, digits or underscores.",
            ));
            return;
        }
        self.servers.text(Field::AddPlayer).set(String::new());
        self.server_command(
            &format!("Letting {name} in"),
            vec!["whitelist".into(), "add".into(), name],
        );
    }

    /// The corners of a face `size` px wide where the page sets none.
    fn head_radius(&self, size: f32) -> f32 {
        if self.theme.glass {
            size / 4.
        } else {
            3.
        }
    }

    /// A player's face, from the default skin their UUID picks (the server knows no other).
    pub(super) fn head(&mut self, uuid: &str, size: f32, r: f32) -> Div {
        let resources = servers::game_files(
            &servers::runtime_root(),
            horizon_platform::version::VERSION_ID,
        );
        let scale = self.scale;
        let face = self
            .servers
            .faces
            .entry(uuid.to_string())
            .or_insert_with(|| Face {
                pixels: heads::default_face(&resources, uuid),
                images: HashMap::new(),
            });
        let Face { pixels, images } = face;
        let image = pixels.as_ref().map(|pixels| {
            images
                .entry((size.to_bits(), scale.to_bits()))
                .or_insert_with(|| art::bake(pixels, 8, 8, size / 8., scale))
                .clone()
        });
        div()
            .flex_none()
            .size(px(size))
            .rounded(px(r))
            .bg(self.theme.plate)
            .children(image.map(|image| gpui::img(image).size(px(size)).rounded(px(r))))
    }

    /// A row's small button.
    fn small(
        &self,
        id: impl Into<SharedString>,
        label: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self) + 'static,
    ) -> Stateful<Div> {
        let b = button(id, label, Kind::Ghost, &self.theme)
            .h(px(28.))
            .px(px(10.))
            .text_size(px(theme::CAPTION.px));
        if enabled {
            b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                action(this);
                cx.notify();
            }))
        } else {
            disabled(b)
        }
    }

    // ----- The page -------------------------------------------------------------------------

    pub(super) fn servers_page(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        if !self.servers.loaded {
            self.servers.list = servers::list();
            self.servers.modes.clear();
            self.servers.loaded = true;
            if self.servers.open.is_none() && self.servers.list.len() == 1 {
                let dir = self.servers.list[0].dir.clone();
                self.open_server(dir);
            }
        }
        if t.glass {
            return self.glass_servers_page(cx);
        }
        if let Some(dir) = self.servers.open.clone() {
            if self.servers.list.iter().any(|e| e.dir == dir) {
                return self.server_dashboard(&dir, cx);
            }
            self.servers.open = None;
        }
        let header = page_header(
            "Servers",
            "Host a world for your friends on this computer. Create one, press Start, and give them \
             the address.",
            &t,
        );
        let actions = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                button("server-create", "Create a server", Kind::Primary, &t).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_create(cx);
                        cx.notify();
                    }),
                ),
            )
            .child({
                let b = button("server-add", "Add a server folder…", Kind::Ghost, &t);
                if self.servers.setup_busy() {
                    disabled(b)
                } else {
                    b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.add_server_folder(cx);
                        cx.notify();
                    }))
                }
            });
        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(32.))
            .child(header)
            .child(actions);
        if let Some(p) = self
            .servers
            .problem
            .clone()
            .filter(|_| self.servers.create.is_none())
        {
            page = page.child(self.problem_notice(p, cx));
        }
        // The banner, with a "Hide" once it has been on screen a while. Nothing at all once hidden.
        let partner = (!self.settings.partner_hidden).then(|| {
            let mut slot = div().relative().w(px(600.)).child(super::partner::banner(
                "partner-servers",
                600.,
                &t,
            ));
            if self.settings.partner_seen_secs >= super::partner::SEEN_BEFORE_HIDE {
                slot = slot.child(
                    super::partner::hide_button("partner-servers-hide", &t).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.settings.partner_hidden = true;
                            this.save_settings();
                            cx.notify();
                        },
                    )),
                );
            }
            slot
        });
        if self.servers.list.is_empty() {
            return page
                .child(centered(
                    tr("No server yet. Create one: it takes a few seconds, and with the defaults (accept Minecraft's terms, press Create) you get a friends-only survival world."),
                    &t,
                ))
                .children(partner);
        }
        let mut list = div().flex().flex_col();
        for (i, e) in self.servers.list.clone().into_iter().enumerate() {
            let status = self
                .servers
                .statuses
                .get(&e.dir)
                .cloned()
                .unwrap_or_else(Status::stopped);
            let detail = if status.running() {
                format!(
                    "{} · {}",
                    phase_label(&status),
                    trf(
                        "{online} of {max} players",
                        &[
                            ("online", &status.players.len().to_string()),
                            ("max", &status.max_players.unwrap_or(0).to_string()),
                        ]
                    )
                )
            } else {
                format!("{} · {}", phase_label(&status), short(&e.dir))
            };
            let dir = e.dir.clone();
            list = list.child(index_row(
                i + 1,
                e.name.clone(),
                Some(detail.into_any_element()),
                Some(
                    button(
                        SharedString::from(format!("server-open-{i}")),
                        "Open",
                        Kind::Secondary,
                        &t,
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_server(dir.clone());
                        cx.notify();
                    }))
                    .into_any_element(),
                ),
                &t,
            ));
        }
        page.child(list).children(partner)
    }

    fn add_server_folder(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await {
                if let Some(dir) = paths.pop() {
                    let _ = this.update(cx, |this, cx| {
                        this.add_existing(dir);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// A folder with a server.toml joins the list; a vanilla server folder is set up first (its
    /// server.properties becomes server.toml; its world, lists and EULA stay).
    fn add_existing(&mut self, dir: PathBuf) {
        // A copy may have started while the folder picker was open.
        if self.servers.setup_busy() {
            return;
        }
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Server".into());
        let tag = self.selected().cloned();
        let tx = self.servers.tx.clone();
        self.servers.creating = true;
        self.servers.problem = None;
        std::thread::spawn(move || {
            let result = (|| {
                if servers::program().is_none() {
                    let tag =
                        tag.ok_or_else(|| Problem::plain("Install a Horizon version first."))?;
                    servers::set_up(&tag)?;
                }
                if !dir.join("server.toml").is_file() {
                    servers::run(&dir, &["init", "--yes"])?;
                }
                let entry = Entry {
                    name,
                    dir,
                    host: None,
                };
                servers::add(entry.clone()).map_err(Problem::plain)?;
                Ok(entry)
            })();
            let _ = tx.send(Event::Created(result));
        });
    }

    fn problem_notice(&self, p: Problem, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let mut n = notice(p.message.clone(), &t).items_center();
        if let Some(fix) = p.fix {
            let label = match &fix {
                Fix::UsePort(port) => trf("Use port {port}", &[("port", &port.to_string())]),
                Fix::Prepare(_) => tr("Prepare the game files").into(),
                Fix::AgreeEula => tr("I agree to the EULA").into(),
                Fix::ShowLog => tr("Open the logs").into(),
            };
            n = n.child(
                button("problem-fix", label, Kind::Secondary, &t)
                    .bg(t.plate)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.fix(fix.clone(), cx);
                        cx.notify();
                    })),
            );
        }
        n.child(
            button("problem-dismiss", "Dismiss", Kind::Ghost, &t).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.servers.clear_problem();
                    cx.notify();
                },
            )),
        )
    }

    fn server_dashboard(&mut self, dir: &Path, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let status = self.servers.status();
        let name = self
            .servers
            .list
            .iter()
            .find(|e| e.dir == dir)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        let running = status.running();
        let busy = self.servers.busy.clone();
        let mut top = div().flex().flex_col().gap(px(10.));
        if self.servers.list.len() > 1 || self.servers.create.is_none() {
            top = top.child(
                div().flex().child(
                    caps(tr("← All servers"))
                        .id("servers-back")
                        .text_color(t.muted)
                        .cursor_pointer()
                        .hover(move |s| s.text_color(t.ink))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.servers.open = None;
                            this.servers.polled = None;
                            this.servers.problem = None;
                            this.servers.note = None;
                            cx.notify();
                        })),
                ),
            );
        }
        let dot = match status.phase.as_str() {
            "running" if status.crashes > 0 => t.accent,
            "running" => t.success,
            "stopped" => t.muted,
            _ => t.accent,
        };
        top = top
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().size(px(8.)).bg(dot))
                    .child(caps(phase_label(&status)).text_color(t.muted))
                    .when_some(status.uptime.filter(|_| running), |d, up| {
                        d.child(caps(format!("· up {}", uptime(up))).text_color(t.muted))
                    }),
            )
            .child(text(theme::DISPLAY).text_color(t.ink).child(name));
        if status.crashes > 0 {
            top = top.child(text(theme::CAPTION).text_color(t.muted).child(format!(
                    "The game crashed {} time{} and was restarted by itself{}.",
                    status.crashes,
                    if status.crashes == 1 { "" } else { "s" },
                    status
                        .last_crash
                        .as_ref()
                        .map(|c| format!(" (last: {c})"))
                        .unwrap_or_default()
                )));
        }

        // The big buttons.
        let big = |b: Stateful<Div>| {
            b.min_w(px(132.))
                .h(px(theme::CONTROL_LARGE))
                .px(px(28.))
                .text_size(px(theme::UI.px))
        };
        let idle = busy.is_none();
        let start = big(button(
            "server-start",
            if running { "Stop" } else { "Start" },
            if running {
                Kind::Secondary
            } else {
                Kind::Primary
            },
            &t,
        ));
        let start = if !idle {
            disabled(start)
        } else if running {
            start.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.stop_server();
                cx.notify();
            }))
        } else {
            start.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.start_server();
                cx.notify();
            }))
        };
        let restart = big(button("server-restart", "Restart", Kind::Secondary, &t));
        let restart = if idle && running {
            restart.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.servers.restart_needed.clear();
                this.restart_server();
                cx.notify();
            }))
        } else {
            disabled(restart)
        };
        let panel = button("server-panel", "Open the web panel", Kind::Ghost, &t);
        let panel = if running {
            let d = dir.to_path_buf();
            panel.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                match servers::Api::open(&d).map(|a| a.panel_link()) {
                    Some(Ok(url)) => cx.open_url(&url),
                    Some(Err(e)) => this.servers.set_problem(Problem::plain(e)),
                    None => {}
                }
                cx.notify();
            }))
        } else {
            disabled(panel)
        };
        let folder = dir.to_path_buf();
        let buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(start)
            .child(restart)
            .child(panel)
            .child(
                button("server-folder", "Open the folder", Kind::Ghost, &t)
                    .on_click(move |_, _, cx| crate::glass_toast::open(cx, &folder)),
            );

        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(top)
            .child(buttons);
        if let Some(label) = &busy {
            let last = self.servers.job_log.back().cloned().unwrap_or_default();
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(progress_bar(None, &t))
                    .child(
                        text(theme::CAPTION)
                            .text_color(t.muted)
                            .truncate()
                            .child(format!("{label}… {last}")),
                    ),
            );
        }
        if let Some(p) = self.servers.problem.clone() {
            page = page.child(self.problem_notice(p, cx));
        }
        if let Some(n) = self.servers.note.clone() {
            page = page.child(
                plate(&t)
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .p(px(16.))
                    .child(div().flex_none().size(px(6.)).bg(t.success))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(theme::UI.px))
                            .text_color(t.ink)
                            .child(n),
                    ),
            );
        }
        if running && !self.servers.restart_needed.is_empty() {
            let names: Vec<String> = self
                .servers
                .restart_needed
                .iter()
                .map(|k| tr(setting_name(k)).to_string())
                .collect();
            page = page.child(
                plate(&t)
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .p(px(16.))
                    .child(div().flex_none().size(px(6.)).bg(t.accent))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(theme::UI.px))
                            .text_color(t.ink)
                            .child(trf(
                                "Saved. Restart to apply: {settings}.",
                                &[("settings", &names.join(", "))],
                            )),
                    )
                    .child({
                        let b =
                            button("restart-apply", "Restart now", Kind::Secondary, &t).bg(t.plate);
                        if idle {
                            b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.servers.restart_needed.clear();
                                this.restart_server();
                                cx.notify();
                            }))
                        } else {
                            disabled(b)
                        }
                    }),
            );
        }
        page = page.child(self.stats(&status));
        let this = cx.entity().downgrade();
        page = page.child(div().flex().child(segments(
            "server-tabs",
            &TABS,
            self.servers.tab,
            &t,
            move |tab, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.servers.tab = tab;
                    this.servers.confirm_restore = None;
                    cx.notify();
                });
            },
        )));
        let body = match self.servers.tab {
            Tab::Overview => self.overview_tab(&status, cx),
            Tab::Players => self.players_tab(dir, &status, cx),
            Tab::Settings => self.settings_tab(&status, cx),
            Tab::Backups => self.backups_tab(&status, cx),
        };
        page.child(body)
    }

    fn stats(&self, status: &Status) -> Div {
        let t = self.theme;
        let tile = |value: String, label: &'static str| {
            plate(&t)
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(4.))
                .p(px(16.))
                .child(text(theme::TITLE).text_color(t.ink).child(value))
                .child(caps(tr(label)).text_color(t.muted))
        };
        let dash = || "–".to_string();
        let on = status.running();
        div()
            .flex()
            .gap(px(12.))
            .child(tile(
                if on {
                    format!(
                        "{} / {}",
                        status.players.len(),
                        status.max_players.unwrap_or(0)
                    )
                } else {
                    dash()
                },
                "Players online",
            ))
            .child(tile(
                status
                    .tps
                    .filter(|_| on)
                    .map_or_else(dash, |v| format!("{v:.1}")),
                "TPS · 20 is full speed",
            ))
            .child(tile(
                status
                    .mspt
                    .filter(|_| on)
                    .map_or_else(dash, |v| format!("{v:.1} ms")),
                "MSPT · tick time",
            ))
            .child(tile(
                status
                    .ram_bytes
                    .filter(|_| on)
                    .map_or_else(dash, |b| format!("{:.2} GB", b as f64 / 1e9)),
                "RAM",
            ))
    }

    fn overview_tab(&mut self, status: &Status, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let port = self.servers.shown_u64("server", "port").unwrap_or(25565);
        let lan = servers::lan_address();
        let address = match lan {
            Some(ip) if port == 25565 => ip.to_string(),
            Some(ip) => format!("{ip}:{port}"),
            None => format!("localhost:{port}"),
        };
        let copied = self
            .servers
            .copied
            .is_some_and(|at| at.elapsed() < Duration::from_secs(2));
        let copy_text = address.clone();
        let address_plate = plate(&t)
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(20.))
            .child(caps(tr("Address on this network")).text_color(t.muted))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        text(theme::TITLE)
                            .font_family(theme::MONO)
                            .text_color(t.ink)
                            .child(address),
                    )
                    .child(
                        button(
                            "address-copy",
                            if copied { "Copied" } else { "Copy" },
                            Kind::Secondary,
                            &t,
                        )
                        .bg(t.plate)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            copy_to_clipboard(cx, gpui::ClipboardItem::new_string(
                                copy_text.clone(),
                            ));
                            this.servers.copied = Some(Instant::now());
                            cx.notify();
                        })),
                    ),
            )
            .child(text(theme::CAPTION).text_color(t.ink_soft).child(tr(
                "Friends on the same Wi-Fi: Multiplayer, Add Server, then paste this address.",
            )))
            .child(text(theme::CAPTION).text_color(t.muted).child(trf(
                "Friends elsewhere can't reach it as it is: use Tailscale (free, nothing to change on your router, only people you invite), or forward TCP port {port} on your router to this computer.",
                &[("port", &port.to_string())],
            )));
        let mut tab = div().flex().flex_col().gap(px(20.)).child(address_plate);
        if !status.players.is_empty() {
            let mut row = div().flex().flex_wrap().gap(px(16.));
            for p in status.players.clone() {
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(self.head(&p.uuid, 20., self.head_radius(20.)))
                        .child(text(theme::UI).text_color(t.ink).child(p.name.clone())),
                );
            }
            tab = tab.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(caps(tr("Online now")).text_color(t.muted))
                    .child(row),
            );
        }
        tab.child(self.router_and_internet_panel(port as u16, cx))
            .child(self.server_console(status.running(), cx))
    }

    fn server_console(&mut self, running: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let lines: Vec<Div> = self
            .servers
            .log
            .iter()
            .map(|l| {
                div()
                    .when(l.starts_with("> "), |d| d.text_color(t.accent))
                    .child(l.clone())
            })
            .collect();
        let empty = self.servers.log.is_empty();
        let log = div()
            .id("server-console")
            .h(px(240.))
            .px(px(20.))
            .py(px(12.))
            .overflow_y_scroll()
            .font_family(theme::MONO)
            .text_size(px(theme::CAPTION.px))
            .line_height(px(19.))
            .text_color(t.ink_soft)
            .when(empty, |d| {
                d.child(div().text_color(t.muted).child(if running {
                    tr("Waiting for the server's log…")
                } else {
                    tr("The server's log shows here while it runs.")
                }))
            })
            .children(lines);
        let log = self.servers.console_scroll.wrap(log, &t);
        let input = if running {
            self.field(
                Field::Command,
                "Type a command: say Hello, time set day, gamemode creative Alex…",
                520.,
                cx,
            )
            .flex_1()
            .bg(t.plate_soft)
            .font_family(theme::MONO)
            .text_size(px(theme::CAPTION.px))
            .into_any_element()
        } else {
            div()
                .px(px(12.))
                .h(px(theme::FIELD))
                .flex()
                .items_center()
                .text_size(px(theme::CAPTION.px))
                .text_color(t.muted)
                .child(tr("Start the server to type commands"))
                .into_any_element()
        };
        plate(&t)
            .flex()
            .flex_col()
            .cut_straight()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(40.))
                    .px(px(20.))
                    .child(caps(tr("Console")).text_color(t.muted)),
            )
            .child(log)
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .py(px(4.))
                    .child(div().text_color(t.accent).ml(px(12.)).child("›"))
                    .child(input),
            )
    }

    fn players_tab(&mut self, dir: &Path, status: &Status, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        // The glass look draws no rules between rows, as the mockup.
        let running = status.running();
        let idle = self.servers.busy.is_none();
        let ops = servers::names(dir, "ops.json");
        let whitelist = servers::entries(dir, "whitelist.json");
        let banned = servers::names(dir, "banned-players.json");
        let is_op = |n: &str| ops.iter().any(|o| o.eq_ignore_ascii_case(n));
        let mut tab = div().flex().flex_col().gap(px(28.));
        // The glass look's rows are the mockup's: 28 px heads, the name in 14 px medium, its
        // note in 13 px.
        let glass = t.glass;
        let head = if glass { 28. } else { 24. };
        let person = move |name: String| {
            text(theme::UI)
                .text_color(t.ink)
                .when(glass, |d| d.font_weight(FontWeight::MEDIUM))
                .child(name)
        };
        let person_note = move |note: String| {
            text(theme::CAPTION)
                .text_color(t.muted)
                .when(glass, |d| d.text_size(px(13.)))
                .child(note)
        };

        // Online now.
        let mut online = div().flex().flex_col();
        for (i, p) in status.players.clone().into_iter().enumerate() {
            let op = is_op(&p.name);
            let (n1, n2, n3) = (p.name.clone(), p.name.clone(), p.name.clone());
            let actions = div()
                .flex()
                .gap(px(2.))
                .child(self.small(
                    SharedString::from(format!("online-op-{i}")),
                    if op {
                        "Remove operator"
                    } else {
                        "Make operator"
                    },
                    idle,
                    cx,
                    move |this| {
                        let verb = if op { "deop" } else { "op" };
                        this.server_command("Changing operators", vec![verb.into(), n1.clone()]);
                    },
                ))
                .child(self.small(
                    SharedString::from(format!("online-kick-{i}")),
                    "Kick",
                    running,
                    cx,
                    move |this| this.api_command(format!("kick {n2}")),
                ))
                .child(self.small(
                    SharedString::from(format!("online-ban-{i}")),
                    "Ban",
                    running,
                    cx,
                    move |this| this.api_command(format!("ban {n3}")),
                ));
            let ping = p
                .ping
                .map(|ms| trf("{ms} ms ping", &[("ms", &ms.to_string())]));
            let about = match (op, ping) {
                (true, Some(ping)) => Some(trf("Operator · {ping}", &[("ping", &ping)])),
                (true, None) => Some(tr("Operator").to_string()),
                (false, ping) => ping,
            };
            online = online.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .min_h(px(theme::ROW))
                    .py(px(8.))
                    .when(glass, |d| d.min_h(px(0.)).py(px(5.)))
                    .child(self.head(&p.uuid, head, self.head_radius(head)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(person(p.name.clone()))
                            .children(about.map(person_note)),
                    )
                    .child(actions),
            );
        }
        tab = tab.child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(self.tab_heading(trf(
                    "Online now ({count})",
                    &[("count", &status.players.len().to_string())],
                )))
                .child(if status.players.is_empty() {
                    text(theme::UI)
                        .text_color(t.muted)
                        .child(if running {
                            tr("Nobody is playing right now.")
                        } else {
                            tr("The server is stopped.")
                        })
                        .into_any_element()
                } else {
                    online.into_any_element()
                }),
        );

        // Who may join.
        let friends_only = self
            .servers
            .shown_bool("server", "whitelist")
            .unwrap_or(true);
        let toggle = switch("friends-only", friends_only, &t).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.set_setting("server.whitelist", (!friends_only).to_string());
                cx.notify();
            },
        ));
        let add = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.field(Field::AddPlayer, tr("A player's name"), 240., cx))
            .child({
                let b = button("player-add", "Let in", Kind::Secondary, &t);
                if idle {
                    b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.add_player();
                        cx.notify();
                    }))
                } else {
                    disabled(b)
                }
            });
        let mut people: Vec<(String, String)> = whitelist.clone();
        for op in &ops {
            if !people.iter().any(|(n, _)| n.eq_ignore_ascii_case(op)) {
                people.push((op.clone(), String::new()));
            }
        }
        let mut allowed = div().flex().flex_col();
        for (i, (name, uuid)) in people.into_iter().enumerate() {
            let op = is_op(&name);
            let listed = whitelist.iter().any(|(n, _)| n == &name);
            let (n1, n2) = (name.clone(), name.clone());
            let mut actions = div().flex().gap(px(2.)).child(self.small(
                SharedString::from(format!("allowed-op-{i}")),
                if op {
                    "Remove operator"
                } else {
                    "Make operator"
                },
                idle,
                cx,
                move |this| {
                    let verb = if op { "deop" } else { "op" };
                    this.server_command("Changing operators", vec![verb.into(), n1.clone()]);
                },
            ));
            if listed {
                actions = actions.child(self.small(
                    SharedString::from(format!("allowed-remove-{i}")),
                    "Remove",
                    idle,
                    cx,
                    move |this| {
                        this.server_command(
                            "Updating the list",
                            vec!["whitelist".into(), "remove".into(), n2.clone()],
                        );
                    },
                ));
            }
            let face = if uuid.is_empty() {
                div().size(px(head)).flex_none()
            } else {
                self.head(&uuid, head, self.head_radius(head))
            };
            let about = match (op, listed) {
                (true, true) => Some(tr("Operator: can run every command")),
                (true, false) => Some(tr("Operator (not on the list: can join anyway)")),
                _ => None,
            };
            allowed = allowed.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .min_h(px(theme::ROW))
                    .py(px(8.))
                    .when(glass, |d| d.min_h(px(0.)).py(px(5.)))
                    .child(face)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(person(name.clone()))
                            .children(about.map(|a| person_note(a.to_string()))),
                    )
                    .child(actions),
            );
        }
        tab = tab.child(
            div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(self.tab_heading(tr("Who may join")))
                .child(
                    self.toggle_row(
                        "Friends only",
                        if friends_only {
                            tr("On: only the players below can join.")
                        } else {
                            tr("Off: anyone who has the address can join.")
                        }
                        .into(),
                        toggle,
                    ),
                )
                .child(add)
                .children(self.servers.invalid.and_then(|(f, e)| {
                    (f == Field::AddPlayer)
                        .then(|| text(theme::CAPTION).text_color(t.danger).child(tr(e)))
                }))
                .child(allowed),
        );

        // Banned.
        if !banned.is_empty() {
            let mut list = div().flex().flex_col();
            for (i, name) in banned.into_iter().enumerate() {
                let n = name.clone();
                list = list.child(
                    self.list_row(
                        None,
                        name,
                        None,
                        Some(
                            self.small(
                                SharedString::from(format!("unban-{i}")),
                                "Unban",
                                running,
                                cx,
                                move |this| this.api_command(format!("pardon {n}")),
                            )
                            .into_any_element(),
                        ),
                    ),
                );
            }
            tab = tab.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(self.tab_heading(tr("Banned")))
                    .when(!running, |d| {
                        d.child(
                            text(theme::CAPTION)
                                .text_color(t.muted)
                                .child(tr("Start the server to unban someone.")),
                        )
                    })
                    .child(list),
            );
        }
        tab
    }

    /// A row of the settings form: a name, one line on it, and its control.
    fn setting_row(&self, name: &str, about: String, control: AnyElement) -> Div {
        self.setting_row_checked(name, about, None, control)
    }

    /// A setting row whose text gives way to any saved-setting error for `key`.
    fn setting_row_key(&self, name: &str, about: String, key: &str, control: AnyElement) -> Div {
        self.setting_row_checked(
            name,
            about,
            self.servers.setting_error(key).map(str::to_string),
            control,
        )
    }

    /// A setting row whose text gives way to `error` when the value was refused.
    fn setting_row_checked(
        &self,
        name: &str,
        about: String,
        error: Option<String>,
        control: AnyElement,
    ) -> Div {
        let t = self.theme;
        if t.glass {
            return glass_setting_row(name, about, error, control);
        }
        div()
            .flex()
            .items_center()
            .gap(px(16.))
            .min_h(px(theme::ROW))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        text(theme::UI)
                            .text_color(t.ink)
                            .child(tr(name).to_string()),
                    )
                    .child(match error {
                        Some(e) => text(theme::CAPTION).text_color(t.danger).child(e),
                        None => text(theme::CAPTION).text_color(t.muted).child(about),
                    }),
            )
            .child(control)
    }

    /// − value + for a number setting within `range`.
    fn stepper(
        &self,
        key: &'static str,
        range: std::ops::RangeInclusive<i64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let (section, field) = key.split_once('.').unwrap_or_default();
        let value: i64 = self.servers.shown(section, field).parse().unwrap_or(0);
        if t.glass {
            return self.glass_stepper(key, value, range, cx);
        }
        let make = |id: &'static str, label: &'static str, to: i64, cx: &mut Context<Self>| {
            let b = button(
                SharedString::from(format!("{key}-{id}")),
                label,
                Kind::Secondary,
                &t,
            )
            .w(px(36.))
            .px(px(0.));
            if range.contains(&to) && to != value {
                b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_setting(key, to.to_string());
                    cx.notify();
                }))
            } else {
                disabled(b)
            }
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(make("less", "−", value - 1, cx))
            .child(
                text(theme::UI)
                    .w(px(44.))
                    .flex()
                    .justify_center()
                    .text_color(t.ink)
                    .child(value.to_string()),
            )
            .child(make("more", "+", value + 1, cx))
            .into_any_element()
    }

    fn choice(
        &self,
        id: &'static str,
        key: &'static str,
        options: &[(&'static str, &'static str)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (section, field) = key.split_once('.').unwrap_or_default();
        let current = self.servers.shown(section, field);
        let current: &'static str = options
            .iter()
            .find(|(v, _)| *v == current)
            .map_or("", |(v, _)| v);
        let this = cx.entity().downgrade();
        segments(id, options, current, &self.theme, move |value, _, cx| {
            let _ = this.update(cx, |this, cx| {
                this.set_setting(key, value.to_string());
                cx.notify();
            });
        })
        .into_any_element()
    }

    fn settings_tab(&mut self, status: &Status, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        // The glass look draws no rules between rows, as the mockup.
        let running = status.running();
        if self.servers.config.is_none() {
            return div().child(centered(
                if self.older_horizon() {
                    tr(
                        "This server's Horizon is too old to show its settings here. Update it on \
                     the Backups tab, then they appear.",
                    )
                } else {
                    tr("Reading the settings…")
                },
                &t,
            ));
        }
        if self.servers.focused != Some(Field::Motd)
            && !self.servers.texts.contains_key(&Field::Motd)
        {
            let motd = self.servers.shown("server", "motd");
            self.servers.text(Field::Motd).set(motd);
        }
        if self.servers.focused != Some(Field::Port)
            && !self.servers.texts.contains_key(&Field::Port)
        {
            let port = self.servers.shown("server", "port");
            self.servers.text(Field::Port).set(port);
        }
        let save = |id: &'static str, f: Field, cx: &mut Context<Self>| {
            button(id, "Save", Kind::Secondary, &t).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.field_enter(f);
                    cx.notify();
                },
            ))
        };
        let motd = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.field(Field::Motd, tr("A Minecraft Server"), 260., cx))
            .child(save("motd-save", Field::Motd, cx))
            .into_any_element();
        let port = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.field(Field::Port, "25565", 100., cx))
            .child(save("port-save", Field::Port, cx))
            .into_any_element();
        let pvp = match (running, self.servers.pvp) {
            (true, Some(on)) => switch("pvp", on, &t)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.servers.set_pvp(Some(!on));
                    this.api_command(format!("gamerule pvp {}", !on));
                    cx.notify();
                }))
                .into_any_element(),
            _ => disabled(switch("pvp", true, &t)).into_any_element(),
        };
        let accounts = self
            .servers
            .shown_bool("server", "online_mode")
            .unwrap_or(false);
        let accounts_switch = switch("online-mode", accounts, &t)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.set_setting("server.online_mode", (!accounts).to_string());
                cx.notify();
            }))
            .into_any_element();
        let live = if running {
            tr("Applies at once.")
        } else {
            tr("Used from the next start.")
        };
        let later = if running {
            tr("Saved now, used after a restart.")
        } else {
            tr("Used from the next start.")
        };
        let form = div()
            .flex()
            .flex_col()
            .child(self.setting_row_key(
                "Message in the server list",
                format!(
                    "{} {live}",
                    tr("What players see under the server's name (the MOTD).")
                ),
                "server.motd",
                motd,
            ))
            .child(self.setting_row_key(
                "Game mode",
                format!("{} {live}", tr("For players who join for the first time.")),
                "world.game_mode",
                self.choice("set-mode", "world.game_mode", &MODES, cx),
            ))
            .child(self.setting_row_key(
                "Difficulty",
                live.into(),
                "world.difficulty",
                self.choice("set-difficulty", "world.difficulty", &DIFFICULTIES, cx),
            ))
            .child(self.setting_row(
                "Players can hurt each other (PvP)",
                if running {
                    tr("A rule of the world. Applies at once.").into()
                } else {
                    tr("A rule of the world: start the server to change it.").into()
                },
                pvp,
            ))
            .child(self.setting_row_key(
                "Most players at once",
                format!("{} {live}", tr("Operators can always join.")),
                "server.max_players",
                self.stepper("server.max_players", 1..=100, cx),
            ))
            .child(self.setting_row_key(
                "View distance",
                format!(
                    "{} {live}",
                    tr("How far players see, in chunks (2 to 32). Lower is lighter.")
                ),
                "server.view_distance",
                self.stepper("server.view_distance", 2..=32, cx),
            ))
            .child(self.setting_row_key(
                "Simulation distance",
                format!(
                    "{} {live}",
                    tr("How far from players crops grow and mobs move, in chunks.")
                ),
                "server.simulation_distance",
                self.stepper("server.simulation_distance", 2..=32, cx),
            ))
            .child(
                self.setting_row_checked(
                    "Port",
                    format!(
                        "{} {later}",
                        tr("1024 to 65535. Friends type it after the address unless it's 25565.")
                    ),
                    self.servers
                        .invalid
                        .and_then(|(f, e)| (f == Field::Port).then(|| tr(e).to_string()))
                        .or_else(|| {
                            self.servers
                                .setting_error("server.port")
                                .map(str::to_string)
                        }),
                    port,
                ),
            )
            .child(self.setting_row_key(
                "Check Minecraft accounts",
                if accounts {
                    format!(
                        "{} {later}",
                        tr("On: players must own Minecraft and sign in with Microsoft.")
                    )
                } else {
                    format!(
                        "{} {later}",
                        tr("Off: anyone can play under any name, so keep Friends only on.")
                    )
                },
                "server.online_mode",
                accounts_switch,
            ))
            .child(self.background_row(cx))
            .children(self.server_launch_rows(later, cx))
            .child(self.delete_server_section(status, cx));
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(text(theme::CAPTION).text_color(t.muted).child(tr(
                "Changes save as you make them. Those the game can't take while it runs wait for \
                 a restart, and the page says so.",
            )))
            .child(form)
    }

    /// The owner's commands around the game. None for a server whose Horizon is from before them: its
    /// `config` doesn't list the section.
    fn server_launch_rows(&mut self, later: &str, cx: &mut Context<Self>) -> Vec<Div> {
        if self.servers.setting("launch", "before").is_none() {
            return Vec::new();
        }
        let t = self.theme;
        SERVER_LAUNCH
            .into_iter()
            .map(|(field, key)| {
                if self.servers.focused != Some(field) && !self.servers.texts.contains_key(&field) {
                    let value = self.servers.shown("launch", key);
                    self.servers.text(field).set(value);
                }
                let (name, placeholder, about) = match field {
                    Field::ServerBefore => (
                        "Before the game",
                        tr("For example ./backup.sh"),
                        tr("A shell command, run in the server's folder before every start. The game starts only if it succeeds."),
                    ),
                    Field::ServerWrapper => (
                        "Run the game through",
                        tr("For example nice -n 5"),
                        tr("A program and its arguments; the game's command line goes after them."),
                    ),
                    Field::ServerAfter => (
                        "After the game",
                        tr("For example ./backup.sh"),
                        tr("A shell command, run in the server's folder each time the game stops, restarts or crashes."),
                    ),
                    _ => (
                        "Environment variables",
                        tr("For example NAME=value OTHER=\"two words\""),
                        tr("For the game and the commands."),
                    ),
                };
                let save = button(format!("launch-{key}-save"), "Save", Kind::Secondary, &t)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.field_enter(field);
                        cx.notify();
                    }));
                let control = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        self.field(field, placeholder, 260., cx)
                            .font_family(theme::MONO),
                    )
                    .child(save)
                    .into_any_element();
                let key = format!("launch.{key}");
                self.setting_row_key(name, format!("{about} {later}"), &key, control)
            })
            .collect()
    }

    fn delete_server_section(&mut self, status: &Status, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let name = self
            .servers
            .list
            .iter()
            .find(|entry| Some(&entry.dir) == self.servers.open.as_ref())
            .map(|entry| entry.name.clone())
            .unwrap_or_default();
        let ready = !status.running()
            && self.servers.busy.is_none()
            && !self.servers.applying()
            && self.servers.queued.is_empty()
            && self.servers.service == Some(false);
        let hint = if status.running() {
            Some(tr("Stop the server before deleting it."))
        } else if self.servers.service == Some(true) {
            Some(tr("Turn off running in the background before deleting it."))
        } else if !ready {
            Some(tr("Wait for the current operation to finish."))
        } else {
            None
        };
        let mut controls = div()
            .flex()
            .flex_col()
            .items_end()
            .flex_none()
            .w(px(260.))
            .gap(px(12.));
        if self.servers.confirm_delete {
            let matches = self.servers.value(Field::DeleteServer) == name && !name.is_empty();
            let field = self.field(Field::DeleteServer, tr("Server name"), 225., cx);
            let confirm = button(
                "server-delete-confirm",
                "Move to trash",
                Kind::Secondary,
                &t,
            )
            .text_color(t.danger);
            let confirm = if ready && matches {
                confirm.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(dir) = this.servers.open.clone() {
                        this.servers.busy = Some("Moving server to trash".into());
                        let tx = this.servers.tx.clone();
                        std::thread::spawn(move || {
                            let result = servers::delete(&dir);
                            let _ = tx.send(Event::Deleted { dir, result });
                        });
                    }
                    cx.notify();
                }))
            } else {
                disabled(confirm)
            };
            let line = tr("Type {name} to confirm.");
            let (before, after) = line.split_once("{name}").unwrap_or((line, ""));
            let confirm_text = format!("{before}{name}{after}");
            let lit = before.len()..before.len() + name.len();
            controls = controls
                .child(field)
                .child(text(theme::CAPTION).text_color(t.muted).child(
                    gpui::StyledText::new(confirm_text).with_highlights([(
                        lit,
                        gpui::HighlightStyle {
                            font_weight: Some(FontWeight::BOLD),
                            ..Default::default()
                        },
                    )]),
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            button("server-delete-cancel", "Cancel", Kind::Ghost, &t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.servers.confirm_delete = false;
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(confirm),
                );
        } else {
            let delete =
                button("server-delete", "Delete server…", Kind::Secondary, &t).text_color(t.danger);
            let delete = if ready {
                delete.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.servers.confirm_delete = true;
                    this.servers.text(Field::DeleteServer).set(String::new());
                    this.focus_handle(Field::DeleteServer, cx);
                    this.servers.focus_soon = Some(Field::DeleteServer);
                    cx.notify();
                }))
            } else {
                disabled(delete)
            };
            controls = controls.child(delete);
        }
        if let Some(hint) = hint {
            controls = controls.child(
                text(theme::CAPTION)
                    .text_color(t.muted)
                    .w(px(260.))
                    .text_align(gpui::TextAlign::Right)
                    .child(hint),
            );
        }
        self.setting_row(
            "Delete server",
            tr("Remove this server from Horizon and move its worlds, settings and backups to the trash.").into(),
            controls.into_any_element(),
        )
        .items_start()
    }

    fn background_row(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let on = self.servers.service.unwrap_or(false);
        let idle = self.servers.busy.is_none() && self.servers.service.is_some();
        let toggle = switch("background", on, &t);
        let toggle = if idle {
            toggle.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.server_command(
                    if on {
                        "Turning off running in the background"
                    } else {
                        "Setting it to run in the background"
                    },
                    vec![
                        "service".into(),
                        if on { "uninstall" } else { "install" }.into(),
                    ],
                );
                cx.notify();
            }))
        } else {
            disabled(toggle)
        };
        self.setting_row(
            "Run in the background and at login",
            if on {
                tr(
                    "On: starts when you log in to this computer, keeps running when the launcher \
                 closes, and comes back by itself if the computer restarts.",
                )
                .into()
            } else {
                tr("Off: the server stops when you close the launcher.").into()
            },
            toggle.into_any_element(),
        )
    }

    fn updates_section(&mut self, status: &Status, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        // The glass look draws no rules between rows, as the mockup.
        let idle = self.servers.busy.is_none();
        let check = self.servers.update.clone();
        let release = status
            .release
            .clone()
            .or_else(|| {
                check
                    .as_ref()
                    .and_then(|u| u["installed"].as_str().map(str::to_string))
            })
            .or_else(servers::runtime_release)
            .unwrap_or_else(|| "?".into());
        let available = status.update_available.clone().or_else(|| {
            check
                .as_ref()
                .filter(|u| u["available"] == true)
                .and_then(|u| u["newest"].as_str().map(str::to_string))
        });
        let about = match (&available, &check, &status.update_last) {
            (Some(tag), _, _) => trf(
                "Update available: Horizon {tag} (this server runs {release}). Updating backs up \
                 the world first, and goes back by itself if the new version doesn't start.",
                &[("tag", tag), ("release", &release)],
            ),
            (None, Some(_), _) => trf("Up to date: Horizon {release}.", &[("release", &release)]),
            (None, None, Some((last, _))) => format!("Horizon {release}. {last}"),
            (None, None, None) => format!("Horizon {release}."),
        };
        let control = match available {
            Some(tag) => {
                let b = button("update-now", "Update now", Kind::Primary, &t);
                if idle {
                    b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.servers.update = None;
                        if let Some(dir) = this.servers.open.clone() {
                            let done = format!(
                                "Updated to Horizon {tag}. The world was backed up first (Backups)."
                            );
                            this.server_job(format!("Updating to {tag}"), move |log| {
                                servers::run_streamed(&dir, &["update"], log).map(|_| done)
                            });
                        }
                        cx.notify();
                    }))
                } else {
                    disabled(b)
                }
            }
            None if self.servers.checking => {
                disabled(button("update-check", "Checking…", Kind::Secondary, &t))
            }
            None if !idle => disabled(button(
                "update-check",
                "Check for updates",
                Kind::Secondary,
                &t,
            )),
            None => button("update-check", "Check for updates", Kind::Secondary, &t).on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(dir) = this.servers.open.clone() {
                        this.servers.checking = true;
                        let tx = this.servers.tx.clone();
                        std::thread::spawn(move || {
                            let result = servers::run(&dir, &["update", "--check", "--json"])
                                .and_then(|out| {
                                    serde_json::from_str(out.trim())
                                        .map_err(|e| Problem::plain(e.to_string()))
                                });
                            let _ = tx.send(Event::UpdateCheck(result));
                        });
                    }
                    cx.notify();
                }),
            ),
        };
        let mut rows = div().flex().flex_col().child(self.setting_row(
            "This server's Horizon",
            about,
            control.into_any_element(),
        ));
        if self.servers.setting("updates", "keep").is_some() {
            rows = rows.child(self.setting_row_checked(
                "Older versions kept",
                tr("Downloaded versions kept besides the one in use and the one an update can go back \
                 to.")
                    .into(),
                self.servers
                    .setting_error("updates.keep")
                    .map(str::to_string),
                self.stepper("updates.keep", 0..=5, cx),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.tab_heading(tr("Updates")))
            .child(rows)
    }

    /// The server's details came back without its settings: its horizon-server predates
    /// `config` (and `backups --json`).
    fn older_horizon(&self) -> bool {
        self.servers.service.is_some() && self.servers.config.is_none()
    }

    fn backups_tab(&mut self, status: &Status, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        // The glass look draws no rules between rows, as the mockup.
        let idle = self.servers.busy.is_none();
        let every = self.servers.shown("backups", "every");
        let auto = !every.is_empty() && every != "0";
        let keep = self.servers.shown("backups", "keep");
        let now = {
            let b = button("backup-now", "Back up now", Kind::Primary, &t);
            if idle {
                b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.server_command("Backing up", vec!["backup".into()]);
                    cx.notify();
                }))
            } else {
                disabled(b)
            }
        };
        let toggle = switch("auto-backup", auto, &t).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.set_setting("backups.every", if auto { "0".into() } else { "6h".into() });
                cx.notify();
            },
        ));
        let mut list = div().flex().flex_col();
        for (i, b) in self.servers.backups.clone().into_iter().enumerate() {
            let (when, kind) = backup_label(&b);
            let confirming = self.servers.confirm_restore.as_deref() == Some(b.name.as_str());
            let name = b.name.clone();
            let restored = format!(
                "The world is back as it was on {when}. The one it replaced is in the backups \
                 folder."
            );
            let restore = button(
                SharedString::from(format!("restore-{i}")),
                if confirming {
                    "Replace the world"
                } else {
                    "Restore"
                },
                if confirming {
                    Kind::Primary
                } else {
                    Kind::Ghost
                },
                &t,
            );
            let restore = if idle {
                restore.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if this.servers.confirm_restore.as_ref() == Some(&name) {
                        this.servers.confirm_restore = None;
                        if let Some(dir) = this.servers.open.clone() {
                            let (name, restored) = (name.clone(), restored.clone());
                            this.server_job("Restoring", move |log| {
                                servers::run_streamed(&dir, &["restore", &name, "--yes"], log)
                                    .map(|_| restored)
                            });
                        }
                    } else {
                        this.servers.confirm_restore = Some(name.clone());
                    }
                    cx.notify();
                }))
            } else {
                disabled(restore)
            };
            let mut right = div().flex().items_center().gap(px(8.));
            if confirming {
                right = right.child(
                    button("restore-cancel", "Cancel", Kind::Ghost, &t).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.servers.confirm_restore = None;
                            cx.notify();
                        },
                    )),
                );
            }
            right = right.child(restore);
            let detail = if kind.is_empty() {
                bytes(b.bytes)
            } else {
                format!("{kind} · {}", bytes(b.bytes))
            };
            list = list.child(self.list_row(
                None,
                when,
                Some(detail.into_any_element()),
                Some(right.into_any_element()),
            ));
        }
        let mut tab = div().flex().flex_col().gap(px(20.)).child(
            div().flex().items_center().gap(px(16.)).child(now).child(
                text(theme::CAPTION)
                    .text_color(t.muted)
                    .child(if status.running() {
                        tr("Players stay online: the world is saved, then zipped.")
                    } else {
                        tr("Zips the world and the server's settings into its backups folder.")
                    }),
            ),
        );
        if self.older_horizon() {
            return tab
                .child(text(theme::UI).text_color(t.muted).child(tr(
                    "This server's Horizon is too old to list its backups here: they're in its \
                     backups folder. Update it below.",
                )))
                .child(self.updates_section(status, cx));
        }
        let config_ready = self.servers.config.is_some();
        if config_ready
            && self.servers.focused != Some(Field::BackupPath)
            && !self.servers.texts.contains_key(&Field::BackupPath)
        {
            let path = self.servers.shown("backups", "path");
            let path = if path.is_empty() {
                "backups".to_string()
            } else {
                path
            };
            self.servers.text(Field::BackupPath).set(path);
        }
        let save_backup_path = button("backup-path-save", "Save", Kind::Secondary, &t);
        let save_backup_path = if config_ready {
            save_backup_path.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.field_enter(Field::BackupPath);
                cx.notify();
            }))
        } else {
            disabled(save_backup_path)
        };
        let path_control = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.field(Field::BackupPath, "backups", 260., cx))
            .child(save_backup_path)
            .into_any_element();
        if !config_ready {
            // Drawing the field made an empty text: the configured path goes in once it is known.
            self.servers.texts.remove(&Field::BackupPath);
        }
        tab = tab.child(self.toggle_row(
            "Back up automatically",
            if auto {
                trf(
                    "On: every {every} while the server runs, keeping the last \
                         {keep}. Backups you make yourself are never deleted.",
                    &[("every", &every), ("keep", &keep)],
                )
            } else {
                tr("Off: only the backups you make.").to_string()
            },
            toggle,
        ));
        tab = tab.child(
            self.setting_row_checked(
                tr("Backup folder"),
                tr("Relative to the server folder, or an absolute path on another drive.")
                    .to_string(),
                self.servers
                    .invalid
                    .and_then(|(f, e)| (f == Field::BackupPath).then(|| tr(e).to_string()))
                    .or_else(|| {
                        self.servers
                            .setting_error("backups.path")
                            .map(str::to_string)
                    }),
                path_control,
            ),
        );
        if self.servers.confirm_restore.is_some() {
            tab = tab.child(notice(
                tr(
                    "Restoring replaces the world with this backup. The world as it is now isn't \
                 deleted: it's moved into the backups folder. A running server stops and starts \
                 again with the restored world.",
                )
                .into(),
                &t,
            ));
        }
        tab = if self.servers.backups.is_empty() {
            tab.child(
                text(theme::UI)
                    .text_color(t.muted)
                    .child(tr("No backup yet.")),
            )
        } else {
            tab.child(list)
        };
        tab.child(self.updates_section(status, cx))
    }

    // ----- The Create dialog ----------------------------------------------------------------

    pub(super) fn create_dialog(&mut self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let t = self.theme;
        if t.glass {
            return self.glass_create_dialog(cx);
        }
        let c = self.servers.create.as_ref()?;
        let (new_world, copy, worlds) = (c.new_world, c.copy.clone(), c.worlds.clone());
        let (mode, difficulty, max_players) = (c.mode, c.difficulty, c.max_players);
        let (friends_only, eula, eula_missing) = (c.friends_only, c.eula, c.eula_missing);
        let creating = self.servers.creating;
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(caps(label).text_color(t.muted))
                .child(control)
        };
        let weak = cx.entity().downgrade();
        let pick = move |f: fn(&mut Create, &'static str)| {
            let weak = weak.clone();
            move |value: &'static str, _: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(c) = &mut this.servers.create {
                        f(c, value);
                    }
                    cx.notify();
                });
            }
        };
        let world_kind = segments(
            "create-world",
            &[("new", "New world"), ("copy", "Copy one of my worlds")],
            if new_world { "new" } else { "copy" },
            &t,
            pick(|c, v| c.new_world = v == "new"),
        );
        let world_detail = if new_world {
            self.field(
                Field::Seed,
                "Seed (optional: leave empty for a random world)",
                400.,
                cx,
            )
            .into_any_element()
        } else if worlds.is_empty() {
            text(theme::CAPTION)
                .text_color(t.muted)
                .child(tr(
                    "You have no single-player world yet: play one first, or choose New world.",
                ))
                .into_any_element()
        } else {
            let mut list = div().flex().flex_col().gap(px(2.));
            for (i, (name, path)) in worlds.into_iter().take(8).enumerate() {
                let chosen = copy.as_ref() == Some(&path);
                list = list.child(
                    div()
                        .id(SharedString::from(format!("create-copy-{i}")))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .h(px(32.))
                        .px(px(10.))
                        .rounded(px(theme::RADIUS))
                        .cursor_pointer()
                        .when(chosen, |d| d.bg(t.plate_soft))
                        .hover(move |s| s.bg(t.plate_soft))
                        .child(
                            div()
                                .size(px(12.))
                                .bg(if chosen { t.accent } else { t.well }),
                        )
                        .child(text(theme::UI).text_color(t.ink).child(name))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(c) = &mut this.servers.create {
                                c.copy = Some(path.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(list)
                .child(text(theme::CAPTION).text_color(t.muted).child(tr(
                    "The server gets a copy: your single-player world stays as it is.",
                )))
                .into_any_element()
        };
        let modes = segments("create-mode", &MODES, mode, &t, pick(|c, v| c.mode = v));
        let difficulties = segments(
            "create-difficulty",
            &DIFFICULTIES,
            difficulty,
            &t,
            pick(|c, v| c.difficulty = v),
        );
        let who = segments(
            "create-who",
            &[
                ("friends", "Friends only"),
                ("anyone", "Anyone with the address"),
            ],
            if friends_only { "friends" } else { "anyone" },
            &t,
            pick(|c, v| c.friends_only = v == "friends"),
        );
        let step = |id: &'static str, label: &'static str, delta: i32, cx: &mut Context<Self>| {
            button(id, label, Kind::Secondary, &t)
                .w(px(36.))
                .px(px(0.))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(c) = &mut this.servers.create {
                        c.max_players = (c.max_players as i32 + delta).clamp(1, 100) as u32;
                    }
                    cx.notify();
                }))
        };
        let players = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(step("create-fewer", "−", -1, cx))
            .child(
                text(theme::UI)
                    .w(px(44.))
                    .flex()
                    .justify_center()
                    .text_color(t.ink)
                    .child(max_players.to_string()),
            )
            .child(step("create-more", "+", 1, cx));
        let checkbox = |id: &'static str, on: bool| {
            div()
                .id(id)
                .flex_none()
                .size(px(18.))
                .bg(if on { t.accent } else { t.well })
                .flex()
                .items_center()
                .justify_center()
                .text_color(t.on_accent)
                .text_size(px(12.))
                .cursor_pointer()
                .when(on, |d| d.child("✓"))
        };
        let eula_line = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(checkbox("create-eula", eula).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    if let Some(c) = &mut this.servers.create {
                        c.eula = !c.eula;
                        c.eula_missing = false;
                    }
                    cx.notify();
                },
            )))
            .child(
                text(theme::UI)
                    .text_color(if eula_missing { t.danger } else { t.ink })
                    .child("I agree to the Minecraft EULA"),
            )
            .child(
                div()
                    .id("create-eula-read")
                    .text_size(px(theme::UI.px))
                    .text_color(t.accent)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.8))
                    .child(tr("Read it"))
                    .on_click(|_, _, cx| cx.open_url(servers::EULA_URL)),
            );
        let body = div()
            .id("create-body")
            .flex()
            .flex_col()
            .min_h_0()
            .gap(px(20.))
            .px(px(28.))
            .pt(px(28.))
            .pb(px(20.))
            .overflow_y_scroll()
            .child(caps("New server").text_color(t.muted))
            .child(
                text(theme::HEADING)
                    .text_color(t.ink)
                    .child(tr("Create a server")),
            )
            .child(text(theme::CAPTION).text_color(t.muted).child(tr(
                "Everything has a default: accept Minecraft's terms and Create makes a friends-only survival \
                world. You can change all of it later, from the server's Settings tab.",
            )))
            .child(row(
                "Name",
                self.field(Field::Name, "My server", 400., cx)
                    .into_any_element(),
            ))
            .child(row(
                "World",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().flex().child(world_kind))
                    .child(world_detail)
                    .into_any_element(),
            ))
            .child(row(
                "Game mode",
                div().flex().child(modes).into_any_element(),
            ))
            .child(row(
                "Difficulty",
                div().flex().child(difficulties).into_any_element(),
            ))
            .child(row("Most players at once", players.into_any_element()))
            .child(row(
                "Who can join",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().flex().child(who))
                    .when(friends_only, |d| {
                        d.child(self.field(
                            Field::Players,
                            "Players allowed in, separated by commas (you first)",
                            480.,
                            cx,
                        ))
                        .child(text(theme::CAPTION).text_color(t.muted).child(
                            "The first one becomes an operator. Add more later on the Players tab.",
                        ))
                    })
                    .into_any_element(),
            ))
            .child(eula_line);
        let mut foot = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .gap(px(12.))
            .px(px(28.))
            .pt(px(8.))
            .pb(px(28.));
        if creating {
            let last = self.servers.job_log.back().cloned().unwrap_or_default();
            foot = foot.child(
                text(theme::CAPTION)
                    .flex_1()
                    .min_w_0()
                    .text_color(t.muted)
                    .truncate()
                    .child(format!("Creating… {last}")),
            );
        } else if let Some(p) = &self.servers.problem {
            foot = foot.child(
                text(theme::CAPTION)
                    .flex_1()
                    .min_w_0()
                    .text_color(t.danger)
                    .child(p.message.clone()),
            );
            if let Some(fix @ Fix::Prepare(_)) = p.fix.clone() {
                foot = foot.child(
                    button("create-fix", "Prepare the game files", Kind::Secondary, &t).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.fix(fix.clone(), cx);
                            cx.notify();
                        }),
                    ),
                );
            }
        } else if eula_missing {
            foot = foot.child(
                text(theme::CAPTION)
                    .flex_1()
                    .text_color(t.danger)
                    .child(tr("Tick the EULA box to create the server.")),
            );
        }
        let cancel = button("create-cancel", tr("Cancel"), Kind::Secondary, &t);
        let create = button("create-go", tr("Create"), Kind::Primary, &t);
        foot = if creating {
            foot.child(disabled(cancel)).child(disabled(create))
        } else {
            foot.child(cancel.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.servers.create = None;
                this.servers.problem = None;
                cx.notify();
            })))
            .child(if self.servers.busy.is_some() {
                disabled(create)
            } else {
                create.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.create_server();
                    cx.notify();
                }))
            })
        };
        let card = plate(&t)
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(640.))
            .max_h_full()
            .bg(t.page)
            .child(self.servers.create_scroll.wrap(body, &t))
            .child(foot);
        Some(crate::a11y::dialog(
            "create-dialog",
            div()
                .id("create-dialog")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .px(px(32.))
                .py(px(24.))
                .bg(t.page.opacity(0.92))
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .occlude()
                .child(card),
            tr("Create a server"),
        ))
    }
}

/// The state, in a few words.
fn phase_label(status: &Status) -> String {
    if let Some(busy) = &status.update_busy {
        return trf("Updating: {step}", &[("step", busy)]);
    }
    match status.phase.as_str() {
        "running" if status.crashes > 0 => tr("Running · restarted after a crash").into(),
        "running" if status.paused => tr("Running · paused while nobody plays").into(),
        "running" => tr("Running").into(),
        "starting" => tr("Starting").into(),
        "restarting" => tr("Restarting").into(),
        "stopping" => tr("Stopping").into(),
        _ => tr("Stopped").into(),
    }
}

/// A setting's name for people.
fn setting_name(key: &str) -> &str {
    match key {
        "server.motd" => "the message in the server list",
        "server.port" => "the port",
        "server.max_players" => "most players",
        "server.view_distance" => "view distance",
        "server.simulation_distance" => "simulation distance",
        "server.online_mode" => "account checks",
        "backups.path" => "the backup folder",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_worker_switches_targets_and_finishes_the_last_request_on_close() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first");
        let second = root.path().join("second");
        let (events, rx) = channel();
        let worker = ServerPoll::worker(events);
        let timeout = Duration::from_secs(5);
        worker.send(ServerPoll::List(vec![first.clone()])).unwrap();
        let Event::Statuses(all) = rx.recv_timeout(timeout).unwrap() else {
            panic!("expected server list");
        };
        assert_eq!(all, vec![(first, Status::stopped())]);

        worker
            .send(ServerPoll::Open {
                dir: second.clone(),
                seq: 7,
                since: 42,
            })
            .unwrap();
        drop(worker);
        let Event::Polled {
            dir,
            seq,
            status,
            logs,
        } = rx.recv_timeout(timeout).unwrap()
        else {
            panic!("expected open server");
        };
        assert_eq!((dir, seq), (second, 7));
        assert_eq!(*status, Status::stopped());
        assert_eq!(logs, None);
        assert!(matches!(
            rx.recv_timeout(timeout),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn managed_start_and_restart_require_consent_before_running_the_supervisor() {
        const CHILD: &str = "HORIZON_MANAGED_CONSENT_TEST";
        if std::env::var_os(CHILD).is_none() {
            let root = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--include-ignored", "--exact", "servers_page::tests::managed_start_and_restart_require_consent_before_running_the_supervisor", "--nocapture"])
                .env(CHILD, "1")
                .env("HORIZON_LAUNCHER_HOME", root.path().join("launcher"))
                .env("HORIZON_HOME", root.path().join("cache"))
                .status().unwrap();
            assert!(status.success());
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let bin = servers::runtime_root().join("current");
        std::fs::create_dir_all(&bin).unwrap();
        let supervisor = bin.join("horizon-server");
        std::fs::write(&supervisor, "#!/bin/sh\nprintf ran > \"$2/ran\"\n").unwrap();
        std::fs::set_permissions(&supervisor, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(bin.join("horizon-engine"), "never executed").unwrap();
        std::fs::write(root.path().join("horizon-resources.json"), "{}").unwrap();
        let config = format!(
            "[engine]\nresources = {:?}\n",
            root.path().to_str().unwrap()
        );
        std::fs::write(root.path().join("server.toml"), config).unwrap();
        let package = root
            .path()
            .join(horizon_platform::mod_package::mod_list::DIR)
            .join("needs_jar");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("horizon-mod.toml"), format!(
            "id='needs_jar'\nname='Needs jar'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n[[jar]]\nid='fixture'\nversion='1'\nsha512='{}'\n", "a".repeat(128)
        )).unwrap();
        std::fs::write(
            root.path()
                .join(horizon_platform::mod_package::mod_list::FILE),
            "mod.needs_jar:true\n",
        )
        .unwrap();
        for action in ["start", "restart"] {
            let (tx, rx) = std::sync::mpsc::channel();
            let dir = root.path().to_path_buf();
            let job = std::thread::spawn(move || run_managed_server(&tx, &dir, &[action], &|_| {}));
            let message = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            let backend::Msg::JarConsent { jars, reply } = message else {
                panic!("expected jar consent")
            };
            assert_eq!(jars.len(), 1);
            assert_eq!(jars[0].id(), "fixture");
            reply.send(false).unwrap();
            assert!(job.join().unwrap().is_err());
            assert!(!root.path().join("ran").exists());
        }
    }

    #[test]
    fn backups_read_for_people() {
        let b = |name: &str| Backup {
            name: name.into(),
            bytes: 1,
            modified: None,
        };
        assert_eq!(
            backup_label(&b("2026-10-19_11-28-57-manual.zip")),
            ("2026-10-19 11:28:57 UTC".into(), "Made by hand".into())
        );
        assert_eq!(
            backup_label(&b("2026-10-19_11-28-57-before-v2026.10.20.zip")).1,
            "Before updating to v2026.10.20"
        );
        assert_eq!(
            backup_label(&b("2026-10-19_13-35-36-before-v2026-10-19-10.zip")).1,
            "Before updating to v2026.10.19.10"
        );
        assert_eq!(
            backup_label(&b("2026-10-14_17-46-40-before-update.zip")).1,
            "Before an update"
        );
        assert_eq!(
            backup_label(&b("2026-10-19_11-28-57-auto.zip")).1,
            "Automatic"
        );
        assert_eq!(backup_label(&b("odd.zip")), ("odd".into(), String::new()));
        assert_eq!(bytes(5_292_542), "5.3 MB");
        assert_eq!(uptime(3725), "1 h 02 min");
    }

    /// horizon-server lists every zip in its `backups/`, so a zip put there by hand reaches the
    /// page too. It is shown by its name: no date is read from its first bytes, and a name whose
    /// 21st byte falls inside a character does not end the page.
    #[test]
    fn a_backup_named_by_hand_is_shown_by_its_name() {
        let b = |name: &str| Backup {
            name: name.into(),
            bytes: 1,
            modified: None,
        };
        for name in [
            "резервная копия",
            "my world before the big update",
            "2026-10-19 11-28-57-manual",
            "2026-10-19_11-28-57",
            "2026-10-19_11-28-57-",
        ] {
            assert_eq!(
                backup_label(&b(&format!("{name}.zip"))),
                (name.to_string(), String::new())
            );
        }
        assert_eq!(
            backup_label(&b("2026-10-19_11-28-57-копия.zip")),
            ("2026-10-19 11:28:57 UTC".into(), "копия".into())
        );
    }
}
