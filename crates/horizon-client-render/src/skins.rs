//! Player skins from profile `textures` properties: authlib's
//! `MinecraftServicesSessionService.unpackTextures`, vanilla's
//! `SkinManager` lookup (which texture a player shows, and when the default
//! one) and `SkinTextureDownloader.processLegacySkin`.

use horizon_protocol::rsa::{RsaPublicKey, SignatureHash};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

/// `Property.hasSignature` and the services key check, as authlib's
/// `SignatureState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signature {
    Unsigned,
    Signed,
    Invalid,
}

/// Authlib's `MinecraftServicesKeyInfo.validateProperty` over the services'
/// `profilePropertyKeys` (ServicesKeyType.PROFILE_PROPERTY):
/// `SHA1withRSA` over the property's value bytes, the signature base64
/// decoded. No signature is unsigned; a signature no key vouches for —
/// including while the keys are pending or missing, when the set is empty —
/// is invalid, never signed on presence alone. The answer is remembered while `keys` stay the
/// same: a frame asks for every mannequin in the level, and RSA costs far more than the rest.
pub fn verify_property(value: &str, signature: Option<&str>, keys: &[RsaPublicKey]) -> Signature {
    let Some(signature) = signature else {
        return Signature::Unsigned;
    };
    if keys.is_empty() {
        return Signature::Invalid;
    }
    let key = (value.to_owned(), signature.to_owned());
    let known = VERIFIED.with_borrow_mut(|(by, known)| {
        if by != keys {
            *by = keys.to_vec();
            *known = SkinMemo::default();
        }
        known.get(&key).copied()
    });
    if let Some(known) = known {
        return known;
    }
    let state = match base64_decode(signature) {
        Some(signature)
            if keys
                .iter()
                .any(|k| k.verify(SignatureHash::Sha1, value.as_bytes(), &signature)) =>
        {
            Signature::Signed
        }
        _ => Signature::Invalid,
    };
    let bytes = key.0.capacity() + key.1.capacity();
    VERIFIED.with_borrow_mut(|(_, known)| known.remember(key, state, bytes));
    state
}

static OFFLINE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For a local-only client, use local skins and the normal missing-profile
/// fallback without contacting the profile or texture services.
pub fn disable_downloads() {
    OFFLINE.store(true, std::sync::atomic::Ordering::Relaxed);
}

static PROPERTY_KEYS: std::sync::OnceLock<Vec<RsaPublicKey>> = std::sync::OnceLock::new();
static PROPERTY_KEYS_STARTED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

/// The services' profile-property keys, fetched once off the main thread
/// like the connection's chat keys: empty while the fetch is still out or
/// failed, so a signed property verifies as invalid until they land.
pub fn profile_property_keys() -> &'static [RsaPublicKey] {
    if OFFLINE.load(std::sync::atomic::Ordering::Relaxed) {
        return &[];
    }
    PROPERTY_KEYS_STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("Profile property keys".into())
            .spawn(|| {
                let _ = PROPERTY_KEYS.set(fetch_profile_property_keys());
            });
    });
    PROPERTY_KEYS.get().map_or(&[], Vec::as_slice)
}

fn fetch_profile_property_keys() -> Vec<RsaPublicKey> {
    let Some(doc) = crate::auth::discovery().ok() else {
        return Vec::new();
    };
    let Some(url) = crate::auth::endpoint(&doc, "authentication", "getPublicKeys") else {
        return Vec::new();
    };
    let Some(body) = http_get(&url) else {
        return Vec::new();
    };
    parse_profile_property_keys(&body)
}

