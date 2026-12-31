/// `MinecraftProfileTexture.getHash`: the base name of the URL's path.
pub fn texture_hash(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let path = &rest[rest.find('/').unwrap_or(rest.len())..];
    let path = &path[..path.find(['?', '#']).unwrap_or(path.len())];
    let name = &path[path.rfind(['/', '\\']).map_or(0, |i| i + 1)..];
    Some(name[..name.rfind('.').unwrap_or(name.len())].to_owned())
}

/// `SkinManager.TextureCache.registerTexture`: the texture id of a skin,
/// `skins/` and the SHA-1 of its hash's UTF-16 code units.
pub fn skin_location(hash: &str) -> String {
    location("skins/", hash)
}
/// `registerTexture` in the cape cache: `capes/` and the same SHA-1.
pub fn cape_location(hash: &str) -> String {
    location("capes/", hash)
}
fn location(prefix: &str, hash: &str) -> String {
    // Remembered: every frame resolves every drawn player's skin, and the SHA-1 and its hex
    // each time were most of that.
    if hash.len() > SKIN_MEMO_BYTES {
        return location_of(prefix, hash);
    }
    let key = (prefix.to_owned(), hash.to_owned());
    if let Some(known) = LOCATIONS.with_borrow(|known| known.get(&key).cloned()) {
        return known;
    }
    let out = location_of(prefix, hash);
    LOCATIONS.with_borrow_mut(|known| {
        let cached = out.clone();
        let bytes = key.0.capacity() + key.1.capacity() + cached.capacity();
        known.remember(key, cached, bytes);
    });
    out
}
fn location_of(prefix: &str, hash: &str) -> String {
    let units: Vec<u8> = hash.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let digest = sha1(&units);
    let mut out = String::from(prefix);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// `PlayerSkin.cape`: the cape texture of textures whose lookup gave a skin
/// (every download ready), if they name one.
pub fn cape(textures: &Textures) -> Option<String> {
    textures
        .cape
        .as_deref()
        .and_then(texture_hash)
        .map(|hash| cape_location(&hash))
}

/// A cape in a 64x64 skin slot: the 64x32 picture (or the older 22x17,
/// which has the same layout) in its top half. Vanilla draws a cape of any
/// size; a larger one is scaled down to 64x32 here.
pub fn process_cape(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return None;
    }
    let mut img = vec![0u8; 64 * 64 * 4];
    let (fit_w, fit_h) = if w <= 64 && h <= 32 { (w, h) } else { (64, 32) };
    for y in 0..fit_h {
        for x in 0..fit_w {
            let (sx, sy) = (x * w / fit_w, y * h / fit_h);
            let (s, d) = ((sy * w + sx) * 4, (y * 64 + x) * 4);
            img[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
        }
    }
    Some(img)
}

/// Largest side allowed when decoding capes, resource-pack skin patches, or skins handled by a
/// mod's skin processor before `decode_bytes` allocates a pixel buffer.
const MAX_SKIN_IMAGE_SIDE: u32 = 2048;

fn has_skin_processors() -> bool {
    PROCESSORS.get().is_some_and(|p| !p.is_empty())
}

fn png_shape_allowed(bytes: &[u8], exact_skin: bool) -> bool {
    let Some((w, h)) = crate::hud::png_bytes_size(bytes) else {
        return false;
    };
    if exact_skin {
        matches!((w, h), (64, 32) | (64, 64))
    } else {
        w > 0 && h > 0 && w <= MAX_SKIN_IMAGE_SIDE && h <= MAX_SKIN_IMAGE_SIDE
    }
}

fn decode_checked(bytes: &[u8], exact_skin: bool) -> Result<(u32, u32, Vec<u8>), String> {
    if !png_shape_allowed(bytes, exact_skin) {
        return Err("skin or cape PNG dimensions are not allowed".into());
    }
    crate::hud::decode_bytes(bytes).map_err(|e| e.to_string())
}

/// The cape the launcher gives an offline name (`HORIZON_OFFLINE_CAPE`, a
/// PNG's path; launcher/src/skins.rs), read once as `process_cape` lays it out.
pub fn offline_cape() -> Option<&'static [u8]> {
    static CAPE: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
    CAPE.get_or_init(|| {
        let path = std::env::var_os("HORIZON_OFFLINE_CAPE").filter(|p| !p.is_empty())?;
        let image = std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| decode_checked(&bytes, false))
            .and_then(|(w, h, rgba)| process_cape(w, h, &rgba).ok_or("not an image".into()));
        image
            .inspect_err(|e| eprintln!("Horizon: no offline cape ({}): {e}", path.display()))
            .ok()
    })
    .as_deref()
}

