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

pub use crate::chunk::block_entity::NameOrId;

/// `GameProfile` as `fetchProfile` returns it: the account's id, name and
/// property map (its `textures` property is the skin).
#[derive(Clone, Debug)]
pub struct ResolvedProfile {
    pub id: u128,
    pub name: String,
    /// `(name, value, signature)` properties.
    pub properties: Vec<(String, String, Option<String>)>,
}
impl ResolvedProfile {
    /// `SessionService.getPackedTextures`: the `textures` property, its
    /// signature verified against the profile-property `keys`
    /// ([`verify_property`]): a signature string alone never counts.
    pub fn textures(&self, keys: &[RsaPublicKey]) -> Option<(String, Signature)> {
        self.properties
            .iter()
            .find(|(n, _, _)| n == "textures")
            .map(|(_, v, s)| (v.clone(), verify_property(v, s.as_deref(), keys)))
    }
}

/// Where a `Dynamic` profile's resolution stands (`resolveProfile`'s future).
#[derive(Clone, Debug)]
pub enum Resolve {
    Pending,
    /// The services' answer: `None` for no profile or no answer, which the
    /// cache holds like any result (`Optional.empty`).
    Done(Option<ResolvedProfile>),
}

/// `ProfileResolver.Cached`: resolves a `Dynamic` profile through the
/// services — `profileCacheByName` asks `profiles`/`getByName` for the id,
/// `profileCacheById` asks `session`/`getProfileById` for the profile —
/// at most 256 entries kept 10 minutes after their last use, fetched on
/// background threads.
pub struct Resolver {
    entries: std::collections::HashMap<NameOrId, Entry>,
    done: std::sync::mpsc::Receiver<(NameOrId, Option<ResolvedProfile>)>,
    send: std::sync::mpsc::Sender<(NameOrId, Option<ResolvedProfile>)>,
    /// Fetch threads still running; [`MAX_FETCHES`] bounds them.
    active: Arc<AtomicUsize>,
    /// New lookups left this minute; one comes back each second.
    lookups: u32,
    last_lookup_refill: std::time::Instant,
    last_sweep: std::time::Instant,
    heads: HeadProfiles,
}
struct Entry {
    touched: std::time::Instant,
    /// `None` while the fetch is in flight.
    resolved: Option<Option<ResolvedProfile>>,
    /// The skin of `resolved` ([`Resolver::skin_for_game`]), once asked for.
    skin: Option<Option<(String, String)>>,
}
/// `ProfileResolver.Cached`'s cache bounds.
const MAX_PROFILES: usize = 256;
const PROFILE_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// The most profile fetches that may run at once. Each is an OS thread and an HTTP request; a
/// mod calling `resolve_id` in a loop must not exhaust them.
const MAX_FETCHES: usize = 16;
/// The fetch slots a mod's lookups may use. The last one is kept for the game's own lookups
/// (`/fetchprofile`, skins), so a mod polling every tick cannot stall them.
const MOD_FETCHES: usize = MAX_FETCHES - 1;
/// New profile lookups that may start a minute. Mojang rate-limits by IP, so one mod must not be
/// able to spend the server's whole allowance at once; one slot comes back each second.
const LOOKUPS_PER_MINUTE: u32 = 60;

/// `StringUtil.isValidPlayerName` (the check `fetchByName` makes first).
fn valid_player_name(name: &str) -> bool {
    name.encode_utf16().count() <= 16 && name.encode_utf16().all(|c| c > 32 && c < 127)
}

/// `fetchByNameOrId`: `getByName` answers `{id, name}`; `getProfileById`
/// (`fetchProfile(id, requireSecure)`) answers `{id, name, properties}` —
/// asked `unsigned=false` so the `textures` property is signed.
fn resolve_profile(key: &NameOrId, doc: &serde_json::Value) -> Option<ResolvedProfile> {
    let id = match key {
        NameOrId::Id(id) => *id,
        NameOrId::Name(name) => {
            let url = crate::auth::endpoint(doc, "profiles", "getByName")?
                .replace("{name}", &name.to_lowercase());
            let body = http_get(&url)?;
            let v: serde_json::Value = serde_json::from_slice(&body).ok()?;
            crate::auth::parse_uuid(v.get("id")?.as_str()?)?
        }
    };
    let url = crate::auth::endpoint(doc, "session", "getProfileById")?
        .replace("{profileId}", &format!("{id:032x}"));
    let separator = if url.contains('?') { '&' } else { '?' };
    let body = http_get(&format!("{url}{separator}unsigned=false"))?;
    let v: serde_json::Value = serde_json::from_slice(&body).ok()?;
    Some(ResolvedProfile {
        id: crate::auth::parse_uuid(v.get("id")?.as_str()?)?,
        name: v.get("name")?.as_str()?.to_owned(),
        properties: v
            .get("properties")?
            .as_array()?
            .iter()
            .map(|p| {
                Some((
                    p.get("name")?.as_str()?.to_owned(),
                    p.get("value")?.as_str()?.to_owned(),
                    p.get("signature")
                        .and_then(|s| s.as_str())
                        .map(str::to_owned),
                ))
            })
            .collect::<Option<Vec<_>>>()?,
    })
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new()
    }
}
impl Resolver {
    pub fn new() -> Self {
        let (send, done) = std::sync::mpsc::channel();
        Self {
            entries: Default::default(),
            done,
            send,
            active: Arc::new(AtomicUsize::new(0)),
            lookups: LOOKUPS_PER_MINUTE,
            last_lookup_refill: std::time::Instant::now(),
            last_sweep: std::time::Instant::now(),
            heads: HeadProfiles::default(),
        }
    }
    /// Adds back the slots `elapsed` earns, capped at the minute's budget, and advances the
    /// timestamp by every whole second: after an idle period the budget must not refill again
    /// on each of the next calls.
    fn refill_lookup_budget(&mut self, elapsed: std::time::Duration) {
        let seconds = elapsed.as_secs();
        if seconds == 0 {
            return;
        }
        self.lookups = (self.lookups + seconds.min(u64::from(LOOKUPS_PER_MINUTE)) as u32)
            .min(LOOKUPS_PER_MINUTE);
        self.last_lookup_refill += std::time::Duration::from_secs(seconds);
    }
    /// Takes one of the minute's new-lookup slots, adding back one a second.
    fn take_lookup_budget(&mut self) -> bool {
        self.refill_lookup_budget(self.last_lookup_refill.elapsed());
        if self.lookups == 0 {
            return false;
        }
        self.lookups -= 1;
        true
    }
    /// Whether a new fetch may start: within the caller's worker cap, and for a mod within the
    /// minute's budget. Takes a budget slot when it answers true.
    fn may_start_fetch(&mut self, paced: bool) -> bool {
        let cap = if paced { MOD_FETCHES } else { MAX_FETCHES };
        if self.active.load(Ordering::Relaxed) >= cap {
            return false;
        }
        !paced || self.take_lookup_budget()
    }
    /// `CacheBuilder.expireAfterAccess` with `maximumSize`.
    fn sweep(&mut self) {
        if self.last_sweep.elapsed() < std::time::Duration::from_secs(30) {
            return;
        }
        self.last_sweep = std::time::Instant::now();
        self.entries
            .retain(|_, e| e.touched.elapsed() < PROFILE_TTL);
        while self.entries.len() > MAX_PROFILES
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.touched)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
    }
    /// How the resolution of `key` stands, starting it the first time. A mod's lookups share
    /// the minute's budget and leave the last fetch slot to the game; the game's own callers use
    /// [`Resolver::state_for_game`].
    pub fn state(&mut self, key: &NameOrId) -> Resolve {
        self.state_with(key, true)
    }
    /// As [`Resolver::state`], for the game's own lookups (`/fetchprofile`, skins): they skip
    /// the mod budget and may use the fetch slot mods leave free, so a mod polling every tick
    /// cannot stall them.
    pub fn state_for_game(&mut self, key: &NameOrId) -> Resolve {
        self.state_with(key, false)
    }
    /// The skin's URL and atlas location of the profile `key` resolves to, `None` while it is
    /// not resolved or has none. Worked out once a resolution: every head of the profile asks
    /// every frame, and unpacking the property and checking its signature each time was most
    /// of a frame with many heads.
    pub fn skin_for_game(&mut self, key: &NameOrId) -> Option<(String, String)> {
        self.housekeeping();
        match self.entries.get_mut(key) {
            Some(Entry {
                touched,
                resolved: Some(resolved),
                skin,
            }) => {
                *touched = std::time::Instant::now();
                skin.get_or_insert_with(|| {
                    let (value, signature) = resolved.as_ref()?.textures(profile_property_keys())?;
                    let url = unpack(&value, signature, texture_uris()).skin?;
                    let location = skin_location(&texture_hash(&url)?);
                    Some((url, location))
                })
                .clone()
            }
            // Starts the fetch, or takes in its answer for the next ask.
            _ => {
                self.state_for_game(key);
                None
            }
        }
    }
    /// Takes in the fetches' answers and, every so often, drops the profiles nobody asked for.
    fn housekeeping(&mut self) {
        while let Ok((key, resolved)) = self.done.try_recv() {
            self.entries.insert(
                key,
                Entry {
                    touched: std::time::Instant::now(),
                    resolved: Some(resolved),
                    skin: None,
                },
            );
        }
        self.sweep();
    }
    fn state_with(&mut self, key: &NameOrId, paced: bool) -> Resolve {
        self.housekeeping();
        if let Some(entry) = self.entries.get_mut(key) {
            entry.touched = std::time::Instant::now();
            return match &entry.resolved {
                Some(resolved) => Resolve::Done(resolved.clone()),
                None => Resolve::Pending,
            };
        }
        // A local-only client can reuse a resolved profile but must never
        // start a request. Invalid names also get a negative answer without
        // filling the cache or reserving a fetch slot.
        if OFFLINE.load(Ordering::Relaxed)
            || matches!(key, NameOrId::Name(name) if !valid_player_name(name))
        {
            return Resolve::Done(None);
        }
        // At the cap, leave the key uncached and answer `Pending`: the caller polls, and a later
        // call starts the fetch once a thread is free. Mods also leave the last slot to the
        // game and spend the minute's budget; at either limit they answer `Pending` without
        // caching, so a later call retries.
        if !self.may_start_fetch(paced) {
            return Resolve::Pending;
        }
        let entry_key = key.clone();
        self.entries.insert(
            entry_key.clone(),
            Entry {
                touched: std::time::Instant::now(),
                resolved: None,
                skin: None,
            },
        );
        self.active.fetch_add(1, Ordering::Relaxed);
        let active = Arc::clone(&self.active);
        let (key, send) = (key.clone(), self.send.clone());
        let spawned = std::thread::Builder::new()
            .name("profile-fetch".into())
            .spawn(move || {
                /// Releases the fetch slot when the thread ends, including on a panic.
                struct Fetch(Arc<AtomicUsize>);
                impl Drop for Fetch {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::Relaxed);
                    }
                }
                let _fetch = Fetch(active);
                let resolved = crate::auth::discovery()
                    .ok()
                    .and_then(|doc| resolve_profile(&key, &doc));
                let _ = send.send((key, resolved));
            });
        if spawned.is_err() {
            // The OS refused a thread: release the slots and let a later call retry.
            self.active.fetch_sub(1, Ordering::Relaxed);
            if paced {
                self.lookups = (self.lookups + 1).min(LOOKUPS_PER_MINUTE);
            }
            self.entries.remove(&entry_key);
        }
        Resolve::Pending
    }
}

/// `ResolvableProfile` (an item's `minecraft:profile` component, a skull's
/// `profile` tag): the `textures` property it carries, the key a `Dynamic`
/// profile resolves by, and `partialProfile.id` — the fallback skin's key.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileInfo {
    /// `GameProfile.id` (`DefaultPlayerSkin.get`).
    pub id: u128,
    /// The `textures` property's raw value and signature, when present. The
    /// signature is carried unverified: only [`verify_property`] against the
    /// profile-property keys may call it signed.
    pub textures: Option<(String, Option<String>)>,
    /// `Dynamic` profiles resolve by name or id.
    pub dynamic: Option<NameOrId>,
}

/// A profile's `id`: `UUIDUtil.CODEC` (an int array of four, or a UUID
/// string).
fn profile_id(v: &serde_json::Value) -> Option<u128> {
    match v {
        serde_json::Value::Array(a) => {
            let ints: Option<Vec<i64>> = a.iter().map(|x| x.as_i64()).collect();
            let i = ints?;
            (i.len() == 4).then(|| {
                ((i[0] as u32 as u128) << 96)
                    | ((i[1] as u32 as u128) << 64)
                    | ((i[2] as u32 as u128) << 32)
                    | i[3] as u32 as u128
            })
        }
        serde_json::Value::String(s) => crate::auth::parse_uuid(s),
        _ => None,
    }
}

/// `ResolvableProfile`'s read of a `profile` value: a bare name is
/// `createUnresolved` (the `PLAYER_NAME` codec's alternative), a compound
/// `name` + `id` + `properties` (`Partial.MAP_CODEC` or a `GameProfile`).
pub fn parse_profile(v: &serde_json::Value) -> ProfileInfo {
    if let serde_json::Value::String(name) = v {
        return ProfileInfo {
            id: horizon_protocol::crypto::offline_uuid(name),
            textures: None,
            dynamic: valid_player_name(name).then(|| NameOrId::Name(name.clone())),
        };
    }
    let name = v.get("name").and_then(|n| n.as_str()).map(str::to_owned);
    let id = v.get("id").and_then(profile_id);
    let properties = v.get("properties").and_then(|p| p.as_array());
    let textures = properties
        .into_iter()
        .flatten()
        .find(|p| p.get("name").and_then(|n| n.as_str()) == Some("textures"))
        .and_then(|p| {
            Some((
                p.get("value")?.as_str()?.to_owned(),
                p.get("signature")
                    .and_then(|s| s.as_str())
                    .map(str::to_owned),
            ))
        });
    // `ResolvableProfile.create`: a Partial is Dynamic with no properties
    // and exactly one of a name or an id.
    let dynamic =
        (properties.is_none_or(|p| p.is_empty()) && name.is_some() != id.is_some()).then(|| {
            name.as_deref().map_or_else(
                || NameOrId::Id(id.unwrap()),
                |n| NameOrId::Name(n.to_owned()),
            )
        });
    ProfileInfo {
        // `createPartialProfile`: the id, else the name's offline UUID, else nil.
        id: id
            .or_else(|| name.as_deref().map(horizon_protocol::crypto::offline_uuid))
            .unwrap_or(0),
        textures,
        dynamic,
    }
}

