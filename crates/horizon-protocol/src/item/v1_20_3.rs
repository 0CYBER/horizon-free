//! Before components: FriendlyByteBuf's present flag, item id, byte count and unnamed NBT.
//! Saved NBT upgrades use Horizon's vanilla datafix implementation; values stored here are pinned.
use super::*;
use crate::Error;
use horizon_core::fast_hash::FxHashMap;
use horizon_world::datafix::{self, dynamic as d, schema::Ty};
use std::collections::VecDeque;

const CACHE_ENTRIES: usize = 1024;
const CACHE_BYTES: usize = 8 * 1024 * 1024;
const CACHE_ENTRY_BYTES: usize = 256 * 1024;
/// Fixed per-entry accounting slack for the key, the stored stack's own
/// headers and the map node: the variable part is the exact
/// [`crate::retained::OwnedHeap`] size of the stored stack plus the original
/// tag, so the FIFO byte budget bounds retained heap, not serialized size.
const CACHE_ENTRY_OVERHEAD: usize = 64;
/// Lookup key: the item plus a deterministic 128-bit signature of the
/// normalized stack (see [`Cache::key`]). Fixed-size and `Copy`, so a lookup
/// builds no heap buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct StackKey {
    item: i32,
    lo: u64,
    hi: u64,
}
#[derive(Debug)]
struct Original {
    tag: Option<Tag>,
    /// The normalized stack this entry answers for, kept so a hit verifies
    /// exact equality instead of trusting the signature alone.
    stack: Stack,
    stack_bytes: usize,
    bytes: usize,
}
/// Original NBT for unchanged stacks. Two old encodings that normalize to the same value are
/// ambiguous: neither original is reused. Every session owns its cache; nothing is persisted.
#[derive(Debug, Default)]
pub(crate) struct Cache {
    entries: FxHashMap<StackKey, Original>,
    order: VecDeque<StackKey>,
    bytes: usize,
}
impl Cache {
    /// The signature of `stack` normalized as the old serialized key was:
    /// top-level `count` and `wire` excluded, `added`/`removed` combined
    /// order-independently (duplicates still counted). Hashing reads the
    /// stack's stored fields directly and never calls `ids::*`, so id
    /// renumbering on this thread cannot change the key and no pinning is
    /// needed. Walks references only: no clone, no sort, no serialized
    /// buffer, and the result is computed once per call.
    fn key(stack: &Stack) -> Option<StackKey> {
        if stack.item < 0 {
            return None;
        }
        let mut hasher = SigHasher::new();
        hasher.add(0x4c45_4741_4359_4b45);
        hash_stack(stack, false, &mut hasher);
        let (lo, hi) = hasher.finish();
        Some(StackKey {
            item: stack.item,
            lo,
            hi,
        })
    }
    fn remember(&mut self, stack: &Stack, tag: Tag) {
        let Some(key) = Self::key(stack) else {
            return;
        };
        if let Some(original) = self.entries.get_mut(&key) {
            // Same signature, different stack: a collision. Leave the stored
            // entry untouched rather than poisoning or overwriting it; the
            // other stack simply never hits.
            if !normalized_equal(&original.stack, stack) {
                return;
            }
            if original.tag.as_ref().is_some_and(|old| *old != tag) {
                self.bytes = self.bytes.saturating_sub(original.bytes);
                original.tag = None;
                original.bytes = original.stack_bytes.saturating_add(CACHE_ENTRY_OVERHEAD);
                self.bytes = self.bytes.saturating_add(original.bytes);
            }
            return;
        }
        // Exact heap accounting, mirroring the crate's retained-memory
        // policy: serialized sizes undercount values like a long `Tag::List`
        // (one byte on the wire per ~32-byte heap element). Pre-check the
        // incoming stack so an oversized one is rejected without cloning it;
        // the stored copy is then charged exactly after normalization
        // (its heap is no larger: cloning keeps capacities and clearing the
        // wire patch only drops storage).
        if crate::retained::OwnedHeap::owned_heap_bytes(stack) > CACHE_ENTRY_BYTES {
            return;
        }
        let tag_bytes = crate::retained::OwnedHeap::owned_heap_bytes(&tag);
        if tag_bytes > CACHE_ENTRY_BYTES {
            return;
        }
        // The one clone on this path, made only for a stack that may be
        // stored: drops the wire patch so later hits verify against the
        // normalized value without retaining read-side bytes.
        let mut stored = stack.clone();
        stored.count = 1;
        clear_wire(&mut stored);
        let stack_bytes = crate::retained::OwnedHeap::owned_heap_bytes(&stored);
        let entry_bytes = stack_bytes
            .saturating_add(tag_bytes)
            .saturating_add(CACHE_ENTRY_OVERHEAD);
        if entry_bytes > CACHE_ENTRY_BYTES {
            return;
        }
        while self.entries.len() >= CACHE_ENTRIES
            || self.bytes.saturating_add(entry_bytes) > CACHE_BYTES
        {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&old) {
                self.bytes = self.bytes.saturating_sub(old.bytes);
            }
        }
        self.bytes = self.bytes.saturating_add(entry_bytes);
        self.order.push_back(key);
        self.entries.insert(
            key,
            Original {
                tag: Some(tag),
                stack: stored,
                stack_bytes,
                bytes: entry_bytes,
            },
        );
    }
    fn original(&self, stack: &Stack) -> Option<Tag> {
        let entry = self.entries.get(&Self::key(stack)?)?;
        // The signature only selects a candidate: a hit additionally requires
        // exact normalized equality, so a signature collision (however
        // produced) misses instead of returning a foreign tag. On a miss the
        // signature computed above is simply dropped, never recomputed.
        if !normalized_equal(&entry.stack, stack) {
            return None;
        }
        entry.tag.clone()
    }
}

