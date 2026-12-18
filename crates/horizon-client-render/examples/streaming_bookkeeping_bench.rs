//! Section streaming bookkeeping: how long the upload queue's CPU scheduling
//! work takes, with no meshing and no GPU. `PendingUploads` is driven through
//! a fixed-seed travel sequence — mesh batches arriving each frame for the
//! columns around a moving centre, a budgeted nearest-first drain (peek then
//! pop, as the frame does), column removals as the centre leaves columns
//! behind, and section removals for edits — over columns and sections at a
//! render-distance-like scale.
//!
//! Output is per-phase times (median over rounds) and a hash of every popped,
//! spent and removed key plus the final queue length: the hash must be identical on
//! every round and every branch — an optimisation may change the cost, never
//! the bookkeeping's outcome. `--small` shrinks the sequence for instruction
//! counting (callgrind); `--json` prints a machine-readable summary.
//!
//! `cargo run --profile fast -p horizon-client-render --example streaming_bookkeeping_bench [-- --small | --json]`
use horizon_client_render::{
    fast_hash::FxHashSet,
    mesher::SectionMesh,
    streaming::{PendingUploads, upload_mesh_bytes},
};
use std::time::Instant;

/// Fixed seed: the same sequence on every run and every branch.
const SEED: u64 = 0x51ab_3c9d_77e0_11f3;

struct Noise(u64);
impl Noise {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// A value in `0..n`.
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    /// A value in `-n..=n`.
    fn around(&mut self, n: i32) -> i32 {
        self.below((2 * n + 1) as u64) as i32 - n
    }
}

fn mix(hash: &mut u64, x: u64, y: u64, z: u64) {
    let mut h = *hash ^ x.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h = h.rotate_left(27) ^ y.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    h = h.rotate_left(31) ^ z.wrapping_mul(0x1656_667B_19E3_7793);
    *hash = h;
}

struct Frame {
    centre: (i32, i32),
    cam_y: i32,
    prune: bool,
    arrivals: Vec<((i32, i32, i32), u64)>,
    gone_columns: FxHashSet<(i32, i32)>,
    gone_keys: Vec<(i32, i32, i32)>,
}

struct Scenario {
    radius: i32,
    frames: Vec<Frame>,
}

const SECTIONS: i32 = 24;
const ARRIVALS: usize = 64;
const DRAIN: usize = 24;

fn scenario(frames: usize, radius: i32) -> Scenario {
    let mut noise = Noise(SEED);
    let mut centre = (0, 0);
    let mut frames_out = Vec::with_capacity(frames);
    let mut previous: Vec<(i32, i32, i32)> = Vec::new();
    // Each past frame's arrival columns, so a removal event can name columns
    // whose sections are actually queued (a successful removal, not a miss).
    let mut history: Vec<Vec<(i32, i32)>> = Vec::with_capacity(frames);
    let mut cam_y = 4;
    for f in 0..frames {
        if f > 0 && f % 97 == 0 {
            centre = (centre.0 + 40, centre.1 - 31);
        }
        // The centre chunk changes on some frames and the camera section on
        // far fewer, as a moving player crosses chunk and section bounds.
        let step = if noise.below(4) == 0 {
            (noise.around(1), noise.around(1))
        } else {
            (0, 0)
        };
        centre = (centre.0 + step.0, centre.1 + step.1);
        let moved = step != (0, 0) || f % 97 == 0;
        if noise.below(25) == 0 {
            cam_y = 4 + (noise.below(7) as i32);
        }
        let mut arrivals = Vec::with_capacity(ARRIVALS);
        for _ in 0..ARRIVALS {
            // A tenth of the batch re-meshes a section already queued (or
            // just arrived), as edits and relights do.
            if !previous.is_empty() && noise.below(10) == 0 {
                let key = previous[(noise.next() as usize) % previous.len()];
                arrivals.push((key, noise.next()));
                continue;
            }
            let key = (
                centre.0 + noise.around(radius + 2),
                noise.below(SECTIONS as u64) as i32,
                centre.1 + noise.around(radius + 2),
            );
            arrivals.push((key, noise.next()));
        }
        previous = arrivals.iter().map(|(k, _)| *k).collect();
        history.push(arrivals.iter().map(|((x, _, z), _)| (*x, *z)).collect());
        // Columns a couple of frames back still sit in the backlog (arrivals
        // outrun the drain), so removing them takes queued sections out;
        // edited sections are sampled around the centre as before.
        let mut gone_columns = FxHashSet::default();
        if f % 13 == 12 && f >= 2 {
            for column in &history[f - 2] {
                if gone_columns.len() >= 24 {
                    break;
                }
                gone_columns.insert(*column);
            }
        }
        let mut gone_keys = Vec::new();
        if f % 17 == 16 {
            for _ in 0..30 {
                gone_keys.push((
                    centre.0 + noise.around(radius),
                    noise.below(SECTIONS as u64) as i32,
                    centre.1 + noise.around(radius),
                ));
            }
        }
        frames_out.push(Frame {
            centre,
            cam_y,
            prune: moved,
            arrivals,
            gone_columns,
            gone_keys,
        });
    }
    Scenario {
        radius,
        frames: frames_out,
    }
}

