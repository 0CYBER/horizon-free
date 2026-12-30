//! The top bar's Build log and the running build card's live compiler-output pane: the
//! native-mods build's own log (`native_mods::log_path`), read on a background thread when a
//! viewer opens, when Refresh is pressed, or about twice a second while a build is running —
//! never on the drawing path. Before reading, the path is verified to stay inside the build
//! workspace without following links and opened non-blocking as a regular file. Copy log copies
//! the whole file; Open full log and Show in folder point at the file itself, and only a bounded
//! tail of it is shown, with a notice when there is more. Each build attempt starts its own log
//! before its preflight can fail (`native_log_reset`, `native_log_preflight`), so the panel never
//! shows the last attempt as the latest, and an open viewer reads again when a build starts or
//! ends.
use super::*;
use crate::glass_ui::{self as ui, white};
use gpui::{ClipboardItem, ScrollHandle, SharedString};
use horizon_launcher::native_mods;
use horizon_theme::glass::{ink, radius};
use std::io::Read as _;
use std::path::{Component, Path};
use std::time::{Duration, Instant, SystemTime};

/// How much of the log the modal panel shows: its last lines. Copy log still copies all of it.
const SHOWN: usize = LOG_LINES;

/// How many recent lines the inline live pane inside the running build card shows.
const INLINE_LINES: usize = 16;

/// How often an open viewer polls the log while a native build is running (~twice a second).
const LIVE_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// A file's length and modification time: if neither changed, a live poll skips re-reading.
type LogStamp = (u64, Option<SystemTime>);

/// Result of a background read against an optional previous [`LogStamp`].
enum ReadOutcome {
    Unchanged,
    Loaded(Log),
}

/// The complete copyable snapshot and the bounded tail shown in the panel.
pub(super) struct Log {
    /// The whole file as it was read.
    full: String,
    /// How many lines the whole file has.
    lines: usize,
    /// Its last [`SHOWN`] lines, as the panel lays them out without copying per frame.
    preview: Vec<SharedString>,
    /// The file's `(len, mtime)` when this snapshot was read.
    stamp: Option<LogStamp>,
}

/// What the panel shows in place of the log.
pub(super) enum Missing {
    /// Nothing was ever built (or the log was deleted).
    None,
    /// It could not be read, or could not be reset for this attempt.
    Failed(String),
}

pub(super) struct NativeLog {
    /// Whether the panel is open over the window.
    pub(super) open: bool,
    /// Whether the inline live compiler-output pane inside the running build card is expanded.
    pub(super) inline_open: bool,
    /// A read is wanted: a viewer opened, a build attempt began or ended, or the live poll
    /// interval elapsed. `drain` picks it up between frames, so `render` never reads the file.
    pub(super) stale: bool,
    /// Ignore the cached [`LogStamp`] on the next read (set on open, Refresh, or build reset/end).
    pub(super) force: bool,
    /// Whether a log exists at all, for the top bar's Build log button.
    pub(super) available: bool,
    /// A read is under way.
    pub(super) reading: bool,
    /// When the last background read started, throttling live polls while a build runs.
    pub(super) last_poll: Option<Instant>,
    /// The log as it was last read: `None` while the first read of this opening is under way.
    pub(super) loaded: Option<Result<Log, Missing>>,
    /// Why this attempt's log could not be reset, shown in place of the last attempt's file.
    pub(super) reset: Option<String>,
    /// Another build or cleanup held the log when this attempt began: it is theirs to write.
    pub(super) held: bool,
    /// The panel's scroll, kept to land on the newest output.
    pub(super) scroll: ScrollHandle,
    /// The inline live pane's scroll, kept to land on the newest output.
    pub(super) inline_scroll: ScrollHandle,
    /// What the last Copy log did.
    pub(super) note: Option<String>,
}

impl Default for NativeLog {
    fn default() -> Self {
        NativeLog {
            open: false,
            inline_open: false,
            stale: false,
            force: false,
            available: open_safe_log(&backend::build_dir(), &native_mods::log_path()).is_ok(),
            reading: false,
            last_poll: None,
            loaded: None,
            reset: None,
            held: false,
            scroll: ScrollHandle::new(),
            inline_scroll: ScrollHandle::new(),
            note: None,
        }
    }
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x0400 != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    meta.file_type().is_symlink() || reparse
}

