use super::*;
use std::sync::Arc;

#[test]
fn tooltip_style_round_trips() {
    let default_info = ItemInfo {
        id: Arc::from("minecraft:stone"),
        tooltip_style: Some("lobby:gold".into()),
        components: vec!["minecraft:tooltip_style".into()],
        ..ItemInfo::default()
    };

    // A plain stack resolves its item definition's default tooltip style.
    let plain = ItemStack::new("minecraft:stone", 1);
    assert_eq!(plain.tooltip_style(None), None);
    assert_eq!(
        plain.tooltip_style(Some(&default_info)).as_deref(),
        Some("lobby:gold")
    );

    let components = Tag::compound([(
        "minecraft:tooltip_style",
        Tag::String("sunfall:rare".into()),
    )]);
    let (_, extra) = decode_components(Some(&components));
    let mut stack = ItemStack::new("minecraft:stone", 1);
    stack.extra = extra;
    assert_eq!(stack.tooltip_style(None).as_deref(), Some("sunfall:rare"));
    // A stack patch overrides the item definition's default.
    assert_eq!(
        stack.tooltip_style(Some(&default_info)).as_deref(),
        Some("sunfall:rare")
    );
    let encoded = encode_components(&stack).expect("the style is saved");
    assert_eq!(
        encoded.get("minecraft:tooltip_style"),
        Some(&Tag::String("sunfall:rare".into()))
    );

    // A removal marker suppresses both a patch value and the item definition's default.
    let removed = Tag::compound([
        (
            "minecraft:tooltip_style",
            Tag::String("sunfall:rare".into()),
        ),
        ("!minecraft:tooltip_style", Tag::String("".into())),
    ]);
    let (_, extra) = decode_components(Some(&removed));
    let mut stack = ItemStack::new("minecraft:stone", 1);
    stack.extra = extra;
    assert_eq!(stack.tooltip_style(None), None);
    assert_eq!(stack.tooltip_style(Some(&default_info)), None);
}

#[test]
fn a_stack_without_a_tooltip_display_uses_its_items_default() {
    let hides =
        |id: &str| Tag::compound([("hidden_components", Tag::List(vec![Tag::String(id.into())]))]);
    let info = ItemInfo {
        id: Arc::from("minecraft:stone"),
        tooltip_display: Some(hides("minecraft:container")),
        components: vec!["minecraft:tooltip_display".into()],
        ..ItemInfo::default()
    };
    let mut stack = ItemStack::new("minecraft:stone", 1);
    assert_eq!(stack.tooltip_display(None), None);
    assert_eq!(
        stack.tooltip_display(Some(&info)),
        Some(&hides("minecraft:container"))
    );

    // The stack's own value replaces the default, and a removal leaves none.
    stack
        .data_mut()
        .set_other("minecraft:tooltip_display", Some(hides("minecraft:lore")));
    assert_eq!(
        stack.tooltip_display(Some(&info)),
        Some(&hides("minecraft:lore"))
    );
    let mut removed = ItemStack::new("minecraft:stone", 1);
    removed.data_mut().set_other(
        "!minecraft:tooltip_display",
        Some(Tag::Compound(Default::default())),
    );
    assert_eq!(removed.tooltip_display(Some(&info)), None);
    // The ominous banner keeps its own value as a flag, so the default doesn't apply.
    let mut ominous = ItemStack::new("minecraft:stone", 1);
    ominous.data_mut().ominous_banner = true;
    assert_eq!(ominous.tooltip_display(Some(&info)), None);
}
