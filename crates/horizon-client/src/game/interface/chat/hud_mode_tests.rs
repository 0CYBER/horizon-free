use super::UiState;
use mod_api::HudMode;

#[test]
fn hud_modes_drive_the_effective_hud_and_hand_gate() {
    let mut ui = UiState::default();
    for (mode, hidden, hand) in [
        (HudMode::AllVisible, false, true),
        (HudMode::NoHud, true, true),
        (HudMode::AllHidden, true, false),
    ] {
        ui.set_hud_mode(mode);
        assert_eq!(ui.hud_mode(), mode);
        // This is the same flag that every HUD gate and API 410 read.
        assert_eq!(ui.hide_gui, hidden);
        assert_eq!(ui.hands_drawn(false, false, true, true, false), hand);
        // No mode can bypass the other first-person hand restrictions.
        assert!(!ui.hands_drawn(true, false, true, true, false));
        assert!(!ui.hands_drawn(false, true, true, true, false));
        assert!(!ui.hands_drawn(false, false, false, true, false));
        assert!(!ui.hands_drawn(false, false, true, false, false));
        assert!(!ui.hands_drawn(false, false, true, true, true));
    }
}

#[test]
fn vanilla_f1_remains_two_state_and_clears_the_hand_override() {
    let mut ui = UiState::default();
    assert_eq!(ui.hud_mode(), HudMode::AllVisible);
    ui.toggle_hide_gui();
    assert_eq!(ui.hud_mode(), HudMode::AllHidden);
    assert!(ui.hand_hidden());
    ui.toggle_hide_gui();
    assert_eq!(ui.hud_mode(), HudMode::AllVisible);
    ui.set_hud_mode(HudMode::NoHud);
    ui.toggle_hide_gui();
    assert_eq!(ui.hud_mode(), HudMode::AllVisible);
    ui.toggle_hide_gui();
    assert_eq!(ui.hud_mode(), HudMode::AllHidden);
    // Existing hidden state also hides hands without a separate setting.
    let ui = UiState {
        hide_gui: true,
        ..Default::default()
    };
    assert_eq!(ui.hud_mode(), HudMode::AllHidden);
    assert!(ui.hand_hidden());
}