/// Two independently seeded Fx-style accumulators hashed together, giving a
/// deterministic 128-bit signature. Not cryptographic; the exact-equality
/// check on a hit is the safety anchor, this only keeps candidates apart.
#[derive(Clone, Copy)]
struct SigHasher {
    lo: u64,
    hi: u64,
}
impl SigHasher {
    fn new() -> Self {
        Self {
            lo: 0,
            hi: 0x9e37_79b9_7f4a_7c15,
        }
    }
    fn add(&mut self, word: u64) {
        self.lo = self
            .lo
            .wrapping_add(word)
            .wrapping_mul(0xf135_7aea_2e62_a9c5);
        self.hi = self
            .hi
            .wrapping_add(word.rotate_left(23) ^ 0xa5a5_a5a5_a5a5_a5a5)
            .wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
    }
    fn bytes(&mut self, bytes: &[u8]) {
        self.add(bytes.len() as u64);
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words {
            self.add(u64::from_le_bytes(*word));
        }
        if !rest.is_empty() {
            let mut word = [0u8; 8];
            word[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(word));
        }
    }
    fn text(&mut self, value: &str) {
        self.bytes(value.as_bytes());
    }
    fn finish(&self) -> (u64, u64) {
        (self.lo.rotate_left(26), self.hi.rotate_left(29))
    }
}
fn entry_signature(kind: i32, component: &Component) -> (u64, u64) {
    let mut hasher = SigHasher::new();
    hasher.add(0xa11c_e000_0000_0001);
    hasher.add(u64::from(kind as u32));
    hash_component(component, &mut hasher);
    hasher.finish()
}
fn removed_signature(kind: i32) -> (u64, u64) {
    let mut hasher = SigHasher::new();
    hasher.add(0xa11c_e000_0000_0002);
    hasher.add(u64::from(kind as u32));
    hasher.finish()
}
/// Order-independent sums over the added/removed entries: reordering changes
/// nothing, but a duplicated entry is hashed twice and does not cancel out.
fn stack_sums(stack: &Stack) -> ((u64, u64), (u64, u64)) {
    let mut added = (0u64, 0u64);
    for (kind, component) in &stack.added {
        let (lo, hi) = entry_signature(*kind, component);
        added.0 = added.0.wrapping_add(lo);
        added.1 = added.1.wrapping_add(hi);
    }
    let mut removed = (0u64, 0u64);
    for kind in &stack.removed {
        let (lo, hi) = removed_signature(*kind);
        removed.0 = removed.0.wrapping_add(lo);
        removed.1 = removed.1.wrapping_add(hi);
    }
    (added, removed)
}
fn hash_stack(stack: &Stack, include_count: bool, hasher: &mut SigHasher) {
    hasher.add(u64::from(stack.item as u32));
    if include_count {
        hasher.add(u64::from(stack.count as u32));
    }
    hasher.add(stack.added.len() as u64);
    hasher.add(stack.removed.len() as u64);
    let (added, removed) = stack_sums(stack);
    hasher.add(added.0);
    hasher.add(added.1);
    hasher.add(removed.0);
    hasher.add(removed.1);
}
fn hash_tag(tag: &Tag, hasher: &mut SigHasher) {
    hasher.add(u64::from(tag.id()));
    match tag {
        Tag::End => {}
        Tag::Byte(value) => hasher.add(u64::from(*value as u32)),
        Tag::Short(value) => hasher.add(u64::from(*value as u32)),
        Tag::Int(value) => hasher.add(u64::from(*value as u32)),
        Tag::Long(value) => hasher.add(*value as u64),
        Tag::Float(bits) => hasher.add(u64::from(*bits)),
        Tag::Double(bits) => hasher.add(*bits),
        Tag::ByteArray(bytes) => hasher.bytes(bytes),
        Tag::String(value) => {
            hasher.add(value.0.len() as u64);
            for unit in &value.0 {
                hasher.add(u64::from(*unit));
            }
        }
        Tag::List(values) => {
            hasher.add(values.len() as u64);
            for value in values {
                hash_tag(value, hasher);
            }
        }
        Tag::Compound(entries) => {
            hasher.add(entries.len() as u64);
            for (name, value) in entries {
                hasher.add(name.0.len() as u64);
                for unit in &name.0 {
                    hasher.add(u64::from(*unit));
                }
                hash_tag(value, hasher);
            }
        }
        Tag::IntArray(values) => {
            hasher.add(values.len() as u64);
            for value in values {
                hasher.add(u64::from(*value as u32));
            }
        }
        Tag::LongArray(values) => {
            hasher.add(values.len() as u64);
            for value in values {
                hasher.add(*value as u64);
            }
        }
    }
}
fn hash_explosion(value: &FireworkExplosion, hasher: &mut SigHasher) {
    hasher.add(u64::from(value.shape as u32));
    hasher.add(value.colors.len() as u64);
    for color in &value.colors {
        hasher.add(u64::from(*color as u32));
    }
    hasher.add(value.fade.len() as u64);
    for color in &value.fade {
        hasher.add(u64::from(*color as u32));
    }
    hasher.add(u64::from(u8::from(value.trail)));
    hasher.add(u64::from(u8::from(value.twinkle)));
}
fn hash_optional_text(value: &Option<String>, hasher: &mut SigHasher) {
    hasher.add(u64::from(u8::from(value.is_some())));
    if let Some(value) = value {
        hasher.text(value);
    }
}
fn hash_component(component: &Component, hasher: &mut SigHasher) {
    match component {
        Component::Int(value) => {
            hasher.add(1);
            hasher.add(u64::from(*value as u32));
        }
        Component::Unit => hasher.add(2),
        Component::Bool(value) => {
            hasher.add(3);
            hasher.add(u64::from(u8::from(*value)));
        }
        Component::Text(tag) => {
            hasher.add(4);
            hash_tag(tag, hasher);
        }
        Component::Nbt(tag) => {
            hasher.add(5);
            hash_tag(tag, hasher);
        }
        Component::Ident(value) => {
            hasher.add(6);
            hasher.text(value);
        }
        Component::Lore(lines) => {
            hasher.add(7);
            hasher.add(lines.len() as u64);
            for line in lines {
                hash_tag(line, hasher);
            }
        }
        Component::Enchantments(list) => {
            hasher.add(8);
            hasher.add(list.len() as u64);
            for (id, level) in list {
                hasher.add(u64::from(*id as u32));
                hasher.add(u64::from(*level as u32));
            }
        }
        Component::AttackRange(values) => {
            hasher.add(9);
            for value in values {
                hasher.add(u64::from(value.to_bits()));
            }
        }
        Component::Potion {
            potion,
            color,
            rest,
        } => {
            hasher.add(10);
            hasher.add(u64::from(u8::from(potion.is_some())));
            if let Some(id) = potion {
                hasher.add(u64::from(*id as u32));
            }
            hasher.add(u64::from(u8::from(color.is_some())));
            if let Some(value) = color {
                hasher.add(u64::from(*value as u32));
            }
            hasher.bytes(rest);
        }
        Component::Profile(profile) => {
            hasher.add(11);
            hash_optional_text(&profile.name, hasher);
            hasher.add(u64::from(u8::from(profile.id.is_some())));
            if let Some(id) = profile.id {
                hasher.add(id as u64);
                hasher.add((id >> 64) as u64);
            }
            hasher.add(profile.properties.len() as u64);
            for (name, value, signature) in &profile.properties {
                hasher.text(name);
                hasher.text(value);
                hash_optional_text(signature, hasher);
            }
            hash_optional_text(&profile.skin.body, hasher);
            hash_optional_text(&profile.skin.cape, hasher);
            hash_optional_text(&profile.skin.elytra, hasher);
            hasher.add(u64::from(u8::from(profile.skin.slim.is_some())));
            if let Some(slim) = profile.skin.slim {
                hasher.add(u64::from(u8::from(slim)));
            }
        }
        Component::CustomModelData {
            floats,
            flags,
            strings,
            colors,
        } => {
            hasher.add(12);
            hasher.add(floats.len() as u64);
            for value in floats {
                hasher.add(u64::from(value.to_bits()));
            }
            hasher.add(flags.len() as u64);
            for value in flags {
                hasher.add(u64::from(u8::from(*value)));
            }
            hasher.add(strings.len() as u64);
            for value in strings {
                hasher.text(value);
            }
            hasher.add(colors.len() as u64);
            for value in colors {
                hasher.add(u64::from(*value as u32));
            }
        }
        Component::TooltipDisplay { hide, hidden } => {
            hasher.add(13);
            hasher.add(u64::from(u8::from(*hide)));
            hasher.add(hidden.len() as u64);
            for kind in hidden {
                hasher.add(u64::from(*kind as u32));
            }
        }
        Component::WritableBook { pages, filtered } => {
            hasher.add(14);
            hasher.add(pages.len() as u64);
            for page in pages {
                hasher.text(page);
            }
            hasher.add(filtered.len() as u64);
            for page in filtered {
                hash_optional_text(page, hasher);
            }
        }
        Component::WrittenBook(book) => {
            hasher.add(15);
            hasher.text(&book.title);
            hash_optional_text(&book.title_filtered, hasher);
            hasher.text(&book.author);
            hasher.add(u64::from(book.generation as u32));
            hasher.add(u64::from(u8::from(book.resolved)));
            hasher.add(book.pages.len() as u64);
            for page in &book.pages {
                hash_tag(page, hasher);
            }
            hasher.add(book.pages_filtered.len() as u64);
            for page in &book.pages_filtered {
                hasher.add(u64::from(u8::from(page.is_some())));
                if let Some(page) = page {
                    hash_tag(page, hasher);
                }
            }
        }
        Component::Stacks(stacks) => {
            hasher.add(16);
            hasher.add(stacks.len() as u64);
            for stack in stacks {
                hash_stack(stack, true, hasher);
            }
        }
        Component::Fireworks { flight, explosions } => {
            hasher.add(17);
            hasher.add(u64::from(*flight as u32));
            hasher.add(explosions.len() as u64);
            for explosion in explosions {
                hash_explosion(explosion, hasher);
            }
        }
        Component::FireworkExplosion(value) => {
            hasher.add(18);
            hash_explosion(value, hasher);
        }
        Component::LodestoneTracker { target, tracked } => {
            hasher.add(19);
            hasher.add(u64::from(u8::from(target.is_some())));
            if let Some((dimension, pos)) = target {
                hasher.text(dimension);
                for value in pos {
                    hasher.add(u64::from(*value as u32));
                }
            }
            hasher.add(u64::from(u8::from(*tracked)));
        }
        Component::Trim { material, pattern } => {
            hasher.add(20);
            hasher.add(u64::from(*material as u32));
            hasher.add(u64::from(*pattern as u32));
        }
        Component::TrimDirect { material, pattern } => {
            hasher.add(21);
            match material {
                TrimHolder::Id(id) => {
                    hasher.add(0);
                    hasher.add(u64::from(*id as u32));
                }
                TrimHolder::Direct(value) => {
                    hasher.add(1);
                    hasher.text(&value.palette_id);
                    hash_tag(&value.description, hasher);
                }
            }
            match pattern {
                TrimHolder::Id(id) => {
                    hasher.add(0);
                    hasher.add(u64::from(*id as u32));
                }
                TrimHolder::Direct(value) => {
                    hasher.add(1);
                    hasher.text(&value.asset_id);
                    hash_tag(&value.description, hasher);
                    hasher.add(u64::from(u8::from(value.decal)));
                }
            }
        }
        Component::StewEffects(list) => {
            hasher.add(22);
            hasher.add(list.len() as u64);
            for (id, duration) in list {
                hasher.add(u64::from(*id as u32));
                hasher.add(u64::from(*duration as u32));
            }
        }
        Component::Instrument(id) => {
            hasher.add(23);
            hasher.add(u64::from(*id as u32));
        }
        Component::BannerPatterns(layers) => {
            hasher.add(24);
            hasher.add(layers.len() as u64);
            for (pattern, color) in layers {
                hasher.add(u64::from(*pattern as u32));
                hasher.add(u64::from(*color as u32));
            }
        }
        Component::PaintingVariant(id) => {
            hasher.add(25);
            hasher.add(u64::from(*id as u32));
        }
        Component::Raw(bytes) => {
            hasher.add(26);
            hasher.bytes(bytes);
        }
    }
}
/// Exact normalized equality: the same normalization the signature uses
/// (top-level `count`/`wire` aside, `added`/`removed` as multisets), followed
/// recursively into nested stacks, whose counts do take part as written.
fn normalized_equal(a: &Stack, b: &Stack) -> bool {
    stacks_equal(a, b, false)
}
fn stacks_equal(a: &Stack, b: &Stack, include_count: bool) -> bool {
    a.item == b.item
        && (!include_count || a.count == b.count)
        && added_equal(&a.added, &b.added)
        && removed_equal(&a.removed, &b.removed)
}
fn entry_equal(a: &(i32, Component), b: &(i32, Component)) -> bool {
    a.0 == b.0 && components_equal(&a.1, &b.1)
}
fn added_equal(a: &[(i32, Component)], b: &[(i32, Component)]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    if a.iter().zip(b).all(|(x, y)| entry_equal(x, y)) {
        return true;
    }
    // Allocation-free multiset check: compare the multiplicity of each entry
    // at its first occurrence in `a`. Component lists are short; the
    // elementwise pass above already took the common same-order case.
    for (index, entry) in a.iter().enumerate() {
        if a[..index].iter().any(|other| entry_equal(other, entry)) {
            continue;
        }
        let in_a = a.iter().filter(|other| entry_equal(other, entry)).count();
        let in_b = b.iter().filter(|other| entry_equal(other, entry)).count();
        if in_a != in_b {
            return false;
        }
    }
    true
}
fn removed_equal(a: &[i32], b: &[i32]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    if a == b {
        return true;
    }
    for (index, kind) in a.iter().enumerate() {
        if a[..index].contains(kind) {
            continue;
        }
        if a.iter().filter(|other| *other == kind).count()
            != b.iter().filter(|other| *other == kind).count()
        {
            return false;
        }
    }
    true
}
fn components_equal(a: &Component, b: &Component) -> bool {
    // Every variant is listed explicitly, with no wildcard fallback: matching
    // on `a` alone means a new `Component` variant fails to compile here
    // until it is handled (with bit-pattern comparison if it bears floats).
    // Floats compare by bit pattern, as written, not by `==` (which equates
    // -0.0 with 0.0 and distinguishes nothing between NaNs).
    match a {
        Component::Int(x) => matches!(b, Component::Int(y) if x == y),
        Component::Unit => matches!(b, Component::Unit),
        Component::Bool(x) => matches!(b, Component::Bool(y) if x == y),
        Component::Text(x) => matches!(b, Component::Text(y) if x == y),
        Component::Nbt(x) => matches!(b, Component::Nbt(y) if x == y),
        Component::Ident(x) => matches!(b, Component::Ident(y) if x == y),
        Component::Lore(x) => matches!(b, Component::Lore(y) if x == y),
        Component::Enchantments(x) => matches!(b, Component::Enchantments(y) if x == y),
        Component::AttackRange(x) => matches!(
            b,
            Component::AttackRange(y)
            if x.iter().zip(y.iter()).all(|(p, q)| p.to_bits() == q.to_bits())
        ),
        Component::Potion {
            potion: xp,
            color: xc,
            rest: xr,
        } => matches!(
            b,
            Component::Potion {
                potion: yp,
                color: yc,
                rest: yr,
            } if xp == yp && xc == yc && xr == yr
        ),
        Component::Profile(x) => matches!(b, Component::Profile(y) if x == y),
        Component::CustomModelData {
            floats: x,
            flags: xf,
            strings: xs,
            colors: xc,
        } => matches!(
            b,
            Component::CustomModelData {
                floats: y,
                flags: yf,
                strings: ys,
                colors: yc,
            } if xf == yf
                && xs == ys
                && xc == yc
                && x.len() == y.len()
                && x.iter().zip(y.iter()).all(|(p, q)| p.to_bits() == q.to_bits())
        ),
        Component::TooltipDisplay {
            hide: xh,
            hidden: xd,
        } => matches!(
            b,
            Component::TooltipDisplay {
                hide: yh,
                hidden: yd,
            } if xh == yh && xd == yd
        ),
        Component::WritableBook {
            pages: x,
            filtered: xf,
        } => matches!(
            b,
            Component::WritableBook {
                pages: y,
                filtered: yf,
            } if x == y && xf == yf
        ),
        Component::WrittenBook(x) => matches!(b, Component::WrittenBook(y) if x == y),
        Component::Stacks(x) => matches!(
            b,
            Component::Stacks(y)
            if x.len() == y.len()
                && x.iter().zip(y.iter()).all(|(p, q)| stacks_equal(p, q, true))
        ),
        Component::Fireworks {
            flight: xf,
            explosions: xe,
        } => matches!(
            b,
            Component::Fireworks {
                flight: yf,
                explosions: ye,
            } if xf == yf && xe == ye
        ),
        Component::FireworkExplosion(x) => {
            matches!(b, Component::FireworkExplosion(y) if x == y)
        }
        Component::LodestoneTracker {
            target: xt,
            tracked: xk,
        } => matches!(
            b,
            Component::LodestoneTracker {
                target: yt,
                tracked: yk,
            } if xt == yt && xk == yk
        ),
        Component::Trim {
            material: xm,
            pattern: xp,
        } => matches!(
            b,
            Component::Trim {
                material: ym,
                pattern: yp,
            } if xm == ym && xp == yp
        ),
        Component::TrimDirect {
            material: xm,
            pattern: xp,
        } => matches!(
            b,
            Component::TrimDirect {
                material: ym,
                pattern: yp,
            } if xm == ym && xp == yp
        ),
        Component::StewEffects(x) => matches!(b, Component::StewEffects(y) if x == y),
        Component::Instrument(x) => matches!(b, Component::Instrument(y) if x == y),
        Component::BannerPatterns(x) => matches!(b, Component::BannerPatterns(y) if x == y),
        Component::PaintingVariant(x) => {
            matches!(b, Component::PaintingVariant(y) if x == y)
        }
        Component::Raw(x) => matches!(b, Component::Raw(y) if x == y),
    }
}
fn clear_wire(stack: &mut Stack) {
    stack.wire = WirePatch::default();
    for (_, component) in &mut stack.added {
        if let Component::Stacks(stacks) = component {
            for nested in stacks {
                clear_wire(nested);
            }
        }
    }
}
const DYES: &[&str] = &[
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];
const SLOTS: &[&str] = &[
    "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
];
const KINDS: &[(&str, i32)] = &[
    ("custom_data", component::CUSTOM_DATA),
    ("max_stack_size", component::MAX_STACK_SIZE),
    ("max_damage", component::MAX_DAMAGE),
    ("damage", component::DAMAGE),
    ("unbreakable", component::UNBREAKABLE),
    ("custom_name", component::CUSTOM_NAME),
    ("item_name", component::ITEM_NAME),
    ("lore", component::LORE),
    ("enchantments", component::ENCHANTMENTS),
    ("can_place_on", component::CAN_PLACE_ON),
    ("can_break", component::CAN_BREAK),
    ("attribute_modifiers", component::ATTRIBUTE_MODIFIERS),
    ("custom_model_data", component::CUSTOM_MODEL_DATA),
    ("tooltip_display", component::TOOLTIP_DISPLAY),
    ("repair_cost", component::REPAIR_COST),
    (
        "enchantment_glint_override",
        component::ENCHANTMENT_GLINT_OVERRIDE,
    ),
    ("stored_enchantments", component::STORED_ENCHANTMENTS),
    ("dyed_color", component::DYED_COLOR),
    ("map_id", component::MAP_ID),
    ("map_decorations", component::MAP_DECORATIONS),
    ("charged_projectiles", component::CHARGED_PROJECTILES),
    ("bundle_contents", component::BUNDLE_CONTENTS),
    ("potion_contents", component::POTION_CONTENTS),
    (
        "suspicious_stew_effects",
        component::SUSPICIOUS_STEW_EFFECTS,
    ),
    ("writable_book_content", component::WRITABLE_BOOK_CONTENT),
    ("written_book_content", component::WRITTEN_BOOK_CONTENT),
    ("trim", component::TRIM),
    ("debug_stick_state", component::DEBUG_STICK_STATE),
    ("entity_data", component::ENTITY_DATA),
    ("bucket_entity_data", component::BUCKET_ENTITY_DATA),
    ("block_entity_data", component::BLOCK_ENTITY_DATA),
    ("instrument", component::INSTRUMENT),
    ("recipes", component::RECIPES),
    ("lodestone_tracker", component::LODESTONE_TRACKER),
    ("firework_explosion", component::FIREWORK_EXPLOSION),
    ("fireworks", component::FIREWORKS),
    ("profile", component::PROFILE),
    ("banner_patterns", component::BANNER_PATTERNS),
    ("base_color", component::BASE_COLOR),
    ("pot_decorations", component::POT_DECORATIONS),
    ("container", component::CONTAINER),
    ("block_state", component::BLOCK_STATE),
    ("bees", component::BEES),
    ("lock", component::LOCK),
    ("container_loot", component::CONTAINER_LOOT),
];
pub(super) fn reading() -> bool {
    matches!(ids::active(),Some((ids,ids::Way::Up)) if ids.quirks.legacy_item_nbt)
}
pub(super) fn writing() -> bool {
    matches!(ids::active(),Some((ids,ids::Way::Down)) if ids.quirks.legacy_item_nbt)
}
fn component_id(name: &str) -> Option<i32> {
    let name = name.strip_prefix("minecraft:")?;
    KINDS.iter().find(|(n, _)| *n == name).map(|(_, id)| *id)
}
fn text(value: Option<&Tag>) -> Option<String> {
    d::as_str(value)
}
fn number(value: Option<&Tag>, default: i32) -> i32 {
    d::as_int(value, default)
}
fn list(value: Option<&Tag>) -> &[Tag] {
    match value {
        Some(Tag::List(values)) => values,
        _ => &[],
    }
}
fn int_array(value: Option<&Tag>) -> Vec<i32> {
    match value {
        Some(Tag::IntArray(values)) => values.clone(),
        _ => list(value).iter().map(|v| number(Some(v), 0)).collect(),
    }
}
fn registry_id(registry: &str, name: &str) -> Result<i32> {
    ids::legacy_registry_id(registry, name)
        .ok_or_else(|| Error::new(format!("legacy item entry missing from {registry}")))
}
fn registry_name(registry: &str, id: i32) -> Result<String> {
    ids::legacy_registry_name(registry, id)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| Error::new(format!("legacy item id missing from {registry}")))
}
fn id_tag(registry: &str, value: Option<&Tag>) -> Result<i32> {
    registry_id(
        registry,
        &text(value).ok_or_else(|| Error::new("missing legacy item identifier"))?,
    )
}
fn raw_nbt(value: &Tag) -> Component {
    let mut w = Writer::new();
    w.nbt(value);
    Component::Raw(w.data)
}
pub(super) fn read_stack(r: &mut Reader) -> Result<Option<Stack>> {
    if !r.bool()? {
        return Ok(None);
    }
    let item = ids::item(r.varint()?);
    let count = i32::from(r.i8()?);
    let tag = r.nbt()?;
    if !matches!(tag, Tag::End | Tag::Compound(_)) {
        return Err(Error::new("legacy item tag is not a compound"));
    }
    if count <= 0 || item < 0 {
        return Ok(None);
    }
    let mut saved = Tag::compound([
        ("id", d::string(&registry_name("minecraft:item", item)?)),
        ("Count", Tag::Byte(count as i8)),
    ]);
    if !matches!(tag, Tag::End) {
        d::set(&mut saved, "tag", tag.clone());
    }
    let from = ids::quirks().legacy_item_data_version;
    if from <= 0 {
        return Err(Error::new("missing legacy item data version"));
    }
    datafix::update(Ty::ItemStack, &mut saved, from, datafix::CURRENT);
    let stack = from_tag(&saved, Some((item, count)))?;
    if let Some(cache) = ids::legacy_item_cache() {
        cache.lock().unwrap().remember(&stack, tag);
    }
    Ok(Some(stack))
}

