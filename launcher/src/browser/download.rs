//! Downloads that reach the game folder only when their checksum matches the source's.
use super::{plain_name, FileRef};
use crate::download_retry::Failure;
use crate::i18n::trf;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Hosts a file may come from: Modrinth's and CurseForge's file servers, and the release assets
/// of Horizon's registry (and, see [`github_release_asset`], of the repository a registry entry
/// names), besides the bases of Horizon's signed registry list for a registry file ([`fetch_from`]).
const HOSTS: [&str; 4] = [
    "https://cdn.modrinth.com/",
    "https://edge.forgecdn.net/",
    "https://mediafilez.forgecdn.net/",
    horizon_platform::mod_package::index::FILE_HOST,
];
/// `https://github.com/<owner>/<repo>/releases/download/<tag>/<name>`: a release asset of a mod's
/// own repository, which the registry's index lists once its release passed the registry's checks
/// (docs/modding/src/reference/registry-index.md). Only the address is vouched for here; the index's SHA-256 is what
/// pins the bytes, and [`save`] refuses any other.
pub fn github_release_asset(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://github.com/") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    let plain = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+' | b'%'))
    };
    matches!(parts[..], [owner, repo, "releases", "download", tag, name]
        if [owner, repo, tag, name].iter().all(|p| plain(p)))
}

/// Bigger than any pack these sources serve (Modrinth caps uploads at 500 MiB). A `.mrpack`'s
/// listed file that gives no size counts as this much against the import limit (`import`).
pub(crate) const MAX: u64 = 1 << 30;

/// The HTTP agent the sources share, reaching `url` through the player's proxy when one is set
/// (`proxy`). Modrinth asks for a user agent that names the project.
///
/// It is kept between downloads: a fresh agent starts a new connection pool, so one per file would
/// be a handshake per file, and a modpack brings hundreds.
pub(super) fn agent(url: &str) -> ureq::Agent {
    let spec = crate::proxy::spec_for(url);
    // Kept agents are reused by slot and proxy, so loopback http gets its own slot: an agent
    // built without `https_only` for a loopback fixture must never serve a remote address.
    let slot = if crate::proxy::loopback(url) {
        "browser-loopback"
    } else {
        "browser"
    };
    horizon_port_pack::net::keep(slot, spec.as_deref(), |proxy| {
        let builder = ureq::AgentBuilder::new()
            .user_agent(&format!(
                "{} horizon-launcher/{} (github.com/{})",
                crate::backend::REPO,
                crate::backend::VERSION,
                crate::backend::REPO
            ))
            .https_only(!crate::proxy::loopback(url))
            // As in `backend::agent`: a loopback agent does not follow redirects itself, so
            // an allowed loopback http initial cannot `302` on to a plain-http remote address
            // unchecked; `fetch_from` follows those hop by hop instead.
            .redirects(if crate::proxy::loopback(url) { 0 } else { 5 })
            .timeout_connect(std::time::Duration::from_secs(15))
            .timeout_read(std::time::Duration::from_secs(60));
        horizon_port_pack::net::configure_builder(builder, proxy).build()
    })
}

/// Why a file can't be downloaded at all, before any byte is read.
pub fn refuse(file: &FileRef) -> Option<String> {
    refuse_from(file, &|_| false)
}

/// [`refuse`], also allowing the URLs `listed` allows.
pub(super) fn refuse_from(file: &FileRef, listed: &dyn Fn(&str) -> bool) -> Option<String> {
    if !HOSTS.iter().any(|h| file.url.starts_with(h))
        && !listed(&file.url)
        && !github_release_asset(&file.url)
    {
        return Some(format!(
            "{} isn't on Modrinth's, CurseForge's or Horizon's file servers, or a GitHub release.",
            file.url
        ));
    }
    refuse_file(file)
}

