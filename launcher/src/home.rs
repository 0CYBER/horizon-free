//! Home in the night look (docs/design-system.md, "Night"): the selected instance's name over the
//! sky with what it plays and whether it is ready, Play and the actions beside it, and a card with
//! what's new and joining a friend.
use super::*;
use crate::a11y::A11yName;
use crate::plate::alpha;
use crate::shell::{action, c, label, Action};
use theme::night;

impl Launcher {
    /// A pinned instance or a Java game keeps its version when a Nightly arrives.
    pub(super) fn home_update(&self, tag: &str) -> Option<&Release> {
        self.updates.horizon.as_ref().filter(|_| {
            !tag.is_empty()
                && self
                    .selected_instance()
                    .is_some_and(|i| i.follows_horizon())
        })
    }

    /// The focal point: what will start and its state, the instance's name, when it was played,
    /// and an update when one waits. No `tag`: a Java instance's Minecraft (`game` then names its
    /// loader too).
    pub(super) fn hero(
        &mut self,
        tag: &str,
        game: &str,
        prepared: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let n = t.night;
        let icon = self
            .selected_instance()
            .cloned()
            .map(|i| self.instance_icon(&i, 56.));
        let instance = self.selected_instance();
        let name = instance.map_or(
            if tag.is_empty() {
                "Minecraft"
            } else {
                "Horizon"
            },
            |i| i.name.as_str(),
        );
        let mut what = vec![format!("Minecraft: Java Edition {game}")];
        if !tag.is_empty() {
            what.push(format!(
                "Horizon {}",
                horizon_launcher::nightly::label(tag)
                    .or_else(|| horizon_launcher::build_import::label(tag))
                    .unwrap_or_else(|| tag.trim_start_matches('v').to_string())
            ));
        }
        what.push(tr(if prepared { "Ready" } else { "Needs preparing" }).to_string());
        // The exact count, a link to the page with its history and peaks.
        let ink = c(n.ink);
        let playing = self.playing.map(|count| {
            let label = format!(
                "· {}",
                trf("{count} playing now", &[("count", &thousands(count))])
            );
            match telemetry::stats_url(&self.links.website) {
                Some(url) => div()
                    .id("playing-now")
                    .cursor_pointer()
                    .hover(move |s| s.text_color(ink))
                    .child(label)
                    .on_click(move |_: &ClickEvent, _, cx| cx.open_url(&url))
                    .into_any_element(),
                None => div().child(label).into_any_element(),
            }
        });
        // The official server's own count, from its status ping: suppressed when the top-bar SMP
        // button already shows it.
        let official = self
            .official_smp_address()
            .is_none()
            .then_some(self.official_players)
            .flatten()
            .map(|count| {
                div()
                    .id("official-players")
                    .cursor_pointer()
                    .hover(move |s| s.text_color(ink))
                    .child(format!(
                        "· {}",
                        trf(
                            "{count} on the official SMP",
                            &[("count", &thousands(count))]
                        )
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.go(Page::Servers);
                        cx.notify();
                    }))
            });
        let state = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .size(px(6.))
                    .bg(if prepared { t.success } else { t.warn }),
            )
            .child(
                shell::text(night::CAPTION, c(n.ink_soft))
                    .font_weight(FontWeight::MEDIUM)
                    .flex()
                    .gap(px(4.))
                    .child(what.join(" · "))
                    .children(playing)
                    .children(official),
            );
        // Never squeezed by the rows below: the ping notice can make it tall.
        let mut hero = div()
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(10.))
            .child(state)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .children(icon)
                    .child(
                        shell::text(night::DISPLAY, c(n.ink))
                            .min_w_0()
                            .truncate()
                            .child(name.to_string()),
                    ),
            )
            .children(instance.map(|i| {
                let mut line = instances_page::played_line(i);
                if let Some(total) = self.total_played_text() {
                    line.push(' ');
                    line.push_str(&total);
                }
                shell::text(night::UI, c(n.ink_soft)).child(line)
            }));
        if let Some(release) = self.home_update(tag) {
            let installing = self.installing.as_ref().filter(|(t, _)| *t == release.tag);
            let line = shell::text(night::CAPTION, c(n.muted))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().size(px(6.)).bg(c(n.accent_hi)))
                .child(trf(
                    "{version} available",
                    &[("version", update_name(release))],
                ));
            hero = hero.child(match installing {
                Some((_, p)) => line
                    .child(
                        div()
                            .w(px(120.))
                            .flex()
                            .child(progress_bar(Some(self.bar), &t)),
                    )
                    .child(crate::glass_ui::tabular(div()).child(format!("{:.0}%", p * 100.))),
                None if self.update_waits() => line.child(tr("Waiting for another download")),
                None => line.child(
                    div()
                        .id("install-update")
                        .text_color(c(n.accent_hi))
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.8))
                        .child(tr("Install"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.install_update();
                            cx.notify();
                        })),
                ),
            });
        }
        // Players who answered the first-run question before the ping existed read about it
        // once here.
        if !self.settings.ping_notice_seen && !self.collection.consent.needs_asking() {
            hero = hero.child(
                crate::plate::plate(&n)
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(16.))
                    .w_full()
                    .max_w(px(560.))
                    .child(
                        shell::text(night::UI, c(n.ink))
                            .relative()
                            .child(tr(telemetry::PING_NAME)),
                    )
                    .child(
                        shell::text(night::CAPTION, c(n.muted))
                            .relative()
                            .child(tr(telemetry::PING)),
                    )
                    .child(
                        shell::text(night::UI, c(n.accent_hi))
                            .relative()
                            .id("ping-notice-ok")
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.8))
                            .child(tr("Got it"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.settings.ping_notice_seen = true;
                                this.save_settings();
                                cx.notify();
                            })),
                    ),
            );
        }
        hero
    }

    /// Play, then what else the instance offers: its version (Horizon), its mods, its folder.
    /// `ready`: prepared, or a Java instance (its game comes with Play).
    pub(super) fn home_actions(&self, ready: bool, java: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let state = self.selected_game_state();
        if self.picker.builds.busy() && matches!(state, SelectedGameState::Idle) {
            return div().child(
                action("picker-wait", Action::Main, &t)
                    .cursor_default()
                    .child(label(tr("Getting ready…").to_string())),
            );
        }
        let any_game_active = !matches!(state, SelectedGameState::Idle);
        let is_selected_starting = matches!(state, SelectedGameState::SelectedStarting);
        let other_starting_without_home = matches!(
            state,
            SelectedGameState::OtherStarting { id }
                if !other_game_info(&self.instances.list, id).1
        );
        let other_game = match state {
            SelectedGameState::OtherRunning { id } => {
                let (name, _) = other_game_info(&self.instances.list, id);
                Some((
                    frame::RowPhase::Running,
                    other_game_label(frame::RowPhase::Running, name),
                ))
            }
            SelectedGameState::OtherStarting { id } => {
                let (name, _) = other_game_info(&self.instances.list, id);
                Some((
                    frame::RowPhase::Starting,
                    other_game_label(frame::RowPhase::Starting, name),
                ))
            }
            _ => None,
        };
        if self.preparing {
            // Play waits for the steps below it. Cancel also stops the preparer after download.
            let download = download_progress();
            let busy = match download {
                Some((done, total)) => format!(
                    "{} {:.0}%",
                    tr("Getting ready…"),
                    done as f32 * 100. / total as f32
                ),
                None => tr("Getting ready…").to_string(),
            };
            return div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    action("play", Action::Main, &t)
                        .min_w(px(260.))
                        .cursor_default()
                        .a11y_name(busy.clone())
                        .child(crate::glass_ui::tabular(label(busy))),
                )
                .children(self.prepare_job.as_ref().map(|_| {
                    action("download-cancel", Action::Quiet, &t)
                        .a11y_name(tr("Cancel"))
                        .child(label(tr("Cancel").to_string()))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.cancel_preparation();
                            cx.notify();
                        }))
                }));
        }
        let owner = if horizon_launcher::developer_offline::selected() {
            Some(true)
        } else {
            self.owner
        };
        let press = play_press(
            ready,
            owner,
            self.preparing || any_game_active || self.pending_build_import.is_some(),
        );
        let mut play = if let Some((phase, status)) = other_game {
            let dot = match phase {
                frame::RowPhase::Running => t.success,
                frame::RowPhase::Starting => t.warn,
            };
            action("play", Action::Main, &t)
                .min_w(px(180.))
                .max_w(px(360.))
                .overflow_hidden()
                .child(div().flex_none().size(px(6.)).bg(dot))
                .a11y_name(status.clone())
                .child(label(status).min_w_0().truncate())
        } else {
            let shown = match state {
                // The step a start is on, once it said one.
                SelectedGameState::SelectedStarting => {
                    self.play_step.now().unwrap_or(tr("Starting")).to_owned()
                }
                SelectedGameState::SelectedRunning { .. } => tr("Running").to_string(),
                _ => tr(play_label(press, owner)).to_string(),
            };
            action("play", Action::Main, &t)
                .min_w(px(180.))
                .child(
                    div()
                        .relative()
                        .child(blocks::icon("play", 20., c(t.night.on_accent))),
                )
                .a11y_name(shown.clone())
                .child(label(shown))
        };
        match press {
            PlayPress::Nothing => play = disabled(play),
            PlayPress::Play => {
                play = play.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.picker.open = false;
                    this.play();
                    cx.notify();
                }))
            }
            PlayPress::PrepareThenPlay => {
                play = play.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.picker.open = false;
                    this.prepare_and_play();
                    cx.notify();
                }))
            }
        }
        let folder = self.selected_instance().map(|i| i.home.clone());
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .child(play)
            .children(
                ((is_selected_starting || other_starting_without_home)
                    && self.pre_launch_stoppable())
                .then(|| {
                    action("pre-launch-cancel", Action::Quiet, &t)
                        .a11y_name(tr("Cancel"))
                        .child(label(tr("Cancel").to_string()))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.stop_pre_launch();
                            cx.notify();
                        }))
                }),
            )
            // Horizon's versions don't apply to a Java instance.
            .children((!java).then(|| self.picker(cx)))
            .child(
                action("home-mods", Action::Quiet, &t)
                    .a11y_name(tr("Mods"))
                    .child(label(tr("Mods").to_string()))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.go(Page::Mods);
                        cx.notify();
                    })),
            )
            .children(folder.map(|home| {
                action("home-folder", Action::Quiet, &t)
                    .a11y_name(tr("Folder"))
                    .child(label(tr("Folder").to_string()))
                    .on_click(move |_, _, cx| {
                        let _ = std::fs::create_dir_all(&home);
                        crate::glass_toast::open(cx, &home);
                    })
            }))
    }

    /// The card beside the hero, for a Horizon version: a line from a release's notes, and
    /// joining a friend with their invite code.
    pub(super) fn home_card(&self, tag: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let n = t.night;
        let summary = match &self.releases {
            Load::Ready(list) => list
                .iter()
                .find(|r| r.tag == tag)
                // A Nightly's notes name its build, nothing a player reads for.
                .filter(|r| r.nightly.is_none())
                .and_then(|r| backend::notes_summary(&r.body)),
            _ => None,
        };
        let heading = |s: &str| {
            shell::text(night::CAPTION, c(n.muted))
                .relative()
                .font_weight(FontWeight::SEMIBOLD)
                .child(tr(s).to_string())
        };
        let mut card = crate::plate::plate(&n)
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(8.))
            .w(px(360.))
            .p(px(20.));
        if let Some(line) = summary {
            card = card
                .child(heading("What's new"))
                .child(
                    shell::text(night::UI, c(n.ink))
                        .relative()
                        .font_weight(FontWeight::BOLD)
                        .child(
                            horizon_launcher::nightly::label(tag)
                                .or_else(|| horizon_launcher::build_import::label(tag))
                                .unwrap_or_else(|| tag.trim_start_matches('v').to_string()),
                        ),
                )
                .child(
                    shell::text(night::CAPTION, c(n.ink_soft))
                        .relative()
                        .line_clamp(3)
                        .child(line),
                )
                .child(
                    div()
                        .relative()
                        .my(px(8.))
                        .h(px(1.))
                        .bg(alpha(n.stroke, n.rule_alpha)),
                );
        }
        card.child(heading("Join a friend"))
            .child(self.friend_box(self.can_start(tag), cx))
    }

    /// The invite code field and Join.
    fn friend_box(&self, can_play: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let n = t.night;
        let focused = self.friend_focused;
        let field = div()
            .id("friend-code")
            .track_focus(&self.friend_focus)
            .child(crate::pad_nav::field(&self.friend_focus))
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h(px(theme::CONTROL))
            .px(px(12.))
            .overflow_hidden()
            .rounded(px(night::RADIUS_CONTROL))
            .bg(if focused {
                alpha(n.accent_hi, 0.14)
            } else {
                alpha(n.page, 0.6)
            })
            .font_family(theme::MONO)
            .text_size(px(12.))
            .cursor_text()
            .child(line_edit::content(
                &self.friend_code,
                &t,
                focused,
                false,
                false,
                tr("Paste an invite code"),
            ))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                window.focus(&this.friend_focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match line_edit::handle(&mut this.friend_code, ev, cx) {
                    line_edit::Key::Pass => return,
                    line_edit::Key::Enter => this.join_friend(),
                    line_edit::Key::Escape => window.blur(cx),
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        let field = crate::a11y::text_input(
            "friend-code",
            field,
            tr("Paste an invite code"),
            self.friend_code.text().to_string(),
        );
        let field = line_edit::mouse(field, cx, |this| &mut this.friend_code);
        let valid = horizon_friends::invite::parse(self.friend_code.text()).is_some();
        let mut join = action("join-friend", Action::Raised, &t)
            .a11y_name(tr("Join"))
            .child(label(tr("Join").to_string()));
        if can_play && valid {
            join = join.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.join_friend();
                cx.notify();
            }));
        } else {
            join = disabled(join);
        }
        div()
            .relative()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(field)
            .child(join)
    }
}

