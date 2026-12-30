//! Release notes: pulldown-cmark events into gpui elements.
use crate::cull::Cull;
use crate::theme::Theme;
use gpui::{
    div, img, prelude::*, px, AnyElement, Div, FontStyle, FontWeight, HighlightStyle, ObjectFit,
    ScrollHandle, SharedString, StrikethroughStyle, StyledText,
};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::ops::Range;
use std::path::PathBuf;

/// How an image block in rendered markdown should be drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageState {
    /// Cached on disk and ready to display.
    Ready(PathBuf),
    /// Fetch in progress; show a bounded placeholder.
    Loading,
    /// Refused by host policy or failed to load; omit the block.
    Unavailable,
}

/// A run of text's styled ranges.
type Spans = Vec<(Range<usize>, Span)>;
/// A table row: each cell's text and its spans.
type Row = Vec<(String, Spans)>;

enum Block {
    Heading(u8, String, Spans),
    Paragraph(String, Spans),
    Item(usize, Option<u64>, String, Spans),
    Code(String),
    Rule,
    Table(Vec<Row>),
    Image { url: String, alt: String },
}

#[derive(Clone, Copy)]
enum Span {
    Strong,
    Emphasis,
    Struck,
    Code,
    Link,
}

/// Every block of `source`: for notes short enough to draw whole. Images are resolved through
/// `load`, which may queue bounded background fetches and returns [`ImageState::Unavailable`] for
/// refused or failed URLs.
pub fn render(source: &str, t: &Theme, mut load: impl FnMut(&str) -> ImageState) -> AnyElement {
    let notes = Notes::parse(source);
    let mut children = Vec::with_capacity(notes.0.len());
    for b in &notes.0 {
        if let Some(el) = block(b, t, &mut load) {
            children.push(el);
        }
    }
    frame(t)
        .gap(px(gap(t)))
        .children(children)
        .into_any_element()
}

/// Notes parsed once. A Nightly's notes run to some 1,500 items, too many to parse and lay out
/// on every frame, so [`Notes::column`] builds only the blocks near the view.
pub struct Notes(Vec<Block>);

impl Notes {
    pub fn parse(source: &str) -> Notes {
        Notes(parse(source))
    }

    /// The blocks near `scroll`'s view; `cull` keeps the others' heights as spacers.
    pub fn column(&self, t: &Theme, cull: &Cull, scroll: &ScrollHandle) -> Div {
        frame(t).child(cull.column(
            scroll,
            self.0.len(),
            gap(t),
            |_| false,
            |i| {
                block(&self.0[i], t, &mut |_| ImageState::Unavailable)
                    .unwrap_or_else(|| div().into_any_element())
            },
        ))
    }
}

/// The most images one text shows, so a description can't hold up the shared image queue.
const MAX_IMAGES: usize = 32;

