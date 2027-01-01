//! A server's resource packs bound to the game (`ClientCommonPacketListenerImpl.
//! handleResourcePackPush` and `handleResourcePackPop`, its `PackConfirmScreen`,
//! and `DownloadedPackSource` as `Minecraft` drives it): the prompt, the
//! server list's setting, downloads into `downloads/`, and a resource reload
//! with the server's packs on top of the player's own.
use super::{Game, packs::ReloadKind};
use horizon_client::{
    Result,
    confirm_screen::Confirm,
    hud::{HudAtlas, HudBatch},
    multiplayer, packs,
    scoreboard::{comp_text, tag_to_json},
    server_packs::{Prompt, ServerPacks, action, download, parse_sha1, valid_url},
    text::{Text, named_color},
    toasts::SystemToast,
    ui,
};
use horizon_core::jmath;
use horizon_protocol::{packets::configuration::ResourcePackPush, servers};
use mod_api::ServerPackChoice;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, TryRecvError},
    },
};

/// `ClientCommonPacketListenerImpl.PackConfirmScreen`: the packs it asks
/// about, whether the last one is required, and the server's message.
pub(super) struct PackPrompt {
    requests: Vec<(u128, String, String)>,
    required: bool,
    prompt: Option<Text>,
}
impl PackPrompt {
    fn texts(&self) -> (Text, Text, [Text; 2]) {
        let t = |key: &str| Text::translate(key, &[]);
        let (title, line2) = if self.required {
            let yellow = named_color("yellow").unwrap_or(0xFFFF55);
            (
                t("multiplayer.requiredTexturePrompt.line1"),
                t("multiplayer.requiredTexturePrompt.line2")
                    .with_color(yellow)
                    .bold(),
            )
        } else {
            (
                t("multiplayer.texturePrompt.line1"),
                t("multiplayer.texturePrompt.line2"),
            )
        };
        // preparePackPrompt.
        let message = match &self.prompt {
            Some(prompt) => Text::translate(
                "multiplayer.texturePrompt.serverPrompt",
                &[line2, prompt.clone()],
            ),
            None => line2,
        };
        let buttons = if self.required {
            [t("gui.proceed"), t("menu.disconnect")]
        } else {
            [t("gui.yes"), t("gui.no")]
        };
        (title, message, buttons)
    }
    fn layout(&self, atlas: &HudAtlas, size: (f32, f32)) -> Confirm {
        let (title, message, _) = self.texts();
        Confirm::new(&atlas.font, size, &title, &message)
    }
}

impl ServerPackState {
    /// A transfer keeps the original server's pack policy, prompt, download
    /// queue and mounted stack. Even an empty cookie map denotes a transfer.
    /// Return whether the caller must configure a new pack connection.
    fn begin_connection(&mut self, user: (String, u128), transferring: bool) -> bool {
        if transferring {
            return false;
        }
        self.user = user;
        self.prompt = None;
        self.notifiers.clear();
        true
    }

    /// Return whether the game must process the removal reload. Transfer
    /// leaves both in-flight work and active packs owned by the same manager.
    fn end_connection(&mut self, transferring: bool) -> bool {
        if transferring {
            return false;
        }
        self.prompt = None;
        self.notifiers.clear();
        self.packs.disconnect();
        true
    }

    /// The `ToastManager` slots the download toasts hold.
    pub(super) fn toast_slots(&self) -> impl Iterator<Item = usize> + '_ {
        self.notifiers
            .iter()
            .filter_map(|n| n.toast.as_ref())
            .chain(self.load_fail.as_ref())
            .chain(self.chunk_io.iter().flatten())
            .filter_map(|t| t.slot)
    }

    /// Apply the player's answer to an open pack prompt (`PackConfirmScreen`'s
    /// callback): updates pack policy, queues per-pack requests (or reports
    /// local decline feedback without queueing wire replies when disconnecting),
    /// saves the server list at `servers_file`, and returns the disconnect
    /// reason when declining a required pack.
    fn answer_prompt(&mut self, yes: bool, servers_file: &Path) -> Option<Text> {
        let prompt = self.prompt.take()?;
        let (setting, disconnect_reason) = if yes {
            self.packs.allow();
            (Some(true), None)
        } else {
            self.packs.reject();
            if prompt.required {
                let reason = Text::translate("multiplayer.requiredTexturePrompt.disconnect", &[]);
                (None, Some(reason))
            } else {
                (Some(false), None)
            }
        };
        if disconnect_reason.is_some() {
            for (id, _, _) in prompt.requests {
                log::debug!(
                    "Horizon: server pack {id:032x} changed status to {}",
                    action::DECLINED
                );
            }
        } else {
            for (id, url, hash) in prompt.requests {
                self.packs.push(id, &url, parse_sha1(&hash));
            }
        }
        // ServerList.saveSingleServer: runs for every answer, including a
        // required-pack decline (which leaves the stored accept_textures
        // policy unchanged). Only the joined row's entry (by name and address
        // together, or by address alone when the join named no row) takes an
        // updated setting.
        if let Some(address) = &self.address {
            save_server_pack_setting(servers_file, self.server_name.as_deref(), address, setting);
        }
        disconnect_reason
    }
}

