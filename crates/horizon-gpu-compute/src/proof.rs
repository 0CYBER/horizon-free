//! A comparison can finish after the batch worker has shut down.
use crate::Error;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering::Relaxed},
};

const TRIES: u32 = 3;

/// The persisted verdict for one program, device and driver.
#[derive(Clone, Debug)]
pub struct ProgramProof {
    folder: PathBuf,
    mark: String,
}

impl ProgramProof {
    pub fn new(folder: &Path, device: u64, program: u64) -> Self {
        Self {
            folder: folder.to_owned(),
            mark: format!("{device:016x}-{program:016x}"),
        }
    }

    /// Whether program `program` has given the CPU's results on this device and driver. If not, this start
    /// counts as a try, and too many of those without [`Self::prove`] are an error.
    pub fn start(&self) -> Result<bool, Error> {
        let mark = &self.mark;
        if self.folder.join(format!("{mark}.refused")).exists() {
            return Err("it gave a wrong result on this driver before".into());
        }
        let said = fs::read_to_string(self.folder.join(mark)).unwrap_or_default();
        if said == "proven" {
            return Ok(true);
        }
        let tries = said.parse::<u32>().unwrap_or(0);
        if tries >= TRIES {
            return Err("it failed or crashed on this driver before".into());
        }
        if !write(&self.folder, mark, (tries + 1).to_string().as_bytes()) {
            return Err("its tries can't be counted: the folder can't be written".into());
        }
        Ok(false)
    }
    pub fn prove(&self) {
        write(&self.folder, &self.mark, b"proven");
    }
    /// The program gave something else than the CPU: it is never used again with this driver.
    pub fn refuse(&self) {
        // A different kit can still finish a proof or drop its pending attempt.
        // Neither operation owns this marker, even across processes.
        let mark = &self.mark;
        let _ = fs::create_dir_all(&self.folder);
        if let Err(why) = fs::File::create(self.folder.join(format!("{mark}.refused"))) {
            log::warn!("Horizon: cannot remember GPU refusal: {why}");
        }
        write(&self.folder, mark, TRIES.to_string().as_bytes());
    }
    /// A start that ended well, but too soon to prove anything, is no try. Those of others stay, and so
    /// does what another kit has proven since.
    pub fn forget(&self) {
        let said = fs::read_to_string(self.folder.join(&self.mark)).unwrap_or_default();
        if let Ok(tries) = said.parse::<u32>() {
            let others = tries.saturating_sub(1).to_string();
            write(&self.folder, &self.mark, others.as_bytes());
        }
    }
}

/// A whole file or none: two games, or two threads of one, may write at once.
pub(crate) fn write(folder: &Path, name: &str, data: &[u8]) -> bool {
    static WRITES: AtomicU32 = AtomicU32::new(0);
    let write = WRITES.fetch_add(1, Relaxed);
    let part = folder.join(format!("{name}.{}-{write}.part", std::process::id()));
    fs::create_dir_all(folder).is_ok()
        && fs::write(&part, data).is_ok()
        && fs::rename(&part, folder.join(name)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgetting_a_try_takes_back_only_that_one() {
        let folder = std::env::temp_dir().join(format!("horizon-proof-{}", std::process::id()));
        let open = |program| ProgramProof::new(&folder, 1, program);
        let crashed = open(1);
        for _ in 0..TRIES - 1 {
            assert!(!crashed.start().unwrap());
        }
        assert!(!crashed.start().unwrap());
        crashed.forget();
        assert!(!crashed.start().unwrap());
        assert!(crashed.start().is_err());

        let proven = open(2);
        assert!(!proven.start().unwrap());
        proven.prove();
        proven.forget();
        assert!(proven.start().unwrap());

        // A file where the folder should be.
        let file = folder.join("file");
        fs::write(&file, b"").unwrap();
        assert!(ProgramProof::new(&file, 1, 1).start().is_err());
        fs::remove_dir_all(&folder).unwrap();
    }
}