fn parse(source: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let (mut text, mut spans) = (String::new(), Vec::new());
    let mut open: Vec<(Span, usize)> = Vec::new();
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut item: Option<(usize, Option<u64>)> = None;
    let mut heading = None;
    let mut code: Option<String> = None;
    let mut table: Option<Vec<Row>> = None;
    let mut image: Option<(String, String)> = None;
    // Images inside the open image's alt text.
    let mut nested = 0;
    // An HTML block arrives a line at a time, and a tag or a comment can span lines.
    let mut html_block: Option<String> = None;
    let flush = |blocks: &mut Vec<Block>,
                 text: &mut String,
                 spans: &mut Vec<_>,
                 open: &mut Vec<(Span, usize)>,
                 item: &mut Option<(usize, Option<u64>)>,
                 heading: Option<u8>| {
        if text.trim().is_empty() {
            text.clear();
            spans.clear();
            for (_, start) in open.iter_mut() {
                *start = 0;
            }
            return;
        }
        let end = text.len();
        for (span, start) in open.iter_mut() {
            if *start < end {
                spans.push((*start..end, *span));
            }
            *start = 0;
        }
        let (t, s) = (std::mem::take(text), std::mem::take(spans));
        blocks.push(match (heading, item.take()) {
            (Some(level), _) => Block::Heading(level, t, s),
            (None, Some((depth, n))) => Block::Item(depth, n, t, s),
            _ => Block::Paragraph(t, s),
        });
    };
    for event in Parser::new_ext(
        source,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES,
    ) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                // A tight list's item has no paragraph to end its text before the heading.
                flush(
                    &mut blocks,
                    &mut text,
                    &mut spans,
                    &mut open,
                    &mut item,
                    None,
                );
                heading = Some(match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    _ => 3,
                })
            }
            Event::End(TagEnd::Heading(_)) => {
                flush(
                    &mut blocks,
                    &mut text,
                    &mut spans,
                    &mut open,
                    &mut item,
                    heading,
                );
                heading = None;
            }
            Event::End(TagEnd::Paragraph) => flush(
                &mut blocks,
                &mut text,
                &mut spans,
                &mut open,
                &mut item,
                None,
            ),
            Event::Start(Tag::List(start)) => {
                flush(
                    &mut blocks,
                    &mut text,
                    &mut spans,
                    &mut open,
                    &mut item,
                    None,
                );
                lists.push(start)
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                flush(
                    &mut blocks,
                    &mut text,
                    &mut spans,
                    &mut open,
                    &mut item,
                    None,
                );
                let depth = lists.len().saturating_sub(1);
                let number = lists.last_mut().and_then(|n| {
                    n.as_mut().map(|n| {
                        *n += 1;
                        *n - 1
                    })
                });
                item = Some((depth, number));
            }
            Event::End(TagEnd::Item) => {
                flush(
                    &mut blocks,
                    &mut text,
                    &mut spans,
                    &mut open,
                    &mut item,
                    None,
                );
                // An item with no text of its own (empty, or only a code block) ends here too.
                item = None;
            }
            Event::Start(Tag::CodeBlock(_)) => {
                // A tight list's item has no paragraph to end its text before the block.
                flush(
                    &mut blocks,
                    &mut text,
                    &mut spans,
                    &mut open,
                    &mut item,
                    None,
                );
                code = Some(String::new())
            }
            Event::End(TagEnd::CodeBlock) => {
                blocks.push(Block::Code(code.take().unwrap_or_default()))
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                if image.is_some() {
                    nested += 1;
                } else {
                    image = Some((dest_url.into_string(), String::new()));
                }
            }
            Event::End(TagEnd::Image) if nested > 0 => nested -= 1,
            Event::End(TagEnd::Image) => {
                if let Some((url, alt)) = image.take() {
                    let url = url.trim().to_owned();
                    let alt = alt.trim().to_owned();
                    if table.is_some() {
                        if !alt.is_empty() {
                            text.push_str(&alt);
                        }
                    } else if !url.is_empty() {
                        flush(
                            &mut blocks,
                            &mut text,
                            &mut spans,
                            &mut open,
                            &mut item,
                            heading,
                        );
                        blocks.push(Block::Image { url, alt });
                    }
                }
            }
            Event::Start(Tag::Strong) if image.is_none() => open.push((Span::Strong, text.len())),
            Event::Start(Tag::Emphasis) if image.is_none() => {
                open.push((Span::Emphasis, text.len()))
            }
            Event::Start(Tag::Strikethrough) if image.is_none() => {
                open.push((Span::Struck, text.len()))
            }
            Event::Start(Tag::Link { .. }) if image.is_none() => {
                open.push((Span::Link, text.len()))
            }
            Event::End(
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link,
            ) if image.is_none() => {
                if let Some((span, start)) = open.pop() {
                    if start < text.len() {
                        spans.push((start..text.len(), span));
                    }
                }
            }
            Event::Code(c) => {
                if let Some((_, alt)) = &mut image {
                    alt.push_str(&c);
                } else {
                    let start = text.len();
                    text.push_str(&c);
                    spans.push((start..text.len(), Span::Code));
                }
            }
            Event::Text(s) => {
                if let Some((_, alt)) = &mut image {
                    alt.push_str(&s);
                } else if let Some(c) = &mut code {
                    c.push_str(&s);
                } else {
                    text.push_str(&s);
                }
            }
            Event::SoftBreak => {
                if let Some((_, alt)) = &mut image {
                    alt.push(' ');
                } else if !text.ends_with('\n') {
                    text.push(' ');
                }
            }
            Event::HardBreak => {
                if let Some((_, alt)) = &mut image {
                    alt.push(' ');
                } else {
                    text.push('\n');
                }
            }
            // A line break written as HTML, the only way to have one in a table cell.
            Event::InlineHtml(html) if is_break(&html) => {
                if let Some((_, alt)) = &mut image {
                    alt.push(' ');
                } else {
                    text.push('\n');
                }
            }
            Event::Start(Tag::HtmlBlock) => html_block = Some(String::new()),
            Event::Html(html) if html_block.is_some() => {
                if let Some(buffer) = &mut html_block {
                    buffer.push_str(&html);
                }
            }
            event @ (Event::End(TagEnd::HtmlBlock) | Event::InlineHtml(_))
                if table.is_none() && image.is_none() && code.is_none() =>
            {
                let html = match event {
                    Event::InlineHtml(html) => html.into_string(),
                    _ => html_block.take().unwrap_or_default(),
                };
                let imgs = extract_html_images(&html);
                if !imgs.is_empty() {
                    flush(
                        &mut blocks,
                        &mut text,
                        &mut spans,
                        &mut open,
                        &mut item,
                        heading,
                    );
                    for (url, alt) in imgs {
                        blocks.push(Block::Image { url, alt });
                    }
                }
            }
            // A tight list's item has no paragraph to end its text before a rule or a quote.
            Event::Rule => {
                flush(
                    &mut blocks,
                    &mut text,
                    &mut spans,
                    &mut open,
                    &mut item,
                    None,
                );
                blocks.push(Block::Rule)
            }
            Event::Start(Tag::BlockQuote(_)) => flush(
                &mut blocks,
                &mut text,
                &mut spans,
                &mut open,
                &mut item,
                None,
            ),
            Event::Start(Tag::Table(_)) => {
                flush(
                    &mut blocks,
                    &mut text,
                    &mut spans,
                    &mut open,
                    &mut item,
                    None,
                );
                table = Some(Vec::new())
            }
            Event::Start(Tag::TableHead | Tag::TableRow) => {
                if let Some(t) = &mut table {
                    t.push(Vec::new())
                }
            }
            Event::End(TagEnd::TableCell) => {
                if let Some(row) = table.as_mut().and_then(|t| t.last_mut()) {
                    row.push((std::mem::take(&mut text), std::mem::take(&mut spans)));
                }
            }
            Event::End(TagEnd::Table) => {
                blocks.push(Block::Table(table.take().unwrap_or_default()))
            }
            _ => {}
        }
    }
    flush(
        &mut blocks,
        &mut text,
        &mut spans,
        &mut open,
        &mut item,
        None,
    );
    let mut images = 0;
    blocks.retain(|block| {
        images += usize::from(matches!(block, Block::Image { .. }));
        !matches!(block, Block::Image { .. }) || images <= MAX_IMAGES
    });
    blocks
}

