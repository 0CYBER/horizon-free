//! A client's answer to a right click on a boat, a chest boat, a cow or a mannequin, as far as leads go.
use horizon_client::{
    Result,
    mobs::{
        Species,
        leash::{BoatClick, BoatLeashHolder, ClickAnswer, LeashClick, LeashItem, is_leashable},
    },
};
use std::io::Write;

const ITEMS: [(&str, LeashItem); 3] = [
    ("lead", LeashItem::Lead),
    ("shears", LeashItem::Shears),
    ("stick", LeashItem::Other),
];
const HOLDERS: [(&str, Option<BoatLeashHolder>); 4] = [
    ("none", None),
    ("self", Some(BoatLeashHolder::Clicker)),
    ("player", Some(BoatLeashHolder::OtherPlayer)),
    ("mob", Some(BoatLeashHolder::NotPlayer)),
];

fn name(answer: ClickAnswer) -> &'static str {
    match answer {
        ClickAnswer::Pass => "PASS",
        ClickAnswer::Consume => "CONSUME",
        ClickAnswer::Success => "SUCCESS",
    }
}

pub fn main() -> Result<()> {
    let args: Vec<String> = crate::args().collect();
    let mut out = std::io::BufWriter::new(std::fs::File::create(&args[2])?);
    let flags = [false, true];
    for (boat, chest) in [("boat", false), ("chest_boat", true)] {
        for (item_name, item) in ITEMS {
            for (holder_name, holder) in HOLDERS {
                for bits in 0..16 {
                    let [holds_leads, sneaking, out_of_control, has_room] =
                        [3, 2, 1, 0].map(|bit| flags[bits >> bit & 1]);
                    let click = BoatClick {
                        chest,
                        item,
                        holder,
                        holds_leads,
                        sneaking,
                        out_of_control,
                        has_room,
                    };
                    let answer = name(click.client_answer());
                    writeln!(
                        out,
                        "{boat} minecraft:{item_name} holder={holder_name} holds={holds_leads} sneaking={sneaking} spinning={out_of_control} room={has_room} => {answer}"
                    )?;
                }
            }
        }
    }
    for (entity, species) in [("cow", Species::Cow), ("mannequin", Species::Mannequin)] {
        let leashable = is_leashable(species);
        // Nothing can hold the lead of an entity that takes none.
        let holders = if leashable {
            &HOLDERS[..]
        } else {
            &HOLDERS[..1]
        };
        for (item_name, item) in ITEMS {
            for &(holder_name, holder) in holders {
                for holds_leads in flags {
                    let click = LeashClick {
                        leashable,
                        item,
                        holder,
                        holds_leads,
                    };
                    let answer = name(click.client_answer());
                    for sneaking in flags {
                        writeln!(
                            out,
                            "{entity} minecraft:{item_name} holder={holder_name} holds={holds_leads} sneaking={sneaking} => {answer}"
                        )?;
                    }
                }
            }
        }
    }
    Ok(())
}
