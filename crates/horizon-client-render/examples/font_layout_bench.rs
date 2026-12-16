//! Deterministic font/text-layout bench: fixed-seed corpora (Latin wrapping,
//! Arabic shaping with marks and lam-alef, Hebrew with mirrored brackets,
//! mixed bidi, `§`-formatted multi-span text) through bidi visual reorder,
//! glyph positions, measuring and line splitting. Every phase folds its
//! output (glyphs, advances, line texts and styles) into an FNV-1a hash that
//! must be identical on every rep and every build; medians are printed per
//! phase. The font is a synthetic metrics-only space-provider font, so the
//! bench needs no game resources.
//!
//! `cargo run --release -p horizon-client-render --example font_layout_bench [-- --small] [--json] [--reps N] [--scale N]`
use horizon_assets::resource_source::Resource;
use horizon_client_render::bidi;
use horizon_client_render::font::Font;
use horizon_client_render::resource_source::ResourceSource;
use horizon_client_render::text::{Span, Style, Text};
use std::collections::BTreeMap;
use std::time::Instant;

/// Xorshift64*: the corpus generator's fixed-seed PRNG (same on every run).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn fnv(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
}
fn fnv_u64(h: &mut u64, v: u64) {
    fnv(h, &v.to_le_bytes());
}
fn fnv_text(h: &mut u64, t: &Text) {
    fnv_u64(h, t.spans.len() as u64);
    for span in &t.spans {
        // Hash each span's length and text together with its style, so a
        // moved style boundary (`"ab"`/red + `"c"`/blue vs `"a"`/red +
        // `"bc"`/blue) changes the hash instead of hashing as plain `"abc"`
        // followed by the same styles.
        fnv_u64(h, span.text.len() as u64);
        fnv(h, span.text.as_bytes());
        let s = &span.style;
        // Hash the style fields layout can change, without allocating.
        fnv_u64(h, s.color.unwrap_or(u32::MAX) as u64);
        fnv_u64(h, s.bold.map_or(2, |b| b as u64));
        fnv_u64(h, s.italic.map_or(2, |b| b as u64));
        match &s.font {
            Some(f) => {
                fnv_u64(h, f.len() as u64);
                fnv(h, f.as_bytes());
            }
            None => fnv_u64(h, u64::MAX),
        }
    }
}