/// Opens `path` for reading only if it stays inside `workspace`, traverses no symbolic links or
/// reparse points, and is a regular file (opened non-blocking so a FIFO/named pipe cannot hang
/// the reader thread).
fn open_safe_log(workspace: &Path, path: &Path) -> Result<std::fs::File, Missing> {
    let rel = path
        .strip_prefix(workspace)
        .map_err(|_| Missing::Failed(tr("Build log path is outside the build folder.").into()))?;
    let mut components = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => components.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Missing::Failed(
                    tr("Build log path is outside the build folder.").into(),
                ));
            }
        }
    }
    if components.is_empty() {
        return Err(Missing::Failed(
            tr("Build log is not a regular file.").into(),
        ));
    }

    let canon_workspace = match std::fs::canonicalize(workspace) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Missing::None),
        Err(e) => return Err(Missing::Failed(e.to_string())),
    };

    // Walk every component inside `workspace` with `symlink_metadata` so symlinks, junctions,
    // and non-regular files are rejected before opening.
    let mut current = workspace.to_path_buf();
    let last_idx = components.len() - 1;
    for (idx, part) in components.iter().enumerate() {
        current.push(part);
        let meta = match std::fs::symlink_metadata(&current) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Missing::None),
            Err(e) => return Err(Missing::Failed(e.to_string())),
        };
        if is_link(&meta) {
            return Err(Missing::Failed(
                tr("Refused to read build log through a link.").into(),
            ));
        }
        if idx < last_idx {
            if !meta.is_dir() {
                return Err(Missing::Failed(
                    tr("Build log is not a regular file.").into(),
                ));
            }
        } else if !meta.is_file() {
            return Err(Missing::Failed(
                tr("Build log is not a regular file.").into(),
            ));
        }
    }

    // Confirm the canonical parent directory stays inside the canonical workspace.
    if let Some(parent) = path.parent() {
        let canon_parent = match std::fs::canonicalize(parent) {
            Ok(p) => p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Missing::None),
            Err(e) => return Err(Missing::Failed(e.to_string())),
        };
        if !canon_parent.starts_with(&canon_workspace) {
            return Err(Missing::Failed(
                tr("Build log path is outside the build folder.").into(),
            ));
        }
    }

    open_regular_nonblocking(path)
}

#[cfg(unix)]
fn open_regular_nonblocking(path: &Path) -> Result<std::fs::File, Missing> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Missing::None),
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            return Err(Missing::Failed(
                tr("Refused to read build log through a link.").into(),
            ));
        }
        Err(e) => return Err(Missing::Failed(e.to_string())),
    };
    let meta = file
        .metadata()
        .map_err(|e| Missing::Failed(e.to_string()))?;
    if !meta.is_file() {
        return Err(Missing::Failed(
            tr("Build log is not a regular file.").into(),
        ));
    }
    Ok(file)
}

#[cfg(windows)]
fn open_regular_nonblocking(path: &Path) -> Result<std::fs::File, Missing> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Missing::None),
        Err(e) => return Err(Missing::Failed(e.to_string())),
    };
    let meta = file
        .metadata()
        .map_err(|e| Missing::Failed(e.to_string()))?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Missing::Failed(
            tr("Refused to read build log through a link.").into(),
        ));
    }
    if !meta.is_file() {
        return Err(Missing::Failed(
            tr("Build log is not a regular file.").into(),
        ));
    }
    let file_type =
        unsafe { windows_sys::Win32::Storage::FileSystem::GetFileType(file.as_raw_handle() as _) };
    if file_type != windows_sys::Win32::Storage::FileSystem::FILE_TYPE_DISK {
        return Err(Missing::Failed(
            tr("Build log is not a regular file.").into(),
        ));
    }
    Ok(file)
}

