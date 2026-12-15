//! Count or rejection for each SNBT stack in test_item_wire_parity.py.
use horizon_core::nbt::parse_snbt;
use horizon_items::item_nbt::item_from_persistent_nbt;

fn main() -> Result<(), String> {
    let path = std::env::args_os().nth(1).ok_or("expected fixture path")?;
    let fixtures = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    for line in fixtures.lines() {
        let (tag, used) = parse_snbt(line)?;
        if used != line.len() {
            return Err(format!("trailing input: {line}"));
        }
        match item_from_persistent_nbt(&tag) {
            Some(stack) => println!("{}", stack.count),
            None => println!("rejected"),
        }
    }
    Ok(())
}
