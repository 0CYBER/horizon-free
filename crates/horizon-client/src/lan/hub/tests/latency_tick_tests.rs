//! `Hub::end_tick` gathers the guests' latencies only on the tick they are sent (`PlayerList.tick`'s
//! `UPDATE_LATENCY`, one tick in 601) and sends what gathering them every tick would send.
use super::*;
use horizon_protocol::packets::play::Clientbound as C;

/// The `UPDATE_LATENCY` lists (each entry's UUID and latency) guest 0 is sent over the ticks `0..ticks`, its
/// latency changing every tick.
fn latency_lists(ticks: u64) -> Vec<Vec<(u128, Option<i32>)>> {
    let (mut hub, rx) = hub_with_a_guest();
    while rx.try_recv().is_ok() {}
    for t in 0..ticks {
        hub.guests[0]
            .latency
            .store(t as i32 % 300, std::sync::atomic::Ordering::Relaxed);
        hub.ticks = t;
        hub.end_tick();
    }
    // The broadcast may go out through the connection's writer: wait for the last of it.
    let mut lists = Vec::new();
    while let Ok(sent) = rx.recv_timeout(std::time::Duration::from_millis(300)) {
        let bodies = match sent {
            crate::lan::Out::Packet(body) => vec![body],
            crate::lan::Out::Packets(many) => many,
            crate::lan::Out::Disconnect(_) => Vec::new(),
        };
        for body in bodies {
            let mut reader = horizon_protocol::buf::Reader::new(&body);
            let Ok(id) = reader.varint() else { continue };
            if let Ok(C::PlayerInfoUpdate(update)) = C::decode(id, reader.rest())
                && update.actions == 16
            {
                lists.push(update.entries.iter().map(|e| (e.uuid, e.latency)).collect());
            }
        }
    }
    lists
}

/// On ticks 0, 601 and 1202, and only then, the list goes out, with each one's latency of that tick.
#[test]
fn the_latencies_are_sent_on_the_tick_they_are_due_with_that_ticks_values() {
    assert_eq!(
        latency_lists(1203),
        [vec![(1, Some(0))], vec![(1, Some(1))], vec![(1, Some(2))]]
    );
}