impl Launcher {
    /// How long the download under way has left, from its pace since it was first seen: none
    /// for its first seconds, or without one.
    pub(super) fn download_left(&mut self) -> Option<Duration> {
        if getting_ready_preview() {
            return Some(Duration::from_secs(70));
        }
        let Some((done, total)) = horizon_launcher::mojang::progress() else {
            self.download_seen = None;
            return None;
        };
        let (since, from) = match self.download_seen {
            // A new download (Java's after the game's) starts counting again.
            Some(seen) if seen.1 <= done => seen,
            _ => {
                self.download_seen = Some((Instant::now(), done));
                return None;
            }
        };
        time_left(since.elapsed(), from, done, total)
    }

    /// Under Play while it prepares: a bar, what is happening and the time left, and the steps,
    /// the one under way lit, those done ticked. `version`: the Minecraft it downloads.
    pub(super) fn steps(&self, version: &str, left: Option<Duration>) -> Div {
        let t = self.theme;
        let n = t.night;
        let preparation = Preparation::current();
        let now = preparation.step;
        let doing = preparation.label(version, self.prepare_log.back());
        let left = left.map(|d| match d.as_secs().div_ceil(60) {
            0 | 1 => tr("about a minute left").to_string(),
            m => trf("about {n} min left", &[("n", &m.to_string())]),
        });
        // Play is the last step when it was pressed, not Prepare.
        let play = self.play_when_prepared.is_some();
        let pill = |name: &str, state: std::cmp::Ordering| {
            let (mark, color) = match state {
                std::cmp::Ordering::Less => (
                    Some(blocks::icon("check", 12., c(n.success))),
                    c(n.ink_soft),
                ),
                std::cmp::Ordering::Equal => (None, c(n.ink)),
                std::cmp::Ordering::Greater => (None, c(n.muted)),
            };
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(match mark {
                    Some(icon) => icon.into_any_element(),
                    None => div()
                        .size(px(6.))
                        .bg(if state == std::cmp::Ordering::Equal {
                            c(n.accent_hi)
                        } else {
                            alpha(n.muted, 0.5).into()
                        })
                        .into_any_element(),
                })
                .child(
                    shell::text(night::CAPTION, color)
                        .font_weight(FontWeight::MEDIUM)
                        .child(tr(name).to_string()),
                )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .max_w(px(620.))
            .child(
                div()
                    .flex()
                    .child(progress_bar(preparation.fraction().map(|f| (f, f)), &t)),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        crate::glass_ui::tabular(shell::text(night::CAPTION, c(n.ink_soft)))
                            .min_w_0()
                            .truncate()
                            .child(doing),
                    )
                    .children(left.map(|l| {
                        crate::glass_ui::tabular(shell::text(night::CAPTION, c(n.muted)))
                            .flex_none()
                            .child(l)
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(16.))
                    .children(
                        backend::PrepareStep::ALL
                            .iter()
                            .map(|s| pill(s.name(), s.cmp(&now))),
                    )
                    .children(play.then(|| pill("Play", std::cmp::Ordering::Greater))),
            )
    }
}

/// `HORIZON_LAUNCHER_PAGE=getting-ready` opens Home as if Play had been pressed on a version that
/// downloads from Mojang, a third of the way through: for screenshots, nothing runs.
/// `HORIZON_LAUNCHER_PAGE=getting-ready-live` (debug builds only) animates the preview progress
/// continuously for before/after motion captures.
pub(super) fn getting_ready_preview() -> bool {
    static PREVIEW: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PREVIEW.get_or_init(|| {
        let page = std::env::var("HORIZON_LAUNCHER_PAGE");
        page.as_deref() == Ok("getting-ready")
            || (cfg!(debug_assertions) && page.as_deref() == Ok("mod-step-prepare"))
    }) || getting_ready_live()
}

/// `HORIZON_LAUNCHER_PAGE=getting-ready-live` (debug builds only) animates the preview progress.
pub(super) fn getting_ready_live() -> bool {
    static LIVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(debug_assertions)
        && *LIVE.get_or_init(|| {
            std::env::var("HORIZON_LAUNCHER_PAGE").as_deref() == Ok("getting-ready-live")
        })
}

/// One sample for both the label and the bar on Home and the native build card.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Preparation {
    pub step: backend::PrepareStep,
    pub download: Option<(usize, usize)>,
}

impl Preparation {
    pub fn current() -> Self {
        Self {
            step: backend::prepare_step(),
            download: download_progress(),
        }
    }

