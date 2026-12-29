//! Prepare player text for GitHub and open issues for reports from the game.
use std::time::Duration;

use serde_json::{Value, json};

/// Opens an issue; its URL, or why not. The server's is [`github`]; tests give their own.
pub type Filer = dyn Fn(&Issue) -> Result<String, String> + Send + Sync;

pub struct Issue {
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
}

/// Text people wrote, safe in an issue: no HTML, no `@` mentions, no `#12`, `GH-12` or issue-URL
/// cross-references, no closing keywords, no code spans to break out of. The same rules as Kira's
/// `neutralise`.
pub fn neutralise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        let word_start = i == 0 || !chars[i - 1].is_alphanumeric();
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '`' => out.push('\''),
            // `&#64;name` is `@name` once GitHub reads it: a zero-width space keeps every entity
            // as typed, but for the two this function writes itself.
            '&' if next.is_some_and(|n| n == '#' || n.is_alphanumeric())
                && !chars[i..].starts_with(&['&', 'l', 't', ';'])
                && !chars[i..].starts_with(&['&', 'g', 't', ';']) =>
            {
                out.push(c);
                out.push('\u{200b}');
            }
            // A zero-width space after `@` or `#` keeps the text and drops the mention or the link.
            '@' | '#' if next.is_some_and(|n| n.is_alphanumeric()) => {
                out.push(c);
                out.push('\u{200b}');
            }
            // GitHub also links `GH-12` (either case) to issue 12: a zero-width space after `GH`.
            'g' | 'G' if word_start && gh_reference(&chars[i..]) => {
                out.push(c);
                out.push(chars[i + 1]);
                out.push('\u{200b}');
                i += 1;
            }
            _ if word_start && closing_keyword(&chars[i..]) => {
                out.push(c);
                out.push('\u{200b}');
            }
            _ => out.push(c),
        }
        i += 1;
    }
    // github.com/owner/repo/issues/12 links cross-reference the issue: shown, not linked.
    let out = out.replace("github.com/", "github.com\u{200b}/");
    break_links(&out)
}

/// Markdown links and images (`[t](url)`, `![t](url)`, `[t][ref]` with `[ref]: url`, `[t]` with `[t]: url`) all
/// need `](`, `][` or `]:` right after the label. A zero-width space there keeps the text readable but makes it
/// plain text, so an anonymous report can't carry a link with a hidden target or an image that loads when a
/// maintainer opens the issue. (GitHub proxies images, so it would not leak the maintainer's IP; the point is
/// the content.) Bare URLs stay: they are shown as written and a server address is a normal thing to report.
fn break_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == ']' && matches!(chars.peek(), Some('(' | '[' | ':')) {
            out.push('\u{200b}');
        }
    }
    out
}

/// Whether `rest` starts with `GH-` and a digit, as GitHub's issue autolink reads it.
fn gh_reference(rest: &[char]) -> bool {
    matches!(rest, [_, 'h' | 'H', '-', d, ..] if d.is_ascii_digit())
}

fn closing_keyword(rest: &[char]) -> bool {
    let word: String = rest
        .iter()
        .take_while(|c| c.is_alphabetic())
        .flat_map(|c| c.to_lowercase())
        .collect();
    [
        "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
    ]
    .contains(&word.as_str())
}

/// Opens issues in `repo` (`owner/name`) with `token` (a fine-grained token with Issues: write on that repo
/// only). Errors never carry the token or GitHub's answer body.
pub fn github(repo: String, token: String) -> Box<Filer> {
    Box::new(move |issue: &Issue| {
        let response = ureq::post(&format!("https://api.github.com/repos/{repo}/issues"))
            .set("Authorization", &format!("Bearer {token}"))
            .set("Accept", "application/vnd.github+json")
            .set("X-GitHub-Api-Version", "2022-11-28")
            .set("User-Agent", "horizon-telemetry-server")
            .timeout(Duration::from_secs(20))
            .send_json(json!({ "title": issue.title, "body": issue.body, "labels": issue.labels }));
        match response {
            Ok(response) => response
                .into_json::<Value>()
                .ok()
                .and_then(|v| v["html_url"].as_str().map(str::to_owned))
                .ok_or_else(|| "GitHub's answer had no issue URL".into()),
            Err(ureq::Error::Status(code, _)) => Err(format!("GitHub answered {code}")),
            Err(ureq::Error::Transport(e)) => Err(format!("could not reach GitHub: {}", e.kind())),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_images_are_not_live_markdown() {
        for text in [
            "[click](https://evil.example/login)",
            "![x](https://evil.example/p.png)",
            "[a][b]\n\n[b]: https://evil.example",
            "![a][b]\n\n[b]: https://evil.example",
            "[a]\n\n[a]: https://evil.example",
        ] {
            let out = neutralise(text);
            assert!(
                !out.contains("](") && !out.contains("][") && !out.contains("]:"),
                "{out:?}"
            );
            assert_eq!(neutralise(&out), out, "idempotent");
            assert_eq!(out.replace('\u{200b}', ""), text, "text stays readable");
        }
    }

    #[test]
    fn a_character_reference_cannot_spell_a_mention() {
        for text in ["&#64;someone", "&#x23;12", "&commat;someone", "&num;12"] {
            let out = neutralise(text);
            assert!(out.starts_with("&\u{200b}"), "{out:?}");
            assert_eq!(neutralise(&out), out);
        }
        assert_eq!(neutralise(&neutralise("<b> & c")), "&lt;b&gt; & c");
    }
}
