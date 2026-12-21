use super::*;
use horizon_client::widgets::What;

fn keys(key: &str, args: &[&str]) -> String {
    if args.is_empty() {
        key.to_owned()
    } else {
        format!("{key}({})", args.join(", "))
    }
}

#[test]
fn the_switches_narrate_as_cycle_buttons_showing_their_value() {
    let state = (true, Mode::Redstone, false, true);
    let cycle = |b| button_narration(b, state, [0.0; 4], &keys).what;
    let expect = |message: &str, next: &str| What::Cycle {
        message: message.into(),
        next: next.into(),
        active: true,
    };
    assert_eq!(
        cycle(Button::Output),
        expect("options.generic_value(advMode.trackOutput, O)", "X")
    );
    assert_eq!(
        cycle(Button::Mode),
        expect(
            "options.generic_value(advMode.mode, advMode.mode.redstone)",
            "advMode.mode.sequence"
        )
    );
    assert_eq!(
        cycle(Button::Conditional),
        expect(
            "options.generic_value(advMode.type, advMode.mode.unconditional)",
            "advMode.mode.conditional"
        )
    );
    assert_eq!(
        cycle(Button::Auto),
        expect(
            "options.generic_value(advMode.triggering, advMode.mode.autoexec.bat)",
            "advMode.mode.redstoneTriggered"
        )
    );
    assert_eq!(
        cycle(Button::Done),
        What::Button {
            message: "gui.done".into(),
            active: true
        }
    );
}
