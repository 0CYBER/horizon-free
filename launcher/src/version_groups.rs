//! The Versions page's Minecraft versions (#23669): Horizon's builds grouped by the Minecraft version each
//! plays, as the signed releases list names it ([`horizon_release_sign::dist::Tag::minecraft`]). Every
//! Minecraft version group keeps all of its builds, newest first; earlier versions are marked outdated
//! and unsupported. Builds no one names a version for stay listed after them, as they were.

use crate::backend::Release;
use std::path::Path;

/// The longest Minecraft version shown. The list is signed, but what it names is still text on a page.
const LONGEST: usize = 32;

/// `version` when it reads as a Minecraft version (`26.4`, `1.21.4`, `26.4-rc1`, `26w14a`): ASCII letters,
/// digits and `.-+_`, at most [`LONGEST`] characters. Anything else counts as not named.
pub fn name(version: &str) -> Option<&str> {
    let v = version.trim();
    let fits = |c: char| c.is_ascii_alphanumeric() || ".-+_".contains(c);
    (!v.is_empty() && v.len() <= LONGEST && v.chars().all(fits)).then_some(v)
}

/// One Minecraft version's builds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub minecraft: String,
    /// Indexes into the release list, newest first.
    pub builds: Vec<usize>,
}

/// A release list by Minecraft version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Groups {
    /// The current Nightly's Minecraft version: every build of it.
    pub current: Group,
    /// Each earlier Minecraft version, newest first, with every build of it.
    pub earlier: Vec<Group>,
    /// Builds whose Minecraft version isn't known, newest first.
    pub unknown: Vec<usize>,
}

/// `releases` (newest first, as [`crate::backend::releases`] gives them) by Minecraft version. The current
/// version is the current Nightly's (the newest one with a build here, the one updates install), else the
/// newest build's that names one. Returns `None` when no build names a version, or when the current
/// Nightly itself lacks valid Minecraft metadata (falling back to the flat list so the actual current
/// Nightly stays visible and an older tagged build is never promoted to Current).
pub fn groups(releases: &[Release]) -> Option<Groups> {
    let mut found: Vec<Group> = Vec::new();
    let mut unknown = Vec::new();
    for (i, release) in releases.iter().enumerate() {
        let Some(version) = release.minecraft.as_deref().and_then(name) else {
            unknown.push(i);
            continue;
        };
        match found.iter_mut().find(|g| g.minecraft == version) {
            Some(group) => group.builds.push(i),
            None => found.push(Group {
                minecraft: version.to_owned(),
                builds: vec![i],
            }),
        }
    }
    if found.is_empty() {
        return None;
    }
    let at = match releases
        .iter()
        .find(|r| r.nightly.is_some() && !r.prerelease)
    {
        Some(nightly) => {
            let version = nightly.minecraft.as_deref().and_then(name)?;
            found.iter().position(|g| g.minecraft == version)?
        }
        None => 0,
    };
    let current = found.remove(at);
    Some(Groups {
        current,
        earlier: found,
        unknown,
    })
}

/// The validated Minecraft version `tag` plays according to `releases`, if known.
pub fn minecraft_of<'a>(releases: &'a [Release], tag: &str) -> Option<&'a str> {
    releases
        .iter()
        .find(|r| r.tag == tag)
        .and_then(|r| r.minecraft.as_deref())
        .and_then(name)
}

/// The Minecraft version `tag` plays when it belongs to an earlier (outdated/unsupported) Minecraft
/// version group; None when `releases` names no versions, `tag` has no known version, or `tag` is on
/// the current Minecraft version.
pub fn outdated_minecraft<'a>(releases: &'a [Release], tag: &str) -> Option<&'a str> {
    let grouped = groups(releases)?;
    let version = minecraft_of(releases, tag)?;
    (version != grouped.current.minecraft).then_some(version)
}

/// Whether `tag` plays an earlier (outdated/unsupported) Minecraft version.
pub fn is_outdated_minecraft(releases: &[Release], tag: &str) -> bool {
    outdated_minecraft(releases, tag).is_some()
}

