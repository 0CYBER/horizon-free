//! Clientbound entity updates, before framing or compression.
use super::Recorder;
use horizon_client::Result;
use horizon_protocol::packets::play::{
    Clientbound, MoveEntity, MoveEntityPos, MoveEntityPosRot, MoveEntityRot, RotateHead, VecDelta,
};

const NAME: &str = "packet.encode";
const ROUNDS: usize = 4096;

// Protocol 779 bodies including the packet IDs. Check every repetition, including
// the boundaries between packets, independently of the encoder and decoder.
const EXPECTED: [&[u8]; 4] = [
    &[55, 42, 1, 0, 64, 0, 0, 255, 224],
    &[56, 172, 2, 0, 255, 0, 0, 128, 0, 1, 32, 240],
    &[58, 42, 1, 192, 8],
    &[86, 172, 2, 48],
];

fn sequence() -> [Clientbound; 4] {
    [
        Clientbound::MoveEntityPos(MoveEntityPos(MoveEntity {
            id: 42,
            delta: Some(VecDelta::Linear([64, 0, -32])),
            rotation: None,
            on_ground: true,
        })),
        Clientbound::MoveEntityPosRot(MoveEntityPosRot(MoveEntity {
            id: 300,
            delta: Some(VecDelta::Linear([-256, 128, 1])),
            rotation: Some((32, -16)),
            on_ground: false,
        })),
        Clientbound::MoveEntityRot(MoveEntityRot(MoveEntity {
            id: 42,
            delta: None,
            rotation: Some((-64, 8)),
            on_ground: true,
        })),
        Clientbound::RotateHead(RotateHead {
            id: 300,
            head_yaw: 48,
        }),
    ]
}

fn check(bodies: &[Vec<u8>]) -> Result<()> {
    if bodies.len() != 16_384
        || bodies
            .as_chunks::<{ EXPECTED.len() }>()
            .0
            .iter()
            .any(|round| round.as_slice() != EXPECTED)
    {
        return Err("packet.encode: unexpected packet count or body".into());
    }
    Ok(())
}

pub(super) fn encode(recorder: &mut Recorder) -> Result<()> {
    if !recorder.wants(NAME) {
        return Ok(());
    }
    let packets = &sequence();
    let operations = ROUNDS * packets.len();
    let mut bodies = Vec::with_capacity(operations);
    // Keep each encode() allocation, as in LAN entity broadcasts. The recorder hashes
    // the complete bodies after stopping the counters. Validate and drop them there too.
    let output = &mut bodies;
    recorder.measure(NAME, operations as u64, move || {
        for _ in 0..ROUNDS {
            for packet in packets {
                output.push(packet.encode());
            }
        }
        output
    })?;
    check(&bodies)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_every_packet_in_order() {
        let packets = sequence();
        let mut bodies: Vec<_> = (0..ROUNDS)
            .flat_map(|_| packets.iter().map(Clientbound::encode))
            .collect();
        check(&bodies).unwrap();
        bodies.last_mut().unwrap()[3] ^= 1;
        assert!(check(&bodies).is_err());
        bodies.pop();
        assert!(check(&bodies).is_err());
        assert!(check(&[]).is_err());
    }
}