/// The `profilePropertyKeys` of a `getPublicKeys` answer; one bad key makes
/// the whole answer malformed, as authlib's parseList throws.
fn parse_profile_property_keys(body: &[u8]) -> Vec<RsaPublicKey> {
    use base64::Engine;
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(entries) = doc.get("profilePropertyKeys").and_then(|e| e.as_array()) else {
        return Vec::new();
    };
    entries
        .iter()
        .map(|e| {
            let text = e.get("publicKey")?.as_str()?;
            let der = base64::engine::general_purpose::STANDARD
                .decode(text)
                .ok()?;
            RsaPublicKey::from_der(&der).ok()
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// `MinecraftProfileTextures`: the texture URLs a profile names. Empty when
/// the payload doesn't decode or names a URL outside the allowed domains.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Textures {
    pub skin: Option<String>,
    /// The skin's `metadata.model` is `slim` (`PlayerModelType.SLIM`).
    pub slim: bool,
    pub cape: Option<String>,
    pub elytra: Option<String>,
    pub signed: bool,
}

/// The `getTexture` endpoint's valid URIs in production's services discovery
/// document (`MinecraftServicesEnvironment.PROD`).
pub const TEXTURE_URIS: [&str; 2] = [
    "https://textures.minecraft.net/texture/{textureId}",
    "http://textures.minecraft.net/texture/{textureId}",
];

/// `MinecraftServicesDiscoveryService`'s valid texture URIs: the discovery
/// document's `profiles` / `getTexture` `validUris`, which
/// `MinecraftServicesSessionService.isAllowedTextureDomain` checks texture URLs
/// against. Production's document lists [`TEXTURE_URIS`], so they are used
/// without asking it; another environment (`HORIZON_API_DISCOVERY`) is asked
/// once per game, and keeps [`TEXTURE_URIS`] when its document lists none or
/// can't be fetched.
pub fn texture_uris() -> &'static [String] {
    static URIS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    URIS.get_or_init(|| {
        (!OFFLINE.load(std::sync::atomic::Ordering::Relaxed) && crate::auth::discovery_overridden())
            .then(|| crate::auth::discovery().ok())
            .flatten()
            .and_then(|doc| discovery_texture_uris(&doc))
            .unwrap_or_else(|| TEXTURE_URIS.map(str::to_owned).to_vec())
    })
}

/// The `profiles` / `getTexture` endpoint's `validUris` in a discovery
/// document, when it lists any.
fn discovery_texture_uris(doc: &serde_json::Value) -> Option<Vec<String>> {
    let uris: Vec<String> = doc
        .pointer("/discovery/profiles/endpoints/getTexture/validUris")?
        .as_array()?
        .iter()
        .filter_map(|u| u.as_str().map(str::to_owned))
        .collect();
    (!uris.is_empty()).then_some(uris)
}

/// `java.util.Base64.getDecoder().decode`.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    use base64::{
        Engine, alphabet,
        engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
    };
    const JAVA_DECODER_PADDED: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
    );
    const JAVA_DECODER_NO_PAD: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::RequireNone),
    );
    let engine = if text.contains('=') {
        &JAVA_DECODER_PADDED
    } else {
        &JAVA_DECODER_NO_PAD
    };
    engine.decode(text).ok()
}

// Limit owned string allocations as well as table entries: obsolete, rejected profile
// payloads must not accumulate a server's worth of maximum-size properties.
const SKIN_MEMO_BYTES: usize = 4 * 1024 * 1024;
struct SkinMemo<K, V> {
    values: std::collections::HashMap<K, (V, usize)>,
    bytes: usize,
}
impl<K, V> Default for SkinMemo<K, V> {
    fn default() -> Self {
        Self {
            values: std::collections::HashMap::new(),
            bytes: 0,
        }
    }
}
impl<K: Eq + std::hash::Hash, V> SkinMemo<K, V> {
    fn get(&self, key: &K) -> Option<&V> {
        self.values.get(key).map(|(value, _)| value)
    }
    fn remember(&mut self, key: K, value: V, bytes: usize) {
        if bytes > SKIN_MEMO_BYTES {
            return;
        }
        if self.values.len() >= 4096 || bytes > SKIN_MEMO_BYTES.saturating_sub(self.bytes) {
            self.values.clear();
            self.bytes = 0;
        }
        if let Some((_, previous)) = self.values.insert(key, (value, bytes)) {
            self.bytes -= previous;
        }
        self.bytes += bytes;
    }
}
thread_local! {
    static UNPACKED: std::cell::RefCell<SkinMemo<(String, u8), Textures>> =
        std::cell::RefCell::default();
    static LOCATIONS: std::cell::RefCell<SkinMemo<(String, String), String>> =
        std::cell::RefCell::default();
    /// What `verify_property` answered for a `(value, signature)`, and the keys it asked.
    static VERIFIED: std::cell::RefCell<(
        Vec<RsaPublicKey>,
        SkinMemo<(String, String), Signature>,
    )> = std::cell::RefCell::default();
}

/// [`unpack`] with [`texture_uris`], remembered by the payload. A frame resolves every drawn
/// mannequin's skin, and decoding each one's base64 JSON again was most of that.
pub fn unpack_known(value: &str, signature: Signature) -> Textures {
    if value.len() > SKIN_MEMO_BYTES {
        return unpack(value, signature, texture_uris());
    }
    let key = (value.to_owned(), signature as u8);
    if let Some(textures) = UNPACKED.with_borrow(|known| known.get(&key).cloned()) {
        return textures;
    }
    let textures = unpack(value, signature, texture_uris());
    UNPACKED.with_borrow_mut(|known| {
        let cached = textures.clone();
        let bytes = key.0.capacity()
            + [&cached.skin, &cached.cape, &cached.elytra]
                .into_iter()
                .flatten()
                .map(String::capacity)
                .sum::<usize>();
        known.remember(key, cached, bytes);
    });
    textures
}

