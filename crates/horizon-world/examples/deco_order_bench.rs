//! Timing harness for `decoration_order::vanilla_order`: a few calls per run,
//! so Callgrind can divide its instruction count by the call count.
use horizon_world::worldgen::decoration_order::vanilla_order;
use std::hint::black_box;
use std::time::Instant;

fn main() {
    let calls: u32 = match std::env::args().nth(1) {
        None => 32,
        Some(arg) => match arg.parse().ok().filter(|&n| n > 0) {
            Some(n) => n,
            None => {
                eprintln!("calls must be a positive integer, not {arg:?}");
                std::process::exit(2);
            }
        },
    };
    let radius: i32 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(32);
    black_box(vanilla_order((0, 0), radius));
    let start = Instant::now();
    for i in 0..calls {
        let center = (i as i32 * 3 - 40, i as i32 * 2 - 30);
        black_box(vanilla_order(center, radius));
    }
    let each = start.elapsed() / calls;
    eprintln!("{calls} calls at radius {radius}: {each:?}/call");
}
