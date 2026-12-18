//! Saved ItemStack components re-encoded as their codecs write them;
//! input is label and stack SNBT (the stored-enchantment-patch probe's form).
use horizon_items::item_data::{canon_stack, parse_stack};
use std::{
    fs::File,
    io::{BufRead, BufReader, BufWriter, Write},
};

fn main() -> horizon_items::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let mut output = BufWriter::new(File::create(&args[2])?);
    for line in BufReader::new(File::open(&args[1])?).lines() {
        let line = line?;
        let (label, stack) = line.split_once('\t').ok_or("fixture separator")?;
        let stack = parse_stack(stack)?.ok_or("expected a nonempty stack")?;
        writeln!(output, "{}\t{}", label, canon_stack(Some(&stack)))?;
    }
    Ok(())
}
