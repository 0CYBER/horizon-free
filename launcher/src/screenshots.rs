//! An instance's screenshots: the pictures F2 saves into `screenshots/` in its game folder
//! (vanilla's `Screenshot.grab`, named `<yyyy-MM-dd_HH.mm.ss>.png`).
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub path: PathBuf,
    /// Its file name, the id commands take.
    pub name: String,
    /// When the file was written.
    pub taken: SystemTime,
    pub size: u64,
}

/// The folder F2 saves into for the game folder `home`.
pub fn folder(home: &Path) -> PathBuf {
    home.join("screenshots")
}

/// The pictures in `home`'s screenshots folder, the newest first.
pub fn list(home: &Path) -> Vec<Shot> {
    let mut shots: Vec<Shot> = fs::read_dir(folder(home))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let picture = path
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| ["png", "jpg", "jpeg"].contains(&x.to_ascii_lowercase().as_str()));
            let meta = e.metadata().ok().filter(|m| m.is_file() && picture)?;
            Some(Shot {
                name: e.file_name().to_string_lossy().into_owned(),
                taken: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                size: meta.len(),
                path,
            })
        })
        .collect();
    // Same second: the game names the next ones `_2`, `_3`..., which sort after the first.
    shots.sort_by(|a, b| b.taken.cmp(&a.taken).then_with(|| b.name.cmp(&a.name)));
    shots
}

/// The screenshot a command names: its file name, with or without the extension.
pub fn find(home: &Path, query: &str) -> Result<Shot, String> {
    let shots = list(home);
    shots
        .iter()
        .find(|s| s.name == query)
        .or_else(|| {
            shots
                .iter()
                .find(|s| Path::new(&s.name).file_stem().is_some_and(|n| n == query))
        })
        .cloned()
        .ok_or_else(|| format!("No screenshot {query} in {}", folder(home).display()))
}

/// Moves the screenshot to the system's trash.
pub fn delete(shot: &Shot) -> Result<(), String> {
    crate::desktop_seams::to_trash(&shot.path)
        .map_err(|e| format!("Could not move {} to the trash: {e}", shot.name))
}

