use super::*;

/// Insert or replace a key of a compound tag.
pub(crate) fn put(tag: &mut Tag, key: &str, value: Tag) {
    if let Tag::Compound(map) = tag {
        map.insert(key.into(), value);
    }
}
/// `LivingEntity`'s save keys for its impulse context: the grace time before the
/// context may end, and the impact point fall damage is measured from.
pub const IMPULSE_GRACE_KEY: &str = "current_impulse_context_reset_grace_time";
pub const IMPACT_POS_KEY: &str = "current_explosion_impact_pos";
/// `LivingEntity.readAdditionalSaveData`: `getIntOr(IMPULSE_GRACE_KEY, 0)` and
/// `read(IMPACT_POS_KEY, Vec3.CODEC).orElse(null)`, from a saved player compound.
pub fn saved_impulse(tag: Option<&Tag>) -> horizon_world::living_fall::ImpulseContext {
    let tag = tag.filter(|t| matches!(t, Tag::Compound(_)));
    horizon_world::living_fall::ImpulseContext {
        reset_grace_time: tag
            .and_then(|t| number(t.get(IMPULSE_GRACE_KEY)))
            .unwrap_or(0) as i32,
        impact_position: tag
            .and_then(|t| read_doubles::<3>(t.get(IMPACT_POS_KEY)))
            .map(|[x, y, z]| horizon_core::geometry::Vec3::new(x, y, z)),
    }
}
pub(super) fn compound_or_empty(tag: Option<Tag>) -> Tag {
    match tag {
        Some(t @ Tag::Compound(_)) => t,
        _ => Tag::Compound(Compound::new()),
    }
}

/// A random (version 4) UUID as vanilla's four-int form.
///
/// Every call gets its own: the generator is seeded once from the clock and
/// the process, then each call takes the next step of one shared counter. A
/// seed from the clock alone repeats within its resolution (a microsecond on
/// macOS): a pack of mobs generated together all had the same UUID, and a
/// vanilla client keeps only one entity per UUID (the rest never moved).
pub fn random_uuid() -> [i32; 4] {
    static NEXT: OnceLock<AtomicU64> = OnceLock::new();
    let next = NEXT.get_or_init(|| {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        AtomicU64::new(t ^ (std::process::id() as u64).rotate_left(32))
    });
    // SplitMix64: distinct steps give distinct outputs.
    let split = || {
        let mut z = next
            .fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed)
            .wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let (a, b) = (split(), split());
    let a = (a & !0xF000) | 0x4000;
    let b = (b & !(0xC000_0000_0000_0000)) | 0x8000_0000_0000_0000;
    [(a >> 32) as i32, a as i32, (b >> 32) as i32, b as i32]
}
/// `Mth.createInsecureUUID`: a new entity's UUID is its own random's first two
/// draws (`Entity.uuid`).
pub fn insecure_uuid(random: &mut impl horizon_core::random::RandomSource) -> [i32; 4] {
    let most = random.next_long() & -61441 | 16384;
    let least = random.next_long() & 4_611_686_018_427_387_903 | i64::MIN;
    [
        (most >> 32) as i32,
        most as i32,
        (least >> 32) as i32,
        least as i32,
    ]
}
pub(crate) fn uuid_tag(u: [i32; 4]) -> Tag {
    Tag::IntArray(u.to_vec())
}
pub(crate) fn uuid_from_tag(tag: Option<&Tag>) -> Option<[i32; 4]> {
    match tag? {
        Tag::IntArray(v) if v.len() == 4 => Some([v[0], v[1], v[2], v[3]]),
        Tag::String(s) => uuid_from_text(&s.to_string_lossy()),
        _ => None,
    }
}
/// The players this process has seen join, by name as the user cache
/// compares them (lower-cased): `PlayerList.placeNewPlayer`'s cache add, kept
/// for the process. Vanilla checks its name-to-id cache before every other
/// branch of `convertMobOwnerIfNecessary`, single player included, and a
/// join is added to that same cache; this list is the session's adds to it,
/// ahead of the cache `LEGACY_OWNER_CACHE` reads (the integrated server's
/// usercache.json, loaded before any chunk loads, so a name known only
/// from an earlier session's file converts to its cached UUID). A
/// dedicated server answers from its own cache instead (see
/// `LEGACY_OWNER_RESOLVER`).
pub(super) static KNOWN_PLAYERS: Mutex<Vec<(String, u128)>> = Mutex::new(Vec::new());

