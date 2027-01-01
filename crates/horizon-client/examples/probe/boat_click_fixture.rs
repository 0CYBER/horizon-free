//! A client's answer to a right click on a boat or chest boat.
use horizon_client::{
    Result,
    mobs::leash::{BoatClick, BoatLeashHolder, ClickAnswer, LeashItem},
};
use std::io::Write;

pub fn main() -> Result<()> {
    let args: Vec<String> = crate::args().collect();
    let mut out = std::io::BufWriter::new(std::fs::File::create(&args[2])?);
    let flags = [false, true];
    for (name, chest) in [("boat", false), ("chest_boat", true)] {
        for (item_name, item) in [
            ("lead", LeashItem::Lead),
            ("shears", LeashItem::Shears),
            ("stick", LeashItem::Other),
        ] {
            for (holder_name, holder) in [
                ("none", None),
                ("self", Some(BoatLeashHolder::Clicker)),
                ("player", Some(BoatLeashHolder::OtherPlayer)),
                ("mob", Some(BoatLeashHolder::NotPlayer)),
            ] {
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
                    let answer = match click.client_answer() {
                        ClickAnswer::Pass => "PASS",
                        ClickAnswer::Consume => "CONSUME",
                        ClickAnswer::Success => "SUCCESS",
                    };
                    writeln!(
                        out,
                        "{name} minecraft:{item_name} holder={holder_name} holds={holds_leads} sneaking={sneaking} spinning={out_of_control} room={has_room} => {answer}"
                    )?;
                }
            }
        }
    }
    Ok(())
}
