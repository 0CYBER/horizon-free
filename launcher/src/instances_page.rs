//! Instances in the window (`horizon_launcher::instances`): the sidebar's list, by group, and the
//! dialog that makes one (empty, or a copy of the selected one) or changes its name, group and
//! icon.
use super::*;
use crate::a11y::A11yName;
use gpui::RenderImage;
use horizon_launcher::instances::{self, Icon, Instance, Kind as InstanceKind};
use servers_page::Field;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// Textures offered as icons, when the player's prepared files hold them: block faces and items
/// that read well at sidebar size.
pub(super) const TEXTURES: [&str; 24] = [
    "grass_block_side",
    "oak_planks",
    "oak_log",
    "cobblestone",
    "bricks",
    "bookshelf",
    "crafting_table_front",
    "tnt_side",
    "sand",
    "snow",
    "ice",
    "obsidian",
    "netherrack",
    "end_stone",
    "glowstone",
    "diamond_ore",
    "diamond",
    "emerald",
    "apple",
    "ender_pearl",
    "iron_pickaxe",
    "diamond_sword",
    "bow",
    "book",
];

/// Colours offered as icons: Horizon's accent and a few that sit beside it in both themes.
const COLOURS: [&str; 8] = [
    "#5b3fd6", "#3f7fd6", "#2f9e8f", "#4f9e2f", "#c9a227", "#d9732f", "#c4405a", "#7d7591",
];

/// The dialog: a new instance (`editing` None) or one being changed. Its name and group are the
/// text fields `Field::InstanceName` and `Field::InstanceGroup`.
pub(super) struct InstanceDialog {
    pub(super) editing: Option<String>,
    /// A new instance copies the selected one's worlds, options and packs.
    pub(super) copy: bool,
    pub(super) icon: Option<Icon>,
    /// A picture chosen since it opened (None in it: the instance's is removed on Save).
    pub(super) picture: Option<Option<instance_icons::Chosen>>,
    pub(super) error: Option<String>,
    pub(super) busy: bool,
    /// Horizon, or the Java game it plays.
    pub(super) java: new_instance::JavaChoice,
    /// The Horizon version it keeps (`Instance::version`); None follows the launcher's.
    pub(super) pin: Option<String>,
    /// The builds "latest" follows (`Instance::channel`); a new instance starts on Stable.
    pub(super) channel: instances::Channel,
    /// The loader logo `picture` was made from, when it was one.
    pub(super) logo: Option<&'static str>,
    /// The sheet was closed with edits not saved: asking whether to drop them.
    pub(super) discarding: bool,
    /// Duplicate is copying this instance.
    pub(super) copying: bool,
    /// A Java instance's maximum memory as set in the sheet, kept with Save: None until changed.
    pub(super) memory: Option<u32>,
}

/// The instances and their icons as images, kept between frames.
#[derive(Default)]
pub(super) struct Instances {
    pub(super) list: Vec<Instance>,
    /// How long they were all played together, with the removed ones.
    pub(super) total_played: std::time::Duration,
    /// The default instance's name while it is removed: the new-instance dialog offers it back.
    pub(super) removed: Option<String>,
    pub(super) dialog: Option<InstanceDialog>,
    /// A new-instance dialog just closed, drawn on while it eases out ([`Instances::close_dialog`]).
    pub(super) leaving: Option<InstanceDialog>,
    /// The instance whose Delete is waiting for its confirmation, and why the last one failed.
    confirm_delete: Option<String>,
    delete_error: Option<String>,
    /// Textures, pictures and marks as images, by name and size in device pixels.
    pub(super) icons: HashMap<(String, u32), Option<Arc<RenderImage>>>,
    /// Mojang's versions, for a new Java instance.
    pub(super) versions: new_instance::VersionList,
}

impl Instances {
    /// Closes the dialog. A new instance's dialog is kept a moment, to ease out as it came in;
    /// the instance sheet (editing) closes at once.
    pub(super) fn close_dialog(&mut self) {
        if let Some(d) = self.dialog.take() {
            if d.editing.is_none() {
                self.leaving = Some(d);
            }
        }
    }

    pub(super) fn location_busy(&self) -> bool {
        self.dialog.as_ref().is_some_and(|d| d.busy)
    }
}

/// A registry pack can open on Home only if its exact folder has a unique instance ID.
/// The Modpacks page can still launch copies by folder when their saved IDs are shared.
pub(super) fn registry_pack_on_home<'a>(list: &'a [Instance], work: &Path) -> Option<&'a Instance> {
    let instance = list
        .iter()
        .find(|i| i.kind == InstanceKind::Pack && i.work == work && i.matches_home_id(&i.id))?;
    (list.iter().filter(|i| i.id == instance.id).count() == 1).then_some(instance)
}

impl Launcher {
    pub(super) fn reload_instances(&mut self) {
        self.instances.list = instances::list();
        self.instances.total_played = instances::total_played();
        self.instances.removed = instances::removed_default();
        // A picture may have come or gone with the change.
        self.instances
            .icons
            .retain(|(key, _), _| !key.starts_with("picture:"));
    }