/// `unpackTextures(property)`: the textures of a `textures` property's
/// base64 JSON payload.
pub fn unpack(value: &str, signature: Signature, valid_uris: &[impl AsRef<str>]) -> Textures {
    let empty = Textures::default();
    let Some(json) = base64_decode(value)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    else {
        return empty;
    };
    let Some(textures) = json.get("textures").and_then(|t| t.as_object()) else {
        return empty;
    };
    if textures.is_empty() {
        return empty;
    }
    let mut out = Textures {
        signed: signature == Signature::Signed,
        ..empty.clone()
    };
    // Authlib's MinecraftServicesSessionService validates every URL in
    // unpackTextures before returning any textures. A bad cape rejects the skin too.
    for (kind, texture) in textures {
        let Some(url) = texture.get("url").and_then(|u| u.as_str()) else {
            return empty;
        };
        let allowed = valid_uris
            .iter()
            .any(|u| url.starts_with(&u.as_ref().replace("{textureId}", "")));
        if !allowed {
            return empty;
        }
        if kind == "SKIN" {
            out.slim = texture
                .get("metadata")
                .and_then(|m| m.get("model"))
                .and_then(|m| m.as_str())
                == Some("slim");
        }
        let slot = match kind.as_str() {
            "SKIN" => &mut out.skin,
            "CAPE" => &mut out.cape,
            "ELYTRA" => &mut out.elytra,
            _ => continue,
        };
        *slot = Some(url.to_owned());
    }
    out
}

/// A `textures` property's value for `textures`: the base64 JSON payload [`unpack`] reads
/// back. It names only the texture URLs, no profile id or name, and carries no signature.
pub fn pack(textures: &Textures) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut entries = serde_json::Map::new();
    if let Some(url) = &textures.skin {
        let mut skin = serde_json::json!({ "url": url });
        if textures.slim {
            skin["metadata"] = serde_json::json!({ "model": "slim" });
        }
        entries.insert("SKIN".into(), skin);
    }
    if let Some(url) = &textures.cape {
        entries.insert("CAPE".into(), serde_json::json!({ "url": url }));
    }
    if let Some(url) = &textures.elytra {
        entries.insert("ELYTRA".into(), serde_json::json!({ "url": url }));
    }
    STANDARD.encode(serde_json::json!({ "textures": entries }).to_string())
}

/// The skin URL of a `minecraft:profile` component's property list. Player
/// heads and mannequins read their profile this way: vanilla resolves them
/// through `PlayerSkinRenderCache` into `SkinManager.get`, which applies no
/// secure filter, so the signature state does not gate the skin here.
pub fn profile_skin_url(profile: &serde_json::Value) -> Option<String> {
    let (value, _) = parse_profile(profile).textures?;
    unpack(&value, Signature::Unsigned, texture_uris()).skin
}

/// The textures of a Minecraft services `/minecraft/profile` answer: the
/// `ACTIVE` skin and cape (`MinecraftProfileResponse`). Unsigned, like the
/// local player's own textures, and only URLs under the allowed domains count.
pub fn services_profile_textures(profile: &serde_json::Value) -> Textures {
    let active = |key: &str| {
        profile
            .get(key)?
            .as_array()?
            .iter()
            .find(|t| t.get("state").and_then(|s| s.as_str()) == Some("ACTIVE"))
    };
    let skin_entry = active("skins");
    let skin = skin_entry
        .and_then(|t| t.get("url"))
        .and_then(|u| u.as_str())
        .filter(|url| {
            texture_uris()
                .iter()
                .any(|u| url.starts_with(&u.replace("{textureId}", "")))
        })
        .map(str::to_owned);
    let slim = skin_entry
        .and_then(|t| t.get("variant"))
        .and_then(|v| v.as_str())
        .is_some_and(|v| v.eq_ignore_ascii_case("slim"));
    let cape = active("capes")
        .and_then(|t| t.get("url"))
        .and_then(|u| u.as_str())
        .filter(|url| {
            texture_uris()
                .iter()
                .any(|u| url.starts_with(&u.replace("{textureId}", "")))
        })
        .map(str::to_owned);
    Textures {
        skin,
        slim,
        cape,
        elytra: None,
        signed: false,
    }
}

/// `profile_skin_url` on a block entity's `profile` NBT (`SkullBlockEntity`):
/// the same `properties` list, held as a compound. A name-only profile (a
/// string tag) has no properties and no skin URL.
pub fn profile_skin_url_nbt(profile: &horizon_core::nbt::Tag) -> Option<String> {
    let horizon_core::nbt::Tag::List(properties) = profile.get("properties")? else {
        return None;
    };
    let value = properties.iter().find_map(|p| {
        let name = nbt_text(p.get("name"))?;
        (name == "textures")
            .then(|| nbt_text(p.get("value")))
            .flatten()
    })?;
    unpack(&value, Signature::Unsigned, texture_uris()).skin
}

