//! Signed lists (docs/security.md, "Signed lists"): a root, the roles it signs, and the releases
//! and registry lists the roles' keys sign. Pure code: callers fetch and store the bytes.
//!
//! Every file is one envelope, `{"payload": <base64>, "signatures": [<base64>, ...]}`, each
//! signature Ed25519 over `horizon dist v2 <kind>\n` + the payload. The payload is a JSON object
//! holding `format` (2), `role`, `epoch`, `seq` and `issued_at` beside its body.
//!
//! - The built-in root (`threshold N` and its keys) is epoch 0. `roles-<n>.json` is accepted only
//!   as epoch `trusted + 1`, signed by the trusted root's threshold and by its own root's.
//! - A list is accepted only under the current roles: its role's keys signed it, its epoch is the
//!   roles' epoch, its seq is at least the roles' floor, and `(epoch, seq)` is above the record's,
//!   or equal to it with identical bytes. No date ever decides acceptance.

use crate::{PublicKey, SigningKey, parse_keys, sha256_hex, signed_by};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::de::{SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The payload format these lists have.
pub const FORMAT: u64 = 2;
/// The largest envelope read: roles and lists alike.
pub const MAX_ENVELOPE: usize = 4 << 20;
/// The largest roles file read: a few keys and floors, so far below a list's cap.
pub const MAX_ROLES_ENVELOPE: usize = 64 << 10;
/// The most roles epochs one refresh verifies; the next refresh resumes from the last one.
pub const MAX_STEPS: usize = 64;
/// The most keys a root or a role lists, and the most signatures an envelope carries: room for a
/// rotation between two full roots, small enough to bound the work before anything is trusted.
pub const MAX_KEYS: usize = 8;
pub const MAX_SIGNATURES: usize = 2 * MAX_KEYS;

/// What a signed file is: its message prefix, its `role`, and which keys sign it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Roles,
    Releases,
    Registry,
}

impl Kind {
    pub const fn name(self) -> &'static str {
        match self {
            Kind::Roles => "roles",
            Kind::Releases => "releases",
            Kind::Registry => "registry",
        }
    }

    pub fn parse(name: &str) -> Option<Kind> {
        [Kind::Roles, Kind::Releases, Kind::Registry]
            .into_iter()
            .find(|kind| kind.name() == name)
    }

    /// What a signature over `payload` covers for this kind.
    pub fn message(self, payload: &[u8]) -> Vec<u8> {
        let mut message = format!("horizon dist v2 {}\n", self.name()).into_bytes();
        message.extend_from_slice(payload);
        message
    }
}

/// One signed file as served.
#[derive(Debug, Serialize, Deserialize)]
pub struct Envelope {
    payload: String,
    signatures: Vec<String>,
}

