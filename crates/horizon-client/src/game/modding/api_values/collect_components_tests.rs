use super::{add_implicit_components, merge_components};
use horizon_core::nbt::{Compound, Tag, parse_snbt};

fn saved() -> Tag {
    parse_snbt("{id:\"test:bin\",x:1,y:2,z:3,components:{\"minecraft:custom_name\":\"Bin\",\"test:energy\":1}}")
        .unwrap()
        .0
}

#[test]
fn hook_components_go_over_the_stored_ones() {
    let mut tag = saved();
    let added = Compound::from([("test:energy".into(), Tag::Int(40))]);
    merge_components(&mut tag, Some(added));
    let components = tag.get("components").unwrap();
    assert_eq!(components.get("test:energy"), Some(&Tag::Int(40)));
    assert_eq!(
        components.get("minecraft:custom_name"),
        Some(&Tag::String("Bin".into()))
    );
}

#[test]
fn a_loot_roll_collects_the_added_components_and_keeps_its_own() {
    let mut collected = Some(Tag::Compound(Compound::from([(
        "minecraft:custom_name".into(),
        Tag::String("Bin".into()),
    )])));
    let added = Compound::from([("test:energy".into(), Tag::Int(40))]);
    add_implicit_components(&mut collected, Some(added));
    let collected = collected.expect("still collected");
    assert_eq!(collected.get("test:energy"), Some(&Tag::Int(40)));
    assert_eq!(
        collected.get("minecraft:custom_name"),
        Some(&Tag::String("Bin".into()))
    );

    let mut none = None;
    add_implicit_components(&mut none, Some(Compound::new()));
    assert_eq!(none, None, "a roll without a block entity collects nothing");
}

#[test]
fn no_answer_leaves_the_saved_tag_as_it_was() {
    let mut tag = saved();
    merge_components(&mut tag, None);
    merge_components(&mut tag, Some(Compound::new()));
    assert_eq!(tag, saved());
}
