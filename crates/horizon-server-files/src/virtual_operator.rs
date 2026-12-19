//! Opt-in `[virtual_operator]` settings (`server.toml`), read by both `horizon-server`
//! and the dedicated game engine (`horizon-client --dedicated`).
//!
//! Disabled by default (`enabled = false`): normal servers allocate no virtual actor,
//! accept no `vop` console actions, and behave identically to vanilla 26.3.

use serde::{Deserialize, Serialize};

/// Default account name of the dedicated server's virtual operator actor.
pub const DEFAULT_NAME: &str = "VirtualOp";

/// Default bounded ring-buffer capacity for captured outbound events.
pub const DEFAULT_LOG_CAPACITY: usize = 256;

/// Minimum allowed ring-buffer capacity.
pub const MIN_LOG_CAPACITY: usize = 16;

/// Maximum allowed ring-buffer capacity.
pub const MAX_LOG_CAPACITY: usize = 4096;

/// `[virtual_operator]` in `server.toml`: opt-in server-side virtual admin actor for driving
/// player-scoped mod commands and menus from the dedicated console / RCON / control API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VirtualOperatorConfig {
    /// Opt-in gate. Off by default (`false`).
    pub enabled: bool,
    /// Account name exposed to mods when the virtual operator runs a command (1..=16 ASCII
    /// username characters).
    pub name: String,
    /// Optional explicit UUID (dashed or 32 hex digits). When omitted, derived deterministically
    /// as a v3 UUID from `"VirtualOperator:<name>"` so it never collides with Mojang online UUIDs
    /// or vanilla `"OfflinePlayer:<name>"` UUIDs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
    /// Bounded ring buffer capacity for captured outbound events (16..=4096).
    pub log_capacity: usize,
}

impl Default for VirtualOperatorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            name: DEFAULT_NAME.to_owned(),
            uuid: None,
            log_capacity: DEFAULT_LOG_CAPACITY,
        }
    }
}

impl VirtualOperatorConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Validates all fields and returns the resolved UUID.
    pub fn check(&self) -> Result<u128, String> {
        if !valid_username(&self.name) {
            return Err(format!(
                "virtual_operator.name {:?} must be 1 to 16 printable ASCII characters without spaces",
                self.name
            ));
        }
        if !(MIN_LOG_CAPACITY..=MAX_LOG_CAPACITY).contains(&self.log_capacity) {
            return Err(format!(
                "virtual_operator.log_capacity ({}) must be between {MIN_LOG_CAPACITY} and {MAX_LOG_CAPACITY}",
                self.log_capacity
            ));
        }
        match self.uuid.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => parse_uuid(raw).ok_or_else(|| {
                format!(
                    "virtual_operator.uuid {raw:?} is not a valid UUID (expected 32 hex digits, with or without dashes)"
                )
            }),
            None => Ok(derived_uuid(&self.name)),
        }
    }
}

/// Vanilla `StringUtil.isValidPlayerName`: 1..=16 printable ASCII bytes above space (`0x21..=0x7E`).
pub fn valid_username(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=16).contains(&bytes.len()) && bytes.iter().all(|&b| b > 0x20 && b < 0x7f)
}

/// Parses a standard dashed or undashed 32-hex-digit UUID.
pub fn parse_uuid(raw: &str) -> Option<u128> {
    let mut hex = [0u8; 32];
    let mut len = 0usize;
    let bytes = raw.as_bytes();
    let has_dashes = bytes.contains(&b'-');
    if has_dashes {
        if bytes.len() != 36
            || bytes[8] != b'-'
            || bytes[13] != b'-'
            || bytes[18] != b'-'
            || bytes[23] != b'-'
        {
            return None;
        }
    } else if bytes.len() != 32 {
        return None;
    }
    for &b in bytes {
        if b == b'-' {
            continue;
        }
        if !b.is_ascii_hexdigit() || len >= 32 {
            return None;
        }
        hex[len] = b;
        len += 1;
    }
    if len != 32 {
        return None;
    }
    let s = std::str::from_utf8(&hex).ok()?;
    u128::from_str_radix(s, 16).ok()
}

