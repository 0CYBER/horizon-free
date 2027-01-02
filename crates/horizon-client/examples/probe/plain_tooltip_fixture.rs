//! Plain tooltip companion for tools/test_plain_tooltip_parity.py: where `ui::tooltip`,
//! `ui::tooltip_menu` and `ui::tooltip_focused` put the panel and each line of text, one JSON
//! case per line.
use horizon_client::{
    hud::{HudAtlas, HudBatch, HudVertex},
    text::Text,
    ui,
};
use serde_json::Value;
use std::{error::Error, fmt::Write, path::Path};

pub fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = crate::args().collect();
    let root = Path::new(".local/horizon-client").join(horizon_core::VANILLA_VERSION);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root,
    ))?;
    let mut output = String::new();
    for line in std::fs::read_to_string(&args[1])?.lines() {
        let case: Value = serde_json::from_str(line)?;
        let [width, height] = numbers(&case["screen"])?;
        let [x, y] = numbers(&case["cursor"])?;
        let cursor = (x, y);
        let widget = numbers(&case["widget"])?;
        let lines: Vec<Text> = case["lines"]
            .as_array()
            .ok_or("no lines")?
            .iter()
            .map(|line| Text::literal(line.as_str().unwrap_or_default()))
            .collect();

        let mut batch = HudBatch::scratch([width as u32, height as u32]);
        if [batch.width, batch.height] != [width, height] {
            return Err("the screen must fit a GUI scale of 1".into());
        }
        match case["place"].as_str() {
            Some("cursor") => ui::tooltip(&mut batch, &atlas, &lines, cursor),
            Some("hovered") => ui::tooltip_menu(&mut batch, &atlas, &lines, cursor, widget),
            Some("focused") => ui::tooltip_focused(&mut batch, &atlas, &lines, widget),
            place => return Err(format!("unknown place {place:?}").into()),
        }

        // The text comes after the panel. Each line drawn alone at 0, 0 says how many vertices
        // it has and how far its first one is from the line's top left.
        let alone: Vec<Vec<HudVertex>> = lines
            .iter()
            .map(|line| {
                let mut batch = HudBatch::scratch([width as u32, height as u32]);
                batch.text_styled(&atlas, line, 0.0, 0.0, u32::MAX, true);
                batch.vertices
            })
            .collect();
        let text: usize = alone.iter().map(Vec::len).sum();
        let (panel, mut text) = batch.vertices.split_at(batch.vertices.len() - text);
        let edge =
            |axis: usize, pick: fn(f32, f32) -> f32| panel.iter().map(|v| v.pos[axis]).reduce(pick);
        let [Some(left), Some(top), Some(right), Some(bottom)] = [
            edge(0, f32::min),
            edge(1, f32::min),
            edge(0, f32::max),
            edge(1, f32::max),
        ] else {
            return Err("no panel was drawn".into());
        };
        write!(output, "{left},{top},{},{} |", right - left, bottom - top)?;
        for alone in &alone {
            let (drawn, rest) = text.split_at(alone.len());
            text = rest;
            let (Some(drawn), Some(alone)) = (drawn.first(), alone.first()) else {
                return Err("a line without a glyph".into());
            };
            let [x, y] = [0, 1].map(|axis| drawn.pos[axis] - alone.pos[axis]);
            write!(output, " {x},{y}")?;
        }
        output.push('\n');
    }
    std::fs::write(&args[2], output)?;
    Ok(())
}

fn numbers<const N: usize>(value: &Value) -> Result<[f32; N], Box<dyn Error>> {
    let numbers: Option<Vec<f32>> = value
        .as_array()
        .and_then(|a| a.iter().map(|v| v.as_f64().map(|v| v as f32)).collect());
    numbers
        .and_then(|n| n.try_into().ok())
        .ok_or_else(|| format!("expected {N} numbers, got {value}").into())
}
