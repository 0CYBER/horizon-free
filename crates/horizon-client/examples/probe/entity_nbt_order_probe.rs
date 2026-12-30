//! Compare the command view of each saved entity and its copy in command storage.
use horizon_client::{
    command_storage::CommandStorage,
    data_cmd::{Op, modify_saved},
    entity_nbt::{CUSTOM_DATA_NAME, EntityData, command_entity_tag},
    nbt_path::NbtPath,
    snbt,
};
use horizon_core::nbt::{Limits, SavedTag, read_named_with_field_order};
use std::{fs, io::Write, path::Path};

fn pretty(tag: &SavedTag) -> String {
    snbt::pretty_saved(tag.value(), tag.order()).plain()
}

pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = super::args().collect();
    let count = args[1].parse::<usize>()?;
    let entities = Path::new(&args[2]);
    let world = Path::new(&args[3]);
    let mut out = fs::File::create(&args[4])?;
    let mut storage = CommandStorage::default();
    let path = NbtPath::parse("whole").expect("field path");
    let id = |index| format!("nbt_order:record_{index}");
    for i in 0..count {
        let bytes = fs::read(entities.join(format!("{i}.nbt")))?;
        let (saved, order, _) =
            read_named_with_field_order(&bytes, Limits::default(), CUSTOM_DATA_NAME)?;
        let mut custom = EntityData::default();
        custom.capture_tree(&saved.tag, &order);
        let live = command_entity_tag(saved.tag, &custom);
        writeln!(out, "{}", pretty(&live))?;
        let (changed, target) = modify_saved(
            Op::Set,
            storage.get_saved(&id(i)),
            &path,
            vec![live.value().clone()],
            vec![live],
        )
        .expect("set whole entity");
        assert_eq!(changed, 1);
        storage.set_saved(&id(i), target);
        writeln!(out, "{}", pretty(&storage.get_saved(&id(i))))?;
    }
    storage.save(world);
    let reloaded = CommandStorage::load(world);
    for i in 0..count {
        writeln!(out, "{}", pretty(&reloaded.get_saved(&id(i))))?;
    }
    Ok(())
}
