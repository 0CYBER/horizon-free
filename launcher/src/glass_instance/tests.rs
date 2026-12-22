use super::*;

fn release(tag: &str, nightly: bool, asset: bool) -> Release {
    Release {
        tag: tag.into(),
        name: String::new(),
        body: String::new(),
        date: String::new(),
        time: String::new(),
        asset: asset.then(|| ("horizon.tar.gz".into(), 1)),
        prerelease: false,
        minecraft: None,
        nightly: nightly.then(|| "nightly".into()),
    }
}

#[test]
fn the_dialog_offers_every_published_nightly_then_what_only_this_computer_has() {
    let releases = [
        release("nightly-2026-11-03-aaaaaaa", true, true),
        // No build for this platform: nothing to install.
        release("nightly-2026-11-02-bbbbbbb", true, false),
        release("nightly-2026-11-01-ccccccc", true, true),
        // The old Alpha channel's releases aren't Nightlies.
        release("v0.2.1", false, true),
    ];
    let installed = [
        "nightly-2026-11-01-ccccccc".to_string(),
        "nightly-2026-10-20-ddddddd".to_string(),
        "imported-2026-10-30".to_string(),
    ];
    assert_eq!(
        horizon_choices(&releases, &installed),
        [
            "nightly-2026-11-03-aaaaaaa",
            "nightly-2026-11-01-ccccccc",
            "nightly-2026-10-20-ddddddd",
            "imported-2026-10-30",
        ]
    );
    // Offline, or before the list arrives: what is installed.
    assert_eq!(horizon_choices(&[], &installed), installed);
}