impl Envelope {
    /// An envelope of `payload` with no signature yet.
    pub fn new(payload: &[u8]) -> Self {
        Self {
            payload: STANDARD.encode(payload),
            signatures: Vec::new(),
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_ENVELOPE {
            return Err(format!("larger than {MAX_ENVELOPE} bytes"));
        }
        let envelope: Self =
            serde_json::from_slice(bytes).map_err(|e| format!("not a signed envelope ({e})"))?;
        if envelope.signatures.len() > MAX_SIGNATURES {
            return Err(format!("more than {MAX_SIGNATURES} signatures"));
        }
        Ok(envelope)
    }

    /// [`Envelope::parse`] for a roles file, refused past [`MAX_ROLES_ENVELOPE`].
    fn parse_roles(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_ROLES_ENVELOPE {
            return Err(format!("larger than {MAX_ROLES_ENVELOPE} bytes"));
        }
        Self::parse(bytes)
    }

    pub fn payload(&self) -> Result<Vec<u8>, String> {
        STANDARD
            .decode(&self.payload)
            .map_err(|_| "its payload is not base64".to_string())
    }

    /// Adds `key`'s signature for `kind`, refusing a payload whose `role` is another kind's, so a
    /// key never signs a file it isn't meant to.
    pub fn sign(&mut self, kind: Kind, key: &SigningKey) -> Result<(), String> {
        let payload = self.payload()?;
        let role = header(&payload)?.role;
        if role != kind.name() {
            return Err(format!("the payload is a {role} file, not {}", kind.name()));
        }
        self.signatures
            .push(key.sign_bytes(&kind.message(&payload)));
        Ok(())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec_pretty(self).expect("an envelope serializes");
        bytes.push(b'\n');
        bytes
    }

    /// How many of `keys` signed `kind`'s message over the payload: a key counts once however
    /// many of its signatures there are, and a root never lists a key twice ([`Root::new`]).
    fn signers(&self, kind: Kind, payload: &[u8], keys: &[PublicKey]) -> usize {
        let message = kind.message(payload);
        let signatures: Vec<Vec<u8>> = self
            .signatures
            .iter()
            .filter_map(|s| STANDARD.decode(s).ok())
            .collect();
        keys.iter()
            .filter(|key| signatures.iter().any(|s| signed_by(key, &message, s)))
            .count()
    }
}

#[derive(Deserialize)]
struct Header {
    format: u64,
    role: String,
    epoch: u64,
    seq: u64,
    #[serde(default)]
    issued_at: Option<String>,
}

fn header(payload: &[u8]) -> Result<Header, String> {
    serde_json::from_slice(payload).map_err(|e| format!("its payload is not a list ({e})"))
}

/// The payload of a new file: `body` (a JSON object) with the header fields added. The result must
/// parse as `kind`, so nothing unreadable gets signed.
pub fn make_payload(
    kind: Kind,
    epoch: u64,
    seq: u64,
    issued_at: &str,
    body: &[u8],
) -> Result<Vec<u8>, String> {
    let mut map: Map<String, Value> =
        serde_json::from_slice(body).map_err(|e| format!("the body is not a JSON object ({e})"))?;
    for (field, value) in [
        ("format", Value::from(FORMAT)),
        ("role", Value::from(kind.name())),
        ("epoch", Value::from(epoch)),
        ("seq", Value::from(seq)),
        ("issued_at", Value::from(issued_at)),
    ] {
        if map.insert(field.into(), value).is_some() {
            return Err(format!("the body already has `{field}`"));
        }
    }
    let payload = serde_json::to_vec_pretty(&map).expect("a JSON object serializes");
    if kind == Kind::Roles {
        roles_body(&payload, Vec::new())?;
    } else {
        parse_body(kind, &payload)?;
    }
    Ok(payload)
}

/// Root keys and how many of them must sign a roles file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    keys: Vec<PublicKey>,
    threshold: usize,
}

impl Root {
    /// Refuses more than [`MAX_KEYS`] keys, a key listed twice, and a threshold of 0 or above the
    /// key count.
    pub fn new(keys: Vec<PublicKey>, threshold: usize) -> Result<Self, String> {
        if keys.len() > MAX_KEYS {
            return Err(format!("the root lists more than {MAX_KEYS} keys"));
        }
        if keys.iter().enumerate().any(|(i, k)| keys[..i].contains(k)) {
            return Err("the root lists a key twice".into());
        }
        if threshold == 0 || threshold > keys.len() {
            return Err(format!(
                "a root threshold of {threshold} with {} keys",
                keys.len()
            ));
        }
        Ok(Self { keys, threshold })
    }

    /// A root keys file: one `threshold <n>` line and one base64 key per line; blank lines and `#`
    /// comments are skipped.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut threshold = None;
        let mut keys = String::new();
        for line in text.lines().map(str::trim) {
            match line.strip_prefix("threshold ") {
                Some(n) if threshold.is_none() => {
                    threshold = Some(n.trim().parse().map_err(|_| format!("{line:?}"))?);
                }
                Some(_) => return Err("the root keys name two thresholds".into()),
                None => keys.extend([line, "\n"]),
            }
        }
        Self::new(
            parse_keys(&keys)?,
            threshold.ok_or("the root keys name no threshold")?,
        )
    }

    fn signed(&self, envelope: &Envelope, payload: &[u8]) -> bool {
        envelope.signers(Kind::Roles, payload, &self.keys) >= self.threshold
    }

    /// SHA-256 of the root's sorted keys and threshold: the same root gives the same digest
    /// whatever order its file lists the keys in.
    pub fn digest(&self) -> String {
        let mut keys = self.keys.clone();
        keys.sort();
        let mut text = format!("threshold {}\n", self.threshold);
        for key in keys {
            text.push_str(&STANDARD.encode(key));
            text.push('\n');
        }
        sha256_hex(text.as_bytes())
    }
}