    /// The instance Play starts.
    pub(super) fn selected_instance(&self) -> Option<&Instance> {
        let id = self
            .settings
            .instance
            .as_deref()
            .unwrap_or(instances::DEFAULT);
        let list = &self.instances.list;
        list.iter().find(|i| i.matches_home_id(id)).or_else(|| {
            // A missing selection must not make a renamed pack copy the Home fallback.
            list.iter().find(|i| i.matches_home_id(&i.id))
        })
    }

    /// The installed build this instance plays.
    pub(super) fn version_of(&self, instance: &Instance) -> Option<&String> {
        let tag = instance.installed_version(&self.installed, self.settings.selected.as_deref())?;
        self.installed.iter().find(|installed| **installed == tag)
    }

    /// Use an installed build for the instance Play starts and refresh its displayed pin.
    pub(super) fn use_version_for(&mut self, id: &str, tag: &str) -> Result<(), String> {
        // The newest build, for an instance held back from it: its question, not a silent move.
        let to = self
            .instances
            .list
            .iter()
            .find(|i| i.id == id)
            .and_then(|i| i.held_back(&self.installed, self.settings.selected.as_deref()))
            .map(|(_, to)| to);
        if to.as_deref() == Some(tag) {
            if self.held_waits_for_game(id) {
                return Err(tr("A game is running or starting. Update once it is closed.").into());
            }
            self.ask_held(id.to_owned());
            return Ok(());
        }
        instances::use_version_for(id, tag)?;
        self.reload_instances();
        Ok(())
    }

    pub(super) fn select_instance(&mut self, instance: &Instance) {
        // A native build's warning names the mods of the instance it was opened for.
        self.pending_consent = None;
        self.settings.instance =
            (instance.kind != InstanceKind::Default).then(|| instance.id.clone());
        self.save_settings();
    }

    pub(super) fn open_registry_pack_home(&mut self, work: &Path) {
        if let Some(instance) = registry_pack_on_home(&self.instances.list, work).cloned() {
            self.select_instance(&instance);
            self.go(Page::Play);
            self.mods_load();
        } else {
            self.show_modpack(None);
        }
    }

    /// A texture from the selected version's prepared files, its first frame, drawn as pixels.
    pub(super) fn texture_image(&mut self, name: &str, size: f32) -> Option<Arc<RenderImage>> {
        let tag = self.selected().filter(|t| backend::is_prepared(t))?.clone();
        let scale = self.scale;
        self.instances
            .icons
            .entry((name.to_string(), (size * scale) as u32))
            .or_insert_with(|| {
                let path = Icon::Texture(name.into()).texture(&backend::resources(&tag))?;
                let png = image::open(path).ok()?.to_rgba8();
                let w = png.width() as usize;
                // An animated texture is its frames one under another: the first is square.
                let texels: Vec<[u8; 4]> = png.pixels().take(w * w).map(|p| p.0).collect();
                Some(art::bake(&texels, w, w, size / w as f32, scale))
            })
            .clone()
    }

