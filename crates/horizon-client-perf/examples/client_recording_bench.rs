//! Measure ClientPerf::frame (including the shared ServerPerf::tick) without a game or GPU.
//! cargo run --profile fast -p horizon-client-perf --example client_recording_bench

use horizon_client_perf::client_perf::{ClientPerf, SLOW_FRAME_MS, request::StartOptions};
use horizon_client_perf::server_perf::{TickDetail, WorldCounts};
use horizon_client_render::spans::Span;
use horizon_perf_format::v1::{Start, StopReason, Trigger};
use std::time::Instant;

const FPS: u32 = 60;
const SECONDS: u32 = 60;
const FRAMES: u32 = SECONDS * FPS;
const RUNS: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Health,
    Capture,
    CaptureWithDetail,
}

fn measure(perf: &mut ClientPerf, origin: f64, mode: Mode) -> f64 {
    let dir = tempfile::tempdir().unwrap();
    if mode != Mode::Health {
        let options = StartOptions {
            samples: false,
            ..Default::default()
        };
        perf.start(
            origin,
            dir.path(),
            Trigger::Ctl,
            &options,
            Start::default(),
            vec![],
        )
        .unwrap();
    }
    // Children precede their parent, as in the render thread's raw span buffer.
    let spans =
        [("terrain", 2.0, 1), ("entities", 1.0, 1), ("draw", 4.0, 0)].map(|(name, ms, depth)| {
            Span {
                name,
                ms,
                depth,
                cpu_ms: None,
            }
        });
    let start = Instant::now();
    for frame in 1..=FRAMES {
        let t = origin + f64::from(frame) / f64::from(FPS);
        let detail = (mode == Mode::CaptureWithDetail).then(|| TickDetail {
            cpu_ms: Some(5.0),
            spans: spans.to_vec(),
        });
        perf.frame(
            t,
            1000.0 / FPS as f32,
            5.0,
            Some(3.0),
            detail,
            WorldCounts::default,
        );
    }
    let elapsed = start.elapsed();

    if mode != Mode::Health {
        assert!(perf.stop(origin + f64::from(SECONDS), StopReason::Normal));
        let saved = perf.take_saved(true).pop().unwrap().unwrap();
        let capture = horizon_perf::read_capture(&std::fs::read(saved.path).unwrap()).unwrap();
        let summary = &capture.spans[0];
        assert_eq!(summary.count, u64::from(FRAMES));
        let expected = if mode == Mode::CaptureWithDetail {
            spans.len()
        } else {
            0
        };
        assert_eq!(summary.spans.len(), expected);
        assert!(summary.spans.iter().all(|span| span.seen == summary.count));
        assert_eq!(
            capture.stop[0].overhead.as_ref().unwrap().dropped_messages,
            0
        );
    }
    elapsed.as_secs_f64() * 1e9 / f64::from(FRAMES)
}

fn main() {
    // A single simulated clock and recorder keep one background gauge worker across trials.
    let mut perf = ClientPerf::new(SLOW_FRAME_MS);
    let mut origin = 0.0;
    let mut trial = |mode| {
        let ns = measure(&mut perf, origin, mode);
        origin += f64::from(SECONDS);
        ns
    };
    let modes = [Mode::Health, Mode::Capture, Mode::CaptureWithDetail];
    for mode in modes {
        trial(mode);
    }
    let mut samples = [[0.0; RUNS]; 3];
    for run in 0..RUNS {
        // Give each mode equal turns running first, second and last.
        for offset in 0..modes.len() {
            let i = (run + offset) % modes.len();
            samples[i][run] = trial(modes[i]);
        }
    }
    println!("{RUNS} runs of {FRAMES} frames at {FPS} simulated fps, median wall ns/frame");
    for (mode, mut times) in modes.into_iter().zip(samples) {
        times.sort_unstable_by(f64::total_cmp);
        println!("{mode:?}: {:.1}", times[RUNS / 2]);
    }
}
