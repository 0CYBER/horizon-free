//! Read-back screenshots waiting for the game's client hook, then PNG encoding.
use super::{Result, hdr_icc, hdr_screenshot_path};
use std::path::{Path, PathBuf};

/// CPU-side frame returned to the game before any screenshot file is written.
pub struct PendingScreenshot {
    pub path: PathBuf,
    /// F2 and world-icon requests finish asynchronously; control captures do not.
    pub background: bool,
    /// A mod's capture: each file is written to a temporary file and published only
    /// under a name no file has (`publish_new`), never replacing one.
    pub no_replace: bool,
    pub(super) image: mod_api::ScreenshotImage,
    pub(super) hdr: Option<HdrScreenshot>,
}

impl super::Renderer {
    /// A capture is queued for the next frame, being read back, or read back and not
    /// yet taken. All of it lives in this renderer, so a replaced renderer drops it.
    pub fn screenshot_in_flight(&self) -> bool {
        self.screenshot.is_some()
            || self.screenshot_result.is_some()
            || !self.screenshot_readbacks.is_empty()
    }

    /// Whether capture work in this renderer should hold a quitting exit.
    /// A readback in flight and a finished result complete without a drawn
    /// frame; a merely queued request is taken only by one, so it holds
    /// the exit only while this renderer can draw. A minimised (0x0)
    /// window suspends the renderer and no frame will ever take the
    /// request, so waiting for it would spin the exit forever.
    pub fn screenshot_blocks_exit(&self) -> bool {
        self.screenshot_result.is_some()
            || !self.screenshot_readbacks.is_empty()
            || queued_screenshot_blocks_exit(self.screenshot.is_some(), self.suspended)
    }

    /// Take a replaced renderer's capture work over whole: the queued
    /// request, the readback still running on its worker, and the finished
    /// result. The game calls this when a successful replacement (a pack
    /// reload, a settings rebuild) swaps renderers, so a capture accepted
    /// just before the swap still produces its file; on a failed
    /// replacement the old renderer keeps its work untouched.
    pub fn adopt_screenshot_work(&mut self, replaced: &mut super::Renderer) {
        self.screenshot = replaced.screenshot.take();
        self.screenshot_result = replaced.screenshot_result.take();
        self.screenshot_readbacks = std::mem::take(&mut replaced.screenshot_readbacks);
    }
}

/// A queued (not yet drawn) capture holds an exit only if a frame can
/// still take it: a suspended renderer draws nothing.
fn queued_screenshot_blocks_exit(queued: bool, suspended: bool) -> bool {
    queued && !suspended
}

pub(super) struct HdrScreenshot {
    pub size: [u32; 2],
    pub pixels: Vec<u8>,
}

/// Files successfully written for a requested screenshot.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedScreenshot {
    pub size: [u32; 2],
    pub hdr_path: Option<PathBuf>,
}

type SaveOutcome = (PathBuf, std::result::Result<SavedScreenshot, String>);

/// A screenshot being encoded after the owning-thread hook has returned.
pub struct ScreenshotSave {
    pub original: PathBuf,
    receiver: std::sync::mpsc::Receiver<SaveOutcome>,
}
impl ScreenshotSave {
    fn spawn(original: PathBuf, write: impl FnOnce() -> SaveOutcome + Send + 'static) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel();
        let completed = sender.clone();
        let spawned = std::thread::Builder::new()
            .name("Screenshot writer".into())
            .spawn(move || {
                let _ = completed.send(write());
            });
        if let Err(error) = spawned {
            let _ = sender.send((original.clone(), Err(error.to_string())));
        }
        Self { original, receiver }
    }

    /// Poll without waiting for the PNG encoder or disk.
    pub fn try_complete(&self) -> Option<SaveOutcome> {
        match self.receiver.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some((
                self.original.clone(),
                Err("screenshot writer stopped".into()),
            )),
        }
    }
}
impl PendingScreenshot {
    /// Encode the approved pixels on a worker. A mod-supplied destination is
    /// validated by the same write boundary as a synchronous save.
    pub fn save_background(mut self, destination: Option<(PathBuf, String)>) -> ScreenshotSave {
        ScreenshotSave::spawn(self.path.clone(), move || {
            let result = match destination {
                Some((root, name)) => self.save_in(&root, &name),
                None => self.save_with_details(),
            }
            .map_err(|e| e.to_string());
            (self.path, result)
        })
    }
}

