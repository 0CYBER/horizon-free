//! Which chunks of a region's first row are old, for `tools/test_old_chunk_parity.py`.
use horizon_client::{chunk::LevelShape, save::SaveDir};
use std::{error::Error, fs, io::Write, path::PathBuf};

pub fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = crate::args().collect();
    let save = SaveDir::new(PathBuf::from(&args[1]), LevelShape::OVERWORLD);
    let mut out = fs::File::create(&args[2])?;
    let region = save.old_chunk_bits(0, 0)[0];
    for x in 0..32 {
        let old = save.is_old_chunk(x, 0);
        assert_eq!(
            region >> x & 1 == 1,
            old,
            "chunk {x}: its region says otherwise"
        );
        writeln!(out, "{x} {old}")?;
    }
    Ok(())
}
