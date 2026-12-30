//! Both Home looks use the same list, worker and cancellation rules. Each job
//! owns its receiver; an old probe cannot overwrite a more recent suggestion.
use super::*;
use horizon_launcher::instances::picker::{self, Choice, Event, Offer, Request, Stop};
use std::sync::mpsc::TryRecvError;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Builds {
    probe: Option<Probe>,
    running: Option<Running>,
    error: Option<String>,
}

struct Probe {
    instance: String,
    fingerprint: (String, u64),
    outdated: bool,
    stop: Arc<Stop>,
    result: Option<Receiver<Option<Offer>>>,
    offer: Option<Offer>,
}

impl Drop for Probe {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

struct Running {
    id: String,
    tag: String,
    download: bool,
    stop: Arc<Stop>,
    events: Receiver<Event>,
    status: String,
    stopping: bool,
}

impl Running {
    fn cancel(&mut self) {
        if self.stop.cancel() {
            self.stopping = true;
            native_mods::cancel();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Builds {
    pub(super) fn invalidate(&mut self) {
        self.probe = None;
    }

    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub(super) fn select(&mut self, id: &str) {
        self.error = None;
        self.invalidate();
        if let Some(job) = self.running.as_mut().filter(|job| job.id != id) {
            job.cancel();
        }
    }
}

impl Launcher {
    fn version_choices(&self) -> Vec<Choice> {
        let mut choices = self
            .installed
            .iter()
            .map(|tag| Choice {
                tag: tag.clone(),
                minecraft: self.minecraft_of_tag(tag).map(str::to_owned),
                installed: true,
            })
            .collect::<Vec<_>>();
        if let Load::Ready(list) = &self.releases {
            let groups = horizon_launcher::version_groups::groups(list);
            for release in list {
                let tag = &release.tag;
                if release.withdrawn
                    || release.asset.is_none()
                    || choices.iter().any(|c| &c.tag == tag)
                {
                    continue;
                }
                let minecraft = self.minecraft_of_tag(tag);
                if !self.settings.show_outdated_versions
                    && !self.keep_version_row(tag)
                    && groups
                        .as_ref()
                        .is_some_and(|g| minecraft != Some(g.current.minecraft.as_str()))
                {
                    continue;
                }
                choices.push(Choice {
                    tag: tag.clone(),
                    minecraft: minecraft.map(str::to_owned),
                    installed: false,
                });
            }
        }
        choices
    }

    pub(super) fn refresh_suggestion(&mut self) {
        if self.picker.builds.busy() {
            return;
        }
        let Some(instance) = self.selected_instance().filter(|i| i.java.is_none()) else {
            self.picker.builds.invalidate();
            return;
        };
        let current = self.selected().cloned();
        let fingerprint = native_status::picker_fingerprint(&instance.home, current.as_deref());
        let outdated = self.settings.show_outdated_versions;
        if self.picker.builds.probe.as_ref().is_some_and(|p| {
            p.instance == instance.id && p.fingerprint == fingerprint && p.outdated == outdated
        }) {
            return;
        }
        let choices = self.version_choices();
        let home = instance.home.clone();
        let (send, receive) = channel();
        let stop = Arc::new(Stop::default());
        self.picker.builds.probe = Some(Probe {
            instance: instance.id.clone(),
            fingerprint,
            outdated,
            stop: stop.clone(),
            result: Some(receive),
            offer: None,
        });
        std::thread::spawn(move || {
            let _ = send.send(picker::suggest(&home, &choices, current.as_deref(), &stop));
        });
    }

    fn choose_version(&mut self, id: &str, choice: Choice, offer: Option<Offer>) {
        self.picker.open = false;
        if self.picker.builds.busy() {
            return;
        }
        if self.preparing
            || self.installing.is_some()
            || self.native_step.is_some()
            || self.native_tools_install.is_some()
            || self.pending_build_import.is_some()
            || self.importing_build
            || !self.install_queue.is_empty()
            || !self.removing.is_empty()
        {
            self.picker.builds.error = Some(
                tr("Wait for the current version operation to finish, then choose again.").into(),
            );
            return;
        }
        let Some(instance) = self
            .selected_instance()
            .filter(|i| i.id == id && i.java.is_none())
            .cloned()
        else {
            return;
        };
        if self.held_waits_for_game(id) {
            self.picker.builds.error =
                Some(tr("A game is running or starting. Update once it is closed.").into());
            return;
        }
        let request = Request {
            instance,
            current: self.selected().cloned(),
            choice,
            offer,
        };
        let stop = Arc::new(Stop::default());
        let (send, events) = channel();
        let messages = self.tx.clone();
        native_mods::arm_cancel();
        self.picker.builds = Builds {
            running: Some(Running {
                id: id.into(),
                tag: request.choice.tag.clone(),
                download: !request.choice.installed,
                stop: stop.clone(),
                events,
                status: tr("Checking enabled mods…").into(),
                stopping: false,
            }),
            ..Default::default()
        };
        std::thread::spawn(move || {
            let result = request.run(&stop, &send, &messages);
            let _ = send.send(Event::Finished(result));
        });
    }

    pub(super) fn poll_picker(&mut self) -> bool {
        let mut changed = false;
        if let Some(probe) = &mut self.picker.builds.probe {
            if let Some(rx) = &probe.result {
                match rx.try_recv() {
                    Ok(offer) => {
                        probe.offer = offer;
                        probe.result = None;
                        changed = true;
                    }
                    Err(TryRecvError::Disconnected) => probe.result = None,
                    Err(TryRecvError::Empty) => (),
                }
            }
        }
        if !self.picker.builds.busy() {
            return changed;
        }
        let selected = self.selected_instance().map(|i| i.id.clone());
        let job = self.picker.builds.running.as_mut().unwrap();
        if selected.as_ref() != Some(&job.id) {
            job.cancel();
        }
        let result = loop {
            match job.events.try_recv() {
                Ok(Event::Progress(line)) => {
                    job.status = line;
                    changed = true;
                }
                Ok(Event::Ready(ready)) => {
                    if !job.stopping {
                        let _ = ready.send(());
                    }
                }
                Ok(Event::Finished(result)) => break result,
                Err(TryRecvError::Empty) => return changed,
                Err(TryRecvError::Disconnected) => {
                    break Err(tr("The version change stopped unexpectedly.").into())
                }
            }
        };
        let current = !job.stopping && selected.as_ref() == Some(&job.id);
        let finished = current && result.is_ok();
        if current {
            self.picker.builds.error = result.err();
        }
        let target = job.tag.clone();
        let download = job.download;
        self.picker.builds.running = None;
        backend::forget_prepared();
        self.refresh_installed();
        self.reload_instances();
        if let Some(id) = selected.filter(|id| {
            finished
                && self.selected_instance().is_some_and(|i| i.id == *id)
                && self.held_builds().is_some_and(|(_, to)| to == target)
        }) {
            self.ask_held(id);
        } else if download && self.installed.contains(&target) {
            // Publishing a new build can hold other modded instances too.
            self.check_held();
        }
        self.start_next_install();
        true
    }

    pub(super) fn picker_notice(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let card = |line: String| {
            let (panel, message) = if t.glass {
                use horizon_theme::glass::{ink, radius};
                (
                    crate::glass::plate(radius::PANEL),
                    glass_ui::text(14., FontWeight::NORMAL, ink::FULL),
                )
            } else {
                (plate(&t), text(theme::UI).text_color(t.ink))
            };
            panel
                .flex()
                .items_center()
                .gap(px(12.))
                .p(px(16.))
                .child(glass_ui::tabular(message).flex_1().min_w_0().child(line))
        };
        let state = &self.picker.builds;
        if let Some(job) = &state.running {
            let status = if job.stopping {
                tr("Cancelling…")
            } else {
                &job.status
            };
            return Some(
                card(format!("{} · {status}", job.tag)).when(!job.stopping, |d| {
                    d.child(
                        button("pick-cancel", "Cancel", Kind::Secondary, &t).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                if let Some(job) = &mut this.picker.builds.running {
                                    job.cancel();
                                }
                                cx.notify();
                            },
                        )),
                    )
                }),
            );
        }
        if let Some(error) = &state.error {
            let notice = if t.glass {
                glass_home::play_notice(error.clone(), &t)
            } else {
                notice(error.clone(), &t)
            };
            return Some(notice.child(
                button("pick-dismiss", "Dismiss", Kind::Secondary, &t).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.picker.builds.error = None;
                        cx.notify();
                    },
                )),
            ));
        }
        let probe = state.probe.as_ref()?;
        let offer = probe.offer.clone()?;
        let id = probe.instance.clone();
        let message = trf(
            "{version} fits all your enabled mods. Keep the same mod files and switch?",
            &[("version", &offer.choice.tag)],
        );
        let action = if offer.choice.installed {
            "Prepare and switch"
        } else {
            "Download and switch"
        };
        Some(card(message).child(
            button("pick-suggestion", action, Kind::Secondary, &t).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.choose_version(&id, offer.choice.clone(), Some(offer.clone()));
                    cx.notify();
                },
            )),
        ))
    }

    pub(super) fn version_menu(
        &self,
        below: f32,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let instance = self
            .selected_instance()
            .filter(|i| self.picker.open && i.java.is_none())?;
        let t = self.theme;
        let mut rows = div().id("pick-list").max_h(px(240.)).overflow_y_scroll();
        for choice in self.version_choices() {
            let id = instance.id.clone();
            let selected = self.selected() == Some(&choice.tag);
            let label = if selected {
                tr("In use")
            } else if choice.installed {
                tr("Installed")
            } else {
                tr("Download and switch")
            };
            let note = match &choice.minecraft {
                Some(mc) => format!("{mc} · {label}"),
                None => label.to_owned(),
            };
            let key = SharedString::from(format!("pick-{}", choice.tag));
            let item = if t.glass {
                glass_ui::menu_item(key, choice.tag.clone().into(), note, false, &t)
            } else {
                keyboard(div().id(key), &t)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .h(px(38.))
                    .px(px(10.))
                    .rounded(px(theme::RADIUS))
                    .text_size(px(theme::CAPTION.px))
                    .text_color(t.ink)
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.plate_soft))
                    .child(div().min_w_0().truncate().child(choice.tag.clone()))
                    .child(div().flex_none().text_color(t.muted).child(note))
            };
            rows = rows.child(
                item.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.choose_version(&id, choice.clone(), None);
                    cx.notify();
                })),
            );
        }
        let menu = if t.glass {
            glass_ui::popover(360.)
        } else {
            div()
                .w(px(360.))
                .p(px(6.))
                .rounded(px(theme::night::RADIUS_CONTROL))
                .bg(t.surface)
                .flex()
                .flex_col()
        };
        let menu = menu
            .absolute()
            .top(px(below + 6.))
            .left_0()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.picker.open = false;
                this.menu_closed_at = Some(event.position);
                cx.notify();
            }))
            .child(rows)
            .child(div().my(px(6.)).h(px(1.)).bg(t.rule))
            .child(
                button("manage", "Manage versions", Kind::Secondary, &t).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.go(Page::Versions);
                        this.picker.open = false;
                        cx.notify();
                    },
                )),
            );
        Some(gpui::deferred(menu).with_priority(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[gpui::test]
    fn picker_lists_downloads_and_cancels_a_ready_switch_when_selection_changes(
        cx: &mut gpui::TestAppContext,
    ) {
        const CHILD: &str = "HORIZON_PICKER_WINDOW_TEST";
        if std::env::var_os(CHILD).is_none() {
            let root = tempfile::tempdir().unwrap();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child.args([
                "--include-ignored",
                "--exact",
                "version_picker::tests::picker_lists_downloads_and_cancels_a_ready_switch_when_selection_changes",
            ]);
            for name in [
                "HORIZON_HOME",
                "HORIZON_LAUNCHER_HOME",
                "HORIZON_LAUNCHER_LOCATION_FILE",
                "XDG_DATA_HOME",
                "XDG_CONFIG_HOME",
                "HORIZON_LAUNCHER_TRASH",
                "HORIZON_LAUNCHER_CLIPBOARD",
                "HORIZON_LAUNCHER_DESKTOP",
            ] {
                child.env(name, root.path().join(name));
            }
            child
                .env(CHILD, "1")
                .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
                .env("HORIZON_NO_AUDIO", "1")
                .env("HORIZON_DIST", "offline");
            assert!(child.status().unwrap().success());
            return;
        }
        let local = "nightly-2026-11-20-abcd123";
        let other = instances::create("Other", None).unwrap();
        let dir = backend::version_dir(local);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".installed"), "").unwrap();
        fs::write(
            dir.join(if cfg!(windows) {
                "horizon-client.exe"
            } else {
                "horizon-client"
            }),
            "client",
        )
        .unwrap();
        let resources = backend::resources(local);
        fs::create_dir_all(&resources).unwrap();
        for file in ["horizon-resources.json", "registries.json"] {
            fs::write(resources.join(file), "{}").unwrap();
        }
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, _| {
            let release = |tag: &str, withdrawn: bool, available: bool| Release {
                tag: tag.into(),
                name: tag.into(),
                body: String::new(),
                date: String::new(),
                time: String::new(),
                asset: available.then(|| (String::new(), 10)),
                withdrawn,
                prerelease: false,
                nightly: None,
                minecraft: Some("26.4.1".into()),
            };
            this.releases = Load::Ready(vec![
                release(local, false, true),
                release("v0.2.1", true, true),
                release("v0.2.2", false, false),
                release("v0.2.3", false, true),
            ]);
            this.refresh_installed();
            let choices = this.version_choices();
            assert_eq!(
                choices
                    .iter()
                    .map(|c| (c.tag.as_str(), c.installed))
                    .collect::<Vec<_>>(),
                [(local, true), ("v0.2.3", false)]
            );
            this.native_tools_install = Some((
                other.id.clone(),
                Some(local.into()),
                native_mods::BackUp::Ask,
            ));
            this.choose_version(instances::DEFAULT, choices[0].clone(), None);
            assert!(
                !this.picker.builds.busy(),
                "the tools retry still owns the build"
            );
            assert_eq!(this.native_tools_install.take().unwrap().0, other.id);
            assert!(!this.min_launcher_activity().busy());
            this.choose_version(instances::DEFAULT, choices[0].clone(), None);
            let recv = |this: &Launcher| {
                this.picker
                    .builds
                    .running
                    .as_ref()
                    .unwrap()
                    .events
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
            };
            let ready = loop {
                match recv(this) {
                    Event::Progress(_) => (),
                    Event::Ready(reply) => break reply,
                    Event::Finished(result) => panic!("worker ended before commit: {result:?}"),
                }
            };
            assert!(
                this.min_launcher_activity().busy(),
                "a required launcher restart must wait for the picker to publish or cancel"
            );
            // A press from a tools card drawn before the switch must neither
            // claim the continuation nor erase the reason to offer it again.
            let retry = (
                other.id.clone(),
                Some(local.to_owned()),
                native_mods::BackUp::Ask,
            );
            this.native_failed_request = Some(retry.clone());
            this.native_error = Some("missing tools".into());
            assert!(!this.begin_tools_install());
            assert!(this.native_tools_install.is_none());
            assert!(this.native_failed_request.as_ref() == Some(&retry));
            assert_eq!(this.native_error.as_deref(), Some("missing tools"));
            let manifest = resources.join("horizon-resources.json");
            let previous = fs::read(&manifest).unwrap();
            assert!(!this.prepare_again(local.into(), None));
            assert_eq!(fs::read(manifest).unwrap(), previous);
            this.select_instance(&other);
            let _ = ready.send(());
            assert!(matches!(recv(this), Event::Finished(Err(_))));
            for id in [instances::DEFAULT, &other.id] {
                assert_eq!(instances::find(id).unwrap().version, None);
            }
        });
    }
}
