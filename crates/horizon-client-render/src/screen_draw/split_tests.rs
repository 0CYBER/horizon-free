use super::test_hash::{fold_hash, hash_lines};
use super::*;
use crate::font::Font;
use crate::text::{Span, format_translation};

fn font() -> Font {
    crate::hud::test_atlas().font
}

fn desc_text(len: usize) -> Text {
    let words = [
        "the", "quick", "brown", "fox", "jumps", "over", "lazy", "dog", "pack", "with", "many",
        "features", "and", "options",
    ];
    let mut s = String::new();
    let mut i = 0usize;
    while s.len() < len {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(words[i % words.len()]);
        i += 1;
    }
    s.truncate(len);
    Text::literal(s)
}

fn styled_legacy(len: usize) -> Text {
    // Valid colour/decorations, reset, invalid codes, a doubled § and a
    // trailing § at some lengths, split across spans (including an empty one).
    let stream: Vec<char> =
        "§aRed §lBold§rPlain §zBad §§§cCyan§mStrike §nUnder §oItalic §kObf §x§9Hex "
            .chars()
            .cycle()
            .take(len)
            .collect();
    let cut = |a: usize, b: usize| -> String { stream[a..b].iter().collect() };
    let n = stream.len();
    let (a, b, c) = (n / 4, n / 2, (3 * n) / 4);
    let base = Style {
        color: Some(0x123456),
        italic: Some(true),
        underlined: Some(true),
        ..Style::default()
    };
    Text::from_spans(vec![
        Span::new("", Style::default()),
        Span::new(cut(0, a), base),
        Span::new(
            cut(a, b),
            Style {
                bold: Some(true),
                strikethrough: Some(true),
                ..Style::default()
            },
        ),
        Span::new(cut(b, c), Style::default()),
        Span::new(
            cut(c, n),
            Style {
                color: Some(0x00ff00),
                obfuscated: Some(true),
                ..Style::default()
            },
        ),
        Span::new("", Style::color(0xff0000)),
    ])
}

fn newline_text(len: usize) -> Text {
    let pattern = "line words here\nnext\n\nparagraph text ";
    let mut s = String::new();
    while s.chars().count() < len {
        s.push_str(pattern);
    }
    s = s.chars().take(len).collect();
    if len >= 8 && len.is_multiple_of(3) {
        s.pop();
        s.push('\n');
    }
    Text::literal(s)
}

fn whitespace_text(len: usize) -> Text {
    let pattern = "   leading   a  b    c     trailing ";
    let mut s = String::new();
    while s.chars().count() < len {
        s.push_str(pattern);
    }
    Text::literal(s.chars().take(len).collect::<String>())
}

fn long_word(len: usize) -> Text {
    Text::literal("W".repeat(len))
}

fn translated_3span(len: usize) -> Text {
    format_translation("%s by %s", &[desc_text(len), Text::literal("Built-in")]).with_color(GRAY)
}

fn corpora(len: usize) -> Vec<(&'static str, Text)> {
    vec![
        ("plain", desc_text(len)),
        ("translated", translated_3span(len)),
        ("styled", styled_legacy(len)),
        ("newline", newline_text(len)),
        ("whitespace", whitespace_text(len)),
        ("empty", Text::empty()),
        ("long_word", long_word(len)),
    ]
}