/// The lowest seq each list may have under these roles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Floors {
    pub releases: u64,
    pub registry: u64,
}

/// Trusted roles: the built-in root at epoch 0, or a verified `roles-<epoch>.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Roles {
    pub epoch: u64,
    pub root: Root,
    pub releases: Vec<PublicKey>,
    pub launcher: Vec<PublicKey>,
    pub registry: Vec<PublicKey>,
    pub floors: Floors,
    /// The envelope as verified, to store as the checkpoint; empty for the built-in root.
    pub bytes: Vec<u8>,
}

#[derive(Deserialize)]
struct RootBody {
    keys: Vec<String>,
    threshold: usize,
}

#[derive(Deserialize)]
struct RolesBody {
    root: RootBody,
    releases: Vec<String>,
    launcher: Vec<String>,
    registry: Vec<String>,
    floors: Floors,
}

/// A key list's keys: exactly one base64 public key per entry, so the cap counts keys.
fn keys_of(list: &[String]) -> Result<Vec<PublicKey>, String> {
    if list.len() > MAX_KEYS {
        return Err(format!("a role lists more than {MAX_KEYS} keys"));
    }
    list.iter()
        .map(|entry| match parse_keys(entry)?[..] {
            [key] => Ok(key),
            _ => Err(format!("{entry:?} is not exactly one public key")),
        })
        .collect()
}

fn roles_body(payload: &[u8], bytes: Vec<u8>) -> Result<Roles, String> {
    let head = header(payload)?;
    if head.format != FORMAT || head.role != Kind::Roles.name() {
        return Err(format!(
            "it is format {} {}, not format {FORMAT} roles",
            head.format, head.role
        ));
    }
    let body: RolesBody =
        serde_json::from_slice(payload).map_err(|e| format!("its roles don't parse ({e})"))?;
    Ok(Roles {
        epoch: head.epoch,
        root: Root::new(keys_of(&body.root.keys)?, body.root.threshold)?,
        releases: keys_of(&body.releases)?,
        launcher: keys_of(&body.launcher)?,
        registry: keys_of(&body.registry)?,
        floors: body.floors,
        bytes,
    })
}

impl Roles {
    /// The built-in root, as epoch 0: it trusts only `roles-1.json`.
    pub fn from_root(root: Root) -> Self {
        Self {
            epoch: 0,
            root,
            releases: Vec::new(),
            launcher: Vec::new(),
            registry: Vec::new(),
            floors: Floors::default(),
            bytes: Vec::new(),
        }
    }

    /// `roles-<self.epoch + 1>.json`, once both this root's threshold and the file's own root's
    /// signed it (the same keys when the root didn't change).
    pub fn next(&self, bytes: &[u8]) -> Result<Roles, String> {
        let envelope = Envelope::parse_roles(bytes)?;
        let payload = envelope.payload()?;
        let want = self.epoch.checked_add(1).ok_or("no epoch follows")?;
        // The trusted root's signatures first, so nobody else's file gets parsed any further.
        if !self.root.signed(&envelope, &payload) {
            return Err(format!(
                "epoch {want} lacks epoch {}'s root signatures",
                self.epoch
            ));
        }
        let roles = roles_body(&payload, bytes.to_vec())?;
        if roles.epoch != want {
            return Err(format!("it is epoch {}, not {want}", roles.epoch));
        }
        if !roles.root.signed(&envelope, &payload) {
            return Err(format!("epoch {want} lacks its own root's signatures"));
        }
        Ok(roles)
    }

