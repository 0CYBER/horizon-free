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