    pub fn label(self, version: &str, last: Option<&String>) -> String {
        // The app's setup says what it downloads, and how much of everything is done.
        if cfg!(target_os = "android") {
            return last.cloned().unwrap_or_default();
        }
        match (self.download, self.step) {
            (Some((done, total)), backend::PrepareStep::Files) => trf(
                "Downloading Minecraft {version} from Mojang · {done} of {total} files",
                &[
                    ("version", version),
                    ("done", &thousands(done as u64)),
                    ("total", &thousands(total as u64)),
                ],
            ),
            (Some((done, total)), _) => trf(
                "Downloading from Mojang · {done} of {total} files",
                &[
                    ("done", &thousands(done as u64)),
                    ("total", &thousands(total as u64)),
                ],
            ),
            (None, _) => last.cloned().unwrap_or_default(),
        }
    }

    pub fn fraction(self) -> Option<f32> {
        self.download
            .map(|(done, total)| done as f32 / total as f32)
    }
}

/// The download under way, files done of how many.
pub(super) fn download_progress() -> Option<(usize, usize)> {
    horizon_launcher::mojang::progress().or_else(|| {
        if getting_ready_live() && !crate::motion::still() {
            const TOTAL: usize = 5160;
            const CYCLE_SECS: f32 = 10.0;
            static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
            let t =
                (START.get_or_init(Instant::now).elapsed().as_secs_f32() % CYCLE_SECS) / CYCLE_SECS;
            Some((((t * TOTAL as f32).round() as usize).min(TOTAL), TOTAL))
        } else {
            getting_ready_preview().then_some((1754, 5160))
        }
    })
}

/// The time `total - done` files take at the pace of `done - from` in `spent`: none for the
/// first 5 s, or before a file is done.
fn time_left(spent: Duration, from: usize, done: usize, total: usize) -> Option<Duration> {
    (spent >= Duration::from_secs(5) && done > from)
        .then(|| spent.mul_f64(total.saturating_sub(done) as f64 / (done - from) as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_left_follows_the_pace_since_first_seen() {
        let s = Duration::from_secs;
        assert_eq!(time_left(s(10), 100, 600, 3100), Some(s(50)));
        assert_eq!(time_left(s(4), 100, 600, 3100), None, "too early");
        assert_eq!(time_left(s(10), 600, 600, 3100), None, "nothing done yet");
        assert_eq!(time_left(s(10), 0, 50, 50), Some(s(0)));
    }

    #[test]
    fn steps_run_in_their_order() {
        use backend::PrepareStep::*;
        assert_eq!(backend::PrepareStep::ALL, [Files, Java, Sounds, Prepare]);
        for s in backend::PrepareStep::ALL {
            assert_eq!(backend::PrepareStep::ALL[s as usize], s);
        }
    }
}
