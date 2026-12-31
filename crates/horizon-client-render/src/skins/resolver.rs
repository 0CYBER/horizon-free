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