    /// A stored checkpoint read back: its own root's threshold must have signed it. That proves
    /// the file is intact, not that it was trusted: only [`Roles::next`] makes a checkpoint.
    pub(crate) fn checkpoint(bytes: &[u8]) -> Result<Roles, String> {
        let envelope = Envelope::parse_roles(bytes)?;
        let payload = envelope.payload()?;
        let roles = roles_body(&payload, bytes.to_vec())?;
        if !roles.root.signed(&envelope, &payload) {
            return Err("its root's signatures don't match".into());
        }
        Ok(roles)
    }

    fn keys(&self, kind: Kind) -> &[PublicKey] {
        match kind {
            Kind::Releases => &self.releases,
            Kind::Registry => &self.registry,
            Kind::Roles => &[],
        }
    }

    fn floor(&self, kind: Kind) -> u64 {
        match kind {
            Kind::Releases => self.floors.releases,
            Kind::Registry => self.floors.registry,
            Kind::Roles => u64::MAX,
        }
    }
}

/// How a roles walk ended.
#[derive(Debug, PartialEq, Eq)]
pub enum WalkEnd {
    /// No base has the next epoch.
    Current,
    /// The walk stopped before the end: [`MAX_STEPS`] epochs were verified, or (in a store
    /// refresh) the chain went on past what was fetched. The next refresh resumes from
    /// [`Walk::roles`].
    Capped,
    /// The next epoch was offered but none of its copies verified.
    Refused(String),
}

/// The newest roles a walk verified (the ones it started from when it verified none).
#[derive(Debug)]
pub struct Walk {
    pub roles: Roles,
    pub steps: usize,
    pub end: WalkEnd,
}

/// Follows the roles chain from `trusted`: `fetch(epoch)` gives every copy the bases offer of
/// `roles-<epoch>.json` (none when no base has it), and the first copy that verifies is taken.
pub fn walk(trusted: Roles, mut fetch: impl FnMut(u64) -> Vec<Vec<u8>>) -> Walk {
    let mut roles = trusted;
    for steps in 0..MAX_STEPS {
        let Some(epoch) = roles.epoch.checked_add(1) else {
            return Walk {
                roles,
                steps,
                end: WalkEnd::Current,
            };
        };
        let copies = fetch(epoch);
        if copies.is_empty() {
            return Walk {
                roles,
                steps,
                end: WalkEnd::Current,
            };
        }
        let mut why = String::new();
        match copies.iter().find_map(|bytes| match roles.next(bytes) {
            Ok(next) => Some(next),
            Err(e) => {
                why = e;
                None
            }
        }) {
            Some(next) => roles = next,
            None => {
                let end = WalkEnd::Refused(format!("roles-{epoch}.json refused: {why}"));
                return Walk { roles, steps, end };
            }
        }
    }
    Walk {
        roles,
        steps: MAX_STEPS,
        end: WalkEnd::Capped,
    }
}

/// A verified list, which is also its record: `(epoch, seq, digest)` and the bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct List {
    pub epoch: u64,
    pub seq: u64,
    /// SHA-256 of the envelope as served.
    pub digest: String,
    /// When it was signed, for a staleness notice only.
    pub issued_at: Option<String>,
    pub body: Body,
    /// The envelope as served: what a record stores.
    pub bytes: Vec<u8>,
}

/// A list's body, by its kind. Fields it doesn't know are ignored, so a later field needs no new
/// client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Releases(Releases),
    Registry(Registry),
}

/// `dist/releases.json`'s body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Releases {
    /// Every offered tag (game, SDK, launcher, mixins tool), in the publisher's order.
    pub tags: Vec<Tag>,
    /// Sources by `horizon@<commit>` or `horizon-mixins@<rev>`, fetched as `(objects, <sha256>)`.
    pub objects: BTreeMap<String, Object>,
    /// What the launcher's `links.json` held: passed through as it is.
    pub links: Value,
    pub bases: Vec<String>,
}

/// `dist/registry.json`'s body: the registry index's pin.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Registry {
    pub index: Pin,
    pub bases: Vec<String>,
}

