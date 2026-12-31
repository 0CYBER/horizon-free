//! A client's answer to food offered to a nautilus, on the prepared mob types.
use horizon_client::{
    Result,
    mobs::{Mob, MobTypes, nautilus},
};
use horizon_core::geometry::Vec3;
use std::{io::Write, path::Path, sync::Arc};

pub fn main() -> Result<()> {
    let args: Vec<String> = crate::args().collect();
    let types = MobTypes::load(Path::new(&args[1]))?;
    let mut out = std::io::BufWriter::new(std::fs::File::create(&args[2])?);
    let taming = ["minecraft:pufferfish".to_owned()];
    let flags = [false, true];
    for (name, babies) in [("nautilus", &flags[..]), ("zombie_nautilus", &flags[..1])] {
        let kind = Arc::new(types.types[&format!("minecraft:{name}")].clone());
        for item in ["minecraft:pufferfish", "minecraft:cod", "minecraft:stick"] {
            for &baby in babies {
                for bits in 0..16 {
                    let [locked, tame, hurt, sneaking] =
                        [3, 2, 1, 0].map(|bit| flags[bits >> bit & 1]);
                    let mut mob = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
                    mob.extra.age = if baby { -1 } else { 0 };
                    mob.extra.age_locked = locked;
                    mob.extra.tame = tame;
                    if hurt {
                        mob.health = 5.0;
                    }
                    let food = nautilus::is_food(&mob, item, &taming);
                    let answer = match (food, nautilus::food_swings(&mob, sneaking)) {
                        (false, _) => "-",
                        (true, true) => "SUCCESS",
                        (true, false) => "CONSUME",
                    };
                    writeln!(
                        out,
                        "{name} {item} baby={baby} locked={locked} tame={tame} hurt={hurt} sneaking={sneaking} => food={food} answer={answer}"
                    )?;
                }
            }
        }
    }
    Ok(())
}
