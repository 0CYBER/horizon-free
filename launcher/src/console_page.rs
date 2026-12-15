//! Home's Console: live game and launcher logs with search, Follow and Copy. Only the game
//! log can be shared, and only after confirmation (`horizon_launcher::game_log`).
use super::servers_page::Field;
use super::*;
use crate::scrollbar::TakeWheel;
use gpui::ClipboardItem;
use horizon_launcher::game_log::{self, Shared};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Game,
    Launcher,
}

const SOURCES: [(Source, &str); 2] = [(Source::Game, "Game"), (Source::Launcher, "Launcher")];

pub(super) struct Console {
    source: Source,
    file_revision: u64,
    follow: bool,
    /// Which lines show: every one, warnings and errors, or errors only.
    level: Level,
    /// The launcher's file, or the last game's `latest.log` before a new game starts.
    file: Option<FileLog>,
    /// A read of `file` is running off the UI thread.
    reading: bool,
    /// When `file` was last checked for a change.
    checked: Option<std::time::Instant>,
    scroll: Scrollbar,
    /// Revision, lines shown and search at the last draw: a change means scroll down when
    /// following.
    seen: (u64, usize, String),
    confirm_share: bool,
    sharing: bool,
    shared: Option<Result<Shared, String>>,
    /// When Copy was last pressed and the log view it copied; while fresh and matching, the button
    /// shows "Copied" in place instead of a separate toast.
    copied: Option<(std::time::Instant, CopyStamp)>,
}

/// How long the Copy button keeps its "Copied" label before returning to "Copy".
const COPY_CONFIRM: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
struct CopyStamp {
    revision: u64,
    count: usize,
    search: String,
    level: Level,
}

impl Default for Console {
    fn default() -> Self {
        Console {
            source: Source::Game,
            file_revision: 0,
            follow: true,
            level: Level::All,
            file: None,
            reading: false,
            checked: None,
            scroll: Scrollbar::default(),
            seen: (0, 0, String::new()),
            confirm_share: false,
            sharing: false,
            shared: None,
            copied: None,
        }
    }
}

impl Console {
    fn select(&mut self, source: Source) {
        if self.source != source {
            self.source = source;
            self.confirm_share = false;
            self.level = Level::All;
            self.file = None;
            self.copied = None;
            self.jump_to_newest();
        }
    }

    fn watch(&mut self, path: &std::path::Path) {
        if self.file.as_ref().is_none_or(|f| f.path != path) {
            self.file = Some(FileLog {
                path: path.to_owned(),
                stamp: None,
                tail: Tail::Loading,
            });
            self.checked = None;
            self.copied = None;
        }
    }

    /// Ignore reads that finished after changing tabs or instances. A replacement of the
    /// same length must still invalidate Follow and the Copy confirmation.
    fn loaded(&mut self, path: &std::path::Path, loaded: Option<(Option<Stamp>, Tail)>) -> bool {
        self.reading = false;
        let Some(file) = self.file.as_mut().filter(|file| file.path == path) else {
            return false;
        };
        let Some((stamp, tail)) = loaded else {
            return false;
        };
        if file.stamp == stamp && file.tail == tail {
            return false;
        }
        file.stamp = stamp;
        file.tail = tail;
        self.file_revision += 1;
        true
    }

    fn follow_lines(&mut self, stamp: &CopyStamp) {
        if self.follow
            && (self.seen.0 != stamp.revision
                || self.seen.1 != stamp.count
                || self.seen.2 != stamp.search)
        {
            self.scroll.handle.scroll_to_bottom();
        }
        self.seen.0 = stamp.revision;
        self.seen.1 = stamp.count;
        self.seen.2.clone_from(&stamp.search);
    }

    fn log_box(&self) -> Stateful<Div> {
        div()
            .id("console-lines")
            .track_scroll(&self.scroll.handle)
            .overflow_y_scroll()
            .take_wheel(&self.scroll)
            .font_family(theme::MONO)
            .text_size(px(12.))
    }

    fn mark_copied(&mut self, stamp: CopyStamp, now: std::time::Instant) {
        self.copied = Some((now, stamp));
    }

    fn is_copied(&self, stamp: &CopyStamp, now: std::time::Instant) -> bool {
        self.copied.as_ref().is_some_and(|(at, copied_stamp)| {
            copied_stamp == stamp && now.saturating_duration_since(*at) < COPY_CONFIRM
        })
    }