/// `ResolvableProfile.create`'s `Dynamic` key from a skull's `profile` tag:
/// a bare name string is `createUnresolved`, and a compound without
/// properties and with exactly one of a name or an id is `Dynamic`.
pub fn dynamic_nbt(profile: &horizon_core::nbt::Tag) -> Option<NameOrId> {
    if let horizon_core::nbt::Tag::String(s) = profile {
        let name = s.to_string_lossy();
        return valid_player_name(&name).then_some(NameOrId::Name(name));
    }
    if matches!(profile.get("properties"), Some(horizon_core::nbt::Tag::List(l)) if !l.is_empty()) {
        return None;
    }
    match (nbt_text(profile.get("name")), profile_uuid_nbt(profile)) {
        (Some(name), None) => Some(NameOrId::Name(name)),
        (None, Some(id)) => Some(NameOrId::Id(id)),
        _ => None,
    }
}

const MAX_HEAD_PROFILES: usize = 4096;

#[derive(Debug, PartialEq)]
struct HeadProfile {
    info: ProfileInfo,
    skin: Option<(String, String)>,
}

fn prepare_head(profile: &serde_json::Value) -> HeadProfile {
    let info = parse_profile(profile);
    // Heads resolve insecurely (`PlayerSkinRenderCache` into
    // `SkinManager.get`, with no require-secure filter), so the carried
    // signature never gates which skin is taken; it is kept raw in `info`
    // for a secure consumer to verify.
    let skin = info.textures.as_ref().and_then(|(value, _)| {
        let url = unpack(value, Signature::Unsigned, texture_uris()).skin?;
        let location = skin_location(&texture_hash(&url)?);
        Some((url, location))
    });
    HeadProfile { info, skin }
}

#[derive(Default)]
struct HeadProfiles {
    entries: std::collections::HashMap<serde_json::Value, std::sync::Arc<HeadProfile>>,
    nbt: std::collections::HashMap<horizon_core::nbt::Tag, std::sync::Arc<serde_json::Value>>,
    resolved: std::collections::HashMap<(String, Option<String>), std::sync::Arc<HeadProfile>>,
}

impl HeadProfiles {
    fn get(&mut self, profile: &serde_json::Value) -> std::sync::Arc<HeadProfile> {
        if let Some(parsed) = self.entries.get(profile) {
            return parsed.clone();
        }
        if self.entries.len() >= MAX_HEAD_PROFILES {
            self.entries.clear();
        }
        let parsed = std::sync::Arc::new(prepare_head(profile));
        self.entries.insert(profile.clone(), parsed.clone());
        parsed
    }
}

impl Resolver {
    /// Cache by NBT value rather than address: equipment can be replaced or
    /// mutated in place, and neither must leave a stale profile behind.
    pub fn head_profile_nbt(
        &mut self,
        profile: &horizon_core::nbt::Tag,
    ) -> std::sync::Arc<serde_json::Value> {
        if let Some(json) = self.heads.nbt.get(profile) {
            return json.clone();
        }
        if self.heads.nbt.len() >= MAX_HEAD_PROFILES {
            self.heads.nbt.clear();
        }
        let json = std::sync::Arc::new(crate::scoreboard::tag_to_json(profile));
        self.heads.nbt.insert(profile.clone(), json.clone());
        json
    }
}

/// `PlayerSkinRenderCache.getOrDefault` for a head: the resolved skin once
/// its texture is in the atlas (`atlas`), else `partialProfile`'s default.
pub fn head_skin(
    profile: &serde_json::Value,
    resolver: &mut Resolver,
    downloads: &mut Downloader,
    atlas: impl Fn(&str) -> bool,
) -> String {
    head_skin_paced(profile, resolver, downloads, atlas, false)
}

/// [`head_skin`] with the caller's profile-lookup pacing: `paced` callers (a
/// mod's `GuiDraw::PlayerFace` draws) spend the shared lookup budget and
/// leave the last fetch slot to the game, as [`Resolver::state`] does, while
/// unpaced (the game's own heads) use [`Resolver::state_for_game`]. Either
/// way a pending lookup answers the profile's default skin and a later call
/// retries, so nothing blocks on the network.
fn head_skin_paced(
    profile: &serde_json::Value,
    resolver: &mut Resolver,
    downloads: &mut Downloader,
    atlas: impl Fn(&str) -> bool,
    paced: bool,
) -> String {
    // The profile's skin patch, decoded once: a malformed `texture` drops
    // that field (and falls through to the profile's own skin below), as
    // `Patch.MAP_CODEC`'s partial value does in vanilla.
    if let Some(texture) = profile_patch_json(profile).texture
        && let Some(sprite) = patch_skin(&texture, downloads, &atlas)
    {
        return sprite;
    }
    let p = resolver.heads.get(profile);
    // Dynamic resolution is deliberately not cached: pending answers and the
    // resolver's expiring service results must still advance on every draw.
    let resolved = p.info.dynamic.as_ref().and_then(|key| {
        if p.info.textures.is_some() {
            return None;
        }
        match if paced {
            resolver.state(key)
        } else {
            resolver.state_for_game(key)
        } {
            Resolve::Done(Some(profile)) => {
                let (_, value, signature) = profile
                    .properties
                    .iter()
                    .find(|(n, _, _)| n == "textures")?;
                let cache_key = (value.clone(), signature.clone());
                if let Some(parsed) = resolver.heads.resolved.get(&cache_key) {
                    return Some(parsed.clone());
                }
                if resolver.heads.resolved.len() >= MAX_HEAD_PROFILES {
                    resolver.heads.resolved.clear();
                }
                let property = match signature {
                    Some(signature) => {
                        serde_json::json!({"name": "textures", "value": value, "signature": signature})
                    }
                    None => serde_json::json!({"name": "textures", "value": value}),
                };
                let parsed = std::sync::Arc::new(prepare_head(
                    &serde_json::json!({"properties": [property]}),
                ));
                resolver
                    .heads
                    .resolved
                    .insert(cache_key, parsed.clone());
                Some(parsed)
            }
            _ => None,
        }
    });
    if let Some((url, location)) = resolved.as_deref().unwrap_or(&p).skin.as_ref() {
        match downloads.state(Kind::Skin, url) {
            Download::Ready if atlas(location) => {
                downloads.drawn(location);
                return location.clone();
            }
            // Its slot was evicted: offer the image again.
            Download::Ready => {
                downloads.again(location);
            }
            _ => {}
        }
    }
    crate::tab_list::default_skin(p.info.id).to_owned()
}

/// `PlayerSkinRenderCache.getOrDefault` for an id-only profile (`ResolvableProfile.createUnresolved(UUID)`):
/// resolves the profile and downloads its skin without blocking, returning the atlas sprite key
/// once uploaded or the UUID's default skin until then. Mod-originated draws pace their lookups
/// through the shared budget (`Resolver::state`, as `Profiles::resolve_id` does) instead of the
/// game's unpaced path, so a mod submitting distinct UUIDs cannot consume the fetch slot the
/// game's own lookups rely on; pending admission still answers the default skin.
pub fn face_skin(
    uuid: u128,
    resolver: &mut Resolver,
    downloads: &mut Downloader,
    atlas: impl Fn(&str) -> bool,
) -> String {
    let profile = serde_json::json!({
        "id": [
            (uuid >> 96) as u32 as i32,
            (uuid >> 64) as u32 as i32,
            (uuid >> 32) as u32 as i32,
            uuid as u32 as i32,
        ]
    });
    head_skin_paced(&profile, resolver, downloads, atlas, true)
}

/// `PlayerSkin.Patch.apply` for a head: the sprite of a profile's `texture`
/// override (`ClientAsset.ResourceTexture`, a resource pack's
/// `<namespace>:textures/<path>.png`), which replaces the downloaded or
/// default skin. Vanilla textures are in the atlas already; another
/// namespace's loads into a skin slot, and `None` answers until it is there
/// (or when the packs lack it).
pub fn patch_skin(
    texture: &str,
    downloads: &mut Downloader,
    atlas: impl Fn(&str) -> bool,
) -> Option<String> {
    let (namespace, path) = texture.split_once(':').unwrap_or(("minecraft", texture));
    if !valid_texture_id(namespace, path) {
        return None;
    }
    if namespace == "minecraft" && atlas(path) {
        return Some(path.to_owned());
    }
    let location = format!("patch/{namespace}/{path}");
    if atlas(&location) {
        downloads.drawn(&location);
        return Some(location);
    }
    downloads.resource(&location, namespace, path);
    None
}

/// `Identifier`'s characters (`isValidNamespace`, `isValidPath`), and no
/// `.`, `..` or empty segment (`FileUtil.decomposePath`, as the packs read
/// it): a server's `texture` never names a file outside the packs.
fn valid_texture_id(namespace: &str, path: &str) -> bool {
    let segment = |s: &str| !s.is_empty() && s != "." && s != "..";
    !namespace.is_empty()
        && namespace
            .chars()
            .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '-' | '.'))
        && path
            .chars()
            .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '-' | '.' | '/'))
        && segment(namespace)
        && path.split('/').all(segment)
}

/// A `width`x`height` RGBA image as the 64x64 skin it maps onto: each texel
/// the nearest of the image's at the same normalised UV.
fn resample_64(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return None;
    }
    let mut out = vec![0u8; 64 * 64 * 4];
    for y in 0..64 {
        for x in 0..64 {
            let (sx, sy) = (x * w / 64, y * h / 64);
            let s = (sy * w + sx) * 4;
            let d = (y * 64 + x) * 4;
            out[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
        }
    }
    Some(out)
}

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

/// `SkinTextureDownloader`: fetches textures on background threads, from
/// the local cache (`<root>/<2 hex>/<sha1>`) or over HTTP, keeping each one
/// by kind and hash as vanilla's `TextureCache`s do. A texture that can't
/// be fetched fails, and the player keeps their default skin.
pub struct Downloader {
    root: std::path::PathBuf,
    states: std::collections::HashMap<(Kind, String), Download>,
    done: std::sync::mpsc::Receiver<((Kind, String), Option<Vec<u8>>)>,
    send: std::sync::mpsc::Sender<((Kind, String), Option<Vec<u8>>)>,
    ready: Vec<(String, Vec<u8>)>,
    /// Locations already in `ready`, so `again` does not double-queue.
    queued: std::collections::HashSet<String>,
    /// Decoded skin images by location, kept so a skin evicted from the
    /// atlas uploads again (`again`); the disk cache backs anything dropped.
    images: std::collections::HashMap<String, Vec<u8>>,
    image_order: std::collections::VecDeque<String>,
    /// Skins and capes drawn from the atlas since `take_drawn`.
    drawn: std::collections::HashSet<String>,
    /// How many images `again` may still queue this frame ([`SkinSlots::room`]).
    room: usize,
    /// The resource packs' root, where a profile's `texture` patch is read.
    resource_root: horizon_assets::resource_source::ResourceSource,
    /// How each `patch/` texture of the resource packs loaded, by location.
    resources: std::collections::HashMap<String, Download>,
    /// When each failed texture download was last tried, so it can be retried:
    /// a transient network error must not pin a player to the default skin for
    /// the rest of the session.
    failed: std::collections::HashMap<(Kind, String), std::time::Instant>,
    /// How long a failed texture download waits before it is tried again.
    retry_after: std::time::Duration,
    /// The `states` keys, oldest first, so the oldest settled one can go ([`Bounds::states`]).
    state_order: std::collections::VecDeque<(Kind, String)>,
    /// The `resources` keys, oldest first ([`Bounds::resources`]).
    resource_order: std::collections::VecDeque<String>,
    /// Downloads started whose answer `state` has not taken yet: one thread each.
    in_flight: usize,
    /// Fetches a texture's body; the HTTP GET, but for a test.
    fetch: fn(&str) -> Option<Vec<u8>>,
    bounds: Bounds,
}
/// A download thread's answer to `state`. If the thread panics before giving it (a body that
/// breaks the decoder, say), dropping this answers "failed" instead: the download's place in
/// `in_flight` is given back and the texture is retried after the wait, where an answer that never
/// came kept the key `Pending` for good and, with the bound, the place taken for the session.
struct Answer {
    send: std::sync::mpsc::Sender<((Kind, String), Option<Vec<u8>>)>,
    key: Option<(Kind, String)>,
}
impl Answer {
    fn give(&mut self, image: Option<Vec<u8>>) {
        if let Some(key) = self.key.take() {
            let _ = self.send.send((key, image));
        }
    }
}
impl Drop for Answer {
    fn drop(&mut self) {
        self.give(None);
    }
}

/// What the downloader keeps and runs at most. Every texture URL a server (or a tab list of
/// hundreds of players) names used to add a `states` entry and a thread of its own, and every
/// `texture` id a `resources` entry, none of them ever dropped.
#[derive(Clone, Copy, Debug)]
struct Bounds {
    /// Entries of `states`; the oldest settled (ready or failed) one is dropped past this. A
    /// dropped texture is loaded again from the disk cache when it is asked for.
    states: usize,
    /// Entries of `resources`; the oldest is dropped past this, and read from the packs again.
    resources: usize,
    /// Downloads running at once. Past this `state` says `Pending` and starts nothing, so the
    /// caller, which asks again every frame, starts it when one has finished.
    downloads: usize,
}
const BOUNDS: Bounds = Bounds {
    states: 4096,
    resources: 4096,
    downloads: 16,
};
/// `images` is bounded only so a long session on a busy server does not grow
/// without end; the disk cache holds everything it drops.
const MAX_SKIN_IMAGES: usize = 1024;
impl Downloader {
    /// Queue the launcher's already decoded offline skin for the next atlas upload.
    pub fn queue_offline_skin(&mut self, rgba: &[u8]) {
        if !self.queued.contains(OFFLINE_SKIN_LOCATION) {
            self.queue(OFFLINE_SKIN_LOCATION.into(), rgba.to_vec());
        }
    }