/// The pre-linear `Measure::split`, kept as the parity oracle.
fn old_split(m: &Measure, t: &Text, max: i32) -> Vec<Text> {
    let max = (max as f32).max(1.0);
    let mut parts: Vec<(Vec<char>, Style)> = t
        .spans
        .iter()
        .filter(|s| !s.text.is_empty())
        .map(|s| (s.text.chars().collect(), s.style.clone()))
        .collect();
    let mut lines = Vec::new();
    let mut force_new_line = false;
    let root = Style::default();
    'restart: loop {
        let (mut width, mut had_visible) = (0.0f32, false);
        let (mut last_space, mut last_space_style) = (None::<usize>, Style::default());
        let mut offset = 0;
        for (pi, (contents, style)) in parts.iter().enumerate() {
            let s: String = contents.iter().collect();
            for (i, c, st) in formatted(&s, style, &root) {
                let at = i + offset;
                let brk = if c == '\n' {
                    Some((at, st.clone()))
                } else {
                    if c == ' ' {
                        last_space = Some(at);
                        last_space_style = st.clone();
                    }
                    let w = m.0.advance(c, &st);
                    width += w;
                    if !had_visible || width <= max {
                        had_visible |= w != 0.0;
                        None
                    } else {
                        Some(match last_space {
                            Some(p) => (p, last_space_style.clone()),
                            None => (at, st.clone()),
                        })
                    }
                };
                if let Some((at, split_style)) = brk {
                    let flat: Vec<char> = parts.iter().flat_map(|p| p.0.iter().copied()).collect();
                    let first = flat.get(at).copied().unwrap_or(' ');
                    let new_line = first == '\n';
                    let skip = usize::from(new_line || first == ' ');
                    force_new_line = new_line;
                    let mut line = Text::empty();
                    let mut position = at;
                    let mut rest = Vec::new();
                    let mut in_skip = false;
                    let mut done = false;
                    for (contents, style) in parts.drain(..) {
                        if done {
                            rest.push((contents, style));
                            continue;
                        }
                        let size = contents.len();
                        if !in_skip {
                            if position > size {
                                line.push(Text::styled(contents.iter().collect::<String>(), style));
                                position -= size;
                                continue;
                            }
                            let before: String = contents[..position].iter().collect();
                            if !before.is_empty() {
                                line.push(Text::styled(before, style.clone()));
                            }
                            position += skip;
                            in_skip = true;
                        }
                        if position <= size {
                            if position < size {
                                rest.push((contents[position..].to_vec(), split_style.clone()));
                            }
                            done = true;
                            continue;
                        }
                        position -= size;
                    }
                    let _ = pi;
                    parts = rest;
                    lines.push(line);
                    continue 'restart;
                }
            }
            offset += contents.len();
        }
        break;
    }
    if !parts.is_empty() {
        let mut line = Text::empty();
        for (contents, style) in parts {
            line.push(Text::styled(contents.iter().collect::<String>(), style));
        }
        lines.push(line);
    } else if force_new_line {
        lines.push(Text::empty());
    }
    lines
}

#[test]
fn split_matches_the_old_implementation_on_corpora() {
    let font = font();
    let m = Measure(&font);
    for &len in &[40usize, 200, 500] {
        for (name, text) in corpora(len) {
            for &width in &[1i32, 20, 151, 170, 854] {
                let old = old_split(&m, &text, width);
                let new = m.split(&text, width);
                assert_eq!(
                    hash_lines(&old),
                    hash_lines(&new),
                    "{name} len={len} width={width}"
                );
                assert_eq!(old, new, "{name} len={len} width={width}");
            }
        }
    }
}

#[test]
fn split_handles_small_edge_cases_like_the_old_implementation() {
    let font = font();
    let m = Measure(&font);
    let cases = [
        Text::empty(),
        Text::literal(""),
        Text::literal("§"),
        Text::literal("§a"),
        Text::literal("§z"),
        Text::literal("a§"),
        Text::literal("a§b"),
        Text::literal("§c§"),
        Text::literal("  a  "),
        Text::literal(" a"),
        Text::literal("a "),
        Text::literal(" a "),
        Text::literal("\n"),
        Text::literal("\n\n"),
        Text::literal("a\n"),
        Text::literal("\na"),
        Text::literal("a\n\nb"),
        Text::literal("a\n b"),
        Text::literal("aaaa\nbbbb\ncccc"),
        Text::from_spans(vec![
            Span::new("§aab ", Style::default()),
            Span::new("  cd ", Style::color(0xff0000)),
            Span::new("§r§", Style::default()),
            Span::new("", Style::default()),
            Span::new("ef", Style::default()),
        ]),
        Text::from_spans(vec![
            Span::new(" ", Style::default()),
            Span::new(" ", Style::default()),
            Span::new("x", Style::default()),
        ]),
    ];
    for (ci, text) in cases.iter().enumerate() {
        for &width in &[-5i32, 0, 1, 20, 151, 170, 854] {
            let old = old_split(&m, text, width);
            let new = m.split(text, width);
            assert_eq!(old, new, "case {ci} width {width}");
        }
    }
}