    /// Clears an expired Copy confirmation and reports whether the button label changed.
    pub(super) fn tick_copy(&mut self, now: std::time::Instant) -> bool {
        if self
            .copied
            .as_ref()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= COPY_CONFIRM)
        {
            self.copied = None;
            true
        } else {
            false
        }
    }

    /// Enables Follow and forces the next draw to scroll to the newest line.
    pub(super) fn jump_to_newest(&mut self) {
        self.follow = true;
        self.seen.0 = u64::MAX;
        self.scroll.handle.scroll_to_bottom();
    }
}

/// Whether a game exit should open the Console/Log tab: only when the run ended in a crash
/// (an error or a crash report), not on a clean exit, not when Stop was pressed, and not on a
/// start-crash renderer fallback.
pub(super) fn should_open_logs_on_exit(
    start_crash: bool,
    has_error: bool,
    has_report: bool,
    stop_pressed: bool,
) -> bool {
    !start_crash && (has_error || has_report) && !stop_pressed
}

/// A file's length and modification time: a change in either means it is read again.
type Stamp = (u64, Option<std::time::SystemTime>);

/// How much of the end of `latest.log` is read.
const TAIL_BYTES: u64 = 4 << 20;

/// What the last run's log file holds, as far as it is known.
#[derive(Debug, PartialEq)]
enum Tail {
    Loading,
    /// No file, or an empty one: the game has not logged yet.
    Absent,
    /// The file is there and could not be read, with the reason in plain words.
    Failed(String),
    Lines(Vec<String>),
}

struct FileLog {
    path: std::path::PathBuf,
    stamp: Option<Stamp>,
    tail: Tail,
}

/// Reads the last `LOG_LINES` lines from the end of the file; `None` when it still has the
/// `known` stamp.
fn read_tail(
    file: &mut std::fs::File,
    known: Option<Stamp>,
) -> std::io::Result<Option<(Stamp, Vec<String>)>> {
    use std::io::{Read, Seek, SeekFrom};
    let meta = file.metadata()?;
    let stamp = (meta.len(), meta.modified().ok());
    if known == Some(stamp) {
        return Ok(None);
    }
    let start = stamp.0.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    // Reading from the middle of the file starts inside a line: drop that part.
    let skip = usize::from(start > 0);
    let all: Vec<&str> = text.lines().skip(skip).collect();
    let tail = all[all.len().saturating_sub(LOG_LINES)..]
        .iter()
        .map(|l| l.to_string())
        .collect();
    Ok(Some((stamp, tail)))
}

/// The state of the log file at `path`, or `None` when it has not changed since `known`.
fn load_tail(path: &std::path::Path, known: Option<Stamp>) -> Option<(Option<Stamp>, Tail)> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some((None, Tail::Absent)),
        Err(e) => return Some((None, Tail::Failed(plain_error(&e)))),
    };
    match read_tail(&mut file, known) {
        Ok(None) => None,
        Ok(Some((stamp, lines))) if lines.is_empty() => Some((Some(stamp), Tail::Absent)),
        Ok(Some((stamp, lines))) => Some((Some(stamp), Tail::Lines(lines))),
        Err(e) => Some((None, Tail::Failed(plain_error(&e)))),
    }
}

/// An I/O error without its operating-system code: "Permission denied".
fn plain_error(e: &std::io::Error) -> String {
    let text = e.to_string();
    text.split(" (os error").next().unwrap_or(&text).to_string()
}

/// The log's level filter (the mockup's All, Warnings, Errors).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Level {
    All,
    Warnings,
    Errors,
}

/// Keeps a received line, dropping the oldest past `LOG_LINES`, and counts it in `revision`.
pub(super) fn keep_line(log: &mut VecDeque<String>, revision: &mut u64, line: String) {
    log.push_back(line);
    *revision += 1;
    if log.len() > LOG_LINES {
        log.pop_front();
    }
}

/// How bad a log line is: 0 for information, 1 for a warning, 2 for an error.
fn severity(line: &str) -> u8 {
    if line.contains("/ERROR]") || line.contains("ERROR:") || line.contains(" ERROR ") {
        2
    } else if line.contains("/WARN]") || line.contains(" WARN ") || line.contains("WARN:") {
        1
    } else {
        0
    }
}