/// Extracts `(src, alt)` pairs from HTML `<img>` tags in `html`, skipping HTML comments.
fn extract_html_images(html: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if html[i..].starts_with("<!--") {
            if let Some(end) = html[i + 4..].find("-->") {
                i += 4 + end + 3;
                continue;
            }
            break;
        }
        if bytes.len() >= i + 4
            && bytes[i + 1..i + 4].eq_ignore_ascii_case(b"img")
            && bytes
                .get(i + 4)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
        {
            i += 4;
            let (mut src, mut alt) = (None, None);
            while i < bytes.len() {
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= bytes.len() {
                    break;
                }
                if bytes[i] == b'>' {
                    i += 1;
                    break;
                }
                if bytes[i] == b'/' {
                    i += 1;
                    continue;
                }
                let name_start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && bytes[i] != b'='
                    && bytes[i] != b'>'
                    && bytes[i] != b'/'
                {
                    i += 1;
                }
                let name = &html[name_start..i];
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                let value = if i < bytes.len() && bytes[i] == b'=' {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                        let quote = bytes[i];
                        i += 1;
                        let val_start = i;
                        while i < bytes.len() && bytes[i] != quote {
                            i += 1;
                        }
                        let val = &html[val_start..i];
                        if i < bytes.len() {
                            i += 1;
                        }
                        Some(val)
                    } else {
                        let val_start = i;
                        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>'
                        {
                            i += 1;
                        }
                        Some(&html[val_start..i])
                    }
                } else {
                    None
                };
                if let Some(val) = value {
                    if name.eq_ignore_ascii_case("src") {
                        src = Some(decode_html_entities(val.trim()));
                    } else if name.eq_ignore_ascii_case("alt") {
                        alt = Some(decode_html_entities(val.trim()));
                    }
                }
            }
            if let Some(url) = src.filter(|s| !s.is_empty()) {
                out.push((url, alt.unwrap_or_default()));
            }
        } else {
            i += 1;
        }
    }
    out
}