/// `PlayerSkin.Patch` decoded from a profile (`ResolvableProfile.skinPatch`):
/// the `texture`/`cape`/`elytra` ids and the `model` (`PlayerModelType`:
/// `true` is `slim`, `false` is `wide`).
///
/// Vanilla decodes the patch field by field (`Patch.MAP_CODEC`,
/// `optionalFieldOf` per field): a present-but-malformed field drops only
/// itself, because DFU's decode error carries a partial patch holding the
/// fields that did decode, and the readers that matter here
/// (`TagValueInput.read` behind `SkullBlockEntity`'s profile, a JSON
/// component read) yield that partial — the valid sibling fields and the
/// rest of the profile survive. Each texture is a
/// `ClientAsset.ResourceTexture`, whose codec is `Identifier.CODEC`
/// (`Identifier.parse`: namespace `[a-z0-9_.-]` and not `..`, path
/// `[a-z0-9/._-]`, a bare path naming `minecraft:`), and `model` must be
/// exactly `slim` or `wide` (the legacy services id `default` is not a codec
/// name). A non-string field drops the same way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfilePatch {
    pub texture: Option<String>,
    pub cape: Option<String>,
    pub elytra: Option<String>,
    pub slim: Option<bool>,
}

/// One patch texture field, normalized to `namespace:path`; a malformed
/// identifier (or a missing/non-string field) drops the field.
fn patch_texture(text: Option<&str>) -> Option<String> {
    text.and_then(|t| horizon_core::identifier::Identifier::parse(t).ok())
        .map(|id| id.to_string())
}

/// The patch `model` field: exactly `slim` or `wide`, as
/// `PlayerModelType.CODEC` (a `StringRepresentable` enum codec) reads it.
fn patch_model(text: Option<&str>) -> Option<bool> {
    match text {
        Some("slim") => Some(true),
        Some("wide") => Some(false),
        _ => None,
    }
}

/// `PlayerSkin.Patch.MAP_CODEC` on a skull's `profile` NBT.
pub fn profile_patch_nbt(profile: &horizon_core::nbt::Tag) -> ProfilePatch {
    let field = |key: &str| patch_texture(nbt_text(profile.get(key)).as_deref());
    ProfilePatch {
        texture: field("texture"),
        cape: field("cape"),
        elytra: field("elytra"),
        slim: patch_model(nbt_text(profile.get("model")).as_deref()),
    }
}

/// `PlayerSkin.Patch.MAP_CODEC` on a head profile's JSON form (an item's
/// `minecraft:profile` component, an equipment profile). A bare player-name
/// string is `createUnresolved`: its patch is empty.
pub fn profile_patch_json(profile: &serde_json::Value) -> ProfilePatch {
    let field = |key: &str| patch_texture(profile.get(key).and_then(|v| v.as_str()));
    ProfilePatch {
        texture: field("texture"),
        cape: field("cape"),
        elytra: field("elytra"),
        slim: patch_model(profile.get("model").and_then(|v| v.as_str())),
    }
}

/// `ResolvableProfile.skinPatch().body()` of a skull's `profile` NBT: the
/// `texture` id that replaces its skin, when it is a vanilla identifier.
pub fn profile_texture_nbt(profile: &horizon_core::nbt::Tag) -> Option<String> {
    profile_patch_nbt(profile).texture
}

/// The profile's uuid as u128: `id` as an int array (block entity NBT) or a
/// uuid string (older and component forms). Used for `DefaultPlayerSkin.get`
/// when a head's skin is not downloaded yet.
pub fn profile_uuid_nbt(profile: &horizon_core::nbt::Tag) -> Option<u128> {
    match profile.get("id")? {
        horizon_core::nbt::Tag::IntArray(v) if v.len() == 4 => Some(
            v.iter()
                .fold(0u128, |a, &w| (a << 32) | u128::from(w as u32)),
        ),
        horizon_core::nbt::Tag::String(s) => {
            let digits: String = s.to_string_lossy().chars().filter(|c| *c != '-').collect();
            u128::from_str_radix(&digits, 16).ok()
        }
        _ => None,
    }
}

pub(crate) fn nbt_text(tag: Option<&horizon_core::nbt::Tag>) -> Option<String> {
    match tag {
        Some(horizon_core::nbt::Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    }
}

include!("skins/resolver.rs");
include!("skins/processing.rs");
include!("skins/download.rs");

#[cfg(test)]
mod download_bound_tests;
#[cfg(test)]
mod processor_tests;
#[cfg(test)]
mod tests;