impl Log {
    fn read_in(
        workspace: &Path,
        path: &Path,
        known: Option<LogStamp>,
    ) -> Result<ReadOutcome, Missing> {
        let mut file = open_safe_log(workspace, path)?;
        let meta = file
            .metadata()
            .map_err(|e| Missing::Failed(e.to_string()))?;
        let stamp = (meta.len(), meta.modified().ok());
        if known == Some(stamp) {
            return Ok(ReadOutcome::Unchanged);
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|e| Missing::Failed(e.to_string()))?;
        let full = String::from_utf8_lossy(&bytes).into_owned();
        let lines = full.lines().count();
        let preview = full
            .lines()
            .skip(lines.saturating_sub(SHOWN))
            .map(SharedString::from)
            .collect();
        Ok(ReadOutcome::Loaded(Log {
            full,
            lines,
            preview,
            stamp: Some(stamp),
        }))
    }
}

impl NativeLog {
    fn viewing(&self, building: bool) -> bool {
        self.open || (self.inline_open && building)
    }

    fn begin_read(&mut self, building: bool, now: Instant) -> Option<Option<LogStamp>> {
        if !self.viewing(building) || self.reading {
            return None;
        }
        if !self.stale {
            if !building {
                return None;
            }
            if self
                .last_poll
                .is_some_and(|at| now.saturating_duration_since(at) < LIVE_POLL_INTERVAL)
            {
                return None;
            }
        }
        self.stale = false;
        self.reading = true;
        self.last_poll = Some(now);
        let force = std::mem::take(&mut self.force);
        if force {
            self.note = None;
        }
        let known = if force {
            None
        } else {
            self.loaded
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .and_then(|log| log.stamp)
        };
        Some(known)
    }

    fn finish_read(&mut self, result: Result<ReadOutcome, Missing>) -> bool {
        self.reading = false;
        // A refresh or new attempt queued during this read supersedes its result.
        if self.stale {
            return false;
        }
        match result {
            Ok(ReadOutcome::Unchanged) => false,
            Ok(ReadOutcome::Loaded(log)) => {
                self.loaded = Some(Ok(log));
                true
            }
            Err(missing) => {
                self.loaded = Some(Err(missing));
                true
            }
        }
    }
}

impl Launcher {
    /// The top bar's Build log opens the panel; its button shows only while a log exists.
    pub(super) fn native_log_open(&mut self) {
        self.native_log.open = true;
        self.native_log.note = None;
        self.native_log.stale = true;
        self.native_log.force = true;
    }

    /// Toggles the inline live compiler-output pane inside the running build card.
    pub(super) fn native_log_toggle_inline(&mut self) {
        self.native_log.inline_open = !self.native_log.inline_open;
        if self.native_log.inline_open {
            self.native_log.stale = true;
            self.native_log.force = true;
        }
    }

    /// Marks the build log stale for a forced refresh (for example when a build ends).
    pub(super) fn native_log_mark_stale(&mut self) {
        self.native_log.stale = true;
        self.native_log.force = true;
    }

    /// Escape closes the panel. Whether it was open.
    pub(super) fn native_log_escape(&mut self) -> bool {
        self.native_log.note = None;
        std::mem::take(&mut self.native_log.open)
    }

    /// Begins a build attempt's own log, before anything of it can fail: the last attempt's
    /// file is emptied, or the reason it could not be is shown in its place. An open panel
    /// reads again rather than keep showing the last attempt as the latest.
    pub(super) fn native_log_reset(&mut self) {
        // A build or cleanup already running keeps its log; this attempt waits for it.
        let begun = native_mods::begin_log();
        self.native_log.held = begun == Ok(false);
        self.native_log.reset = begun.err();
        self.native_log.available = true;
        self.native_log.loaded = None;
        self.native_log.note = None;
        self.native_log.stale = true;
        self.native_log.force = true;
        self.native_log.last_poll = None;
    }

    /// Records a failure from before the build itself started (no Horizon to build on, no mods
    /// to build), where the build's own output would have gone.
    pub(super) fn native_log_preflight(&mut self, error: &str) {
        if self.native_log.reset.is_none() && !self.native_log.held {
            self.native_log.reset = native_mods::append_log(error).err();
        }
        self.native_log.stale = true;
        self.native_log.force = true;
    }

