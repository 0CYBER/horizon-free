extern crate horizon_client_lib as horizon_client;
use horizon_client::{item_sync, items::ItemStack, lan::guest::stack_to_network};
use horizon_core::nbt::Tag;
use horizon_items::{
    bundle::{BundleSpec, CustomBundleContents, destroyed_for},
    item_nbt::{item_from_nbt, item_to_nbt},
    items::{ItemInfo, Items},
};
use horizon_protocol::{
    buf::{Codec, Reader, Writer},
    item::{Slot, custom},
    registry::{Builtin, Dynamic, Ids},
};

const FIRST_CUSTOM_ID: i32 = 122;
const QUIVER_COMPONENT: &str = "quiver_wire:arrows";

fn wire_items() -> Items {
    let mut items = Items::empty();
    let map = std::sync::Arc::make_mut(&mut items.items);
    for (id, max_stack, default_list) in [
        ("minecraft:arrow", 64u32, false),
        ("minecraft:leather", 1u32, true),
    ] {
        let mut info = ItemInfo {
            id: id.into(),
            max_stack,
            components: vec!["minecraft:max_stack_size".into()],
            ..Default::default()
        };
        if default_list {
            info.custom_components
                .insert(QUIVER_COMPONENT.into(), Tag::List(vec![]));
        }
        map.insert(id.into(), info);
    }
    items
}

#[test]
fn custom_bundle_component_survives_save_and_network_round_trip() {
    custom::install(FIRST_CUSTOM_ID, vec![QUIVER_COMPONENT.into()]).unwrap();
    let component_names = vec![String::new(); FIRST_CUSTOM_ID as usize];
    let builtin = Builtin {
        registries: [
            (
                "minecraft:item".into(),
                Ids::from_names(vec!["minecraft:leather".into(), "minecraft:arrow".into()]),
            ),
            (
                "minecraft:data_component_type".into(),
                Ids::from_names(component_names),
            ),
        ]
        .into(),
    };
    let dynamic = Dynamic {
        custom_components: true,
        ..Default::default()
    };

    let items = wire_items();
    let spec = BundleSpec::new(QUIVER_COMPONENT, 2);
    let mut quiver = ItemStack::new("minecraft:leather", 1);
    let mut contents = CustomBundleContents::of(&items, &quiver, spec).unwrap();
    let mut arrows = ItemStack::new("minecraft:arrow", 64);
    assert_eq!(contents.try_insert(&items, &mut arrows, true).unwrap(), 64);
    contents.store(&items, &mut quiver).unwrap();

    // Save NBT round-trip.
    let saved = item_from_nbt(&item_to_nbt(&quiver)).unwrap();
    let saved_contents = CustomBundleContents::of(&items, &saved, spec).unwrap();
    assert_eq!(
        saved_contents.items(),
        &[ItemStack::new("minecraft:arrow", 64)]
    );
    assert_eq!(saved_contents.bar(), Some((7, 0x7087FF)));

    // Network Slot round-trip.
    let net = stack_to_network(
        |id| if id == "minecraft:leather" { 0 } else { 1 },
        |_, name| custom::id(name),
        &Some(saved.clone()),
    )
    .unwrap();
    let mut writer = Writer::new();
    Slot::write(&Some(net), &mut writer);
    let received = Slot::read(&mut Reader::new(&writer.data)).unwrap().unwrap();
    let mut decoded = item_sync::from_network(&received, &builtin, &dynamic);
    let decoded_contents = CustomBundleContents::of(&items, &decoded, spec).unwrap();
    assert_eq!(
        decoded_contents.items(),
        &[ItemStack::new("minecraft:arrow", 64)]
    );

    // Destruction drops empty the component on the decoded stack.
    let spilled = destroyed_for(&items, &mut decoded, spec).unwrap();
    assert_eq!(spilled, vec![ItemStack::new("minecraft:arrow", 64)]);
    assert!(
        CustomBundleContents::of(&items, &decoded, spec)
            .unwrap()
            .items()
            .is_empty()
    );
}