#[test]
fn split_eye_catches_span_and_legacy_edges() {
    let font = font();
    let m = Measure(&font);
    // Deterministic small pseudo-random mixes of text, spaces, newlines and
    // legacy codes across several spans.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let alphabet: Vec<char> = "ab W\n§lrzkc123".chars().collect();
    for round in 0..80usize {
        let spans = 1 + (next() as usize % 4);
        let mut parts = Vec::new();
        for _ in 0..spans {
            let n = next() as usize % 40;
            let mut s = String::new();
            for _ in 0..n {
                s.push(alphabet[next() as usize % alphabet.len()]);
            }
            let style = Style {
                color: (next() as u32).is_multiple_of(2).then_some(0xff0000),
                bold: (next() as u32).is_multiple_of(3).then_some(true),
                italic: (next() as u32).is_multiple_of(5).then_some(true),
                ..Style::default()
            };
            parts.push(Span::new(s, style));
        }
        let text = Text::from_spans(parts);
        for &width in &[0i32, 1, 20, 60, 151] {
            let old = old_split(&m, &text, width);
            let new = m.split(&text, width);
            assert_eq!(old, new, "round {round} width {width}");
        }
    }
}

#[test]
fn label_lines_stops_at_requested_rows_and_matches_full_take() {
    let font = font();
    let m = Measure(&font);
    let ellipsis = Style {
        color: Some(0xff00ff),
        ..Style::default()
    };
    for &len in &[40usize, 200, 500] {
        for (name, text) in corpora(len) {
            for &width in &[1i32, 20, 151, 170, 854] {
                let split = m.split(&text, width);
                for &rows in &[0usize, 1, 2, 3, 10, usize::MAX] {
                    let n = split.len().min(rows);
                    let mut expected = Vec::new();
                    for (i, line) in split.iter().take(n).enumerate() {
                        if i == n - 1 && n == rows && n != split.len() {
                            let clipped = m.head(line, m.width(line) - m.width_str("..."));
                            let with = clipped.append(Text::styled("...", ellipsis.clone()));
                            expected.push((with.clone(), m.width(&with)));
                        } else {
                            expected.push((line.clone(), m.width(line)));
                        }
                    }
                    let actual = label_lines(&m, &text, width, rows, &ellipsis);
                    assert_eq!(
                        actual, expected,
                        "{name} len={len} width={width} rows={rows}"
                    );
                }
            }
        }
    }
}

#[test]
fn label_lines_ellipsis_depends_on_a_line_past_max_rows() {
    let font = font();
    let m = Measure(&font);
    let ellipsis = Style::color(0xff00ff);
    // A width for "WWWW " fits one word per line: exactly two lines are not
    // ellipsized, while a third line ellipsizes the second.
    let two = Text::literal("WWWW WWWW");
    let three = Text::literal("WWWW WWWW WWWW");
    let w = m.width(&Text::literal("WWWW "));
    assert_eq!(m.split(&two, w).len(), 2);
    assert_eq!(m.split(&three, w).len(), 3);
    let two_lines = label_lines(&m, &two, w, 2, &ellipsis);
    let three_lines = label_lines(&m, &three, w, 2, &ellipsis);
    assert_eq!(two_lines.len(), 2);
    assert_eq!(three_lines.len(), 2);
    assert_eq!(two_lines[1].0.plain(), "WWWW");
    assert!(three_lines[1].0.plain().ends_with("..."));
}

