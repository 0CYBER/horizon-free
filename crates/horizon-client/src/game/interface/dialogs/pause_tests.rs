use super::*;

fn dialog(pause: bool) -> Dialog {
    let s = |value: &str| Tag::String(value.into());
    Dialog::parse(&Tag::compound([
        ("type", s("notice")),
        ("title", s("Hi")),
        ("pause", Tag::Byte(i8::from(pause))),
    ]))
    .unwrap()
}

fn state(pause: bool) -> DialogState {
    DialogState {
        open: Some(Open {
            dialog: dialog(pause),
            values: Vec::new(),
            fields: Vec::new(),
            focus: None,
            scroll: ui::Scroll::default(),
            dragging: None,
            selecting: None,
            layout: LayoutCache::default(),
        }),
        waiting: None,
        warning: false,
    }
}

/// `DialogScreen.isPauseScreen` is `dialog.common().pause()`, true by
/// default, so a server's dialog stops a single-player world unless it
/// asks otherwise. The waiting screen and the warning override it.
#[test]
fn a_dialog_pauses_the_world_only_while_its_pause_says_so() {
    assert!(state(true).pauses_world());
    assert!(!state(false).pauses_world());
    // No dialog screen at all.
    assert!(!DialogState::default().pauses_world());
    // DialogScreen.WarningScreen extends ConfirmScreen: true.
    let mut warning = state(false);
    warning.warning = true;
    assert!(warning.pauses_world());
    // WaitingForResponseScreen.isPauseScreen is false.
    let mut waiting = state(true);
    waiting.waiting = Some(Instant::now());
    assert!(!waiting.pauses_world());
}