impl PendingScreenshot {
    /// The frame the screenshot hook may read and change (`ScreenshotEvent.getImage`).
    pub fn image_mut(&mut self) -> &mut mod_api::ScreenshotImage {
        &mut self.image
    }

    /// `width * height * 4` RGBA8 bytes, or a refusal that writes no file.
    fn rgba(&self) -> Result<&mod_api::ScreenshotImage> {
        let image = &self.image;
        let bytes = (image.width as usize)
            .checked_mul(image.height as usize)
            .and_then(|pixels| pixels.checked_mul(4));
        if image.width == 0 || image.height == 0 || bytes != Some(image.rgba.len()) {
            return Err("screenshot image must be width by height RGBA8 pixels".into());
        }
        Ok(image)
    }

    /// Save an agent capture or world icon to its requested destination.
    pub fn save(&self) -> Result<[u32; 2]> {
        self.save_with_details().map(|saved| saved.size)
    }

    /// The bytes of its pixels before encoding: the RGBA frame and any HDR copy.
    pub fn raw_bytes(&self) -> u64 {
        let hdr = self.hdr.as_ref().map_or(0, |hdr| hdr.pixels.len());
        (self.image.rgba.len() + hdr) as u64
    }

    /// Save a capture and report the HDR sibling only when its write succeeds.
    pub fn save_with_details(&self) -> Result<SavedScreenshot> {
        let image = self.rgba()?;
        if self.no_replace {
            publish_new(&self.path, |temp| write_png(image, temp))?;
            let hdr_path = self.hdr.as_ref().and_then(|hdr| {
                let path = hdr_screenshot_path(&self.path);
                match publish_new(&path, |temp| hdr.save(temp)) {
                    Ok(()) => {
                        log::info!("Saved HDR screenshot to {}", path.display());
                        Some(path)
                    }
                    Err(e) => {
                        log::warn!("Horizon renderer: HDR screenshot {}: {e}", path.display());
                        None
                    }
                }
            });
            return Ok(SavedScreenshot {
                size: [image.width, image.height],
                hdr_path,
            });
        }
        // A plain capture may replace the file at its destination, but never through
        // a symbolic link planted there: refuse before writing either copy. (The
        // check and the write are not one operation; a destination in a directory
        // only the owner can write — the MCP screenshot's private directory — has
        // no race left to lose.)
        let mut skip_hdr = false;
        if self.hdr.is_some() {
            let hdr_path = hdr_screenshot_path(&self.path);
            if let Err(e) = refuse_symlink(&hdr_path) {
                // A detected symlink still refuses the whole capture. Any other
                // metadata failure skips only the HDR copy (as a failed HDR write
                // always has): the SDR sibling's name can fit a filesystem limit
                // the longer HDR name cannot, and that must not lose the capture.
                if std::fs::symlink_metadata(&hdr_path)
                    .is_ok_and(|meta| meta.file_type().is_symlink())
                {
                    return Err(e);
                }
                log::warn!(
                    "Horizon renderer: HDR screenshot {}: {e}",
                    hdr_path.display()
                );
                skip_hdr = true;
            }
        }
        refuse_symlink(&self.path)?;
        let mut hdr_path = None;
        if let Some(hdr) = &self.hdr
            && !skip_hdr
        {
            let path = hdr_screenshot_path(&self.path);
            match hdr.save(&path) {
                Ok(()) => {
                    log::info!("Saved HDR screenshot to {}", path.display());
                    hdr_path = Some(path);
                }
                Err(e) => {
                    log::warn!("Horizon renderer: HDR screenshot {}: {e}", path.display())
                }
            }
        }
        write_png(image, &self.path)?;
        Ok(SavedScreenshot {
            size: [image.width, image.height],
            hdr_path,
        })
    }