    /// The decoded 64×64 RGBA image an atlas location holds, when it is
    /// still in memory (3D skin layers builds its geometry from it, and the
    /// disk cache backs whatever was dropped).
    pub fn image(&self, location: &str) -> Option<&[u8]> {
        self.images.get(location).map(Vec::as_slice)
    }
    /// Keeps a decoded image under `location` for the images read back later
    /// (a launcher's offline skin, which skips `queue`).
    pub fn remember_image(&mut self, location: &str, rgba: &[u8]) {
        self.remember(location.to_owned(), rgba.to_vec());
    }
    pub fn new(root: std::path::PathBuf) -> Self {
        let (send, done) = std::sync::mpsc::channel();
        Self {
            root,
            states: Default::default(),
            done,
            send,
            ready: Vec::new(),
            queued: Default::default(),
            images: Default::default(),
            image_order: Default::default(),
            drawn: Default::default(),
            room: usize::MAX,
            resource_root: horizon_assets::resource_source::ResourceSource::indexed(
                Default::default(),
            ),
            resources: Default::default(),
            failed: Default::default(),
            retry_after: std::time::Duration::from_secs(60),
            state_order: Default::default(),
            resource_order: Default::default(),
            in_flight: 0,
            fetch: http_get,
            bounds: BOUNDS,
        }
    }
    /// The resource packs changed (or were first loaded) at `root`: patch
    /// textures load again from there.
    pub fn set_resource_root(&mut self, root: horizon_assets::resource_source::ResourceSource) {
        let previous = std::mem::take(&mut self.resources);
        self.images
            .retain(|location, _| !previous.contains_key(location));
        self.image_order
            .retain(|location| !previous.contains_key(location));
        self.queued
            .retain(|location| !previous.contains_key(location));
        self.ready
            .retain(|(location, _)| !previous.contains_key(location));
        self.resource_order.clear();
        self.resource_root = root;
    }
    /// `ClientAsset.ResourceTexture`: loads `<namespace>:textures/<path>.png`
    /// from the resource packs into a skin slot as `location`, once. A
    /// texture of another size is sampled as the model's normalised UVs would
    /// sample it (nearest texel) into the 64x64 slot.
    fn resource(&mut self, location: &str, namespace: &str, path: &str) {
        match self.resources.get(location) {
            Some(Download::Failed) => return,
            Some(_) => {
                self.again(location);
                return;
            }
            None => {}
        }
        let image = self
            .resource_root
            .read(&format!("assets/{namespace}/textures/{path}.png"))
            .ok()
            .and_then(|b| decode_checked(&b, false).ok())
            .and_then(|(w, h, rgba)| resample_64(w, h, &rgba));
        let state = match image {
            Some(rgba) => {
                self.queue(location.to_owned(), rgba);
                Download::Ready
            }
            None => Download::Failed,
        };
        if self.resources.insert(location.to_owned(), state).is_none() {
            self.resource_order.push_back(location.to_owned());
            while self.resources.len() > self.bounds.resources
                && let Some(old) = self.resource_order.pop_front()
            {
                self.resources.remove(&old);
            }
        }
    }
    /// Forgets how `location` loaded, so `resource` reads it again.
    fn forget_resource(&mut self, location: &str) {
        if self.resources.remove(location).is_some() {
            self.resource_order.retain(|l| l != location);
        }
    }
    /// Records how `key` stands. A new key may push the oldest settled one out of `states`;
    /// downloads running are never dropped, so their answer has a key to land on.
    fn set_state(&mut self, key: (Kind, String), state: Download) {
        if self.states.insert(key.clone(), state).is_some() {
            return;
        }
        self.state_order.push_back(key);
        while self.states.len() > self.bounds.states {
            let Some(at) = self
                .state_order
                .iter()
                .position(|k| self.states.get(k) != Some(&Download::Pending))
            else {
                break;
            };
            if let Some(old) = self.state_order.remove(at) {
                self.states.remove(&old);
                self.failed.remove(&old);
            }
        }
    }
    /// How the download of `url` stands, starting it the first time. A
    /// failure is permanent for `retry_after`, then tried again.
    pub fn state(&mut self, kind: Kind, url: &str) -> Download {
        if OFFLINE.load(std::sync::atomic::Ordering::Relaxed) {
            return Download::Failed;
        }
        while let Ok((key, image)) = self.done.try_recv() {
            self.in_flight = self.in_flight.saturating_sub(1);
            let state = match image {
                Some(rgba) => {
                    match key.0 {
                        Kind::Skin => self.queue(skin_location(&key.1), rgba),
                        Kind::Cape => self.queue(cape_location(&key.1), rgba),
                        Kind::Elytra => {}
                    }
                    self.failed.remove(&key);
                    Download::Ready
                }
                None => {
                    self.failed.insert(key.clone(), std::time::Instant::now());
                    Download::Failed
                }
            };
            self.set_state(key, state);
        }
        let Some(hash) = texture_hash(url) else {
            return Download::Failed;
        };
        let key = (kind, hash);
        let full = self.in_flight >= self.bounds.downloads;
        if let Some(state) = self.states.get(&key).copied() {
            let due = self
                .failed
                .get(&key)
                .is_none_or(|at| at.elapsed() >= self.retry_after);
            // A failure that is due waits for a free download like a new texture does.
            if state != Download::Failed || !due || full {
                return state;
            }
            self.states.remove(&key);
            self.failed.remove(&key);
            self.state_order.retain(|k| *k != key);
        }
        if full {
            // Not recorded: the next call asks again, and starts it once one has finished.
            return Download::Pending;
        }
        self.in_flight += 1;
        self.set_state(key.clone(), Download::Pending);
        let digest: String = skin_location(&key.1)["skins/".len()..].to_owned();
        let (url, send, root) = (url.to_owned(), self.send.clone(), self.root.clone());
        let fetch = self.fetch;
        let mut answer = Answer {
            send,
            key: Some(key),
        };
        // A mod's skin processor may be a wasm guest, which only a guest-sized stack may enter.
        let guest = kind == Kind::Skin && has_skin_processors();
        let thread = if guest {
            horizon_guest_stack::builder()
        } else {
            std::thread::Builder::new()
        };
        // A thread the OS refuses drops `answer`, which answers "failed".
        let _ = thread.name("skin-download".into()).spawn(move || {
            let image = Self::load_texture(&root, kind, &digest, &url, fetch);
            answer.give(image);
        });
        Download::Pending
    }
    /// One texture's pixels: the disk cache's body if it decodes, else a fetch
    /// (`SkinTextureDownloader.downloadSkin`). Only a body that decodes is
    /// written to the cache: an error page or a half image must not be what a
    /// later start reads instead of fetching again.
    fn load_texture(
        root: &std::path::Path,
        kind: Kind,
        digest: &str,
        url: &str,
        fetch: impl FnOnce(&str) -> Option<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        let file = root
            .join(if digest.len() > 2 { &digest[..2] } else { "xx" })
            .join(digest);
        let decode = |bytes: &[u8]| -> Option<Vec<u8>> {
            let exact_skin = kind == Kind::Skin && !has_skin_processors();
            let (w, h, rgba) = decode_checked(bytes, exact_skin).ok()?;
            match kind {
                Kind::Skin => process_skin(w, h, &rgba),
                Kind::Cape => process_cape(w, h, &rgba),
                Kind::Elytra => Some(rgba),
            }
        };
        if let Some(image) = std::fs::read(&file).ok().and_then(|b| decode(&b)) {
            return Some(image);
        }
        let body = fetch(url)?;
        let image = decode(&body)?;
        let _ = std::fs::create_dir_all(file.parent()?);
        let _ = std::fs::write(&file, &body);
        Some(image)
    }
    /// Keeps a decoded skin for `again`, dropping the oldest past the bound.
    fn remember(&mut self, location: String, rgba: Vec<u8>) {
        if !self.images.contains_key(&location) {
            self.image_order.push_back(location.clone());
            while self.image_order.len() > MAX_SKIN_IMAGES
                && let Some(old) = self.image_order.pop_front()
            {
                self.images.remove(&old);
            }
        }
        self.images.insert(location, rgba);
    }
    /// An image off to the atlas: remembered for `again` and marked queued
    /// so nothing uploads the same location twice.
    fn queue(&mut self, location: String, rgba: Vec<u8>) {
        self.remember(location.clone(), rgba.clone());
        self.queued.insert(location.clone());
        self.ready.push((location, rgba));
    }
    /// A new frame, with room in the atlas for this many more skins (`SkinSlots::room`): the
    /// ones past it wait without their images being read and copied to find no slot.
    pub fn set_room(&mut self, room: usize) {
        self.room = room;
    }
    /// A ready skin whose atlas slot was evicted (`show_skin` answered no):
    /// its image for upload again, from memory or the disk cache.
    pub fn again(&mut self, location: &str) -> bool {
        if self.queued.contains(location) {
            return true;
        }
        if self.room == 0 {
            return false;
        }
        if location.starts_with("patch/") {
            let Some(image) = self.images.get(location).cloned() else {
                // Dropped from memory: read from the packs again.
                self.forget_resource(location);
                return false;
            };
            self.queue(location.to_owned(), image);
            self.room -= 1;
            return true;
        }
        let (kind, digest, process): (_, _, fn(u32, u32, &[u8]) -> Option<Vec<u8>>) =
            if let Some(digest) = location.strip_prefix("skins/") {
                (Kind::Skin, digest, process_skin)
            } else if let Some(digest) = location.strip_prefix("capes/") {
                (Kind::Cape, digest, process_cape)
            } else {
                return false;
            };
        let image = self.images.get(location).cloned().or_else(|| {
            let file = self
                .root
                .join(if digest.len() > 2 { &digest[..2] } else { "xx" })
                .join(digest);
            let exact_skin = kind == Kind::Skin && !has_skin_processors();
            let (w, h, rgba) = decode_checked(&std::fs::read(&file).ok()?, exact_skin).ok()?;
            process(w, h, &rgba)
        });
        let Some(image) = image else {
            // A processor that took this skin refuses it now, or the cached body is gone: the next
            // `state` loads it again on a worker and settles, where this would decode every frame.
            self.forget(kind, location);
            return false;
        };
        self.queue(location.to_owned(), image);
        self.room -= 1;
        true
    }
    /// Drops the ready texture of `kind` drawn as `location`, so `state` loads it again.
    fn forget(&mut self, kind: Kind, location: &str) {
        let at = |key: &(Kind, String)| {
            key.0 == kind
                && location
                    == match kind {
                        Kind::Cape => cape_location(&key.1),
                        Kind::Skin | Kind::Elytra => skin_location(&key.1),
                    }
        };
        if let Some(i) = self
            .state_order
            .iter()
            .position(|key| self.states.get(key) == Some(&Download::Ready) && at(key))
            && let Some(key) = self.state_order.remove(i)
        {
            self.states.remove(&key);
        }
    }
    /// Skins that finished since the last call: texture id and 64x64 RGBA.
    pub fn take_ready(&mut self) -> Vec<(String, Vec<u8>)> {
        for (location, _) in &self.ready {
            self.queued.remove(location);
        }
        std::mem::take(&mut self.ready)
    }
    /// A skin or cape in the atlas drawn this frame: `SkinSlots` keeps its slot.
    pub fn drawn(&mut self, location: &str) {
        if !self.drawn.contains(location) {
            self.drawn.insert(location.to_owned());
        }
    }
    /// The skins and capes drawn since the last call.
    pub fn take_drawn(&mut self) -> std::collections::HashSet<String> {
        std::mem::take(&mut self.drawn)
    }
}

/// Which downloaded skins and capes hold the atlas's skin slots
/// (`hud::SKIN_SLOTS`, and past them the map slots no map took:
/// [`Self::lend`]). Vanilla's `SkinManager.TextureCache.getOrLoad`
/// registers a texture per skin and keeps it. Here the slots are shared: a
/// new skin takes a free slot, else the least recently drawn skin's, but
/// never one drawn in the last frame. With every slot drawn, the new skin
/// waits (its player keeps the default skin) instead of pushing out one in
/// use, which then came back by pushing out another, so players vanished
/// for a frame and heads swapped textures as the slots went round.
pub struct SkinSlots {
    /// The slots it always has.
    own: usize,
    /// The slots it may use now: `own`, and those lent to it.
    capacity: usize,
    /// Each stored location, its slot and the frame it was last drawn or stored in.
    slots: std::collections::HashMap<String, (usize, u64)>,
    /// Slots under `capacity` that hold nothing; the lowest goes first.
    free: std::collections::BTreeSet<usize>,
    /// Stored locations drawn in the last frame, or stored since: kept from eviction.
    kept: usize,
    frame: u64,
}
impl SkinSlots {
    pub fn new(own: usize) -> Self {
        Self {
            own,
            capacity: own,
            slots: Default::default(),
            free: (0..own).collect(),
            kept: 0,
            frame: 0,
        }
    }
    /// The atlas was replaced (a resource pack reload): every slot is blank,
    /// so no skin counts as stored and each uploads again.
    pub fn forget(&mut self) {
        *self = Self::new(self.own);
    }
    /// Lets it use `extra` more slots, numbered after its own, until the next call. Fewer than
    /// before: the skins in the slots given back lose them, and their locations are returned.
    pub fn lend(&mut self, extra: usize) -> Vec<String> {
        let capacity = self.own + extra;
        self.free.extend(self.capacity..capacity);
        if capacity >= self.capacity {
            self.capacity = capacity;
            return Vec::new();
        }
        self.capacity = capacity;
        self.free.retain(|slot| *slot < capacity);
        let frame = self.frame;
        let mut lost = Vec::new();
        self.slots.retain(|location, (slot, drawn)| {
            let keeps = *slot < capacity;
            if !keeps {
                self.kept -= usize::from(*drawn == frame);
                lost.push(location.clone());
            }
            keeps
        });
        lost
    }
    /// Whether `location` is in a slot.
    pub fn contains(&self, location: &str) -> bool {
        self.slots.contains_key(location)
    }
    /// How many skins [`Self::place`] can still take in this frame.
    pub fn room(&self) -> usize {
        self.capacity - self.kept
    }
    /// A new frame: the skins `drawn` in the last one
    /// (`Downloader::take_drawn`) become the most recently drawn, and keep
    /// their slots through this frame's `place`s.
    pub fn next_frame(&mut self, drawn: std::collections::HashSet<String>) {
        self.frame += 1;
        self.kept = 0;
        for location in &drawn {
            if let Some((_, last)) = self.slots.get_mut(location) {
                *last = self.frame;
                self.kept += 1;
            }
        }
    }
    /// A slot for `location`: its own, a free one, else the least recently
    /// drawn one not kept, with the location it held. `None` while every
    /// slot is kept.
    pub fn place(&mut self, location: String) -> Option<(usize, Option<String>)> {
        if let Some((slot, _)) = self.slots.get(&location) {
            return Some((*slot, None));
        }
        let (slot, evicted) = match self.free.pop_first() {
            Some(slot) => (slot, None),
            None => {
                let (old, slot) = self
                    .slots
                    .iter()
                    .filter(|(_, (_, drawn))| *drawn != self.frame)
                    .min_by_key(|(_, (slot, drawn))| (*drawn, *slot))
                    .map(|(location, (slot, _))| (location.clone(), *slot))?;
                self.slots.remove(&old);
                (slot, Some(old))
            }
        };
        self.slots.insert(location, (slot, self.frame));
        self.kept += 1;
        Some((slot, evicted))
    }
}