/// Deterministic RFC 4122 version-3 (MD5-hashed) UUID in the dedicated `"VirtualOperator:"`
/// namespace so it never collides with Mojang v4 UUIDs or vanilla `"OfflinePlayer:"` v3 UUIDs.
pub fn derived_uuid(name: &str) -> u128 {
    let mut input = Vec::with_capacity("VirtualOperator:".len() + name.len());
    input.extend_from_slice(b"VirtualOperator:");
    input.extend_from_slice(name.as_bytes());
    let mut hash = md5_digest(&input);
    // Version 3, RFC 4122 variant.
    hash[6] = (hash[6] & 0x0f) | 0x30;
    hash[8] = (hash[8] & 0x3f) | 0x80;
    u128::from_be_bytes(hash)
}

/// Minimal RFC 1321 MD5 for deterministic v3 UUID derivation (avoids adding crate dependencies).
fn md5_digest(message: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let bit_len = (message.len() as u64).wrapping_mul(8);
    let mut buf = message.to_vec();
    buf.push(0x80);
    while (buf.len() % 64) != 56 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in buf.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (slot, &word) in m.iter_mut().zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_le_bytes(word);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            b = b.wrapping_add(
                a.wrapping_add(f)
                    .wrapping_add(K[i])
                    .wrapping_add(m[g])
                    .rotate_left(S[i]),
            );
            a = temp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_disabled_and_valid() {
        let cfg = VirtualOperatorConfig::default();
        assert!(!cfg.enabled);
        assert!(cfg.is_default());
        assert_eq!(cfg.name, DEFAULT_NAME);
        assert_eq!(cfg.log_capacity, DEFAULT_LOG_CAPACITY);
        assert!(cfg.uuid.is_none());
        let uuid = cfg.check().expect("default config is valid");
        // Version 3, RFC 4122 variant.
        let bytes = uuid.to_be_bytes();
        assert_eq!(bytes[6] >> 4, 3);
        assert_eq!(bytes[8] >> 6, 2);
    }

    #[test]
    fn derived_uuid_is_deterministic_and_distinct_from_offline_player() {
        let a = derived_uuid("VirtualOp");
        let b = derived_uuid("VirtualOp");
        assert_eq!(a, b);
        assert_ne!(a, derived_uuid("OtherOp"));
        let mut offline_bytes = md5_digest(b"OfflinePlayer:VirtualOp");
        offline_bytes[6] = (offline_bytes[6] & 0x0f) | 0x30;
        offline_bytes[8] = (offline_bytes[8] & 0x3f) | 0x80;
        assert_ne!(a, u128::from_be_bytes(offline_bytes));
    }

    #[test]
    fn check_rejects_bad_names_uuids_and_capacities() {
        let mut cfg = VirtualOperatorConfig {
            enabled: true,
            ..Default::default()
        };
        cfg.name = String::new();
        assert!(cfg.check().is_err());
        cfg.name = "has space".into();
        assert!(cfg.check().is_err());
        cfg.name = "seventeen_chars_!".into();
        assert!(cfg.check().is_err());

        cfg.name = "AdminBot".into();
        cfg.log_capacity = MIN_LOG_CAPACITY - 1;
        assert!(cfg.check().is_err());
        cfg.log_capacity = MAX_LOG_CAPACITY + 1;
        assert!(cfg.check().is_err());

        cfg.log_capacity = 64;
        cfg.uuid = Some("not-a-uuid".into());
        assert!(cfg.check().is_err());

        cfg.uuid = Some("01234567-89ab-cdef-0123-456789abcdef".into());
        assert_eq!(
            cfg.check().unwrap(),
            0x0123_4567_89ab_cdef_0123_4567_89ab_cdef
        );
        cfg.uuid = Some("0123456789abcdef0123456789abcdef".into());
        assert_eq!(
            cfg.check().unwrap(),
            0x0123_4567_89ab_cdef_0123_4567_89ab_cdef
        );
    }
}
