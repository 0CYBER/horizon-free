//! Validate release assets in GitHub order after the player consents.

use super::{checked, sha256, Packed, Resolved, MAX_ARCHIVE};
use std::io::{Cursor, Read, Write};
use std::path::Path;

/// Package and content checks can stop after reading a header. Drain each member of a
/// skipped archive so a late decompression or CRC error cannot be mistaken for a valid mod.
fn check_skipped(zip: &mut zip::ZipArchive<Cursor<&[u8]>>) -> Result<(), String> {
    // Bound expanded data even for entries outside the content tree.
    let mut remaining = horizon_platform::mod_package::content::MAX_TOTAL + MAX_ARCHIVE;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let size = entry.size();
        remaining = remaining
            .checked_sub(size)
            .ok_or_else(|| crate::i18n::tr("Expanded mod package is too large.").to_owned())?;
        let read = std::io::copy(&mut entry.take(size + 1), &mut std::io::sink())
            .map_err(|e| e.to_string())?;
        if read != size {
            return Err(crate::i18n::tr("Invalid expanded file size in mod package.").into());
        }
    }
    Ok(())
}

/// Select the first native release package matching the requested ID, if any.
pub(super) fn fetch_release(
    found: &Resolved,
    dir: &Path,
    only: Option<&str>,
    mut download: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<Packed, String> {
    for asset in &found.assets {
        let named = |error: String| {
            crate::i18n::trf(
                "{file}: {error}",
                &[("error", &error), ("file", &asset.name)],
            )
        };
        let bytes = download(&asset.url).map_err(named)?;
        if let Some(expected) = &asset.sha256 {
            if sha256(&bytes) != *expected {
                return Err(crate::i18n::trf(
                    "{file} does not match the checksum GitHub lists for it.",
                    &[("file", &asset.name)],
                ));
            }
        }
        // Only skip a package the shared reader accepts as non-native. A bad download,
        // checksum or package is an error, not permission to try a different asset or source.
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes.as_slice()))
            .map_err(|e| named(e.to_string()))?;
        let package =
            horizon_platform::mod_package::Package::read_zip(&mut archive).map_err(named)?;
        if !package.is_native() {
            check_skipped(&mut archive).map_err(named)?;
            let mut file = tempfile::NamedTempFile::new().map_err(|e| named(e.to_string()))?;
            file.write_all(&bytes).map_err(|e| named(e.to_string()))?;
            horizon_platform::mod_package::index::inspect(
                &horizon_platform::mod_package::index::Kind::Mod,
                file.path(),
            )
            .map_err(named)?;
            continue;
        }
        let mut packed = checked(&bytes, dir).map_err(named)?;
        if only.is_some_and(|id| packed.id != id) {
            continue;
        }
        packed.asset = Some(asset.name.clone());
        return Ok(packed);
    }
    if let Some(id) = only {
        return Err(crate::i18n::trf(
            "No native package for {id} in {source}.",
            &[("source", &found.label()), ("id", id)],
        ));
    }
    Err(crate::i18n::trf(
        "No native .hmod package in {source}. The GitHub importer only installs native mods.",
        &[("source", &found.label())],
    ))
}
