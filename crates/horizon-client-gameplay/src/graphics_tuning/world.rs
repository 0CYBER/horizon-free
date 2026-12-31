//! The benchmark world: generated once, then copied into each trial's scratch folder.
use horizon_client::benchmark::{WORLD, WorldGeneration, view_chunks};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::{read_json, write_json};
use horizon_bench::autotune::Mode;

/// Quick generates this far; the trials it runs reach no farther unless the world is extended.
pub(super) const QUICK_RADIUS: u32 = 32;
pub(super) const FULL_RADIUS: u32 = 64;
/// Quick extends the world to [`FULL_RADIUS`] when the generation rate it saw projects the
/// extra chunks to take no longer than this.
pub(super) const EXTEND_LIMIT_SECONDS: f64 = 60.0;
const FORMAT: u32 = 1;

/// Where the trials look, in blocks: the flights and fixtures sit inside this box. A trial's
/// view reaches its render distance beyond it.
const SPOTS_X: [i32; 2] = [-1112, -1086];
const SPOTS_Z: [i32; 2] = [-564, -356];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Meta {
    format: u32,
    build: String,
    /// The render distance the world was generated out to.
    radius: u32,
    chunks_per_second: Option<f64>,
}

impl Meta {
    /// Whether the generation rate it was made at projects the rest of the way to
    /// [`FULL_RADIUS`] within [`EXTEND_LIMIT_SECONDS`].
    fn extension_fits(&self) -> bool {
        let more =
            view_chunks(u64::from(FULL_RADIUS)).saturating_sub(view_chunks(u64::from(self.radius)));
        self.radius < FULL_RADIUS
            && self
                .chunks_per_second
                .is_some_and(|rate| rate > 0.0 && more as f64 / rate <= EXTEND_LIMIT_SECONDS)
    }
}

pub(super) struct Cache {
    dir: PathBuf,
    build: String,
}

impl Cache {
    pub(super) fn new(state: &Path, build: &str) -> Self {
        Self {
            dir: state.join("world"),
            build: build.to_owned(),
        }
    }

    fn world(&self) -> PathBuf {
        self.dir.join(WORLD)
    }

    fn meta_path(&self) -> PathBuf {
        self.dir.join("meta.json")
    }

    /// Only a world made by this build counts: worldgen can change between builds.
    fn meta(&self) -> Option<Meta> {
        let meta: Meta = read_json(&self.meta_path()).ok().flatten()?;
        (meta.format == FORMAT && meta.build == self.build && self.world().is_dir()).then_some(meta)
    }

    /// Makes sure a world exists that the mode can use and returns the render distance it reaches.
    /// `generate` fills the folder it is given (holding the previous world when extending) out
    /// to the radius and says what that cost. Thorough always goes to [`FULL_RADIUS`]; quick stops
    /// at [`QUICK_RADIUS`] unless the generation was fast enough to extend.
    pub(super) fn ensure(
        &self,
        mode: Mode,
        generate: &mut dyn FnMut(u32, &Path) -> io::Result<WorldGeneration>,
    ) -> io::Result<u32> {
        loop {
            let meta = self.meta();
            let have = meta.as_ref().map_or(0, |m| m.radius);
            let want = match (mode, &meta) {
                (Mode::Thorough, _) => FULL_RADIUS,
                (Mode::Quick, None) => QUICK_RADIUS,
                (Mode::Quick, Some(m)) if m.extension_fits() => FULL_RADIUS,
                (Mode::Quick, Some(_)) => have,
            };
            if have >= want {
                return Ok(have);
            }
            let staging = self.dir.join("staging");
            fs::create_dir_all(&self.dir)?;
            remove_dir(&staging)?;
            if meta.is_some() {
                copy_tree(&self.world(), &staging, &|_, _| true)?;
            }
            let generation = generate(want, &staging)?;
            let _ = fs::remove_file(self.meta_path());
            remove_dir(&self.world())?;
            fs::rename(&staging, self.world())?;
            write_json(
                &self.meta_path(),
                &Meta {
                    format: FORMAT,
                    build: self.build.clone(),
                    radius: generation.radius,
                    chunks_per_second: (generation.chunks > 0 && generation.seconds > 0.0)
                        .then_some(generation.chunks as f64 / generation.seconds),
                },
            )?;
        }
    }

    /// Copies the world to `dest` with the region files a trial at `render_distance` can reach.
    pub(super) fn copy_to(&self, dest: &Path, render_distance: u32) -> io::Result<()> {
        copy_tree(&self.world(), dest, &|x, z| reaches(x, z, render_distance))
    }
}