/// Filters `groups` for the Versions page according to `show_outdated`.
///
/// When `show_outdated` is `true`, every earlier Minecraft version group, every untagged build,
/// and all of their builds are kept. When `show_outdated` is `false`, earlier groups and untagged
/// (`unknown`) builds keep only entries where `keep_build(index)` returns `true` (such as builds
/// already installed on disk, installing, or removing), dropping earlier groups with no kept
/// builds.
///
/// Returns the filtered groups and whether any earlier or untagged builds were hidden.
pub fn filter_for_versions(
    groups: Groups,
    show_outdated: bool,
    mut keep_build: impl FnMut(usize) -> bool,
) -> (Groups, bool) {
    if show_outdated {
        return (groups, false);
    }
    let mut any_hidden = false;
    let mut earlier = Vec::new();
    for group in groups.earlier {
        let total = group.builds.len();
        let kept: Vec<usize> = group
            .builds
            .into_iter()
            .filter(|&i| keep_build(i))
            .collect();
        if kept.len() < total {
            any_hidden = true;
        }
        if !kept.is_empty() {
            earlier.push(Group {
                minecraft: group.minecraft,
                builds: kept,
            });
        }
    }
    let unknown_total = groups.unknown.len();
    let unknown: Vec<usize> = groups
        .unknown
        .into_iter()
        .filter(|&i| keep_build(i))
        .collect();
    if unknown.len() < unknown_total {
        any_hidden = true;
    }
    (
        Groups {
            current: groups.current,
            earlier,
            unknown,
        },
        any_hidden,
    )
}

/// Earlier Minecraft version groups offered in Instance Settings.
///
/// When `show_outdated` is `true`, every earlier group is offered. When `show_outdated` is `false`,
/// only the earlier group matching `pinned_minecraft` (when the instance is already pinned to an
/// older Minecraft version) is offered so the player can always see it and switch back to Current.
pub fn visible_earlier_for_instance<'a>(
    groups: &'a Groups,
    show_outdated: bool,
    pinned_minecraft: Option<&str>,
) -> Vec<&'a Group> {
    if show_outdated {
        groups.earlier.iter().collect()
    } else {
        groups
            .earlier
            .iter()
            .filter(|g| pinned_minecraft.is_some_and(|mc| g.minecraft == mc))
            .collect()
    }
}

/// The Minecraft version an installed build plays, from its own `research-lock.json`; None when it has
/// none or names no version.
pub fn installed_minecraft(dir: &Path) -> Option<String> {
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("research-lock.json")).ok()?)
            .ok()?;
    name(lock["minecraft"]["version"].as_str()?).map(str::to_owned)
}