    /// Validate a mod's relative file name at the write boundary, then save
    /// both copies inside `root`. No destination may traverse a symbolic link.
    pub fn save_in(&mut self, root: &Path, file_name: &str) -> Result<SavedScreenshot> {
        let path = screenshot_destination(root, file_name)?;
        if self.hdr.is_some() {
            // A `Path` puts the sibling's name after the OS's separator; the name stays portable.
            let hdr_name = hdr_screenshot_path(Path::new(file_name));
            let hdr_name = hdr_name
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            screenshot_destination(root, &hdr_name)?;
        }
        self.rgba()?;
        let parent = path.parent().expect("destination has a parent");
        // A mod's capture creates at most one new folder, so a hook that renames every
        // capture into a fresh nested path makes no more folders than captures.
        if self.no_replace
            && !parent.is_dir()
            && !parent.parent().is_some_and(|grand| grand.is_dir())
        {
            return Err("a mod's screenshot may create at most one new folder".into());
        }
        std::fs::create_dir_all(parent)?;
        self.path = path;
        self.save_with_details()
    }
}

/// Refuse a destination that is a symbolic link, so a capture never writes through
/// one to whatever it points at. A missing destination is fine.
fn refuse_symlink(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("{} is a symbolic link", path.display()).into())
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// The RGBA8 frame as a PNG at `path`, replacing any file there.
fn write_png(image: &mod_api::ScreenshotImage, path: &Path) -> Result<()> {
    refuse_symlink(path)?;
    let mut encoder = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(path)?),
        image.width,
        image.height,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&image.rgba)?;
    // As the HDR copy's: dropping the writer would end the file and flush it but swallow
    // either's error, and a mod's capture would then publish a PNG that isn't whole.
    writer.finish()?;
    Ok(())
}

/// Write a file through `write` into a new temporary file beside `path`, then publish
/// it as `path` only if no file has that name. A hard link never replaces its target,
/// unlike a rename on Windows, so the publish is atomic and an existing file is kept.
/// The temporary file is removed in every case: nothing partial is left behind.
pub(super) fn publish_new(path: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = path.parent().ok_or("screenshot path has no folder")?;
    let temp = loop {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp = dir.join(format!(
            ".horizon-screenshot-{}-{n}.tmp",
            std::process::id()
        ));
        match std::fs::File::create_new(&temp) {
            Ok(_) => break temp,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    };
    let published = write(&temp).and_then(|()| match std::fs::hard_link(&temp, path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            log::warn!(
                "Horizon renderer: a mod's screenshot was not saved: {} already exists and was kept",
                path.display()
            );
            Err(format!("{} already exists", path.display()).into())
        }
        Err(e) => Err(e.into()),
    });
    if let Err(e) = std::fs::remove_file(&temp) {
        log::warn!(
            "Horizon renderer: couldn't remove the temporary screenshot {}: {e}",
            temp.display()
        );
    }
    published
}

