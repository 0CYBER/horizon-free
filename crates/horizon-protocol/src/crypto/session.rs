//! 26.4's login key exchange (`SessionKeyExchange`, `SessionKeys`, `StreamCryptoUtils`): an
//! ephemeral X25519 agreement, HKDF-SHA256 key schedule, the integrity and join digests, and the
//! per-direction IVs. The connection cipher stays AES/CFB8 with independent keys and IVs per
//! direction instead of one shared secret used as both.
use curve25519_dalek::montgomery::MontgomeryPoint;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;

/// `ConnectionOptionsPacket.FLAG_ENCRYPTION`.
pub const OPTION_ENCRYPTION: u8 = 1;
/// `ConnectionOptionsPacket.FLAG_COMPRESSION`.
pub const OPTION_COMPRESSION: u8 = 2;

/// `SessionKeys.DIGEST_SEPARATOR`.
const SEPARATOR: u8 = 43;
/// `SessionKeyExchange.SALT`: three longs, big-endian, concatenated.
const EXCHANGE_SALT: [u8; 24] = [
    0x2c, 0x57, 0xd3, 0x11, 0xd9, 0xda, 0xf2, 0x87, 0x73, 0x38, 0x2f, 0x89, 0x2c, 0x0a, 0x48, 0xfc,
    0x5e, 0x4a, 0xc3, 0x55, 0x53, 0x3c, 0x9a, 0x90,
];
/// The DER prefix of an X.509 SubjectPublicKeyInfo holding an X25519 key: SEQUENCE, AlgorithmIdentifier
/// (id-X25519), and a 32-byte BIT STRING.
const X25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
];

/// Which end of the exchange an endpoint is: vanilla's `SessionKeyExchange.Side`, where A is the
/// server and B the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The server.
    A,
    /// The client.
    B,
}

/// `SessionCommonInfo`: what both ends must agree on before the keys make sense.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    /// `SharedConstants.getProtocolVersion()`.
    pub protocol: i32,
    /// The server's nonce from `ClientboundKeyPacket`.
    pub salt: i64,
    /// `ClientboundKeyPacket.shouldAuthenticate`.
    pub authentication_requested: bool,
}

/// One end of the key exchange: its ephemeral secret and the name it announces.
pub struct KeyExchange {
    secret: [u8; 32],
    public: [u8; 32],
}

impl KeyExchange {
    /// `SessionKeyExchange.createKeyPair`: a fresh X25519 key pair.
    pub fn generate() -> crate::Result<Self> {
        let mut secret = [0u8; 32];
        super::random_bytes(&mut secret)?;
        Ok(Self::from_secret(secret))
    }

    /// A key pair from exactly the bytes X25519 reads (the scalar is clamped by the ladder).
    pub fn from_secret(secret: [u8; 32]) -> Self {
        let public = MontgomeryPoint::mul_base_clamped(secret).to_bytes();
        Self { secret, public }
    }

    /// The raw 32-byte public key.
    pub fn public_key(&self) -> [u8; 32] {
        self.public
    }

    /// `SessionKeyExchange.publicKey` as `ByteBufCodecs.X509_XDH_PUBLIC_KEY`
    /// encodes it: the X.509 SubjectPublicKeyInfo bytes.
    pub fn public_key_der(&self) -> [u8; 44] {
        let mut der = [0u8; 44];
        der[..12].copy_from_slice(&X25519_SPKI_PREFIX);
        der[12..].copy_from_slice(&self.public);
        der
    }

    /// `KeyAgreement.generateSecret()`: the X25519 shared secret.
    pub fn agree(&self, peer: &[u8; 32]) -> crate::Result<[u8; 32]> {
        let shared = MontgomeryPoint(*peer).mul_clamped(self.secret).to_bytes();
        if shared == [0u8; 32] {
            return Err(crate::Error::new("X25519 produced the all-zero secret"));
        }
        Ok(shared)
    }
}

/// Read `ByteBufCodecs.X509_XDH_PUBLIC_KEY`: only an X25519 SubjectPublicKeyInfo, of the length the
/// JDK encodes, is a key; anything else is a malformed packet rather than a panic.
pub fn public_key_from_der(der: &[u8]) -> crate::Result<[u8; 32]> {
    if der.len() != 44 || der[..12] != X25519_SPKI_PREFIX {
        return Err(crate::Error::new(
            "malformed public XDH key bytes: expected a 44-byte X25519 SubjectPublicKeyInfo",
        ));
    }
    Ok(der[12..].try_into().expect("44 - 12 is 32"))
}

