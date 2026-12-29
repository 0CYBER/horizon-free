//! The ticket map's slots as players move, for `tools/test_ticket_map_growth_parity.py`.
use horizon_world::worldgen::decoration_order::DecorationOrder;
use std::{error::Error, fs, io::Write};

pub fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = crate::args().collect();
    let mut out = fs::File::create(&args[2])?;
    for line in fs::read_to_string(&args[1])?.lines() {
        let ticks: Vec<Vec<Option<(i32, i32)>>> = serde_json::from_str(line)?;
        let mut order = DecorationOrder::default();
        for players in ticks {
            order.count_moves((0..).zip(players), |_| false);
            writeln!(out, "{}", order.ticket_slots())?;
        }
    }
    Ok(())
}
