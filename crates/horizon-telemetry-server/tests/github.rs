//! Player text in GitHub issues.
use horizon_telemetry_server::github::neutralise;

#[test]
fn people_text_mentions_and_references_nothing() {
    let text =
        neutralise("@octocat see #12 and https://github.com/a/b/issues/3 <img src=x> `x` Fixes it");
    assert!(!text.contains("@o") && !text.contains("#1") && !text.contains("github.com/"));
    assert!(!text.contains('<') && !text.contains('`'));
    assert!(text.contains("F\u{200b}ixes"));
    // Words that only start like a keyword stay as they are.
    assert_eq!(neutralise("closet fixture"), "closet fixture");
}

#[test]
fn gh_references_link_nothing_either() {
    // GitHub links GH-12 (either case) to issue 12, like #12.
    assert_eq!(neutralise("see GH-12"), "see GH\u{200b}-12");
    assert_eq!(neutralise("gh-7, (Gh-8)"), "gh\u{200b}-7, (Gh\u{200b}-8)");
    // Only at the start of a word and before a number: other words are left alone.
    assert_eq!(
        neutralise("high-5 GH-pages laugh-1 aGH-3"),
        "high-5 GH-pages laugh-1 aGH-3"
    );
}