fn from_tag(saved: &Tag, known: Option<(i32, i32)>) -> Result<Stack> {
    let _nested = super::Nested::enter()?;
    let _pinned = ids::unrenumbered();
    let (item, count) = match known {
        Some(values) => values,
        None => (
            id_tag("minecraft:item", saved.get("id"))?,
            number(saved.get("count"), 1),
        ),
    };
    let mut stack = Stack::new(item, count);
    let Some(Tag::Compound(components)) = saved.get("components") else {
        return Ok(stack);
    };
    for (name, value) in components {
        let name = name.to_string_lossy();
        if let Some(removed) = name.strip_prefix('!') {
            if let Some(kind) = component_id(removed) {
                stack.removed.push(kind);
            }
            continue;
        }
        let Some(kind) = component_id(&name) else {
            continue;
        };
        let value = match kind {
            component::CUSTOM_DATA => Component::Nbt(value.clone()),
            component::MAX_STACK_SIZE..=component::DAMAGE
            | component::REPAIR_COST
            | component::MAP_ID => Component::Int(number(Some(value), 0)),
            component::UNBREAKABLE => Component::Unit,
            component::CUSTOM_NAME | component::ITEM_NAME => Component::Text(text_component(value)),
            component::LORE => {
                Component::Lore(list(Some(value)).iter().map(text_component).collect())
            }
            component::ENCHANTMENTS | component::STORED_ENCHANTMENTS => {
                let levels = value.get("levels").unwrap_or(value);
                let mut out = Vec::new();
                if let Tag::Compound(levels) = levels {
                    for (name, level) in levels {
                        if let Some(id) = ids::legacy_registry_id(
                            "minecraft:enchantment",
                            &name.to_string_lossy(),
                        ) {
                            out.push((id, number(Some(level), 0)));
                        }
                    }
                }
                Component::Enchantments(out)
            }
            component::CAN_PLACE_ON | component::CAN_BREAK => predicates(value)?,
            component::ATTRIBUTE_MODIFIERS => attributes(value)?,
            component::CUSTOM_MODEL_DATA => Component::CustomModelData {
                floats: list(value.get("floats"))
                    .iter()
                    .map(|v| d::as_number(v).map_or(0.0, |v| v.float_value()))
                    .collect(),
                flags: list(value.get("flags"))
                    .iter()
                    .map(|v| d::as_bool(Some(v), false))
                    .collect(),
                strings: list(value.get("strings"))
                    .iter()
                    .filter_map(|v| text(Some(v)))
                    .collect(),
                colors: int_array(value.get("colors")),
            },
            component::TOOLTIP_DISPLAY => Component::TooltipDisplay {
                hide: d::as_bool(value.get("hide_tooltip"), false),
                hidden: list(value.get("hidden_components"))
                    .iter()
                    .filter_map(|v| component_id(&text(Some(v))?))
                    .collect(),
            },
            component::ENCHANTMENT_GLINT_OVERRIDE => {
                Component::Bool(d::as_bool(Some(value), false))
            }
            component::DYED_COLOR => Component::Int(number(Some(value), 0)),
            component::MAP_DECORATIONS => {
                let mut value = value.clone();
                if let Tag::Compound(entries) = &mut value {
                    for entry in entries.values_mut() {
                        if let Some(name) = text(entry.get("type")) {
                            d::set(entry, "type", d::string(&d::namespaced(&name)));
                        }
                    }
                }
                raw_nbt(&value)
            }
            component::DEBUG_STICK_STATE
            | component::BUCKET_ENTITY_DATA
            | component::RECIPES
            | component::LOCK
            | component::CONTAINER_LOOT => raw_nbt(value),
            component::CHARGED_PROJECTILES | component::BUNDLE_CONTENTS => Component::Stacks(
                list(Some(value))
                    .iter()
                    .map(|v| from_tag(v, None))
                    .collect::<Result<_>>()?,
            ),
            component::POTION_CONTENTS => potion(value)?,
            component::SUSPICIOUS_STEW_EFFECTS => Component::StewEffects(
                list(Some(value))
                    .iter()
                    .map(|v| {
                        Ok((
                            id_tag("minecraft:mob_effect", v.get("id"))?,
                            number(v.get("duration"), 160),
                        ))
                    })
                    .collect::<Result<_>>()?,
            ),
            component::WRITABLE_BOOK_CONTENT => {
                let pages = list(value.get("pages"));
                let filtered = pages.iter().any(|p| p.get("filtered").is_some());
                Component::WritableBook {
                    pages: pages
                        .iter()
                        .map(|p| text(p.get("raw").or(Some(p))).unwrap_or_default())
                        .collect(),
                    filtered: if filtered {
                        pages.iter().map(|p| text(p.get("filtered"))).collect()
                    } else {
                        Vec::new()
                    },
                }
            }
            component::WRITTEN_BOOK_CONTENT => {
                let title = value.get("title").unwrap_or(&Tag::End);
                let pages = list(value.get("pages"));
                let filtered = pages.iter().any(|p| p.get("filtered").is_some());
                Component::WrittenBook(WrittenBook {
                    title: text(title.get("raw").or(Some(title))).unwrap_or_default(),
                    title_filtered: text(title.get("filtered")),
                    author: text(value.get("author")).unwrap_or_default(),
                    generation: number(value.get("generation"), 0),
                    resolved: d::as_bool(value.get("resolved"), false),
                    pages: pages
                        .iter()
                        .map(|p| text_component(p.get("raw").unwrap_or(p)))
                        .collect(),
                    pages_filtered: if filtered {
                        pages
                            .iter()
                            .map(|p| p.get("filtered").map(text_component))
                            .collect()
                    } else {
                        Vec::new()
                    },
                })
            }
            component::TRIM => Component::Trim {
                material: id_tag("minecraft:trim_material", value.get("material"))?,
                pattern: id_tag("minecraft:trim_pattern", value.get("pattern"))?,
            },
            component::ENTITY_DATA => typed_data(value, "minecraft:entity_type")?,
            component::BLOCK_ENTITY_DATA => typed_data(value, "minecraft:block_entity_type")?,
            component::INSTRUMENT => {
                Component::Instrument(id_tag("minecraft:instrument", Some(value))?)
            }
            component::LODESTONE_TRACKER => {
                let target = if let Some(target) = value.get("target") {
                    let coords = int_array(target.get("pos"));
                    if coords.len() == 3 {
                        Some((
                            text(target.get("dimension"))
                                .unwrap_or_else(|| "minecraft:overworld".into()),
                            [coords[0], coords[1], coords[2]],
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                };
                Component::LodestoneTracker {
                    target,
                    tracked: d::as_bool(value.get("tracked"), true),
                }
            }
            component::FIREWORK_EXPLOSION => Component::FireworkExplosion(explosion(value)),
            component::FIREWORKS => Component::Fireworks {
                flight: number(value.get("flight_duration"), 0),
                explosions: list(value.get("explosions"))
                    .iter()
                    .map(explosion)
                    .collect(),
            },
            component::PROFILE => Component::Profile(profile(value)),
            component::BANNER_PATTERNS => Component::BannerPatterns(
                list(Some(value))
                    .iter()
                    .map(|v| {
                        Ok((
                            id_tag("minecraft:banner_pattern", v.get("pattern"))?,
                            dye(v.get("color")),
                        ))
                    })
                    .collect::<Result<_>>()?,
            ),
            component::BASE_COLOR => Component::Int(dye(Some(value))),
            component::POT_DECORATIONS => decorations(value)?,
            component::CONTAINER => container(value)?,
            component::BLOCK_STATE => {
                let mut w = Writer::new();
                let Tag::Compound(map) = value else {
                    return Err(Error::new("block state is not a map"));
                };
                w.varint(map.len() as i32);
                for (k, v) in map {
                    w.string(&k.to_string_lossy());
                    w.string(&text(Some(v)).unwrap_or_default());
                }
                Component::Raw(w.data)
            }
            component::BEES => bees(value)?,
            _ => continue,
        };
        stack.added.push((kind, value));
    }
    Ok(stack)
}

fn dye(value: Option<&Tag>) -> i32 {
    text(value)
        .and_then(|s| DYES.iter().position(|v| *v == s))
        .map_or(0, |i| i as i32)
}
fn text_component(value: &Tag) -> Tag {
    match value {
        Tag::Compound(map) if map.len() == 1 => {
            value.get("text").cloned().unwrap_or_else(|| value.clone())
        }
        Tag::List(values) if values.len() == 1 => text_component(&values[0]),
        _ => value.clone(),
    }
}
fn explosion(value: &Tag) -> FireworkExplosion {
    FireworkExplosion {
        shape: text(value.get("shape"))
            .and_then(|s| {
                ["small_ball", "large_ball", "star", "creeper", "burst"]
                    .iter()
                    .position(|v| *v == s)
            })
            .unwrap_or(0) as i32,
        colors: int_array(value.get("colors")),
        fade: int_array(value.get("fade_colors")),
        trail: d::as_bool(value.get("has_trail"), false),
        twinkle: d::as_bool(value.get("has_twinkle"), false),
    }
}
fn uuid(value: Option<&Tag>) -> Option<u128> {
    let parts = int_array(value);
    (parts.len() == 4).then(|| {
        parts
            .iter()
            .fold(0u128, |n, part| (n << 32) | u128::from(*part as u32))
    })
}
fn profile(value: &Tag) -> Profile {
    Profile {
        name: text(value.get("name")),
        id: uuid(value.get("id")),
        skin: SkinPatch::default(),
        properties: list(value.get("properties"))
            .iter()
            .map(|v| {
                (
                    text(v.get("name")).unwrap_or_default(),
                    text(v.get("value")).unwrap_or_default(),
                    text(v.get("signature")),
                )
            })
            .collect(),
    }
}
fn typed_data(value: &Tag, registry: &str) -> Result<Component> {
    let mut data = value.clone();
    let id = id_tag(registry, data.get("id"))?;
    d::remove(&mut data, "id");
    let mut w = Writer::new();
    w.varint(id);
    w.nbt(&data);
    Ok(Component::Raw(w.data))
}
fn container(value: &Tag) -> Result<Component> {
    let mut contents = Vec::new();
    for entry in list(Some(value)) {
        let slot = number(entry.get("slot"), -1);
        if (0..256).contains(&slot)
            && let Some(item) = entry.get("item")
        {
            contents.push((slot as usize, from_tag(item, None)?));
        }
    }
    let mut w = Writer::new();
    let n = contents.iter().map(|(slot, _)| slot + 1).max().unwrap_or(0);
    w.varint(n as i32);
    for slot in 0..n {
        let item = contents.iter().find(|(i, _)| *i == slot);
        w.bool(item.is_some());
        if let Some((_, item)) = item {
            Template::write(item, &mut w);
        }
    }
    Ok(Component::Raw(w.data))
}
fn decorations(value: &Tag) -> Result<Component> {
    let mut w = Writer::new();
    for side in ["back", "left", "right", "front"] {
        let entry = value.get(side);
        w.bool(entry.is_some());
        if let Some(entry) = entry {
            let item = if let Tag::String(_) = entry {
                Stack::new(id_tag("minecraft:item", Some(entry))?, 1)
            } else {
                from_tag(entry, None)?
            };
            Template::write(&item, &mut w);
        }
    }
    Ok(Component::Raw(w.data))
}

fn attributes(value: &Tag) -> Result<Component> {
    let entries = list(value.get("modifiers").or(Some(value)));
    let mut w = Writer::new();
    w.varint(entries.len() as i32);
    for entry in entries {
        w.varint(id_tag("minecraft:attribute", entry.get("type"))?);
        w.string(&text(entry.get("id")).ok_or_else(|| Error::new("attribute modifier has no id"))?);
        w.f64(d::as_double(entry.get("amount"), 0.0));
        w.varint(match text(entry.get("operation")).as_deref() {
            Some("add_multiplied_base") => 1,
            Some("add_multiplied_total") => 2,
            _ => 0,
        });
        w.varint(
            text(entry.get("slot"))
                .and_then(|s| SLOTS.iter().position(|v| *v == s))
                .unwrap_or(0) as i32,
        );
        w.varint(0);
    }
    Ok(Component::Raw(w.data))
}
fn predicates(value: &Tag) -> Result<Component> {
    let predicates = list(value.get("predicates").or(Some(value)));
    let mut w = Writer::new();
    w.varint(predicates.len() as i32);
    for predicate in predicates {
        let blocks = predicate.get("blocks");
        w.bool(blocks.is_some());
        if let Some(blocks) = blocks {
            if let Some(tag) =
                text(Some(blocks)).and_then(|s| s.strip_prefix('#').map(str::to_owned))
            {
                w.varint(0);
                w.string(&tag);
            } else {
                let names = if matches!(blocks, Tag::String(_)) {
                    vec![blocks]
                } else {
                    list(Some(blocks)).iter().collect()
                };
                w.varint(names.len() as i32 + 1);
                for name in names {
                    w.varint(id_tag("minecraft:block", Some(name))?);
                }
            }
        }
        let properties = predicate.get("state");
        w.bool(properties.is_some());
        if let Some(Tag::Compound(properties)) = properties {
            w.varint(properties.len() as i32);
            for (name, matcher) in properties {
                w.string(&name.to_string_lossy());
                let exact = text(Some(matcher));
                w.bool(exact.is_some());
                if let Some(exact) = exact {
                    w.string(&exact);
                } else {
                    for field in ["min", "max"] {
                        let bound = text(matcher.get(field));
                        w.bool(bound.is_some());
                        if let Some(bound) = bound {
                            w.string(&bound);
                        }
                    }
                }
            }
        } else if properties.is_some() {
            return Err(Error::new("invalid predicate properties"));
        }
        let nbt = predicate.get("nbt");
        w.bool(nbt.is_some());
        if let Some(nbt) = nbt {
            let parsed;
            let nbt = if let Some(snbt) = text(Some(nbt)) {
                let (value, used) = horizon_core::nbt::parse_snbt(&snbt).map_err(Error::new)?;
                if used != snbt.len() {
                    return Err(Error::new("trailing predicate SNBT"));
                }
                parsed = value;
                &parsed
            } else {
                nbt
            };
            w.nbt(nbt);
        }
        w.varint(0);
        w.varint(0); // No component matchers existed in legacy predicates.
    }
    Ok(Component::Raw(w.data))
}
fn effect(value: &Tag, w: &mut Writer) -> Result<()> {
    w.varint(id_tag("minecraft:mob_effect", value.get("id"))?);
    let mut current = value;
    loop {
        w.varint(number(current.get("amplifier"), 0).clamp(0, 255));
        w.varint(number(current.get("duration"), 0));
        w.bool(d::as_bool(current.get("ambient"), false));
        let particles = d::as_bool(current.get("show_particles"), true);
        w.bool(particles);
        w.bool(d::as_bool(current.get("show_icon"), particles));
        let hidden = current.get("hidden_effect");
        w.bool(hidden.is_some());
        let Some(hidden) = hidden else {
            break;
        };
        current = hidden;
    }
    Ok(())
}
fn potion(value: &Tag) -> Result<Component> {
    let potion = value
        .get("potion")
        .map(|v| id_tag("minecraft:potion", Some(v)))
        .transpose()?;
    let color = value.get("custom_color").map(|v| number(Some(v), 0));
    let effects = list(value.get("custom_effects"));
    let name = text(value.get("custom_name"));
    let mut w = Writer::new();
    w.varint(effects.len() as i32);
    for entry in effects {
        effect(entry, &mut w)?;
    }
    w.bool(name.is_some());
    if let Some(name) = &name {
        w.string(name);
    }
    Ok(Component::Potion {
        potion,
        color,
        rest: if effects.is_empty() && name.is_none() {
            Vec::new()
        } else {
            w.data
        },
    })
}

pub(super) fn write_stack(stack: Option<&Stack>, w: &mut Writer) {
    let Some(stack) = stack else {
        w.bool(false);
        return;
    };
    let item = ids::item(stack.item);
    if item < 0 || !(1..=127).contains(&stack.count) {
        w.bool(false);
        return;
    }
    let cached = ids::legacy_item_cache().and_then(|cache| cache.lock().unwrap().original(stack));
    let from_cache = cached.is_some();
    let tag = if let Some(tag) = cached {
        tag
    } else {
        let Ok(tag) = legacy_tag(stack) else {
            w.bool(false);
            return;
        };
        tag
    };
    w.bool(true);
    w.varint(item);
    w.i8(stack.count as i8);
    if !from_cache && matches!(&tag, Tag::Compound(map) if map.is_empty()) {
        w.nbt(&Tag::End);
    } else {
        w.nbt(&tag);
    }
}
fn set_sub(tag: &mut Tag, outer: &str, key: &str, value: Tag) {
    if !matches!(tag.get(outer), Some(Tag::Compound(_))) {
        d::set(tag, outer, d::empty_map());
    }
    d::set(tag.get_mut(outer).unwrap(), key, value);
}
fn json_text(value: &Tag) -> Tag {
    fn fix(value: &mut datafix::json::Json) {
        use datafix::json::Json;
        match value {
            Json::Obj(entries) => {
                for (name, value) in entries {
                    let name = String::from_utf16_lossy(name);
                    if matches!(
                        name.as_str(),
                        "bold" | "italic" | "underlined" | "strikethrough" | "obfuscated"
                    ) {
                        if let Json::Num(n) = value {
                            *value = Json::Bool(n != "0");
                        }
                    } else {
                        fix(value);
                    }
                }
            }
            Json::Arr(entries) => entries.iter_mut().for_each(fix),
            _ => {}
        }
    }
    // The legacy JSON spelling of the events, as everything else written here.
    let mut value = value.clone();
    crate::adapter::client_session::text_down::component_down(&mut value);
    let mut json = datafix::json::from_nbt(&value);
    fix(&mut json);
    Tag::String(horizon_core::nbt::JavaString(
        datafix::json::to_stable_string(&json),
    ))
}
fn uuid_tag(uuid: u128) -> Tag {
    Tag::IntArray((0..4).map(|i| (uuid >> (96 - i * 32)) as i32).collect())
}
fn legacy_saved(stack: &Stack) -> Result<Tag> {
    let tag = legacy_tag(stack)?;
    let mut result = Tag::compound([
        (
            "id",
            d::string(&registry_name("minecraft:item", stack.item)?),
        ),
        ("Count", Tag::Byte(stack.count as i8)),
    ]);
    if !matches!(&tag, Tag::Compound(m) if m.is_empty()) {
        d::set(&mut result, "tag", tag);
    }
    Ok(result)
}
fn legacy_tag(stack: &Stack) -> Result<Tag> {
    let _pinned = ids::unrenumbered();
    let mut tag = match stack.component(component::CUSTOM_DATA) {
        Some(Component::Nbt(tag @ Tag::Compound(_))) => tag.clone(),
        _ => d::empty_map(),
    };
    let mut hide = 0;
    for (kind, value) in &stack.added {
        match (*kind, value) {
            (component::DAMAGE, Component::Int(value)) => {
                d::set(&mut tag, "Damage", Tag::Int(*value))
            }
            (component::REPAIR_COST, Component::Int(value)) => {
                d::set(&mut tag, "RepairCost", Tag::Int(*value))
            }
            (component::UNBREAKABLE, Component::Unit) => {
                d::set(&mut tag, "Unbreakable", Tag::Byte(1))
            }
            (component::CUSTOM_NAME | component::ITEM_NAME, Component::Text(value)) => {
                set_sub(&mut tag, "display", "Name", json_text(value))
            }
            (component::LORE, Component::Lore(values)) => set_sub(
                &mut tag,
                "display",
                "Lore",
                Tag::List(values.iter().map(json_text).collect()),
            ),
            (
                component::ENCHANTMENTS | component::STORED_ENCHANTMENTS,
                Component::Enchantments(values),
            ) => {
                let values = values
                    .iter()
                    .map(|(id, level)| {
                        Ok(Tag::compound([
                            (
                                "id",
                                d::string(&registry_name("minecraft:enchantment", *id)?),
                            ),
                            ("lvl", Tag::Short(*level as i16)),
                        ]))
                    })
                    .collect::<Result<Vec<_>>>()?;
                d::set(
                    &mut tag,
                    if *kind == component::ENCHANTMENTS {
                        "Enchantments"
                    } else {
                        "StoredEnchantments"
                    },
                    Tag::List(values),
                );
            }
            (component::CUSTOM_MODEL_DATA, Component::CustomModelData { floats, .. }) => {
                if let Some(value) = floats.first() {
                    d::set(&mut tag, "CustomModelData", Tag::Int(*value as i32));
                }
            }
            (component::TOOLTIP_DISPLAY, Component::TooltipDisplay { hide: all, hidden }) => {
                if *all {
                    hide |= 255;
                }
                for kind in hidden {
                    hide |= match *kind {
                        component::ENCHANTMENTS => 1,
                        component::ATTRIBUTE_MODIFIERS => 2,
                        component::UNBREAKABLE => 4,
                        component::CAN_BREAK => 8,
                        component::CAN_PLACE_ON => 16,
                        component::STORED_ENCHANTMENTS => 32,
                        component::DYED_COLOR => 64,
                        component::TRIM => 128,
                        k if v1_21_4::ADDITIONAL.contains(&k) => 32,
                        _ => 0,
                    };
                }
            }
            (component::ENCHANTMENT_GLINT_OVERRIDE, Component::Bool(true)) => {
                if stack.component(component::ENCHANTMENTS).is_none() {
                    d::set(&mut tag, "Enchantments", Tag::List(Vec::new()));
                }
            }
            (component::DYED_COLOR, Component::Int(value)) => {
                set_sub(&mut tag, "display", "color", Tag::Int(*value))
            }
            (component::MAP_ID, Component::Int(value)) => d::set(&mut tag, "map", Tag::Int(*value)),
            (
                component::CHARGED_PROJECTILES | component::BUNDLE_CONTENTS,
                Component::Stacks(values),
            ) => {
                d::set(
                    &mut tag,
                    if *kind == component::CHARGED_PROJECTILES {
                        "ChargedProjectiles"
                    } else {
                        "Items"
                    },
                    Tag::List(values.iter().map(legacy_saved).collect::<Result<_>>()?),
                );
                if *kind == component::CHARGED_PROJECTILES {
                    d::set(&mut tag, "Charged", Tag::Byte(i8::from(!values.is_empty())));
                }
            }
            (
                component::POTION_CONTENTS,
                Component::Potion {
                    potion,
                    color,
                    rest,
                },
            ) => {
                if let Some(id) = potion {
                    d::set(
                        &mut tag,
                        "Potion",
                        d::string(&registry_name("minecraft:potion", *id)?),
                    );
                }
                if let Some(color) = color {
                    d::set(&mut tag, "CustomPotionColor", Tag::Int(*color));
                }
                if !rest.is_empty() {
                    let mut r = Reader::new(rest);
                    let n = r.count(65536)?;
                    let effects = (0..n)
                        .map(|_| legacy_effect(&mut r))
                        .collect::<Result<Vec<_>>>()?;
                    if !effects.is_empty() {
                        d::set(&mut tag, "custom_potion_effects", Tag::List(effects));
                    }
                    if r.bool()? {
                        r.string(32767)?;
                    } // New custom potion names have no old field.
                }
            }
            (component::SUSPICIOUS_STEW_EFFECTS, Component::StewEffects(values)) => d::set(
                &mut tag,
                "effects",
                Tag::List(
                    values
                        .iter()
                        .map(|(id, duration)| {
                            Ok(Tag::compound([
                                (
                                    "id",
                                    d::string(&registry_name("minecraft:mob_effect", *id)?),
                                ),
                                ("duration", Tag::Int(*duration)),
                            ]))
                        })
                        .collect::<Result<_>>()?,
                ),
            ),
            (component::WRITABLE_BOOK_CONTENT, Component::WritableBook { pages, filtered }) => {
                d::set(
                    &mut tag,
                    "pages",
                    Tag::List(pages.iter().map(|s| d::string(s)).collect()),
                );
                let mut filtered_pages = d::empty_map();
                for (i, value) in filtered.iter().enumerate() {
                    if let Some(value) = value {
                        d::set(&mut filtered_pages, &i.to_string(), d::string(value));
                    }
                }
                if !matches!(&filtered_pages,Tag::Compound(m) if m.is_empty()) {
                    d::set(&mut tag, "filtered_pages", filtered_pages);
                }
            }
            (component::WRITTEN_BOOK_CONTENT, Component::WrittenBook(book)) => {
                d::set(&mut tag, "title", d::string(&book.title));
                d::set(&mut tag, "author", d::string(&book.author));
                d::set(&mut tag, "generation", Tag::Int(book.generation));
                d::set(&mut tag, "resolved", Tag::Byte(i8::from(book.resolved)));
                if let Some(filtered) = &book.title_filtered {
                    d::set(&mut tag, "filtered_title", d::string(filtered));
                }
                d::set(
                    &mut tag,
                    "pages",
                    Tag::List(book.pages.iter().map(json_text).collect()),
                );
                let mut filtered_pages = d::empty_map();
                for (i, value) in book.pages_filtered.iter().enumerate() {
                    if let Some(value) = value {
                        d::set(&mut filtered_pages, &i.to_string(), json_text(value));
                    }
                }
                if !matches!(&filtered_pages,Tag::Compound(m) if m.is_empty()) {
                    d::set(&mut tag, "filtered_pages", filtered_pages);
                }
            }
            (component::TRIM, Component::Trim { material, pattern }) => d::set(
                &mut tag,
                "Trim",
                Tag::compound([
                    (
                        "material",
                        d::string(&registry_name("minecraft:trim_material", *material)?),
                    ),
                    (
                        "pattern",
                        d::string(&registry_name("minecraft:trim_pattern", *pattern)?),
                    ),
                ]),
            ),
            (component::INSTRUMENT, Component::Instrument(id)) => d::set(
                &mut tag,
                "instrument",
                d::string(&registry_name("minecraft:instrument", *id)?),
            ),
            (component::LODESTONE_TRACKER, Component::LodestoneTracker { target, tracked }) => {
                if let Some((dimension, [x, y, z])) = target {
                    d::set(&mut tag, "LodestoneDimension", d::string(dimension));
                    d::set(
                        &mut tag,
                        "LodestonePos",
                        Tag::compound([
                            ("X", Tag::Int(*x)),
                            ("Y", Tag::Int(*y)),
                            ("Z", Tag::Int(*z)),
                        ]),
                    );
                }
                d::set(&mut tag, "LodestoneTracked", Tag::Byte(i8::from(*tracked)));
            }
            (component::FIREWORK_EXPLOSION, Component::FireworkExplosion(value)) => {
                d::set(&mut tag, "Explosion", legacy_explosion(value))
            }
            (component::FIREWORKS, Component::Fireworks { flight, .. }) => {
                set_sub(&mut tag, "Fireworks", "Flight", Tag::Byte(*flight as i8))
            }
            (component::PROFILE, Component::Profile(profile)) => {
                d::set(&mut tag, "SkullOwner", legacy_profile(profile))
            }
            (component::BANNER_PATTERNS, Component::BannerPatterns(layers)) => {
                let layers = layers
                    .iter()
                    .map(|(id, color)| {
                        Ok(Tag::compound([
                            (
                                "Pattern",
                                d::string(banner_code(&registry_name(
                                    "minecraft:banner_pattern",
                                    *id,
                                )?)),
                            ),
                            ("Color", Tag::Int(*color)),
                        ]))
                    })
                    .collect::<Result<Vec<_>>>()?;
                set_sub(&mut tag, "BlockEntityTag", "Patterns", Tag::List(layers));
            }
            (component::BASE_COLOR, Component::Int(color)) => {
                set_sub(&mut tag, "BlockEntityTag", "Base", Tag::Int(*color))
            }
            (kind, Component::Raw(bytes)) => legacy_raw(&mut tag, kind, bytes)?,
            _ => {}
        }
        if let (component::FIREWORKS, Component::Fireworks { explosions, .. }) = (*kind, value)
            && !explosions.is_empty()
        {
            set_sub(
                &mut tag,
                "Fireworks",
                "Explosions",
                Tag::List(explosions.iter().map(legacy_explosion).collect()),
            );
        }
    }
    if hide != 0 {
        d::set(&mut tag, "HideFlags", Tag::Int(hide));
    }
    Ok(tag)
}
fn legacy_explosion(value: &FireworkExplosion) -> Tag {
    let mut out = Tag::compound([
        ("Type", Tag::Byte(value.shape as i8)),
        ("Colors", Tag::IntArray(value.colors.clone())),
    ]);
    if !value.fade.is_empty() {
        d::set(&mut out, "FadeColors", Tag::IntArray(value.fade.clone()));
    }
    if value.trail {
        d::set(&mut out, "Trail", Tag::Byte(1));
    }
    if value.twinkle {
        d::set(&mut out, "Flicker", Tag::Byte(1));
    }
    out
}
fn legacy_profile(profile: &Profile) -> Tag {
    let mut tag = d::empty_map();
    if let Some(name) = &profile.name {
        d::set(&mut tag, "Name", d::string(name));
    }
    if let Some(id) = profile.id {
        d::set(&mut tag, "Id", uuid_tag(id));
    }
    let mut properties = d::empty_map();
    for (name, value, signature) in &profile.properties {
        let mut entry = Tag::compound([("Value", d::string(value))]);
        if let Some(signature) = signature {
            d::set(&mut entry, "Signature", d::string(signature));
        }
        if properties.get(name).is_none() {
            d::set(&mut properties, name, Tag::List(Vec::new()));
        }
        if let Some(Tag::List(values)) = properties.get_mut(name) {
            values.push(entry);
        }
    }
    if !profile.properties.is_empty() {
        d::set(&mut tag, "Properties", properties);
    }
    tag
}
fn legacy_effect(r: &mut Reader) -> Result<Tag> {
    let id = r.varint()?;
    let mut details = Vec::new();
    loop {
        let amplifier = r.varint()?;
        let duration = r.varint()?;
        let ambient = r.bool()?;
        let particles = r.bool()?;
        let icon = r.bool()?;
        details.push(Tag::compound([
            ("amplifier", Tag::Byte(amplifier as i8)),
            ("duration", Tag::Int(duration)),
            ("ambient", Tag::Byte(i8::from(ambient))),
            ("show_particles", Tag::Byte(i8::from(particles))),
            ("show_icon", Tag::Byte(i8::from(icon))),
        ]));
        if !r.bool()? {
            break;
        }
    }
    let mut result = details.pop().unwrap();
    while let Some(mut outer) = details.pop() {
        d::set(&mut outer, "hidden_effect", result);
        result = outer;
    }
    d::set(
        &mut result,
        "id",
        d::string(&registry_name("minecraft:mob_effect", id)?),
    );
    Ok(result)
}

fn bees(value: &Tag) -> Result<Component> {
    let entries = list(Some(value));
    let mut w = Writer::new();
    w.varint(entries.len() as i32);
    for entry in entries {
        let data = entry
            .get("entity_data")
            .ok_or_else(|| Error::new("bee has no entity data"))?;
        let Component::Raw(data) = typed_data(data, "minecraft:entity_type")? else {
            unreachable!();
        };
        w.bytes(&data);
        w.varint(number(entry.get("ticks_in_hive"), 0));
        w.varint(number(entry.get("min_ticks_in_hive"), 0));
    }
    Ok(Component::Raw(w.data))
}
fn legacy_raw(tag: &mut Tag, kind: i32, bytes: &[u8]) -> Result<()> {
    let mut r = Reader::new(bytes);
    match kind {
        component::MAP_DECORATIONS => {
            const ICONS: &[&str] = &[
                "player",
                "frame",
                "red_marker",
                "blue_marker",
                "target_x",
                "target_point",
                "player_off_map",
                "player_off_limits",
                "mansion",
                "monument",
                "banner_white",
                "banner_orange",
                "banner_magenta",
                "banner_light_blue",
                "banner_yellow",
                "banner_lime",
                "banner_pink",
                "banner_gray",
                "banner_light_gray",
                "banner_cyan",
                "banner_purple",
                "banner_blue",
                "banner_brown",
                "banner_green",
                "banner_red",
                "banner_black",
                "red_x",
                "village_desert",
                "village_plains",
                "village_savanna",
                "village_snowy",
                "village_taiga",
                "jungle_temple",
                "swamp_hut",
            ];
            let mut entries = Vec::new();
            if let Tag::Compound(values) = r.nbt()? {
                for (id, value) in values {
                    let ty = text(value.get("type")).and_then(|n| {
                        ICONS
                            .iter()
                            .position(|v| *v == n.strip_prefix("minecraft:").unwrap_or(&n))
                    });
                    if let Some(ty) = ty {
                        entries.push(Tag::compound([
                            ("id", Tag::String(id)),
                            ("type", Tag::Byte(ty as i8)),
                            (
                                "x",
                                Tag::Double(d::as_double(value.get("x"), 0.0).to_bits()),
                            ),
                            (
                                "z",
                                Tag::Double(d::as_double(value.get("z"), 0.0).to_bits()),
                            ),
                            (
                                "rot",
                                Tag::Double(d::as_double(value.get("rotation"), 0.0).to_bits()),
                            ),
                        ]));
                    }
                }
            }
            d::set(tag, "Decorations", Tag::List(entries));
        }
        component::CAN_PLACE_ON | component::CAN_BREAK => d::set(
            tag,
            if kind == component::CAN_PLACE_ON {
                "CanPlaceOn"
            } else {
                "CanDestroy"
            },
            Tag::List(
                legacy_predicates(&mut r)?
                    .iter()
                    .map(|s| d::string(s))
                    .collect(),
            ),
        ),
        component::ATTRIBUTE_MODIFIERS => d::set(
            tag,
            "AttributeModifiers",
            Tag::List(legacy_attributes(&mut r)?),
        ),
        component::DEBUG_STICK_STATE => d::set(tag, "DebugProperty", r.nbt()?),
        component::ENTITY_DATA | component::BLOCK_ENTITY_DATA => {
            let id = r.varint()?;
            let mut data = r.nbt()?;
            if let Some(name) = data.get("CustomName").cloned() {
                d::set(&mut data, "CustomName", json_text(&name));
            }
            d::set(
                &mut data,
                "id",
                d::string(&registry_name(
                    if kind == component::ENTITY_DATA {
                        "minecraft:entity_type"
                    } else {
                        "minecraft:block_entity_type"
                    },
                    id,
                )?),
            );
            d::set(
                tag,
                if kind == component::ENTITY_DATA {
                    "EntityTag"
                } else {
                    "BlockEntityTag"
                },
                data,
            );
        }
        component::BUCKET_ENTITY_DATA => {
            if let Tag::Compound(data) = r.nbt()? {
                for (key, value) in data {
                    d::set(tag, &key.to_string_lossy(), value);
                }
            }
        }
        component::RECIPES => d::set(tag, "Recipes", r.nbt()?),
        component::POT_DECORATIONS => {
            let mut sherds = Vec::new();
            for _ in 0..4 {
                sherds.push(if r.bool()? {
                    d::string(&registry_name(
                        "minecraft:item",
                        Template::read(&mut r)?.item,
                    )?)
                } else {
                    d::string("minecraft:brick")
                });
            }
            set_sub(tag, "BlockEntityTag", "sherds", Tag::List(sherds));
        }
        component::CONTAINER => {
            let mut items = Vec::new();
            for slot in 0..r.count(256)? {
                if r.bool()? {
                    let mut item = legacy_saved(&Template::read(&mut r)?)?;
                    d::set(&mut item, "Slot", Tag::Byte(slot as i8));
                    items.push(item);
                }
            }
            set_sub(tag, "BlockEntityTag", "Items", Tag::List(items));
        }
        component::BLOCK_STATE => {
            let mut state = d::empty_map();
            for _ in 0..r.count(65536)? {
                let key = r.string(32767)?;
                d::set(&mut state, &key, d::string(&r.string(32767)?));
            }
            d::set(tag, "BlockStateTag", state);
        }
        component::BEES => {
            let mut bees = Vec::new();
            for _ in 0..r.count(65536)? {
                let id = r.varint()?;
                let mut data = r.nbt()?;
                if let Some(name) = data.get("CustomName").cloned() {
                    d::set(&mut data, "CustomName", json_text(&name));
                }
                d::set(
                    &mut data,
                    "id",
                    d::string(&registry_name("minecraft:entity_type", id)?),
                );
                bees.push(Tag::compound([
                    ("EntityData", data),
                    ("TicksInHive", Tag::Int(r.varint()?)),
                    ("MinOccupationTicks", Tag::Int(r.varint()?)),
                ]));
            }
            set_sub(tag, "BlockEntityTag", "Bees", Tag::List(bees));
        }
        component::LOCK => {
            let value = r.nbt()?;
            if let Some(Tag::String(value)) = value
                .get("components")
                .and_then(|c| c.get("minecraft:custom_name"))
                && let Some(datafix::json::Json::Str(name)) = datafix::json::parse_strict(&value.0)
            {
                set_sub(
                    tag,
                    "BlockEntityTag",
                    "Lock",
                    Tag::String(horizon_core::nbt::JavaString(name)),
                );
            }
        }
        component::CONTAINER_LOOT => {
            let value = r.nbt()?;
            if let Some(table) = value.get("loot_table") {
                set_sub(tag, "BlockEntityTag", "LootTable", table.clone());
            }
            if let Some(seed) = value.get("seed") {
                set_sub(tag, "BlockEntityTag", "LootTableSeed", seed.clone());
            }
        }
        // New components without an old NBT equivalent cannot be represented by this wire version.
        _ => {}
    }
    Ok(())
}
fn legacy_attributes(r: &mut Reader) -> Result<Vec<Tag>> {
    let mut attributes = Vec::new();
    for _ in 0..r.count(65536)? {
        let attribute = registry_name("minecraft:attribute", r.varint()?)?;
        let id = r.string(32767)?;
        let amount = r.f64()?;
        let operation = r.varint()?;
        let slot = r.varint()?;
        match r.varint()? {
            0 | 1 => {}
            2 => {
                r.nbt()?;
            }
            _ => return Err(Error::new("unknown modifier display")),
        }
        let mut value = Tag::compound([
            ("AttributeName", d::string(&attribute)),
            ("Name", d::string(v1_20_5::modifier_name(&id))),
            ("UUID", uuid_tag(v1_20_5::modifier_uuid(&id))),
            ("Amount", Tag::Double(amount.to_bits())),
            ("Operation", Tag::Int(operation)),
        ]);
        if let Some(name) = usize::try_from(slot).ok().and_then(|i| SLOTS.get(i))
            && slot != 0
        {
            d::set(&mut value, "Slot", d::string(name));
        }
        attributes.push(value);
    }
    Ok(attributes)
}
fn legacy_predicates(r: &mut Reader) -> Result<Vec<String>> {
    let mut result = Vec::new();
    for _ in 0..r.count(65536)? {
        let mut blocks = Vec::new();
        if r.bool()? {
            let n = r.varint()?;
            if n == 0 {
                blocks.push(format!("#{}", r.string(32767)?));
            } else {
                let count =
                    usize::try_from(n - 1).map_err(|_| Error::new("negative holder set"))?;
                if count > r.remaining() {
                    return Err(Error::new("holder set past end"));
                }
                for _ in 0..count {
                    blocks.push(registry_name("minecraft:block", r.varint()?)?);
                }
            }
        }
        let mut states = Vec::new();
        let mut representable = true;
        if r.bool()? {
            for _ in 0..r.count(65536)? {
                let key = r.string(32767)?;
                if r.bool()? {
                    states.push(format!("{key}={}", r.string(32767)?));
                } else {
                    for _ in 0..2 {
                        if r.bool()? {
                            r.string(32767)?;
                        }
                    }
                    representable = false;
                }
            }
        }
        let nbt = if r.bool()? {
            horizon_world::snbt_text::to_snbt(&r.nbt()?)
        } else {
            String::new()
        };
        // Consume modern matchers even though this older syntax cannot express them.
        let start = r.position();
        skip::component_matchers(r)?;
        if r.since(start) != [0, 0] {
            representable = false;
        }
        if representable {
            let state = if states.is_empty() {
                String::new()
            } else {
                format!("[{}]", states.join(","))
            };
            for block in blocks {
                result.push(format!("{block}{state}{nbt}"));
            }
        }
    }
    Ok(result)
}
fn banner_code(name: &str) -> &str {
    match name.strip_prefix("minecraft:").unwrap_or(name) {
        "base" => "b",
        "square_bottom_left" => "bl",
        "square_bottom_right" => "br",
        "square_top_left" => "tl",
        "square_top_right" => "tr",
        "stripe_bottom" => "bs",
        "stripe_top" => "ts",
        "stripe_left" => "ls",
        "stripe_right" => "rs",
        "stripe_center" => "cs",
        "stripe_middle" => "ms",
        "stripe_downright" => "drs",
        "stripe_downleft" => "dls",
        "small_stripes" => "ss",
        "cross" => "cr",
        "straight_cross" => "sc",
        "triangle_bottom" => "bt",
        "triangle_top" => "tt",
        "triangles_bottom" => "bts",
        "triangles_top" => "tts",
        "diagonal_left" => "ld",
        "diagonal_up_right" => "rd",
        "diagonal_up_left" => "lud",
        "diagonal_right" => "rud",
        "circle" => "mc",
        "rhombus" => "mr",
        "half_vertical" => "vh",
        "half_horizontal" => "hh",
        "half_vertical_right" => "vhr",
        "half_horizontal_bottom" => "hhb",
        "border" => "bo",
        "curly_border" => "cbo",
        "gradient" => "gra",
        "gradient_up" => "gru",
        "bricks" => "bri",
        "globe" => "glb",
        "creeper" => "cre",
        "skull" => "sku",
        "flower" => "flo",
        "mojang" => "moj",
        "piglin" => "pig",
        _ => name,
    }
}

#[cfg(test)]
mod tests;