/// The skin the launcher gives an offline name (`HORIZON_OFFLINE_SKIN`, a
/// PNG's path, and `HORIZON_OFFLINE_SKIN_MODEL`, `classic` or `slim`;
/// launcher/src/skins.rs): its 64x64 RGBA as `process_legacy_skin` lays it
/// out, and whether it is slim. Read once.
pub fn offline_skin() -> Option<&'static (Vec<u8>, bool)> {
    static SKIN: std::sync::OnceLock<Option<(Vec<u8>, bool)>> = std::sync::OnceLock::new();
    SKIN.get_or_init(|| {
        let path = std::env::var_os("HORIZON_OFFLINE_SKIN").filter(|p| !p.is_empty())?;
        let model = std::env::var("HORIZON_OFFLINE_SKIN_MODEL").unwrap_or_default();
        read_offline_skin(std::path::Path::new(&path), &model)
            .inspect_err(|e| eprintln!("Horizon: no offline skin ({}): {e}", path.display()))
            .ok()
    })
    .as_ref()
}
/// Atlas location shared by the launcher's offline player and GUI previews.
pub const OFFLINE_SKIN_LOCATION: &str = "horizon/offline_skin";
fn read_offline_skin(path: &std::path::Path, model: &str) -> Result<(Vec<u8>, bool), String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let (w, h, rgba) = decode_checked(&bytes, true)?;
    let skin = process_legacy_skin(w, h, &rgba).ok_or("not a 64x64 or 64x32 skin")?;
    Ok((skin, model == "slim"))
}

/// The signed-in account's own profile properties (`Minecraft.profileFuture`:
/// `fetchProfile(id, true)`, so its `textures` property is signed), or empty
/// without an answer. Blocks on the network.
pub fn fetch_own_properties(id: u128) -> Vec<(String, String, Option<String>)> {
    if OFFLINE.load(std::sync::atomic::Ordering::Relaxed) {
        return Vec::new();
    }
    crate::auth::discovery()
        .ok()
        .and_then(|doc| resolve_profile(&NameOrId::Id(id), &doc))
        .map(|p| p.properties)
        .unwrap_or_default()
}

/// Where a texture download stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Download {
    Ready,
    Pending,
    Failed,
}

/// `MinecraftProfileTexture.Type`: which texture cache a download is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Skin,
    Cape,
    Elytra,
}

/// `SkinManager.createLookup(profile, requireSecure).get()` joined with
/// `registerTextures`: the whole set resolves together or not at all.
/// `None` while any named texture is still downloading or failed, a URL
/// has no hash, or secure textures were required of an unsigned profile —
/// the caller shows the default `PlayerSkin` whole. `Some(None)` when the
/// set resolved but names no skin: the UUID-default body shows, with the
/// cape or elytra the set names. `Some(Some(..))` is the skin's location.
/// `download` tells how the downloads stand.
pub fn lookup(
    textures: &Textures,
    require_secure: bool,
    download: impl FnMut(Kind, &str) -> Download,
) -> Option<Option<String>> {
    lookup_with(
        textures,
        require_secure,
        download,
        debug_default_skin_override(),
    )
}

/// `SharedConstants.DEBUG_DEFAULT_SKIN_OVERRIDE` as the launcher's process environment
/// carries the JVM system properties vanilla reads: `MC_DEBUG_ENABLED` gates
/// `MC_DEBUG_DEFAULT_SKIN_OVERRIDE`. Read once, as vanilla's static final is.
pub fn debug_default_skin_override() -> bool {
    static OVERRIDE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OVERRIDE.get_or_init(|| {
        debug_flag(
            std::env::var("MC_DEBUG_ENABLED").ok().as_deref(),
            std::env::var("MC_DEBUG_DEFAULT_SKIN_OVERRIDE")
                .ok()
                .as_deref(),
        )
    })
}

/// `SharedConstants.debugFlag` over `booleanProperty`: debug must be enabled, and the
/// flag's property is present and (empty or `true`), as Java's `Boolean.parseBoolean`.
fn debug_flag(enabled: Option<&str>, flag: Option<&str>) -> bool {
    fn boolean_property(value: Option<&str>) -> bool {
        value.is_some_and(|v| v.is_empty() || v.eq_ignore_ascii_case("true"))
    }
    boolean_property(enabled) && boolean_property(flag)
}

fn lookup_with(
    textures: &Textures,
    require_secure: bool,
    mut download: impl FnMut(Kind, &str) -> Download,
    default_override: bool,
) -> Option<Option<String>> {
    // `SkinManager.createLookup`'s and `SkinManager.get`'s early return under
    // `DEBUG_DEFAULT_SKIN_OVERRIDE`: the profile's whole default skin, no download of
    // its skin, cape or elytra consulted. `None` is that path here: callers show the
    // default `PlayerSkin` whole for it.
    if default_override {
        return None;
    }
    let mut skin = None;
    let mut state = Download::Ready;
    let urls = [
        (Kind::Skin, &textures.skin),
        (Kind::Cape, &textures.cape),
        (Kind::Elytra, &textures.elytra),
    ];
    for (kind, url) in urls {
        let Some(url) = url else { continue };
        // registerTexture computes the hash first: a bad URL, even a cape's,
        // fails the whole lookup.
        let hash = texture_hash(url)?;
        if kind == Kind::Skin {
            skin = Some(skin_location(&hash));
        }
        match download(kind, url) {
            // `SkinManager.registerTextures` joins the skin, cape and elytra
            // futures with `allOf`: any one failing fails the profile's
            // `PlayerSkin`, and `createLookup` then shows the default skin.
            Download::Failed => return None,
            Download::Pending => state = Download::Pending,
            Download::Ready => {}
        }
    }
    if state != Download::Ready || require_secure && !textures.signed {
        return None;
    }
    Some(skin)
}

