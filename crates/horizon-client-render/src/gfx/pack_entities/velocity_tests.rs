use super::{Motion, NO_PREVIOUS};

/// Two mobs (ids 7 and 9) and a run of unmarked geometry (id 0); `copied` places CPU
/// vertices `first..first + n` at buffer index `at`.
fn frame(order: [(u64, u32); 2], copied: &[(u32, u32, u32)]) -> Motion {
    let mut marks = Vec::new();
    let mut cpu = 0;
    for (id, n) in order {
        marks.push((cpu, id));
        cpu += n;
    }
    marks.push((cpu, 0));
    let mut m = Motion::default();
    m.collect(&marks, &[], cpu + 2, 0, copied);
    m
}

/// The same mob's vertices find themselves however the frame's order and the buffer's
/// layout moved between frames; geometry of no entity, and vertices not in the buffer,
/// find nothing.
#[test]
fn each_vertex_finds_its_copy_from_last_frame() {
    // Last frame: mob 7 (4 vertices) then mob 9 (2), copied whole from buffer index 10.
    let before = frame([(7, 4), (9, 2)], &[(0, 10, 8)]);
    // This frame: mob 9 first, then mob 7, at buffer index 0; 9's last vertex not drawn.
    let now = frame([(9, 2), (7, 4)], &[(0, 0, 1), (2, 1, 6)]);
    let mut out = vec![NO_PREVIOUS; 8];
    now.link(&before, &mut out);
    // 9's first vertex (buffer 0) was 10 + 4; 7's four (buffer 1..5) were 10..14.
    assert_eq!(
        out,
        [14, 10, 11, 12, 13, NO_PREVIOUS, NO_PREVIOUS, NO_PREVIOUS]
    );
}

/// A mob whose vertex count changed (armor put on, an item picked up) gets no velocity
/// this frame rather than the wrong vertices'.
#[test]
fn a_changed_model_gets_none() {
    let before = frame([(7, 4), (9, 2)], &[(0, 0, 8)]);
    let now = frame([(7, 6), (9, 2)], &[(0, 0, 10)]);
    let mut out = vec![NO_PREVIOUS; 10];
    now.link(&before, &mut out);
    assert!(out[..6].iter().all(|&i| i == NO_PREVIOUS));
    assert_eq!(out[6..8], [4, 5]);
}

/// GPU-posed vertices come first in the buffer: each mob's posed part is matched by its
/// own posed count, then its CPU part.
#[test]
fn posed_and_cpu_parts_match_separately() {
    let marks = [(0, 7), (2, 9), (2, 0)];
    let mut before = Motion::default();
    // Mob 7: 3 posed (0..3) and 2 CPU; mob 9: 1 posed (3), no CPU.
    before.collect(&marks, &[0, 3, 4], 2, 4, &[(0, 4, 2)]);
    let mut now = Motion::default();
    // Mob 9 posed first this frame (0), then mob 7 (1..4).
    now.collect(&[(0, 9), (0, 7), (2, 0)], &[0, 1, 4], 2, 4, &[(0, 4, 2)]);
    let mut out = vec![NO_PREVIOUS; 6];
    now.link(&before, &mut out);
    assert_eq!(out, [3, 0, 1, 2, 4, 5]);
}