#[derive(Default, Clone, Copy)]
struct Phases {
    push: f64,
    drain: f64,
    remove_columns: f64,
    remove_keys: f64,
}

/// Fold every spent mesh's key and tag into the state hash, emptying `spent`.
fn mix_spent(hash: &mut u64, spent: &mut Vec<((i32, i32, i32), SectionMesh)>) {
    for ((x, y, z), mesh) in spent.drain(..) {
        mix(
            hash,
            mesh.visibility ^ u64::from(y as u32),
            x as u64,
            z as u64,
        );
    }
}

fn run_once(s: &Scenario) -> (Phases, u64, usize, usize, usize) {
    let mut pending = PendingUploads::new();
    let mut times = Phases::default();
    let mut spent: Vec<((i32, i32, i32), SectionMesh)> = Vec::new();
    let mut hash = 0x243f_6a88_85a3_08d3u64;
    let mut popped_total = 0usize;
    let mut removed_columns_total = 0usize;
    // A stale mesh handed in at the very start, spent at once.
    for frame in &s.frames {
        let (cx, cz) = frame.centre;
        let radius = s.radius;
        let loaded = |k: &(i32, i32, i32)| (k.0 - cx).abs() <= radius && (k.2 - cz).abs() <= radius;
        // The meshes arrive made (on the workers); making the empty stand-ins
        // here is the bench's, not the queue's, so it is outside the timer.
        let uploads: Vec<((i32, i32, i32), SectionMesh)> = frame
            .arrivals
            .iter()
            .map(|(key, tag)| {
                let mut mesh = SectionMesh::default();
                mesh.visibility = *tag;
                (*key, mesh)
            })
            .collect();
        let t = Instant::now();
        pending.push_batch(
            uploads,
            loaded,
            (frame.centre, frame.cam_y),
            frame.prune,
            &mut spent,
        );
        times.push += t.elapsed().as_secs_f64();
        // Outside the timer: the hash is the oracle, not the queue's work.
        mix_spent(&mut hash, &mut spent);

        let t = Instant::now();
        let mut drained = 0;
        while drained < DRAIN && !pending.is_empty() {
            let Some((peek, mesh)) = pending.peek_nearest() else {
                break;
            };
            let size = upload_mesh_bytes(mesh);
            hash ^= size.rotate_left(17);
            let (key, mesh) = pending.pop_nearest().expect("peeked above");
            debug_assert_eq!(key, peek);
            mix(
                &mut hash,
                mesh.visibility,
                key.0 as u64,
                key.1 as u64 ^ key.2 as u64,
            );
            spent.push((key, mesh));
            drained += 1;
        }
        times.drain += t.elapsed().as_secs_f64();
        popped_total += drained;
        for ((x, y, z), _) in spent.drain(..) {
            let _ = (x, y, z);
        }

        if !frame.gone_columns.is_empty() {
            let t = Instant::now();
            pending.remove_columns(&frame.gone_columns, &mut spent);
            times.remove_columns += t.elapsed().as_secs_f64();
            // Outside the timer, and the removed keys themselves are hashed:
            // which sections a removal took out is part of the outcome.
            removed_columns_total += spent.len();
            mix_spent(&mut hash, &mut spent);
        }
        if !frame.gone_keys.is_empty() {
            let t = Instant::now();
            pending.remove_keys(frame.gone_keys.iter().copied(), &mut spent);
            times.remove_keys += t.elapsed().as_secs_f64();
            mix_spent(&mut hash, &mut spent);
        }
    }
    let len = pending.len();
    mix(&mut hash, len as u64, popped_total as u64, 0);
    // The remaining queue drains in order: part of the outcome hash.
    while let Some((key, mesh)) = pending.pop_nearest() {
        mix(
            &mut hash,
            mesh.visibility,
            key.0 as u64,
            key.1 as u64 ^ key.2 as u64,
        );
    }
    (times, hash, len, popped_total, removed_columns_total)
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[mid - 1] + values[mid]) / 2.0
    } else {
        values[mid]
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let json = args.iter().any(|a| a == "--json");
    let small = args.iter().any(|a| a == "--small");
    let arg = |name: &str, default: usize| -> usize {
        args.windows(2)
            .find(|w| w[0] == name)
            .and_then(|w| w[1].parse().ok())
            .unwrap_or(default)
    };
    let frames = if small { 120 } else { arg("--frames", 300) };
    let rounds = if small { 1 } else { arg("--rounds", 5) };
    let radius = arg("--radius", 16) as i32;

    let s = scenario(frames, radius);
    let mut pushes = Vec::new();
    let mut drains = Vec::new();
    let mut columns = Vec::new();
    let mut keys = Vec::new();
    let mut totals = Vec::new();
    let mut hash = 0u64;
    let (mut final_len, mut popped, mut removed_columns) = (0usize, 0usize, 0usize);
    for round in 0..rounds {
        let started = Instant::now();
        let (times, h, len, p, removed) = run_once(&s);
        let total = started.elapsed().as_secs_f64();
        if round == 0 {
            hash = h;
            final_len = len;
            popped = p;
            removed_columns = removed;
            assert!(
                removed_columns > 0,
                "bench never exercised a successful column removal"
            );
        } else {
            assert_eq!(h, hash, "bookkeeping hash differs between rounds");
        }
        pushes.push(times.push);
        drains.push(times.drain);
        columns.push(times.remove_columns);
        keys.push(times.remove_keys);
        totals.push(total);
    }
    let ms = |values: &[f64]| median(values.to_vec()) * 1e3;
    let phases = [
        ("push_batch", ms(&pushes)),
        ("drain_peek_pop", ms(&drains)),
        ("remove_columns", ms(&columns)),
        ("remove_keys", ms(&keys)),
    ];
    let total_ms = ms(&totals);
    if json {
        println!(
            "{{\"hash\":\"{hash:016x}\",\"frames\":{frames},\"rounds\":{rounds},\"radius\":{radius},\"pending_final\":{final_len},\"popped\":{popped},\"removed_columns\":{removed_columns},\"push_batch_ms\":{:.3},\"drain_peek_pop_ms\":{:.3},\"remove_columns_ms\":{:.3},\"remove_keys_ms\":{:.3},\"total_ms\":{total_ms:.3}}}",
            phases[0].1, phases[1].1, phases[2].1, phases[3].1
        );
    } else {
        println!(
            "streaming bookkeeping: frames={frames} rounds={rounds} radius={radius} pending_final={final_len} popped={popped} removed_columns={removed_columns}"
        );
        println!("state_hash={hash:016x}");
        for (name, value) in &phases {
            println!("{name}: {value:.3} ms/round");
        }
        println!("total: {total_ms:.3} ms/round");
    }
}
