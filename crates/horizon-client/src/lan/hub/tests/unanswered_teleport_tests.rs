//! `ServerGamePacketListenerImpl.handleMovePlayer`: a teleport the client has not answered is sent again after 20
//! ticks (`awaitingTeleportTime`), counted on the hub's own clock. A guest handed to a region's hub arrives with the
//! stamps of the hub it left, whose clock the region's may lag (horizon-rust/horizon#16273).
use super::pending_move_tests::*;
use super::*;

#[test]
fn a_teleport_stamped_ahead_of_the_hubs_clock_is_sent_again_only_after_20_ticks() {
    let mut hub = standing(false, vec![turned(10.0)]);
    // Sent at tick 15 by a hub whose clock is 5 ticks ahead of this one's (10).
    let stamp = hub.ticks + 5;
    hub.guests.update(0, |g| {
        g.teleport_counter = 7;
        g.awaiting_teleport = Some((7, [0.0, 64.0, 0.0]));
        g.teleport_tick = stamp;
    });
    drain(&mut hub);
    let g = &hub.guests[0];
    assert_eq!(
        (g.teleport_counter, g.awaiting_teleport),
        (7, Some((7, [0.0, 64.0, 0.0]))),
        "the client has had no tick to answer yet: no second teleport"
    );
    // 20 ticks after the stamp it still waits; 21 ticks after it, it is sent again, with a new id.
    for (ticks, counter) in [(stamp + 20, 7), (stamp + 21, 8)] {
        hub.ticks = ticks;
        hub.guests.update(0, |g| {
            g.inbox.push_back(InboxItem::uncredited(turned(10.0)))
        });
        drain(&mut hub);
        assert_eq!(hub.guests[0].teleport_counter, counter, "at tick {ticks}");
    }
}
