//! Who plays: the top bar's quick switch (a menu under the account chip) between the signed-in
//! Microsoft accounts.
use super::*;

/// One row in the top-bar account chip menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AccountMenuRow {
    pub(super) uuid: String,
    pub(super) name: String,
    pub(super) subtitle: &'static str,
    pub(super) needs_sign_in: bool,
}

/// Builds the account chip menu rows, flagging cached accounts whose session requires sign-in.
pub(super) fn account_menu_rows(
    accounts: &[account::Account],
    auth_status: &HashMap<String, account::session::Status>,
) -> Vec<AccountMenuRow> {
    accounts
        .iter()
        .map(|a| {
            let needs_sign_in = auth_status
                .get(&a.uuid)
                .is_some_and(|s| s.state == account::session::State::SignInRequired);
            AccountMenuRow {
                uuid: a.uuid.clone(),
                name: a.name.clone(),
                subtitle: if needs_sign_in {
                    tr("Sign in again")
                } else {
                    tr("Microsoft")
                },
                needs_sign_in,
            }
        })
        .collect()
}

fn account_menu_subtitle_color(needs_sign_in: bool, t: &Theme) -> Hsla {
    if needs_sign_in {
        t.warn
    } else {
        t.muted
    }
}

impl Launcher {
    /// The chip's two lines: the name that plays, and how.
    pub(super) fn who_plays(&self) -> (String, &'static str) {
        match self.accounts.selected() {
            Some(a) => (a.name.clone(), tr("Microsoft account")),
            None => (String::new(), tr("Sign in with Microsoft")),
        }
    }

    pub(super) fn play_as(&mut self, uuid: &str) {
        let mut accounts = Accounts::load();
        // The previous player is this window's selection, whose wish the shared switch
        // holds; accounts.json may already name another player (another window, the CLI).
        let was = self.accounts.selected().map(|a| a.uuid.clone());
        let done = accounts.play_as(uuid).and_then(|()| accounts.save());
        match done {
            Ok(()) => {
                self.replace_accounts(accounts);
                // The shared Show my cosmetics switch is the new player's from here on, so
                // pressing Play cannot send the last player's wish for them.
                if was.as_deref() != Some(uuid) {
                    self.mine_follows_selection(was.as_deref(), uuid);
                }
            }
            Err(e) => self.sign_in_state = Some(SignInState::Done(Err(e))),
        }
        self.account_menu = false;
    }

    /// Everyone the player can play as (each account's UUID, name, subtitle, and sign-in flag).
    pub(super) fn players(&self) -> Vec<AccountMenuRow> {
        account_menu_rows(&self.accounts.accounts, &self.auth_status)
    }

    /// The menu under the account chip, while open.
    pub(super) fn account_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.account_menu {
            return None;
        }
        let t = self.theme;
        let now = self.accounts.selected().map(|a| a.uuid.clone());
        let mut menu = div()
            .id("account-menu")
            .absolute()
            .top(px(46.))
            .right_0()
            .w(px(280.))
            .p(px(6.))
            .bg(t.surface)
            .flex()
            .flex_col()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.account_menu = false;
                this.menu_closed_at = Some(event.position);
                cx.notify();
            }));
        for (i, row) in self.players().into_iter().enumerate() {
            let chosen = Some(&row.uuid) == now.as_ref();
            let who = row.uuid;
            let subtitle_color = account_menu_subtitle_color(row.needs_sign_in, &t);
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("account-pick-{i}")))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .h(px(46.))
                    .px(px(10.))
                    .rounded(px(theme::RADIUS))
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.plate_soft))
                    .child(
                        self.profile_heads
                            .draw(Some(who.as_str()), 24., 0., self.scale, &t),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                text(theme::LABEL)
                                    .truncate()
                                    .text_color(t.ink)
                                    .child(row.name),
                            )
                            .child(
                                text(theme::CAPTION)
                                    .truncate()
                                    .text_color(subtitle_color)
                                    .child(row.subtitle),
                            ),
                    )
                    .when(chosen, |d| d.child(div().size(px(6.)).bg(t.accent)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.play_as(&who);
                        cx.notify();
                    })),
            );
        }
        menu = menu.child(div().my(px(6.)).h(px(1.)).bg(t.rule)).child(
            div()
                .id("account-manage")
                .flex()
                .items_center()
                .h(px(32.))
                .px(px(10.))
                .rounded(px(theme::RADIUS))
                .text_size(px(theme::LABEL.px))
                .text_color(t.muted)
                .cursor_pointer()
                .hover(move |s| s.bg(t.plate_soft).text_color(t.ink))
                .child(tr("Manage accounts"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.account_menu = false;
                    this.go(Page::Settings);
                    cx.notify();
                })),
        );
        Some(gpui::deferred(menu).with_priority(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_account(uuid: &str, name: &str) -> account::Account {
        account::Account {
            uuid: uuid.into(),
            name: name.into(),
            skin: None,
            cape: None,
        }
    }

    fn test_status(state: account::session::State) -> account::session::Status {
        account::session::Status {
            state,
            expires_at: None,
            message: String::new(),
        }
    }

    #[test]
    fn signed_out_accounts_carry_warning_subtitle_in_chip_menu() {
        let accounts = vec![
            test_account("11111111111111111111111111111111", "Alex"),
            test_account("22222222222222222222222222222222", "Steve"),
            test_account("33333333333333333333333333333333", "Kai"),
        ];
        let auth_status = HashMap::from([
            (
                "11111111111111111111111111111111".into(),
                test_status(account::session::State::Ready),
            ),
            (
                "22222222222222222222222222222222".into(),
                test_status(account::session::State::SignInRequired),
            ),
        ]);

        let rows = account_menu_rows(&accounts, &auth_status);
        let t = theme::from_settings(&Settings::default(), gpui::WindowAppearance::Dark);

        assert_eq!(rows.len(), 3);

        assert!(!rows[0].needs_sign_in);
        assert_eq!(rows[0].subtitle, tr("Microsoft"));
        assert_eq!(
            account_menu_subtitle_color(rows[0].needs_sign_in, &t),
            t.muted
        );

        assert!(rows[1].needs_sign_in);
        assert_eq!(rows[1].subtitle, tr("Sign in again"));
        assert_eq!(
            account_menu_subtitle_color(rows[1].needs_sign_in, &t),
            t.warn
        );

        assert!(!rows[2].needs_sign_in);
        assert_eq!(rows[2].subtitle, tr("Microsoft"));
        assert_eq!(
            account_menu_subtitle_color(rows[2].needs_sign_in, &t),
            t.muted
        );
    }
}