/// `PlayerList.placeNewPlayer`'s cache add for a joined player, remembered
/// by name: a renamed player keeps their old name's entry too, as vanilla's
/// cache keeps it, until this process ends.
pub fn note_known_player(name: &str, uuid: u128) {
    let key = name.to_lowercase();
    let mut known = KNOWN_PLAYERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match known.iter_mut().find(|(n, _)| *n == key) {
        Some(entry) => entry.1 = uuid,
        None => known.push((key, uuid)),
    }
}
pub(super) fn known_player_uuid(name: &str) -> Option<u128> {
    let key = name.to_lowercase();
    KNOWN_PLAYERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(n, _)| *n == key)
        .map(|(_, uuid)| *uuid)
}
/// How a legacy owner name becomes its player's UUID when nothing installed
/// knows better: the known player's UUID if one joined under this name,
/// else the installed user cache's entry for it (the integrated server's
/// usercache.json, `LEGACY_OWNER_CACHE`), else the offline player —
/// vanilla's cache-first order (this session's joins are adds to that
/// cache, so they stand ahead of the file's earlier entries), then its
/// singleplayer branch. The profile-service lookup vanilla's cache makes
/// on a miss is not consulted off a dedicated server (gap: `rest-019`).
/// A dedicated server installs its resolver at startup
/// (`OldUsersConverter.convertMobOwnerIfNecessary` over its user cache and
/// the profile service).
pub(super) static LEGACY_OWNER_RESOLVER: Mutex<Option<fn(&str) -> Option<u128>>> = Mutex::new(None);

/// The integrated server's name-to-id cache by name, for legacy owners:
/// `convertMobOwnerIfNecessary`'s cache check, over the usercache.json
/// `load_integrated_user_cache` loaded (and its joins keep filling).
/// Read live, so an expired entry misses here as vanilla's cache drops
/// it. Consulted only when no dedicated resolver is installed.
pub(super) static LEGACY_OWNER_CACHE: Mutex<Option<fn(&str) -> Option<u128>>> = Mutex::new(None);

/// `Services.create`'s integrated name-to-id cache, for legacy owner names.
pub fn install_legacy_owner_cache(cache: fn(&str) -> Option<u128>) {
    *LEGACY_OWNER_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cache);
}