/// The game's `DownloadedPackSource`.
#[derive(Default)]
pub(super) struct ServerPackState {
    packs: ServerPacks,
    /// `downloads/` in the game folder, opened at the first download.
    queue: Option<download::Queue>,
    pub(super) prompt: Option<PackPrompt>,
    /// The server list entry the setting is saved to (none: a direct join).
    pub(super) address: Option<String>,
    /// That entry's joined row name, beside its address: with it the answer
    /// is saved to that row alone, even when another row shares the address.
    pub(super) server_name: Option<String>,
    /// The account the downloads are made for (the download headers).
    user: (String, u128),
    /// The packs loaded on top of the player's own, bottom first.
    pub(super) active: Vec<packs::Pack>,
    /// [`Self::active`] as it was before the reload in progress.
    loaded: Vec<packs::Pack>,
    /// Held by the worker of a reload: one given up may still be running when the next starts.
    pub(super) staging: Arc<Mutex<()>>,
    /// The download batches' notifiers, oldest first.
    notifiers: Vec<PackNotifier>,
    /// `SystemToastId.PACK_LOAD_FAILURE`: the toast `Minecraft.clearResourcePacksOnError` adds.
    pub(super) load_fail: Option<SystemToast>,
    /// The integrated server's disk space, chunk I/O and world storage toasts (`chunk_io`).
    pub(super) chunk_io: [Option<SystemToast>; 4],
}
/// `DownloadedPackSource.createDownloadNotifier`: one batch's progress in its
/// own `SystemToast`.
struct PackNotifier {
    progress: Receiver<download::Progress>,
    total: usize,
    /// `count`: the requests started.
    count: usize,
    /// `failCount`.
    failed: usize,
    /// `totalBytes`: the Content-Length of the request in flight.
    size: Option<u64>,
    /// The bytes it has written so far: none before the first response.
    bytes: Option<u64>,
    /// The last request has finished.
    done: bool,
    toast: Option<SystemToast>,
    toast_cancelled: bool,
}
impl PackNotifier {
    fn new(progress: Receiver<download::Progress>, total: usize) -> Self {
        Self {
            progress,
            total,
            count: 0,
            failed: 0,
            size: None,
            bytes: None,
            done: false,
            toast: None,
            toast_cancelled: false,
        }
    }
    /// The batch's events since the last call, with the toast updated once
    /// for all of them. False once the batch has ended and its toast is gone.
    fn poll(&mut self, admit: impl FnOnce(SystemToast) -> Option<SystemToast>) -> bool {
        let (mut changed, mut hide) = (false, false);
        let ended = loop {
            let event = match self.progress.try_recv() {
                Ok(event) => event,
                Err(e) => break e == TryRecvError::Disconnected,
            };
            changed |= match event {
                download::Progress::RequestStart => {
                    self.count += 1;
                    true
                }
                download::Progress::DownloadStart(size) => {
                    self.size = size;
                    self.bytes = Some(0);
                    true
                }
                download::Progress::Bytes(bytes) => {
                    self.bytes = Some(bytes);
                    true
                }
                download::Progress::RequestFinished(ok) => {
                    self.failed += usize::from(!ok);
                    self.done = self.count == self.total;
                    // Every pack came: forceHide; else the failure title.
                    hide |= self.done && self.failed == 0;
                    self.done && self.failed > 0
                }
            };
        };
        if changed && !self.toast_cancelled {
            let (title, message) = self.text();
            // SystemToast.addOrUpdate.
            match &mut self.toast {
                Some(toast) => toast.reset(title, message),
                None => {
                    self.toast = admit(SystemToast::new(title, message));
                    self.toast_cancelled = self.toast.is_none();
                }
            }
        }
        if hide && let Some(toast) = &mut self.toast {
            toast.force_hide();
        }
        !ended || self.toast.is_some()
    }
    /// The toast's title and message.
    fn text(&self) -> (Text, Option<Text>) {
        if self.done && self.failed > 0 {
            let failed = Text::tr("download.pack.failed", &[&self.failed, &self.total]);
            return (failed, None);
        }
        let title = Text::tr("download.pack.title", &[&self.count, &self.total]);
        let message = self.bytes.map(|bytes| match self.size {
            Some(size) if size > 0 => {
                Text::tr("download.pack.progress.percent", &[&(bytes * 100 / size)])
            }
            _ => Text::tr("download.pack.progress.bytes", &[&human_readable(bytes)]),
        });
        (title, message)
    }
}
/// `com.mojang.realmsclient.Unit.humanReadable`, for
/// `download.pack.progress.bytes`.
fn human_readable(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let exp = (jmath::log(bytes as f64) / jmath::log(1024.0)) as i32;
    let prefix = &"KMGTPE"[exp as usize - 1..exp as usize];
    let value = bytes as f64 / 1024f64.powi(exp);
    format!(
        "{} {prefix}B",
        horizon_core::java_number::format_fixed(value, 1)
    )
}

pub(super) fn saves() -> PathBuf {
    std::env::current_dir().unwrap_or_default().join("saves")
}

/// The saved entry a join answers for (`ServerList.set`): the first shown
/// entry matching the joined row's name and address, else the first hidden
/// one — so rows sharing an address keep separate settings, and duplicate
/// name+address rows resolve to the first. Without a joined row's name (a
/// direct, friend or Realm join) the address alone matches, which is how a
/// direct join's hidden entry is still found.
fn joined_entry<'a>(
    shown: &'a [servers::ServerEntry],
    hidden: &'a [servers::ServerEntry],
    server_name: Option<&str>,
    address: &str,
) -> Option<&'a servers::ServerEntry> {
    let matches = |entry: &servers::ServerEntry| {
        entry.ip == address && server_name.is_none_or(|name| entry.name == name)
    };
    shown
        .iter()
        .find(|e| matches(e))
        .or_else(|| hidden.iter().find(|e| matches(e)))
}

/// `joined_entry`, mutably.
fn joined_entry_mut<'a>(
    shown: &'a mut [servers::ServerEntry],
    hidden: &'a mut [servers::ServerEntry],
    server_name: Option<&str>,
    address: &str,
) -> Option<&'a mut servers::ServerEntry> {
    let matches = |entry: &servers::ServerEntry| {
        entry.ip == address && server_name.is_none_or(|name| entry.name == name)
    };
    match shown.iter_mut().find(|e| matches(e)) {
        Some(entry) => Some(entry),
        None => hidden.iter_mut().find(|e| matches(e)),
    }
}