/// Whether `html` is a `<br>` tag, in any of its spellings (`<br>`, `<br/>`, `<BR />`).
fn is_break(html: &str) -> bool {
    html.strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .is_some_and(|tag| {
            tag.split(|c: char| c.is_ascii_whitespace() || c == '/')
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("br"))
        })
}

fn decode_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        if let Some(after) = rest.strip_prefix("&amp;") {
            out.push('&');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("&quot;") {
            out.push('"');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("&#39;") {
            out.push('\'');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("&lt;") {
            out.push('<');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("&gt;") {
            out.push('>');
            rest = after;
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

/// The spans' styles as gpui draws them: in order and without overlap, each piece in every style that covers it
/// (`~~old **value**~~` is struck through to its end).
fn highlights(spans: &Spans, t: &Theme) -> Vec<(Range<usize>, HighlightStyle)> {
    let styles = spans.iter().map(|(range, span)| {
        let style = match span {
            Span::Strong => HighlightStyle {
                font_weight: Some(FontWeight::SEMIBOLD),
                color: Some(t.ink),
                ..Default::default()
            },
            Span::Emphasis => HighlightStyle {
                font_style: Some(FontStyle::Italic),
                ..Default::default()
            },
            Span::Struck => HighlightStyle {
                strikethrough: Some(StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                }),
                ..Default::default()
            },
            Span::Code => HighlightStyle {
                background_color: Some(t.plate_soft),
                color: Some(t.ink),
                ..Default::default()
            },
            Span::Link => HighlightStyle {
                color: Some(t.ink),
                ..Default::default()
            },
        };
        (range.clone(), style)
    });
    gpui::combine_highlights(styles, []).collect()
}

fn styled(text: &str, spans: &Spans, t: &Theme) -> StyledText {
    StyledText::new(SharedString::from(text.to_owned())).with_highlights(highlights(spans, t))
}

/// The space between blocks. The glass look sets notes as the mockup's: 14 px on 1.55 at 75 %,
/// lists with square bullets, 6 px apart.
fn gap(t: &Theme) -> f32 {
    if t.glass {
        6.
    } else {
        8.
    }
}

/// The notes' column, without the space between its blocks.
fn frame(t: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .text_size(px(crate::theme::UI.px))
        .line_height(px(if t.glass { 21.7 } else { 22. }))
        .text_color(t.ink_soft)
}

fn block(
    block: &Block,
    t: &Theme,
    load: &mut impl FnMut(&str) -> ImageState,
) -> Option<AnyElement> {
    let glass = t.glass;
    match block {
        Block::Heading(level, text, spans) => Some(
            div()
                .pt(px(if *level <= 2 { 12. } else { 6. }))
                .text_size(px(if *level <= 2 { 16. } else { 14. }))
                .font_weight(if glass {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(t.ink)
                .child(styled(text, spans, t))
                .into_any_element(),
        ),
        Block::Paragraph(text, spans) => {
            Some(div().child(styled(text, spans, t)).into_any_element())
        }
        Block::Item(depth, number, text, spans) => Some(
            div()
                .flex()
                .gap(px(if glass { 12. } else { 8. }))
                .pl(px(*depth as f32 * 16.))
                .child(match number {
                    // The mockup's bullet: a 5 px square, white at 40 %.
                    None if glass => div()
                        .flex_none()
                        .mt(px(8.5))
                        .size(px(5.))
                        .bg(crate::glass_ui::white(0.4)),
                    _ => div().flex_none().w(px(16.)).text_color(t.muted).child(
                        number
                            .map(|n| format!("{n}."))
                            .unwrap_or_else(|| "–".into()),
                    ),
                })
                .child(div().flex_1().min_w_0().child(styled(text, spans, t)))
                .into_any_element(),
        ),
        Block::Code(code) => Some(
            div()
                .p(px(16.))
                .rounded(px(if glass {
                    12.
                } else {
                    crate::theme::RADIUS_PLATE
                }))
                .bg(t.plate_soft)
                .font_family(crate::theme::MONO)
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(t.ink)
                .child(code.trim_end().to_string())
                .into_any_element(),
        ),
        Block::Rule => Some(div().h(px(1.)).bg(t.rule).my(px(8.)).into_any_element()),
        Block::Table(rows) => {
            let mut grid = div().flex().flex_col().my(px(4.));
            for (i, row) in rows.iter().enumerate() {
                let mut line = div().flex().gap(px(16.)).py(px(8.));
                let columns = row.len();
                for (j, (text, spans)) in row.iter().enumerate() {
                    // Two-column tables keep a narrow first column; wider ones share the width.
                    let cell = if j == 0 && columns > 1 {
                        div().w(px(180.)).flex_none()
                    } else if j + 1 < columns && columns > 2 {
                        div().w(px(56.)).flex_none()
                    } else {
                        div().flex_1().min_w_0()
                    };
                    line = line.child(
                        cell.when(i == 0, |d| {
                            d.text_color(t.ink)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(12.5))
                        })
                        .child(styled(text, spans, t)),
                    );
                }
                grid = grid.child(line);
            }
            Some(grid.into_any_element())
        }
        Block::Image { url, alt } => {
            let radius = px(if glass {
                12.
            } else {
                crate::theme::RADIUS_PLATE
            });
            match load(url) {
                ImageState::Ready(path) => {
                    let mut out = div().flex().flex_col().gap(px(4.)).my(px(4.)).child(
                        div()
                            .w_full()
                            .max_w(px(760.))
                            .h(px(428.))
                            .rounded(radius)
                            .bg(t.plate_soft)
                            .child(
                                img(path)
                                    .size_full()
                                    .rounded(radius)
                                    .object_fit(ObjectFit::Contain),
                            ),
                    );
                    if !alt.is_empty() {
                        out = out.child(
                            div()
                                .text_size(px(crate::theme::CAPTION.px))
                                .text_color(t.muted)
                                .child(alt.clone()),
                        );
                    }
                    Some(out.into_any_element())
                }
                ImageState::Loading => Some(
                    div()
                        .my(px(4.))
                        .w_full()
                        .max_w(px(760.))
                        .h(px(428.))
                        .rounded(radius)
                        .bg(t.plate_soft)
                        .into_any_element(),
                ),
                ImageState::Unavailable => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_launcher::backend::Appearance;
    use horizon_launcher::themes::Accent;

    /// Each block as a line: its kind, and its text with what a test needs.
    fn shown(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .map(|block| match block {
                Block::Heading(level, text, _) => format!("heading {level} {text}"),
                Block::Paragraph(text, _) => format!("paragraph {text}"),
                Block::Item(depth, number, text, _) => format!("item {depth} {number:?} {text}"),
                Block::Code(code) => format!("code {}", code.trim()),
                Block::Rule => "rule".to_string(),
                Block::Table(rows) => format!("table {}", rows.len()),
                Block::Image { url, alt } => format!("image {url} | {alt}"),
            })
            .collect()
    }

    /// gpui draws only styles that are in order and don't overlap: the rest it skips.
    #[test]
    fn styles_inside_each_other_all_show() {
        let theme = Theme::for_appearance(
            Appearance::Dark,
            Accent::default(),
            gpui::WindowAppearance::Dark,
        );
        let blocks = parse("~~old **bold** `code`~~ and *see [here](https://example.org)*");
        let [Block::Paragraph(text, spans)] = &blocks[..] else {
            panic!("{:?}", shown(&blocks));
        };
        let styles = highlights(spans, &theme);
        assert!(styles.windows(2).all(|w| w[0].0.end <= w[1].0.start));
        let of = |word: &str| {
            let at = text.find(word).unwrap();
            let held = styles.iter().find(|(range, _)| range.contains(&at));
            held.map(|(_, style)| *style).unwrap_or_default()
        };
        for struck in ["old", "bold", "code"] {
            assert!(of(struck).strikethrough.is_some(), "{struck}");
        }
        assert_eq!(of("bold").font_weight, Some(FontWeight::SEMIBOLD));
        assert_eq!(of("code").background_color, Some(theme.plate_soft));
        assert_eq!(of("and"), HighlightStyle::default());
        assert_eq!(of("see").font_style, Some(FontStyle::Italic));
        assert_eq!(of("here").font_style, Some(FontStyle::Italic));
        assert_eq!(of("here").color, Some(theme.ink));
    }

    /// The items of a tight list have no paragraphs, so an item's text is still waiting when a
    /// code block in that item starts: it goes before the block, and text after the block stays
    /// apart from it.
    #[test]
    fn a_code_block_in_a_list_item_follows_the_items_text() {
        let steps = "1. Add the repository:\n   ```\n   maven\n   ```\n2. Then build.\n";
        assert_eq!(
            shown(&parse(steps)),
            [
                "item 0 Some(1) Add the repository:",
                "code maven",
                "item 0 Some(2) Then build.",
            ]
        );
        let around = "- before\n  ```\n  code\n  ```\n  after\n";
        assert_eq!(
            shown(&parse(around)),
            ["item 0 None before", "code code", "paragraph after"]
        );
    }

    /// An item with no text of its own (empty, or only a code block) ends with the item: the
    /// paragraph after the list is not drawn as one more item.
    #[test]
    fn a_paragraph_after_an_item_without_text_is_not_an_item() {
        assert_eq!(
            shown(&parse("- a\n-\n\nAfter.\n")),
            ["item 0 None a", "paragraph After."]
        );
        assert_eq!(
            shown(&parse("- ```\n  x\n  ```\n\nAfter.\n")),
            ["code x", "paragraph After."]
        );
    }

    /// A heading, a rule or a quote in a tight list's item starts after the item's text, as a
    /// code block does: the text is not merged into the block or drawn after it.
    #[test]
    fn a_block_in_a_tight_list_item_follows_the_items_text() {
        assert_eq!(
            shown(&parse("- a\n  # h\n- b\n")),
            ["item 0 None a", "heading 1 h", "item 0 None b"]
        );
        assert_eq!(
            shown(&parse("- a\n  ***\n- b\n")),
            ["item 0 None a", "rule", "item 0 None b"]
        );
        assert_eq!(
            shown(&parse("- a\n  > q\n- b\n")),
            ["item 0 None a", "paragraph q", "item 0 None b"]
        );
    }

    /// Markdown images (standalone, linked, or inline inside formatted text) become image blocks
    /// without corrupting surrounding span ranges.
    #[test]
    fn markdown_images_become_image_blocks_with_valid_spans() {
        let md = "Before ![Preview](https://cdn.modrinth.com/data/x/1.png) after.\n\n\
                  [![Badge](https://cdn.modrinth.com/data/x/2.png)](https://example.com)\n\n\
                  [link before ![Shot](https://cdn.modrinth.com/data/x/3.png) link after](https://example.com)\n";
        let blocks = parse(md);
        assert_eq!(
            shown(&blocks),
            [
                "paragraph Before ",
                "image https://cdn.modrinth.com/data/x/1.png | Preview",
                "paragraph  after.",
                "image https://cdn.modrinth.com/data/x/2.png | Badge",
                "paragraph link before ",
                "image https://cdn.modrinth.com/data/x/3.png | Shot",
                "paragraph  link after",
            ]
        );
        for b in &blocks {
            if let Block::Paragraph(text, spans) = b {
                for (range, _) in spans {
                    assert!(range.start < range.end && range.end <= text.len());
                }
            }
        }
    }

    /// HTML `<img>` tags (block or inline, single/double/unquoted attributes, case-insensitive,
    /// with entities) become image blocks; commented-out and code-block `<img>` tags are ignored.
    #[test]
    fn html_img_tags_become_image_blocks() {
        let md = "<p align=\"center\">\n\
                  <img src=\"https://cdn.modrinth.com/a.png?w=1&amp;h=2\" alt=\"One &amp; Two\" width=\"600\" />\n\
                  <IMG SRC='https://media.forgecdn.net/b.png' ALT='Three'>\n\
                  </p>\n\n\
                  <!-- <img src=\"https://cdn.modrinth.com/hidden.png\" alt=\"Hidden\"> -->\n\n\
                  Inline <img src=https://cdn.modrinth.com/c.png alt=Four> end.\n\n\
                  ```html\n\
                  <img src=\"https://cdn.modrinth.com/code.png\">\n\
                  ```\n";
        assert_eq!(
            shown(&parse(md)),
            [
                "image https://cdn.modrinth.com/a.png?w=1&h=2 | One & Two",
                "image https://media.forgecdn.net/b.png | Three",
                "paragraph Inline ",
                "image https://cdn.modrinth.com/c.png | Four",
                "paragraph  end.",
                "code <img src=\"https://cdn.modrinth.com/code.png\">",
            ]
        );
    }

    /// An image inside another's alt text is part of that text, not an image of its own.
    #[test]
    fn a_nested_image_stays_in_the_outer_alt_text() {
        let md = "![outer ![inner](https://cdn.modrinth.com/i.png) tail](https://cdn.modrinth.com/o.png)";
        assert_eq!(
            shown(&parse(md)),
            ["image https://cdn.modrinth.com/o.png | outer inner tail"]
        );
    }

    /// Both halves of a heading split by an image are headings.
    #[test]
    fn an_image_in_a_heading_keeps_both_halves_headings() {
        for image in ["![S](x.png)", "<img src=x.png alt=S>"] {
            assert_eq!(
                shown(&parse(&format!("# Before {image} after"))),
                ["heading 1 Before ", "image x.png | S", "heading 1  after"]
            );
        }
    }

    /// A comment or a tag spanning lines of an HTML block is read whole.
    #[test]
    fn html_comments_and_tags_can_span_lines() {
        let md =
            "<!--\n<img src=hidden.png>\n-->\n\n<p>\n<img\n src=\"a.png\"\n alt=\"A\">\n</p>\n";
        assert_eq!(shown(&parse(md)), ["image a.png | A"]);
    }

    /// Images past the limit are left out, so they are never asked for.
    #[test]
    fn images_are_limited() {
        let md = "![a](a.png)\n\n".repeat(MAX_IMAGES + 1);
        assert_eq!(parse(&md).len(), MAX_IMAGES);
    }

    /// An image inside a table cell keeps its alt text in the cell instead of breaking the table.
    #[test]
    fn image_in_table_cell_preserves_table() {
        let md = "| Mod | Preview |\n| --- | --- |\n| Foo | ![Thumb](https://cdn.modrinth.com/t.png) |\n";
        assert_eq!(shown(&parse(md)), ["table 2"]);
    }

    /// `<br>` starts a new line, in a paragraph and in a table cell, instead of joining two words.
    #[test]
    fn an_html_line_break_starts_a_new_line() {
        for tag in ["<br>", "<br/>", "<BR />", "<br class=\"x\">", "<br>\n"] {
            assert_eq!(
                shown(&parse(&format!("One{tag}Two"))),
                ["paragraph One\nTwo"],
                "{tag:?}"
            );
        }
        let blocks = parse("| Key | Does |\n| --- | --- |\n| Z | Zooms<br>in |\n");
        let [Block::Table(rows)] = &blocks[..] else {
            panic!("{:?}", shown(&blocks));
        };
        assert_eq!(rows[1][1].0, "Zooms\nin");
        assert_eq!(shown(&parse("a<b>c</b>")), ["paragraph ac"]);
    }

    /// Struck-out text keeps its line through it: without one, "~~works~~" says the opposite.
    #[test]
    fn struck_out_text_is_marked() {
        let blocks = parse("Works on ~~26.2~~ 26.3");
        let [Block::Paragraph(text, spans)] = &blocks[..] else {
            panic!("{:?}", shown(&blocks));
        };
        assert_eq!(text, "Works on 26.2 26.3");
        let [(range, Span::Struck)] = &spans[..] else {
            panic!("{} spans", spans.len());
        };
        assert_eq!(&text[range.clone()], "26.2");
    }
}
