//! Prints Horizon's entity type facts for the vanilla entity types `VanillaEntityTypeFactsExporter`
//! lists (tools/test_entity_type_facts_parity.py): one `<id>\tspecies\t<Variant>` line per type in the
//! mob table, then per type the entity type tags the game's data puts it in (`<id>\ttag\t<tag>`),
//! the vanilla classes its kind extends (`<id>\tfact\t<class>`), the door goal it registers
//! (`<id>\tgoal\t<goal>`), the conversions it can run (`<id>\tconverts\t<water|snow>\t<target>`),
//! the ones it shakes on (`<id>\tshiver\t<water|snow>`), the two
//! seat points of `riders`, grown and baby (`<id>\tseat\t<vehicle|rider>[_baby]\t<x> <y> <z>`),
//! the attack interval of a zombie kind's `ZombieAttackGoal` (`<id>\tmelee\t<ticks>`) and
//! whether its `RangedAttackGoal` stops in range (`<id>\tranged\t<stops|closes>`), read from
//! the goals the kind registers.
//!
//! usage: entity_type_facts_fixture RESOURCES VANILLA OUTPUT
use horizon_client::mobs::{Mob, MobTypes, doors, riders, undead};
use std::{collections::BTreeSet, fs, path::Path, sync::Arc};

fn text([x, y, z]: [f64; 3]) -> String {
    format!("{x} {y} {z}")
}

/// `positionRider`'s two points of `riders`, for the grown or the baby mob (`baby` is `_baby` or empty).
fn seats(out: &mut BTreeSet<String>, id: &str, mob: &Mob, baby: &str) {
    out.insert(format!(
        "{id}\tseat\tvehicle{baby}\t{}",
        text(riders::passenger_attachment_at(mob, 0))
    ));
    // The vehicle is the exporter's pig: its width decides a spider's own seat.
    out.insert(format!(
        "{id}\tseat\trider{baby}\t{}",
        text([0.0, riders::vehicle_attachment(mob, 0.9), 0.0])
    ));
}

pub fn main() -> horizon_client::Result<()> {
    let args: Vec<String> = crate::args().collect();
    let root = Path::new(
        args.get(1)
            .ok_or("usage: entity_type_facts_fixture RESOURCES VANILLA OUTPUT")?,
    );
    let types = MobTypes::load(root)?;
    let tags = horizon_client::items::load_tags(
        root,
        "entity_type",
        &horizon_world::loot::PackOverlay::NONE,
    )?;
    let mut out = BTreeSet::new();
    let vanilla = fs::read_to_string(args.get(2).ok_or("missing VANILLA")?)?;
    for id in vanilla
        .lines()
        .map(|l| l.split('\t').next().unwrap_or_default())
    {
        let Some(kind) = types.types.get(id) else {
            continue;
        };
        let species = kind.species;
        out.insert(format!("{id}\tspecies\t{species:?}"));
        for (tag, members) in &tags {
            if members.contains(id) {
                out.insert(format!("{id}\ttag\t{tag}"));
            }
        }
        if doors::is_zombie(species) {
            out.insert(format!("{id}\tfact\tZombie"));
        }
        for (freezing, which) in [(false, "water"), (true, "snow")] {
            if let Some(target) = undead::conversion(species, freezing) {
                out.insert(format!("{id}\tconverts\t{which}\t{target}"));
            }
        }
        let mut mob = Mob::new(
            1,
            Arc::new(kind.clone()),
            horizon_core::geometry::Vec3::new(0.0, 64.0, 0.0),
            0.0,
        );
        if mob.ai.goals.has("BreakDoor") {
            out.insert(format!("{id}\tgoal\tBreakDoor"));
        }
        // The attack goals of the zombie kinds, as the exporter reads them from a `Zombie`.
        if doors::is_zombie(species) {
            for ticks in mob.ai.goals.zombie_attack_intervals() {
                out.insert(format!("{id}\tmelee\t{ticks}"));
            }
            for stops in mob.ai.goals.ranged_stops_when_in_range() {
                let fact = if stops { "stops" } else { "closes" };
                out.insert(format!("{id}\tranged\t{fact}"));
            }
        }
        mob.extra.counter2 = 1;
        if undead::shivering(&mob) {
            out.insert(format!("{id}\tshiver\twater"));
        }
        mob.extra.counter2 = 0;
        mob.extra.frostbite_conversion = 1;
        if undead::shivering(&mob) {
            out.insert(format!("{id}\tshiver\tsnow"));
        }
        mob.extra.frostbite_conversion = 0;
        seats(&mut out, id, &mob, "");
        if horizon_client::mobs::species::can_be_a_baby(species) {
            horizon_client::mobs::finalize::set_baby(&mut mob, true);
            seats(&mut out, id, &mob, "_baby");
        }
    }
    fs::write(
        args.get(3).ok_or("missing OUTPUT")?,
        out.into_iter().collect::<Vec<_>>().join("\n") + "\n",
    )?;
    Ok(())
}