/// One offered tag: its `SHA256SUMS`'s digest and each file's pin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub tag: String,
    pub title: String,
    /// SHA-256 of the tag's `SHA256SUMS`.
    pub sums: String,
    pub files: Vec<File>,
    /// The Minecraft version a game build plays (its `research-lock.json`'s `minecraft.version`), when
    /// the publisher names it (serialized as `"minecraft"` on `dl.playhorizon.dev/dist/releases.json`,
    /// also accepting `"minecraft_version"`): the launcher's Versions page groups builds by it
    /// (#23669). None for other tags and in lists published before it.
    pub minecraft: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct File {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Object {
    pub sha256: String,
    pub size: u64,
    /// The commit's date, for display.
    #[serde(default)]
    pub date: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Pin {
    pub sha256: String,
    pub size: u64,
}

/// A `Vec` read with a capacity hint when the deserializer reports none (serde_json's
/// from-slice path reports none for arrays): lists here are known to run to dozens of tags
/// and a tag's files to its platform assets, and re-growing those `Vec`s per element is
/// wasted allocation traffic. When a length is reported (serde_json's `Value` path), it is
/// capped as `Vec`'s own visitor caps it (1 MiB of elements), never trusted verbatim.
struct Reserved<T, const HINT: usize>(Vec<T>);

impl<'de, T, const HINT: usize> Deserialize<'de> for Reserved<T, HINT>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct Reserve<T, const HINT: usize>(std::marker::PhantomData<T>);
        impl<'de, T, const HINT: usize> Visitor<'de> for Reserve<T, HINT>
        where
            T: Deserialize<'de>,
        {
            type Value = Vec<T>;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a sequence")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
                // Mirror serde's `Vec` visitor (`size_hint::cautious`): a reported hint is
                // capped so the preallocation stays within 1 MiB of elements. Only when
                // none is reported does `HINT` apply.
                let hint = seq.size_hint().unwrap_or(HINT);
                let capacity = if std::mem::size_of::<T>() == 0 {
                    0
                } else {
                    std::cmp::min(hint, (1024 * 1024) / std::mem::size_of::<T>())
                };
                let mut vec = Vec::with_capacity(capacity);
                while let Some(elem) = seq.next_element()? {
                    vec.push(elem);
                }
                Ok(vec)
            }
        }
        deserializer
            .deserialize_seq(Reserve::<T, HINT>(std::marker::PhantomData))
            .map(Reserved)
    }
}

// `Releases` and `Tag` deserialize through derived shadow structs whose `Vec` fields
// reserve capacity (`Reserved` above); every other rule (required/default fields,
// unknown fields ignored, duplicate/missing-field errors) is the derived one, unchanged.
// The shadows carry the outer type's name so error text ("expected struct Releases
// with 4 elements") is the derived one's, word for word.
impl<'de> Deserialize<'de> for Releases {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Releases {
            tags: Reserved<Tag, 64>,
            #[serde(default)]
            objects: BTreeMap<String, Object>,
            #[serde(default)]
            links: Value,
            bases: Reserved<String, 4>,
        }
        let repr = Releases::deserialize(deserializer)?;
        Ok(Self {
            tags: repr.tags.0,
            objects: repr.objects,
            links: repr.links,
            bases: repr.bases.0,
        })
    }
}

impl<'de> Deserialize<'de> for Tag {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Tag {
            tag: String,
            title: String,
            sums: String,
            files: Reserved<File, 16>,
            #[serde(default, alias = "minecraft_version")]
            minecraft: Option<String>,
        }
        let repr = Tag::deserialize(deserializer)?;
        Ok(Self {
            tag: repr.tag,
            title: repr.title,
            sums: repr.sums,
            files: repr.files.0,
            minecraft: repr.minecraft,
        })
    }
}