/// Encodes image file bytes (PNG, JPEG, …) as a Windows `CF_DIB` payload: a 40-byte
/// `BITMAPINFOHEADER` followed by bottom-up 24-bit BGR scanlines padded to 4-byte rows.
///
/// GPUI's Windows clipboard only writes custom registered formats (`"PNG"`, `"JFIF"`), not
/// `CF_DIB`, so Windows does not synthesize `CF_BITMAP` and Chromium/Electron apps, browsers
/// and native tools see no image on paste.
pub fn encode_dib(bytes: &[u8]) -> Option<Vec<u8>> {
    const HEADER_SIZE: u32 = 40;
    const BI_RGB: u32 = 0;

    let rgb = image::load_from_memory(bytes).ok()?.to_rgb8();
    let (width, height) = rgb.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let width_i32 = i32::try_from(width).ok()?;
    let height_i32 = i32::try_from(height).ok()?;
    let row_bytes = usize::try_from(width).ok()?.checked_mul(3)?;
    let row_stride = row_bytes.checked_add(3)? & !3;
    let image_size_usize = row_stride.checked_mul(usize::try_from(height).ok()?)?;
    let image_size = u32::try_from(image_size_usize).ok()?;
    let total_size = (HEADER_SIZE as usize).checked_add(image_size_usize)?;

    let mut dib = Vec::with_capacity(total_size);
    dib.extend_from_slice(&HEADER_SIZE.to_le_bytes());
    dib.extend_from_slice(&width_i32.to_le_bytes());
    dib.extend_from_slice(&height_i32.to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&24u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&BI_RGB.to_le_bytes()); // biCompression
    dib.extend_from_slice(&image_size.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let raw = rgb.as_raw();
    let padding = row_stride - row_bytes;
    for y in (0..height as usize).rev() {
        let row = &raw[y * row_bytes..(y + 1) * row_bytes];
        for &[r, g, b] in row.as_chunks::<3>().0 {
            dib.extend_from_slice(&[b, g, r]);
        }
        dib.resize(dib.len() + padding, 0);
    }
    Some(dib)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::time::Duration;

    #[test]
    fn lists_pictures_newest_first() {
        let home =
            std::env::temp_dir().join(format!("horizon-launcher-shots-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let dir = folder(&home);
        fs::create_dir_all(dir.join("not-a-picture.png")).unwrap();
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        for (name, age) in [
            ("2026-10-25_20.00.01.png", 60),
            ("2026-10-27_09.15.42.png", 0),
            ("2026-10-27_09.15.42_2.png", 0),
            ("notes.txt", 0),
            ("Edited.JPG", 30),
        ] {
            let path = dir.join(name);
            fs::write(&path, b"x").unwrap();
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(base - Duration::from_secs(age)).unwrap();
        }
        let names: Vec<_> = list(&home).into_iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            [
                "2026-10-27_09.15.42_2.png",
                "2026-10-27_09.15.42.png",
                "Edited.JPG",
                "2026-10-25_20.00.01.png"
            ]
        );
        assert_eq!(find(&home, "2026-10-25_20.00.01").unwrap().size, 1);
        assert_eq!(find(&home, "Edited.JPG").unwrap().name, "Edited.JPG");
        assert!(find(&home, "notes.txt").is_err());
        assert!(list(&home.join("none")).is_empty());
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn exact_filename_wins_over_newer_or_tied_stem_match() {
        let home = tempfile::tempdir().unwrap();
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let exact = "2026-10-25_20.00.01.png";
        let stem_match = "2026-10-25_20.00.01.png.jpg";
        let mut resolved = Vec::new();
        for (case, age, edited) in [
            ("same-timestamp", 0, "edited.png"),
            ("newer-edited-copy", 60, "edited.jpg"),
        ] {
            let home = home.path().join(case);
            let dir = folder(&home);
            fs::create_dir_all(&dir).unwrap();
            for (name, age) in [
                (exact, age),
                (stem_match, 0),
                ("edited.jpg", 0),
                ("edited.png", age),
                ("only.png.jpg", 0),
            ] {
                let path = dir.join(name);
                fs::write(&path, b"synthetic picture").unwrap();
                let file = fs::File::options().write(true).open(path).unwrap();
                file.set_modified(base - Duration::from_secs(age)).unwrap();
            }
            resolved.push(find(&home, exact).unwrap().name);
            assert_eq!(find(&home, "edited").unwrap().name, edited);
            assert_eq!(find(&home, "only.png").unwrap().name, "only.png.jpg");
            assert!(find(&home, "missing.png").is_err());
        }
        assert_eq!(resolved, [exact, exact]);
    }

    #[test]
    fn encode_dib_writes_padded_bottom_up_bgr_header_and_pixels() {
        // 3×2 image: 3 * 3 = 9 bytes/row -> padded to 12 bytes/row (3 bytes padding).
        let mut img = image::RgbImage::new(3, 2);
        img.put_pixel(0, 0, image::Rgb([10, 20, 30]));
        img.put_pixel(1, 0, image::Rgb([40, 50, 60]));
        img.put_pixel(2, 0, image::Rgb([70, 80, 90]));
        img.put_pixel(0, 1, image::Rgb([110, 120, 130]));
        img.put_pixel(1, 1, image::Rgb([140, 150, 160]));
        img.put_pixel(2, 1, image::Rgb([170, 180, 190]));

        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img.clone())
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        let dib = encode_dib(&png).expect("valid PNG encodes to CF_DIB");
        // 40-byte BITMAPINFOHEADER + 2 rows * 12 bytes/row = 64 bytes.
        assert_eq!(dib.len(), 40 + 2 * 12);
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(dib[4..8].try_into().unwrap()), 3);
        assert_eq!(i32::from_le_bytes(dib[8..12].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(dib[12..14].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(dib[14..16].try_into().unwrap()), 24);
        assert_eq!(u32::from_le_bytes(dib[16..20].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(dib[20..24].try_into().unwrap()), 24);

        // Bottom row (y=1) comes first in BGR order with 3 trailing zero pad bytes.
        assert_eq!(
            &dib[40..52],
            &[130, 120, 110, 160, 150, 140, 190, 180, 170, 0, 0, 0]
        );
        // Top row (y=0) comes second.
        assert_eq!(&dib[52..64], &[30, 20, 10, 60, 50, 40, 90, 80, 70, 0, 0, 0]);

        // Prepending a 14-byte BITMAPFILEHEADER must round-trip cleanly as a BMP.
        let file_size = (14 + dib.len()) as u32;
        let mut bmp = Vec::with_capacity(file_size as usize);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&file_size.to_le_bytes());
        bmp.extend_from_slice(&[0u8; 4]);
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&dib);
        let decoded = image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp)
            .expect("CF_DIB round-trips as BMP")
            .to_rgb8();
        assert_eq!(decoded, img);

        assert!(encode_dib(b"not an image").is_none());
    }
}
