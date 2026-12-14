//! `Level.isRaining` for the joiner's initial rain packets
//! (`PlayerList.sendLevelInfo` sends them exactly when it holds), over the
//! overworld, nether and end dimension shapes. Input lines are
//! `<dimension> <rain level f32 bits hex>`; the output names the dimension,
//! the rain level at partial tick 1.0 and whether it rains.
use horizon_client::{chunk::LevelShape, lan::hub::level_is_raining, world::World};
use horizon_world::registry::BlockStateId;
use std::{fmt::Write, fs};

pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = crate::args().collect();
    let mut output = String::new();
    let mut world = World::new(BlockStateId(0), 0);
    for (case, line) in fs::read_to_string(&args[1])?.lines().enumerate() {
        let p: Vec<&str> = line.split_whitespace().collect();
        let (dimension, shape) = match p[0] {
            "overworld" => ("minecraft:overworld", LevelShape::OVERWORLD),
            "the_nether" => ("minecraft:the_nether", LevelShape::NETHER),
            "the_end" => ("minecraft:the_end", LevelShape::END),
            other => panic!("{other}"),
        };
        let rain = f32::from_bits(u32::from_str_radix(p[1], 16)?);
        world.shape = shape;
        world.weather.rain_level = (rain, rain);
        writeln!(
            output,
            "{case} {} {} {:08x} {}",
            p[0],
            p[1],
            world.weather.rain_level.1.to_bits(),
            level_is_raining(dimension, &world) as u8
        )?;
    }
    fs::write(&args[2], output)?;
    Ok(())
}
