use super::*;

#[test]
fn raw_extra_buttons_remain_independent_without_sdl_pairing() {
    for product in [0x1205, 0x1302, 0x1303] {
        let mut players = [PadState::default(); 2];
        for (player, code) in [(0, 12), (1, 13), (0, 14), (1, 15)] {
            players[player].set(raw_extra(0x28de, product, code).unwrap(), true);
        }
        for button in [Button::R4, Button::R5] {
            assert!(players[0].held(button) && !players[1].held(button));
        }
        for button in [Button::L4, Button::L5] {
            assert!(players[1].held(button) && !players[0].held(button));
        }
    }
    assert_eq!(raw_extra(0x057e, 0x2069, 20), Some(Button::C));
    assert_eq!(raw_extra(0x057e, 0x2069, 19), Some(Button::GL));
    assert_eq!(raw_extra(0x057e, 0x2069, 18), Some(Button::GR));
    assert_eq!(raw_extra(0x057e, 0x2009, 18), None);
    assert_eq!(raw_extra(0x28de, 0x11ff, 12), None);
}

/// Whether a machine can open gilrs at all; a test without it has nothing to check.
fn reader() -> Option<gilrs::Gilrs> {
    gilrs_builder().build().ok()
}

#[test]
fn the_router_takes_a_players_rumble_even_with_no_pad_to_play_it_on() {
    let mut pads = Pads::default();
    pads.devices.routed_rumbles.push((
        Rumble::BlockBroken,
        gamepad::Pulse {
            strong: 1.0,
            weak: 1.0,
            triggers: [0.0, 0.0],
            millis: 100,
        },
    ));
    PadRouter::default().play_rumbles(&mut pads, None, true);
    assert!(pads.devices.routed_rumbles.is_empty(), "it can't queue up");
}

#[test]
fn routing_takes_p1s_reader_and_gives_it_back_without_closing_it() {
    let Some(gilrs) = reader() else {
        return;
    };
    let mut pads = Pads::default();
    pads.devices.gilrs = Some(gilrs);
    pads.devices.started = true;
    let mut router = PadRouter::default();

    router.adopt(&mut pads);
    assert!(pads.devices.gilrs.is_none(), "P1 no longer holds it");
    assert!(router.gilrs.is_some(), "the router holds the same reader");
    assert!(router.started, "so the router won't open a second");

    pads.release_hardware();
    router.hand_back(&mut pads, None);
    assert!(router.gilrs.is_none());
    assert!(pads.devices.gilrs.is_some(), "P1 holds it again");
    assert!(pads.devices.started, "so P1 won't open a second");
}

/// While the router has the reader, `pad status` still says controllers can be read.
#[test]
fn status_sees_the_routers_reader_until_it_comes_back() {
    let Some(gilrs) = reader() else {
        return;
    };
    let mut pads = Pads::default();
    pads.devices.gilrs = Some(gilrs);
    pads.devices.started = true;
    let mut router = PadRouter::default();
    let backend = |pads: &Pads| pads.devices.status()["backend"].as_bool().unwrap();

    router.adopt(&mut pads);
    assert!(!backend(&pads), "nothing reported yet");
    router.report_status(&mut pads, None);
    assert!(backend(&pads), "the router's reader counts");

    router.hand_back(&mut pads, None);
    assert!(pads.devices.routed.is_none(), "P1 reads its own again");
    assert!(backend(&pads));
}

#[test]
fn a_router_with_its_own_reader_leaves_a_lent_ones_owner_alone() {
    let (Some(own), Some(other)) = (reader(), reader()) else {
        return;
    };
    let mut pads = Pads::default();
    pads.devices.gilrs = Some(other);
    let mut router = PadRouter {
        gilrs: Some(own),
        started: true,
        ..Default::default()
    };
    router.adopt(&mut pads);
    assert!(pads.devices.gilrs.is_some());
}