    /// An instance's icon, `size` points square (`instance_icons.rs` says which).
    pub(super) fn instance_icon(&mut self, instance: &Instance, size: f32) -> AnyElement {
        let t = self.theme;
        if let Some(picture) = self.instance_picture(instance, size) {
            return instance_icons::centred(picture, size, self.scale).into_any_element();
        }
        let framed = |d: Div| {
            d.flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(size))
        };
        match &instance.icon {
            Some(Icon::Colour(hex)) => {
                let rgb = u32::from_str_radix(&hex[1..], 16).unwrap_or(0);
                return framed(div().bg(gpui::rgb(rgb)))
                    .child(
                        blocks::pixel((size * 0.42).round(), FontWeight::BOLD)
                            .text_color(gpui::white())
                            .child(initial(&instance.name)),
                    )
                    .into_any_element();
            }
            Some(Icon::Texture(name)) => {
                if let Some(image) = self.texture_image(name, size - 8.) {
                    return framed(div().bg(t.well))
                        .child(gpui::img(image).size(px(size - 8.)))
                        .into_any_element();
                }
            }
            None => {
                if let Some(mark) = self.instance_mark(instance, size) {
                    return instance_icons::centred(mark, size, self.scale).into_any_element();
                }
            }
        }
        blocks::slot(None, &instance.name, size, 0., &t).into_any_element()
    }

    /// The sidebar's instances: those without a group, then each group under its name.
    pub(super) fn instance_items(
        &mut self,
        heading: impl Fn(String) -> Div,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = self.theme;
        let selected = self.selected_instance().map(|i| i.id.clone());
        let on_packs = self.page == Page::Mods && self.mods.on_modpacks();
        let mut out = Vec::new();
        let mut group_key: Option<String> = None;
        for i in self.instances.list.clone() {
            let key = i.group.as_deref().map(str::to_lowercase);
            if key != group_key {
                group_key = key;
                if let Some(g) = &i.group {
                    out.push(heading(g.to_uppercase()).into_any_element());
                }
            }
            let tag = self.version_of(&i).cloned();
            let prepared = tag.as_deref().is_some_and(backend::is_prepared);
            let (open, sub) = match i.kind {
                InstanceKind::Default | InstanceKind::Own => (
                    self.page == Page::Play && selected.as_ref() == Some(&i.id),
                    match (&i.java, &tag, &i.version) {
                        (Some(java), _, _) => java_line(java),
                        (None, None, Some(own)) => {
                            trf("{version} is not installed", &[("version", own)])
                        }
                        (None, None, None) => tr("No version installed").into(),
                        (None, Some(tag), _)
                            if horizon_launcher::developer_install::uses_developer(tag) =>
                        {
                            horizon_launcher::developer_install::instance_status(tag, prepared)
                                .unwrap_or_default()
                        }
                        (None, Some(_), _) if !prepared => tr("Needs preparing").into(),
                        (None, Some(tag), _) if self.native_build_of(tag).is_some() => {
                            let build = self.native_build_of(tag).unwrap_or_default();
                            trf(
                                "Native build · {version}",
                                &[("version", &build.horizon_short())],
                            )
                        }
                        (None, Some(tag), Some(_)) => format!("{} · {tag}", tr("Ready")),
                        (None, Some(_), None) => tr("Ready").into(),
                    },
                ),
                InstanceKind::Port => {
                    let slug = &i.id["port:".len()..];
                    let summary = self.packs.iter().find(|p| p.slug == slug);
                    (
                        on_packs && self.pack_open.as_deref() == Some(slug),
                        summary.map_or_else(|| tr("Modpack").into(), |p| p.summary()),
                    )
                }
                InstanceKind::Pack => (
                    self.page == Page::Play
                        && selected.as_ref() == Some(&i.id)
                        && registry_pack_on_home(&self.instances.list, &i.work).is_some(),
                    tr("From Horizon's registry").into(),
                ),
            };
            // Java instances have nothing of Horizon's to prepare: no state square.
            let state = (matches!(i.kind, InstanceKind::Default | InstanceKind::Own)
                && i.java.is_none())
            .then_some(if prepared { t.success } else { t.warn });
            let icon = self.instance_icon(&i, 36.);
            let clicked = i.clone();
            out.push(
                shell::row(format!("side-instance-{}", i.id), open, &t)
                    .child(div().relative().child(icon))
                    .child(shell::row_text(i.name.clone(), sub, state, &t))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        match clicked.kind {
                            InstanceKind::Default | InstanceKind::Own => {
                                this.select_instance(&clicked);
                                this.go(Page::Play);
                            }
                            InstanceKind::Port => {
                                this.show_modpack(Some(clicked.id["port:".len()..].into()))
                            }
                            InstanceKind::Pack => this.open_registry_pack_home(&clicked.work),
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    /// Opens the dialog for a new instance, or for changing `editing`.
    /// The instance sheet for `instance`, open on `tab`. It picks the instance, since Launch and
    /// Storage act on the one picked.
    pub(super) fn open_instance_sheet(&mut self, instance: Instance, tab: glass_sheet::SheetTab) {
        if matches!(instance.kind, InstanceKind::Default | InstanceKind::Own) {
            self.select_instance(&instance);
        }
        self.sheet_tab = tab;
        self.open_instance_dialog(Some(instance));
    }

    pub(super) fn open_instance_dialog(&mut self, editing: Option<Instance>) {
        self.version_menu = false;
        self.minecraft_menu = false;
        // Each instance's sheet opens at its top.
        self.sheet_scroll = Scrollbar::default();
        // The hook fields start again from the saved instance, not from what was left typed, and
        // so does the memory box.
        self.launch = None;
        self.memory_slider.forget_typing();
        let editing_one = editing.is_some();
        let (name, group) = editing
            .as_ref()
            .map(|i| (i.name.clone(), i.group.clone().unwrap_or_default()))
            .unwrap_or_default();
        self.servers.text(Field::InstanceName).set(name);
        self.servers.text(Field::InstanceGroup).set(group);
        let game = editing
            .as_ref()
            .and_then(|i| i.java.clone())
            .unwrap_or_default();
        let (width, height) = game
            .window
            .map(|(w, h)| (w.to_string(), h.to_string()))
            .unwrap_or_default();
        self.servers.text(Field::JavaArgs).set(game.jvm_args);
        self.servers.text(Field::WindowWidth).set(width);
        self.servers.text(Field::WindowHeight).set(height);
        self.servers.focus_soon = Some(Field::InstanceName);
        // What it plays now: Edit can switch it (`instances::switch`).
        let java = match editing.as_ref().and_then(|i| i.java.as_ref()) {
            None => Default::default(),
            Some(j) => new_instance::JavaChoice {
                kind: match &j.loader {
                    Some(_) => new_instance::NewKind::Modded,
                    None => new_instance::NewKind::Vanilla,
                },
                loader: j
                    .loader
                    .as_ref()
                    .map_or(horizon_launcher::loaders::Kind::Fabric, |l| l.kind),
                version: Some(j.minecraft.clone()),
                ..Default::default()
            },
        };
        self.instances.dialog = Some(InstanceDialog {
            icon: editing.as_ref().and_then(|i| i.icon.clone()),
            pin: editing.as_ref().and_then(|i| i.version.clone()),
            channel: editing
                .as_ref()
                .map_or(instances::Channel::Stable, |i| i.channel),
            logo: None,
            discarding: false,
            copying: false,
            memory: None,
            picture: None,
            editing: editing.map(|i| i.id),
            copy: false,
            error: None,
            busy: false,
            java,
        });
        self.servers.text(Field::InstanceVersion).set(String::new());
        // A new one starts with the name it would get ("My Horizon"), until the player types one.
        if !editing_one {
            self.change(|_| {});
        }
    }

    /// Opens the dialog for a copy of the selected instance, named after it and
    /// starting on the build it plays: saving would otherwise hand the fresh
    /// dialog's empty pin and Stable to `create_with_installation`, which
    /// overwrites the copied values, and the copy would open the worlds it just
    /// copied in another build. Both stay editable in the dialog.
    pub(super) fn start_copy(&mut self) {
        let Some(source) = self.selected_instance().cloned() else {
            return;
        };
        self.open_instance_dialog(None);
        self.servers
            .text(Field::InstanceName)
            .set(format!("{} copy", source.name));
        if let Some(d) = &mut self.instances.dialog {
            d.copy = true;
            d.pin = source.version.clone();
            d.channel = source.channel;
        }
    }

    /// Closes the dialog; a sheet holding edits not saved asks first. A dialog that is saving
    /// stays.
    pub(super) fn close_instance_dialog(&mut self) {
        let changed = self.sheet_changed();
        if let Some(d) = self.instances.dialog.as_mut().filter(|d| !d.busy) {
            if changed {
                d.discarding = true;
            } else {
                self.instances.close_dialog();
            }
        }
    }

    /// Escape closes the dialog, or answers the question about the edits with "Keep editing".
    /// Whether it did anything.
    pub(super) fn instance_escape(&mut self) -> bool {
        match self.instances.dialog.as_mut() {
            Some(d) if d.busy => false,
            Some(d) if d.discarding => {
                d.discarding = false;
                true
            }
            Some(_) => {
                self.close_instance_dialog();
                true
            }
            None => false,
        }
    }

    /// Creates or changes the instance as the dialog says. A copy can be gigabytes of worlds, so
    /// the work runs in the background.
    pub(super) fn save_instance(&mut self, cx: &mut Context<Self>) {
        let edited_id = self
            .instances
            .dialog
            .as_ref()
            .filter(|d| !d.busy)
            .and_then(|d| d.editing.clone());
        if edited_id.is_some() {
            // Nothing to save, as the footer's Save says.
            if !self.sheet_changed() {
                return;
            }
        }
        let launch = match edited_id
            .as_deref()
            .and_then(|id| self.parsed_launch(id))
            .transpose()
        {
            Ok(launch) => launch,
            Err(e) => {
                if let Some(d) = &mut self.instances.dialog {
                    d.error = Some(e);
                }
                return;
            }
        };
        let selected = self.selected_instance().map(|i| i.id.clone());
        let name = self.servers.value(Field::InstanceName).trim().to_string();
        let group = Some(self.servers.value(Field::InstanceGroup).to_string());
        // A Java instance's arguments and window (the sheet's Launch): both sizes or neither.
        let jvm_args = self.servers.value(Field::JavaArgs).trim().to_string();
        let window = match validate_window(
            self.servers.value(Field::WindowWidth),
            self.servers.value(Field::WindowHeight),
        ) {
            Ok(window) => window,
            Err(()) => {
                if let Some(d) = &mut self.instances.dialog {
                    d.error = Some(tr("Window size: enter both width and height as positive whole numbers, or leave both empty.").into());
                }
                return;
            }
        };
        let download = self.draft_download();
        // An edited instance switched to another game (`instances::switch`).
        let switch_to = self
            .instances
            .dialog
            .as_ref()
            .and_then(|d| d.editing.as_ref())
            .and_then(|id| self.instances.list.iter().find(|i| &i.id == id))
            .filter(|i| i.kind == InstanceKind::Own)
            .and_then(|i| {
                self.draft_plays(i)
                    .filter(|to| *to != instances::Plays::of(i))
            });
        // Maximum memory as the box holds it, typed or not; text that isn't a size stops Save.
        let Ok(memory) = self.sheet_memory() else {
            if let Some(d) = &mut self.instances.dialog {
                d.error = Some(
                    tr("Maximum memory: enter a whole number of MB, or leave it empty for the default.")
                        .into(),
                );
            }
            return;
        };
        let Some(d) = self.instances.dialog.as_mut().filter(|d| !d.busy) else {
            return;
        };
        let icon = d.icon.clone();
        let (pin, channel) = (d.pin.clone(), d.channel);
        let picture = d
            .picture
            .as_ref()
            .map(|p| p.as_ref().map(|c| c.png.clone()));
        let editing = d.editing.clone();
        let edited = editing.is_some();
        let copy = selected.filter(|_| d.copy);
        // The picture choice this save keeps: once kept, it is no longer an unsaved edit.
        let sent_picture = picture.clone();
        // The Horizon version is Horizon's instances' alone: a Java one plays its own game.
        let plays_horizon = d.java.kind == new_instance::NewKind::Horizon;
        // A new Java instance: what it plays, and its name when none is typed.
        let java = (editing.is_none() && d.java.kind != new_instance::NewKind::Horizon)
            .then(|| d.java.clone());
        let minecraft = java.as_ref().map(|j| {
            j.minecraft(match &self.instances.versions {
                new_instance::VersionList::Ready(v) => Some(v),
                _ => None,
            })
        });
        let Some(d) = self.instances.dialog.as_mut() else {
            return;
        };
        let download =
            download.filter(|release| plays_horizon && !self.removing.contains(&release.tag));
        let (java, name) = match (java, minecraft) {
            (Some(_), Some(None)) => {
                d.error = Some(tr("Mojang's version list isn't here yet.").into());
                return;
            }
            (Some(j), Some(Some(mc))) => {
                let name = if name.is_empty() {
                    j.default_name(&mc)
                } else {
                    name
                };
                (Some((j, mc)), name)
            }
            _ => (None, name),
        };
        d.busy = true;
        d.error = None;
        let downloading = download.as_ref().map(|release| release.tag.clone());
        let task = cx.background_executor().spawn(async move {
            let switch_to = switch_to.map(new_instance::with_loader).transpose()?;
            let id = match (editing, java) {
                (Some(id), _) => id,
                (None, Some((j, mc))) => new_instance::create_java(&j, &name, &mc)?.id,
                (None, None) => {
                    instances::create_with_installation(
                        &name,
                        copy.as_deref(),
                        pin.clone(),
                        channel,
                        downloading.as_deref(),
                    )?
                    .id
                }
            };
            // Finish fallible picture work before committing the edited metadata and commands.
            if let Some(png) = picture {
                let instance = instances::find_id(&id)?;
                instances::set_picture(
                    &instance.home,
                    png.as_deref(),
                    &horizon_launcher::desktop_seams::to_trash,
                )?;
            }
            instances::edit_installation(&id, downloading.as_deref(), |m| {
                if let Some(game) = switch_to {
                    game.apply_to(m);
                }
                m.name = Some(name);
                m.group = group;
                m.icon = icon;
                if let Some(launch) = launch {
                    m.launch = launch;
                }
                if let Some(game) = m.java.as_mut().filter(|_| edited) {
                    game.jvm_args = jvm_args;
                    game.window = window;
                    if let Some(memory) = memory {
                        game.memory_mb = Some(memory);
                    }
                }
                if plays_horizon {
                    m.version = pin;
                    m.channel = Some(channel);
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(instance) => {
                        let name = [("name", instance.name.as_str())];
                        crate::glass_toast::say(if edited {
                            trf("Saved {name}", &name)
                        } else {
                            trf("Created {name}", &name)
                        });
                        this.select_instance(&instance);
                        this.reload_instances();
                        if let Some(d) = &mut this.instances.dialog {
                            let now = d.picture.as_ref().map(|p| p.as_ref().map(|c| &c.png));
                            if now == sent_picture.as_ref().map(Option::as_ref) {
                                d.picture = None;
                            }
                        }
                        // Edits typed while it saved are still open: the sheet stays for them.
                        let typed_meanwhile = edited && this.sheet_changed();
                        match (typed_meanwhile, &mut this.instances.dialog) {
                            (true, Some(d)) => d.busy = false,
                            _ => this.instances.close_dialog(),
                        }
                        // Play shows the download's progress; Versions shows it too.
                        if let Some(release) = download {
                            this.install_for_instance(release);
                        }
                        if matches!(instance.kind, InstanceKind::Default | InstanceKind::Own) {
                            this.go(Page::Play);
                        }
                    }
                    Err(e) => {
                        this.refresh_installed();
                        if let Some(d) = &mut this.instances.dialog {
                            d.busy = false;
                            d.error = Some(e);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn instance_dialog(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<crate::pad_nav::ViewportScope> {
        let t = self.theme;
        if t.glass {
            return self
                .glass_instance_dialog(cx)
                .map(crate::pad_nav::viewport_scope);
        }
        // The blocky look's dialog closes at once.
        self.instances.leaving = None;
        let d = self.instances.dialog.as_ref()?;
        let editing_id = d.editing.clone();
        let chosen = d
            .picture
            .as_ref()
            .map(|p| p.as_ref().map(|c| c.preview.clone()));
        let (editing, copy, icon, error, busy, kind) = (
            d.editing.is_some(),
            d.copy,
            d.icon.clone(),
            d.error.clone(),
            d.busy,
            d.java.kind,
        );
        let java = !editing && kind != new_instance::NewKind::Horizon;
        let n = t.night;
        let from = self
            .selected_instance()
            .map_or_else(|| "Horizon".into(), |i| i.name.clone());
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    shell::text(theme::night::CAPTION, shell::c(n.muted))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr(label).to_string()),
                )
                .child(control)
        };
        let mut body = div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(20.))
            .p(px(28.))
            .child(
                shell::text(theme::night::TITLE, shell::c(n.ink)).child(
                    tr(if editing {
                        "Edit instance"
                    } else {
                        "New instance"
                    })
                    .to_string(),
                ),
            );
        if !editing {
            body = body.child(self.kind_tabs(cx));
        }
        if java {
            body = body.child(self.java_choice_rows(cx));
        }
        body = body.child(row(
            "Name",
            self.field(Field::InstanceName, tr("My instance"), 400., cx)
                .into_any_element(),
        ));
        if !editing && !java {
            let weak = cx.entity().downgrade();
            body = body.child(row(
                "Start from",
                segments(
                    "instance-from",
                    &[(false, "Empty"), (true, "A copy of the selected one")],
                    copy,
                    &t,
                    move |copy, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if let Some(d) = &mut this.instances.dialog {
                                d.copy = copy;
                            }
                            cx.notify();
                        });
                    },
                )
                .into_any_element(),
            ));
            body = body.child(text(theme::CAPTION).text_color(t.muted).child(if copy {
                trf(
                    "{from}'s worlds, options and packs are copied; {from} stays as it is.",
                    &[("from", &from)],
                )
            } else {
                tr("Its own worlds and packs; your options and player name come along.").to_string()
            }));
        }
        body = body.child(row(
            "Group",
            self.field(Field::InstanceGroup, tr("No group"), 400., cx)
                .into_any_element(),
        ));
        let mut tiles: Vec<AnyElement> = Vec::new();
        let tile = |id: String, chosen: bool| {
            div()
                .id(SharedString::from(id))
                .flex()
                .items_center()
                .justify_center()
                .size(px(40.))
                .rounded(px(theme::RADIUS))
                .when(chosen, |d| d.bg(t.accent.opacity(0.18)))
                .cursor_pointer()
        };
        let instance =
            editing_id.and_then(|id| self.instances.list.iter().find(|i| i.id == id).cloned());
        // The picture it will show: one just chosen, else its own unless that is being removed.
        let picture = match chosen {
            Some(chosen) => chosen,
            None => instance
                .as_ref()
                .and_then(|i| self.instance_picture(i, 28.)),
        };
        let pictured = picture.is_some();
        if let Some(image) = picture {
            tiles.push(
                tile("instance-icon-picture".into(), true)
                    .child(instance_icons::centred(image, 28., self.scale))
                    .into_any_element(),
            );
        }
        // Nothing chosen: the instance's mark (its loader's, Horizon's), when it has one.
        let mark = instance.as_ref().and_then(|i| self.instance_mark(i, 28.));
        tiles.push(
            tile("instance-icon-none".into(), icon.is_none() && !pictured)
                .overflow_hidden()
                .child(match mark {
                    Some(mark) => instance_icons::centred(mark, 28., self.scale).into_any_element(),
                    None => text(theme::MICRO)
                        .text_size(px(8.5))
                        .text_color(t.muted)
                        .child(tr("NONE"))
                        .into_any_element(),
                })
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(d) = &mut this.instances.dialog {
                        d.icon = None;
                        d.picture = Some(None);
                    }
                    cx.notify();
                }))
                .into_any_element(),
        );
        for name in TEXTURES {
            let Some(image) = self.texture_image(name, 28.) else {
                continue;
            };
            let chosen = !pictured && icon == Some(Icon::Texture(name.into()));
            tiles.push(
                tile(format!("instance-icon-{name}"), chosen)
                    // The well under the picture, unless it is the chosen one: the tile's tint
                    // marks it.
                    .when(!chosen, |d| d.bg(t.well))
                    .child(gpui::img(image).size(px(28.)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(d) = &mut this.instances.dialog {
                            d.icon = Some(Icon::Texture(name.into()));
                            d.picture = Some(None);
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        for hex in COLOURS {
            let chosen = !pictured && icon == Some(Icon::Colour(hex.into()));
            let rgb = u32::from_str_radix(&hex[1..], 16).unwrap_or(0);
            tiles.push(
                tile(format!("instance-icon-{hex}"), chosen)
                    .child(div().size(px(28.)).bg(gpui::rgb(rgb)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(d) = &mut this.instances.dialog {
                            d.icon = Some(Icon::Colour(hex.into()));
                            d.picture = Some(None);
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        let choose = shell::action("instance-picture", shell::Action::Quiet, &t)
            .a11y_name(tr("Choose image…"))
            .child(shell::label(tr("Choose image…").to_string()))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.choose_instance_picture(cx);
            }));
        // Rows of eleven: a wrapping row is measured as one line, and the plate would end above
        // the buttons.
        let (mut tiles, mut rows) = (tiles.into_iter().peekable(), Vec::new());
        while tiles.peek().is_some() {
            rows.push(div().flex().gap(px(6.)).children(tiles.by_ref().take(11)));
        }
        body = body.child(row(
            "Icon",
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .children(rows)
                .child(div().flex().child(choose))
                .into_any_element(),
        ));
        if self.selected().is_none_or(|t| !backend::is_prepared(t)) {
            body = body.child(
                text(theme::CAPTION)
                    .text_color(t.muted)
                    .child(tr("Block and item icons come from your prepared game files: prepare a version to see them.")),
            );
        }
        if let Some(e) = error {
            body = body.child(text(theme::CAPTION).text_color(t.danger).child(e));
        }
        let cancel = shell::action("instance-cancel", shell::Action::Quiet, &t)
            .a11y_name(tr("Cancel"))
            .child(shell::label(tr("Cancel").to_string()));
        let label = match (editing, busy, copy) {
            (_, true, true) if !java => "Copying…",
            (true, false, _) => "Save",
            _ => "Create",
        };
        let save = shell::action("instance-save", shell::Action::Main, &t)
            .h(px(theme::CONTROL + 6.))
            .text_size(px(theme::night::UI.px))
            .a11y_name(tr(label))
            .child(shell::label(tr(label).to_string()));
        // A modpack becomes an instance by being imported, on the Mods page.
        let import = (!editing && !busy).then(|| {
            shell::action("instance-import", shell::Action::Quiet, &t)
                .a11y_name(tr("Import a modpack…"))
                .child(shell::label(tr("Import a modpack…").to_string()))
                .mr_auto()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.instances.close_dialog();
                    this.show_modpack(None);
                    cx.notify();
                }))
        });
        let foot = div()
            .relative()
            .flex()
            .justify_end()
            .gap(px(8.))
            .px(px(28.))
            .py(px(16.))
            .items_center()
            .children(import);
        let foot = if busy {
            foot.child(disabled(cancel)).child(disabled(save))
        } else {
            foot.child(cancel.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.instances.close_dialog();
                cx.notify();
            })))
            .child(save.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.save_instance(cx);
                cx.notify();
            })))
        };
        // Opaque, as the sign-in sheet: it sits over the page's content.
        let card = plate::cut(
            theme::night::PIXEL_CORNER,
            2,
            Some(plate::alpha(n.card, 0.98)),
        )
        .flex()
        .flex_col()
        .flex_none()
        .w_full()
        .max_w(px(600.))
        .child(body)
        .child(foot);
        Some(crate::pad_nav::viewport_scope(
            div()
                .id("instance-dialog")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .px(px(32.))
                .py(px(24.))
                // A Java kind's list can make it taller than the window.
                .overflow_y_scroll()
                .bg(plate::alpha(n.page, 0.8))
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .occlude()
                .child(card),
        ))
    }

    /// The Play page's row for the selected instance: its folder, and changing, copying or
    /// exporting it.
    pub(super) fn instance_row(&mut self, n: usize, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let instance = self.selected_instance()?.clone();
        let (home, edit) = (instance.home.clone(), instance.clone());
        // Under the name, wrapping: six actions don't fit beside it at the window's narrowest.
        let actions = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .mt(px(6.))
            .ml(px(-14.))
            .child(
                button("instance-edit", "Edit…", Kind::Ghost, &t).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.open_instance_dialog(Some(edit.clone()));
                        cx.notify();
                    },
                )),
            )
            .child(
                button("instance-copy", "Copy…", Kind::Ghost, &t).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.start_copy();
                        cx.notify();
                    },
                )),
            )
            .child(
                button(
                    "instance-export",
                    if self.export.is_some() {
                        "Close export"
                    } else {
                        "Export…"
                    },
                    Kind::Ghost,
                    &t,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.toggle_export();
                    cx.notify();
                })),
            )
            .child(
                button(
                    "instance-launch",
                    if self.launch.is_some() {
                        "Close launch"
                    } else {
                        "Launch…"
                    },
                    Kind::Ghost,
                    &t,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.toggle_launch();
                    cx.notify();
                })),
            )
            .child(self.shortcut_button(&instance, cx))
            .child(
                button("instance-folder", "Open folder", Kind::Ghost, &t).on_click(
                    move |_, _, cx| {
                        let _ = std::fs::create_dir_all(&home);
                        crate::glass_toast::open(cx, &home);
                    },
                ),
            )
            .children(self.delete_button(&instance, cx));
        #[cfg(target_os = "linux")]
        let actions = div()
            .child(actions)
            .child(self.steam_shortcuts(&instance, cx));
        Some(index_row(
            n,
            tr("Instance"),
            Some(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(10.))
                            .child(instance.name.clone())
                            .child(
                                text(theme::CAPTION)
                                    .text_color(t.muted)
                                    .child(played_line(&instance)),
                            ),
                    )
                    .children(self.shortcut_note(&instance.id))
                    .child(actions)
                    .children(self.delete_confirmation(&instance, cx))
                    .into_any_element(),
            ),
            None,
            &t,
        ))
    }
}