fn is_sha256(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A base is an https URL template naming `{tag}` and `{file}`.
fn check_bases(bases: &[String]) -> Result<(), String> {
    match bases
        .iter()
        .find(|b| !b.starts_with("https://") || !b.contains("{tag}") || !b.contains("{file}"))
    {
        Some(base) => Err(format!(
            "{base:?} is not an https base with {{tag}} and {{file}}"
        )),
        None => Ok(()),
    }
}

fn parse_body(kind: Kind, payload: &[u8]) -> Result<Body, String> {
    let bad = |e: serde_json::Error| format!("its {} body doesn't parse ({e})", kind.name());
    let body = match kind {
        Kind::Releases => Body::Releases(serde_json::from_slice(payload).map_err(bad)?),
        Kind::Registry => Body::Registry(serde_json::from_slice(payload).map_err(bad)?),
        Kind::Roles => return Err("roles are not a list".into()),
    };
    let bases: &[String] = match &body {
        Body::Releases(r) => &r.bases,
        Body::Registry(r) => &r.bases,
    };
    check_bases(bases)?;
    // Streamed, not collected: the first bad hex in this order is the one reported.
    let bad_hex = match &body {
        Body::Releases(r) => r
            .tags
            .iter()
            .flat_map(|t| {
                std::iter::once(t.sums.as_str()).chain(t.files.iter().map(|f| f.sha256.as_str()))
            })
            .chain(r.objects.values().map(|o| o.sha256.as_str()))
            .find(|hex| !is_sha256(hex)),
        Body::Registry(r) => {
            let hex = r.index.sha256.as_str();
            (!is_sha256(hex)).then_some(hex)
        }
    };
    match bad_hex {
        Some(hex) => Err(format!("{hex:?} is not a lowercase SHA-256")),
        None => Ok(body),
    }
}

/// The bases a list names.
pub(crate) fn bases(body: &Body) -> &[String] {
    match body {
        Body::Releases(r) => &r.bases,
        Body::Registry(r) => &r.bases,
    }
}

/// The bases a stored list of `kind` names, without checking its signature: hints of where to
/// fetch from, since whatever a base serves is verified.
pub(crate) fn hinted_bases(kind: Kind, bytes: &[u8]) -> Vec<String> {
    Envelope::parse(bytes)
        .and_then(|e| e.payload())
        .and_then(|p| parse_body(kind, &p))
        .map(|body| bases(&body).to_vec())
        .unwrap_or_default()
}

/// `base` filled in for one fetch: `(tag, file)`, `("objects", sha256)` or `("dist", name)`, each
/// percent-encoded so list data supplies path components, never URL syntax.
pub fn fill(base: &str, tag: &str, file: &str) -> String {
    // Percent-encode each component straight into the output (safe runs copied as
    // slices), one placeholder at a time and in the original `replace` order: tag
    // first, then file over the tag pass's output. The second pass must rescan that
    // output, because a tag substitution can form a new `{file}` with template
    // braces around it (`{{tag}}` with tag `file` becomes `{file}`).
    fn push_component(out: &mut String, text: &str) {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let mut run: Option<usize> = None; // start of the current safe (ASCII) run
        for (i, b) in text.bytes().enumerate() {
            let safe = matches!(
                b,
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'@' | b'+'
            );
            if safe {
                run.get_or_insert(i);
            } else {
                if let Some(start) = run.take() {
                    out.push_str(&text[start..i]);
                }
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xf) as usize] as char);
            }
        }
        if let Some(start) = run {
            out.push_str(&text[start..]);
        }
    }
    fn replaced(text: &str, needle: &str, component: &str) -> String {
        let mut out = String::with_capacity(text.len() + component.len());
        let mut rest = text;
        while let Some(at) = rest.find(needle) {
            out.push_str(&rest[..at]);
            push_component(&mut out, component);
            rest = &rest[at + needle.len()..];
        }
        out.push_str(rest);
        out
    }
    replaced(&replaced(base, "{tag}", tag), "{file}", file)
}

impl Releases {
    pub fn tag(&self, tag: &str) -> Option<&Tag> {
        self.tags.iter().find(|t| t.tag == tag)
    }
}

impl Tag {
    pub fn file(&self, name: &str) -> Option<&File> {
        self.files.iter().find(|f| f.name == name)
    }