struct View {
    latest: std::path::PathBuf,
    note: String,
    lines: Vec<String>,
    stamp: CopyStamp,
    empty: Option<String>,
    retry: bool,
    from_file: bool,
}

impl Launcher {
    /// Called by the window's timer only while Console is open. Do not rely on unrelated
    /// repaints: a CLI install can be writing to the log while the window is otherwise idle.
    pub(super) fn refresh_console(&mut self, cx: &mut Context<Self>) {
        let console = &mut self.console;
        let Some(file) = &console.file else {
            return;
        };
        if console.reading
            || console
                .checked
                .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        console.reading = true;
        console.checked = Some(Instant::now());
        let known = file.stamp;
        let path = file.path.clone();
        let task = cx.background_executor().spawn(async move {
            let loaded = load_tail(&path, known);
            (path, loaded)
        });
        cx.spawn(async move |this, cx| {
            let (path, loaded) = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.console.loaded(&path, loaded) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn console_view(&mut self, cx: &mut Context<Self>) -> View {
        let launcher = self.console.source == Source::Launcher;
        let latest = if launcher {
            horizon_launcher::launcher_log::path()
        } else {
            self.client_home
                .clone()
                .or_else(|| self.selected_instance().map(|i| i.home.clone()))
                .unwrap_or_else(backend::game_home)
                .join("logs/latest.log")
        };
        let from_file = launcher || (self.prepare_log.is_empty() && self.client.is_none());
        if from_file {
            self.console.watch(&latest);
            self.refresh_console(cx);
        } else {
            self.console.file = None;
        }
        self.console.view(
            latest,
            &mut self.prepare_log,
            self.log_revision,
            self.client.is_some(),
            self.servers.value(Field::ConsoleSearch).trim(),
            if self.theme.glass {
                self.console.level
            } else {
                Level::All
            },
        )
    }
}

impl Console {
    fn view(
        &mut self,
        latest: std::path::PathBuf,
        live: &mut VecDeque<String>,
        revision: u64,
        running: bool,
        search: &str,
        level: Level,
    ) -> View {
        let launcher = self.source == Source::Launcher;
        let tail = self.file.as_ref().map(|file| &file.tail);
        let from_file = tail.is_some();
        let source: &[String] = match tail {
            Some(Tail::Lines(lines)) => lines,
            Some(_) => &[],
            None => live.make_contiguous(),
        };
        let count = source.len();
        let note = if launcher {
            format!("{} · {count}", tr("Launcher"))
        } else if from_file && count == 0 {
            tr("Game log").to_string()
        } else if running {
            trf(
                "{count} lines, the game is running",
                &[("count", &count.to_string())],
            )
        } else {
            trf(
                "{count} lines from the last run",
                &[("count", &count.to_string())],
            )
        };
        let floor = match level {
            Level::All => 0,
            Level::Warnings => 1,
            Level::Errors => 2,
        };
        let lines: Vec<String> = source
            .iter()
            .filter(|l| {
                (floor == 0 || severity(l) >= floor)
                    && (search.is_empty() || game_log::matches(l, search))
            })
            .cloned()
            .collect();
        let empty = lines.is_empty().then(|| match tail {
            _ if count > 0 => tr("No line matches. Clear the search or pick All.").to_string(),
            Some(Tail::Failed(e)) if launcher => {
                trf("Could not read the log: {error}", &[("error", e)])
            }
            Some(Tail::Failed(e)) => {
                trf("Could not read the last game log: {error}", &[("error", e)])
            }
            Some(Tail::Loading) if launcher => tr("Loading…").to_string(),
            Some(Tail::Loading) => tr("Reading the last game log…").to_string(),
            Some(Tail::Absent) if launcher => tr("Empty").to_string(),
            Some(Tail::Absent) => {
                tr("No game log yet. It shows here as soon as the game starts.").to_string()
            }
            _ => tr("The game's log shows here as soon as it starts.").to_string(),
        });
        let retry = matches!(tail, Some(Tail::Failed(_)));
        let stamp = CopyStamp {
            revision: if from_file {
                self.file_revision
            } else {
                revision
            },
            count,
            search: search.to_owned(),
            level,
        };
        self.follow_lines(&stamp);
        View {
            latest,
            note,
            lines,
            stamp,
            empty,
            retry,
            from_file,
        }
    }
}

impl Launcher {
    /// Shows Home's Console/Log tab at the newest line once after a crash.
    pub(super) fn open_logs_after_crash(&mut self) {
        if self.page != Page::Play {
            self.go(Page::Play);
        }
        self.home_tab = home_tabs::HomeTab::Console;
        self.console.select(Source::Game);
        self.console.jump_to_newest();
    }

    /// What Share log sends: this run's lines, else the selected instance's latest.log.
    fn log_to_share(&self) -> (Result<String, std::path::PathBuf>, Vec<std::path::PathBuf>) {
        let home = self
            .client_home
            .clone()
            .or_else(|| self.selected_instance().map(|i| i.home.clone()))
            .unwrap_or_else(backend::game_home);
        let text = match self.prepare_log.is_empty() {
            false => Ok(self
                .prepare_log
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
                + "\n"),
            true => Err(home.join("logs/latest.log")),
        };
        (text, vec![home, backend::game_home()])
    }

    fn share_log(&mut self, cx: &mut Context<Self>) {
        let shared = self.log_to_share();
        self.console.confirm_share = false;
        self.console.sharing = true;
        let task = cx.background_executor().spawn(async move {
            let (source, homes) = shared;
            let text = match source {
                Ok(text) => text,
                Err(path) => match std::fs::read(&path) {
                    Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    Err(e) => {
                        return Err(trf(
                            "Could not read the log: {error}",
                            &[("error", &plain_error(&e))],
                        )
                        .to_string());
                    }
                },
            };
            let homes: Vec<&std::path::Path> = homes.iter().map(|h| h.as_path()).collect();
            let names = game_log::names(&homes);
            game_log::share(&game_log::private(
                &text,
                dirs::home_dir().as_deref(),
                &names,
            ))
        });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            let _ = this.update(cx, |this, cx| {
                this.console.sharing = false;
                this.console.shared = Some(done);
                cx.notify();
            });
        })
        .detach();
    }

    fn unshare_log(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(shared)) = self.console.shared.clone() else {
            return;
        };
        self.console.sharing = true;
        let task = cx
            .background_executor()
            .spawn(async move { game_log::unshare(&shared) });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            let _ = this.update(cx, |this, cx| {
                this.console.sharing = false;
                this.console.shared = match done {
                    Ok(()) => None,
                    Err(e) => Some(Err(e)),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Home's Console tab: the count beside the tabs and the selected log.
    pub(super) fn console_section(&mut self, cx: &mut Context<Self>) -> Option<(Div, Div)> {
        let t = self.theme;
        let View {
            latest,
            note,
            lines,
            stamp: copy_stamp,
            empty,
            ..
        } = self.console_view(cx);
        let game = self.console.source == Source::Game;
        let header = crate::glass_ui::tabular(text(theme::CAPTION))
            .text_color(t.muted)
            .child(note);
        let mut section =
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .gap(px(4.))
                        .children(SOURCES.map(|(source, label)| {
                            shell::tab(
                                format!("console-source-{label}"),
                                tr(label),
                                self.console.source == source,
                                &t,
                            )
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.console.select(source);
                                    cx.notify();
                                },
                            ))
                        })),
                );
        let copy_confirmed = self.console.is_copied(&copy_stamp, Instant::now());
        let follow = div()
            .id("console-follow")
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .child(switch("console-follow-switch", self.console.follow, &t))
            .child(
                text(theme::LABEL)
                    .text_color(t.ink_soft)
                    .child(tr("Follow")),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.console.follow = !this.console.follow;
                this.console.seen.0 = u64::MAX;
                cx.notify();
            }));
        let copied = lines.join("\n");
        let tools = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .child(self.field(Field::ConsoleSearch, tr("Search the log"), 260., cx))
            .child(follow)
            .child(div().flex_1())
            .child(
                button(
                    "console-copy",
                    if copy_confirmed { "Copied" } else { "Copy" },
                    Kind::Ghost,
                    &t,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    copy_to_clipboard_quietly(cx, ClipboardItem::new_string(copied.clone()));
                    this.console
                        .mark_copied(copy_stamp.clone(), std::time::Instant::now());
                    if game {
                        this.console.shared = None;
                    }
                    cx.notify();
                })),
            )
            .when(game, |d| {
                let b = button("console-share", "Share log…", Kind::Ghost, &t);
                d.child(match self.console.sharing {
                    true => disabled(b),
                    false => b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.console.confirm_share = true;
                        cx.notify();
                    })),
                })
            })
            .child({
                let logs = latest.parent().unwrap().to_owned();
                button("console-folder", "Open logs folder", Kind::Ghost, &t).on_click(
                    move |_, _, cx| {
                        let _ = std::fs::create_dir_all(&logs);
                        crate::glass_toast::open(cx, &logs);
                    },
                )
            });
        section = section.child(tools);
        if self.console.confirm_share {
            section = section.child(
                plate(&t)
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(10.))
                    .child(div().flex_1().min_w_0().child(
                        text(theme::CAPTION).text_color(t.ink_soft).child(tr(
                            "Upload this log to mclo.gs, a paste service for Minecraft logs? \
                             Anyone with the link can read it, until it is deleted or unread \
                             for 90 days. Your home folder, user name and account names are \
                             taken out first.",
                        )),
                    ))
                    .child(
                        button("console-share-no", "Cancel", Kind::Ghost, &t).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.console.confirm_share = false;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        button("console-share-yes", "Upload", Kind::Secondary, &t).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.share_log(cx);
                                cx.notify();
                            }),
                        ),
                    ),
            );
        }
        match &self.console.shared {
            _ if !game => {}
            _ if self.console.sharing => {
                section = section.child(
                    text(theme::CAPTION)
                        .text_color(t.muted)
                        .child(tr("Sending…")),
                )
            }
            Some(Ok(shared)) => {
                let (url, open_url) = (shared.url.clone(), shared.url.clone());
                section = section.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            text(theme::CAPTION)
                                .text_color(t.ink_soft)
                                .child(trf("Shared: {url}", &[("url", &url)])),
                        )
                        .child(
                            button("console-link-copy", "Copy link", Kind::Ghost, &t).on_click(
                                move |_, _, cx| {
                                    copy_to_clipboard(cx, ClipboardItem::new_string(url.clone()))
                                },
                            ),
                        )
                        .child(
                            button("console-link-open", "Open", Kind::Ghost, &t)
                                .on_click(move |_, _, cx| cx.open_url(&open_url)),
                        )
                        .child(
                            button("console-unshare", "Delete it", Kind::Ghost, &t).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.unshare_log(cx);
                                    cx.notify();
                                }),
                            ),
                        ),
                );
            }
            Some(Err(e)) => section = section.child(notice(e.clone(), &t)),
            None => {}
        }
        let shown = lines.len().saturating_sub(LOG_LINES);
        let body = self
            .console
            .log_box()
            .h(px(320.))
            .p(px(10.))
            .border_2()
            .border_color(t.outline)
            .bg(t.well)
            .children(empty.map(|note| div().text_color(t.muted).child(note)))
            .children(lines.into_iter().skip(shown).map(|line| {
                let color = match severity(&line) {
                    2 => t.danger,
                    1 => t.warn,
                    _ => t.ink_soft,
                };
                div().text_color(color).child(line)
            }));
        Some((header, section.child(body)))
    }
}

