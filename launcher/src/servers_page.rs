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

mod actions;
mod create_dialog;
mod dashboard;
#[path = "glass_server_dialog.rs"]
mod glass_server_dialog;
#[path = "glass_servers.rs"]
mod glass_servers;
use glass_servers::glass_setting_row;
#[path = "servers_format.rs"]
mod servers_format;
use servers_format::{backup_label, bytes, uptime};
mod settings_backups;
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
    /// Settings' new offline name (`switch_page.rs`).
    OfflineName,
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
    pub(super) confirm_delete: bool,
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

/// The player's own name, to let them in on a friends-only server: the Microsoft account that plays,
/// else the name the game made up for them (`horizon-player.txt`).
fn own_name(accounts: &Accounts) -> Option<String> {
    accounts
        .selected()
        .map(|a| a.name.clone())
        .or_else(crate::offline_name)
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
