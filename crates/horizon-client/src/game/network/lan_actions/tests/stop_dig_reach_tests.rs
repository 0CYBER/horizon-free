//! `ServerPlayerGameMode.handleBlockBreakAction`: an out-of-reach `STOP_DESTROY_BLOCK`
//! is acknowledged and ignored without canceling an active dig; only `ABORT_DESTROY_BLOCK`
//! clears the active dig from out of reach.
use super::{DigEndAction, GuestPlay, Mining, apply_dig_end_action};
use horizon_client::lan::{Joined, PlayerSender, guest::Guest};
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

fn guest_at(position: [f64; 3]) -> Guest {
    let (tx, _rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: 1,
            uuid: 1,
            name: "Digger".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        1,
        position,
        2,
    );
    guest.placed = true;
    guest.loaded = true;
    guest
}

#[test]
fn out_of_range_stop_is_acked_and_ignored_while_abort_clears_active_dig() {
    let context = horizon_world::native_load_context::LoadContext::new(
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
        Arc::new(horizon_world::native_load_context::LoadInputs::new(
            Default::default(),
            std::path::PathBuf::new(),
        )),
        [],
    )
    .loop_context(horizon_world::native_load_context::LoopSide::Server, []);
    let mut guest = guest_at([0.5, 100.0, 0.5]);
    let near = [1, 100, 0];
    let far = [20, 100, 0];
    let mut play = GuestPlay {
        digging: Some((near, [0, 1, 0])),
        mining: Some(Mining {
            pos: near,
            progress: 0.4,
            per_tick: 0.05,
            ticks: 8,
        }),
        destroy_pos: Some(near),
        dig_start: 1000,
        ..GuestPlay::default()
    };

    // Out-of-range STOP: acknowledged and ignored; active dig and its clock stay intact.
    assert_eq!(
        apply_dig_end_action(&context, &mut guest, &mut play, 3, far, 7, false),
        DigEndAction::Ignored
    );
    assert_eq!(guest.ack_up_to.get(), 7);
    assert_eq!(play.digging, Some((near, [0, 1, 0])));
    assert!(play.mining.is_some());
    assert_eq!(play.destroy_pos, Some(near));
    assert_eq!(play.dig_start, 1000);

    // In-range STOP: acknowledged and forwarded to stop-dig handling.
    assert_eq!(
        apply_dig_end_action(&context, &mut guest, &mut play, 3, near, 8, false),
        DigEndAction::Stop
    );
    assert_eq!(guest.ack_up_to.get(), 8);

    // Out-of-range ABORT while digging: acknowledged and clears the active dig, leaving the clock.
    assert_eq!(
        apply_dig_end_action(&context, &mut guest, &mut play, 2, far, 9, false),
        DigEndAction::Abort
    );
    assert_eq!(guest.ack_up_to.get(), 9);
    assert!(play.digging.is_none());
    assert!(play.mining.is_none());
    assert_eq!(play.destroy_pos, Some(near));
    assert_eq!(play.dig_start, 1000);

    // Out-of-range ABORT with no active dig: acknowledged and ignored.
    assert_eq!(
        apply_dig_end_action(&context, &mut guest, &mut play, 2, far, 10, false),
        DigEndAction::Ignored
    );
    assert_eq!(guest.ack_up_to.get(), 10);
}