impl Launcher {
    /// Home's Console tab in the glass look: the count and the tools over the log, which is the
    /// mockup's `Logs` (round at 12, black at 25 %, Geist Mono 12 px on 1.75, white at 75 %).
    /// Not in the mockup (its Overview shows a game log only while starting): kept, in its
    /// patterns. Dark appearance only.
    pub(super) fn glass_console(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        use crate::glass_ui::{self as ui, white};
        use horizon_theme::glass::{ink, radius};
        let t = self.theme;
        let View {
            latest,
            note,
            lines,
            stamp: copy_stamp,
            empty,
            retry,
            from_file,
        } = self.console_view(cx);
        let logs = latest.parent().unwrap().to_owned();
        let game = self.console.source == Source::Game;
        let level = copy_stamp.level;
        let count = copy_stamp.count;
        let this = cx.entity().downgrade();
        let sources = ui::segments(
            "console-source",
            &SOURCES,
            self.console.source,
            &t,
            move |source, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.console.select(source);
                    cx.notify();
                });
            },
        );
        let copy_confirmed = self.console.is_copied(&copy_stamp, Instant::now());
        let follow = div()
            .id("console-follow")
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .child(ui::toggle(
                "console-follow-switch",
                self.console.follow,
                self.look.accent,
                self.look.on_accent,
                &t,
            ))
            .child(ui::text(14., FontWeight::NORMAL, ink::BODY).child(tr("Follow")))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.console.follow = !this.console.follow;
                this.console.seen.0 = u64::MAX;
                cx.notify();
            }));
        let copied = lines.join("\n");
        // With no line there is nothing to search, copy or send: those controls show dimmed and
        // do not react.
        let nothing_to_act_on = count == 0;
        fn inert(control: impl IntoElement, off: bool) -> AnyElement {
            match off {
                true => div()
                    .relative()
                    .opacity(0.4)
                    .child(control)
                    .child(div().absolute().inset_0().occlude())
                    .into_any_element(),
                false => control.into_any_element(),
            }
        }
        let this = cx.entity().downgrade();
        let levels = ui::segments(
            "console-level",
            &[
                (Level::All, "All"),
                (Level::Warnings, "Warnings"),
                (Level::Errors, "Errors"),
            ],
            level,
            &t,
            move |pick, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.console.level = pick;
                    this.console.seen.0 = u64::MAX;
                    cx.notify();
                });
            },
        );
        let share = ui::quiet("console-share", tr("Share log…"), 36., &t)
            .tooltip(ui::tip(tr("Uploads the log to mclo.gs, after you confirm")));
        let share = match self.console.sharing {
            true => share.opacity(0.4).cursor_default(),
            false => share.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.console.confirm_share = true;
                cx.notify();
            })),
        };
        let tools = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .pb(px(12.))
            .child(inert(
                self.field(Field::ConsoleSearch, tr("Search the log"), 220., cx),
                nothing_to_act_on,
            ))
            .child(inert(levels, nothing_to_act_on))
            .child(inert(
                div().ml(px(8.)).child(follow).into_any_element(),
                nothing_to_act_on,
            ))
            .child(div().flex_1())
            .child(inert(
                ui::quiet(
                    "console-copy",
                    if copy_confirmed {
                        tr("Copied")
                    } else {
                        tr("Copy")
                    },
                    36.,
                    &t,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    copy_to_clipboard_quietly(cx, ClipboardItem::new_string(copied.clone()));
                    this.console
                        .mark_copied(copy_stamp.clone(), std::time::Instant::now());
                    if game {
                        this.console.shared = None;
                    }
                    cx.notify();
                })),
                nothing_to_act_on,
            ))
            .when(game, |d| d.child(inert(share, nothing_to_act_on)))
            .child(
                ui::icon_button(
                    "console-folder",
                    "folder-01",
                    36.,
                    17.,
                    radius::CONTROL,
                    false,
                    &t,
                )
                .tooltip(ui::tip(tr("Open the logs folder")))
                .on_click(move |_, _, cx| {
                    let _ = std::fs::create_dir_all(&logs);
                    crate::glass_toast::open(cx, &logs);
                }),
            )
            .when(latest.is_file(), |d| {
                d.child(
                    ui::quiet("console-open-file", tr("Open file"), 36., &t)
                        .on_click(move |_, _, cx| crate::glass_toast::open(cx, &latest)),
                )
            });
        let mut body = div()
            .flex()
            .flex_col()
            .child(ui::tabular(ui::list_head(note)).child(sources))
            .child(tools);
        // Share log asks first, on a card as the patch log's (white at 4 %, round at 14).
        if self.console.confirm_share {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .mx(px(12.))
                    .mb(px(12.))
                    .p(px(16.))
                    .rounded(px(radius::LARGE))
                    .bg(white(0.04))
                    .child(div().flex_1().min_w_0().child(
                        ui::text(13., FontWeight::NORMAL, ink::SOFT).child(tr(
                            "Upload this log to mclo.gs, a paste service for Minecraft logs? \
                             Anyone with the link can read it, until it is deleted or unread \
                             for 90 days. Your home folder, user name and account names are \
                             taken out first.",
                        )),
                    ))
                    .child(
                        ui::quiet("console-share-no", tr("Cancel"), 36., &t).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.console.confirm_share = false;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        ui::solid("console-share-yes", tr("Upload"), 36., 14., &t).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.share_log(cx);
                                cx.notify();
                            }),
                        ),
                    ),
            );
        }
        let status =
            match &self.console.shared {
                _ if !game => None,
                _ if self.console.sharing => Some(ui::list_head(tr("Sending…"))),
                Some(Ok(shared)) => {
                    let (url, open_url) = (shared.url.clone(), shared.url.clone());
                    Some(
                        ui::list_head(trf("Shared: {url}", &[("url", &shared.url)])).child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(
                                    ui::quiet("console-link-copy", tr("Copy link"), 36., &t)
                                        .on_click(move |_, _, cx| {
                                            copy_to_clipboard(
                                                cx,
                                                ClipboardItem::new_string(url.clone()),
                                            )
                                        }),
                                )
                                .child(
                                    ui::quiet("console-link-open", tr("Open"), 36., &t)
                                        .on_click(move |_, _, cx| cx.open_url(&open_url)),
                                )
                                .child(
                                    ui::quiet("console-unshare", tr("Delete it"), 36., &t)
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.unshare_log(cx);
                                            cx.notify();
                                        })),
                                ),
                        ),
                    )
                }
                Some(Err(e)) => Some(
                    div().px(px(12.)).pb(px(8.)).child(
                        ui::text(13., FontWeight::NORMAL, ink::FULL)
                            .text_color(ui::danger())
                            .child(e.clone()),
                    ),
                ),
                None => None,
            };
        let shown = lines.len().saturating_sub(LOG_LINES);
        // The terminal (the mockup's `logbox`): black under the glass, Geist Mono 12 on 1.7, the
        // warnings and errors in their colours, a caret after the last line while the game runs.
        let title = if !game {
            "launcher.log"
        } else if from_file {
            "latest.log"
        } else {
            "horizon"
        };
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(32.))
            .px(px(12.))
            .border_b_1()
            .border_color(white(0.08))
            .child(
                div()
                    .flex_1()
                    .text_center()
                    .font_family(theme::MONO)
                    .text_size(px(11.5))
                    .text_color(white(ink::QUIET))
                    .child(title),
            );
        let log = self
            .console
            .log_box()
            .flex_1()
            .min_h_0()
            .px(px(14.))
            .py(px(10.))
            .line_height(px(20.))
            .children(lines.into_iter().skip(shown).map(|line| {
                let color = match severity(&line) {
                    2 => ui::danger(),
                    1 => ui::warn(),
                    _ => white(0.75),
                };
                div().text_color(color).child(line)
            }))
            .children(empty.map(|note| div().text_color(white(ink::DIM)).child(note)))
            .when(retry, |d| {
                d.child(div().mt(px(10.)).child(
                    ui::quiet("console-retry", tr("Retry"), 36., &t).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.console.file = None;
                            cx.notify();
                        },
                    )),
                ))
            })
            .when(game && self.client.is_some(), |d| {
                d.child(
                    div()
                        .mt(px(2.))
                        .w(px(7.))
                        .h(px(14.))
                        .bg(ui::color(ui::look().accent)),
                )
            });
        let terminal = div()
            .flex()
            .flex_col()
            .h(px(380.))
            .mx(px(12.))
            .mb(px(12.))
            .rounded(px(12.))
            .overflow_hidden()
            .bg(gpui::black().opacity(0.42))
            .border_1()
            .border_color(white(0.12))
            .child(bar)
            .child(log);
        Some(body.children(status).child(terminal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn launcher_tab_follows_appends_without_showing_game_lines(cx: &mut gpui::TestAppContext) {
        use std::io::Write;

        struct Panel {
            console: Console,
            path: std::path::PathBuf,
            game: VecDeque<String>,
            shown: String,
        }

        impl Render for Panel {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let view = self.console.view(
                    self.path.clone(),
                    &mut self.game,
                    1,
                    true,
                    "install",
                    Level::All,
                );
                self.shown = view.lines.join("\n");
                self.console.log_box().h(px(60.)).children(
                    view.lines
                        .into_iter()
                        .map(|line| div().h(px(20.)).child(line)),
                )
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher.log");
        std::fs::write(&path, "INFO install step\n".repeat(12)).unwrap();
        let (panel, window) = cx.add_window_view(|_, _| {
            let mut console = Console::default();
            console.select(Source::Launcher);
            console.watch(&path);
            console.loaded(&path, load_tail(&path, None));
            Panel {
                console,
                path: path.clone(),
                game: VecDeque::from(["game install".into()]),
                shown: String::new(),
            }
        });
        window.run_until_parked();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(file, "INFO ignored\nERROR install failed").unwrap();
        window.update_entity(&panel, |panel, cx| {
            let known = panel.console.file.as_ref().unwrap().stamp;
            panel.console.loaded(&path, load_tail(&path, known));
            cx.notify();
        });
        window.run_until_parked();
        window.read_entity(&panel, |panel, _| {
            assert!(panel.shown.ends_with("ERROR install failed"));
            assert!(!panel.shown.contains("ignored") && !panel.shown.contains("game"));
            let handle = &panel.console.scroll.handle;
            assert!(handle.max_offset().y > px(0.));
            assert_eq!(handle.offset().y, -handle.max_offset().y);
        });
        window.update_entity(&panel, |panel, cx| {
            panel.console.select(Source::Game);
            assert!(!panel.console.loaded(&path, load_tail(&path, None)));
            cx.notify();
        });
        window.run_until_parked();
        window.read_entity(&panel, |panel, _| assert_eq!(panel.shown, "game install"));
    }

    #[test]
    fn follow_sees_new_lines_after_the_buffer_is_full() {
        let mut launcher_revision = 0u64;
        let mut log = VecDeque::new();
        let mut last = (launcher_revision, log.len());
        for n in 0..LOG_LINES + 3 {
            keep_line(&mut log, &mut launcher_revision, n.to_string());
            let now = (launcher_revision, log.len());
            assert_ne!(now, last, "line {n} must change what follow compares");
            last = now;
        }
        assert_eq!(log.len(), LOG_LINES);
    }

    #[test]
    fn tail_is_bounded_and_tells_absence_from_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("latest.log");
        assert_eq!(load_tail(&path, None), Some((None, Tail::Absent)));

        let line = "x".repeat(99) + "\n";
        std::fs::write(&path, line.repeat(60_000)).unwrap(); // about 6 MB
        let (stamp, tail) = load_tail(&path, None).unwrap();
        let Tail::Lines(lines) = tail else {
            panic!("read")
        };
        assert_eq!(lines.len(), LOG_LINES);
        assert!(lines.iter().all(|l| l.len() == 99));
        assert_eq!(load_tail(&path, stamp), None);

        // A folder where the file should be is not "no log yet".
        let folder = dir.path().join("dir.log");
        std::fs::create_dir(&folder).unwrap();
        assert!(matches!(
            load_tail(&folder, None),
            Some((None, Tail::Failed(_)))
        ));
    }

    #[test]
    fn copy_confirmation_resets_on_expiry_or_log_change() {
        let mut console = Console::default();
        let start = std::time::Instant::now();
        let stamp = CopyStamp {
            revision: 4,
            count: 4,
            search: String::new(),
            level: Level::All,
        };

        assert!(!console.is_copied(&stamp, start));
        console.mark_copied(stamp.clone(), start);
        assert!(console.is_copied(&stamp, start + std::time::Duration::from_millis(500)));

        // A new log line, search change, or level filter change returns the button to "Copy".
        let next_line = CopyStamp {
            revision: 5,
            count: 5,
            ..stamp.clone()
        };
        assert!(!console.is_copied(&next_line, start + std::time::Duration::from_millis(500)));
        let filtered = CopyStamp {
            level: Level::Errors,
            ..stamp.clone()
        };
        assert!(!console.is_copied(&filtered, start + std::time::Duration::from_millis(500)));

        // Still active before the confirmation window ends; tick clears it once elapsed.
        assert!(!console.tick_copy(start + std::time::Duration::from_secs(1)));
        assert!(console.tick_copy(start + COPY_CONFIRM));
        assert!(!console.is_copied(&stamp, start + COPY_CONFIRM));
        assert!(!console.tick_copy(start + COPY_CONFIRM));
    }

    #[test]
    fn crash_exit_opens_logs_once_and_ignores_clean_stop_and_start_crash() {
        assert!(should_open_logs_on_exit(false, true, false, false));
        assert!(should_open_logs_on_exit(false, false, true, false));
        assert!(should_open_logs_on_exit(false, true, true, false));
        assert!(!should_open_logs_on_exit(false, false, false, false));
        assert!(!should_open_logs_on_exit(false, true, false, true));
        assert!(!should_open_logs_on_exit(true, true, false, false));

        let mut console = Console {
            follow: false,
            seen: (10, 10, String::new()),
            ..Console::default()
        };
        console.jump_to_newest();
        assert!(console.follow);
        assert_eq!(console.seen.0, u64::MAX);
    }
}
