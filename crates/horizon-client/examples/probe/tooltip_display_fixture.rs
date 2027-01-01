//! Tooltip display oracle companion for tools/test_tooltip_display_parity.py.
use horizon_client::{
    item_tooltip::{jukebox_line, tooltip_display},
    items::{ItemInfo, ItemStack},
};
use horizon_core::nbt::Tag;
use std::{error::Error, fmt::Write};

pub fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = crate::args().collect();
    let mut output = String::new();
    let text = std::fs::read_to_string(&args[1])?;
    let lines: Vec<&str> = text.lines().collect();
    // The `#resources` line names the prepared resources for en_us (the potion
    // rows' translations); loaded only when a potion row appears.
    let mut translate: Option<horizon_client::enchant::Enchantments> = None;
    let disc = ItemInfo {
        jukebox_song: Some("minecraft:13".into()),
        ..ItemInfo::default()
    };
    for line in &lines {
        if line.starts_with("#resources ") {
            continue;
        }
        if let Some(snbt) = line.strip_prefix("potion\t") {
            if translate.is_none() {
                let root = lines
                    .iter()
                    .find_map(|l| l.strip_prefix("#resources "))
                    .ok_or("no #resources line")?;
                let root = std::path::PathBuf::from(root);
                let defaults = horizon_world::item_defaults::read(&root)?;
                translate = Some(horizon_client::enchant::Enchantments::load(
                    &root, &defaults,
                )?);
            }
            let enchantments = translate.as_ref().unwrap();
            let translate = |key: &str| enchantments.translate(key).map(str::to_owned);
            let stack =
                horizon_client::item_data::parse_stack(snbt)?.ok_or("empty potion stack")?;
            let block = horizon_client::item_tooltip::potion_modifier_lines(&stack, &translate);
            if block.is_empty() {
                writeln!(output, "potion\t-")?;
            } else {
                writeln!(
                    output,
                    "potion\t{}",
                    block
                        .iter()
                        .map(|(text, _)| text.as_str())
                        .collect::<Vec<_>>()
                        .join(" | ")
                )?;
            }
            continue;
        }
        if let Some(snbt) = line.strip_prefix("jukebox\t") {
            let stack =
                horizon_client::item_data::parse_stack(snbt)?.ok_or("empty jukebox test stack")?;
            let display = tooltip_display(&stack, None);
            let song = jukebox_line(&stack, Some(&disc), &display, &|_| None);
            writeln!(output, "jukebox\t{}", song.as_deref().unwrap_or_default())?;
            continue;
        }
        if let Some(name) = line.strip_prefix("name\t") {
            let components = horizon_client::item_data::command_components(&format!(
                "[minecraft:custom_name={name}]"
            ))?;
            let (_, extra) = horizon_client::item_data::decode_components(Some(&components));
            let stack = ItemStack {
                extra,
                ..ItemStack::new("minecraft:stick", 1)
            };
            let text = horizon_client::item_tooltip::styled_name(&stack, || "unused".into());
            output.push_str("name\t");
            for span in &text.spans {
                for c in span.text.chars() {
                    let style = &span.style;
                    write!(
                        output,
                        "{},{},{},{},{},{},{}|",
                        c as u32,
                        style.color.unwrap_or(horizon_client::text::WHITE),
                        style.is_bold(),
                        style.is_italic(),
                        style.underlined == Some(true),
                        style.strikethrough == Some(true),
                        style.obfuscated == Some(true)
                    )?;
                }
            }
            output.push('\n');
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let hide_tooltip: bool = fields[0].parse()?;
        let creative: bool = fields[1].parse()?;
        let hide_attributes: bool = fields[2].parse()?;
        let mut component = Vec::new();
        if hide_tooltip {
            component.push(("hide_tooltip", Tag::Byte(1)));
        }
        if hide_attributes {
            component.push((
                "hidden_components",
                Tag::List(vec![Tag::String("minecraft:attribute_modifiers".into())]),
            ));
        }
        let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
        if !component.is_empty() {
            stack
                .data_mut()
                .set_other("minecraft:tooltip_display", Some(Tag::compound(component)));
        }
        let display = tooltip_display(&stack, None);
        writeln!(
            output,
            "{}\t{}",
            display.name_visible(creative),
            display.shows("minecraft:attribute_modifiers")
        )?;
    }
    std::fs::write(&args[2], output)?;
    Ok(())
}