/// [`refuse`] without the host: the name, the checksum and the size.
fn refuse_file(file: &FileRef) -> Option<String> {
    if plain_name(&file.name).is_none() {
        return Some(format!("{:?} isn't a plain file name.", file.name));
    }
    if file.checksum().is_none() {
        return Some("Its source gives no checksum, so it can't be checked.".into());
    }
    if file.size > MAX {
        return Some("It is larger than any pack should be.".into());
    }
    None
}

/// Hashes as they are written: the strongest one the file lists.
enum Hasher {
    Sha512(Sha512),
    Sha256(Sha256),
    Sha1(Sha1),
}

impl Hasher {
    fn for_file(file: &FileRef) -> Self {
        match file.checksum() {
            Some(("SHA-512", _)) => Hasher::Sha512(Sha512::new()),
            Some(("SHA-256", _)) => Hasher::Sha256(Sha256::new()),
            _ => Hasher::Sha1(Sha1::new()),
        }
    }
    fn update(&mut self, bytes: &[u8]) {
        match self {
            Hasher::Sha512(h) => h.update(bytes),
            Hasher::Sha256(h) => h.update(bytes),
            Hasher::Sha1(h) => h.update(bytes),
        }
    }
    fn hex(self) -> String {
        let bytes: Vec<u8> = match self {
            Hasher::Sha512(h) => h.finalize().to_vec(),
            Hasher::Sha256(h) => h.finalize().to_vec(),
            Hasher::Sha1(h) => h.finalize().to_vec(),
        };
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Copies `reader` into `<folder>/<name>`, `name` being the file's [`plain_name`], hashing on the
/// way, and keeps it only when the size and checksum match: until then it is a new
/// `.<name>.<random>.part` of its own ([`part_file`]), removed on any failure.
/// `progress` gets the fraction done.
pub fn save(
    file: &FileRef,
    reader: impl Read,
    folder: &Path,
    progress: &dyn Fn(f32),
) -> Result<PathBuf, String> {
    if let Some(why) = refuse(file) {
        return Err(why);
    }
    save_from_anywhere(file, reader, folder, progress).map_err(String::from)
}

/// [`save`] for a file that comes from no host: a local test registry's.
pub(super) fn save_from_anywhere(
    file: &FileRef,
    mut reader: impl Read,
    folder: &Path,
    progress: &dyn Fn(f32),
) -> Result<PathBuf, Failure> {
    if let Some(why) = refuse_file(file) {
        return Err(why.into());
    }
    let (algo, want) = file.checksum().expect("refuse checks for one");
    let name = plain_name(&file.name).expect("refuse checks it");
    fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let target = folder.join(&name);
    // Dropped (and so removed) on every early return below.
    let mut part = part_file(folder, &name).map_err(|e| format!("{}: {e}", folder.display()))?;
    let out = part.as_file_mut();
    let mut hasher = Hasher::for_file(file);
    let (mut done, mut buf) = (0u64, vec![0u8; 1 << 16]);
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| Failure::Interrupted(format!("Download interrupted: {e}")))?;
        if n == 0 {
            break;
        }
        done += n as u64;
        if done > MAX || (file.size > 0 && done > file.size) {
            return Err(Failure::Refused(
                "The download is larger than its source says.".to_string(),
            ));
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        progress(done as f32 / file.size.max(1) as f32);
    }
    if file.size > 0 && done != file.size {
        return Err(Failure::Interrupted(format!(
            "Got {done} bytes of {}.",
            file.size
        )));
    }
    let got = hasher.hex();
    if !got.eq_ignore_ascii_case(want) {
        return Err(Failure::Refused(format!(
            "The {algo} checksum doesn't match: the file isn't the one its source lists. \
             Nothing was installed."
        )));
    }
    out.sync_all().map_err(|e| e.to_string())?;
    part.persist(&target)
        .map_err(|e| format!("{}: {}", target.display(), e.error))?;
    Ok(target)
}

/// A new, empty file in `folder` that only this download writes to. A fixed name would be shared
/// by two downloads of the same name at once, and opened through a link someone left there: the
/// file renamed into place could then hold other bytes than the ones hashed. It is created
/// exclusively under a random name, and its permissions are what `File::create` gives.
fn part_file(folder: &Path, name: &str) -> std::io::Result<tempfile::NamedTempFile> {
    let prefix = format!(".{name}.");
    let mut builder = tempfile::Builder::new();
    builder.prefix(&prefix).suffix(".part");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // The umask then applies, as it does to `File::create` (tempfile's own default is 0600).
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(folder)
}

/// Downloads `file` into `folder`, checked as [`save`] does.
pub fn fetch(file: &FileRef, folder: &Path, progress: &dyn Fn(f32)) -> Result<PathBuf, String> {
    fetch_from(file, folder, &|_| false, progress).map_err(String::from)
}

/// [`fetch`], also from the URLs `listed` allows.
pub(crate) fn fetch_from(
    file: &FileRef,
    folder: &Path,
    listed: &dyn Fn(&str) -> bool,
    progress: &dyn Fn(f32),
) -> Result<PathBuf, Failure> {
    if let Some(why) = refuse_from(file, listed) {
        return Err(why.into());
    }
    // Followed hop by hop, each hop judged by `secure_url` before it is asked for (see
    // `agent`): a loopback http initial may redirect only to loopback http or https.
    let mut current = file.url.clone();
    let mut response = None;
    for _ in 0..=5 {
        if !crate::proxy::secure_url(&current) {
            return Err(trf("{url} must use HTTPS", &[("url", current.as_str())]).into());
        }
        let answer = agent(&current).get(&current).call().map_err(|e| match e {
            ureq::Error::Status(code, _) => {
                Failure::Http(code, format!("{current} answered {code}."))
            }
            ureq::Error::Transport(t) => Failure::Offline(format!("No connection: {t}")),
        })?;
        if (300..400).contains(&answer.status()) {
            let Some(location) = answer.header("Location").map(str::to_owned) else {
                return Err(format!("{current} answered {}.", answer.status()).into());
            };
            let Some(target) = crate::proxy::redirect_target(&current, &location) else {
                return Err(format!("{current} answered {}.", answer.status()).into());
            };
            current = target;
            continue;
        }
        response = Some(answer);
        break;
    }
    let Some(response) = response else {
        return Err(format!("{} redirected too many times.", file.url).into());
    };
    save_from_anywhere(file, response.into_reader(), folder, progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Even where a signed list allows an address, a plain-http one off the loopback is refused
    /// before any request: the checksum it is checked against travels the same clear channel.
    #[test]
    fn a_listed_plain_http_address_is_still_refused() {
        let file = FileRef {
            url: "http://cdn.example/mod.jar".into(),
            name: "mod.jar".into(),
            size: 3,
            sha512: None,
            sha256: None,
            sha1: Some("a94a8fe5ccb19ba61c4c0873d391e987982fbbd3".into()),
            primary: true,
        };
        let error = fetch_from(&file, Path::new("unused"), &|_| true, &|_| {}).unwrap_err();
        let message = String::from(error);
        assert!(message.contains("HTTPS"), "{message}");
    }

    #[test]
    fn a_missing_or_wrong_file_is_an_answer_and_an_outage_is_not() {
        let url = "https://cdn.example/mod.hmod";
        for (code, open) in [
            (503, true),
            (429, true),
            (408, true),
            (404, false),
            (451, false),
        ] {
            let error = Failure::Http(code, format!("{url} answered {code}."));
            assert_eq!(error.unanswered(), open, "{code}");
        }
        assert!(Failure::Offline("No connection: timed out".into()).unanswered());
        assert!(Failure::Interrupted("Got 1 bytes of 20.".into()).unanswered());
        assert!(!Failure::Refused("The SHA-256 checksum doesn't match".into()).unanswered());
    }
}