    /// Reads the log again on a background thread, for an open modal panel or inline live pane:
    /// the newest output lands in view. A read already under way is not restarted; the next
    /// `drain` picks this up.
    pub(super) fn native_log_read(&mut self, cx: &mut Context<Self>) -> bool {
        let building = self.native_step.is_some();
        let Some(known) = self.native_log.begin_read(building, Instant::now()) else {
            return false;
        };
        let initial = self.native_log.loaded.is_none();
        let reset = self.native_log.reset.clone();
        let task = cx.background_executor().spawn(async move {
            if let Some(e) = reset {
                // This attempt never got a fresh log: its own error replaces the file.
                return Err(Missing::Failed(e));
            }
            // Both resolve the data folder on disk, so they stay off the UI thread.
            Log::read_in(&backend::build_dir(), &native_mods::log_path(), known)
        });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.native_log.finish_read(done) {
                    this.native_log.scroll.scroll_to_bottom();
                    this.native_log.inline_scroll.scroll_to_bottom();
                    cx.notify();
                }
            });
        })
        .detach();
        initial
    }

    /// Inline live compiler-output tail rendered inside the running build card when toggled open.
    /// Reads only the cached background snapshot — never touches the filesystem during draw.
    pub(super) fn native_log_inline_pane(&self) -> Option<Stateful<Div>> {
        if !self.native_log.inline_open {
            return None;
        }
        let t = self.theme;
        let content = match &self.native_log.loaded {
            Some(Ok(log)) if !log.preview.is_empty() => {
                let start = log.preview.len().saturating_sub(INLINE_LINES);
                div().flex().flex_col().gap(px(2.)).children(
                    log.preview[start..]
                        .iter()
                        .map(|line| div().text_color(t.ink_soft).child(line.clone())),
                )
            }
            Some(Err(Missing::Failed(e))) => div().text_color(ui::danger()).child(trf(
                "Could not read the build log: {error}",
                &[("error", e.as_str())],
            )),
            None | Some(Ok(_)) | Some(Err(Missing::None)) => div()
                .text_color(t.muted)
                .child(tr("Waiting for compiler output…")),
        };
        Some(
            // The round ground apart from what scrolls: a box with both would clip along its
            // curve (`ui::CutStraight`).
            div()
                .id("native-log-ground")
                .w_full()
                .rounded(px(radius::CONTROL))
                .bg(gpui::black().opacity(0.25))
                .child(
                    div()
                        .id("native-log-inline")
                        .track_scroll(&self.native_log.inline_scroll)
                        .w_full()
                        .max_h(px(180.))
                        .overflow_scroll()
                        .p(px(10.))
                        .font_family(theme::MONO)
                        .text_size(px(11.5))
                        .child(content),
                ),
        )
    }

    /// The Build log panel over the whole window, while it is open.
    pub(super) fn native_log_panel(&mut self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.native_log.open {
            return None;
        }
        let t = self.theme;
        let path = native_mods::log_path();
        // Rendering clones only the preview lines' shared text handles.
        let loaded = &self.native_log.loaded;
        let gone = self.native_log.reset.is_some() || matches!(loaded, Some(Err(_)));
        let open = path.clone();
        let reveal = path.clone();
        let copy = {
            let b = button("native-log-copy", "Copy log", Kind::Secondary, &t);
            match loaded {
                Some(Ok(_)) => b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    // The whole file as it was read, never a stale or missing one.
                    let Some(Ok(log)) = &this.native_log.loaded else {
                        return;
                    };
                    copy_to_clipboard(cx, ClipboardItem::new_string(log.full.as_str().to_string()));
                    this.native_log.note = Some(tr("Copied build log.").into());
                    cx.notify();
                })),
                _ => disabled(b),
            }
        };
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(copy)
            .child({
                let b = button("native-log-file", "Open full log", Kind::Secondary, &t);
                if gone {
                    disabled(b)
                } else {
                    b.on_click(move |_, _, cx| crate::glass_toast::open(cx, &open))
                }
            })
            .child({
                let b = button("native-log-reveal", "Show in folder", Kind::Secondary, &t);
                if gone {
                    disabled(b)
                } else {
                    b.on_click(move |_, _, cx| cx.reveal_path(&reveal))
                }
            })
            .child(
                button("native-log-refresh", "Refresh", Kind::Secondary, &t).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.native_log_mark_stale();
                        cx.notify();
                    },
                )),
            );
        if let Some(note) = &self.native_log.note {
            actions = actions.child(
                text(theme::CAPTION)
                    .text_color(t.muted)
                    .min_w_0()
                    .child(note.clone()),
            );
        }
        let top = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .font_family(horizon_theme::glass::DISPLAY_FONT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(18.))
                            .text_color(white(ink::FULL))
                            .child(tr("Mod build log")),
                    )
                    // The actual file the actions below work on, wrapping rather than cut off.
                    .child(
                        ui::text(12., FontWeight::NORMAL, ink::DIM)
                            .font_family(theme::MONO)
                            .min_w_0()
                            .line_height(px(18.))
                            .child(short(&path)),
                    ),
            )
            .child(
                button("native-log-close", "Close", Kind::Secondary, &t).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.native_log_escape();
                        cx.notify();
                    },
                )),
            );
        let body =
            match loaded {
                None => centered(tr("Loading build log…"), &t),
                Some(Err(Missing::None)) => centered(
                    tr("No mod has been built yet. The log appears here after the first build."),
                    &t,
                ),
                Some(Err(Missing::Failed(e))) => notice(
                    trf(
                        "Could not read the build log: {error}",
                        &[("error", e.as_str())],
                    ),
                    &t,
                ),
                Some(Ok(log)) if log.preview.is_empty() && self.native_step.is_some() => {
                    centered(tr("Waiting for compiler output…"), &t)
                }
                Some(Ok(log)) => div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    // Only the tail is laid out; the whole log stays one Copy away.
                    .children((log.lines > SHOWN).then(|| {
                        quiet_note(
                            trf(
                                "Only the last {lines} lines are shown. Copy or open the full \
                             log for all details.",
                                &[("lines", &SHOWN.to_string())],
                            ),
                            &t,
                        )
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .rounded(px(radius::CONTROL))
                            .bg(gpui::black().opacity(0.25))
                            .child(
                                div()
                                    .id("native-log-lines")
                                    .track_scroll(&self.native_log.scroll)
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_scroll()
                                    .p(px(12.))
                                    .font_family(theme::MONO)
                                    .text_size(px(12.))
                                    .children(log.preview.iter().map(|line| {
                                        div().text_color(t.ink_soft).child(line.clone())
                                    })),
                            ),
                    ),
            };
        // A standard glass dialog over the dimmed launcher; a click on the scrim closes it.
        let card = ui::dialog_plate(radius::MODAL)
            .id("native-log-card")
            .occlude()
            .flex()
            .flex_col()
            .gap(px(14.))
            .w_full()
            .max_w(px(960.))
            .h_full()
            .max_h(px(720.))
            .min_w_0()
            .cut_straight()
            .p(px(24.))
            .child(top.relative())
            // What the build's failure means in plain words, above the compiler's own.
            .children(self.native_error.as_ref().map(|e| {
                ui::text(13., FontWeight::NORMAL, 1.)
                    .text_color(ui::danger())
                    .relative()
                    .child(e.clone())
            }))
            .child(actions.relative())
            .children(
                self.native_step
                    .as_ref()
                    .map(|step| ui::tabular(quiet_note(step.clone(), &t)).relative()),
            )
            .child(body.flex_1().min_h_0().min_w_0().relative());
        let card = crate::a11y::dialog("native-log-card", card, tr("Build log"));
        Some(
            div()
                .id("native-log")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(24.))
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(ui::scrim_backdrop())
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .bg(ui::scrim())
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                this.native_log_escape();
                                cx.notify();
                            }),
                        ),
                )
                .child(card),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_keeps_complete_diagnostics_and_only_renders_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        let native = dir.path().join("native");
        std::fs::create_dir_all(&native).unwrap();
        let path = native.join("build.log");
        let full = "first build context\n".repeat(SHOWN + 5)
            + "error[E0308]: expected String, found &str\n";
        std::fs::write(&path, &full).unwrap();
        let ReadOutcome::Loaded(log) = Log::read_in(dir.path(), &path, None)
            .unwrap_or_else(|_| panic!("read the diagnostic fixture"))
        else {
            panic!("expected loaded log");
        };
        assert_eq!(log.full, full);
        assert_eq!(log.lines, SHOWN + 6);
        assert_eq!(log.preview.len(), SHOWN);
        assert_eq!(
            log.preview.last().unwrap().as_ref(),
            "error[E0308]: expected String, found &str"
        );
        // Same stamp skips re-reading.
        assert!(matches!(
            Log::read_in(dir.path(), &path, log.stamp),
            Ok(ReadOutcome::Unchanged)
        ));
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(
            Log::read_in(dir.path(), &path, None),
            Err(Missing::None)
        ));
    }

    #[test]
    fn refresh_during_a_read_discards_old_output_and_retries() {
        let now = Instant::now();
        let mut state = NativeLog {
            open: true,
            stale: true,
            ..Default::default()
        };
        assert!(state.begin_read(false, now).is_some());
        state.stale = true; // A new build, a refresh, or completion while I/O is pending.
        assert!(state.begin_read(false, now).is_none());
        assert!(!state.finish_read(Err(Missing::Failed("old build error".into()))));
        assert!(state.loaded.is_none());
        assert!(state.begin_read(false, now).is_some());
        assert!(state.finish_read(Err(Missing::None)));
        assert!(matches!(state.loaded, Some(Err(Missing::None))));
        state.open = false;
        state.stale = true;
        assert!(state.begin_read(false, now).is_none());
        state.open = true;
        assert!(state.begin_read(false, now).is_some());
    }

    #[test]
    fn live_polling_refreshes_at_cadence_while_building_and_stops_when_idle() {
        let start = Instant::now();
        let mut state = NativeLog {
            inline_open: true,
            stale: true,
            ..Default::default()
        };
        // Inline pane only reads while a build is running.
        assert!(state.begin_read(false, start).is_none());
        assert!(state.begin_read(true, start).is_some());
        assert!(state.finish_read(Ok(ReadOutcome::Loaded(Log {
            full: "Compiling foo\n".into(),
            lines: 1,
            preview: vec![SharedString::from("Compiling foo")],
            stamp: Some((14, None)),
        }))));
        // Before LIVE_POLL_INTERVAL, no poll fires.
        assert!(state
            .begin_read(true, start + Duration::from_millis(200))
            .is_none());
        // At LIVE_POLL_INTERVAL, a live poll fires carrying the previous stamp.
        assert_eq!(
            state.begin_read(true, start + LIVE_POLL_INTERVAL),
            Some(Some((14, None)))
        );
        // Unchanged result does not trigger a redraw.
        assert!(!state.finish_read(Ok(ReadOutcome::Unchanged)));
        // Once the build stops, polling stops too.
        assert!(state
            .begin_read(false, start + LIVE_POLL_INTERVAL * 3)
            .is_none());
    }

    #[test]
    fn rejects_log_paths_outside_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_log = outside.path().join("build.log");
        std::fs::write(&outside_log, "secret\n").unwrap();
        assert!(matches!(
            Log::read_in(workspace.path(), &outside_log, None),
            Err(Missing::Failed(_))
        ));
        let traversal = workspace.path().join("native/../outside.log");
        assert!(matches!(
            Log::read_in(workspace.path(), &traversal, None),
            Err(Missing::Failed(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_non_regular_files_without_blocking() {
        use std::os::unix::fs::symlink;
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, "secret\n").unwrap();

        let native = workspace.path().join("native");
        std::fs::create_dir_all(&native).unwrap();

        // File symlink inside workspace.
        let link_log = native.join("build.log");
        symlink(&secret, &link_log).unwrap();
        assert!(matches!(
            Log::read_in(workspace.path(), &link_log, None),
            Err(Missing::Failed(_))
        ));
        std::fs::remove_file(&link_log).unwrap();

        // Directory symlink as `native/`.
        std::fs::remove_dir(&native).unwrap();
        symlink(outside.path(), &native).unwrap();
        assert!(matches!(
            Log::read_in(workspace.path(), &native.join("secret.txt"), None),
            Err(Missing::Failed(_))
        ));
        std::fs::remove_file(&native).unwrap();

        // Named pipe (FIFO) must be rejected immediately without blocking.
        std::fs::create_dir_all(&native).unwrap();
        let fifo = native.join("build.log");
        let c_fifo = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
        assert!(matches!(
            Log::read_in(workspace.path(), &fifo, None),
            Err(Missing::Failed(_))
        ));
    }
}
