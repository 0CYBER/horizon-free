//! Measures `jobs::Pool` multi-worker dispatch throughput (with idle sibling
//! sources registered, exercising throttled quiet-source scans, atomic
//! `last_job_nanos`, padded `PerWorker` slots, and single-pass `choose_job`)
//! alongside a twin padded-vs-packed multi-lane `SeqCst` atomic benchmark
//! modeling `OrderedDraws::lanes`.
//!
//! `cargo run --profile fast -p horizon-threads --example jobs_dispatch_bench`

use horizon_threads::jobs::{Class, PerWorker, Pool, Rank, Source};
use std::hint::black_box;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[repr(align(64))]
struct Padded<T>(T);

impl<T> Deref for Padded<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

struct BusySource {
    remaining: AtomicUsize,
    done: AtomicUsize,
    per_worker: PerWorker<u64>,
}

impl Source for BusySource {
    fn next(&self) -> Option<Rank> {
        (self.remaining.load(Ordering::Relaxed) > 0).then_some(Rank::new(Class::Near, 0))
    }

    fn queued(&self) -> usize {
        self.remaining.load(Ordering::Relaxed)
    }

    fn run(&self, worker: usize) -> bool {
        let mut cur = self.remaining.load(Ordering::Relaxed);
        loop {
            if cur == 0 {
                return false;
            }
            match self.remaining.compare_exchange_weak(
                cur,
                cur - 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(now) => cur = now,
            }
        }
        self.per_worker
            .with(worker, || 0u64, |acc| *acc = acc.wrapping_add(1));
        self.done.fetch_add(1, Ordering::Release);
        true
    }
}

struct QuietSource {
    polls: AtomicUsize,
}

impl Source for QuietSource {
    fn next(&self) -> Option<Rank> {
        self.polls.fetch_add(1, Ordering::Relaxed);
        None
    }

    fn run(&self, _worker: usize) -> bool {
        false
    }
}

fn bench_jobs_dispatch(workers: usize, jobs: usize, runs: usize) {
    let pool = Pool::with_idle_release(workers, "bench-jobs", Duration::from_secs(5));
    let quiet: Vec<_> = (0..3)
        .map(|_| {
            Arc::new(QuietSource {
                polls: AtomicUsize::new(0),
            })
        })
        .collect();
    let _quiet_regs: Vec<_> = quiet.iter().map(|s| pool.register(s.clone())).collect();
    let busy = Arc::new(BusySource {
        remaining: AtomicUsize::new(0),
        done: AtomicUsize::new(0),
        per_worker: PerWorker::new(pool.threads()),
    });
    let busy_reg = pool.register(busy.clone());

    let mut samples_ns = Vec::with_capacity(runs);
    for _ in 0..runs {
        busy.done.store(0, Ordering::SeqCst);
        busy.remaining.store(jobs, Ordering::SeqCst);
        let start = Instant::now();
        busy_reg.notify_all();
        while busy.done.load(Ordering::Acquire) < jobs {
            std::hint::spin_loop();
        }
        let elapsed = start.elapsed();
        samples_ns.push(elapsed.as_nanos() as f64 / jobs as f64);
    }
    samples_ns.sort_by(f64::total_cmp);
    let median = samples_ns[samples_ns.len() / 2];
    let total_polls: usize = quiet.iter().map(|q| q.polls.load(Ordering::Relaxed)).sum();
    let polls_per_job = total_polls as f64 / (jobs * runs * quiet.len()) as f64;
    println!(
        "jobs_dispatch ({workers} workers, {jobs} jobs x {runs}): median {median:.1} ns/job, quiet source polls/job = {polls_per_job:.2}"
    );
}

fn bench_ordered_lanes<const PAD: bool>(lanes: usize, iters: usize, runs: usize) -> f64 {
    let mut samples = Vec::with_capacity(runs);
    for _ in 0..runs {
        let go = AtomicBool::new(false);
        let elapsed = if PAD {
            let slots: Box<[Padded<AtomicUsize>]> =
                (0..lanes).map(|_| Padded(AtomicUsize::new(0))).collect();
            let start = Instant::now();
            std::thread::scope(|s| {
                for lane in 0..lanes {
                    let slots = &slots;
                    let go = &go;
                    s.spawn(move || {
                        while !go.load(Ordering::Acquire) {
                            std::hint::spin_loop();
                        }
                        let mut acc = 0usize;
                        for step in 1..=iters {
                            slots[lane].store(step, Ordering::SeqCst);
                            // Most items never draw from the shared stream; check sibling
                            // lanes periodically as drawing items do.
                            if step & 15 == 0 {
                                for (k, slot) in slots.iter().enumerate() {
                                    if k != lane {
                                        acc = acc.wrapping_add(slot.load(Ordering::Acquire));
                                    }
                                }
                            }
                        }
                        black_box(acc);
                    });
                }
                go.store(true, Ordering::Release);
            });
            start.elapsed()
        } else {
            let slots: Box<[AtomicUsize]> = (0..lanes).map(|_| AtomicUsize::new(0)).collect();
            let start = Instant::now();
            std::thread::scope(|s| {
                for lane in 0..lanes {
                    let slots = &slots;
                    let go = &go;
                    s.spawn(move || {
                        while !go.load(Ordering::Acquire) {
                            std::hint::spin_loop();
                        }
                        let mut acc = 0usize;
                        for step in 1..=iters {
                            slots[lane].store(step, Ordering::SeqCst);
                            if step & 15 == 0 {
                                for (k, slot) in slots.iter().enumerate() {
                                    if k != lane {
                                        acc = acc.wrapping_add(slot.load(Ordering::Acquire));
                                    }
                                }
                            }
                        }
                        black_box(acc);
                    });
                }
                go.store(true, Ordering::Release);
            });
            start.elapsed()
        };
        samples.push(elapsed.as_nanos() as f64 / (lanes * iters) as f64);
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn main() {
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(2, 4);
    bench_jobs_dispatch(workers, 50_000, 7);

    let lanes = workers;
    let iters = 200_000;
    let packed = bench_ordered_lanes::<false>(lanes, iters, 7);
    let padded = bench_ordered_lanes::<true>(lanes, iters, 7);
    let speedup = (packed / padded - 1.0) * 100.0;
    println!(
        "ordered_lanes ({lanes} lanes, {iters} SeqCst steps): packed {packed:.1} ns/op, padded {padded:.1} ns/op ({speedup:+.1}%)"
    );
}