/// Both peers' identity in the digest: the name they announce and the encoded key they sent.
pub struct Peer<'a> {
    /// The name: `"server"` on side A, the player name on side B.
    pub name: &'a str,
    /// The X.509 SubjectPublicKeyInfo bytes (44 for X25519).
    pub key_der: &'a [u8],
}

/// `SessionKeys`: the two stream keys and the two signing keys HKDF derives from the shared secret.
pub struct SessionKeys {
    stream_a_to_b: [u8; 16],
    stream_b_to_a: [u8; 16],
    auth_key: [u8; 32],
    integrity_key: [u8; 32],
    info: SessionInfo,
    a_name: String,
    a_key: Vec<u8>,
    b_name: String,
    b_key: Vec<u8>,
}

impl SessionKeys {
    /// `SessionKeyExchange.createSessionKeys`: HKDF-SHA256 over the shared secret, salted with the
    /// server's nonce and the exchange salt, expanded per purpose.
    pub fn derive(shared: &[u8; 32], info: SessionInfo, a: Peer<'_>, b: Peer<'_>) -> Self {
        let mut salt = [0u8; 32];
        salt[..8].copy_from_slice(&info.salt.to_be_bytes());
        salt[8..].copy_from_slice(&EXCHANGE_SALT);
        let hkdf = Hkdf::<Sha256>::new(Some(&salt), shared);
        let connection = format!("a={};b={};protocol={}", a.name, b.name, info.protocol);
        let auth = format!("a={};b={}", a.name, b.name);
        let expand = |label: &str, params: &str, out: &mut [u8]| {
            hkdf.expand(format!("{label};{params}").as_bytes(), out)
                .expect("HKDF-SHA256 output fits its 8160-byte limit");
        };
        let mut stream_a_to_b = [0u8; 16];
        let mut stream_b_to_a = [0u8; 16];
        let mut auth_key = [0u8; 32];
        let mut integrity_key = [0u8; 32];
        expand("a_to_b", &connection, &mut stream_a_to_b);
        expand("b_to_a", &connection, &mut stream_b_to_a);
        expand("authenticate", &auth, &mut auth_key);
        expand("verify", &auth, &mut integrity_key);
        Self {
            stream_a_to_b,
            stream_b_to_a,
            auth_key,
            integrity_key,
            info,
            a_name: a.name.to_owned(),
            a_key: a.key_der.to_vec(),
            b_name: b.name.to_owned(),
            b_key: b.key_der.to_vec(),
        }
    }

    /// `SessionKeys.inboundStreamKey`.
    fn inbound_stream_key(&self, side: Side) -> [u8; 16] {
        match side {
            Side::A => self.stream_b_to_a,
            Side::B => self.stream_a_to_b,
        }
    }

    /// `SessionKeys.outboundStreamKey`.
    fn outbound_stream_key(&self, side: Side) -> [u8; 16] {
        match side {
            Side::A => self.stream_a_to_b,
            Side::B => self.stream_b_to_a,
        }
    }

    fn integrity_mac(&self) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.integrity_key)
            .expect("HMAC accepts any key length");
        mac.update(&self.info.protocol.to_be_bytes());
        mac.update(&[SEPARATOR]);
        mac.update(&self.info.salt.to_be_bytes());
        mac.update(&[SEPARATOR]);
        mac.update(&[if self.info.authentication_requested {
            1
        } else {
            2
        }]);
        mac.update(&[SEPARATOR]);
        mac.update(self.a_name.as_bytes());
        mac.update(&[SEPARATOR]);
        mac.update(&self.a_key);
        mac.update(&[SEPARATOR]);
        mac.update(self.b_name.as_bytes());
        mac.update(&[SEPARATOR]);
        mac.update(&self.b_key);
        mac
    }

    /// `SessionKeys.computeIntegrityDigest`: the 32-byte signature in `ServerboundKeyPacket`, and the
    /// seed of both IV pairs.
    pub fn integrity_digest(&self) -> [u8; 32] {
        self.integrity_mac().finalize().into_bytes().into()
    }

    /// Constant-time verification of a client's `ServerboundKeyPacket` integrity digest.
    pub fn verify_integrity_digest(&self, signature: &[u8]) -> bool {
        self.integrity_mac().verify_slice(signature).is_ok()
    }

    /// `SessionKeys.computeKeysAuthenticationDigest`: what an online-mode server sends to the session
    /// service, in Base32's hex alphabet (lower 25 bytes of the HMAC).
    pub fn authentication_digest(&self) -> String {
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&self.auth_key).expect("HMAC accepts any key length");
        mac.update(&self.a_key);
        mac.update(&[SEPARATOR]);
        mac.update(&self.b_key);
        let digest = mac.finalize().into_bytes();
        base32_hex(&digest[..25])
    }

    /// `IVGenerator(integrityDigest).generatePair()`: `(server to client, client to server)` IVs.
    pub fn iv_pair(&self) -> ([u8; 16], [u8; 16]) {
        let seed = java_array_hash(&self.integrity_digest());
        let mut random = horizon_core::random::LegacyRandom::new(i64::from(seed));
        (
            java_random_bytes(&mut random),
            java_random_bytes(&mut random),
        )
    }

    /// The keys one side installs: `(inbound key, outbound key)`.
    pub fn stream_keys(&self, side: Side) -> ([u8; 16], [u8; 16]) {
        (
            self.inbound_stream_key(side),
            self.outbound_stream_key(side),
        )
    }
}