impl Launcher {
    /// Delete…, for every instance (and Horizon's own once another instance exists); not while a game runs.
    pub(super) fn delete_button(
        &self,
        instance: &Instance,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if instance.kind == InstanceKind::Default && self.instances.list.len() <= 1 {
            return None;
        }
        let t = self.theme;
        let label = if instance.kind == InstanceKind::Default {
            "Remove…"
        } else {
            "Delete…"
        };
        let delete = button("instance-delete", label, Kind::Ghost, &t);
        if self.game_running() || self.starting_client.is_some() {
            return Some(disabled(delete));
        }
        let id = instance.id.clone();
        Some(
            delete.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.instances.confirm_delete = Some(id.clone());
                this.instances.delete_error = None;
                cx.notify();
            })),
        )
    }

    /// "Move it to the Trash?" under the actions, once Delete… is pressed.
    pub(super) fn delete_confirmation(
        &self,
        instance: &Instance,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.instances.confirm_delete.as_ref() != Some(&instance.id) {
            return None;
        }
        let t = self.theme;
        let id = instance.id.clone();
        let is_default = instance.kind == InstanceKind::Default;
        let line = match &self.instances.delete_error {
            Some(e) => e.clone(),
            None if is_default => removal_note(&instance.name),
            None => trf(
                "Move {name} to the Trash, with its worlds and settings? You can get it back from there.",
                &[("name", &instance.name)],
            ),
        };
        let confirm_label = if is_default {
            "Remove"
        } else {
            "Move to Trash"
        };
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .mt(px(8.))
                .child(text(theme::CAPTION).text_color(t.danger).child(line))
                .child(
                    button("instance-keep", "Keep", Kind::Ghost, &t).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.instances.confirm_delete = None;
                            this.instances.delete_error = None;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button("instance-trash", confirm_label, Kind::Secondary, &t).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.delete_instance(&id);
                            cx.notify();
                        }),
                    ),
                ),
        )
    }

    pub(super) fn delete_instance(&mut self, id: &str) {
        if self.game_running() || self.starting_client.is_some() {
            return;
        }
        let name = self
            .instances
            .list
            .iter()
            .find(|i| i.id == id)
            .map(|i| i.name.clone());
        match instances::delete_id_with_selection(id) {
            Ok((gone, store_saved, _selection_saved)) => {
                if let Some(name) = name {
                    let message = if gone.kind == InstanceKind::Default {
                        trf("Removed {name}", &[("name", &name)])
                    } else {
                        trf("Deleted {name}", &[("name", &name)])
                    };
                    crate::glass_toast::say(message);
                }
                self.instances.confirm_delete = None;
                self.instances.delete_error = None;
                let was_selected = self.settings.instance.as_deref() == Some(id)
                    || (gone.kind == InstanceKind::Default && self.settings.instance.is_none());
                self.reload_instances();
                if was_selected {
                    self.settings.instance = self
                        .instances
                        .list
                        .first()
                        .and_then(|i| (i.kind != InstanceKind::Default).then(|| i.id.clone()));
                    self.save_settings();
                    // save_settings just reported its own outcome; a failed
                    // store save is separate news (the selection save's
                    // outcome is covered by that save).
                    if let Err(error) = store_saved {
                        self.settings_save_error = Some(error);
                    }
                } else if let Err(error) = store_saved {
                    self.settings_save_error = Some(error);
                }
            }
            Err(e) => self.instances.delete_error = Some(e),
        }
    }
}