    /// Whether `sums` is the `SHA256SUMS` this tag pins.
    pub fn check_sums(&self, sums: &[u8]) -> Result<(), String> {
        if sha256_hex(sums) == self.sums {
            Ok(())
        } else {
            Err(format!(
                "{}'s {} is not the one listed",
                self.tag,
                crate::SUMS
            ))
        }
    }

    /// A launcher download's pin, `file` (from [`Tag::file`]): the tag's `SHA256SUMS` must be the
    /// one it pins, signed for the tag by `roles`' launcher keys, and list `file` with the same
    /// sha256. So the releases key alone can't point a launcher update at other bytes.
    pub fn check_launcher_sums(
        &self,
        file: &File,
        sums: &[u8],
        signature: &str,
        roles: &Roles,
    ) -> Result<(), String> {
        self.check_sums(sums)?;
        let signed = crate::verify(&self.tag, sums, signature, &roles.launcher)?;
        if signed
            .iter()
            .any(|(name, hex)| *name == file.name && *hex == file.sha256)
        {
            Ok(())
        } else {
            Err(format!(
                "{} in {} is not what its launcher-signed {} lists",
                file.name,
                self.tag,
                crate::SUMS
            ))
        }
    }
}

/// `bytes` as a `kind` list under `roles`, without comparing it to a record.
pub fn check_list(kind: Kind, bytes: &[u8], roles: &Roles) -> Result<List, String> {
    let envelope = Envelope::parse(bytes)?;
    let payload = envelope.payload()?;
    if envelope.signers(kind, &payload, roles.keys(kind)) == 0 {
        return Err(format!(
            "no {} key of epoch {} signed it: it was changed after signing, or signed with another key",
            kind.name(),
            roles.epoch
        ));
    }
    let head = header(&payload)?;
    if head.format != FORMAT || head.role != kind.name() {
        return Err(format!(
            "it is format {} {}, not format {FORMAT} {}",
            head.format,
            head.role,
            kind.name()
        ));
    }
    if head.epoch < roles.epoch {
        return Err(format!(
            "it is from epoch {}, superseded by the current {}",
            head.epoch, roles.epoch
        ));
    }
    if head.epoch != roles.epoch {
        return Err(format!(
            "it is from epoch {}, not the current {}",
            head.epoch, roles.epoch
        ));
    }
    if head.seq < roles.floor(kind) {
        return Err(format!(
            "its seq {} is below the floor {}: older than the lists still accepted",
            head.seq,
            roles.floor(kind)
        ));
    }
    Ok(List {
        epoch: head.epoch,
        seq: head.seq,
        digest: sha256_hex(bytes),
        issued_at: head.issued_at,
        body: parse_body(kind, &payload)?,
        bytes: bytes.to_vec(),
    })
}

/// `bytes` as the new `kind` record, given the current one: `(epoch, seq)` must rise, or stay with
/// identical bytes. On an error the caller keeps its record.
pub fn accept(
    kind: Kind,
    bytes: &[u8],
    roles: &Roles,
    record: Option<&List>,
) -> Result<List, String> {
    let list = check_list(kind, bytes, roles)?;
    if let Some(record) = record {
        let (new, old) = ((list.epoch, list.seq), (record.epoch, record.seq));
        if new < old {
            return Err(format!(
                "it is {new:?}, older than the {old:?} already verified"
            ));
        }
        if new == old && list.bytes != record.bytes {
            return Err(format!("it differs from the {old:?} already verified"));
        }
    }
    Ok(list)
}

/// A stored record read back under the current roles.
#[derive(Debug, PartialEq, Eq)]
pub enum Record {
    Current(List),
    /// Its header names an older epoch (its signature is not checked, as the keys of that epoch
    /// may be gone): it authorises nothing, and any list of the current epoch outranks it.
    Superseded {
        epoch: u64,
    },
    /// It existed and no longer verifies: new downloads fail closed.
    Damaged(String),
}

pub fn read_record(kind: Kind, bytes: &[u8], roles: &Roles) -> Record {
    let older = Envelope::parse(bytes)
        .and_then(|e| e.payload())
        .and_then(|p| header(&p))
        .ok()
        .filter(|head| head.epoch < roles.epoch && head.role == kind.name());
    if let Some(head) = older {
        return Record::Superseded { epoch: head.epoch };
    }
    match check_list(kind, bytes, roles) {
        Ok(list) => Record::Current(list),
        Err(e) => Record::Damaged(e),
    }
}

