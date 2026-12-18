//! Search tooltip companion for tools/test_search_tooltip_parity.py: the
//! lines `item_tooltip::lines` gives each stack (SNBT, one per line), joined
//! by " | " ("-" when there are none), as the creative search cache builds
//! them (no attribute listener, no translations).
use horizon_client::{
    enchant::Enchantments,
    item_data::parse_stack,
    item_tooltip::{NoAttributeListener, lines},
};
use std::{error::Error, fmt::Write};

pub fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = crate::args().collect();
    let input = std::fs::read_to_string(&args[1])?;
    let mut output = String::new();
    for line in input
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let stack = parse_stack(line)?.ok_or("empty stack")?;
        let lines = lines(
            &stack,
            None,
            &NoAttributeListener,
            &Enchantments::default(),
            &|_| None,
            &|_| None,
        );
        if lines.is_empty() {
            writeln!(output, "-")?;
        } else {
            writeln!(output, "{}", lines.join(" | "))?;
        }
    }
    std::fs::write(&args[2], output)?;
    Ok(())
}
