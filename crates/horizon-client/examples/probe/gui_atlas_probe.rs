#![forbid(unsafe_code)]
//! Runs the JSON-lines sprite sets of tools/test_gui_atlas_parity.py through the layout and the
//! quads of the GUI atlas a pack's `GUI_TEXTURED` shader reads.
use horizon_client::{Result, hud::GuiAtlasLayout};
use serde::Deserialize;
use std::{
    fs::File,
    io::{BufRead, BufReader, BufWriter, Write},
};

#[derive(Deserialize)]
struct Case {
    max: u32,
    sprites: Vec<(String, u32, u32)>,
    /// Sprite, spriteWidth, spriteHeight, textureX, textureY, x, y, width, height.
    blits: Vec<[i32; 9]>,
}

fn bits(values: impl IntoIterator<Item = f32>) -> String {
    values
        .into_iter()
        .map(|v| format!(" {:x}", v.to_bits()))
        .collect()
}

pub fn main() -> Result<()> {
    let args: Vec<String> = crate::args().collect();
    let input = BufReader::new(File::open(&args[1])?);
    let mut out = BufWriter::new(File::create(&args[2])?);
    for (n, line) in input.lines().enumerate() {
        let case: Case = serde_json::from_str(&line?)?;
        writeln!(out, "== {n}")?;
        let sprites: Vec<_> = case
            .sprites
            .iter()
            .map(|(id, w, h)| (id.as_str(), [*w, *h]))
            .collect();
        let Some(atlas) = GuiAtlasLayout::new(&sprites, case.max) else {
            writeln!(out, "too large")?;
            continue;
        };
        writeln!(out, "atlas {} {}", atlas.width, atlas.height)?;
        for ((id, _), rect) in sprites.iter().zip(&atlas.sprites) {
            let place = match rect {
                Some(r) => bits([r.u0, r.v0, r.u1, r.v1]),
                None => " left out".to_owned(),
            };
            writeln!(out, "{id}{place}")?;
        }
        let missing = sprites
            .iter()
            .position(|(id, _)| *id == "minecraft:missingno")
            .and_then(|i| atlas.sprites[i]);
        for blit in case.blits {
            let [sprite, sw, sh, u, v, x, y, w, h] = blit;
            let quad = match atlas.sprites[sprite as usize].or(missing) {
                Some(rect) => {
                    let [sw, sh, u, v, x, y, w, h] = [sw, sh, u, v, x, y, w, h].map(|n| n as f32);
                    let quad = GuiAtlasLayout::vertices(rect, [sw, sh], [u, v, w, h], [x, y, w, h]);
                    bits(quad.into_iter().flatten())
                }
                None => " none".to_owned(),
            };
            writeln!(out, "blit{quad}")?;
        }
    }
    out.flush()?;
    Ok(())
}
