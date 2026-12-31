use super::*;
use serde_json::json;

#[test]
fn the_scrubber_hides_the_world_and_the_user() {
    let status = json!({
        "server": { "address": "mc.example.net", "name": "Example" },
        "input": { "recording": { "world": "Secret World" } },
    });
    let terms = gp::bundle::bundle_scrub_terms(Path::new("/home/alice/recordings/x"), &status);
    let scrubber = scrubber_for_terms(terms);
    let text = scrubber.scrub("play on Example at mc.example.net in Secret World, /home/alice");
    assert!(!text.contains("Example"), "{text}");
    assert!(!text.contains("mc.example.net"), "{text}");
    assert!(!text.contains("Secret World"), "{text}");
    assert!(!text.contains("/home/alice"), "{text}");
}
