//! The Instance row's desktop shortcut (`horizon_launcher::shortcut`): make one that plays the
//! selected instance, or take it away.
use super::*;
use horizon_launcher::shortcut;

#[derive(Default)]
pub(super) struct Shortcuts {
    #[cfg(target_os = "linux")]
    steam: Option<steam::State>,
    /// The instance last looked at, and whether it has a shortcut: read again only when the
    /// selection changes or a button is pressed, not on every frame.
    seen: Option<(String, bool)>,
    /// What the last press did, for that instance.
    note: Option<(String, Result<String, String>)>,
}

impl Launcher {
    pub(super) fn has_shortcut(&mut self, id: &str) -> bool {
        match &self.shortcuts.seen {
            Some((seen, has)) if seen == id => *has,
            _ => {
                let has = !shortcut::find(id).is_empty();
                self.shortcuts.seen = Some((id.to_string(), has));
                has
            }
        }
    }

    pub(super) fn toggle_shortcut(&mut self, id: String, name: String) {
        let has = self.has_shortcut(&id);
        let done = match has {
            false => shortcut::make(&backend::update_target(), &id, &name).map(|made| {
                let file = made[0].file_name().unwrap_or_default().to_string_lossy();
                trf(
                    "{file} is on your desktop: it plays {name}.",
                    &[("file", &file), ("name", &name)],
                )
            }),
            true => shortcut::remove(&id)
                .map(|_| trf("{name}'s shortcut is in the trash.", &[("name", &name)])),
        };
        self.shortcuts.seen = None;
        self.shortcuts.note = Some((id, done));
    }

    /// The row's button.
    pub(super) fn shortcut_button(
        &mut self,
        instance: &instances::Instance,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let label = match self.has_shortcut(&instance.id) {
            true => "Remove shortcut",
            false => "Shortcut",
        };
        let (id, name) = (instance.id.clone(), instance.name.clone());
        button("instance-shortcut", label, Kind::Ghost, &t).on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                this.toggle_shortcut(id.clone(), name.clone());
                cx.notify();
            },
        ))
    }

    /// What the last press did, under the row, while that instance is selected.
    pub(super) fn shortcut_note(&self, id: &str) -> Option<Div> {
        let t = self.theme;
        let (_, said) = self.shortcuts.note.as_ref().filter(|(n, _)| n == id)?;
        Some(match said {
            Ok(said) => text(theme::CAPTION).text_color(t.muted).child(said.clone()),
            Err(e) => text(theme::CAPTION).text_color(t.danger).child(e.clone()),
        })
    }
}

#[cfg(target_os = "linux")]
mod steam {
    use super::*;
    use horizon_launcher::steam::{self, Outcome, Target};

    pub(super) enum State {
        Busy,
        Choose(Target, bool, Vec<String>),
        Done(Target, String),
    }

    impl Launcher {
        pub(crate) fn steam_shortcuts(
            &self,
            instance: &instances::Instance,
            cx: &mut Context<Self>,
        ) -> Div {
            let t = self.theme;
            let busy = matches!(self.shortcuts.steam, Some(State::Busy));
            let game = Target::Instance {
                id: instance.id.clone(),
                name: instance.name.clone(),
            };
            let mut rows = div().flex().flex_col().gap(px(6.)).p(px(12.));
            for (id, label, target) in [
                ("game", tr("This instance"), game.clone()),
                ("launcher", tr("Horizon Launcher"), Target::Launcher),
            ] {
                let mut row = div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(text(theme::CAPTION).flex_1().child(label.to_string()));
                for (remove, action) in [(false, "Add to Steam"), (true, "Remove from Steam")] {
                    let b = button(format!("steam-{id}-{remove}"), action, Kind::Secondary, &t);
                    let target = target.clone();
                    row = row.child(if busy {
                        disabled(b)
                    } else {
                        b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.change_steam(target.clone(), remove, None, cx);
                        }))
                    });
                }
                rows = rows.child(row);
            }
            let mut detail =
                tr("Add again to update the name. Exit Steam before updating or removing.")
                    .to_string();
            match &self.shortcuts.steam {
                Some(State::Choose(target, remove, profiles))
                    if target == &game || *target == Target::Launcher =>
                {
                    detail = tr("Choose a Steam account number to continue.").into();
                    let mut choices = div().flex().flex_wrap().gap(px(6.));
                    for profile in profiles {
                        let (target, remove, id) = (target.clone(), *remove, profile.clone());
                        choices = choices.child(
                            button(format!("steam-user-{id}"), id.clone(), Kind::Secondary, &t)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.change_steam(target.clone(), remove, Some(id.clone()), cx);
                                })),
                        );
                    }
                    rows = rows.child(choices);
                }
                Some(State::Busy) => detail = tr("Checking Steam…").into(),
                Some(State::Done(target, note))
                    if target == &game || *target == Target::Launcher =>
                {
                    detail = note.clone();
                }
                _ => {}
            }
            rows.child(text(theme::CAPTION).text_color(t.muted).child(detail))
        }

        fn change_steam(
            &mut self,
            target: Target,
            remove: bool,
            user: Option<String>,
            cx: &mut Context<Self>,
        ) {
            if matches!(self.shortcuts.steam, Some(State::Busy)) {
                return;
            }
            self.shortcuts.steam = Some(State::Busy);
            let task = cx.background_executor().spawn(async move {
                match steam::change(&target, remove, user.as_deref()) {
                    Ok(Outcome::Choose(users)) => State::Choose(target, remove, users),
                    Ok(Outcome::Note(note)) | Err(note) => State::Done(target, note),
                }
            });
            cx.spawn(async move |this, cx| {
                let state = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.shortcuts.steam = Some(state);
                    cx.notify();
                });
            })
            .detach();
            cx.notify();
        }
    }
}