/// `ServerList.saveSingleServer`, for the texture setting alone: only the
/// joined row's entry takes it. Whether one was found to take it.
fn save_pack_setting(
    shown: &mut [servers::ServerEntry],
    hidden: &mut [servers::ServerEntry],
    server_name: Option<&str>,
    address: &str,
    setting: Option<bool>,
) -> bool {
    match joined_entry_mut(shown, hidden, server_name, address) {
        Some(entry) => {
            entry.accept_textures = setting;
            true
        }
        None => false,
    }
}

/// Load `servers_file`, optionally update the joined row's `accept_textures`
/// policy, and save the server list back out (`ServerList.saveSingleServer`).
/// Passing `setting = None` preserves the existing policy while still running
/// the save round-trip (as vanilla does when declining a required pack).
fn save_server_pack_setting(
    servers_file: &Path,
    server_name: Option<&str>,
    address: &str,
    setting: Option<bool>,
) {
    let _guard = servers::lock();
    let result = servers::ServerList::load_for_update(servers_file).and_then(|mut list| {
        if let Some(accept) = setting {
            save_pack_setting(
                &mut list.shown,
                &mut list.hidden,
                server_name,
                address,
                Some(accept),
            );
        }
        list.save()
    });
    if let Err(e) = result {
        log::warn!("Horizon: could not save {}: {e}", servers_file.display());
    }
}

/// `WorldOpenFlows.WORLD_PACK_ID`: the id of a world's own resource pack.
const WORLD_PACK_ID: u128 = 0x640a6a92_b6cb_48a0_b391_831586500359;

