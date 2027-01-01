//! The speakers are P1's, and so is the narrator that speaks through them: a splitscreen
//! player's narrator option leaves it alone. Prepared resources only.
use super::shared_parts_tests::connected;
use crate::game::native_entity_refs::tests::run_fresh_cases;
use horizon_narrator::Status;

#[test]
#[ignore = "daily"]
fn a_guests_narrator_option_leaves_p1s_narrator() {
    if run_fresh_cases(
        "game::split::players::narrator_tests::a_guests_narrator_option_leaves_p1s_narrator",
        "HORIZON_SPLIT_NARRATOR_CASE",
        &["1"],
    ) {
        return;
    }
    let mut p1 = connected("P1", false);
    p1.settings.set_narrator(Status::All);
    p1.apply_settings();
    assert_eq!(horizon_narrator::status(), Status::All, "P1 alone");

    // As a player joins with a profile whose narrator is off.
    let mut guest = connected("P2", true);
    guest.settings.set_narrator(Status::Off);
    guest.apply_settings();
    assert_eq!(horizon_narrator::status(), Status::All, "after a join");

    // As its Accessibility page or the narrator hotkey changes it.
    guest.settings.set_narrator(Status::Chat);
    guest.narrator_status_changed();
    assert_eq!(horizon_narrator::status(), Status::All, "after its option");

    // P1's own still does.
    p1.settings.set_narrator(Status::System);
    p1.narrator_status_changed();
    assert_eq!(horizon_narrator::status(), Status::System);
}
