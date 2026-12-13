use super::*;
use horizon_core::nbt::Tag;
use horizon_protocol::buf::{Reader, Writer};
use horizon_protocol::item::{Hashed, NoNames, Slot};
use horizon_protocol::registry::Ids;
use std::sync::Arc;

/// A stack's tooltip style crosses the wire (`DataComponents.TOOLTIP_STYLE`), so a
/// server's client draws the styled sprites, default-styled stacks carry an empty patch,
/// and `!minecraft:tooltip_style` survives the wire to suppress a default style.
#[test]
fn tooltip_style_crosses_the_wire() {
    let mut components = vec![String::new(); component::TOOLTIP_STYLE as usize + 1];
    components[component::TOOLTIP_STYLE as usize] = "minecraft:tooltip_style".into();
    let items = ["minecraft:air", "minecraft:stone"];
    let builtin = Builtin {
        registries: [
            (
                "minecraft:item".to_owned(),
                Ids::from_names(items.iter().map(|s| s.to_string()).collect()),
            ),
            (
                "minecraft:data_component_type".to_owned(),
                Ids::from_names(components),
            ),
        ]
        .into(),
    };
    let default_info = crate::items::ItemInfo {
        id: Arc::from("minecraft:stone"),
        tooltip_style: Some("lobby:gold".into()),
        components: vec!["minecraft:tooltip_style".into()],
        ..Default::default()
    };
    let to_wire = |stack: &ItemStack| {
        crate::lan::guest::stack_to_network(
            |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
            |registry, name| builtin.get(registry)?.id(name),
            &Some(stack.clone()),
        )
        .unwrap()
    };
    let round_trip = |stack: ItemStack| {
        let wire = Some(to_wire(&stack));
        let mut w = Writer::new();
        Slot::write(&wire, &mut w);
        let wire = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
        from_network(&wire, &builtin, &Dynamic::default())
    };

    // A plain stack carries an empty patch on the wire and resolves to the
    // item definition's default style on the client.
    let plain = ItemStack::new("minecraft:stone", 1);
    let plain_wire = to_wire(&plain);
    assert!(plain_wire.added.is_empty());
    assert!(plain_wire.removed.is_empty());
    let plain_hashed = Hashed::create(&plain_wire, &NoNames);
    assert!(plain_hashed.added.is_empty());
    assert!(plain_hashed.removed.is_empty());
    assert_eq!(
        round_trip(plain)
            .tooltip_style(Some(&default_info))
            .as_deref(),
        Some("lobby:gold")
    );

    let mut styled = ItemStack::new("minecraft:stone", 1);
    styled.data_mut().set_other(
        "minecraft:tooltip_style",
        Some(Tag::String("sunfall:rare".into())),
    );
    let styled_back = round_trip(styled);
    assert_eq!(
        styled_back.tooltip_style(None).as_deref(),
        Some("sunfall:rare")
    );
    assert_eq!(
        styled_back.tooltip_style(Some(&default_info)).as_deref(),
        Some("sunfall:rare")
    );

    let mut removed = ItemStack::new("minecraft:stone", 1);
    removed.data_mut().set_other(
        "!minecraft:tooltip_style",
        Some(Tag::Compound(Default::default())),
    );
    let removed_back = round_trip(removed);
    assert_eq!(removed_back.tooltip_style(None), None);
    assert_eq!(removed_back.tooltip_style(Some(&default_info)), None);
    let removed_hashed = Hashed::create(&to_wire(&removed_back), &NoNames);
    assert_eq!(removed_hashed.removed, [component::TOOLTIP_STYLE]);
}