impl Launcher {
    /// Puts the removed default instance back and selects it, so its worlds show at once.
    pub(super) fn restore_default(&mut self) {
        match instances::restore_default() {
            Ok(back) => {
                self.instances.close_dialog();
                self.reload_instances();
                self.select_instance(&back);
                self.go(Page::Play);
                self.check_held();
                crate::glass_toast::say(trf("{name} is back", &[("name", &back.name)]));
            }
            Err(e) => {
                if let Some(d) = &mut self.instances.dialog {
                    d.error = Some(e);
                }
            }
        }
    }
}

/// What removing the default instance keeps, and how it comes back.
pub(super) fn removal_note(name: &str) -> String {
    trf(
        "Its worlds stay on disk. To bring it back: Add instance, then Restore {name}.",
        &[("name", name)],
    )
}

/// "3 h 05 min in total · last played today", or "Not played yet".
pub(super) fn played_line(instance: &Instance) -> String {
    match instance.last_played {
        Some(when) => trf(
            "{time} in total · last played {when}",
            &[
                ("time", &instances::play_time(instance.played)),
                ("when", &worlds_page::ago(when)),
            ],
        ),
        None => tr("Not played yet").into(),
    }
}

/// A Java instance's line in the sidebar: "Java 1.21.4", and its loader ("· Fabric 0.16.9").
pub(super) fn java_line(j: &instances::JavaGame) -> String {
    match &j.loader {
        Some(l) => format!("Java {} · {} {}", j.minecraft, l.kind.name(), l.version),
        None => format!("Java {}", j.minecraft),
    }
}