#[test]
fn split_matches_pinned_old_hashes_at_all_widths_and_lengths() {
    let font = font();
    let m = Measure(&font);
    let lengths = [40usize, 160, 500, 1000, 2000, 4000, 8000];
    let widths = [1i32, 20, 151, 170, 854];
    let expected: [(&str, [u64; 5]); 7] = [
        (
            "plain",
            [
                0x0ecd_69e5_4737_490f,
                0x7e67_9c0a_5340_b17e,
                0xfa0a_2519_7f65_9a97,
                0x0c61_c1fc_8cc3_3d4c,
                0x8ce4_fd15_2c5b_25da,
            ],
        ),
        (
            "translated",
            [
                0x864a_5d56_3afe_f8de,
                0x89a5_02ce_b049_843d,
                0x2e8b_cd7b_e9f0_0637,
                0x89ad_4345_7af1_cd39,
                0xc93f_83a0_9d39_30a9,
            ],
        ),
        (
            "styled",
            [
                0xba54_643d_a7c6_c6f8,
                0xf065_91ec_21b2_e5bd,
                0x3a6a_2516_e343_4e34,
                0xe8e2_aaa2_136d_07bb,
                0x8679_9d81_be89_c0f8,
            ],
        ),
        (
            "newline",
            [
                0xcaea_1a06_a649_71e8,
                0x612a_b77e_ce91_7d4f,
                0x7953_2f79_69c2_1db1,
                0x620d_ac09_7945_ed84,
                0x9c54_1801_78a8_59d2,
            ],
        ),
        (
            "whitespace",
            [
                0x2590_8a44_837e_439b,
                0xee1f_9da9_9f84_a867,
                0x9ed6_6ca2_a551_ed23,
                0x73c6_5489_2615_c007,
                0x1140_34bc_5e2e_103a,
            ],
        ),
        (
            "empty",
            [
                0xdab8_ce68_b43f_6b28,
                0xdab8_ce68_b43f_6b28,
                0xdab8_ce68_b43f_6b28,
                0xdab8_ce68_b43f_6b28,
                0xdab8_ce68_b43f_6b28,
            ],
        ),
        (
            "long_word",
            [
                0xfd3c_b93b_d8d9_90ae,
                0xdd8e_642d_e2ba_8fce,
                0x781c_a5f7_7cec_9e32,
                0x30fd_10d6_77d1_38f9,
                0x985d_d701_0bc3_70cb,
            ],
        ),
    ];
    for (name, row) in expected {
        for (wi, &width) in widths.iter().enumerate() {
            let mut acc = 0xcbf2_9ce4_8422_2325u64;
            for len in lengths {
                let corpus = corpora(len)
                    .into_iter()
                    .find(|(corpus, _)| *corpus == name)
                    .expect("corpus")
                    .1;
                let lines = m.split(&corpus, width);
                acc = fold_hash(acc, hash_lines(&lines));
            }
            assert_eq!(
                acc, row[wi],
                "old hash mismatch for {name} at width {width}"
            );
        }
    }
}

#[test]
fn line_count_matches_the_capped_split_length() {
    let font = font();
    let m = Measure(&font);
    for &len in &[40usize, 160, 500, 1000, 2000, 4000, 8000] {
        for (name, text) in corpora(len) {
            for &width in &[1i32, 20, 151, 170, 854] {
                let total = m.split(&text, width).len();
                for &rows in &[0usize, 1, 2, 3, 100, usize::MAX] {
                    assert_eq!(
                        m.line_count(&text, width, rows),
                        total.min(rows),
                        "{name} len={len} width={width} rows={rows}"
                    );
                }
            }
        }
    }
}