/// `Arrays.hashCode(byte[])`: 31 * result + the signed byte, wrapping.
fn java_array_hash(bytes: &[u8]) -> i32 {
    let mut hash = 1i32;
    for &byte in bytes {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(byte as i8));
    }
    hash
}

/// `java.util.Random.nextBytes` for the 16-byte IVs: four `nextInt` draws, least significant byte
/// first.
fn java_random_bytes(random: &mut horizon_core::random::LegacyRandom) -> [u8; 16] {
    use horizon_core::random::RandomSource;
    let mut out = [0u8; 16];
    for chunk in out.chunks_mut(4) {
        let mut value = random.next_int();
        for byte in chunk {
            *byte = value as u8;
            value >>= 8;
        }
    }
    out
}

/// Base32 with Apache Commons Codec's hex alphabet (`Base32.builder().setHexEncodeTable(true)`):
/// digits then A-V, as an online-mode server sends its join digest.
fn base32_hex(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    for chunk in bytes.chunks(5) {
        let mut buffer = [0u8; 5];
        buffer[..chunk.len()].copy_from_slice(chunk);
        let value = u64::from(buffer[0]) << 32
            | u64::from(buffer[1]) << 24
            | u64::from(buffer[2]) << 16
            | u64::from(buffer[3]) << 8
            | u64::from(buffer[4]);
        let chars = chunk.len() * 8 / 5 + usize::from(chunk.len() % 5 != 0);
        for index in 0..chars {
            let shift = 35 - index * 5;
            out.push(char::from(ALPHABET[(value >> shift) as usize & 0x1f]));
        }
        for _ in chars..8 {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 7748 section 6.1: Alice's and Bob's private keys, public keys and shared secret.
    fn hex(value: &str) -> Vec<u8> {
        (0..value.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&value[at..at + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn an_x25519_key_is_a_44_byte_spki() {
        let exchange = KeyExchange::from_secret([7; 32]);
        let der = exchange.public_key_der();
        assert_eq!(&der[..12], &X25519_SPKI_PREFIX);
        assert_eq!(public_key_from_der(&der).unwrap(), exchange.public_key());
        assert!(public_key_from_der(&der[..43]).is_err());
        let mut wrong = der;
        wrong[8] = 0x2a;
        assert!(public_key_from_der(&wrong).is_err());
    }

    /// Both ends of one exchange must derive the same keys, digest, IVs and join digest.
    #[test]
    fn both_ends_of_the_exchange_agree() {
        let server = KeyExchange::from_secret([1; 32]);
        let client = KeyExchange::from_secret([2; 32]);
        let info = SessionInfo {
            protocol: 778,
            salt: -1234567890123,
            authentication_requested: true,
        };
        let server_der = server.public_key_der();
        let client_der = client.public_key_der();
        let keys = |secret: &[u8; 32], a: &[u8], b: &[u8]| {
            SessionKeys::derive(
                secret,
                info,
                Peer {
                    name: "server",
                    key_der: a,
                },
                Peer {
                    name: "Alex",
                    key_der: b,
                },
            )
        };
        let shared = server.agree(&client.public_key()).unwrap();
        assert_eq!(client.agree(&server.public_key()).unwrap(), shared);
        let from_server = keys(&shared, &server_der, &client_der);
        let from_client = keys(
            &client.agree(&server.public_key()).unwrap(),
            &server_der,
            &client_der,
        );
        assert_eq!(
            from_server.stream_keys(Side::A).0,
            from_client.stream_keys(Side::B).1
        );
        assert_eq!(
            from_server.stream_keys(Side::A).1,
            from_client.stream_keys(Side::B).0
        );
        let digest = from_server.integrity_digest();
        assert_eq!(digest, from_client.integrity_digest());
        assert_eq!(from_server.iv_pair(), from_client.iv_pair());
        assert_eq!(
            from_server.authentication_digest(),
            from_client.authentication_digest()
        );
        assert_eq!(from_server.authentication_digest().len(), 40);
    }

    /// The whole schedule against a JDK reference (`KDF.getInstance("HKDF-SHA256")`, `HmacSHA256`,
    /// `java.util.Random` and Commons Codec's hex Base32), not against this module.
    #[test]
    fn the_session_schedule_matches_the_jdk_reference() {
        let mut shared = [0u8; 32];
        for (index, byte) in shared.iter_mut().enumerate() {
            *byte = 1 + index as u8;
        }
        let a_key: Vec<u8> = (0..44).map(|i| 0x10 + i as u8).collect();
        let b_key: Vec<u8> = (0..44).map(|i| 0x40 + i as u8).collect();
        let keys = SessionKeys::derive(
            &shared,
            SessionInfo {
                // The reference vector was generated with the pre-release
                // protocol number; the schedule is the same for any i32.
                protocol: 1_073_742_173,
                salt: 123_456_789,
                authentication_requested: true,
            },
            Peer {
                name: "server",
                key_der: &a_key,
            },
            Peer {
                name: "Alex",
                key_der: &b_key,
            },
        );
        assert_eq!(
            keys.outbound_stream_key(Side::A).as_slice(),
            hex("6095599a770125b0815b9b8b799fbcbf").as_slice()
        );
        assert_eq!(
            keys.outbound_stream_key(Side::B).as_slice(),
            hex("e032dc68584fee7c7b9395930ee3e351").as_slice()
        );
        let digest = keys.integrity_digest();
        assert_eq!(
            digest.as_slice(),
            hex("f0788caa9230631548d67f84a55c5a36eac75d50e6ce7c875321b3c55a8bc51e")
        );
        let (server_to_client, client_to_server) = keys.iv_pair();
        assert_eq!(
            server_to_client.as_slice(),
            hex("4388173110e3cc8b127be6d42b6b3bed")
        );
        assert_eq!(
            client_to_server.as_slice(),
            hex("21e2d3f0a0122a94109a59313b3e6308")
        );
        assert_eq!(
            keys.authentication_digest(),
            "AMBULR54170K0MLFK44LAIT6N43SVSVA0T41S5U8"
        );
    }

    /// `java.util.Random` and `Arrays.hashCode`: a seed of 0 draws these bytes first (checked with
    /// the JDK's own `Random`).
    #[test]
    fn iv_bytes_match_java_random() {
        assert_eq!(java_array_hash(&[1, 2, 3]), 30817);
        let mut random = horizon_core::random::LegacyRandom::new(0);
        let iv = java_random_bytes(&mut random);
        assert_eq!(iv.as_slice(), hex("60b420bb3851d9d47acb933dbe70399b"));
    }

    #[test]
    fn base32_hex_uses_commons_codecs_hex_alphabet() {
        assert_eq!(base32_hex(b""), "");
        assert_eq!(base32_hex(&[0]), "00======");
        assert_eq!(base32_hex(&[0xff]), "VS======");
        assert_eq!(base32_hex(&[0xde, 0xad, 0xbe, 0xef]), "RQMRTRO=");
    }

    #[test]
    fn verify_integrity_digest_accepts_match_and_rejects_mismatch_or_bad_len() {
        let server = KeyExchange::from_secret([3; 32]);
        let client = KeyExchange::from_secret([4; 32]);
        let shared = server.agree(&client.public_key()).unwrap();
        let keys = SessionKeys::derive(
            &shared,
            SessionInfo {
                protocol: 778,
                salt: 42,
                authentication_requested: true,
            },
            Peer {
                name: "server",
                key_der: &server.public_key_der(),
            },
            Peer {
                name: "Steve",
                key_der: &client.public_key_der(),
            },
        );
        let digest = keys.integrity_digest();
        assert!(keys.verify_integrity_digest(&digest));
        let mut flipped = digest;
        flipped[0] ^= 0x01;
        assert!(!keys.verify_integrity_digest(&flipped));
        assert!(!keys.verify_integrity_digest(&digest[..31]));
        assert!(!keys.verify_integrity_digest(&[]));
    }
}
