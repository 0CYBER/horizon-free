//! `MinecraftServer.loadStatusIcon`: the icon a server list shows.
use std::path::Path;

/// `server-icon.png` of the server's `folder`, else the `world`'s own `icon.png`: only the first
/// that is a file is read, and only a PNG of 64 by 64 is used.
pub fn load(folder: &Path, world: &Path) -> Option<Vec<u8>> {
    let icon = [folder.join("server-icon.png"), world.join("icon.png")]
        .into_iter()
        .find(|path| path.is_file())?;
    read(&icon)
        .inspect_err(|e| log::error!("Couldn't load server icon: {e}"))
        .ok()
}

fn read(icon: &Path) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(icon).map_err(|e| e.to_string())?;
    let (width, height) = png_size(&bytes).ok_or("Bad PNG Signature")?;
    if (width, height) != (64, 64) {
        return Err(format!(
            "Invalid world icon size [{width}, {height}], but expected [64, 64]"
        ));
    }
    Ok(bytes)
}

/// The width and height of a PNG (its IHDR chunk).
fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(size: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        bytes.extend(size.to_be_bytes());
        bytes.extend(size.to_be_bytes());
        bytes
    }

    #[test]
    fn the_world_icon_stands_in_for_a_missing_server_icon_only() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("world");
        std::fs::create_dir(&world).unwrap();
        assert_eq!(load(dir.path(), &world), None);
        std::fs::write(world.join("icon.png"), png(64)).unwrap();
        assert_eq!(load(dir.path(), &world), Some(png(64)));
        // A server icon of the wrong size is refused, not replaced.
        std::fs::write(dir.path().join("server-icon.png"), png(32)).unwrap();
        assert_eq!(load(dir.path(), &world), None);
    }
}
