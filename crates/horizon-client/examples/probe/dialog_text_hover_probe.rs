//! Dialog text hover, hand-cursor and click hit-testing probe for differential
//! parity against vanilla 26.3's `GuiGraphicsExtractor.RenderingTextCollector`
//! and `ActiveTextCollector.ClickableStyleFinder`
//! (`tools/test_dialog_text_hover_parity.py`).
//!
//! usage: dialog_text_hover_probe PACK_DIR INPUTS OUTPUT
use horizon_client::{
    component,
    dialog_screen::{TextHover, line_style_at},
    font::Font,
    hud::Rect,
    text::{ClickEvent, Style, Text},
};
use serde_json::{Value, json};
use std::{error::Error, io::Write, path::Path};

fn hover_tag(style: Option<&Style>) -> Option<String> {
    let style = style?;
    if let Some(hover) = &style.hover {
        return Some(format!("text:{}", hover.plain()));
    }
    if let Some(item) = &style.hover_item
        && let Some(id) = item.get("id").and_then(Value::as_str)
    {
        return Some(format!("item:{id}"));
    }
    if let Some(entity) = &style.hover_entity
        && let Some(id) = entity.get("id").and_then(Value::as_str)
    {
        return Some(format!("entity:{id}"));
    }
    None
}

fn click_tag(click: Option<&ClickEvent>) -> Option<String> {
    match click? {
        ClickEvent::Custom { id, .. } => Some(id.clone()),
        ClickEvent::OpenUrl(_) => Some("open_url".into()),
        ClickEvent::OpenFile(_) => Some("open_file".into()),
        ClickEvent::RunCommand(_) => Some("run_command".into()),
        ClickEvent::SuggestCommand(_) => Some("suggest_command".into()),
        ClickEvent::ChangePage(_) => Some("change_page".into()),
        ClickEvent::CopyToClipboard(_) => Some("copy_to_clipboard".into()),
        ClickEvent::ShowDialog(_) => Some("show_dialog".into()),
        ClickEvent::Profiler(_) => Some("profiler".into()),
    }
}

pub fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = crate::args().collect();
    let [_, pack_dir, inputs, output] = args.as_slice() else {
        return Err("usage: dialog_text_hover_probe PACK_DIR INPUTS OUTPUT".into());
    };
    let font = Font::load(
        &horizon_assets::resource_source::ResourceSource::directory(Path::new(pack_dir).to_owned()),
        &std::collections::HashMap::new(),
        &[],
        (4096, 1024),
        (512, 512),
        Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.0,
            v1: 0.0,
            w: 1,
            h: 1,
        },
    );
    let mut out = std::io::BufWriter::new(std::fs::File::create(output)?);
    for raw in std::fs::read_to_string(inputs)?.lines() {
        if raw.trim().is_empty() {
            continue;
        }
        let test: Value = serde_json::from_str(raw)?;
        let name = test["name"].as_str().unwrap_or_default();
        let mx = test["cursor"][0].as_f64().unwrap_or(0.0) as f32;
        let my = test["cursor"][1].as_f64().unwrap_or(0.0) as f32;
        let cursor = (mx, my);

        let mut text_hover = TextHover::default();
        let mut clicked: Option<ClickEvent> = None;

        if let Some(lines) = test["lines"].as_array() {
            for line in lines {
                let x = line["x"].as_f64().unwrap_or(0.0) as f32;
                let y = line["y"].as_f64().unwrap_or(0.0) as f32;
                let text = component::to_text(&line["component"], &mut |_| Text::empty());
                text_hover.visit_line(&font, &text, x, y, cursor);
                if let Some(click) =
                    line_style_at(&font, &text, x, y, cursor, |s| s.click.is_some())
                        .and_then(|s| s.click)
                {
                    clicked = Some(click);
                }
            }
        }

        let row = json!({
            "name": name,
            "hover": hover_tag(text_hover.hovered.as_ref()),
            "clickable": text_hover.clickable,
            "click": click_tag(clicked.as_ref()),
        });
        writeln!(out, "{row}")?;
    }
    Ok(())
}