/// A metrics font whose advances vary per character: 4..=10 px over Latin,
/// Hebrew, Arabic and Arabic presentation forms.
fn synthetic_font() -> Font {
    let mut advances = serde_json::Map::new();
    let ranges = [
        (0x20u32, 0x7eu32),
        (0x590, 0x5ff),
        (0x600, 0x6ff),
        (0xfb50, 0xfeff),
    ];
    for (lo, hi) in ranges {
        for cp in lo..=hi {
            let c = char::from_u32(cp).unwrap();
            advances.insert(c.to_string(), serde_json::json!(4.0 + (cp % 7) as f64));
        }
    }
    // A `§` code costs one space advance when drawn, zero when formatting.
    advances.insert("§".into(), serde_json::json!(4.0));
    let advances = serde_json::Value::Object(advances).to_string();
    let def = format!(r#"{{"providers":[{{"type":"space","advances":{advances}}}]}}"#);
    let mut files = BTreeMap::new();
    files.insert(
        "assets/minecraft/font/default.json".to_string(),
        Resource::bytes(def.into_bytes()),
    );
    Font::metrics(&ResourceSource::indexed(files))
}

struct Corpus {
    ltr: String,
    arabic: String,
    arabic_marks: String,
    hebrew_mixed: String,
    mixed: String,
    long_word: String,
    ltr_text: Text,
    mixed_text: Text,
    formatted_text: Text,
}

fn build(scale: usize) -> Corpus {
    let mut rng = Rng(0x5757_3230_3234_3031);
    let words = [
        "the",
        "quick",
        "brown",
        "fox",
        "jumps",
        "over",
        "lazy",
        "dog",
        "pack",
        "my",
        "box",
        "with",
        "five",
        "dozen",
        "liquor",
        "jugs",
        "sphinx",
        "of",
        "black",
        "quartz",
        "judge",
        "vow",
        "*&^%$#",
        "12345",
        "Minecraft",
        "font",
        "layout",
        "wrapping",
        "glyph",
        "advance",
    ];
    let sentence = |rng: &mut Rng| -> String {
        let n = 6 + rng.below(10);
        (0..n)
            .map(|_| words[rng.below(words.len())])
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut ltr = String::new();
    while ltr.len() < 3000 * scale {
        ltr.push_str(&sentence(&mut rng));
        ltr.push(' ');
    }
    // Logical-order Arabic with lam-alef ligatures, digits and punctuation.
    let arabic_base = "السلام عليكم ورحمة الله وبركاته هذا نص عربي طويل للاختيار مع الأرقام 12345 وعلامات الترقيم، وبعض الكلمات الإنجليزية hello world في المنتصف. ";
    let mut arabic = String::new();
    while arabic.chars().count() < 400 * scale {
        arabic.push_str(arabic_base);
    }
    // The same letters with a fatha/damma/shadda between joined letters.
    let mut arabic_marks = String::new();
    let marks = ['\u{64E}', '\u{64F}', '\u{651}', '\u{652}', '\u{670}'];
    let mut mi = 0;
    for c in arabic.chars() {
        arabic_marks.push(c);
        if ('\u{621}'..='\u{64A}').contains(&c) || ('\u{671}'..='\u{6D3}').contains(&c) {
            arabic_marks.push(marks[mi % marks.len()]);
            mi += 1;
        }
    }
    let hebrew_base = "שלום עולם (123) [hello] <world> מספרים 456 וסוגריים (בפנים) ומחיר $12.50! ";
    let mut hebrew_mixed = String::new();
    while hebrew_mixed.chars().count() < 400 * scale {
        hebrew_mixed.push_str(hebrew_base);
    }
    let mixed = format!("{arabic_base}{hebrew_base}plain english words 789 {arabic_base}");
    let mut mixed_full = String::new();
    while mixed_full.chars().count() < 400 * scale {
        mixed_full.push_str(&mixed);
    }
    let long_word = format!(
        "{} {} {}\nsecond paragraph here\n\n",
        "a".repeat(400 * scale),
        "bcdef".repeat(40 * scale),
        "x".repeat(37 * scale)
    );
    // `§`-formatted spans of a phrase each, as server sign/chat components
    // arrive: codes inside the span text, styles on the spans.
    let codes = ["§a", "§l", "§e", "§r", "§b", "§o"];
    let mut spans = Vec::new();
    let mut built = 0usize;
    let mut ci = 0;
    while built < 3000 * scale {
        let phrase = format!("{} {} ", sentence(&mut rng), sentence(&mut rng));
        built += phrase.len();
        spans.push(Span::new(
            format!("{}{phrase}", codes[ci % codes.len()]),
            Style {
                color: Some((ci % 16) as u32),
                bold: Some(ci % 5 == 0),
                ..Style::default()
            },
        ));
        ci += 1;
        if ci % 400 == 0 {
            spans.push(Span::new("\n", Style::default()));
        }
    }
    Corpus {
        ltr_text: Text::literal(ltr.clone()),
        mixed_text: Text::literal(mixed_full.clone()),
        formatted_text: Text::from_spans(spans),
        ltr,
        arabic,
        arabic_marks,
        hebrew_mixed,
        mixed: mixed_full,
        long_word,
    }
}

fn hash_lines(h: &mut u64, lines: &[Text]) {
    fnv_u64(h, lines.len() as u64);
    for line in lines {
        fnv_text(h, line);
    }
}

struct Phase {
    name: &'static str,
    median_ms: f64,
    hash: u64,
}

fn time_phase(name: &'static str, reps: usize, mut run: impl FnMut() -> u64) -> Phase {
    let hash = run();
    let mut times = Vec::with_capacity(reps);
    for _ in 0..reps {
        let started = Instant::now();
        let again = run();
        times.push(started.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(again, hash, "{name}: hash changed between reps");
    }
    times.sort_by(f64::total_cmp);
    Phase {
        name,
        median_ms: times[times.len() / 2],
        hash,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let small = args.iter().any(|a| a == "--small");
    let json = args.iter().any(|a| a == "--json");
    let arg = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .and_then(|s| s.parse().ok())
    };
    let scale: usize = arg("--scale").unwrap_or(if small { 4 } else { 40 });
    let reps: usize = arg("--reps").unwrap_or(if small { 3 } else { 5 });

    let font = synthetic_font();
    let c = build(scale);
    let default_style = Style::default();

    let mut phases = Vec::new();
    phases.push(time_phase("bidi_visual_str", reps, || {
        let mut h = 0xcbf2_9ce4_8422_2325;
        for s in [
            &c.arabic,
            &c.arabic_marks,
            &c.hebrew_mixed,
            &c.mixed,
            &c.ltr,
        ] {
            fnv(&mut h, bidi::visual_str(s).as_bytes());
        }
        h
    }));
    phases.push(time_phase("bidi_visual_text", reps, || {
        let mut h = 0xcbf2_9ce4_8422_2325;
        fnv_text(&mut h, &bidi::visual(&c.mixed_text));
        fnv_text(&mut h, &bidi::visual(&c.ltr_text));
        h
    }));
    phases.push(time_phase("font_width", reps, || {
        let mut h = 0xcbf2_9ce4_8422_2325;
        for s in [
            &c.arabic,
            &c.arabic_marks,
            &c.hebrew_mixed,
            &c.mixed,
            &c.ltr,
            &c.long_word,
        ] {
            fnv_u64(&mut h, font.width(s).to_bits() as u64);
        }
        h
    }));
    phases.push(time_phase("font_width_text", reps, || {
        let mut h = 0xcbf2_9ce4_8422_2325;
        for t in [&c.mixed_text, &c.ltr_text, &c.formatted_text] {
            fnv_u64(&mut h, font.width_text(t).to_bits() as u64);
            fnv_u64(&mut h, font.width_drawn(t).to_bits() as u64);
        }
        h
    }));
    phases.push(time_phase("font_glyph_positions", reps, || {
        let mut h = 0xcbf2_9ce4_8422_2325;
        for s in [&c.arabic, &c.mixed, &c.ltr] {
            let mut x = 0.0f32;
            for ch in s.chars() {
                let g = font.glyph_styled(ch, &default_style);
                x += font.advance(ch, &default_style);
                fnv_u64(&mut h, ch as u64);
                fnv_u64(&mut h, x.to_bits() as u64);
                fnv_u64(&mut h, g.advance.to_bits() as u64);
                fnv_u64(&mut h, g.left.to_bits() as u64);
            }
        }
        h
    }));
    phases.push(time_phase("font_split_lines", reps, || {
        let mut h = 0xcbf2_9ce4_8422_2325;
        for (line, wrapped) in font.split_lines(&c.ltr_text, 120.0) {
            fnv_u64(&mut h, wrapped as u64);
            fnv_text(&mut h, &line);
        }
        for (line, wrapped) in font.split_lines(&c.mixed_text, 120.0) {
            fnv_u64(&mut h, wrapped as u64);
            fnv_text(&mut h, &line);
        }
        h
    }));
    phases.push(time_phase("font_split_formatted", reps, || {
        let mut h = 0xcbf2_9ce4_8422_2325;
        hash_lines(&mut h, &font.split_formatted(&c.formatted_text, 120.0));
        hash_lines(&mut h, &font.split_formatted(&c.ltr_text, 120.0));
        h
    }));
    phases.push(time_phase("font_wrap_components", reps, || {
        let mut h = 0xcbf2_9ce4_8422_2325;
        hash_lines(&mut h, &font.wrap_components(&c.ltr_text, 120));
        hash_lines(&mut h, &font.wrap_components(&c.mixed_text, 120));
        h
    }));
    phases.push(time_phase("font_split", reps, || {
        let mut h = 0xcbf2_9ce4_8422_2325;
        hash_lines(&mut h, &font.split(&c.ltr_text, 120.0));
        hash_lines(&mut h, &font.split(&c.mixed_text, 120.0));
        h
    }));

    let total: f64 = phases.iter().map(|p| p.median_ms).sum();
    if json {
        let rows: Vec<String> = phases
            .iter()
            .map(|p| {
                format!(
                    "{{\"name\":\"{}\",\"median_ms\":{:.3},\"hash\":\"{:016x}\"}}",
                    p.name, p.median_ms, p.hash
                )
            })
            .collect();
        println!(
            "{{\"bench\":\"font_layout\",\"small\":{small},\"scale\":{scale},\"reps\":{reps},\"total_ms\":{total:.3},\"phases\":[{}]}}",
            rows.join(",")
        );
    } else {
        println!("| Phase (scale {scale}, median of {reps}) | ms | hash |");
        println!("|---|---:|---|");
        for p in &phases {
            println!("| {} | {:.3} | {:016x} |", p.name, p.median_ms, p.hash);
        }
        println!("| total | {total:.3} | |");
    }
}