/// A relative, portable path. Refuse Windows separators/prefixes on every OS,
/// not just on Windows, and inspect every component including the output file.
pub(super) fn screenshot_destination(root: &Path, file_name: &str) -> Result<PathBuf> {
    if file_name.is_empty()
        || file_name.contains(['\\', ':', '\0'])
        || file_name.split('/').any(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            part.is_empty()
                || part.ends_with(['.', ' '])
                || matches!(
                    stem.as_str(),
                    "CON"
                        | "PRN"
                        | "AUX"
                        | "NUL"
                        | "COM1"
                        | "COM2"
                        | "COM3"
                        | "COM4"
                        | "COM5"
                        | "COM6"
                        | "COM7"
                        | "COM8"
                        | "COM9"
                        | "LPT1"
                        | "LPT2"
                        | "LPT3"
                        | "LPT4"
                        | "LPT5"
                        | "LPT6"
                        | "LPT7"
                        | "LPT8"
                        | "LPT9"
                )
        })
    {
        return Err("screenshot file name must be a relative path inside screenshots".into());
    }
    let mut path = root.to_path_buf();
    for part in file_name.split('/') {
        path.push(part);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err("screenshot destination must not traverse a symbolic link".into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(root.join(file_name))
}

impl HdrScreenshot {
    /// HDR10 as a 16-bit PNG, retaining BT.2020/PQ, cLLI and the ICC profile.
    fn save(&self, path: &Path) -> Result<()> {
        refuse_symlink(path)?;
        let mut info = png::Info::with_size(self.size[0], self.size[1]);
        info.color_type = png::ColorType::Rgb;
        info.bit_depth = png::BitDepth::Sixteen;
        info.icc_profile = Some(hdr_icc::profile().into());
        let encoder =
            png::Encoder::with_info(std::io::BufWriter::new(std::fs::File::create(path)?), info)?;
        let mut writer = encoder.write_header()?;
        writer.write_chunk(png::chunk::cICP, &[9, 16, 0, 1])?;
        writer.write_chunk(
            png::chunk::cLLI,
            &hdr_icc::content_light_levels(&self.pixels),
        )?;
        writer.write_image_data(&self.pixels)?;
        // Dropping the writer would end the file and flush it, but swallow either's error: the
        // chat line then links an HDR copy that isn't whole.
        writer.finish()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(path: PathBuf, hdr: bool) -> PendingScreenshot {
        PendingScreenshot {
            path,
            background: true,
            no_replace: false,
            image: mod_api::ScreenshotImage::new(1, 1, vec![12, 34, 56, 255]),
            hdr: hdr.then(|| HdrScreenshot {
                size: [1, 1],
                pixels: vec![0, 0, 255, 255, 128, 0],
            }),
        }
    }

    #[test]
    fn background_encoding_does_not_wait_on_the_frame_thread() {
        let (entered, started) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let (queued, returned) = std::sync::mpsc::channel();
        let frame_thread = std::thread::spawn(move || {
            let owner = std::thread::current().id();
            let path = PathBuf::from("shot.png");
            let save = ScreenshotSave::spawn(path.clone(), move || {
                entered.send(std::thread::current().id()).unwrap();
                blocked.recv().unwrap();
                (
                    path,
                    Ok(SavedScreenshot {
                        size: [1, 1],
                        hdr_path: None,
                    }),
                )
            });
            assert!(queued.send((owner, save)).is_ok());
        });
        let (owner, save) = returned
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        frame_thread.join().unwrap();
        assert_ne!(
            started
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap(),
            owner
        );
        assert!(save.try_complete().is_none());
        release.send(()).unwrap();
        assert_eq!(
            save.receiver
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
                .1
                .map(|saved| saved.size),
            Ok([1, 1])
        );
    }

    #[test]
    fn background_save_keeps_hook_edits_and_renames_both_copies() {
        let root = tempfile::tempdir().unwrap();
        let mut pending = frame(root.path().join("unused.png"), true);
        pending.image_mut().rgba = vec![9, 8, 7, 255];
        let save = pending.save_background(Some((root.path().to_owned(), "changed.png".into())));
        let (path, result) = save
            .receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let saved = result.unwrap();
        assert_eq!(saved.size, [1, 1]);
        assert_eq!(path, root.path().join("changed.png"));
        assert_eq!(saved.hdr_path, Some(root.path().join("changed-hdr.png")));
        assert!(root.path().join("changed-hdr.png").exists());
        assert!(!root.path().join("unused.png").exists());
        let mut reader =
            png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()))
                .read_info()
                .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(&pixels[..info.buffer_size()], &[9, 8, 7, 255]);
    }

    #[test]
    fn pending_screenshot_writes_only_on_save_and_renames_both_copies() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("original.png");
        let mut pending = frame(original.clone(), true);
        assert!(!original.exists());
        assert_eq!(
            pending
                .save_in(root.path(), "album/changed.png")
                .unwrap()
                .size,
            [1, 1]
        );
        assert!(!original.exists());
        let file = std::fs::File::open(root.path().join("album/changed.png")).unwrap();
        let mut reader = png::Decoder::new(std::io::BufReader::new(file))
            .read_info()
            .unwrap();
        let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut bytes).unwrap();
        assert_eq!(&bytes[..info.buffer_size()], &[12, 34, 56, 255]);
        let file = std::fs::File::open(root.path().join("album/changed-hdr.png")).unwrap();
        let reader = png::Decoder::new(std::io::BufReader::new(file))
            .read_info()
            .unwrap();
        assert_eq!(reader.info().bit_depth, png::BitDepth::Sixteen);
        assert!(reader.info().icc_profile.is_some());
    }

    #[test]
    fn pending_screenshot_writes_pixels_a_mod_changed() {
        let root = tempfile::tempdir().unwrap();
        let mut pending = frame(root.path().join("unused.png"), false);
        pending.image_mut().rgba = vec![9, 8, 7, 255];
        let saved = pending.save_in(root.path(), "changed.png").unwrap();
        assert_eq!(saved.size, [1, 1]);
        assert_eq!(saved.hdr_path, None, "no HDR copy, none named");
        let file = std::fs::File::open(root.path().join("changed.png")).unwrap();
        let mut reader = png::Decoder::new(std::io::BufReader::new(file))
            .read_info()
            .unwrap();
        let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut bytes).unwrap();
        assert_eq!(&bytes[..info.buffer_size()], &[9, 8, 7, 255]);
    }

    #[test]
    fn pending_screenshot_refuses_a_short_image_without_writing() {
        let root = tempfile::tempdir().unwrap();
        let mut pending = frame(root.path().join("unused.png"), true);
        pending.image_mut().rgba.pop();
        assert!(pending.save_in(root.path(), "bad.png").is_err());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn pending_screenshot_refuses_zero_dimensions_without_touching_destinations() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("existing.png");
        let hdr_path = root.path().join("existing-hdr.png");
        std::fs::write(&path, b"original SDR").unwrap();
        std::fs::write(&hdr_path, b"original HDR").unwrap();
        for (width, height) in [(0, 1), (1, 0), (0, 0)] {
            let mut pending = frame(path.clone(), true);
            *pending.image_mut() = mod_api::ScreenshotImage::new(width, height, Vec::new());
            assert!(pending.save_in(root.path(), "existing.png").is_err());
            assert_eq!(std::fs::read(&path).unwrap(), b"original SDR");
            assert_eq!(std::fs::read(&hdr_path).unwrap(), b"original HDR");
            assert!(pending.save_in(root.path(), "new/invalid.png").is_err());
            assert!(!root.path().join("new").exists());
        }
    }

    #[test]
    fn a_mods_capture_never_replaces_a_file_and_leaves_no_temporary_one() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("existing.png");
        let hdr_path = root.path().join("existing-hdr.png");
        std::fs::write(&path, b"original SDR").unwrap();
        std::fs::write(&hdr_path, b"original HDR").unwrap();
        let mut pending = frame(root.path().join("unused.png"), true);
        pending.no_replace = true;
        assert!(pending.save_in(root.path(), "existing.png").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"original SDR");
        assert_eq!(std::fs::read(&hdr_path).unwrap(), b"original HDR");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 2);
        // A free name is published whole, with its HDR copy.
        let saved = pending.save_in(root.path(), "fresh.png").unwrap();
        assert_eq!(saved.hdr_path, Some(root.path().join("fresh-hdr.png")));
        let file = std::fs::File::open(root.path().join("fresh.png")).unwrap();
        let mut reader = png::Decoder::new(std::io::BufReader::new(file))
            .read_info()
            .unwrap();
        let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut bytes).unwrap();
        assert_eq!(&bytes[..info.buffer_size()], &[12, 34, 56, 255]);
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 4);
    }

    #[test]
    fn a_mods_capture_creates_at_most_one_new_folder() {
        let root = tempfile::tempdir().unwrap();
        let mut pending = frame(root.path().join("unused.png"), false);
        pending.no_replace = true;
        assert!(pending.save_in(root.path(), "a/b/shot.png").is_err());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        pending.save_in(root.path(), "a/shot.png").unwrap();
        pending.save_in(root.path(), "a/b/shot.png").unwrap();
        assert!(root.path().join("a/b/shot.png").is_file());
    }

    #[test]
    fn a_failed_write_publishes_nothing_and_removes_its_temporary_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("shot.png");
        let failed = publish_new(&path, |temp| {
            std::fs::write(temp, b"half a PNG")?;
            Err("the disk is full".into())
        });
        assert!(failed.is_err());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn pending_screenshot_noop_saves_the_requested_name() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("normal.png");
        let pending = frame(path.clone(), false);
        assert_eq!(pending.save().unwrap(), [1, 1]);
        assert!(path.exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn pending_screenshot_refuses_paths_outside_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let mut pending = frame(root.path().join("unused.png"), true);
        for name in [
            "",
            "/absolute.png",
            "../escape.png",
            "a/../escape.png",
            "./dot.png",
            "a//b.png",
            "a/",
            "C:drive.png",
            "a\\escape.png",
            "nul\0.png",
            ".. /escape.png",
            "album./image.png",
            "NUL.png",
            "com1.png",
            "LPT9/log.png",
        ] {
            assert!(pending.save_in(root.path(), name).is_err(), "{name:?}");
        }
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn pending_screenshot_refuses_symlinks_including_the_hdr_sibling() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), root.path().join("album")).unwrap();
        symlink(outside.path().join("sdr.png"), root.path().join("sdr.png")).unwrap();
        symlink(
            outside.path().join("hdr.png"),
            root.path().join("image-hdr.png"),
        )
        .unwrap();
        let mut pending = frame(root.path().join("unused.png"), true);
        for name in ["album/escape.png", "sdr.png", "image.png"] {
            assert!(pending.save_in(root.path(), name).is_err());
        }
        assert!(!root.path().join("image.png").exists());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_plain_capture_refuses_symlink_destinations_without_touching_their_targets() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("victim.png");
        let victim_hdr = outside.path().join("victim-hdr.png");
        std::fs::write(&victim, b"victim").unwrap();
        std::fs::write(&victim_hdr, b"victim HDR").unwrap();
        symlink(&victim, root.path().join("sdr.png")).unwrap();
        symlink(&victim_hdr, root.path().join("image-hdr.png")).unwrap();
        // The SDR destination is a symlink: nothing is written, not even the HDR copy.
        let pending = frame(root.path().join("sdr.png"), true);
        assert!(pending.save().is_err());
        assert!(!root.path().join("sdr-hdr.png").exists());
        // The HDR destination alone being a symlink also refuses the whole capture.
        let pending = frame(root.path().join("image.png"), true);
        assert!(pending.save().is_err());
        assert!(!root.path().join("image.png").exists());
        assert_eq!(std::fs::read(&victim).unwrap(), b"victim");
        assert_eq!(std::fs::read(&victim_hdr).unwrap(), b"victim HDR");
    }

    #[cfg(unix)]
    #[test]
    fn a_plain_capture_survives_an_unnameable_hdr_sibling() {
        // The SDR basename fits a 255-byte component limit (252 bytes with
        // `.png`); its HDR sibling does not (256). On filesystems with a
        // longer limit the HDR copy is simply written too. Either way the
        // SDR capture lands: only a detected HDR symlink refuses it whole.
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(format!("{}.png", "a".repeat(248)));
        let pending = frame(path.clone(), true);
        pending.save().unwrap();
        assert!(path.is_file());
    }

    #[test]
    fn a_queued_capture_blocks_exit_only_while_the_renderer_can_draw() {
        // Queued and drawable: a drawn frame will take it, so the exit waits.
        assert!(queued_screenshot_blocks_exit(true, false));
        // Queued on a suspended (minimised, 0x0) renderer: no frame ever
        // takes it, so waiting would hang the exit.
        assert!(!queued_screenshot_blocks_exit(true, true));
        assert!(!queued_screenshot_blocks_exit(false, false));
        assert!(!queued_screenshot_blocks_exit(false, true));
    }
}