#[cfg(test)]
mod perf_tests {
    use super::*;

    #[test]
    fn fill_handles_repeated_overlapping_and_encoded_placeholders() {
        for (base, tag, file, want) in [
            (
                "https://x/{tag}/{file}",
                "a/b",
                "c d",
                "https://x/a%2Fb/c%20d",
            ),
            ("{tag}{tag}", "t@1", "f", "t@1t@1"),
            ("{{tag}}", "t", "f", "{t}"),
            ("{tag{file}}", "t", "f", "{tagf}"),
            ("{file}", "{tag}", "x/y", "x%2Fy"),
            ("plain", "t", "f", "plain"),
            ("{tag}", "café", "", "caf%C3%A9"),
            ("{tag}", "{file}", "", "%7Bfile%7D"),
            // Placeholders formed by the tag substitution are substituted by the
            // file pass, as with the original sequential `replace`s.
            (
                "https://x/{{tag}}/{tag}/{file}",
                "file",
                "asset",
                "https://x/asset/file/asset",
            ),
            ("{{tag}le}", "fi", "asset", "asset"),
            ("{fi{tag}}", "le", "asset", "asset"),
        ] {
            assert_eq!(fill(base, tag, file), want, "base={base:?}");
        }
    }

    #[test]
    fn releases_and_tag_keep_their_deserialize_rules() {
        let ok: Releases = serde_json::from_str(
            r#"{"tags":[{"tag":"v1","title":"One","sums":"s","files":[]}],"bases":[]}"#,
        )
        .unwrap();
        assert!(ok.objects.is_empty());
        assert_eq!(ok.links, Value::Null);
        assert_eq!(ok.tags[0].tag, "v1");

        let missing = serde_json::from_str::<Releases>(r#"{"bases":[]}"#).unwrap_err();
        assert!(
            missing.to_string().contains("missing field `tags`"),
            "{missing}"
        );
        let dup =
            serde_json::from_str::<Releases>(r#"{"tags":[],"bases":[],"bases":[]}"#).unwrap_err();
        assert!(dup.to_string().contains("duplicate field"), "{dup}");
        let wrong_kind = serde_json::from_str::<Releases>("[]").unwrap_err();
        assert!(
            wrong_kind.to_string().contains("expected struct Releases"),
            "{wrong_kind}"
        );
        let tag_missing =
            serde_json::from_str::<Tag>(r#"{"tag":"v1","title":"One","sums":"s"}"#).unwrap_err();
        assert!(
            tag_missing.to_string().contains("missing field `files`"),
            "{tag_missing}"
        );
    }

    #[test]
    fn parse_body_reports_the_first_bad_hex_after_checking_bases() {
        let payload = |bases: &str, sums: &str, sha: &str| {
            format!(
                r#"{{"tags":[{{"tag":"v1","title":"One","sums":"{sums}","files":[{{"name":"f","sha256":"{sha}","size":1}}]}}],"bases":{bases}}}"#
            )
        };
        let good = "0".repeat(64);
        // The tag's `sums` precedes its files' digests in the reported order.
        let err = parse_body(
            Kind::Releases,
            payload(r#"["https://x/{tag}/{file}"]"#, "NOPE", "ALSO_BAD").as_bytes(),
        )
        .unwrap_err();
        assert_eq!(err, "\"NOPE\" is not a lowercase SHA-256");
        // A bad base is reported before any bad hex.
        let err = parse_body(
            Kind::Releases,
            payload(r#"["http://x/{tag}/{file}"]"#, "NOPE", &good).as_bytes(),
        )
        .unwrap_err();
        assert!(err.contains("is not an https base"), "{err}");
        assert!(
            parse_body(
                Kind::Releases,
                payload(r#"["https://x/{tag}/{file}"]"#, &good, &good).as_bytes()
            )
            .is_ok()
        );
    }
}