fn remove_dir(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Whether a region (32 by 32 chunks) holds chunks a trial loads: those within its render
/// distance (and a margin) of the places it flies, or of the world spawn.
fn reaches(region_x: i32, region_z: i32, render_distance: u32) -> bool {
    let margin = render_distance as i32 + 2;
    let spans = |lo: i32, hi: i32, region: i32| {
        (lo - margin) >> 5 <= region && region <= (hi + margin) >> 5
    };
    let chunk = |blocks: i32| blocks >> 4;
    let spots = spans(chunk(SPOTS_X[0]), chunk(SPOTS_X[1]), region_x)
        && spans(chunk(SPOTS_Z[0]), chunk(SPOTS_Z[1]), region_z);
    let spawn = spans(0, 0, region_x) && spans(0, 0, region_z);
    spots || spawn
}

/// `r.X.Z.mca`'s region, for the files the game keeps per region.
fn region_of(name: &str) -> Option<(i32, i32)> {
    let rest = name.strip_prefix("r.")?;
    let (coords, extension) = rest.rsplit_once('.')?;
    if !matches!(extension, "mca" | "mcr") {
        return None;
    }
    let (x, z) = coords.split_once('.')?;
    Some((x.parse().ok()?, z.parse().ok()?))
}

/// Copies a folder, leaving out the region files `keep` refuses.
fn copy_tree(src: &Path, dest: &Path, keep: &dyn Fn(i32, i32) -> bool) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let to = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &to, keep)?;
        } else if entry
            .file_name()
            .to_str()
            .and_then(region_of)
            .is_none_or(|(x, z)| keep(x, z))
        {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// Generates a fake world, taking `seconds` for the `chunks` it makes, recording each radius.
    fn generator<'a>(
        calls: &'a RefCell<Vec<u32>>,
        chunks: u64,
        seconds: f64,
    ) -> impl FnMut(u32, &Path) -> io::Result<WorldGeneration> + 'a {
        move |radius, staging| {
            calls.borrow_mut().push(radius);
            fs::create_dir_all(staging)?;
            fs::write(staging.join("level.dat"), radius.to_string())?;
            Ok(WorldGeneration {
                radius,
                chunks,
                seconds,
            })
        }
    }

    #[test]
    fn a_fast_machine_extends_quick_to_64_once_and_later_runs_reuse_it() {
        let root = dir();
        let (cache, calls) = (Cache::new(root.path(), "build"), RefCell::new(Vec::new()));
        // 2573 chunks in 10 s: 257 chunks a second, so the 7721 more take 30 s.
        let mut generate = generator(&calls, 2573, 10.0);
        assert_eq!(cache.ensure(Mode::Quick, &mut generate).unwrap(), 64);
        assert_eq!(cache.ensure(Mode::Quick, &mut generate).unwrap(), 64);
        assert_eq!(cache.ensure(Mode::Thorough, &mut generate).unwrap(), 64);
        assert_eq!(*calls.borrow(), [32, 64]);
        assert_eq!(
            fs::read_to_string(cache.world().join("level.dat")).unwrap(),
            "64"
        );
    }

    #[test]
    fn a_slow_machine_stays_at_32_for_quick_and_thorough_goes_on_to_64() {
        let root = dir();
        let (cache, calls) = (Cache::new(root.path(), "build"), RefCell::new(Vec::new()));
        // 2573 chunks in 100 s: the 7721 more would take 300 s.
        let mut generate = generator(&calls, 2573, 100.0);
        assert_eq!(cache.ensure(Mode::Quick, &mut generate).unwrap(), 32);
        assert_eq!(cache.ensure(Mode::Quick, &mut generate).unwrap(), 32);
        assert_eq!(*calls.borrow(), [32]);
        assert_eq!(cache.ensure(Mode::Thorough, &mut generate).unwrap(), 64);
        assert_eq!(*calls.borrow(), [32, 64]);
    }

    #[test]
    fn another_game_build_does_not_reuse_the_world() {
        let root = dir();
        let calls = RefCell::new(Vec::new());
        let mut generate = generator(&calls, 2573, 100.0);
        Cache::new(root.path(), "one")
            .ensure(Mode::Quick, &mut generate)
            .unwrap();
        Cache::new(root.path(), "two")
            .ensure(Mode::Quick, &mut generate)
            .unwrap();
        assert_eq!(*calls.borrow(), [32, 32]);
    }

    #[test]
    fn a_trial_copy_leaves_out_regions_its_view_never_reaches() {
        let root = dir();
        let cache = Cache::new(root.path(), "build");
        let world = cache.world();
        fs::create_dir_all(world.join("region")).unwrap();
        fs::write(world.join("level.dat"), "level").unwrap();
        // The flights are around chunk (-70, -36..-22): regions x -3, z -2 and -1. Spawn is region
        // 0,0 and its neighbours below and left. Anything else is out of reach at render distance 2.
        for name in [
            "r.-3.-2.mca",
            "r.-3.-1.mca",
            "r.0.0.mca",
            "r.-3.0.mca",
            "r.5.5.mca",
        ] {
            fs::write(world.join("region").join(name), name).unwrap();
        }
        let dest = root.path().join("copy");
        cache.copy_to(&dest, 2).unwrap();
        let mut names: Vec<_> = fs::read_dir(dest.join("region"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["r.-3.-1.mca", "r.-3.-2.mca", "r.0.0.mca"]);
        assert!(dest.join("level.dat").exists());
    }
}
