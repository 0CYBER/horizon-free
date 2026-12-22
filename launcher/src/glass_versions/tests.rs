use super::*;

#[test]
fn nightly_cards_show_the_date_and_keep_the_commit_for_a_tooltip() {
    let release = Release {
        tag: "nightly-2026-11-07-4aa6854".into(),
        name: "Nightly 2026-11-07 · 4aa6854".into(),
        body: String::new(),
        date: "2026-11-07".into(),
        time: "14:32".into(),
        asset: None,
        prerelease: true,
        nightly: Some("nightly".into()),
        minecraft: None,
    };

    let (title, line) = nightly_card_text(&release, false).expect("nightlies have card text");
    assert_eq!(title, "Nov 7 update");
    assert_eq!(line, "Nov 7, 14:32 UTC");
    assert_eq!(commit_of(&release.tag), "4aa6854");
    let (title, line) = nightly_card_text(&release, true).expect("nightlies have card text");
    assert_eq!(title, "Nov 7, 14:32 UTC update");
    assert_eq!(line, "");
}

fn build(tag: &str, minecraft: Option<&str>, current: bool) -> Release {
    Release {
        tag: tag.into(),
        name: String::new(),
        body: String::new(),
        date: String::new(),
        time: String::new(),
        asset: None,
        prerelease: !current,
        nightly: Some("nightly".into()),
        minecraft: minecraft.map(str::to_owned),
    }
}

#[test]
fn a_list_without_minecraft_versions_shows_every_build_as_before() {
    let list = [
        build("a", None, true),
        build("b", None, false),
        build("c", None, false),
    ];
    assert_eq!(
        version_rows(&list, false, |_| false),
        (
            vec![
                Row::Build {
                    index: 0,
                    latest: true,
                    older: false,
                    outdated: false,
                },
                Row::Build {
                    index: 1,
                    latest: false,
                    older: true,
                    outdated: false,
                },
                Row::Build {
                    index: 2,
                    latest: false,
                    older: false,
                    outdated: false,
                },
            ],
            false,
        )
    );
}

#[test]
fn missing_minecraft_on_current_nightly_keeps_it_visible_and_latest_in_flat_fallback() {
    let list = [
        build("new-untagged", None, true),
        build("old-tagged", Some("26.3"), false),
    ];
    assert_eq!(
        version_rows(&list, false, |_| false),
        (
            vec![
                Row::Build {
                    index: 0,
                    latest: true,
                    older: false,
                    outdated: false,
                },
                Row::Build {
                    index: 1,
                    latest: false,
                    older: true,
                    outdated: false,
                },
            ],
            false,
        )
    );
}

#[test]
fn each_minecraft_version_gets_an_expandable_group_with_all_its_builds_when_opted_in() {
    let list = [
        build("e", Some("26.4"), true),
        build("d", Some("26.4"), false),
        build("c", Some("26.3"), false),
        build("b", Some("26.3"), false),
        build("a", None, false),
    ];
    let (rows, hidden) = version_rows(&list, true, |_| false);
    assert!(!hidden);
    assert_eq!(
        rows,
        vec![
            Row::Group {
                minecraft: "26.4".into(),
                builds: vec![0, 1],
                outdated: false,
            },
            Row::Group {
                minecraft: "26.3".into(),
                builds: vec![2, 3],
                outdated: true,
            },
            Row::Others,
            Row::Build {
                index: 4,
                latest: false,
                older: false,
                outdated: true,
            },
        ]
    );
    assert_eq!(rows[0].releases(), [0, 1]);
    assert_eq!(rows[1].releases(), [2, 3]);
}

#[test]
fn default_off_hides_uninstalled_older_minecraft_versions_and_keeps_installed_builds() {
    let list = [
        build("e", Some("26.4"), true),
        build("d", Some("26.4"), false),
        build("c", Some("26.3"), false),
        build("b", Some("26.3"), false),
        build("old", Some("26.2"), false),
        build("legacy", None, false),
    ];
    // Nothing older or untagged installed: only Current 26.4 shows, and hidden = true.
    let (rows, hidden) = version_rows(&list, false, |_| false);
    assert!(hidden);
    assert_eq!(
        rows,
        vec![Row::Group {
            minecraft: "26.4".into(),
            builds: vec![0, 1],
            outdated: false,
        }]
    );

    // One 26.3 build and one untagged build installed: keeps those installed builds; hides
    // 26.2 and the uninstalled 26.3 build.
    let (rows, hidden) = version_rows(&list, false, |i| i == 3 || i == 5);
    assert!(hidden);
    assert_eq!(
        rows,
        vec![
            Row::Group {
                minecraft: "26.4".into(),
                builds: vec![0, 1],
                outdated: false,
            },
            Row::Group {
                minecraft: "26.3".into(),
                builds: vec![3],
                outdated: true,
            },
            Row::Others,
            Row::Build {
                index: 5,
                latest: false,
                older: false,
                outdated: true,
            },
        ]
    );
}
