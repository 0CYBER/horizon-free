//! Last resort for old pins whose source archive has rotated out of the signed
//! list. Never put individual files in the tree used to build the game.
use super::*;
use horizon_platform::mod_build::api_gen::functions::ModuleFile;
use std::time::Duration;

const FILE: usize = 2 << 20;
const TOTAL: usize = 8 << 20;
const REQUESTS: usize = 16;

#[derive(Default)]
pub(super) struct Historical {
    downloaded: usize,
    requests: usize,
    offline: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Transport;

pub(super) fn get(url: &str) -> Result<ureq::Response, Transport> {
    let builder = ureq::AgentBuilder::new()
        .https_only(true)
        .redirects(0)
        .timeout(Duration::from_secs(5));
    match crate::proxy::agent(builder, url).build().get(url).call() {
        Ok(response) | Err(ureq::Error::Status(_, response)) => Ok(response),
        Err(ureq::Error::Transport(_)) => Err(Transport),
    }
}

pub(super) fn plain(path: &str) -> bool {
    path.starts_with("crates/")
        && path.ends_with(".rs")
        && path.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}

impl Historical {
    pub(super) fn read(
        &mut self,
        cache: &Path,
        commit: &str,
        file: &ModuleFile,
        online: bool,
        stop: &dyn Fn() -> Result<(), String>,
        fetch: impl FnOnce(&str) -> Result<ureq::Response, Transport>,
    ) -> Result<Option<Vec<u8>>, Transport> {
        if stop().is_err()
            || !native::is_revision(commit)
            || !plain(&file.path)
            || file.sha256.len() != 64
            || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(None);
        }
        let path = cache.join(&file.sha256);
        if let Ok(kept) = fs::File::open(&path) {
            let mut bytes = Vec::new();
            if kept.take((FILE + 1) as u64).read_to_end(&mut bytes).is_ok()
                && bytes.len() <= FILE
                && sha256(&bytes) == file.sha256
            {
                return Ok(Some(bytes));
            }
        }
        if !online || self.requests >= REQUESTS || self.downloaded >= TOTAL {
            return Ok(None);
        }
        // Once the host stops answering, leave the remaining uncached mods
        // for an explicit retry. Do not incur one timeout per mod.
        if self.offline {
            return Err(Transport);
        }
        self.requests += 1;
        let url = format!(
            "{}{commit}/{}",
            horizon_addresses::GITHUB_RAW_REPO_PREFIX,
            file.path
        );
        let result = fetch(&url).and_then(|response| self.receive(response, stop));
        if result.is_err() {
            self.offline = true;
        }
        let Some(bytes) = result? else {
            return Ok(None);
        };
        if stop().is_err() || sha256(&bytes) != file.sha256 {
            return Ok(None);
        }
        // A full cache must not invalidate an otherwise verified comparison.
        let _ = write_whole(&path, &bytes);
        Ok(Some(bytes))
    }

    fn receive(
        &mut self,
        response: ureq::Response,
        stop: &dyn Fn() -> Result<(), String>,
    ) -> Result<Option<Vec<u8>>, Transport> {
        match response.status() {
            200 => {}
            404 | 410 => return Ok(None),
            _ => return Err(Transport),
        }
        let mut reader = response.into_reader();
        let mut bytes = Vec::new();
        let mut buf = [0; 16384];
        while stop().is_ok() {
            let max = buf
                .len()
                .min(TOTAL - self.downloaded)
                .min(FILE + 1 - bytes.len());
            if max == 0 {
                return Ok(None);
            }
            let count = reader.read(&mut buf[..max]).map_err(|_| Transport)?;
            if count == 0 {
                return Ok(Some(bytes));
            }
            self.downloaded += count;
            bytes.extend_from_slice(&buf[..count]);
        }
        Ok(None)
    }
}