/// One mod's skin processor, and whether it has panicked (then it is asked no more).
struct Processor {
    processor: std::sync::Arc<dyn mod_api::SkinProcessor>,
    failed: std::sync::atomic::AtomicBool,
}

/// The native mods' skin processors, in registration order: set once at start, before any skin
/// downloads.
static PROCESSORS: std::sync::OnceLock<Vec<Processor>> = std::sync::OnceLock::new();

/// Sets the native mods' skin processors (`register_skin_processors`), once. False when already set.
pub fn register_skin_processors(
    processors: Vec<std::sync::Arc<dyn mod_api::SkinProcessor>>,
) -> bool {
    PROCESSORS
        .set(
            processors
                .into_iter()
                .map(|processor| Processor {
                    processor,
                    failed: Default::default(),
                })
                .collect(),
        )
        .is_ok()
}

/// A downloaded skin as the game shows it: vanilla's 64×64 or 64×32 (`process_legacy_skin`), else the
/// first mod processor's 64×64 answer, taken as it is. None leaves the player in the default skin.
pub fn process_skin(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    process_legacy_skin(width, height, rgba)
        .or_else(|| processed(PROCESSORS.get()?, width, height, rgba))
}

/// The first answer of `processors` of the skin's 64×64 length; one that panics is asked no more.
fn processed(processors: &[Processor], width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    processors.iter().find_map(|p| {
        if p.failed.load(Ordering::Relaxed) {
            return None;
        }
        let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            p.processor.process(width, height, rgba)
        }));
        match answer {
            Ok(image) => image.filter(|image| image.len() == 64 * 64 * 4),
            Err(_) => {
                log::warn!("a mod's skin processor panicked; it is asked no more");
                p.failed.store(true, Ordering::Relaxed);
                None
            }
        }
    })
}

/// `SkinTextureDownloader.processLegacySkin` on RGBA pixels: 64x32 skins
/// get the 64x64 layout, and the opaque parts lose their alpha. `None` for
/// any other size (the download fails).
pub fn process_legacy_skin(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    if width != 64 || height != 32 && height != 64 {
        return None;
    }
    let legacy = height == 32;
    let mut img = vec![0u8; 64 * 64 * 4];
    let n = rgba.len().min(img.len());
    img[..n].copy_from_slice(&rgba[..n]);
    let at = |x: i32, y: i32| ((y * 64 + x) * 4) as usize;
    if legacy {
        let rects = [
            (4, 16, 16, 32, 4, 4),
            (8, 16, 16, 32, 4, 4),
            (0, 20, 24, 32, 4, 12),
            (4, 20, 16, 32, 4, 12),
            (8, 20, 8, 32, 4, 12),
            (12, 20, 16, 32, 4, 12),
            (44, 16, -8, 32, 4, 4),
            (48, 16, -8, 32, 4, 4),
            (40, 20, 0, 32, 4, 12),
            (44, 20, -8, 32, 4, 12),
            (48, 20, -16, 32, 4, 12),
            (52, 20, -8, 32, 4, 12),
        ];
        for (sx, sy, ox, oy, w, h) in rects {
            for y in 0..h {
                for x in 0..w {
                    let (s, d) = (at(sx + x, sy + y), at(sx + ox + w - 1 - x, sy + oy + y));
                    let p: [u8; 4] = img[s..s + 4].try_into().unwrap();
                    img[d..d + 4].copy_from_slice(&p);
                }
            }
        }
    }
    let no_alpha = |img: &mut Vec<u8>, x0: i32, y0: i32, x1: i32, y1: i32| {
        for x in x0..x1 {
            for y in y0..y1 {
                img[at(x, y) + 3] = 255;
            }
        }
    };
    no_alpha(&mut img, 0, 0, 32, 16);
    if legacy {
        // doNotchTransparencyHack: a fully opaque hat layer is cleared.
        let opaque = (32..64).all(|x| (0..32).all(|y| img[at(x, y) + 3] >= 128));
        if opaque {
            for x in 32..64 {
                for y in 0..32 {
                    img[at(x, y) + 3] = 0;
                }
            }
        }
    }
    no_alpha(&mut img, 0, 16, 64, 32);
    no_alpha(&mut img, 16, 48, 48, 64);
    Some(img)
}