/// A GET over HTTP or HTTPS (textures.minecraft.net serves both; vanilla
/// uses https): the body of a 2xx answer, 16 MiB at most, after redirects.
/// Unlike vanilla's `downloadSkin`, which disconnects after each texture, this
/// keeps its connections: a server's hundreds of skins come from one host,
/// `Bounds::downloads` at a time.
fn http_get(url: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    static AGENT: crate::auth::SharedAgent = crate::auth::SharedAgent::new();
    let agent = AGENT.get("Java", BOUNDS.downloads);
    let response = agent.get(url).call().ok()?;
    let mut body = Vec::new();
    response
        .into_reader()
        .take(16 << 20)
        .read_to_end(&mut body)
        .ok()?;
    Some(body)
}

/// SHA-1 (FIPS 180-4).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    use sha1::{Digest, Sha1};
    Sha1::digest(data).into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn packed_textures_unpack_to_themselves() {
        let textures = super::Textures {
            skin: Some("https://textures.minecraft.net/texture/skin1".into()),
            slim: true,
            cape: Some("https://textures.minecraft.net/texture/cape2".into()),
            elytra: None,
            signed: false,
        };
        let value = super::pack(&textures);
        let back = super::unpack(&value, super::Signature::Unsigned, &super::TEXTURE_URIS);
        assert_eq!(back, textures);
        // No skin, no cape: nothing to name.
        let none = super::pack(&super::Textures::default());
        assert_eq!(
            super::unpack(&none, super::Signature::Unsigned, &super::TEXTURE_URIS),
            super::Textures::default()
        );
    }

    #[test]
    fn an_invalid_name_is_answered_without_being_cached() {
        let mut resolver = super::Resolver::new();
        let key = super::NameOrId::Name("not a name!".into());
        assert!(matches!(resolver.state(&key), super::Resolve::Done(None)));
        assert!(resolver.entries.is_empty());
    }

    #[test]
    fn the_fetch_cap_answers_pending_without_caching() {
        let mut resolver = super::Resolver::new();
        resolver
            .active
            .store(super::MAX_FETCHES, std::sync::atomic::Ordering::Relaxed);
        let key = super::NameOrId::Id(7);
        assert!(matches!(resolver.state(&key), super::Resolve::Pending));
        assert!(!resolver.entries.contains_key(&key));
        resolver
            .active
            .store(0, std::sync::atomic::Ordering::Relaxed);
    }

    #[test]
    fn the_lookup_budget_answers_pending_without_caching() {
        let mut resolver = super::Resolver::new();
        resolver.lookups = 0;
        resolver.last_lookup_refill = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let key = super::NameOrId::Id(7);
        assert!(matches!(resolver.state(&key), super::Resolve::Pending));
        assert!(!resolver.entries.contains_key(&key));
    }

    #[test]
    fn new_lookups_are_paced_per_minute() {
        let mut resolver = super::Resolver::new();
        resolver.last_lookup_refill =
            std::time::Instant::now() + std::time::Duration::from_secs(60);
        for _ in 0..super::LOOKUPS_PER_MINUTE {
            assert!(resolver.take_lookup_budget());
        }
        assert!(!resolver.take_lookup_budget());
        resolver.last_lookup_refill = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(2))
            .expect("the process has run for two seconds");
        assert!(resolver.take_lookup_budget());
        assert!(resolver.take_lookup_budget());
        assert!(!resolver.take_lookup_budget());
    }

    #[test]
    fn an_idle_period_refills_the_budget_once() {
        let mut resolver = super::Resolver::new();
        resolver.lookups = 0;
        let before = resolver.last_lookup_refill;
        resolver.refill_lookup_budget(std::time::Duration::from_secs(3600));
        assert_eq!(resolver.lookups, super::LOOKUPS_PER_MINUTE);
        assert_eq!(
            resolver.last_lookup_refill.duration_since(before),
            std::time::Duration::from_secs(3600),
            "the whole idle period is consumed, not just the minute the budget caps at"
        );
        for _ in 0..super::LOOKUPS_PER_MINUTE {
            assert!(resolver.take_lookup_budget());
        }
        assert!(!resolver.take_lookup_budget());
    }

    #[test]
    fn a_game_lookup_keeps_a_fetch_slot_and_skips_the_mod_budget() {
        let mut resolver = super::Resolver::new();
        resolver
            .active
            .store(super::MOD_FETCHES, std::sync::atomic::Ordering::Relaxed);
        resolver.lookups = 0;
        resolver.last_lookup_refill = std::time::Instant::now() + std::time::Duration::from_secs(1);
        assert!(
            !resolver.may_start_fetch(true),
            "mods leave the last fetch slot to the game"
        );
        assert!(
            resolver.may_start_fetch(false),
            "the game skips the mod budget and may use the last slot"
        );
        resolver
            .active
            .store(super::MAX_FETCHES, std::sync::atomic::Ordering::Relaxed);
        assert!(!resolver.may_start_fetch(false));
    }

    #[test]
    fn head_profile_cache_matches_uncached_and_is_bounded() {
        use base64::Engine;
        let mut cache = super::HeadProfiles::default();
        for (url, slim) in [
            ("https://textures.minecraft.net/texture/abc", false),
            ("https://textures.minecraft.net/texture/abc", true),
            ("https://evil.example/texture/abc", false),
        ] {
            let payload = serde_json::json!({"textures": {
                "SKIN": {"url": url, "metadata": {"model": if slim { "slim" } else { "classic" }}},
                "CAPE": {"url": "http://textures.minecraft.net/texture/cape"}
            }});
            let value = base64::engine::general_purpose::STANDARD.encode(payload.to_string());
            for signed in [false, true] {
                let mut property = serde_json::json!({"name": "textures", "value": value});
                if signed {
                    property["signature"] = serde_json::Value::Null;
                }
                let profile = serde_json::json!({"properties": [property]});
                let parsed = cache.get(&profile);
                assert_eq!(*parsed, super::prepare_head(&profile));
                let textures = super::unpack(
                    &value,
                    if signed {
                        super::Signature::Signed
                    } else {
                        super::Signature::Unsigned
                    },
                    &super::TEXTURE_URIS,
                );
                assert_eq!(textures.slim, slim && !url.contains("evil"));
                // Authlib rejects the whole payload if any URL is invalid,
                // including the allowed cape when the skin is disallowed.
                assert_eq!(textures.cape.is_some(), !url.contains("evil"));
                assert_eq!(parsed.skin.is_some(), !url.contains("evil"));
                assert!(std::sync::Arc::ptr_eq(&parsed, &cache.get(&profile)));
            }
        }
        for profile in [
            serde_json::json!({"properties": [{"name": "textures", "value": "!bad"}]}),
            serde_json::json!({"name": "Notch"}),
            serde_json::json!({}),
        ] {
            let parsed = cache.get(&profile);
            assert_eq!(*parsed, super::prepare_head(&profile));
            assert!(parsed.skin.is_none());
            assert!(std::sync::Arc::ptr_eq(&parsed, &cache.get(&profile)));
        }
        cache.entries.clear();
        for i in 0..super::MAX_HEAD_PROFILES {
            cache.get(&serde_json::json!({"id": i}));
        }
        assert_eq!(cache.entries.len(), super::MAX_HEAD_PROFILES);
        cache.get(&serde_json::json!({}));
        assert_eq!(cache.entries.len(), 1);
    }

    #[test]
    fn head_profile_nbt_cache_tracks_value_changes() {
        let mut resolver = super::Resolver::new();
        let mut tag = horizon_core::nbt::Tag::String("Notch".into());
        let first = resolver.head_profile_nbt(&tag);
        assert_eq!(*first, crate::scoreboard::tag_to_json(&tag));
        assert!(std::sync::Arc::ptr_eq(
            &first,
            &resolver.head_profile_nbt(&tag)
        ));
        tag = horizon_core::nbt::Tag::String("Alex".into());
        assert_eq!(*resolver.head_profile_nbt(&tag), serde_json::json!("Alex"));
        for i in 0..super::MAX_HEAD_PROFILES {
            resolver.head_profile_nbt(&horizon_core::nbt::Tag::Int(i as i32));
        }
        assert!(resolver.heads.nbt.len() < super::MAX_HEAD_PROFILES);
    }

    /// A profile's `texture` names a pack texture, never a file outside the
    /// packs: bad characters and `..` segments draw nothing.
    #[test]
    fn a_texture_patch_stays_inside_the_packs() {
        use super::valid_texture_id;
        assert!(valid_texture_id("ethereal", "entity/plush_blank"));
        assert!(valid_texture_id("minecraft", "entity/player/wide/steve"));
        assert!(!valid_texture_id("ethereal", "../../../secret"));
        assert!(!valid_texture_id("..", "entity/x"));
        assert!(!valid_texture_id("ethereal", "entity//x"));
        assert!(!valid_texture_id("Ethereal", "entity/x"));
        assert!(!valid_texture_id("ethereal", "entity\\x"));
        assert!(!valid_texture_id("", "entity/x"));
    }

    /// A pack reload swaps the atlas: its skin slots are blank, so a forgotten
    /// table holds nothing and hands out slots from the start again, even for
    /// skins drawn in the last frame.
    #[test]
    fn a_new_atlas_forgets_every_skin_slot() {
        use super::SkinSlots;
        let mut slots = SkinSlots::new(2);
        assert_eq!(slots.place("skins/a".into()), Some((0, None)));
        assert_eq!(slots.place("skins/b".into()), Some((1, None)));
        assert_eq!(slots.place("skins/c".into()), None);
        slots.forget();
        assert!(!slots.contains("skins/a"));
        assert!(!slots.contains("skins/b"));
        assert_eq!(slots.place("skins/c".into()), Some((0, None)));
        assert_eq!(slots.place("skins/a".into()), Some((1, None)));
    }

    /// The launcher's offline skin: a 64x64 or legacy 64x32 PNG laid out as
    /// a downloaded skin, slim only for the `slim` model; anything else is
    /// refused and the player keeps their default skin.
    #[test]
    fn offline_skins_read_like_downloaded_ones() {
        let png = |w: u32, h: u32| {
            let rgba: Vec<u8> = (0..w * h * 4).map(|i| (i % 251) as u8).collect();
            let mut out = Vec::new();
            let mut encoder = png::Encoder::new(&mut out, w, h);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&rgba)
                .unwrap();
            (out, rgba)
        };
        let dir = std::env::temp_dir().join(format!("horizon-offline-skin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("steve.png");
        for (h, model, slim) in [(64, "slim", true), (32, "classic", false), (64, "", false)] {
            let (bytes, rgba) = png(64, h);
            std::fs::write(&file, bytes).unwrap();
            let (skin, is_slim) = super::read_offline_skin(&file, model).unwrap();
            assert_eq!(skin, super::process_legacy_skin(64, h, &rgba).unwrap());
            assert_eq!(skin.len(), 64 * 64 * 4);
            assert_eq!(is_slim, slim);
        }
        std::fs::write(&file, png(32, 32).0).unwrap();
        assert!(super::read_offline_skin(&file, "slim").is_err());
        std::fs::write(&file, b"not a png").unwrap();
        assert!(super::read_offline_skin(&file, "slim").is_err());
        assert!(super::read_offline_skin(&dir.join("missing.png"), "").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_skins_keep_payload_signature_and_location() {
        use super::{
            Signature, Textures, cape_location, skin_location, texture_uris, unpack_known,
        };
        use base64::Engine;
        let url = texture_uris()[0].replace("{textureId}", "");
        let skin_url = format!("{url}skin");
        let cape_url = format!("{url}cape");
        let elytra_url = format!("{url}elytra");
        let json = serde_json::json!({"textures": {
            "SKIN": {"url": skin_url, "metadata": {"model": "slim"}},
            "CAPE": {"url": cape_url},
            "ELYTRA": {"url": elytra_url},
        }});
        let value = base64::engine::general_purpose::STANDARD.encode(json.to_string());
        let mut expected = Textures {
            skin: Some(skin_url),
            slim: true,
            cape: Some(cape_url),
            elytra: Some(elytra_url),
            signed: false,
        };
        let hash = "abc";
        let skin = super::location_of("skins/", hash);
        let cape = super::location_of("capes/", hash);
        for _ in 0..2 {
            for signature in [Signature::Unsigned, Signature::Signed, Signature::Invalid] {
                expected.signed = signature == Signature::Signed;
                assert_eq!(unpack_known(&value, signature), expected);
                assert_eq!(unpack_known("not base64!", signature), Textures::default());
            }
            assert_eq!(skin_location(hash), skin);
            assert_eq!(cape_location(hash), cape);
        }
    }

    #[test]
    fn cached_skins_bound_obsolete_string_allocations() {
        use super::{LOCATIONS, SKIN_MEMO_BYTES, Signature, Textures, UNPACKED};
        UNPACKED.with_borrow_mut(|memo| *memo = Default::default());
        LOCATIONS.with_borrow_mut(|memo| *memo = Default::default());
        // Each rejected payload fits Property's 32767 UTF-16-unit network limit.
        let padding = "\u{0800}".repeat(32759);
        let mut first = String::new();
        for i in 0..64 {
            let value = format!("{i:08}{padding}");
            if i == 0 {
                first = value.clone();
            }
            assert_eq!(
                super::unpack_known(&value, Signature::Unsigned),
                Textures::default()
            );
            assert_eq!(
                super::skin_location(&value),
                super::location_of("skins/", &value)
            );
        }
        UNPACKED.with_borrow(|memo| {
            let bytes: usize = memo.values.keys().map(|(value, _)| value.capacity()).sum();
            assert!(
                bytes <= SKIN_MEMO_BYTES,
                "rejected payloads retained {bytes} bytes"
            );
            assert!(
                memo.get(&(first.clone(), Signature::Unsigned as u8))
                    .is_none()
            );
        });
        LOCATIONS.with_borrow(|memo| {
            let bytes: usize = memo
                .values
                .iter()
                .map(|((prefix, hash), (location, _))| {
                    prefix.capacity() + hash.capacity() + location.capacity()
                })
                .sum();
            assert!(bytes <= SKIN_MEMO_BYTES, "locations retained {bytes} bytes");
            assert!(memo.get(&("skins/".to_owned(), first)).is_none());
        });
        // Bypassing retention is not rejecting input or changing its result.
        let huge = "!".repeat(SKIN_MEMO_BYTES + 1);
        assert_eq!(
            super::unpack_known(&huge, Signature::Unsigned),
            Textures::default()
        );
        assert_eq!(
            super::skin_location(&huge),
            super::location_of("skins/", &huge)
        );
    }

    // Set HORIZON_MEASURE_SKINS=1 and run this test with --nocapture to print the timings.
    #[test]
    fn measure_repeated_skin_lookups() {
        if std::env::var("HORIZON_MEASURE_SKINS").as_deref() != Ok("1") {
            return;
        }
        use super::{Signature, location_of, skin_location, texture_uris, unpack, unpack_known};
        use base64::Engine;
        use std::{hint::black_box, time::Instant};

        const RUNS: usize = 21;
        const CALLS: usize = 256;
        fn measure<T>(mut call: impl FnMut() -> T) -> u128 {
            let start = Instant::now();
            for _ in 0..CALLS {
                black_box(call());
            }
            start.elapsed().as_nanos() / CALLS as u128
        }

        let hash = "abcdef0123456789";
        let uri = texture_uris()[0].replace("{textureId}", "");
        let payload = serde_json::json!({"textures":{"SKIN":{
            "url":format!("{uri}{hash}"), "metadata":{"model":"slim"}
        }}});
        let value = base64::engine::general_purpose::STANDARD.encode(payload.to_string());
        let decode = || measure(|| unpack(black_box(&value), Signature::Unsigned, texture_uris()));
        let recall = || measure(|| unpack_known(black_box(&value), Signature::Unsigned));
        let compute = || measure(|| location_of("skins/", black_box(hash)));
        let lookup = || measure(|| skin_location(black_box(hash)));
        for _ in 0..2 {
            decode();
            recall();
            compute();
            lookup();
        }
        let mut samples = [[0; RUNS]; 4];
        for run in 0..RUNS {
            let (decode_ns, recall_ns, compute_ns, lookup_ns) = if run % 2 == 0 {
                (decode(), recall(), compute(), lookup())
            } else {
                let (lookup_ns, compute_ns, recall_ns, decode_ns) =
                    (lookup(), compute(), recall(), decode());
                (decode_ns, recall_ns, compute_ns, lookup_ns)
            };
            for (series, nanos) in samples
                .iter_mut()
                .zip([decode_ns, recall_ns, compute_ns, lookup_ns])
            {
                series[run] = nanos;
            }
        }
        println!("one textures payload and skin hash, {RUNS} runs of {CALLS} calls");
        for (name, mut series) in ["unpack", "unpack_cached", "location", "location_cached"]
            .into_iter()
            .zip(samples)
        {
            series.sort_unstable();
            let p95 = (RUNS * 95).div_ceil(100) - 1;
            println!(
                "{name}_ns median={} p95={} worst={}",
                series[RUNS / 2],
                series[p95],
                series[RUNS - 1]
            );
        }
    }

    /// `MinecraftServicesDiscoveryService`: another environment's document
    /// names its own texture host; one that lists none names nothing.
    #[test]
    fn texture_uris_come_from_the_discovery_document() {
        use super::{Signature, discovery_texture_uris, unpack};
        let doc = serde_json::json!({"discovery": {"profiles": {"endpoints": {"getTexture": {
            "validUris": ["https://skins.example.org/t/{textureId}"]
        }}}}});
        let uris = discovery_texture_uris(&doc).unwrap();
        assert_eq!(uris, ["https://skins.example.org/t/{textureId}"]);
        // {"textures":{"SKIN":{"url":"https://skins.example.org/t/abc"}}}
        let ours =
            "eyJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHBzOi8vc2tpbnMuZXhhbXBsZS5vcmcvdC9hYmMifX19";
        assert_eq!(
            unpack(ours, Signature::Signed, &uris).skin.as_deref(),
            Some("https://skins.example.org/t/abc")
        );
        assert_eq!(
            unpack(ours, Signature::Signed, &super::TEXTURE_URIS).skin,
            None
        );
        let none = serde_json::json!({"discovery": {"profiles": {"endpoints": {}}}});
        assert_eq!(discovery_texture_uris(&none), None);
        let empty = serde_json::json!({"discovery": {"profiles": {"endpoints": {"getTexture": {"validUris": []}}}}});
        assert_eq!(discovery_texture_uris(&empty), None);
    }

    /// `MinecraftProfileTexture.getMetadata("model")`: `slim` marks a slim
    /// skin; no metadata is the wide (classic) model.
    #[test]
    fn a_skins_model_comes_from_its_metadata() {
        use super::{Signature, TEXTURE_URIS, unpack};
        let slim = "eyJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYyIsIm1ldGFkYXRhIjp7Im1vZGVsIjoic2xpbSJ9fX19";
        let wide = "eyJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYyJ9fX0=";
        let t = unpack(slim, Signature::Signed, &TEXTURE_URIS);
        assert_eq!(
            t.skin.as_deref(),
            Some("https://textures.minecraft.net/texture/abc")
        );
        assert!(t.slim);
        assert!(!unpack(wide, Signature::Signed, &TEXTURE_URIS).slim);
    }
    /// Authlib's `MinecraftServicesSessionService` rejects the whole profile in
    /// `unpackTextures` when any texture URL is outside the allowed origins.
    #[test]
    fn unpack_rejects_the_skin_when_another_texture_is_rejected() {
        use super::{Signature, TEXTURE_URIS, unpack};
        let mixed = "eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL3NraW4xIn0sICJDQVBFIjogeyJ1cmwiOiAiaHR0cHM6Ly9ldmlsLmV4YW1wbGUvdGV4dHVyZS9jYXBlMSJ9fX0=";
        let t = unpack(mixed, Signature::Unsigned, &TEXTURE_URIS);
        assert_eq!(t, super::Textures::default());
    }
    #[test]
    fn profiles_parse_like_resolvable_profiles() {
        use super::{NameOrId, parse_profile};
        // A bare name is `createUnresolved`: dynamic by name, and its partial
        // id is the name's offline UUID.
        let p = parse_profile(&serde_json::json!("Notch"));
        assert_eq!(p.dynamic, Some(NameOrId::Name("Notch".into())));
        assert_eq!(p.id, horizon_protocol::crypto::offline_uuid("Notch"));
        assert!(p.textures.is_none());
        // A name-only compound resolves the same way.
        let p = parse_profile(&serde_json::json!({"name": "Notch"}));
        assert_eq!(p.dynamic, Some(NameOrId::Name("Notch".into())));
        // An id-only compound resolves by id (int array or UUID string).
        let id = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef_u128;
        let ints: Vec<i64> = [
            (id >> 96) as i32 as i64,
            (id >> 64) as i32 as i64,
            (id >> 32) as i32 as i64,
            id as i32 as i64,
        ]
        .into();
        let p = parse_profile(&serde_json::json!({"id": ints}));
        assert_eq!(p.dynamic, Some(NameOrId::Id(id)));
        let p = parse_profile(&serde_json::json!({"id": "01234567-89ab-cdef-0123-4567abcdef00"}));
        assert_eq!(
            p.dynamic,
            Some(NameOrId::Id(0x0123_4567_89ab_cdef_0123_4567_abcd_ef00))
        );
        // Name and id but no properties is Static: it never resolves, and its
        // default skin keys off the id.
        let p = parse_profile(&serde_json::json!({"name": "Notch", "id": ints}));
        assert!(p.dynamic.is_none());
        assert_eq!(p.id, id);
        // A `textures` property makes it Static (unsigned and signed).
        let p = parse_profile(&serde_json::json!({
            "properties": [{"name": "textures", "value": "v"}]
        }));
        assert!(p.dynamic.is_none());
        assert_eq!(p.textures, Some(("v".into(), None)));
        let p = parse_profile(&serde_json::json!({
            "properties": [{"name": "textures", "value": "v", "signature": "s"}]
        }));
        // Carried raw: presence alone never reads as signed here.
        assert_eq!(p.textures, Some(("v".into(), Some("s".into()))));
        // Empty properties leave it dynamic.
        let p = parse_profile(&serde_json::json!({"name": "Notch", "properties": []}));
        assert_eq!(p.dynamic, Some(NameOrId::Name("Notch".into())));
    }

    #[test]
    fn services_profile_answers_give_the_active_skin_and_cape() {
        let profile = serde_json::json!({
            "skins": [
                {"state": "INACTIVE", "url": "https://textures.minecraft.net/texture/old"},
                {"state": "ACTIVE", "url": "https://textures.minecraft.net/texture/skin1", "variant": "CLASSIC"}
            ],
            "capes": [{"state": "ACTIVE", "url": "http://textures.minecraft.net/texture/cape1"}]
        });
        let t = super::services_profile_textures(&profile);
        assert_eq!(
            t.skin.as_deref(),
            Some("https://textures.minecraft.net/texture/skin1")
        );
        assert_eq!(
            t.cape.as_deref(),
            Some("http://textures.minecraft.net/texture/cape1")
        );
        assert!(!t.signed);
        let elsewhere = serde_json::json!({"skins": [{"state": "ACTIVE", "url": "https://evil.example/texture/x"}]});
        assert_eq!(
            super::services_profile_textures(&elsewhere),
            super::Textures::default()
        );
        assert_eq!(
            super::services_profile_textures(&serde_json::json!({})),
            super::Textures::default()
        );
    }

    /// `getByName` and `getProfileById` answer from the services the
    /// discovery document names; a profile resolves through both.
    #[test]
    #[ignore = "daily"]
    fn profiles_resolve_through_the_services() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let reply = |status: &str, body: &str| {
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            };
            for stream in listener.incoming().take(3) {
                let mut stream = stream.unwrap();
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                reader.read_line(&mut line).unwrap();
                while reader.read_line(&mut String::new()).unwrap() > 2 {}
                let body = if line.contains("/users/profiles/minecraft/") {
                    r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch"}"#
                } else if line.contains("/session/minecraft/profile/")
                    && line.contains("unsigned=false")
                {
                    r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch","properties":[{"name":"textures","value":"dmFsdWU=","signature":"c2ln"}]}"#
                } else {
                    "{}"
                };
                stream.write_all(reply("200 OK", body).as_bytes()).unwrap();
            }
        });
        let doc = serde_json::json!({"discovery": {
            "profiles": {"endpoints": {"getByName": {"uri": format!("{base}/users/profiles/minecraft/{{name}}")}}},
            "session": {"endpoints": {"getProfileById": {"uri": format!("{base}/session/minecraft/profile/{{profileId}}")}}},
        }});
        let resolved =
            super::resolve_profile(&super::NameOrId::Name("Notch".into()), &doc).unwrap();
        assert_eq!(resolved.id, 0x069a_79f4_44e9_4726_a5be_fca9_0e38_aaf5);
        assert_eq!(resolved.name, "Notch");
        assert_eq!(
            resolved.properties,
            vec![(
                "textures".to_owned(),
                "dmFsdWU=".to_owned(),
                Some("c2ln".to_owned())
            )]
        );
        let by_id = super::resolve_profile(&super::NameOrId::Id(resolved.id), &doc).unwrap();
        assert_eq!(by_id.name, "Notch");
        // A discovery without `profiles`/`getByName` resolves no name.
        let doc = serde_json::json!({"discovery": {
            "session": {"endpoints": {"getProfileById": {"uri": format!("{base}/session/minecraft/profile/{{profileId}}")}}},
        }});
        assert!(super::resolve_profile(&super::NameOrId::Name("Notch".into()), &doc).is_none());
    }

    /// More skins drawn every frame than there are slots (#3829): a frame's
    /// uploads used to push out skins drawn the frame before, which then
    /// uploaded again and pushed out others, so the drawn skins went missing
    /// in turn. Those drawn keep their slots; the rest wait.
    #[test]
    fn skins_drawn_last_frame_keep_their_slots() {
        let mut d = super::Downloader::new(std::env::temp_dir().join("horizon-test-skin-slots"));
        let skins: Vec<String> = (0..6).map(|i| format!("skins/{i}")).collect();
        for (i, s) in skins.iter().enumerate() {
            d.remember(s.clone(), vec![i as u8]);
        }
        let mut slots = super::SkinSlots::new(4);
        let mut last: Option<Vec<String>> = None;
        for frame in 0..8 {
            // draw_tab_list: the downloads that finished go to the atlas.
            slots.next_frame(d.take_drawn());
            let mut uploads = 0;
            for (location, _) in d.take_ready() {
                if slots.place(location).is_some() {
                    uploads += 1;
                }
            }
            // update_remote_skins: every skin is drawn, from its slot, or
            // asked for again while it has none.
            let mut shown = Vec::new();
            for s in &skins {
                if slots.contains(s) {
                    d.drawn(s);
                    shown.push(s.clone());
                } else {
                    d.again(s);
                }
            }
            if frame >= 2 {
                assert_eq!(uploads, 0, "frame {frame} uploaded again");
                assert_eq!(Some(&shown), last.as_ref(), "frame {frame} lost a skin");
            }
            // The first frame asks for the skins; from the next, four show.
            assert_eq!(shown.len(), if frame == 0 { 0 } else { 4 });
            last = Some(shown);
        }
        // A skin no longer drawn gives up its slot to a waiting one.
        let mut slots = super::SkinSlots::new(2);
        slots.next_frame(Default::default());
        assert_eq!(slots.place("skins/a".into()), Some((0, None)));
        assert_eq!(slots.place("skins/b".into()), Some((1, None)));
        assert_eq!(slots.place("skins/c".into()), None);
        slots.next_frame(["skins/b".to_owned()].into());
        assert_eq!(
            slots.place("skins/c".into()),
            Some((0, Some("skins/a".into())))
        );
        // Stored this frame, kept through it.
        assert_eq!(slots.place("skins/d".into()), None);
        assert!(slots.contains("skins/b") && slots.contains("skins/c"));
    }

    /// The map slots no map took hold skins too. A map that takes one back leaves its skins
    /// without a slot, and only them; while none is left, no image is read again for nothing.
    #[test]
    fn lent_slots_hold_skins_until_they_are_taken_back() {
        let mut slots = super::SkinSlots::new(2);
        let skin = |i: usize| format!("skins/{i}");
        assert_eq!(slots.lend(4), Vec::<String>::new());
        slots.next_frame(Default::default());
        assert_eq!(slots.room(), 6);
        for i in 0..6 {
            assert_eq!(slots.place(skin(i)), Some((i, None)));
        }
        assert_eq!((slots.place(skin(6)), slots.room()), (None, 0));
        let mut lost = slots.lend(2);
        lost.sort();
        assert_eq!(lost, [skin(4), skin(5)]);
        assert!((0..4).all(|i| slots.contains(&skin(i))));
        assert_eq!((slots.place(skin(6)), slots.room()), (None, 0));
        // Skin 1 is no longer drawn: its slot, not a lent one that is gone.
        slots.next_frame([skin(0), skin(2), skin(3)].into());
        assert_eq!(slots.place(skin(6)), Some((1, Some(skin(1)))));

        let mut d = super::Downloader::new(std::env::temp_dir().join("horizon-test-skin-room"));
        for i in 0..3 {
            d.remember(skin(i), vec![i as u8]);
        }
        d.set_room(2);
        assert_eq!([0, 1, 2].map(|i| d.again(&skin(i))), [true, true, false]);
        assert_eq!(d.take_ready().len(), 2);
    }

    /// A skin evicted from the atlas re-uploads (`again`), once per ask.
    #[test]
    fn evicted_skins_upload_again() {
        let mut d = super::Downloader::new(std::env::temp_dir().join("horizon-test-skins"));
        d.remember("skins/abc".into(), vec![1, 2, 3]);
        assert!(d.again("skins/abc"));
        assert!(!d.again("skins/missing"));
        // Once queued, more asks do not pile up uploads.
        assert!(d.again("skins/abc"));
        assert_eq!(
            d.take_ready(),
            vec![("skins/abc".to_owned(), vec![1, 2, 3])]
        );
        assert!(d.take_ready().is_empty());
        assert!(d.again("skins/abc"));
        assert_eq!(d.take_ready().len(), 1);
        // The first upload marks the location queued too: an `again` before
        // `take_ready` does not put the same skin in the atlas twice.
        d.queue("skins/def".into(), vec![4]);
        assert!(d.again("skins/def"));
        assert_eq!(d.take_ready(), vec![("skins/def".to_owned(), vec![4])]);
        // A ready texture whose image can't be had again (a processor refuses it now) is dropped, so
        // `state` loads it on a worker instead of `again` decoding it every frame.
        let key = (super::Kind::Skin, "gone".to_owned());
        d.set_state(key.clone(), super::Download::Ready);
        assert!(!d.again(&super::skin_location("gone")));
        assert!(!d.states.contains_key(&key) && !d.state_order.contains(&key));
    }

    /// A cape fills the top half of a 64x64 slot; a larger one is scaled to 64x32.
    #[test]
    fn capes_fill_the_top_half_of_a_slot() {
        let at = |x: usize, y: usize| (y * 64 + x) * 4;
        let legacy = super::process_cape(22, 17, &[7; 22 * 17 * 4]).unwrap();
        assert_eq!(legacy.len(), 64 * 64 * 4);
        assert_eq!(legacy[at(21, 16)], 7);
        assert_eq!(legacy[at(22, 16)], 0);
        let mut hd = vec![0u8; 128 * 64 * 4];
        hd[(62 * 128 + 126) * 4] = 9;
        let hd = super::process_cape(128, 64, &hd).unwrap();
        assert_eq!(hd[at(63, 31)], 9);
        assert_eq!(hd[at(0, 32)], 0);
        assert!(super::process_cape(64, 32, &[0; 4]).is_none());
        let textures = super::Textures {
            cape: Some("http://textures.minecraft.net/texture/abc".into()),
            ..Default::default()
        };
        let cape = super::cape(&textures).unwrap();
        assert_eq!(
            cape["capes/".len()..],
            super::skin_location("abc")["skins/".len()..]
        );
    }

    #[test]
    fn profile_components_supply_unsigned_head_skins() {
        let value = "eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYzEyMyJ9fX0=";
        let profile = serde_json::json!({"properties": [{"name": "textures", "value": value}]});
        assert_eq!(
            super::profile_skin_url(&profile).as_deref(),
            Some("https://textures.minecraft.net/texture/abc123")
        );
        let other = serde_json::json!({"properties": [{"name": "other", "value": value}]});
        assert_eq!(super::profile_skin_url(&other), None);
        let bad = serde_json::json!({"properties": [{"name": "textures", "value": "not base64"}]});
        assert_eq!(super::profile_skin_url(&bad), None);
        assert_eq!(super::profile_skin_url(&serde_json::json!({})), None);
    }

    /// Textures come over plain HTTP too (a local server here; https is the
    /// same request through rustls), and only 2xx answers count.
    #[test]
    #[ignore = "daily"]
    fn http_get_reads_2xx_bodies() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let mut stream = stream.unwrap();
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                reader.read_line(&mut line).unwrap();
                while reader.read_line(&mut String::new()).unwrap() > 2 {}
                let reply: &[u8] = if line.contains("/texture/abc") {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nPNG!"
                } else {
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                stream.write_all(reply).unwrap();
            }
        });
        assert_eq!(
            http_get(&format!("{base}/texture/abc")),
            Some(b"PNG!".to_vec())
        );
        assert_eq!(http_get(&format!("{base}/texture/missing")), None);
    }

    /// A connection of its own cost each texture a TCP and a TLS handshake.
    #[test]
    #[ignore = "daily"]
    fn textures_share_a_connection() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            // The first connection alone is answered.
            let mut stream = listener.accept().unwrap().0;
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 2 {}
                let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{path}",
                    path.len()
                )
                .unwrap();
            }
        });
        for path in ["/texture/a", "/texture/b", "/texture/c"] {
            assert_eq!(http_get(&format!("{base}{path}")), Some(path.into()));
        }
    }

    use super::*;

    #[test]
    fn skull_block_entity_profiles_supply_head_skins() {
        let value = "eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYzEyMyJ9fX0=";
        let profile = horizon_core::nbt::parse_snbt(&format!(
            r#"{{name:"T",id:[I;-158327916,1572358581,-2125825222,-487948715],properties:[{{name:"textures",value:"{value}"}}]}}"#
        ))
        .unwrap()
        .0;
        assert_eq!(
            super::profile_skin_url_nbt(&profile).as_deref(),
            Some("https://textures.minecraft.net/texture/abc123")
        );
        assert_eq!(
            super::profile_uuid_nbt(&profile),
            Some(
                [-158327916, 1572358581, -2125825222, -487948715]
                    .iter()
                    .fold(0u128, |a, &w: &i32| (a << 32) | u128::from(w as u32))
            )
        );
        // A name-only profile (a string tag) has no properties: no url, no id.
        let named = horizon_core::nbt::Tag::String("MHF_Blaze".into());
        assert_eq!(super::profile_skin_url_nbt(&named), None);
        assert_eq!(super::profile_uuid_nbt(&named), None);
        // A uuid in string form decodes too.
        let text_id = horizon_core::nbt::parse_snbt(
            r#"{name:"T",id:"e843a1f4-0000-0001-0000-000200000003"}"#,
        )
        .unwrap()
        .0;
        assert_eq!(
            super::profile_uuid_nbt(&text_id),
            Some(u128::from_str_radix("e843a1f4000000010000000200000003", 16).unwrap())
        );
    }

    /// `PlayerSkin.Patch.MAP_CODEC` on NBT: each field decodes on its own
    /// (`Identifier.CODEC` for the textures, exactly `slim`/`wide` for the
    /// model), and a malformed field drops without taking its valid
    /// siblings — or the rest of the profile — with it.
    #[test]
    fn a_malformed_patch_field_drops_only_itself_in_nbt() {
        use horizon_core::nbt::Tag;
        let string = |s: &str| Tag::String(s.into());
        let valid = Tag::compound([
            ("texture", string("entity/player/steve")),
            ("cape", string("minecraft:cape/hero")),
            ("elytra", string("mod:elytra/wing")),
            ("model", string("slim")),
        ]);
        assert_eq!(
            super::profile_patch_nbt(&valid),
            super::ProfilePatch {
                texture: Some("minecraft:entity/player/steve".into()),
                cape: Some("minecraft:cape/hero".into()),
                elytra: Some("mod:elytra/wing".into()),
                slim: Some(true),
            }
        );
        assert_eq!(
            super::profile_texture_nbt(&valid).as_deref(),
            Some("minecraft:entity/player/steve")
        );
        // An uppercase path, a space in the cape and an unknown model each
        // drop alone; the valid elytra survives.
        let mixed = Tag::compound([
            ("texture", string("minecraft:Path")),
            ("cape", string("minecraft:bad cape")),
            ("elytra", string("mod:elytra/wing")),
            ("model", string("bogus")),
        ]);
        assert_eq!(
            super::profile_patch_nbt(&mixed),
            super::ProfilePatch {
                texture: None,
                cape: None,
                elytra: Some("mod:elytra/wing".into()),
                slim: None,
            }
        );
        assert_eq!(super::profile_texture_nbt(&mixed), None);
        // The `..` namespace, a second colon and non-string fields are
        // malformed; `wide` still decodes beside a bad texture, and the
        // legacy services id `default` is not a model codec name.
        let bad = Tag::compound([
            ("texture", string("..:x")),
            ("cape", string("ns:path:extra")),
            ("elytra", Tag::Int(3)),
            ("model", string("wide")),
        ]);
        assert_eq!(
            super::profile_patch_nbt(&bad),
            super::ProfilePatch {
                texture: None,
                cape: None,
                elytra: None,
                slim: Some(false),
            }
        );
        for model in ["default", "SLIM"] {
            let profile = Tag::compound([("model", string(model))]);
            assert_eq!(super::profile_patch_nbt(&profile).slim, None, "{model}");
        }
        let numeric_model = Tag::compound([("model", Tag::Int(0))]);
        assert_eq!(super::profile_patch_nbt(&numeric_model).slim, None);
    }

    /// The JSON head-profile form decodes the same patch, and `head_skin`
    /// applies it per field: a bad model never stops a good texture, and a
    /// malformed texture falls back to the profile's default skin.
    #[test]
    fn a_malformed_patch_field_drops_only_itself_in_json() {
        assert_eq!(
            super::profile_patch_json(&serde_json::json!({
                "texture": "dloppi:companion",
                "cape": "BAD!!:cape",
                "model": "default",
            })),
            super::ProfilePatch {
                texture: Some("dloppi:companion".into()),
                cape: None,
                elytra: None,
                slim: None,
            }
        );
        assert_eq!(
            super::profile_patch_json(&serde_json::Value::String("Notch".into())),
            super::ProfilePatch::default()
        );
        let mut resolver = super::Resolver::new();
        let mut downloads = super::Downloader::new(std::env::temp_dir().join("horizon-test-skins"));
        let profile =
            serde_json::json!({"texture": "minecraft:entity/player/steve", "model": "bogus"});
        assert_eq!(
            super::head_skin(&profile, &mut resolver, &mut downloads, |location| {
                location == "entity/player/steve"
            }),
            "entity/player/steve"
        );
        let profile = serde_json::json!({"texture": "minecraft:Bad Path"});
        assert_eq!(
            super::head_skin(&profile, &mut resolver, &mut downloads, |_| true),
            crate::tab_list::default_skin(0)
        );
    }

    #[test]
    fn face_skin_returns_default_until_uploaded_to_atlas() {
        let uuid: u128 = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210;
        let default = crate::tab_list::default_skin(uuid);
        let textures_b64 = "eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYzEyMyJ9fX0=";
        let location = super::skin_location("abc123");

        let mut resolver = super::Resolver::new();
        let mut downloads =
            super::Downloader::new(std::env::temp_dir().join("horizon-test-face-skin"));

        // 1. Profile lookup pending -> default skin.
        resolver.entries.insert(
            super::NameOrId::Id(uuid),
            super::Entry {
                touched: std::time::Instant::now(),
                resolved: None,
                skin: None,
            },
        );
        assert_eq!(
            super::face_skin(uuid, &mut resolver, &mut downloads, |_| true),
            default
        );

        // 2. Profile resolved, skin download pending -> default skin.
        resolver.entries.insert(
            super::NameOrId::Id(uuid),
            super::Entry {
                touched: std::time::Instant::now(),
                resolved: Some(Some(super::ResolvedProfile {
                    id: uuid,
                    name: "Tester".into(),
                    properties: vec![("textures".into(), textures_b64.into(), None)],
                })),
                skin: None,
            },
        );
        downloads.states.insert(
            (super::Kind::Skin, "abc123".into()),
            super::Download::Pending,
        );
        assert_eq!(
            super::face_skin(uuid, &mut resolver, &mut downloads, |_| true),
            default
        );

        // 3. Skin downloaded, not yet in atlas -> default skin.
        downloads
            .states
            .insert((super::Kind::Skin, "abc123".into()), super::Download::Ready);
        assert_eq!(
            super::face_skin(uuid, &mut resolver, &mut downloads, |_| false),
            default
        );

        // 4. Skin in atlas -> returns skins/<sha1> and marks it drawn.
        assert_eq!(
            super::face_skin(uuid, &mut resolver, &mut downloads, |loc| loc == location),
            location
        );
        assert!(downloads.take_drawn().contains(&location));
    }

    #[test]
    fn face_skin_paces_new_lookups_through_the_mod_budget() {
        let uuid: u128 = 0xfedc_ba98_7654_3210_0123_4567_89ab_cdef;
        let mut resolver = super::Resolver::new();
        // Exhaust the minute's mod budget; the refill timestamp is pushed out
        // so no slot is earned back during the call.
        resolver.lookups = 0;
        resolver.last_lookup_refill = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let mut downloads =
            super::Downloader::new(std::env::temp_dir().join("horizon-test-face-skin-paced"));

        assert_eq!(
            super::face_skin(uuid, &mut resolver, &mut downloads, |_| true),
            crate::tab_list::default_skin(uuid)
        );
        // Paced pending answers are not cached (a later call retries once a
        // slot frees) and no fetch is started on the game's slot.
        assert!(!resolver.entries.contains_key(&super::NameOrId::Id(uuid)));
        assert_eq!(resolver.lookups, 0);
    }

    #[test]
    fn base64_and_texture_hash() {
        assert_eq!(base64_decode("aGk=").unwrap(), b"hi");
        assert_eq!(base64_decode("aGk").unwrap(), b"hi");
        assert!(base64_decode("a").is_none());
        assert!(base64_decode("aGk=x").is_none());
        assert_eq!(
            texture_hash("http://textures.minecraft.net/texture/abc.png?x=1").unwrap(),
            "abc"
        );
    }

    /// `SkinManager.registerTextures` waits on the skin, cape and elytra
    /// together (`CompletableFuture.allOf`): a cape or elytra that cannot be
    /// fetched, or whose URL has no hash, fails the profile, and the player
    /// shows the default skin, as the skin's own failure does.
    #[test]
    fn a_failed_cape_or_elytra_shows_the_default_skin() {
        let textures = super::Textures {
            skin: Some("https://textures.minecraft.net/texture/skin1".into()),
            cape: Some("https://textures.minecraft.net/texture/cape1".into()),
            elytra: Some("https://textures.minecraft.net/texture/elytra1".into()),
            signed: true,
            slim: false,
        };
        let all_ready = super::lookup(&textures, true, |_, _| super::Download::Ready);
        assert_eq!(all_ready, Some(Some(super::skin_location("skin1"))));
        for failing in [super::Kind::Skin, super::Kind::Cape, super::Kind::Elytra] {
            let skin = super::lookup(&textures, true, |kind, _| {
                if kind == failing {
                    super::Download::Failed
                } else {
                    super::Download::Ready
                }
            });
            assert_eq!(skin, None, "{failing:?} failed");
        }
        let bad_cape_url = super::Textures {
            cape: Some("no-scheme".into()),
            ..textures.clone()
        };
        assert_eq!(
            super::lookup(&bad_cape_url, true, |_, _| super::Download::Ready),
            None
        );
    }

    /// `SharedConstants.DEBUG_DEFAULT_SKIN_OVERRIDE`: gated on debug being enabled
    /// (`MC_DEBUG_ENABLED`), the flag property present and empty or `true` as
    /// `Boolean.parseBoolean` reads it; under it the lookup shows the whole default
    /// skin even with every download ready.
    #[test]
    fn the_debug_default_skin_override_forces_the_default_skin() {
        assert!(!super::debug_flag(None, Some("true")));
        assert!(!super::debug_flag(Some("false"), Some("true")));
        assert!(super::debug_flag(Some("true"), Some("")));
        assert!(super::debug_flag(Some("TRUE"), Some("True")));
        assert!(!super::debug_flag(Some("true"), Some("false")));
        assert!(!super::debug_flag(Some("true"), None));
        let textures = super::Textures {
            skin: Some("https://textures.minecraft.net/texture/skin1".into()),
            cape: Some("https://textures.minecraft.net/texture/cape1".into()),
            signed: true,
            slim: false,
            ..Default::default()
        };
        assert_eq!(
            super::lookup_with(&textures, true, |_, _| super::Download::Ready, true),
            None
        );
        assert_eq!(
            super::lookup_with(&textures, true, |_, _| super::Download::Ready, false),
            Some(Some(super::skin_location("skin1")))
        );
    }

    /// Authlib's property check with a test RSA key: its own signature over
    /// the value verifies (`SHA1withRSA`), a signature over anything else
    /// or unreadable base64 is invalid, no signature is unsigned, and no
    /// keys vouch for nothing.
    #[test]
    fn a_textures_signature_verifies_against_the_property_keys() {
        use base64::Engine;
        use horizon_protocol::rsa::RsaPrivateKey;
        let key = RsaPrivateKey::generate(1024).unwrap();
        let value = super::pack(&super::Textures {
            skin: Some("https://textures.minecraft.net/texture/skin1".into()),
            cape: Some("https://textures.minecraft.net/texture/cape1".into()),
            ..super::Textures::default()
        });
        let sign = |payload: &str| {
            base64::engine::general_purpose::STANDARD
                .encode(key.sign(SignatureHash::Sha1, payload.as_bytes()).unwrap())
        };
        let valid = sign(&value);
        let keys = [key.public.clone()];
        assert_eq!(
            super::verify_property(&value, Some(&valid), &keys),
            super::Signature::Signed
        );
        assert_eq!(
            super::verify_property(&value, Some(&sign("forged")), &keys),
            super::Signature::Invalid
        );
        assert_eq!(
            super::verify_property(&value, Some("not base64!"), &keys),
            super::Signature::Invalid
        );
        assert_eq!(
            super::verify_property(&value, None, &keys),
            super::Signature::Unsigned
        );
        assert_eq!(
            super::verify_property(&value, Some(&valid), &[]),
            super::Signature::Invalid
        );
        // The resolved-profile form carries the verified state, not presence.
        let profile = super::ResolvedProfile {
            id: 7,
            name: "Notch".into(),
            properties: vec![("textures".into(), value.clone(), Some(valid.clone()))],
        };
        assert_eq!(
            profile.textures(&keys),
            Some((value.clone(), super::Signature::Signed))
        );
        let forged = super::ResolvedProfile {
            properties: vec![("textures".into(), value.clone(), Some(sign("forged")))],
            ..profile
        };
        assert_eq!(
            forged.textures(&keys),
            Some((value, super::Signature::Invalid))
        );
    }

    /// The remembered answer belongs to the keys that gave it: other keys judge the same
    /// property afresh, both ways.
    #[test]
    fn a_remembered_signature_does_not_outlive_its_keys() {
        use base64::Engine;
        use horizon_protocol::rsa::RsaPrivateKey;
        let key = RsaPrivateKey::generate(1024).unwrap();
        let other = RsaPrivateKey::generate(1024).unwrap();
        let signature = base64::engine::general_purpose::STANDARD
            .encode(key.sign(SignatureHash::Sha1, b"value").unwrap());
        let key_again = key.public.clone();
        for (keys, expected) in [
            (vec![], super::Signature::Invalid),
            (vec![key.public.clone()], super::Signature::Signed),
            (vec![other.public.clone()], super::Signature::Invalid),
            (vec![other.public, key.public], super::Signature::Signed),
        ] {
            for _ in 0..2 {
                assert_eq!(
                    super::verify_property("value", Some(&signature), &keys),
                    expected
                );
            }
        }
        // A repeated question is answered from memory, without asking RSA again: plant an
        // answer the check never gives for a signed property, and it comes back.
        let keys = [key_again];
        let ask = || super::verify_property("value", Some(&signature), &keys);
        assert_eq!(ask(), super::Signature::Signed);
        super::VERIFIED.with_borrow_mut(|(_, known)| {
            let asked = ("value".to_owned(), signature.clone());
            assert_eq!(known.get(&asked), Some(&super::Signature::Signed));
            known.remember(asked, super::Signature::Unsigned, 0);
        });
        assert_eq!(ask(), super::Signature::Unsigned);
    }

    /// A remote profile whose `textures` signature the property keys do not
    /// vouch for resolves to the default skin under a secure lookup, while
    /// the same payload validly signed resolves whole.
    #[test]
    fn a_forged_textures_signature_resolves_to_the_default_skin() {
        use base64::Engine;
        use horizon_protocol::rsa::RsaPrivateKey;
        let key = RsaPrivateKey::generate(1024).unwrap();
        let other = RsaPrivateKey::generate(1024).unwrap();
        let value = super::pack(&super::Textures {
            skin: Some("https://textures.minecraft.net/texture/skin1".into()),
            ..super::Textures::default()
        });
        let encode = |payload: &[u8]| base64::engine::general_purpose::STANDARD.encode(payload);
        // Signed by another key entirely: presence alone used to count.
        let forged = encode(&other.sign(SignatureHash::Sha1, value.as_bytes()).unwrap());
        let valid = encode(&key.sign(SignatureHash::Sha1, value.as_bytes()).unwrap());
        for (signature, expected) in [
            (valid.as_str(), Some(Some(super::skin_location("skin1")))),
            (forged.as_str(), None),
        ] {
            let state =
                super::verify_property(&value, Some(signature), std::slice::from_ref(&key.public));
            let textures = super::unpack(&value, state, &super::TEXTURE_URIS);
            assert_eq!(
                super::lookup(&textures, true, |_, _| super::Download::Ready),
                expected
            );
        }
    }

    /// A set naming only a cape (or only an elytra) resolves with no skin
    /// URL: the caller falls back to the UUID-default body, and the cape
    /// the set names still applies.
    #[test]
    fn a_cape_only_set_falls_back_to_the_default_body() {
        for textures in [
            super::Textures {
                cape: Some("https://textures.minecraft.net/texture/cape1".into()),
                signed: true,
                ..super::Textures::default()
            },
            super::Textures {
                elytra: Some("https://textures.minecraft.net/texture/elytra1".into()),
                signed: true,
                ..super::Textures::default()
            },
        ] {
            assert_eq!(
                super::lookup(&textures, true, |_, _| super::Download::Ready),
                Some(None)
            );
        }
        let cape_only = super::Textures {
            cape: Some("https://textures.minecraft.net/texture/cape1".into()),
            signed: true,
            ..super::Textures::default()
        };
        assert_eq!(super::cape(&cape_only), Some(super::cape_location("cape1")));
        // Still nothing while the cape itself is not downloaded.
        assert_eq!(
            super::lookup(&cape_only, true, |kind, _| {
                if kind == super::Kind::Cape {
                    super::Download::Pending
                } else {
                    super::Download::Ready
                }
            }),
            None
        );
    }

    /// A 1x1 PNG of `rgba`.
    fn png(rgba: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&rgba).unwrap();
        writer.finish().unwrap();
        out
    }

    #[test]
    fn resource_reload_replaces_pixels_and_drops_queued_old_generation_images() {
        use horizon_assets::resource_source::{Resource, ResourceSource};
        let source = |color| {
            ResourceSource::indexed(std::collections::BTreeMap::from([(
                "assets/example/textures/player.png".into(),
                Resource::bytes(png(color)),
            )]))
        };
        let cache = std::env::temp_dir().join(format!(
            "horizon-resource-skin-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut downloads = super::Downloader::new(cache.clone());
        downloads.set_resource_root(source([255, 0, 0, 255]));
        downloads.resource("patch/player", "example", "player");
        assert_eq!(
            &downloads.image("patch/player").unwrap()[..4],
            [255, 0, 0, 255]
        );
        assert_eq!(downloads.ready.len(), 1);
        downloads.set_resource_root(source([0, 0, 255, 255]));
        assert!(downloads.image("patch/player").is_none());
        assert!(downloads.ready.is_empty());
        assert!(!downloads.queued.contains("patch/player"));
        downloads.resource("patch/player", "example", "player");
        let ready = downloads.take_ready();
        assert_eq!(ready.len(), 1);
        assert_eq!(&ready[0].1[..4], [0, 0, 255, 255]);
        assert!(
            !cache.exists(),
            "resource images never enter the URL download cache"
        );
    }

    /// A downloaded body reaches the disk cache only if it decodes; a broken
    /// cached file is fetched again and replaced. A failed fetch writes nothing.
    #[test]
    fn the_texture_cache_holds_only_what_decodes() {
        let root =
            std::env::temp_dir().join(format!("horizon-test-skin-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let body = png([7, 8, 9, 255]);
        let file = root.join("ab").join("abcdef");
        let load = |fetched: Option<&[u8]>| {
            let fetched = fetched.map(<[u8]>::to_vec);
            super::Downloader::load_texture(
                &root,
                super::Kind::Elytra,
                "abcdef",
                "https://example/texture/abc.png",
                |_| fetched.clone(),
            )
        };
        assert_eq!(load(Some(&body)), Some(vec![7, 8, 9, 255]));
        assert_eq!(std::fs::read(&file).unwrap(), body);
        // From then on the cache answers; no fetch is needed.
        assert_eq!(load(None), Some(vec![7, 8, 9, 255]));
        // A broken file is fetched again and replaced, not kept.
        std::fs::write(&file, b"<html>not a png</html>").unwrap();
        assert_eq!(load(Some(&body)), Some(vec![7, 8, 9, 255]));
        assert_eq!(std::fs::read(&file).unwrap(), body);
        // A body that does not decode is not cached at all.
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(load(Some(b"<html>not a png</html>")), None);
        assert!(!file.exists());
    }

    fn wait_state(
        d: &mut super::Downloader,
        kind: super::Kind,
        url: &str,
        want: super::Download,
    ) -> super::Download {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let state = d.state(kind, url);
            if state == want || std::time::Instant::now() > deadline {
                return state;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// A texture download that failed is tried again after the wait, instead of
    /// pinning the player to the default skin for the rest of the session.
    #[test]
    #[ignore = "daily"]
    fn a_failed_download_is_retried_after_the_wait() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let body = png([1, 2, 3, 4]);
        let served = std::sync::Arc::new(AtomicUsize::new(0));
        let count = served.clone();
        std::thread::spawn(move || {
            for (i, stream) in listener.incoming().take(2).enumerate() {
                let mut stream = stream.unwrap();
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                reader.read_line(&mut line).unwrap();
                while reader.read_line(&mut String::new()).unwrap() > 2 {}
                count.fetch_add(1, Ordering::SeqCst);
                if i == 0 {
                    stream
                        .write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .unwrap();
                } else {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    stream.write_all(head.as_bytes()).unwrap();
                    stream.write_all(&body).unwrap();
                }
            }
        });
        let root =
            std::env::temp_dir().join(format!("horizon-test-skin-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut d = super::Downloader::new(root);
        let url = format!("{base}/texture/retry.png");
        assert_eq!(d.state(super::Kind::Elytra, &url), super::Download::Pending);
        assert_eq!(
            wait_state(&mut d, super::Kind::Elytra, &url, super::Download::Failed),
            super::Download::Failed
        );
        // Within the wait the failure stands: no request goes out.
        assert_eq!(d.state(super::Kind::Elytra, &url), super::Download::Failed);
        assert_eq!(served.load(Ordering::SeqCst), 1);
        // After it, the download is started again and takes the good answer.
        d.retry_after = std::time::Duration::ZERO;
        assert_eq!(d.state(super::Kind::Elytra, &url), super::Download::Pending);
        assert_eq!(
            wait_state(&mut d, super::Kind::Elytra, &url, super::Download::Ready),
            super::Download::Ready
        );
        assert_eq!(served.load(Ordering::SeqCst), 2);
    }
}

#[cfg(test)]
mod download_bound_tests {
    use super::{Bounds, Download, Downloader, Kind};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn downloader(name: &str, bounds: Bounds, fetch: fn(&str) -> Option<Vec<u8>>) -> Downloader {
        let root =
            std::env::temp_dir().join(format!("horizon-test-skin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut d = Downloader::new(root);
        d.fetch = fetch;
        d.bounds = bounds;
        d
    }

    fn url(i: usize) -> String {
        format!("https://textures.example/texture/skin{i:05}")
    }

    /// Asks again until the texture's download has settled.
    fn wait(d: &mut Downloader, url: &str) -> Download {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let state = d.state(Kind::Skin, url);
            if state != Download::Pending || std::time::Instant::now() > deadline {
                return state;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    static RUNNING: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);
    /// How many gated fetches may finish: the test, not the clock, decides when one ends. One gate
    /// per test, since tests run side by side.
    struct Gate(std::sync::Mutex<usize>, std::sync::Condvar);
    impl Gate {
        const fn new() -> Self {
            Self(std::sync::Mutex::new(0), std::sync::Condvar::new())
        }
        fn permit(&self, count: usize) {
            *self.0.lock().unwrap() += count;
            self.1.notify_all();
        }
        fn pass(&self) {
            *self
                .1
                .wait_while(self.0.lock().unwrap(), |p| *p == 0)
                .unwrap() -= 1;
        }
    }
    static THREADS: Gate = Gate::new();
    static DUE: Gate = Gate::new();

    /// A fetch that ends only when the test grants it a permit, and counts how many run at once.
    fn gated_failure(_: &str) -> Option<Vec<u8>> {
        let now = RUNNING.fetch_add(1, Ordering::SeqCst) + 1;
        PEAK.fetch_max(now, Ordering::SeqCst);
        THREADS.pass();
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        None
    }

    /// The same, not counted: tests run side by side, and the count is another test's.
    fn sleepy_failure(_: &str) -> Option<Vec<u8>> {
        std::thread::sleep(std::time::Duration::from_millis(20));
        None
    }

    /// A tab list of 60 players names 60 textures at once: no more than the bound run together,
    /// a waiting one starts only once a running one has finished, and every one ends. Every frame
    /// asks again. No fetch ends before the test lets it, so nothing here depends on timing.
    #[test]
    fn downloads_run_a_few_at_a_time_and_the_late_ones_start_later() {
        let bounds = Bounds {
            states: 4096,
            resources: 4096,
            downloads: 4,
        };
        let mut d = downloader("threads", bounds, gated_failure);
        let urls: Vec<String> = (0..60).map(url).collect();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        // Asked all at once: four started, and the others were not even recorded.
        let states: Vec<Download> = urls.iter().map(|u| d.state(Kind::Skin, u)).collect();
        assert!(states.iter().all(|s| *s == Download::Pending));
        assert_eq!(d.in_flight, 4);
        assert_eq!(d.states.len(), 4);
        // One finishes: its place is free, and nothing new started on its own.
        THREADS.permit(1);
        while d.in_flight == 4 {
            assert!(
                std::time::Instant::now() < deadline,
                "the permitted fetch never ended"
            );
            d.state(Kind::Skin, &urls[0]);
            std::thread::yield_now();
        }
        assert_eq!(d.in_flight, 3);
        assert_eq!(d.states.len(), 4);
        // The next texture asked takes that place, and only that one.
        let states: Vec<Download> = urls.iter().map(|u| d.state(Kind::Skin, u)).collect();
        assert_eq!(d.in_flight, 4);
        assert_eq!(d.states.len(), 5);
        assert_eq!(states.iter().filter(|s| **s == Download::Failed).count(), 1);
        // The rest may finish: each frame starts the waiting ones as places come free.
        THREADS.permit(usize::MAX / 2);
        loop {
            let states: Vec<Download> = urls.iter().map(|u| d.state(Kind::Skin, u)).collect();
            if states.iter().all(|s| *s == Download::Failed) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{} still pending",
                states.iter().filter(|s| **s == Download::Pending).count()
            );
            std::thread::yield_now();
        }
        assert!(
            PEAK.load(Ordering::SeqCst) <= 4,
            "{}",
            PEAK.load(Ordering::SeqCst)
        );
        assert_eq!(d.states.len(), 60);
        assert_eq!(d.in_flight, 0);
    }

    /// More textures than `states` holds: the map keeps to its bound, the oldest settled ones go
    /// (and their failure time with them), and one that went is asked again as a new texture.
    #[test]
    fn the_states_keep_to_their_bound_and_drop_the_oldest() {
        let bounds = Bounds {
            states: 8,
            resources: 4096,
            downloads: 16,
        };
        let mut d = downloader("states", bounds, |_| None);
        for i in 0..40 {
            let u = url(i);
            assert_eq!(wait(&mut d, &u), Download::Failed, "{i}");
            assert!(d.states.len() <= 8 && d.state_order.len() == d.states.len());
            assert!(d.failed.len() <= 8);
        }
        let kept: Vec<usize> = (0..40)
            .filter(|i| {
                d.states
                    .contains_key(&(Kind::Skin, super::texture_hash(&url(*i)).unwrap()))
            })
            .collect();
        assert_eq!(kept, (32..40).collect::<Vec<_>>());
        // The first one went: asked again, it starts again (and fails again).
        assert_eq!(d.state(Kind::Skin, &url(0)), Download::Pending);
        assert_eq!(d.in_flight, 1);
    }

    /// A fetch that panics, as a decoder can on a body a server chose.
    fn panicking(_: &str) -> Option<Vec<u8>> {
        panic!("a fetch that panics, on purpose");
    }

    /// A thread that panics before it answers still gives its place back: with two places and six
    /// textures whose fetch panics, every one settles as failed instead of the places staying
    /// taken for good.
    #[test]
    fn a_download_that_panics_gives_its_place_back() {
        let bounds = Bounds {
            states: 4096,
            resources: 4096,
            downloads: 2,
        };
        let mut d = downloader("panics", bounds, panicking);
        for i in 0..6 {
            assert_eq!(wait(&mut d, &url(i)), Download::Failed, "{i}");
        }
        assert_eq!(d.in_flight, 0);
        assert_eq!(d.states.len(), 6);
    }

    /// A fetch that ends only when the test lets it, so the test asks between its start and end.
    fn due_failure(_: &str) -> Option<Vec<u8>> {
        DUE.pass();
        None
    }

    /// A failure whose wait is over is retried like a new texture: not while every place is taken
    /// (it keeps answering `Failed`, and starts nothing), and as soon as one is free.
    #[test]
    fn a_failure_that_is_due_waits_for_a_free_place() {
        let bounds = Bounds {
            states: 4096,
            resources: 4096,
            downloads: 1,
        };
        let mut d = downloader("due", bounds, due_failure);
        let wait_time = d.retry_after;
        DUE.permit(1);
        assert_eq!(wait(&mut d, &url(0)), Download::Failed);
        // Another texture takes the only place; the first one's retry becomes due but has to wait.
        assert_eq!(d.state(Kind::Skin, &url(1)), Download::Pending);
        d.retry_after = std::time::Duration::ZERO;
        assert_eq!(d.state(Kind::Skin, &url(0)), Download::Failed);
        assert_eq!(d.in_flight, 1);
        d.retry_after = wait_time;
        DUE.permit(1);
        assert_eq!(wait(&mut d, &url(1)), Download::Failed);
        // The place is free: the retry starts.
        d.retry_after = std::time::Duration::ZERO;
        assert_eq!(d.state(Kind::Skin, &url(0)), Download::Pending);
        assert_eq!(d.in_flight, 1);
        DUE.permit(1);
    }

    /// A texture that is running is never the one dropped, however many settle behind it.
    #[test]
    fn a_running_download_keeps_its_place_in_the_states() {
        let bounds = Bounds {
            states: 2,
            resources: 4096,
            downloads: 16,
        };
        let mut d = downloader("running", bounds, sleepy_failure);
        assert_eq!(d.state(Kind::Skin, &url(0)), Download::Pending);
        for i in 1..6 {
            d.set_state((Kind::Cape, format!("settled{i}")), Download::Ready);
        }
        assert_eq!(
            d.states
                .get(&(Kind::Skin, super::texture_hash(&url(0)).unwrap())),
            Some(&Download::Pending)
        );
        assert!(d.states.len() <= 3);
        assert_eq!(wait(&mut d, &url(0)), Download::Failed);
    }

    /// `resources` keeps to its bound too: a server's `texture` ids, one for each unique one, no
    /// longer pile up, and one that was dropped is read from the packs again.
    #[test]
    fn the_resource_textures_keep_to_their_bound() {
        let bounds = Bounds {
            states: 4096,
            resources: 8,
            downloads: 16,
        };
        let mut d = downloader("resources", bounds, |_| None);
        for i in 0..40 {
            d.resource(&format!("patch/n/{i}"), "n", &format!("t{i}"));
            assert!(d.resources.len() <= 8 && d.resource_order.len() == d.resources.len());
        }
        let kept: Vec<usize> = (0..40)
            .filter(|i| d.resources.contains_key(&format!("patch/n/{i}")))
            .collect();
        assert_eq!(kept, (32..40).collect::<Vec<_>>());
        // Forgetting one by hand (as `again` does) leaves no stale key behind.
        d.forget_resource("patch/n/35");
        assert_eq!(d.resource_order.len(), d.resources.len());
        assert!(!d.resource_order.iter().any(|l| l == "patch/n/35"));
        // New packs start the count over.
        d.set_resource_root(horizon_assets::resource_source::ResourceSource::directory(
            std::env::temp_dir(),
        ));
        assert!(d.resources.is_empty() && d.resource_order.is_empty());
    }

    #[test]
    fn base64_decode_allows_java_nonzero_trailing_bits() {
        // Canonical base64 of b"f" is "Zg==" (low 4 bits of 'g' are 0).
        // Replacing 'g' (32 = 0b10_0000) with 'v' (47 = 0b10_1111) sets all 4 trailing bits;
        // java.util.Base64.getDecoder().decode ignores them and yields b"f".
        assert_eq!(
            super::base64_decode("Zv==").as_deref(),
            Some(b"f".as_slice())
        );
        assert_eq!(super::base64_decode("Zv").as_deref(), Some(b"f".as_slice()));
        // Java rejects incomplete padding whenever '=' is present.
        assert_eq!(super::base64_decode("Zv="), None);
        assert_eq!(super::base64_decode("Zg="), None);

        // A real textures JSON payload whose trailing bits are nonzero still unpacks the skin URL.
        let json =
            r#"{"textures":{"SKIN":{"url":"https://textures.minecraft.net/texture/abcdef"}}}"#;
        assert_eq!(json.len() % 3, 2);
        use base64::{Engine, engine::general_purpose::STANDARD};
        let mut bytes = STANDARD.encode(json.as_bytes()).into_bytes();
        assert_eq!(bytes.last(), Some(&b'='));
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let last_sym_idx = bytes.len() - 2;
        let val = alphabet
            .iter()
            .position(|&b| b == bytes[last_sym_idx])
            .unwrap();
        // Flip the 2 unused low bits to nonzero (0b11).
        bytes[last_sym_idx] = alphabet[val | 0b11];
        let encoded = String::from_utf8(bytes).unwrap();
        assert!(STANDARD.decode(&encoded).is_err());

        let textures = super::unpack(&encoded, super::Signature::Signed, &super::TEXTURE_URIS);
        assert_eq!(
            textures.skin.as_deref(),
            Some("https://textures.minecraft.net/texture/abcdef")
        );
    }
}

#[cfg(test)]
mod processor_tests {
    use super::*;

    struct Answer(Option<usize>);
    impl mod_api::SkinProcessor for Answer {
        fn process(&self, _: u32, _: u32, _: &[u8]) -> Option<Vec<u8>> {
            self.0.map(|len| vec![7u8; len])
        }
    }
    struct Panics(Arc<AtomicUsize>);
    impl mod_api::SkinProcessor for Panics {
        fn process(&self, _: u32, _: u32, _: &[u8]) -> Option<Vec<u8>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            panic!("a broken processor")
        }
    }
    fn processor(p: impl mod_api::SkinProcessor) -> Processor {
        Processor {
            processor: Arc::new(p),
            failed: Default::default(),
        }
    }

    /// The download worker that asks a processor can enter a wasm guest.
    #[test]
    fn a_processor_is_asked_on_a_guest_sized_stack() {
        struct Stack;
        impl mod_api::SkinProcessor for Stack {
            fn process(&self, _: u32, _: u32, _: &[u8]) -> Option<Vec<u8>> {
                horizon_guest_stack::check_current()
                    .is_ok()
                    .then(|| vec![9u8; 64 * 64 * 4])
            }
        }
        register_skin_processors(vec![Arc::new(Stack)]);
        let root = std::env::temp_dir().join(format!("horizon-skin-stack-{}", std::process::id()));
        let mut d = Downloader::new(root.clone());
        d.fetch = |_| {
            let mut png = Vec::new();
            let mut encoder = png::Encoder::new(&mut png, 128, 128);
            encoder.set_color(png::ColorType::Rgba);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[255; 128 * 128 * 4])
                .unwrap();
            Some(png)
        };
        let url = "https://textures.minecraft.net/texture/hd";
        for _ in 0..500 {
            if d.state(Kind::Skin, url) != Download::Pending {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(d.state(Kind::Skin, url), Download::Ready);
        std::fs::remove_dir_all(root).ok();
    }

    /// A refused skin goes to the processors in order: an answer of another length is ignored, one
    /// that panics is asked no more, and the first 64×64 answer is the skin.
    #[test]
    fn the_first_full_answer_wins_and_a_panicking_processor_is_dropped() {
        let panicked = Arc::<AtomicUsize>::default();
        let processors = [
            processor(Answer(Some(10))),
            processor(Panics(panicked.clone())),
            processor(Answer(Some(64 * 64 * 4))),
            processor(Answer(Some(64 * 64 * 4 + 4))),
        ];
        let hd = vec![0u8; 128 * 128 * 4];
        let image = processed(&processors, 128, 128, &hd).unwrap();
        assert_eq!(image.len(), 64 * 64 * 4);
        assert_eq!(panicked.load(Ordering::Relaxed), 1);
        assert!(processed(&processors[..2], 128, 128, &hd).is_none());
        // the second skin was not offered to the one that panicked
        assert_eq!(panicked.load(Ordering::Relaxed), 1);
        // a vanilla-sized skin never reaches them
        assert!(process_skin(64, 64, &vec![0u8; 64 * 64 * 4]).is_some());
    }

    #[test]
    fn oversized_skin_and_cape_headers_are_rejected_before_decoding() {
        let huge = crate::hud::claimed_size_png(16_384, 16_384);
        assert!(!png_shape_allowed(&huge, true));
        assert!(!png_shape_allowed(&huge, false));
        assert!(decode_checked(&huge, true).is_err());
        assert!(decode_checked(&huge, false).is_err());
        assert!(!png_shape_allowed(
            &crate::hud::claimed_size_png(65, 64),
            true
        ));
        assert!(!png_shape_allowed(
            &crate::hud::claimed_size_png(MAX_SKIN_IMAGE_SIDE + 1, 64),
            false
        ));
        assert!(png_shape_allowed(
            &crate::hud::claimed_size_png(64, 32),
            true
        ));
        assert!(png_shape_allowed(
            &crate::hud::claimed_size_png(64, 64),
            true
        ));
        assert!(png_shape_allowed(
            &crate::hud::claimed_size_png(22, 17),
            false
        ));
        assert!(png_shape_allowed(
            &crate::hud::claimed_size_png(MAX_SKIN_IMAGE_SIDE, MAX_SKIN_IMAGE_SIDE),
            false
        ));
        let root =
            std::env::temp_dir().join(format!("horizon-oversized-skin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let file = root.join("huge.png");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&file, &huge).unwrap();
        assert!(read_offline_skin(&file, "classic").is_err());
        assert!(
            Downloader::load_texture(
                &root,
                Kind::Cape,
                "abcdef",
                "https://example/cape.png",
                |_| Some(huge.clone()),
            )
            .is_none()
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