/// The first letter or digit of a name, for an icon without a picture.
pub(super) fn initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('?')
        .to_uppercase()
        .to_string()
}

/// Validate the two fields together, without treating an invalid edit as an empty size.
fn validate_window(width: &str, height: &str) -> Result<Option<(u32, u32)>, ()> {
    let (width, height) = (width.trim(), height.trim());
    if width.is_empty() && height.is_empty() {
        return Ok(None);
    }
    let width = width.parse::<u32>().map_err(|_| ())?;
    let height = height.parse::<u32>().map_err(|_| ())?;
    if width == 0 || height == 0 {
        return Err(());
    }
    Ok(Some((width, height)))
}

#[cfg(test)]
mod window_tests {
    use super::validate_window;

    #[test]
    fn window_size_requires_two_positive_dimensions_or_two_empty_fields() {
        assert_eq!(validate_window("", " "), Ok(None));
        assert_eq!(validate_window(" 1280", "720 "), Ok(Some((1280, 720))));
        for (width, height) in [
            ("", "720"),
            ("1280", ""),
            ("0", "720"),
            ("1280", "0"),
            ("wide", "720"),
            ("1280", "1.5"),
            ("4294967296", "720"),
        ] {
            assert_eq!(validate_window(width, height), Err(()));
        }
    }
}
