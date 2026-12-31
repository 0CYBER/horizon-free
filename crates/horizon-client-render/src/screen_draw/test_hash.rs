//! Deterministic hashes of the screen-draw outputs used by parity tests.
use super::Draw;
use crate::lang::Language;
use crate::text::{Style, Text};

fn hash_u64(h: &mut u64, v: u64) {
    for b in v.to_le_bytes() {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x100000001b3);
    }
}
fn hash_i32(h: &mut u64, v: i32) {
    hash_u64(h, u64::from(v as u32));
}
fn hash_f32(h: &mut u64, v: f32) {
    hash_u64(h, u64::from(v.to_bits()));
}
fn hash_str(h: &mut u64, s: &str) {
    hash_u64(h, s.len() as u64);
    for b in s.bytes() {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x100000001b3);
    }
}
fn hash_style(h: &mut u64, s: &Style) {
    hash_str(h, &format!("{s:?}"));
}
fn hash_text(h: &mut u64, t: &Text) {
    hash_u64(h, t.spans.len() as u64);
    for span in &t.spans {
        hash_str(h, &span.text);
        hash_style(h, &span.style);
    }
}

#[cfg(test)]
pub(crate) fn fold_hash(acc: u64, value: u64) -> u64 {
    let mut h = acc;
    hash_u64(&mut h, value);
    h
}

#[cfg(test)]
pub(crate) fn hash_lines(lines: &[Text]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    hash_u64(&mut h, lines.len() as u64);
    for line in lines {
        hash_text(&mut h, line);
    }
    h
}

pub fn hash_draws(draws: &[Draw]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    hash_u64(&mut h, draws.len() as u64);
    for draw in draws {
        match draw {
            Draw::Sprite {
                sprite,
                x,
                y,
                w,
                h: height,
                color,
            } => {
                hash_u64(&mut h, 1);
                hash_str(&mut h, sprite);
                hash_i32(&mut h, *x);
                hash_i32(&mut h, *y);
                hash_i32(&mut h, *w);
                hash_i32(&mut h, *height);
                hash_i32(&mut h, *color);
            }
            Draw::Blit {
                texture,
                x,
                y,
                w,
                h: height,
                u,
                v,
                src,
                tex,
                color,
            } => {
                hash_u64(&mut h, 2);
                hash_str(&mut h, texture);
                hash_i32(&mut h, *x);
                hash_i32(&mut h, *y);
                hash_i32(&mut h, *w);
                hash_i32(&mut h, *height);
                hash_f32(&mut h, *u);
                hash_f32(&mut h, *v);
                hash_i32(&mut h, src[0]);
                hash_i32(&mut h, src[1]);
                hash_i32(&mut h, tex[0]);
                hash_i32(&mut h, tex[1]);
                hash_i32(&mut h, *color);
            }
            Draw::Fill {
                x0,
                y0,
                x1,
                y1,
                color,
            } => {
                hash_u64(&mut h, 3);
                hash_i32(&mut h, *x0);
                hash_i32(&mut h, *y0);
                hash_i32(&mut h, *x1);
                hash_i32(&mut h, *y1);
                hash_i32(&mut h, *color);
            }
            Draw::Highlight { x0, y0, x1, y1 } => {
                hash_u64(&mut h, 4);
                hash_i32(&mut h, *x0);
                hash_i32(&mut h, *y0);
                hash_i32(&mut h, *x1);
                hash_i32(&mut h, *y1);
            }
            Draw::Text {
                text,
                x,
                y,
                color,
                shadow,
            } => {
                hash_u64(&mut h, 5);
                hash_text(&mut h, text);
                hash_i32(&mut h, *x);
                hash_i32(&mut h, *y);
                hash_i32(&mut h, *color);
                hash_u64(&mut h, u64::from(*shadow));
            }
            Draw::Scissor { x0, y0, x1, y1 } => {
                hash_u64(&mut h, 6);
                hash_i32(&mut h, *x0);
                hash_i32(&mut h, *y0);
                hash_i32(&mut h, *x1);
                hash_i32(&mut h, *y1);
            }
            Draw::NoScissor => hash_u64(&mut h, 7),
            Draw::Tooltip { lines, x, y } => {
                hash_u64(&mut h, 8);
                hash_u64(&mut h, lines.len() as u64);
                for line in lines {
                    hash_text(&mut h, line);
                }
                hash_i32(&mut h, *x);
                hash_i32(&mut h, *y);
            }
        }
    }
    h
}

/// The fixed language the benchmark harness set while taking screen hashes.
pub fn test_language() -> Language {
    let entries = [
        ("pack.nameAndSource", "%s by %s"),
        ("pack.source.builtin", "Built-in"),
        ("pack.source.feature", "Feature"),
        ("pack.source.world", "World"),
        ("pack.source.server", "Server"),
        ("pack.dropInfo", "Drop files here to add packs"),
        ("pack.openFolder", "Open Pack Folder"),
        ("gui.done", "Done"),
        ("pack.selected.title", "Selected"),
        ("pack.available.title", "Available"),
        ("gui.packSelection.search", "Search..."),
        ("pack.incompatible", "Incompatible"),
        ("pack.options", "Options"),
        ("pack.optionsInfo", "Configure this pack"),
    ];
    Language::of(
        "en_us",
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string())),
    )
}