/// Fills in the Minecraft version of the listed builds the list names none for but that are installed
/// here (`version_dir`: where a tag is installed), from the build's own files. A list published before
/// the field still groups what is on this computer.
pub fn fill_from_installed(
    releases: &mut [Release],
    installed: &[String],
    version_dir: impl Fn(&str) -> std::path::PathBuf,
) {
    for release in releases.iter_mut().filter(|r| r.minecraft.is_none()) {
        if installed.contains(&release.tag) {
            release.minecraft = installed_minecraft(&version_dir(&release.tag));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(tag: &str, minecraft: Option<&str>, current: bool) -> Release {
        Release {
            tag: tag.into(),
            name: String::new(),
            body: String::new(),
            date: String::new(),
            time: String::new(),
            asset: Some(("https://dl.example/x".into(), 1)),
            prerelease: !current,
            nightly: Some("nightly".into()),
            minecraft: minecraft.map(str::to_owned),
        }
    }

    #[test]
    fn a_list_that_names_no_version_keeps_the_page_as_it_was() {
        let list = [build("nightly-2026-12-13-7ec3f5b", None, true)];
        assert_eq!(groups(&list), None);
        assert_eq!(groups(&[]), None);
    }

    #[test]
    fn missing_or_invalid_minecraft_on_current_nightly_falls_back_to_flat_list() {
        let missing = [
            build("nightly-2027-01-03-ccccccc", None, true),
            build("nightly-2026-12-13-aaaaaaa", Some("26.3"), false),
        ];
        assert_eq!(groups(&missing), None);

        let invalid = [
            build("nightly-2027-01-03-ccccccc", Some("<bad>"), true),
            build("nightly-2026-12-13-aaaaaaa", Some("26.3"), false),
        ];
        assert_eq!(groups(&invalid), None);
    }

    #[test]
    fn the_current_version_lists_every_build_and_earlier_ones_follow_newest_first() {
        let list = [
            build("nightly-2027-01-03-ccccccc", Some("26.4"), true),
            build("nightly-2027-01-02-bbbbbbb", Some("26.4"), false),
            build("nightly-2026-12-30-aaaaaaa", Some("26.3"), false),
            build("nightly-2026-12-06-11cd443", None, false),
            build("nightly-2026-09-01-0000000", Some("26.2"), false),
        ];
        assert_eq!(
            groups(&list),
            Some(Groups {
                current: Group {
                    minecraft: "26.4".into(),
                    builds: vec![0, 1],
                },
                earlier: vec![
                    Group {
                        minecraft: "26.3".into(),
                        builds: vec![2],
                    },
                    Group {
                        minecraft: "26.2".into(),
                        builds: vec![4],
                    },
                ],
                unknown: vec![3],
            })
        );
    }

    #[test]
    fn the_current_version_is_the_current_nightlys_even_when_an_older_version_lists_first() {
        // A later build of an earlier version (a backport) may sort above the current Nightly.
        let list = [
            build("nightly-2027-02-02-ddddddd", Some("26.3"), false),
            build("nightly-2027-02-01-ccccccc", Some("26.4"), true),
        ];
        let groups = groups(&list).expect("both name a version");
        assert_eq!(groups.current.minecraft, "26.4");
        assert_eq!(groups.earlier[0].minecraft, "26.3");
    }

    #[test]
    fn only_names_that_read_as_a_version_count() {
        for good in ["26.4", "1.21.4", "26.4-rc1", "26w14a", " 26.3 "] {
            assert!(name(good).is_some(), "{good}");
        }
        for bad in ["", "26.4 <b>", "26.4\nnext", "üñí", &"9".repeat(40)] {
            assert_eq!(name(bad), None, "{bad:?}");
        }
        let list = [build("nightly-2026-12-13-7ec3f5b", Some("<script>"), true)];
        assert_eq!(groups(&list), None);
    }

    #[test]
    fn installed_builds_name_their_version_from_their_own_files() {
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join("nightly-2026-12-06-11cd443");
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(
            installed.join("research-lock.json"),
            r#"{"minecraft": {"version": "26.3", "manifest_sha1": "x"}}"#,
        )
        .unwrap();
        let mut list = vec![
            build("nightly-2026-12-13-7ec3f5b", Some("26.4"), true),
            build("nightly-2026-12-06-11cd443", None, false),
            build("nightly-2026-12-03-8c40222", None, false),
        ];
        let tags = vec![
            "nightly-2026-12-06-11cd443".to_owned(),
            "nightly-2026-12-03-8c40222".to_owned(),
        ];
        fill_from_installed(&mut list, &tags, |tag| dir.path().join(tag));
        assert_eq!(list[1].minecraft.as_deref(), Some("26.3"));
        // Installed, but with no lock file: still not known.
        assert_eq!(list[2].minecraft, None);
        assert_eq!(list[0].minecraft.as_deref(), Some("26.4"));
    }

    #[test]
    fn outdated_minecraft_identifies_only_earlier_minecraft_versions() {
        let list = [
            build("nightly-2027-01-03-ccccccc", Some("26.4"), true),
            build("nightly-2027-01-02-bbbbbbb", Some("26.4"), false),
            build("nightly-2026-12-13-aaaaaaa", Some("26.3"), false),
            build("nightly-2026-12-06-9999999", Some("26.3"), false),
            build("nightly-2026-11-22-8888888", Some("26.2"), false),
            build("nightly-2026-11-01-7777777", None, false),
        ];
        assert_eq!(
            outdated_minecraft(&list, "nightly-2027-01-03-ccccccc"),
            None
        );
        assert_eq!(
            outdated_minecraft(&list, "nightly-2027-01-02-bbbbbbb"),
            None
        );
        assert!(!is_outdated_minecraft(&list, "nightly-2027-01-02-bbbbbbb"));
        assert_eq!(
            outdated_minecraft(&list, "nightly-2026-12-13-aaaaaaa"),
            Some("26.3")
        );
        assert_eq!(
            outdated_minecraft(&list, "nightly-2026-12-06-9999999"),
            Some("26.3")
        );
        assert!(is_outdated_minecraft(&list, "nightly-2026-12-06-9999999"));
        assert_eq!(
            outdated_minecraft(&list, "nightly-2026-11-22-8888888"),
            Some("26.2")
        );
        assert_eq!(
            outdated_minecraft(&list, "nightly-2026-11-01-7777777"),
            None
        );
        assert_eq!(outdated_minecraft(&list, "missing"), None);
    }

    #[test]
    fn filter_for_versions_hides_uninstalled_outdated_versions_by_default_and_shows_all_when_opted_in(
    ) {
        let list = [
            build("nightly-2027-01-03-ccccccc", Some("26.4"), true),
            build("nightly-2027-01-02-bbbbbbb", Some("26.4"), false),
            build("nightly-2026-12-13-aaaaaaa", Some("26.3"), false),
            build("nightly-2026-12-06-9999999", Some("26.3"), false),
            build("nightly-2026-11-22-8888888", Some("26.2"), false),
            build("nightly-2026-11-01-7777777", None, false),
        ];
        let base = groups(&list).unwrap();

        // Off with nothing older or untagged installed: only current remains, and hidden = true.
        let (filtered, hidden) = filter_for_versions(base.clone(), false, |_| false);
        assert!(hidden);
        assert_eq!(filtered.current.minecraft, "26.4");
        assert_eq!(filtered.current.builds, vec![0, 1]);
        assert!(filtered.earlier.is_empty());
        assert!(filtered.unknown.is_empty());

        // Off with one older 26.3 build and one untagged build installed: keeps those installed
        // builds only; hides 26.2 and the uninstalled 26.3 build.
        let (filtered, hidden) = filter_for_versions(base.clone(), false, |i| i == 3 || i == 5);
        assert!(hidden);
        assert_eq!(filtered.current.builds, vec![0, 1]);
        assert_eq!(
            filtered.earlier,
            vec![Group {
                minecraft: "26.3".into(),
                builds: vec![3],
            }]
        );
        assert_eq!(filtered.unknown, vec![5]);

        // Opted in: keeps every earlier group, untagged builds, and all builds; hidden = false.
        let (shown, hidden) = filter_for_versions(base, true, |_| false);
        assert!(!hidden);
        assert_eq!(shown.current.builds, vec![0, 1]);
        assert_eq!(
            shown.earlier,
            vec![
                Group {
                    minecraft: "26.3".into(),
                    builds: vec![2, 3],
                },
                Group {
                    minecraft: "26.2".into(),
                    builds: vec![4],
                },
            ]
        );
        assert_eq!(shown.unknown, vec![5]);
    }

    #[test]
    fn filter_for_versions_sets_hidden_when_only_untagged_builds_are_hidden() {
        let list = [
            build("nightly-2027-01-03-ccccccc", Some("26.4"), true),
            build("nightly-2026-11-01-7777777", None, false),
        ];
        let base = groups(&list).unwrap();
        let (filtered, hidden) = filter_for_versions(base.clone(), false, |_| false);
        assert!(hidden);
        assert!(filtered.earlier.is_empty());
        assert!(filtered.unknown.is_empty());

        let (kept, hidden) = filter_for_versions(base, false, |i| i == 1);
        assert!(!hidden);
        assert_eq!(kept.unknown, vec![1]);
    }

    #[test]
    fn visible_earlier_for_instance_respects_opt_in_and_keeps_pinned_older_version() {
        let list = [
            build("nightly-2027-01-03-ccccccc", Some("26.4"), true),
            build("nightly-2026-12-13-aaaaaaa", Some("26.3"), false),
            build("nightly-2026-11-22-8888888", Some("26.2"), false),
        ];
        let grouped = groups(&list).unwrap();

        // Default off, instance on current: no earlier MC versions offered.
        assert!(visible_earlier_for_instance(&grouped, false, None).is_empty());

        // Default off, instance pinned to 26.3: keeps 26.3 visible, hides 26.2.
        let pinned = visible_earlier_for_instance(&grouped, false, Some("26.3"));
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].minecraft, "26.3");

        // Opted in: offers every earlier MC version.
        let all = visible_earlier_for_instance(&grouped, true, None);
        assert_eq!(
            all.iter().map(|g| g.minecraft.as_str()).collect::<Vec<_>>(),
            vec!["26.3", "26.2"]
        );
    }
}