impl Game<'_> {
    /// `WorldOpenFlows.loadBundledResourcePack`: a world's own
    /// `resourcepacks/resources.zip` is pushed as a local pack before the world
    /// connects, after `configureForLocalWorld` so the pack is accepted at once.
    pub(super) fn server_packs_world_pack(&mut self, folder: &str) {
        let path = saves()
            .join(folder)
            .join("resourcepacks")
            .join("resources.zip");
        if path.is_file() {
            self.server_packs.packs.local_world();
            self.server_packs.packs.push_local(WORLD_PACK_ID, path);
        }
    }
    /// `ConnectScreen`: the server's setting decides what its packs do
    /// (`configureForServerControl`); single player's own server takes them
    /// all, quietly (`configureForLocalWorld`).
    pub(super) fn server_packs_connect(
        &mut self,
        address: Option<&str>,
        server_name: Option<&str>,
        user: (String, u128),
    ) {
        self.server_packs_connect_for(address, server_name, user, false);
    }
    /// `server_packs_connect` for a connection that carries a transfer's cookies: the
    /// packs of the connection it replaces stay mounted.
    pub(super) fn server_packs_connect_for(
        &mut self,
        address: Option<&str>,
        server_name: Option<&str>,
        user: (String, u128),
        transferring: bool,
    ) {
        let state = &mut self.server_packs;
        if !state.begin_connection(user, transferring) {
            return;
        }
        let Some(address) = address else {
            state.address = None;
            state.server_name = None;
            state.packs.local_world();
            return;
        };
        let file = multiplayer::servers_file(&saves());
        // ServerList.get: the shown entries, then the hidden ones, by the
        // joined row's name and address together.
        let (shown, hidden) = servers::load_all(&file);
        let entry = joined_entry(&shown, &hidden, server_name, address);
        let setting = entry.and_then(|e| e.accept_textures);
        state.address = entry.as_ref().map(|e| e.ip.clone());
        // The joined row's name beside its address, so the answer is saved
        // to that row alone. Kept `None` when the join named no row, even
        // though an entry matched by address: answering then falls back to
        // the first entry with that address (a direct join's hidden one).
        state.server_name = entry.and_then(|_| server_name.map(str::to_owned));
        state.packs.connect(Prompt::for_server(setting));
        // GetServerDetailsTask.scheduleResourcePackDownload: the Realm's own pack, which the
        // player agreed to before connecting (`allowServerPacks`, then `pushPack`).
        if let Some(pack) = horizon_client::realms::take_pending_pack(address) {
            state.packs.allow();
            state.packs.push(pack.id, &pack.url, parse_sha1(&pack.hash));
        }
    }
    /// `Minecraft.clearDownloadedResourcePacks`: every server pack goes at once.
    pub(super) fn server_packs_disconnect(&mut self) {
        self.server_packs_disconnect_for(false);
    }
    /// `server_packs_disconnect`, or for a protocol transfer (`transferring`) the packs stay.
    pub(super) fn server_packs_disconnect_for(&mut self, transferring: bool) {
        if self.server_packs.end_connection(transferring) {
            self.tick_server_packs();
        }
    }

    /// `handleResourcePackPush`.
    pub(super) fn handle_pack_push(&mut self, p: ResourcePackPush) {
        if !valid_url(&p.url) {
            self.send_pack_status(p.id, action::INVALID_URL);
            return;
        }
        match self.mod_pack_choice(&p) {
            Some(ServerPackChoice::Skip)
                if !p.required
                    && !self
                        .server_packs
                        .prompt
                        .as_ref()
                        .is_some_and(|open| open.requests.iter().any(|(id, _, _)| *id == p.id))
                    && !self.server_packs.packs.holds(
                        p.id,
                        &p.url,
                        parse_sha1(&p.hash).as_deref(),
                    ) =>
            {
                self.server_packs.packs.decline(p.id);
                // Said at once, as for a refused URL.
                for (id, status) in self.server_packs.packs.take_replies() {
                    self.send_pack_status(id, status);
                }
                return;
            }
            choice => self
                .server_packs
                .packs
                .set_without_shaders(p.id, choice == Some(ServerPackChoice::WithoutShaders)),
        }
        let prompt = self.server_packs.packs.prompt();
        if prompt != Prompt::Pending && (!p.required || prompt != Prompt::Declined) {
            self.server_packs
                .packs
                .push(p.id, &p.url, parse_sha1(&p.hash));
            return;
        }
        // addOrUpdatePackPrompt: one prompt for every pack pushed before it is answered.
        let text = p.prompt.as_ref().map(|t| comp_text(&tag_to_json(t)));
        // A new prompt opens as a screen (a mod may keep it shut, and then
        // nothing answers the pack); an open one only takes the pack.
        if self.server_packs.prompt.is_none()
            && !self.open_screen_overlay("server_pack_prompt", |game| {
                game.server_packs.prompt = Some(PackPrompt {
                    requests: Vec::new(),
                    required: p.required,
                    prompt: None,
                });
            })
        {
            return;
        }
        let state = &mut self.server_packs;
        let open = state.prompt.get_or_insert(PackPrompt {
            requests: Vec::new(),
            required: p.required,
            prompt: None,
        });
        open.requests.push((p.id, p.url, p.hash));
        open.required = p.required;
        open.prompt = text;
        // Gui.setScreen: KeyMapping.releaseAll, so no walking behind the prompt.
        self.keys.clear();
        self.capture(false);
    }
    /// `server_resource_pack_push`: what a mod does with this push, if it does not
    /// leave it to the game.
    fn mod_pack_choice(&mut self, p: &ResourcePackPush) -> Option<ServerPackChoice> {
        if !mod_api::__private::listened(mod_api::HookId::ServerResourcePackPush) {
            return None;
        }
        let prompt = p
            .prompt
            .as_ref()
            .map(|t| comp_text(&tag_to_json(t)).plain());
        let mut choice = None;
        self.native_server_resource_pack_push(
            p.id,
            &p.url,
            &p.hash,
            p.required,
            prompt.as_deref(),
            &mut choice,
        );
        choice
    }
    /// `handleResourcePackPop`: one pack, or all of them.
    pub(super) fn handle_pack_pop(&mut self, id: Option<u128>) {
        if mod_api::__private::listened(mod_api::HookId::ServerResourcePackPop) {
            let mut keep = false;
            self.native_server_resource_pack_pop(id, &mut keep);
            if keep {
                return;
            }
        }
        match id {
            Some(id) => self.server_packs.packs.pop(id),
            None => self.server_packs.packs.pop_all(),
        }
    }
    fn send_pack_status(&self, id: u128, status: i32) {
        if let Some(r) = &self.remote {
            r.session.send_pack_status(id, status);
        }
    }

    /// Splitscreen: this player's answer for the server's packs, once it gave one (or its
    /// server list entry did).
    pub(super) fn pack_answer(&self) -> Option<bool> {
        match self.server_packs.packs.prompt() {
            Prompt::Allowed => Some(true),
            Prompt::Declined => Some(false),
            Prompt::Pending => None,
        }
    }
    /// Splitscreen: this player is asked about a server's packs right now.
    pub(super) fn pack_prompt_open(&self) -> bool {
        self.server_packs.prompt.is_some()
    }
    /// The prompt's answer (`PackConfirmScreen`'s callback): the server's
    /// setting follows it, declining a required pack disconnects, and every
    /// pack it asked about is pushed.
    pub(super) fn answer_pack_prompt(&mut self, yes: bool) -> Result<()> {
        if self.server_packs.prompt.is_none() {
            return Ok(());
        }
        let file = multiplayer::servers_file(&saves());
        let disconnect_reason = self.server_packs.answer_prompt(yes, &file);
        if let Some(reason) = disconnect_reason {
            return self.leave_server(Some(reason));
        }
        if self.player.is_some() && self.screen == super::Screen::Playing {
            self.capture(true);
        }
        Ok(())
    }

    /// Runs what the packs need (`createUpdateScheduler`): the downloads
    /// that finished, the ones to start, a resource reload when the active
    /// packs change, and the statuses for the server.
    pub(super) fn tick_server_packs(&mut self) {
        let mut notifiers = std::mem::take(&mut self.server_packs.notifiers);
        notifiers.retain_mut(|n| n.poll(|toast| self.add_system_toast(toast)));
        self.server_packs.notifiers = notifiers;
        self.drive_mod_browser();
        // A reload waits for the world's resources (`reload_packs`).
        if self.rest_loader.is_some() {
            return;
        }
        self.drive_pack_reload();
        self.drive_pack_browser();
        // One reload at a time: the player's own waits under its overlay
        // before the server's packs can ask for theirs (`ServerPacks` keeps
        // its own reload from overlapping).
        let selection_reloading = self
            .pack_reload
            .as_ref()
            .is_some_and(|r| r.kind() == ReloadKind::Selection);
        let finished = self
            .server_packs
            .queue
            .as_ref()
            .map(download::Queue::finished)
            .unwrap_or_default();
        for batch in finished {
            self.server_packs.packs.downloaded(batch);
        }
        while !selection_reloading && self.server_packs.packs.wants_tick() {
            let tick = self.server_packs.packs.tick();
            if !tick.download.is_empty() {
                self.start_pack_downloads(tick.download);
            }
            if tick.keep {
                self.server_packs.active = std::mem::take(&mut self.server_packs.loaded);
                self.give_up_pack_reload();
            }
            if let Some(load) = tick.reload {
                self.start_pack_reload(&load);
            }
        }
        for (id, status) in self.server_packs.packs.take_replies() {
            self.send_pack_status(id, status);
        }
    }
    fn start_pack_downloads(&mut self, requests: Vec<horizon_client::server_packs::Request>) {
        let state = &mut self.server_packs;
        if state.queue.is_none() {
            let dir = std::env::current_dir()
                .unwrap_or_default()
                .join("downloads");
            match download::Queue::open(dir) {
                Ok(queue) => state.queue = Some(queue),
                Err(e) => {
                    log::error!("Horizon: failed to open the download queue: {e}");
                    // Every request failed, as the notifier would hear it.
                    let (progress, events) = std::sync::mpsc::channel();
                    for _ in &requests {
                        let _ = progress.send(download::Progress::RequestStart);
                        let _ = progress.send(download::Progress::RequestFinished(false));
                    }
                    state
                        .notifiers
                        .push(PackNotifier::new(events, requests.len()));
                    let failed = requests.iter().map(|r| r.id).collect();
                    state.packs.downloaded(horizon_client::server_packs::Batch {
                        downloaded: Vec::new(),
                        failed,
                    });
                    return;
                }
            }
        }
        let headers = download::headers(&state.user.0, state.user.1);
        let (progress, events) = std::sync::mpsc::channel();
        state
            .notifiers
            .push(PackNotifier::new(events, requests.len()));
        if let Some(queue) = &state.queue {
            queue.download(requests, headers, progress);
        }
    }
    /// `DownloadedPackSource.startReload`: the packs on top of the player's
    /// own, staged on a worker (`Minecraft.reloadResourcePacks` under a
    /// `LoadingOverlay`); `drive_pack_reload` applies it. A pack with no
    /// readable `pack.mcmeta` fails the reload at once, as `onFailure`.
    fn start_pack_reload(&mut self, load: &[(u128, PathBuf)]) {
        let server: Option<Vec<_>> = load
            .iter()
            .map(|(id, path)| {
                let pack = packs::server_pack(*id, path)?;
                if self.server_packs.packs.loads_without_shaders(*id, path) {
                    // A pack that can't be listed fails the reload, like an unreadable one.
                    packs::without_shaders(pack).ok()
                } else {
                    Some(pack)
                }
            })
            .collect();
        let Some(server) = server else {
            log::warn!("Horizon: invalid pack metadata in a server pack, ignoring all");
            self.finish_pack_reload(false);
            return;
        };
        self.server_packs.loaded = std::mem::replace(&mut self.server_packs.active, server);
        if let Err(e) = self.spawn_pack_reload(ReloadKind::Server) {
            log::error!("Horizon: could not start the pack reload worker: {e}");
            self.finish_pack_reload(false);
        }
    }
    /// `ServerPacks::reloaded` and the recovery reload it can ask for.
    pub(super) fn finish_pack_reload(&mut self, ok: bool) {
        if let Some(recovery) = self.server_packs.packs.reloaded(ok) {
            self.start_pack_reload(&recovery);
        }
    }

    pub(super) fn draw_pack_prompt(&self, batch: &mut HudBatch) {
        let Some(prompt) = &self.server_packs.prompt else {
            return;
        };
        horizon_client::widgets::cover_frame();
        let atlas = &self.gui.atlas;
        let (w, h) = (batch.width, batch.height);
        if self.player.is_none() {
            // In place of the connecting screen, on its background.
            batch.fill(
                atlas,
                0.0,
                0.0,
                w,
                h,
                horizon_client::hud::rgba(20, 20, 20, 255),
            );
        }
        ui::menu_background(batch, atlas, 0.0, 0.0, w, h, self.player.is_some());
        let (title, message, [yes, no]) = prompt.texts();
        // PackConfirmScreen is a ConfirmScreen.
        horizon_client::widgets::begin_screen(|| {
            super::screen_info::confirm("pack_prompt", &title.plain(), &message.plain())
        });
        let mut layout = prompt.layout(atlas, (w, h));
        layout.declare_no();
        layout.draw(batch, atlas, self.cursor.pixel(), [&yes, &no]);
    }
    /// `IntegratedServer.reportChunkLoadFailure` and the like: what the server
    /// thread reported since the last frame, each in `SystemToast.addOrUpdate`
    /// (a toast still shown is reset, else a new one).
    fn add_chunk_io_toasts(&mut self) {
        // The reports are the process's and the server is P1's: a splitscreen player that draws
        // first leaves them for P1.
        if self.options.split_guest {
            return;
        }
        let pending = horizon_client::chunk_io::take();
        let toasts = [
            pending
                .low_disk_space
                .then(horizon_client::chunk_io::low_disk_space_toast),
            pending
                .load_failure
                .map(|(x, z)| horizon_client::chunk_io::load_failure_toast(x, z)),
            pending
                .save_failure
                .map(|(x, z)| horizon_client::chunk_io::save_failure_toast(x, z)),
            pending
                .storage_failure
                .then(horizon_client::chunk_io::storage_failure_toast),
        ];
        for (index, new) in toasts.into_iter().enumerate() {
            let Some(new) = new else { continue };
            if let Some(shown) = &mut self.server_packs.chunk_io[index] {
                shown.reset_from(new);
            } else {
                self.server_packs.chunk_io[index] = self.add_system_toast(new);
            }
        }
    }

    /// The download notifiers' toasts, each in a free 32-pixel slot of the
    /// `ToastManager` (`hidden`, F1, keeps them timing out undrawn).
    pub(super) fn draw_pack_toasts(&mut self, batch: &mut HudBatch, hidden: bool) {
        let multiplier = f64::from(self.settings.notification_display_time);
        self.add_chunk_io_toasts();
        self.add_insecure_chat_toast();
        let mut used = self.toast_slots_used();
        let packs = &mut self.server_packs;
        for slot_toast in packs
            .notifiers
            .iter_mut()
            .map(|n| &mut n.toast)
            .chain(std::iter::once(&mut packs.load_fail))
            .chain(packs.chunk_io.iter_mut())
            .chain(std::iter::once(&mut self.insecure_chat.toast))
        {
            let Some(toast) = slot_toast else {
                continue;
            };
            if toast.slot.is_none() {
                let Some(slot) = (0..Self::TOAST_SLOTS).find(|s| used & (1 << s) == 0) else {
                    continue;
                };
                used |= 1 << slot;
                toast.slot = Some(slot);
            }
            let (sound, finished) = toast.update(multiplier);
            if let Some(show) = sound {
                let event = if show { "ui.toast.in" } else { "ui.toast.out" };
                self.audio
                    .play(&format!("minecraft:{event}"), None, 1.0, 1.0);
            }
            if finished {
                *slot_toast = None;
                continue;
            }
            if let (false, Some(slot)) = (hidden, toast.slot) {
                toast.draw(&self.gui.atlas, batch, 32.0 * slot as f32);
            }
        }
        self.draw_split_hud(batch, hidden);
    }
    /// A left click on the prompt: its answer when it hit a button.
    pub(super) fn pack_prompt_click(&mut self) -> Result<()> {
        let Some(prompt) = &self.server_packs.prompt else {
            return Ok(());
        };
        let answer = prompt
            .layout(&self.gui.atlas, self.gui_size())
            .answer_at(self.cursor.input());
        match answer {
            Some(yes) => {
                self.audio.play_button_click();
                self.answer_pack_prompt(yes)
            }
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use download::Progress::*;

    #[test]
    fn transfers_keep_the_five_pack_stack_until_pop_or_real_disconnect() {
        let mut state = ServerPackState {
            address: Some("hub.example".into()),
            ..Default::default()
        };
        let user = ("player".to_owned(), 42);
        assert!(state.begin_connection(user.clone(), false));
        state.packs.connect(Prompt::Allowed);
        let files: Vec<_> = (1..=5)
            .map(|id| (id, PathBuf::from(format!("pack-{id}.zip"))))
            .collect();
        for (id, path) in &files {
            state.packs.push_local(*id, path.clone());
        }
        assert_eq!(state.packs.tick().reload, Some(files.clone()));
        assert_eq!(state.packs.reloaded(true), None);
        assert_eq!(state.packs.tick().reload, None);
        state.packs.take_replies();

        // Hub -> match -> hub, with no push from either destination.
        for _ in 0..2 {
            assert!(!state.end_connection(true));
            assert!(!state.begin_connection(user.clone(), true));
            assert_eq!(state.address.as_deref(), Some("hub.example"));
            assert_eq!(state.user, user);
            assert_eq!(state.packs.prompt(), Prompt::Allowed);
            let tick = state.packs.tick();
            assert_eq!(tick.reload, None);
            assert!(tick.download.is_empty());
            assert!(state.packs.take_replies().is_empty());
        }
        // The destination still owns the original UUIDs and may pop one.
        state.packs.pop(3);
        let remaining: Vec<_> = files.into_iter().filter(|(id, _)| *id != 3).collect();
        assert_eq!(state.packs.tick().reload, Some(remaining));
        state.packs.reloaded(true);
        state.packs.tick();
        assert!(state.end_connection(false));
        assert_eq!(state.packs.tick().reload, Some(vec![]));
        state.packs.reloaded(true);
        state.packs.tick();
        assert_eq!(state.packs.prompt(), Prompt::Pending);
        assert!(state.packs.take_replies().is_empty());
    }

    #[test]
    fn a_transfer_keeps_downloads_and_reload_callbacks_in_flight() {
        let mut state = ServerPackState::default();
        state.packs.connect(Prompt::Allowed);
        state.packs.push(1, "https://example.com/pack.zip", None);
        assert_eq!(state.packs.tick().download.len(), 1);
        state.packs.take_replies();
        assert!(!state.end_connection(true));
        assert!(!state.begin_connection(("player".into(), 42), true));
        state.packs.downloaded(horizon_client::server_packs::Batch {
            downloaded: vec![(1, PathBuf::from("pack.zip"))],
            failed: vec![],
        });
        assert_eq!(
            state.packs.tick().reload,
            Some(vec![(1, PathBuf::from("pack.zip"))])
        );
        // A second transfer while that reload is running must keep its callback.
        assert!(!state.end_connection(true));
        assert!(!state.begin_connection(("player".into(), 42), true));
        assert_eq!(state.packs.reloaded(true), None);
        assert_eq!(state.packs.tick().reload, None);
        assert_eq!(
            state.packs.take_replies(),
            [(1, action::DOWNLOADED), (1, action::SUCCESSFULLY_LOADED)]
        );
        // Cancel/failure of a transferred connection follows ordinary cleanup.
        assert!(state.end_connection(false));
        assert_eq!(state.packs.tick().reload, Some(vec![]));
    }

    #[test]
    fn transfer_keeps_pending_consent_but_an_ordinary_disconnect_clears_it() {
        let mut state = ServerPackState {
            prompt: Some(PackPrompt {
                requests: vec![(9, "https://example.com/pack.zip".into(), String::new())],
                required: true,
                prompt: None,
            }),
            ..Default::default()
        };
        state.notifiers.push(notifier(1, &[RequestStart]));
        assert!(!state.end_connection(true));
        assert!(!state.begin_connection(("player".into(), 42), true));
        assert_eq!(state.prompt.as_ref().unwrap().requests[0].0, 9);
        assert_eq!(state.notifiers.len(), 1);
        assert!(state.end_connection(false));
        assert!(state.prompt.is_none());
        assert!(state.notifiers.is_empty());
        assert!(state.begin_connection(("other".into(), 43), false));
        assert_eq!(state.user, ("other".into(), 43));
    }

    #[test]
    fn a_failed_transfer_join_cleans_up_preserved_packs() {
        let mut state = ServerPackState {
            address: Some("lobby.example".into()),
            ..Default::default()
        };
        let user = ("player".to_owned(), 42);
        assert!(state.begin_connection(user.clone(), false));
        state.packs.connect(Prompt::Allowed);
        state.packs.push_local(1, PathBuf::from("pack-1.zip"));
        assert_eq!(
            state.packs.tick().reload,
            Some(vec![(1, PathBuf::from("pack-1.zip"))])
        );
        assert_eq!(state.packs.reloaded(true), None);
        state.packs.tick();

        // Destination server transfer initiated: leaving lobby preserves packs.
        assert!(!state.end_connection(true));

        // Destination server join fails (e.g. connection timeout or refused):
        // connect_server_with_options_body calls server_packs_disconnect().
        // Preserved packs must be cleared and an unload reload scheduled.
        assert!(state.end_connection(false));
        assert_eq!(state.packs.tick().reload, Some(vec![]));
        state.packs.reloaded(true);
        assert_eq!(state.packs.tick().reload, None);
        assert_eq!(state.packs.prompt(), Prompt::Pending);
    }

    #[test]
    fn answering_a_prompt_saves_only_to_the_joined_row() {
        // Two saved rows sharing one address, plus a duplicate of the joined
        // row: joining the second by name starts from its own setting, and
        // answering changes only it (the first duplicate match).
        let entry = |name: &str, accept_textures| {
            let mut entry = servers::ServerEntry::new(name, "hub.example:25565");
            entry.accept_textures = accept_textures;
            entry
        };
        let (mut shown, mut hidden) = (
            vec![
                entry("First", Some(false)),
                entry("Second", None),
                entry("Second", Some(false)),
            ],
            Vec::new(),
        );
        assert_eq!(
            joined_entry(&shown, &hidden, Some("Second"), "hub.example:25565")
                .unwrap()
                .accept_textures,
            None
        );
        assert!(save_pack_setting(
            &mut shown,
            &mut hidden,
            Some("Second"),
            "hub.example:25565",
            Some(true),
        ));
        assert_eq!(shown[0].accept_textures, Some(false));
        assert_eq!(shown[1].accept_textures, Some(true));
        assert_eq!(shown[2].accept_textures, Some(false));
    }

    #[test]
    fn server_list_corruption_survives_pack_answers() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("servers.dat");
        std::fs::write(&file, b"not nbt").unwrap();
        for setting in [None, Some(true), Some(false)] {
            save_server_pack_setting(&file, None, "example.org", setting);
            assert_eq!(std::fs::read(&file).unwrap(), b"not nbt");
        }
    }

    #[test]
    fn declining_a_required_pack_saves_without_changing_policy_and_skips_wire_replies() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("servers.dat");
        let mut joined = servers::ServerEntry::new("Required", "req.example:25565");
        joined.accept_textures = None;
        let mut other = servers::ServerEntry::new("Other", "other.example:25565");
        other.accept_textures = Some(true);
        let mut hidden_entry = servers::ServerEntry::new("Hidden", "hidden.example:25565");
        hidden_entry.accept_textures = Some(false);
        servers::save_all(&file, &[joined, other], &[hidden_entry]).unwrap();

        let mut state = ServerPackState {
            address: Some("req.example:25565".into()),
            server_name: Some("Required".into()),
            prompt: Some(PackPrompt {
                requests: vec![
                    (11, "https://example.com/req-a.zip".into(), String::new()),
                    (12, "https://example.com/req-b.zip".into(), String::new()),
                ],
                required: true,
                prompt: None,
            }),
            ..Default::default()
        };
        state.packs.connect(Prompt::Pending);

        let reason = state
            .answer_prompt(false, &file)
            .expect("declining a required pack must disconnect");
        assert_eq!(
            reason.component()["translate"],
            "multiplayer.requiredTexturePrompt.disconnect"
        );
        assert!(state.prompt.is_none());
        assert_eq!(state.packs.prompt(), Prompt::Declined);
        assert!(
            state.packs.take_replies().is_empty(),
            "required-pack decline disconnects without queueing per-pack wire replies"
        );

        let (shown, hidden) = servers::load_all(&file);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].name, "Required");
        assert_eq!(shown[0].accept_textures, None);
        assert_eq!(shown[1].name, "Other");
        assert_eq!(shown[1].accept_textures, Some(true));
        assert_eq!(hidden.len(), 1);
        assert_eq!(hidden[0].name, "Hidden");
        assert_eq!(hidden[0].accept_textures, Some(false));
    }

    #[test]
    fn declining_an_optional_pack_stores_refusal_and_queues_declined_replies() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("servers.dat");
        let mut joined = servers::ServerEntry::new("Optional", "opt.example:25565");
        joined.accept_textures = None;
        let mut other = servers::ServerEntry::new("Other", "other.example:25565");
        other.accept_textures = Some(true);
        servers::save_all(&file, &[joined, other], &[]).unwrap();

        let mut state = ServerPackState {
            address: Some("opt.example:25565".into()),
            server_name: Some("Optional".into()),
            prompt: Some(PackPrompt {
                requests: vec![
                    (21, "https://example.com/opt-a.zip".into(), String::new()),
                    (22, "https://example.com/opt-b.zip".into(), String::new()),
                ],
                required: false,
                prompt: None,
            }),
            ..Default::default()
        };
        state.packs.connect(Prompt::Pending);

        assert!(state.answer_prompt(false, &file).is_none());
        assert!(state.prompt.is_none());
        assert_eq!(state.packs.prompt(), Prompt::Declined);
        assert_eq!(
            state.packs.take_replies(),
            vec![(21, action::DECLINED), (22, action::DECLINED)]
        );

        let (shown, hidden) = servers::load_all(&file);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].name, "Optional");
        assert_eq!(shown[0].accept_textures, Some(false));
        assert_eq!(shown[1].name, "Other");
        assert_eq!(shown[1].accept_textures, Some(true));
        assert!(hidden.is_empty());
    }

    fn notifier(total: usize, events: &[download::Progress]) -> PackNotifier {
        let (send, receive) = std::sync::mpsc::channel();
        for event in events {
            send.send(*event).unwrap();
        }
        let mut notifier = PackNotifier::new(receive, total);
        assert!(notifier.poll(Some));
        notifier
    }
    fn texts(n: &PackNotifier) -> (serde_json::Value, Option<serde_json::Value>) {
        let (title, message) = n.text();
        (title.component(), message.map(|m| m.component()))
    }

    #[test]
    fn the_toast_counts_requests_and_shows_progress() {
        let n = notifier(2, &[RequestStart]);
        let (title, message) = texts(&n);
        assert_eq!(title["translate"], "download.pack.title");
        assert_eq!(title["with"], serde_json::json!([1, 2]));
        assert_eq!(message, None);
        let n = notifier(2, &[RequestStart, DownloadStart(Some(400)), Bytes(100)]);
        assert_eq!(
            texts(&n).1.unwrap(),
            serde_json::json!({"translate": "download.pack.progress.percent", "with": [25]})
        );
        let n = notifier(1, &[RequestStart, DownloadStart(None), Bytes(1280)]);
        assert_eq!(
            texts(&n).1.unwrap()["with"],
            serde_json::json!([{"text": "1.3 KB"}])
        );
    }

    #[test]
    fn a_failed_pack_turns_the_toast_into_the_failure_count() {
        let events = [
            RequestStart,
            RequestFinished(false),
            RequestStart,
            DownloadStart(Some(3)),
            Bytes(3),
        ];
        let (send, receive) = std::sync::mpsc::channel();
        for event in events {
            send.send(event).unwrap();
        }
        let mut n = PackNotifier::new(receive, 2);
        assert!(n.poll(Some));
        // Not the last request yet: still downloading.
        assert_eq!(texts(&n).0["translate"], "download.pack.title");
        send.send(RequestFinished(true)).unwrap();
        drop(send);
        assert!(n.poll(Some), "the failure toast stays until it slides out");
        let (title, message) = texts(&n);
        assert_eq!(
            title,
            serde_json::json!({"translate": "download.pack.failed", "with": [1, 2]})
        );
        assert_eq!(message, None);
    }

    #[test]
    fn a_cancelled_download_toast_is_not_retried_on_progress() {
        let (send, receive) = std::sync::mpsc::channel();
        let mut n = PackNotifier::new(receive, 1);
        send.send(RequestStart).unwrap();
        assert!(n.poll(|_| None));
        assert!(n.toast.is_none());
        send.send(DownloadStart(Some(100))).unwrap();
        send.send(Bytes(50)).unwrap();
        assert!(n.poll(|_| panic!("cancelled toast must not be added again")));
        assert!(n.toast.is_none());
        send.send(RequestFinished(true)).unwrap();
        drop(send);
        assert!(!n.poll(|_| panic!("no toast on completion")));
    }

    #[test]
    fn a_finished_batch_without_a_toast_is_dropped() {
        let (send, receive) = std::sync::mpsc::channel::<download::Progress>();
        drop(send);
        assert!(!PackNotifier::new(receive, 1).poll(Some));
    }

    #[test]
    fn sizes_read_as_realms_unit_human_readable() {
        // com.mojang.realmsclient.Unit.humanReadable, run on the 26.3 jar.
        for (bytes, text) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KB"),
            (1280, "1.3 KB"),
            (1535, "1.5 KB"),
            (10_000, "9.8 KB"),
            (1_048_575, "1024.0 KB"),
            (1_048_576, "1.0 MB"),
            (52_428_800, "50.0 MB"),
            (262_144_000, "250.0 MB"),
            (1_073_741_824, "1.0 GB"),
        ] {
            assert_eq!(human_readable(bytes), text, "{bytes}");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn pack_push_honors_session_prompt_and_replaces_open_prompt_from_latest_push() {
        use crate::game::native_entity_refs::tests::with_game;
        use horizon_core::nbt::Tag;
        use horizon_protocol::packets::configuration::ResourcePackPush;

        with_game(|game| {
            // Direct connect: no servers.dat entry (`address == None`).
            game.server_packs_connect_for(
                Some("127.0.0.1:25565"),
                None,
                ("Player".into(), 1),
                false,
            );
            assert!(game.server_packs.address.is_none());

            // Pushing a replacement pack updates `required` and `prompt` from the latest push
            // (matching vanilla's `PackConfirmScreen.update`).
            game.handle_pack_push(ResourcePackPush {
                id: 1,
                url: "https://example.com/a.zip".into(),
                hash: "0".repeat(40),
                required: true,
                prompt: Some(Tag::String("First".into())),
            });
            game.handle_pack_push(ResourcePackPush {
                id: 2,
                url: "https://example.com/b.zip".into(),
                hash: "1".repeat(40),
                required: false,
                prompt: None,
            });
            let open = game.server_packs.prompt.as_ref().unwrap();
            assert!(!open.required);
            assert!(open.prompt.is_none());

            // Accepting once sets session prompt to Allowed; a subsequent push auto-accepts
            // even when `address` is None.
            game.server_packs.prompt = None;
            game.server_packs.packs.allow();
            game.handle_pack_push(ResourcePackPush {
                id: 3,
                url: "https://example.com/c.zip".into(),
                hash: "2".repeat(40),
                required: false,
                prompt: None,
            });
            assert!(game.server_packs.prompt.is_none());
        });
    }
}