/// `DedicatedServer.initServer`'s installation of the legacy-owner resolver.
pub fn install_legacy_owner_resolver(resolver: fn(&str) -> Option<u128>) {
    *LEGACY_OWNER_RESOLVER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(resolver);
}
pub(super) fn legacy_owner_uuid(name: &str) -> Option<u128> {
    // The resolver is copied out and called without the guard held: it may
    // ask the profile service, and another thread's install or read must
    // not wait out that lookup.
    let resolver = *LEGACY_OWNER_RESOLVER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match resolver {
        Some(resolve) => resolve(name),
        None => {
            // Copied out like the resolver, for the same reason.
            let cache = *LEGACY_OWNER_CACHE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Some(
                known_player_uuid(name)
                    .or_else(|| cache.and_then(|find| find(name)))
                    .unwrap_or_else(|| horizon_protocol::crypto::offline_uuid(name)),
            )
        }
    }
}
/// `EntityReference.readWithOldOwnerConversion` for a `TamableAnimal` or
/// `AbstractHorse` `Owner`: the UUID in int-array or UUID-text form, as
/// vanilla's codec read takes it; failing that, a legacy owner name of at
/// most 16 UTF-16 units (an empty one takes the UUID spelling's failure,
/// never a player), turned into its player's UUID as the server there
/// resolves it. A longer non-UUID string is nobody, as vanilla's
/// `UUID.fromString` failure leaves it.
pub(crate) fn owner_uuid_from_tag(tag: Option<&Tag>) -> Option<[i32; 4]> {
    match tag {
        Some(Tag::String(s)) => {
            let name = s.to_string_lossy();
            if let Some(uuid) = uuid_from_text(&name) {
                return Some(uuid);
            }
            if name.is_empty() || name.encode_utf16().count() > 16 {
                return None;
            }
            legacy_owner_uuid(&name).map(crate::lan::playerdata::uuid_ints)
        }
        _ => uuid_from_tag(tag),
    }
}
// `DoubleTag.valueOf` / `FloatTag.valueOf` store -0.0 as the shared +0.0
// `ZERO`, so a resting entity's `Motion` reads `0.0d`, never `-0.0d`.
pub(crate) fn doubles(values: &[f64]) -> Tag {
    Tag::List(
        values
            .iter()
            .map(|&v| Tag::Double(if v == 0.0 { 0 } else { v.to_bits() }))
            .collect(),
    )
}
pub(crate) fn floats(values: &[f32]) -> Tag {
    Tag::List(
        values
            .iter()
            .map(|&v| Tag::Float(if v == 0.0 { 0 } else { v.to_bits() }))
            .collect(),
    )
}
pub(crate) fn read_doubles<const N: usize>(tag: Option<&Tag>) -> Option<[f64; N]> {
    match tag? {
        Tag::List(l) if l.len() >= N => {
            let mut out = [0.0; N];
            for (o, v) in out.iter_mut().zip(l) {
                *o = float(Some(v))?;
            }
            Some(out)
        }
        _ => None,
    }
}

/// `MobEffectInstance.Details` read under its effect's `id`, the
/// `hidden_effect` chain included.
pub(super) fn read_effect_details(e: &Tag, id: &str) -> crate::effects::SavedEffect {
    let get = |k: &str| number(e.get(k));
    // `Details` stores `amplifier` as `ExtraCodecs.UNSIGNED_BYTE`: the NBT
    // byte is signed, and `UnsignedBytes.toInt` maps it back to 0..=255. A
    // plain sign-extend turns 255 (byte -1) into -1, which
    // `EffectInstance::new` then clamps to the lowest level.
    let amplifier = match e.get("amplifier") {
        Some(Tag::Byte(v)) => i32::from(*v as u8),
        other => number(other).unwrap_or(0) as i32,
    };
    let particles = get("show_particles").is_none_or(|v| v != 0);
    crate::effects::SavedEffect {
        id: id.to_owned(),
        duration: get("duration").unwrap_or(0) as i32,
        amplifier,
        ambient: get("ambient").unwrap_or(0) != 0,
        particles,
        // Details.CODEC: `show_icon` defaults to `show_particles`.
        icon: get("show_icon").map_or(particles, |v| v != 0),
        hidden: e
            .get("hidden_effect")
            .map(|h| Box::new(read_effect_details(h, id))),
    }
}
/// `MobEffectInstance.Details.MAP_CODEC`'s fields, `hidden_effect` nested.
pub(super) fn effect_details(e: &crate::effects::SavedEffect) -> Vec<(&'static str, Tag)> {
    let mut details = vec![("duration", Tag::Int(e.duration))];
    // Amplifier defaults to zero; when written it is the codec's unsigned
    // byte: `Mth.clamp` to 0..=255, then `byteValue`.
    if e.amplifier != 0 {
        details.push((
            "amplifier",
            Tag::Byte(e.amplifier.clamp(0, 255) as u8 as i8),
        ));
    }
    // optionalFieldOf("ambient", false) and ("show_particles", true):
    // defaults are not written; show_icon is always written.
    if e.ambient {
        details.push(("ambient", Tag::Byte(1)));
    }
    if !e.particles {
        details.push(("show_particles", Tag::Byte(0)));
    }
    details.push(("show_icon", Tag::Byte(i8::from(e.icon))));
    if let Some(hidden) = &e.hidden {
        details.push(("hidden_effect", Tag::compound(effect_details(hidden))));
    }
    details
}
