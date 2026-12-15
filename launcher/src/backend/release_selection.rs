//! Resolve a published release's channel or exact installed version.
use super::{Pinned, Release};
use horizon_release_sign::Channel;

/// Whether `tag` names a snapshot (`snapshot-<date>-<commit>`).
pub(super) fn is_snapshot(tag: &str) -> bool {
    Channel::of(tag) == Some(Channel::Snapshot)
}

/// The snapshot tagged `tag` (docs/release-flow.md "Snapshot"), or nothing for any other tag. No
/// list offers a snapshot, so a developer names it (`horizon-launcher install <tag>`); it installs
/// as its tag, which its SHA256SUMS.v2.sig must be signed for ([`by_name`]).
pub(super) fn snapshot(tag: &str) -> Result<Vec<Release>, String> {
    if !is_snapshot(tag) {
        return Ok(Vec::new());
    }
    if !horizon_release_sign::is_build(Channel::Snapshot, tag) {
        return Err(format!(
            "{tag} is not a snapshot's snapshot-<date>-<commit>."
        ));
    }
    let settings = super::Settings::load();
    let assets = super::game_assets_for(
        std::env::consts::OS,
        super::native_windows_architecture(),
        std::env::consts::ARCH,
        settings.game_architecture,
    );
    let asset = assets.map_or(super::ASSET, |(asset, _)| Some(asset));
    Ok(vec![Release {
        tag: tag.to_owned(),
        name: tag.to_owned(),
        body: String::new(),
        date: String::new(),
        time: String::new(),
        // Only its name counts: its bytes come from the bases, bound to the signature.
        asset: asset.map(|a| (a.to_owned(), 0)),
        prerelease: true,
        nightly: Some(tag.to_owned()),
        minecraft: None,
    }])
}

/// The snapshot `tag`'s archive `asset`, else `fallback` (the x64 build on Windows ARM64), fetched
/// by name from `bases`: its `SHA256SUMS` signed for exactly that version by `keys` (the current
/// release keys), each base's pair checked together, the file bounded by
/// [`crate::dist::MAX_BY_NAME`]. No record.
pub(super) fn by_name(
    bases: &[String],
    keys: &[horizon_release_sign::PublicKey],
    tag: &str,
    (asset, fallback): (&str, Option<&str>),
) -> Result<Pinned, String> {
    use horizon_release_sign::{SIGNATURE_V2, SUMS};
    let (name, sha256) = crate::dist::small_set_from(
        bases,
        tag,
        &[SUMS, SIGNATURE_V2],
        crate::dist::MAX_SUMS,
        |f| {
            let signature = f[1].as_deref().map(String::from_utf8_lossy);
            let digest = |name: &str| {
                let (sums, signature) = (f[0].as_deref(), signature.as_deref());
                horizon_release_sign::build_digest(
                    Channel::Snapshot,
                    tag,
                    name,
                    sums,
                    signature,
                    keys,
                )
                .map(|sha256| (name.to_owned(), sha256))
            };
            digest(asset).or_else(|why| fallback.map_or(Err(why), digest))
        },
    )?
    .ok_or_else(|| format!("{tag} has no {SUMS} on Horizon's download hosts."))?;
    Ok(Pinned {
        bases: bases.to_vec(),
        tag: tag.to_owned(),
        name,
        sha256,
        size: None,
    })
}

pub(super) fn by_tag<'a>(releases: &'a [Release], tag: &str) -> Option<&'a Release> {
    // `nightly` names the newest Nightly the list offers that this computer can install.
    if tag == horizon_release_sign::NIGHTLY {
        return releases
            .iter()
            .find(|r| r.asset.is_some() && Channel::of(&r.tag) == Some(Channel::Nightly));
    }
    releases
        .iter()
        .find(|release| release.tag == tag || release.nightly.as_deref() == Some(tag))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::game_releases_with;

    const VERSION: &str = "nightly-2026-11-10-9f13812";

    fn published() -> Vec<Release> {
        game_releases_with(
            &crate::backend::tests::listed(&serde_json::json!([{
                "tag_name": VERSION,
                "name": "Nightly 2026-11-10 · 9f13812",
                "assets": [{"name": "horizon-linux-x86_64.tar.gz", "size": 123}]
            }])),
            Some("horizon-linux-x86_64.tar.gz"),
            None,
        )
    }

    #[test]
    fn a_listed_nightly_is_found_by_its_version() {
        let releases = published();
        let release = by_tag(&releases, VERSION).unwrap();
        assert_eq!(release.tag, VERSION);
        assert_eq!(release.nightly.as_deref(), Some(VERSION));
        assert_eq!(
            release.asset,
            Some((
                format!("https://dl.example/{VERSION}/horizon-linux-x86_64.tar.gz"),
                123
            ))
        );
    }

    #[test]
    fn only_a_well_formed_snapshot_tag_is_looked_up_by_name() {
        const SNAPSHOT: &str = "snapshot-2026-11-13-bbbbbbb";
        let found = snapshot(SNAPSHOT).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].tag, SNAPSHOT);
        assert_eq!(found[0].nightly.as_deref(), Some(SNAPSHOT));
        assert!(found[0].prerelease);
        assert_eq!(snapshot("nightly").unwrap().len(), 0);
        assert_eq!(snapshot("v0.2.81").unwrap().len(), 0);
        assert!(snapshot("snapshot-../../x").is_err());
    }

    #[test]
    fn nightly_names_the_newest_installable_listed_nightly() {
        let asset = "horizon-linux-x86_64.tar.gz";
        let tag = |tag: &str, assets| serde_json::json!({"tag_name": tag, "assets": assets});
        let releases = game_releases_with(
            &crate::backend::tests::listed(&serde_json::json!([
                tag(
                    "nightly-2026-11-09-1111111",
                    serde_json::json!([{"name": asset, "size": 1}])
                ),
                tag(VERSION, serde_json::json!([{"name": asset, "size": 1}])),
                tag("nightly-2026-11-11-2222222", serde_json::json!([])),
            ])),
            Some(asset),
            None,
        );
        let newest = by_tag(&releases, "nightly").unwrap();
        assert_eq!(newest.nightly.as_deref(), Some(VERSION));
    }

    #[test]
    fn an_unknown_tag_never_falls_back_to_an_available_build() {
        let releases = published();
        assert!(by_tag(&releases, "nightly-2026-11-09").is_none());
        assert!(by_tag(&releases, "nightly-2026-11-10-deadbee").is_none());
        assert!(by_tag(&[], "nightly").is_none());
    }
}
