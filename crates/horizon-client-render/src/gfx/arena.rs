//! One vertex buffer for every terrain section: sections own ranges of it, so
//! a frame binds it once and draws every section with indirect multi-draw.
//! Translucent quads can have an arena of their own (`Arena::translucent`),
//! with pages up to `LARGE_PAGE_BYTES`, and their sorted indices too
//! (`Arena::translucent_indices`): their back-to-front list then stays in one
//! page of each and draws in a few multi-draws.
use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc;
#[cfg(test)]
#[path = "arena/source_tests.rs"]
mod source_tests;

/// Ranges are rounded up to this many vertices to limit fragmentation, and
/// start at multiples of it (`flat` names sections by these blocks).
pub const GRAIN: u64 = 64;
/// Bytes of a quad's `TerrainSource` in a page's source buffer, at its first slot over 4.
const QUAD_SOURCE_BYTES: u64 = std::mem::size_of::<crate::mesher::TerrainSource>() as u64;
/// The largest page of the section arena, and of arenas shaders bind whole
/// as storage, in bytes.
pub const PAGE_BYTES: u64 = 256 << 20;
/// The largest page of an arena no shader binds as storage: under 2 GiB, where
/// DirectX 12 and OpenGL cap buffers (`i32::MAX`), with room for the bytes
/// wgpu-core adds to vertex buffers; the device's own limit still applies.
pub const LARGE_PAGE_BYTES: u64 = (1 << 31) - (1 << 20);

/// Free vertex ranges: start -> length, never adjacent.
#[derive(Debug)]
struct FreeList {
    ranges: BTreeMap<u64, u64>,
    /// Total free vertices across `ranges`, maintained in O(1).
    total: u64,
    /// Upper bound on the largest single free range in `ranges`:
    /// raised on `give`/`give_all`, tightened whenever `take(len)` misses.
    max_bound: u64,
}

impl PartialEq for FreeList {
    fn eq(&self, other: &Self) -> bool {
        self.ranges == other.ranges && self.total == other.total
    }
}

impl FreeList {
    fn new(capacity: u64) -> Self {
        Self {
            ranges: BTreeMap::from([(0, capacity)]),
            total: capacity,
            max_bound: capacity,
        }
    }
    #[cfg(test)]
    fn from_ranges(ranges: BTreeMap<u64, u64>) -> Self {
        let total = ranges.values().sum();
        let max_bound = ranges.values().copied().max().unwrap_or(0);
        Self {
            ranges,
            total,
            max_bound,
        }
    }
    /// First fit, skipping pages whose total or largest free range cannot hold `len`.
    fn take(&mut self, len: u64) -> Option<u64> {
        if len > self.total || len > self.max_bound {
            return None;
        }
        let Some((&start, &free)) = self.ranges.iter().find(|(_, l)| **l >= len) else {
            self.max_bound = self.max_bound.min(len.saturating_sub(1));
            return None;
        };
        self.ranges.remove(&start);
        if free > len {
            self.ranges.insert(start + len, free - len);
        }
        self.total -= len;
        if self.total == 0 {
            self.max_bound = 0;
        } else if self.ranges.len() == 1 {
            self.max_bound = self.total;
        } else {
            self.max_bound = self.max_bound.min(self.total);
        }
        Some(start)
    }
    fn give(&mut self, start: u64, len: u64) {
        self.total += len;
        let (mut start, mut len) = (start, len);
        if let Some((&prev, &prev_len)) = self.ranges.range(..start).next_back()
            && prev + prev_len == start
        {
            self.ranges.remove(&prev);
            start = prev;
            len += prev_len;
        }
        if let Some(next_len) = self.ranges.remove(&(start + len)) {
            len += next_len;
        }
        self.max_bound = self.max_bound.max(len);
        self.ranges.insert(start, len);
    }
    /// `give` for many ranges: one merge of the sorted ranges into the list,
    /// where giving them one by one costs a few tree lookups each.
    fn give_all(&mut self, mut ranges: Vec<(u64, u64)>) {
        if ranges.len() < 64 {
            for (start, len) in ranges {
                self.give(start, len);
            }
            return;
        }
        ranges.sort_unstable();
        let mut free = std::mem::take(&mut self.ranges).into_iter().peekable();
        let mut given = ranges.into_iter().peekable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        loop {
            let next = match (free.peek(), given.peek()) {
                (Some(a), Some(b)) if a.0 <= b.0 => free.next(),
                (_, Some(_)) => given.next(),
                (Some(_), None) => free.next(),
                (None, None) => break,
            };
            let (start, len) = next.expect("peeked");
            match merged.last_mut() {
                Some(last) if last.0 + last.1 == start => last.1 += len,
                _ => merged.push((start, len)),
            }
        }
        let mut total = 0u64;
        let mut max_bound = 0u64;
        for &(_, len) in &merged {
            total += len;
            max_bound = max_bound.max(len);
        }
        self.total = total;
        self.max_bound = max_bound;
        // Sorted: the tree is built in one pass.
        self.ranges = merged.into_iter().collect();
    }
    /// End of the last range in use (excludes any trailing free range up to `capacity`).
    fn last_used_end(&self, capacity: u64) -> u64 {
        match self.ranges.last_key_value() {
            Some((&start, &len)) if start + len == capacity => start,
            _ => capacity,
        }
    }
    /// Whether the entire `0..capacity` span is free.
    fn is_all_free(&self, capacity: u64) -> bool {
        self.total == capacity
    }
}

/// Bytes of one slot's `mesher::QuadLook`.
pub(super) const LOOK_BYTES: u64 = 8;

/// One vertex buffer of the arena; only the newest page grows.
struct Page {
    buffer: wgpu::Buffer,
    /// Either per-slot source records or a pack's vertex attribute stream, never both.
    sources: Option<wgpu::Buffer>,
    /// A 0.2 shader pack's quad looks (`mesher::QuadLook`), one a slot, while it reads them.
    looks: Option<wgpu::Buffer>,
    /// Capacity in vertices.
    capacity: u64,
    free: FreeList,
    /// The buffer went to system memory (`Arena::create`'s fallback): meshes
    /// are never moved into it, and it is the first to empty.
    host: bool,
}

impl Page {
    /// Vertices in the page's free ranges.
    fn free_vertices(&self) -> u64 {
        self.free.total
    }
}

/// An arena with this many bytes in free ranges (`compact_min_free` unless low on
/// video memory) has a page worth emptying: with at least half of its pages free
/// (`Arena::sparsest`), or once the view has settled (`Arena::sparsest_after_settle`).
const COMPACT_MIN_FREE: u64 = 128 << 20;
/// Lower compaction threshold for integrated GPUs / legacy GL / low-VRAM adapters.
pub(crate) const COMPACT_MIN_FREE_LOW_VRAM: u64 = 48 << 20;
/// A page of at least this many bytes shrinks (`Arena::oversized`) when a page
/// of its ranges in use halves it or is `PAGE_BYTES` smaller.
const SHRINK_MIN_BYTES: u64 = 64 << 20;

/// Pages of fewer bytes grow where they fill: their buffers take well under a millisecond.
const AHEAD_MIN_BYTES: u64 = 16 << 20;
/// A page with less than one part in this many free has its larger buffer made ahead.
const AHEAD_FREE_PART: u64 = 16;

/// The larger buffer of a page that is nearly full, made on a thread of its own: the driver
/// takes some 5 ms for one of 200 MiB, which the frame that filled the page waited for (#31530).
struct Ahead {
    page: usize,
    /// The page's capacity when it was asked for.
    from: u64,
    capacity: u64,
    buffer: AheadBuffer,
}

enum AheadBuffer {
    Making(mpsc::Receiver<Option<wgpu::Buffer>>),
    Made(wgpu::Buffer),
    /// There was no video memory for it: the page grows when it is full (`Arena::grow`).
    Refused,
}

impl AheadBuffer {
    fn received(buffer: Option<wgpu::Buffer>) -> Self {
        buffer.map_or(Self::Refused, Self::Made)
    }
}

const ARENA_LABEL: &str = "Section buffer arena";

/// Terrain vertices in pages of at most `page_limit` vertices (devices cap
/// buffer sizes): a section's vertices sit in one page.
pub struct Arena {
    pages: Vec<Option<Page>>,
    stride: u64,
    page_limit: u64,
    /// `page_limit` without looks, and the most slots a page's looks hold in the device's
    /// largest storage binding (`set_looks`).
    plain_limit: u64,
    look_limit: u64,
    initial_capacity: u64,
    usage: wgpu::BufferUsages,
    /// A page being emptied (`Arena::close`): nothing is placed in it.
    closing: Option<u32>,
    ahead: Option<Ahead>,
    /// The buffers grown pages left, until `trim` gives them back.
    left: Vec<wgpu::Buffer>,
    /// `makes_buffers_ahead`.
    makes_ahead: bool,
    /// A page had to go to system memory (logged once).
    spilled: bool,
    sources_enabled: bool,
    /// The fallback vertex stream is mandatory on every page, including distant tiles.
    attributes: bool,
    looks_enabled: bool,
    compact_min_free: u64,
    /// Ranges handed out since `take_fresh`, (page, first vertex, vertices): what quad
    /// culling remembers about their old contents is forgotten (`quad_cull`). `None`
    /// once more than `FRESH` have gone by without being taken.
    fresh: Option<Vec<(u32, u64, u64)>>,
    /// Tests: GPU-local pages fail as if video memory were full.
    #[cfg(test)]
    video_memory_full: bool,
    /// Tests: look buffers of more slots than this fail as if there were no memory for them.
    #[cfg(test)]
    look_memory: Option<u64>,
}

impl Arena {
    /// Vertices; `storage` also lets shaders read them as a storage buffer (a shader pack's
    /// terrain program reads the other corners of a vertex's quad for its normal).
    pub fn new(device: &wgpu::Device, stride: u64, capacity: u64, storage: bool) -> Self {
        let usage = if storage {
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE
        } else {
            wgpu::BufferUsages::VERTEX
        };
        // Ray tracing's unpack pass reads sections here (`rt::scene`).
        let usage = usage | super::rt::query::arena_input(device);
        Self::with_usage(device, stride, capacity, usage, PAGE_BYTES)
    }
    /// Sorted translucent indices; `storage` when compute passes read them.
    pub fn indices(device: &wgpu::Device, capacity: u64, storage: bool) -> Self {
        let usage = if storage {
            wgpu::BufferUsages::INDEX | wgpu::BufferUsages::STORAGE
        } else {
            wgpu::BufferUsages::INDEX
        };
        Self::with_usage(device, 4, capacity, usage, PAGE_BYTES)
    }
    /// Translucent quads' vertices: pages
    /// up to `LARGE_PAGE_BYTES`. A page this large has no others to empty into
    /// (`sparsest`): once the view has settled, one far larger than its ranges
    /// in use moves into a new page of their size (`oversized`, `open_page`;
    /// `Renderer::shrink_translucent`).
    pub fn translucent(device: &wgpu::Device, stride: u64, capacity: u64) -> Self {
        let usage = wgpu::BufferUsages::VERTEX;
        Self::with_usage(device, stride, capacity, usage, LARGE_PAGE_BYTES)
    }
    /// Sorted indices of the translucent arena's quads: pages up to
    /// `LARGE_PAGE_BYTES` as its own, so its draws keep to one index page too.
    pub fn translucent_indices(device: &wgpu::Device, capacity: u64) -> Self {
        let usage = wgpu::BufferUsages::INDEX;
        Self::with_usage(device, 4, capacity, usage, LARGE_PAGE_BYTES)
    }
    /// The sorted-index arena and, when `split`, the translucent arena
    /// (vertices of `stride`) with large pages, which only flat page groups (`flat`) bind;
    /// otherwise translucent quads stay in the section arena. The indices go in
    /// large pages too, unless flat draws (`flat`) bind their pages as storage.
    /// The translucent arena's pages carry looks where the section arena's do (`looks`).
    pub fn translucent_arenas(
        device: &wgpu::Device,
        stride: u64,
        flat: bool,
        split: bool,
        looks: bool,
    ) -> (Self, Option<Self>) {
        let indices = if split && !flat {
            Self::translucent_indices(device, 1 << 16)
        } else {
            Self::indices(device, 1 << 16, flat)
        };
        (
            indices,
            split.then(|| {
                let mut arena = if flat {
                    // Its draws read the pages (`vs_section`).
                    let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE;
                    Self::with_usage(device, stride, 1 << 18, usage, LARGE_PAGE_BYTES)
                } else {
                    Self::translucent(device, stride, 1 << 18)
                };
                arena.set_looks(device, looks);
                arena
            }),
        )
    }
    fn with_usage(
        device: &wgpu::Device,
        stride: u64,
        capacity: u64,
        usage: wgpu::BufferUsages,
        page_bytes: u64,
    ) -> Self {
        // Pages of `page_bytes`, or less where the device's buffers (or the
        // storage bindings that read them whole) are smaller.
        let limits = device.limits();
        let mut bytes = limits.max_buffer_size.min(page_bytes);
        if usage.contains(wgpu::BufferUsages::STORAGE) {
            bytes = bytes.min(limits.max_storage_buffer_binding_size);
        }
        let page_limit = (bytes / stride) / GRAIN * GRAIN;
        let capacity = capacity.next_multiple_of(GRAIN).min(page_limit);
        Self {
            pages: Vec::new(),
            stride,
            page_limit,
            plain_limit: page_limit,
            look_limit: limits.max_storage_buffer_binding_size / LOOK_BYTES / GRAIN * GRAIN,
            initial_capacity: capacity,
            usage,
            closing: None,
            ahead: None,
            left: Vec::new(),
            makes_ahead: makes_buffers_ahead(device),
            fresh: Some(Vec::new()),
            spilled: false,
            sources_enabled: false,
            attributes: false,
            looks_enabled: false,
            compact_min_free: COMPACT_MIN_FREE,
            #[cfg(test)]
            video_memory_full: false,
            #[cfg(test)]
            look_memory: None,
        }
    }
    /// A buffer of `capacity` vertices in video memory or, when that is full,
    /// `spill` allows it and so does the device, in system memory: Vulkan
    /// drivers fail an allocation rather than page like OpenGL ones, and
    /// wgpu's default error handler panics. `None` when neither has room.
    fn create(
        &mut self,
        device: &wgpu::Device,
        capacity: u64,
        spill: bool,
    ) -> Option<(wgpu::Buffer, bool)> {
        let usage = self.buffer_usage();
        let (label, bytes) = (ARENA_LABEL, capacity * self.stride);
        #[cfg(test)]
        let local = (!self.video_memory_full)
            .then(|| try_create(device, label, bytes, usage))
            .flatten();
        #[cfg(not(test))]
        let local = try_create(device, label, bytes, usage);
        let local = local.map(|buffer| (buffer, false));
        local.or_else(|| {
            // Mappable buffers are placed in host-visible memory, which the
            // allocator takes from system memory once video memory is full.
            if !spill
                || !device
                    .features()
                    .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
            {
                return None;
            }
            let buffer = try_create(device, label, bytes, usage | wgpu::BufferUsages::MAP_WRITE)?;
            if !std::mem::replace(&mut self.spilled, true) {
                log::warn!(
                    "Horizon: video memory is full; more terrain is kept in system memory \
                     (lower the render distance if frames slow down)"
                );
            }
            Some((buffer, true))
        })
    }
    /// The rounded length a request of `vertices` occupies.
    pub fn span(vertices: u64) -> u64 {
        vertices.max(1).next_multiple_of(GRAIN)
    }
    /// Bytes of every page's buffer.
    pub fn bytes(&self) -> u64 {
        self.pages
            .iter()
            .flatten()
            .map(|p| {
                let size = |b: &Option<wgpu::Buffer>| b.as_ref().map_or(0, wgpu::Buffer::size);
                p.capacity * self.stride + size(&p.sources) + size(&p.looks)
            })
            .sum()
    }
    /// Current spill buffers only. Sources and looks are allocated separately.
    pub fn host_bytes(&self) -> u64 {
        self.pages
            .iter()
            .flatten()
            .filter(|p| p.host)
            .map(|p| p.buffer.size())
            .sum()
    }
    /// The most vertices a page holds.
    pub fn page_vertices(&self) -> u64 {
        self.page_limit
    }
    /// `page`'s buffer up to the end of its last range in use, as draws bind it:
    /// wgpu clears what a binding covers and nothing wrote yet when the frame is
    /// submitted, most of a page just made or grown.
    pub fn binding(&self, page: u32) -> wgpu::BufferSlice<'_> {
        let p = self.pages[page as usize].as_ref().expect("live arena page");
        let end = p.free.last_used_end(p.capacity);
        // A page a draw names holds a range; wgpu refuses an empty slice.
        p.buffer.slice(..end.max(GRAIN) * self.stride)
    }
    pub fn has_page(&self, page: u32) -> bool {
        self.pages.get(page as usize).is_some_and(Option::is_some)
    }
    /// Each live page's buffer, by page.
    pub fn page_buffers(&self) -> impl Iterator<Item = (u32, &wgpu::Buffer)> {
        let pages = self.pages.iter().enumerate();
        pages.filter_map(|(i, p)| Some((i as u32, &p.as_ref()?.buffer)))
    }
    pub fn buffer(&self, page: u32) -> &wgpu::Buffer {
        &self.pages[page as usize]
            .as_ref()
            .expect("live arena page")
            .buffer
    }

    pub fn sources(&self, page: u32) -> Option<&wgpu::Buffer> {
        self.pages[page as usize].as_ref()?.sources.as_ref()
    }

    pub(super) fn attributes(&self) -> bool {
        self.attributes
    }

    /// The two formats share a slot. Switching discards its contents, so the
    /// renderer remeshes resident terrain before another pack can draw it.
    pub(super) fn set_attributes(&mut self, on: bool) {
        if self.attributes != on {
            self.attributes = on;
            self.sources_enabled = false;
            for page in self.pages.iter_mut().flatten() {
                page.sources = None;
            }
        }
    }

    fn source_stride(&self) -> u64 {
        if self.attributes {
            super::pack_atlas::Face::STRIDE
        } else {
            QUAD_SOURCE_BYTES / 4
        }
    }

    /// A new page's source buffer: `Some(None)` when the arena keeps none, `None` when it
    /// keeps them and there is no memory for this one, so the page is refused rather than
    /// made without the records `copy` and `grow` would need (#24131).
    fn page_sources(&self, device: &wgpu::Device, capacity: u64) -> Option<Option<wgpu::Buffer>> {
        if self.attributes {
            return try_create(
                device,
                "Shader pack terrain attributes",
                capacity * self.source_stride(),
                wgpu::BufferUsages::VERTEX
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
            )
            .map(Some);
        }
        match self.sources_enabled {
            true => Self::source_buffer(device, capacity).map(Some),
            false => Some(None),
        }
    }

    fn source_buffer(device: &wgpu::Device, capacity: u64) -> Option<wgpu::Buffer> {
        let bytes = capacity * (QUAD_SOURCE_BYTES / 4);
        if bytes > device.limits().max_storage_buffer_binding_size {
            return None;
        }
        try_create(
            device,
            "Terrain quad sources",
            bytes,
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
        )
    }

    /// `page`'s quad looks, while a pack reads them (`set_looks`).
    pub fn looks(&self, page: u32) -> Option<&wgpu::Buffer> {
        self.pages[page as usize].as_ref()?.looks.as_ref()
    }

    /// A page's buffer of looks while they are on (`Some(None)` while off), for a page of
    /// `capacity` within `page_limit`. `None` when there is no memory for it: then the page
    /// isn't made or grown either, so every live page has its looks while they are on.
    fn look_buffer(&self, device: &wgpu::Device, capacity: u64) -> Option<Option<wgpu::Buffer>> {
        if !self.looks_enabled {
            return Some(None);
        }
        #[cfg(test)]
        if self.look_memory.is_some_and(|room| capacity > room) {
            return None;
        }
        let usage = wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC;
        try_create(device, "Terrain quad looks", capacity * LOOK_BYTES, usage).map(Some)
    }

    /// A new page's buffer (`create`, which may spill) and its looks at `capacity`; `None`
    /// when either has no memory, dropping what was made.
    fn new_page(&mut self, device: &wgpu::Device, capacity: u64) -> Option<Page> {
        let (buffer, host) = self.create(device, capacity, true)?;
        Some(Page {
            buffer,
            host,
            looks: self.look_buffer(device, capacity)?,
            sources: self.page_sources(device, capacity)?,
            capacity,
            free: FreeList::new(capacity),
        })
    }

    /// Every page gets a zeroed buffer of looks (`on`), or loses it: what is drawn is meshed
    /// again either way (`Renderer::set_terrain_looks`). While looks are on, pages hold at most
    /// the slots whose looks fit the device's largest storage binding (`look_limit`: a
    /// translucent page of up to `LARGE_PAGE_BYTES` would not); without them, what they held.
    /// False when the arena's ranges, or what is sized by its pages, no longer hold: the most a
    /// page holds changed (a page may be past it, and flat draws size a translucent page's
    /// table by it, empty arena or not), or a page got no looks for want of memory. The caller
    /// drops them all (`clear`), and new pages keep to the limit.
    pub fn set_looks(&mut self, device: &wgpu::Device, on: bool) -> bool {
        self.looks_enabled = on;
        let limit = match on {
            true => self.plain_limit.min(self.look_limit),
            false => self.plain_limit,
        };
        let mut holds = limit == self.page_limit;
        self.page_limit = limit;
        for i in 0..self.pages.len() {
            let Some(capacity) = self.pages[i].as_ref().map(|p| p.capacity) else {
                continue;
            };
            // A page past the limit gets none: its looks may not fit a binding.
            let looks = match capacity <= limit {
                true => self.look_buffer(device, capacity),
                false => None,
            };
            holds &= looks.is_some();
            self.pages[i].as_mut().unwrap().looks = looks.flatten();
        }
        holds
    }

    /// Tests: `slots` stands in for the device's limit on the slots of a page with looks.
    #[cfg(any(test, feature = "test-support"))]
    pub fn limit_looks(&mut self, slots: u64) {
        self.look_limit = slots;
    }

    /// Writes `looks`, one a slot of the range at `start`, into `page`'s looks; a range without
    /// them is cleared, so a recycled one never keeps another mesh's (zero: no look). An empty
    /// range names no page: a section without translucent quads has none in the translucent
    /// arena, which may have no page yet.
    pub fn write_looks(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut super::upload::Uploads,
        page: u32,
        start: u64,
        slots: u64,
        looks: &[crate::mesher::QuadLook],
    ) {
        if slots == 0 {
            return;
        }
        let Some(buffer) = self.looks(page) else {
            return;
        };
        if looks.len() as u64 == slots {
            uploads.buffer(
                encoder,
                buffer,
                start * LOOK_BYTES,
                bytemuck::cast_slice(looks),
            );
        } else {
            encoder.clear_buffer(buffer, start * LOOK_BYTES, Some(slots * LOOK_BYTES));
        }
    }

    /// Writes the `sources` of a range's quads, one for the four vertices a quad starts on.
    /// Native meshes allocate no sidecar. Once needed, existing pages also get a zeroed
    /// sidecar so moves can retain sources. Failure leaves geometry intact and attributes
    /// unknown; a later source upload may retry its page.
    pub fn write_sources(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut super::upload::Uploads,
        page: u32,
        start: u64,
        vertices: u64,
        sources: &[crate::mesher::TerrainSource],
    ) {
        if !sources.is_empty() && !self.sources_enabled {
            self.sources_enabled = true;
            for p in self.pages.iter_mut().flatten() {
                p.sources = Self::source_buffer(device, p.capacity);
            }
        }
        let p = self.pages[page as usize].as_mut().expect("live arena page");
        if p.sources.is_none() && !sources.is_empty() {
            p.sources = Self::source_buffer(device, p.capacity);
        }
        if let Some(buffer) = &p.sources {
            // Every quad the range touches: a far tile's records need not end on a fourth
            // slot, though a part with sources (vertex quads) starts on one.
            let at = start / 4 * QUAD_SOURCE_BYTES;
            let bytes = (start + vertices).div_ceil(4) * QUAD_SOURCE_BYTES - at;
            if bytes > 0 {
                // Recycled ranges must never keep another mesh's identity, even for a
                // missing or incomplete sidecar. Zero records have no valid bit.
                encoder.clear_buffer(buffer, at, Some(bytes));
                if sources.len() as u64 == vertices / 4 {
                    debug_assert_eq!((start % 4, vertices % 4), (0, 0));
                    uploads.buffer(encoder, buffer, at, bytemuck::cast_slice(sources));
                }
            }
        }
    }
    /// Bytes of one vertex (or index).
    pub fn stride(&self) -> u64 {
        self.stride
    }
    /// Vertices in `page`'s ranges in use (as `span` rounds them).
    pub fn used(&self, page: u32) -> u64 {
        let page = self.pages[page as usize].as_ref().expect("live arena page");
        page.capacity - page.free_vertices()
    }
    /// A range of `vertices`: (page, first vertex). Grows the newest page
    /// (copying its contents on the GPU, in `encoder`) or starts a new one
    /// when nothing free is large enough; `None` when no memory is left for
    /// it. Writes to the arena belong in `encoder` too, so that those
    /// recorded before a grow reach the grown page.
    pub fn alloc(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        vertices: u64,
    ) -> Option<(u32, u64)> {
        let len = Self::span(vertices).min(self.page_limit);
        if let Some(found) = self.alloc_existing(len) {
            self.ask_ahead(device);
            return Some(found);
        }
        if let Some((index, current)) = self.growing_page() {
            let grown = self.grown(current, len);
            if (grown - current >= len || grown == self.page_limit)
                && self.grow(device, encoder, index, grown)
                && let Some(start) = self.pages[index].as_mut().unwrap().free.take(len)
            {
                self.note_fresh(index as u32, start, len);
                return Some((index as u32, start));
            }
        }
        let capacity = if self.pages.is_empty() {
            self.initial_capacity
        } else {
            1 << 20
        }
        .max(len)
        .min(self.page_limit);
        // A page just large enough when memory is short, for its buffer or its looks.
        let mut page = match self.new_page(device, capacity) {
            Some(made) => made,
            None if capacity > len => self.new_page(device, len)?,
            None => return None,
        };
        let start = page.free.take(len).expect("a new page fits one section");
        let index = self
            .pages
            .iter()
            .position(Option::is_none)
            .unwrap_or_else(|| {
                self.pages.push(None);
                self.pages.len() - 1
            });
        self.pages[index] = Some(page);
        self.note_fresh(index as u32, start, len);
        Some((index as u32, start))
    }
    /// The page that grows when no range is free, and its capacity: the newest below the limit.
    fn growing_page(&self) -> Option<(usize, u64)> {
        self.pages.iter().enumerate().rev().find_map(|(i, p)| {
            let p = p.as_ref()?;
            (p.capacity < self.page_limit && self.closing != Some(i as u32))
                .then_some((i, p.capacity))
        })
    }
    /// Has the growing page's larger buffer made once it is nearly full.
    fn ask_ahead(&mut self, device: &wgpu::Device) {
        if !self.makes_ahead {
            return;
        }
        let Some((page, from)) = self.growing_page() else {
            return;
        };
        let free = self.pages[page].as_ref().map_or(0, Page::free_vertices);
        if from * self.stride < AHEAD_MIN_BYTES
            || free >= from / AHEAD_FREE_PART
            || (self.ahead.as_ref()).is_some_and(|a| (a.page, a.from) == (page, from))
        {
            return;
        }
        let capacity = self.grown(from, GRAIN).next_multiple_of(GRAIN);
        let capacity = capacity.min(self.page_limit);
        let (bytes, usage) = (capacity * self.stride, self.buffer_usage());
        #[cfg(test)]
        let full = self.video_memory_full;
        #[cfg(not(test))]
        let full = false;
        let (made, buffer) = mpsc::sync_channel(1);
        let device = device.clone();
        let started = std::thread::Builder::new()
            .name("arena-buffer".into())
            .spawn(move || {
                let new = (!full).then(|| try_create(&device, ARENA_LABEL, bytes, usage));
                // The arena may have been cleared since: the buffer is freed here.
                let _ = made.send(new.flatten());
            });
        self.drop_ahead();
        self.ahead = Some(Ahead {
            page,
            from,
            capacity,
            buffer: match started {
                Ok(_) => AheadBuffer::Making(buffer),
                Err(_) => AheadBuffer::Refused,
            },
        });
    }
    /// Whether a buffer made ahead is ready for its page to move into (`grow_ahead`). One whose
    /// page has gone, grown or is being emptied is dropped.
    pub fn ahead_ready(&mut self) -> bool {
        let growing = self.growing_page();
        let Some(ahead) = &mut self.ahead else {
            return false;
        };
        if growing != Some((ahead.page, ahead.from)) {
            self.drop_ahead();
            return false;
        }
        if let AheadBuffer::Making(making) = &ahead.buffer {
            match making.try_recv() {
                Ok(buffer) => ahead.buffer = AheadBuffer::received(buffer),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => ahead.buffer = AheadBuffer::Refused,
            }
        }
        matches!(ahead.buffer, AheadBuffer::Made(_))
    }
    /// Moves the page into its buffer made ahead (`ahead_ready`).
    pub fn grow_ahead(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) {
        if let Some(Ahead { page, capacity, .. }) = self.ahead {
            self.grow(device, encoder, page, capacity);
        }
    }
    /// The capacity of the buffer made ahead for `page`, when it holds `capacity`. Waits for one
    /// still being made: that ends sooner than a second one would. A refusal stays, or every
    /// range placed while memory is short would ask again.
    fn wait_ahead(&mut self, page: usize, capacity: u64) -> Option<u64> {
        let from = self.pages[page].as_ref()?.capacity;
        let ahead = (self.ahead.as_mut())
            .filter(|a| (a.page, a.from) == (page, from) && a.capacity >= capacity)?;
        if let AheadBuffer::Making(making) = &ahead.buffer {
            ahead.buffer = AheadBuffer::received(making.recv().ok().flatten());
        }
        matches!(ahead.buffer, AheadBuffer::Made(_)).then_some(ahead.capacity)
    }
    /// Forgets the buffer made ahead. `trim` gives it back: dropped here, the render thread
    /// would free it.
    fn drop_ahead(&mut self) {
        match self.ahead.take().map(|a| a.buffer) {
            Some(AheadBuffer::Made(buffer)) => self.left.push(buffer),
            Some(AheadBuffer::Making(making)) => self.left.extend(making.try_recv().ok().flatten()),
            Some(AheadBuffer::Refused) | None => {}
        }
    }
    /// Gives up the buffer made ahead, as there is no memory for what goes with it.
    fn refuse_ahead(&mut self) {
        if let Some(ahead) = &mut self.ahead
            && let AheadBuffer::Made(buffer) =
                std::mem::replace(&mut ahead.buffer, AheadBuffer::Refused)
        {
            self.left.push(buffer);
        }
    }
    fn buffer_usage(&self) -> wgpu::BufferUsages {
        self.usage | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC
    }
    /// A range of `vertices` in a page that exists already and is not being
    /// emptied: never grows the arena.
    pub fn alloc_existing(&mut self, vertices: u64) -> Option<(u32, u64)> {
        let len = Self::span(vertices).min(self.page_limit);
        let closing = self.closing;
        let found = self
            .pages
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| closing != Some(*i as u32))
            .find_map(|(i, page)| Some((i as u32, page.as_mut()?.free.take(len)?)));
        if let Some((page, start)) = found {
            self.note_fresh(page, start, len);
        }
        found
    }
    fn note_fresh(&mut self, page: u32, start: u64, len: u64) {
        const FRESH: usize = 4096;
        if let Some(fresh) = &mut self.fresh {
            if fresh.len() < FRESH {
                fresh.push((page, start, len));
            } else {
                self.fresh = None;
            }
        }
    }
    /// The ranges handed out since the last call, or `None` when too many were.
    pub fn take_fresh(&mut self) -> Option<Vec<(u32, u64, u64)>> {
        self.fresh.replace(Vec::new())
    }
    /// `alloc_existing` for a mesh moved off the closing page: video-memory
    /// pages first, so compaction never pushes terrain into system memory.
    /// When the closing page is itself in system memory and no video-memory
    /// page has room (a spilled arena), another system-memory page takes the
    /// range instead, so this one can empty and go back (#19332).
    ///
    /// A compaction starts only when the arena is at least half free
    /// (`sparsest_from`); this is the move a started compaction makes in a
    /// spilled arena.
    pub fn alloc_moved(&mut self, vertices: u64) -> Option<(u32, u64)> {
        let len = Self::span(vertices).min(self.page_limit);
        let closing = self.closing;
        let local = self
            .pages
            .iter_mut()
            .enumerate()
            .filter(|(i, p)| closing != Some(*i as u32) && p.as_ref().is_some_and(|p| !p.host))
            .find_map(|(i, page)| Some((i as u32, page.as_mut()?.free.take(len)?)));
        if let Some((page, start)) = local {
            self.note_fresh(page, start, len);
            return local;
        }
        let closing_host =
            closing.is_some_and(|i| self.pages[i as usize].as_ref().is_some_and(|p| p.host));
        if !closing_host {
            return None;
        }
        let found = self
            .pages
            .iter_mut()
            .enumerate()
            .filter(|(i, p)| closing != Some(*i as u32) && p.as_ref().is_some_and(|p| p.host))
            .find_map(|(i, page)| Some((i as u32, page.as_mut()?.free.take(len)?)));
        if let Some((page, start)) = found {
            self.note_fresh(page, start, len);
        }
        found
    }
    pub fn set_compact_min_free(&mut self, bytes: u64) {
        self.compact_min_free = bytes;
    }
    /// The page to empty when much of the arena is free ranges (video memory
    /// that fragmentation keeps: a page goes back only once all of it is free):
    /// the one with the fewest vertices in use that the other pages' free
    /// ranges can take. `None` when the arena is dense enough or already
    /// emptying a page.
    pub fn sparsest(&self) -> Option<u32> {
        self.sparsest_from(self.compact_min_free)
    }
    /// `sparsest` after terrain has settled: one page may be reclaimed even
    /// when less than half of the arena is free, provided its ranges fit in
    /// other pages.
    pub fn sparsest_after_settle(&self) -> Option<u32> {
        self.sparsest_after_settle_from(self.compact_min_free)
    }
    /// `sparsest` for an arena with at least `min_free` bytes in free ranges.
    fn sparsest_from(&self, min_free: u64) -> Option<u32> {
        self.sparsest_with_free_threshold(min_free, true)
    }
    fn sparsest_after_settle_from(&self, min_free: u64) -> Option<u32> {
        self.sparsest_with_free_threshold(min_free, false)
    }
    fn sparsest_with_free_threshold(&self, min_free: u64, require_half_free: bool) -> Option<u32> {
        if self.closing.is_some() {
            return None;
        }
        let pages = || {
            self.pages
                .iter()
                .enumerate()
                .filter_map(|(i, p)| Some((i, p.as_ref()?)))
        };
        let free: u64 = pages().map(|(_, p)| p.free_vertices()).sum();
        let capacity: u64 = pages().map(|(_, p)| p.capacity).sum();
        // Enough free bytes to be worth a move. While the view is changing, leave a merely sparse
        // arena alone (#19332); once terrain settles, a candidate page's ranges must still fit in
        // the space elsewhere, with room for first-fit gaps.
        if free * self.stride < min_free || (require_half_free && free * 2 < capacity) {
            return None;
        }
        // Moves only go to video-memory pages when there is room (`alloc_moved`).
        let local_free: u64 = pages()
            .filter(|(_, p)| !p.host)
            .map(|(_, p)| p.free_vertices())
            .sum();
        let host_free: u64 = pages()
            .filter(|(_, p)| p.host)
            .map(|(_, p)| p.free_vertices())
            .sum();
        pages()
            .filter_map(|(i, p)| {
                let used = p.capacity - p.free_vertices();
                // The room elsewhere, less a quarter for first fit's gaps.
                // A page in system memory may also empty into others in
                // system memory (`alloc_moved`): a spilled arena with no
                // video-memory room still returns its system-memory pages
                // once the view shrinks (#19332).
                let room = if p.host {
                    local_free + host_free
                } else {
                    local_free
                };
                let own = p.free_vertices();
                let elsewhere = (room - own) / 4 * 3;
                // A page in system memory is emptied first.
                (used > 0 && used <= elsewhere).then_some((!p.host, used, i as u32))
            })
            .min()
            .map(|(_, _, i)| i)
    }
    /// The free room a page that holds `vertices` gets when it grows or shrinks: a
    /// quarter of them, at most `PAGE_BYTES`. Half left a loaded view at render
    /// distance 8 with 127 MiB of pages for 85 MiB of vertices (#29450).
    fn headroom(&self, vertices: u64) -> u64 {
        (vertices / 4).max(1).min(PAGE_BYTES / self.stride)
    }
    /// A page far larger than its ranges in use, and the capacity a page of them
    /// gets (those and their `headroom`, at least the first page's): one of
    /// `SHRINK_MIN_BYTES` or more, with ranges in use
    /// (an empty one is `trim`'s), that this halves or makes `SHRINK_MIN_BYTES`
    /// smaller. In system memory too (`open_page` makes the new one in video
    /// memory). None while a page is closing; the page it leads to is not
    /// oversized until its ranges change.
    pub fn oversized(&self) -> Option<(u32, u64)> {
        if self.closing.is_some() {
            return None;
        }
        let saving = SHRINK_MIN_BYTES / self.stride;
        self.pages.iter().enumerate().find_map(|(i, p)| {
            let p = p.as_ref()?;
            let used = p.capacity - p.free_vertices();
            let capacity = (used + self.headroom(used))
                .max(self.initial_capacity)
                .next_multiple_of(GRAIN)
                .min(self.page_limit);
            let smaller = 2 * capacity <= p.capacity || capacity + saving <= p.capacity;
            (p.capacity * self.stride >= SHRINK_MIN_BYTES && used > 0 && smaller)
                .then_some((i as u32, capacity))
        })
    }
    /// A section page that travel grew far past what the settled view keeps in it
    /// (#24131), and the capacity a page of its ranges gets: those and their
    /// `headroom`, at least the first page's. A page grows in place
    /// up to `page_limit`, so after a trip one page can hold the whole view with
    /// nowhere to compact into (`sparsest_after_settle`). Only a page at most half
    /// in use, that this makes `SHRINK_MIN_BYTES` smaller; none while a page is
    /// closing. `Renderer::compact_arena` asks once terrain has settled.
    pub fn settled_oversized(&self) -> Option<(u32, u64)> {
        if self.closing.is_some() {
            return None;
        }
        let saving = SHRINK_MIN_BYTES / self.stride;
        self.pages.iter().enumerate().find_map(|(i, p)| {
            let p = p.as_ref()?;
            let used = p.capacity - p.free_vertices();
            let capacity = (used + self.headroom(used))
                .max(self.initial_capacity)
                .next_multiple_of(GRAIN)
                .min(self.page_limit);
            (used > 0 && 2 * used <= p.capacity && capacity + saving <= p.capacity)
                .then_some((i as u32, capacity))
        })
    }
    /// A new, empty page of `capacity` vertices in video memory, for what a shrink
    /// (`Renderer::shrink_translucent`, `Renderer::compact_arena`) moves off an
    /// oversized page (`alloc_moved`) and for new ranges meanwhile. It takes the
    /// first vacant index, as `alloc`'s new pages do, so shrinking a page again and
    /// again keeps its index low: past `visbuffer::MAX_PAGES` the renderer turns the
    /// visibility buffer off (#24131). False, and nothing changes, when video memory
    /// has no room for it (in system memory it would slow every frame that draws it),
    /// or while a pack reads quad sources, for its sources: `copy` would move the
    /// ranges without them, and the shrink waits instead.
    pub fn open_page(&mut self, device: &wgpu::Device, capacity: u64) -> bool {
        let Some(looks) = self.look_buffer(device, capacity) else {
            return false;
        };
        let Some((buffer, host)) = self.create(device, capacity, false) else {
            return false;
        };
        let Some(sources) = self.page_sources(device, capacity) else {
            return false;
        };
        let free = FreeList::new(capacity);
        let page = Page {
            buffer,
            sources,
            looks,
            capacity,
            free,
            host,
        };
        match self.pages.iter().position(Option::is_none) {
            Some(index) => self.pages[index] = Some(page),
            None => self.pages.push(Some(page)),
        }
        true
    }
    /// Stops placing vertices in `page` until `reopen`.
    pub fn close(&mut self, page: u32) {
        self.closing = Some(page);
    }
    pub fn reopen(&mut self) {
        self.closing = None;
    }
    pub fn closing(&self) -> Option<u32> {
        self.closing
    }
    /// Records the copy of `vertices` from one range to another of other pages.
    pub fn copy(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        from: (u32, u64),
        to: (u32, u64),
        vertices: u64,
    ) {
        debug_assert_ne!(from.0, to.0);
        encoder.copy_buffer_to_buffer(
            self.buffer(from.0),
            from.1 * self.stride,
            self.buffer(to.0),
            to.1 * self.stride,
            vertices * self.stride,
        );
        if let Some(to_sources) = self.sources(to.0) {
            let stride = self.source_stride();
            let bytes = vertices * stride;
            if bytes > 0 {
                match self.sources(from.0) {
                    Some(from_sources) => encoder.copy_buffer_to_buffer(
                        from_sources,
                        from.1 * stride,
                        to_sources,
                        to.1 * stride,
                        bytes,
                    ),
                    None => encoder.clear_buffer(to_sources, to.1 * stride, Some(bytes)),
                }
            }
        }
        if let Some(to_looks) = self.looks(to.0)
            && vertices > 0
        {
            let (at, bytes) = (to.1 * LOOK_BYTES, vertices * LOOK_BYTES);
            match self.looks(from.0) {
                Some(from_looks) => encoder.copy_buffer_to_buffer(
                    from_looks,
                    from.1 * LOOK_BYTES,
                    to_looks,
                    at,
                    bytes,
                ),
                None => encoder.clear_buffer(to_looks, at, Some(bytes)),
            }
        }
    }
    pub fn release(&mut self, page: u32, start: u64, vertices: u64) {
        let len = Self::span(vertices).min(self.page_limit);
        self.pages[page as usize]
            .as_mut()
            .expect("live arena page")
            .free
            .give(start, len);
    }
    /// `release` for many ranges (page, start, vertices) at once.
    pub fn release_all(&mut self, ranges: impl IntoIterator<Item = (u32, u64, u64)>) {
        let mut by_page: Vec<Vec<(u64, u64)>> = Vec::new();
        for (page, start, vertices) in ranges {
            let page = page as usize;
            if by_page.len() <= page {
                by_page.resize_with(page + 1, Vec::new);
            }
            by_page[page].push((start, Self::span(vertices).min(self.page_limit)));
        }
        for (page, ranges) in by_page.into_iter().enumerate() {
            if ranges.is_empty() {
                continue;
            }
            let page = self.pages[page].as_mut().expect("live arena page");
            // Every range of the page given back (a far teleport empties the arena): one
            // free range, without sorting tens of thousands into the list.
            let given: u64 = ranges.iter().map(|r| r.1).sum();
            if page.free_vertices() + given == page.capacity {
                page.free = FreeList::new(page.capacity);
            } else {
                page.free.give_all(ranges);
            }
        }
    }
    /// The capacity the newest page grows to for a range of `len`: its `headroom`
    /// larger, so a large page is never left half empty (nor held twice during the
    /// copy) by hundreds of MiB.
    fn grown(&self, current: u64, len: u64) -> u64 {
        (current + self.headroom(current).max(len)).min(self.page_limit)
    }
    /// Moves a page into a larger buffer; false (the page unchanged) when
    /// there is no memory for it. A page past `PAGE_BYTES` grows in video
    /// memory only: moving all of it to system memory would slow every frame
    /// that draws it, so a new page takes the range instead (and may spill).
    fn grow(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        page: usize,
        capacity: u64,
    ) -> bool {
        let capacity = capacity.next_multiple_of(GRAIN).min(self.page_limit);
        let ahead = self.wait_ahead(page, capacity);
        let capacity = ahead.unwrap_or(capacity);
        let spill = capacity * self.stride <= PAGE_BYTES;
        let beside = (self.look_buffer(device, capacity))
            .and_then(|looks| Some((looks, self.page_sources(device, capacity)?)));
        let Some((looks, sources)) = beside else {
            if ahead.is_some() {
                self.refuse_ahead();
            }
            return false;
        };
        let made = match self.ahead.take_if(|_| ahead.is_some()).map(|a| a.buffer) {
            Some(AheadBuffer::Made(buffer)) => Some((buffer, false)),
            _ => self.create(device, capacity, spill),
        };
        let Some((buffer, host)) = made else {
            return false;
        };
        let stride = self.source_stride();
        let old = self.pages[page].as_mut().expect("live arena page");
        let used_end = old.free.last_used_end(old.capacity);
        // Copies recorded for the old buffer run before this one; trailing free
        // space past `used_end` holds no live ranges and need not be copied.
        if used_end > 0 {
            encoder.copy_buffer_to_buffer(&old.buffer, 0, &buffer, 0, used_end * self.stride);
            if let (Some(from), Some(to)) = (&old.sources, &sources) {
                // One record a slot, as `write_sources` and `copy` place them.
                let bytes = used_end * stride;
                if bytes > 0 {
                    encoder.copy_buffer_to_buffer(from, 0, to, 0, bytes);
                }
            }
            if let (Some(from), Some(to)) = (&old.looks, &looks) {
                encoder.copy_buffer_to_buffer(from, 0, to, 0, used_end * LOOK_BYTES);
            }
        }
        // Dropped here, they were freed by the frame whose fence the GPU passed next.
        self.left
            .extend(std::mem::replace(&mut old.sources, sources));
        self.left.extend(std::mem::replace(&mut old.looks, looks));
        self.left.push(std::mem::replace(&mut old.buffer, buffer));
        let previous = old.capacity;
        old.host = host;
        old.capacity = capacity;
        old.free.give(previous, capacity - previous);
        true
    }
    /// Reclaim after an upload batch, so replacing a section can reuse its range. Gives back
    /// the buffers of the pages it emptied, for a [`Graveyard`].
    pub fn trim(&mut self) -> Vec<wgpu::Buffer> {
        let mut released = std::mem::take(&mut self.left);
        for page in &mut self.pages {
            if page
                .as_ref()
                .is_some_and(|p| p.free.is_all_free(p.capacity))
                && let Some(p) = page.take()
            {
                released.push(p.buffer);
                released.extend(p.sources);
                released.extend(p.looks);
            }
        }
        if self.closing.is_some_and(|page| !self.has_page(page)) {
            self.closing = None;
        }
        // Keep live page indices stable; later allocations reuse interior holes.
        while self.pages.last().is_some_and(Option::is_none) {
            self.pages.pop();
        }
        released
    }
    /// Drops every page; gives back their buffers, for a [`Graveyard`].
    pub fn clear(&mut self) -> Vec<wgpu::Buffer> {
        self.closing = None;
        self.drop_ahead();
        self.sources_enabled = false;
        let mut released = std::mem::take(&mut self.left);
        for p in self.pages.drain(..).flatten() {
            released.push(p.buffer);
            released.extend(p.sources);
            released.extend(p.looks);
        }
        released
    }
}

/// Frames a released page waits before it is freed: by then the GPU is done with the frames that
/// used it, and the bind groups naming it (flat draws' page tables) are gone, so the freeing
/// thread holds its last reference.
const GRAVE_FRAMES: usize = 4;

/// Buffers of released pages, freed [`GRAVE_FRAMES`] frames later on the background freeing
/// worker ([`free_later`]): giving a page of up to 256 MB back to the driver on the render
/// thread took that frame 8-14 ms of CPU (Mesa's lavapipe), when flight or a teleport emptied a
/// page.
pub struct Graveyard<T> {
    graves: VecDeque<Vec<T>>,
}

impl<T> Default for Graveyard<T> {
    fn default() -> Self {
        Self {
            graves: VecDeque::new(),
        }
    }
}

impl<T> Graveyard<T> {
    /// Released this frame.
    pub fn add(&mut self, items: impl IntoIterator<Item = T>) {
        if self.graves.is_empty() {
            self.graves.push_back(Vec::new());
        }
        if let Some(grave) = self.graves.back_mut() {
            grave.extend(items);
        }
    }
    /// A frame went by: what was released `GRAVE_FRAMES` frames ago, to free.
    pub fn advance(&mut self) -> Vec<T> {
        self.graves.push_back(Vec::new());
        if self.graves.len() > GRAVE_FRAMES {
            self.graves.pop_front().unwrap_or_default()
        } else {
            Vec::new()
        }
    }
}

/// Drops `items` on the persistent background freeing worker, as `chunk::free_columns` does for
/// unloaded chunks; if the worker could not start or its queue is full, they drop here.
pub fn free_later<T: Send + 'static>(items: Vec<T>) {
    if items.is_empty() {
        return;
    }
    crate::background_free::defer(items);
}

/// Whether threads of their own make buffers for the render thread: OpenGL would hand its
/// context from thread to thread.
pub(super) fn makes_buffers_ahead(device: &wgpu::Device) -> bool {
    !cfg!(target_arch = "wasm32") && device.adapter_info().backend != wgpu::Backend::Gl
}

/// `create_buffer` with an out-of-memory failure returned instead of raised
/// (raised errors are fatal).
pub(super) fn try_create(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> Option<wgpu::Buffer> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    });
    // Native error scopes resolve at once.
    pollster::block_on(scope.pop()).is_none().then_some(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A released page is handed back for freeing `GRAVE_FRAMES` frames later, in order.
    #[test]
    fn graveyard_frees_after_its_frames() {
        let mut graves = Graveyard::default();
        graves.add([1, 2]);
        let mut freed = Vec::new();
        for frame in 0..GRAVE_FRAMES + 2 {
            if frame == 1 {
                graves.add([3]);
            }
            freed.push(graves.advance());
        }
        let mut expected = vec![Vec::new(); GRAVE_FRAMES + 2];
        expected[GRAVE_FRAMES - 1] = vec![1, 2];
        expected[GRAVE_FRAMES] = vec![3];
        assert_eq!(freed, expected);
    }

    #[test]
    fn free_later_reuses_single_background_worker_thread() {
        use std::collections::HashSet;
        use std::sync::{Arc, Condvar, Mutex};
        use std::thread::ThreadId;
        use std::time::{Duration, Instant};

        struct DropProbe {
            threads: Arc<Mutex<HashSet<ThreadId>>>,
            done: Arc<(Mutex<usize>, Condvar)>,
        }
        impl Drop for DropProbe {
            fn drop(&mut self) {
                self.threads
                    .lock()
                    .unwrap()
                    .insert(std::thread::current().id());
                let (lock, cvar) = &*self.done;
                let mut n = lock.lock().unwrap();
                *n += 1;
                cvar.notify_all();
            }
        }

        let threads = Arc::new(Mutex::new(HashSet::new()));
        let done = Arc::new((Mutex::new(0usize), Condvar::new()));
        let caller = std::thread::current().id();
        let rounds = 32usize;
        for _ in 0..rounds {
            free_later(vec![DropProbe {
                threads: Arc::clone(&threads),
                done: Arc::clone(&done),
            }]);
        }

        let (lock, cvar) = &*done;
        let mut n = lock.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while *n < rounds {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for free_later drops");
            n = cvar.wait_timeout(n, left).unwrap().0;
        }
        drop(n);
        // The process-wide queue may have been full for every probe above (other tests share
        // it): send more until the worker takes one.
        while threads.lock().unwrap().iter().all(|&id| id == caller) {
            assert!(Instant::now() < deadline, "the worker never took a probe");
            free_later(vec![DropProbe {
                threads: Arc::clone(&threads),
                done: Arc::clone(&done),
            }]);
            std::thread::sleep(Duration::from_millis(1));
        }
        let background: Vec<ThreadId> = threads
            .lock()
            .unwrap()
            .iter()
            .copied()
            .filter(|&id| id != caller)
            .collect();
        assert_eq!(
            background.len(),
            1,
            "expected free_later to reuse 1 background worker thread, saw {:?}",
            background
        );
    }

    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        device_with(wgpu::Features::empty())
    }

    /// A device with those of `features` the adapter has.
    fn device_with(features: wgpu::Features) -> Option<(wgpu::Device, wgpu::Queue)> {
        let adapter = crate::gfx::test_gpu::adapter()?;
        eprintln!("arena GPU regression: {}", adapter.get_info().name);
        let required_features = adapter.features() & features;
        crate::gfx::test_gpu::request_device(
            &adapter,
            &wgpu::DeviceDescriptor {
                required_features,
                ..Default::default()
            },
        )
    }

    /// A device with the adapter's own limits, as the renderer opens it: page
    /// caps past the default 256 MiB buffer limit show there.
    fn device_at_limits() -> Option<(wgpu::Device, wgpu::Queue)> {
        let adapter = crate::gfx::test_gpu::adapter()?;
        crate::gfx::test_gpu::request_device(
            &adapter,
            &wgpu::DeviceDescriptor {
                required_limits: adapter.limits(),
                ..Default::default()
            },
        )
    }

    /// `device` and `device_at_limits`: the default limits bind 128 MiB of a storage
    /// buffer, half their 256 MiB buffers, so storage pages shrink to the binding there;
    /// the adapter's own let large pages past 256 MiB.
    fn devices() -> Vec<(wgpu::Device, wgpu::Queue)> {
        let devices = [device(), device_at_limits()];
        devices.into_iter().flatten().collect()
    }

    /// `Arena::alloc`, with the copies of a grow submitted at once.
    fn alloc(
        arena: &mut Arena,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: u64,
    ) -> Option<(u32, u64)> {
        let mut encoder = device.create_command_encoder(&Default::default());
        let range = arena.alloc(device, &mut encoder, vertices);
        queue.submit([encoder.finish()]);
        range
    }

    #[test]
    fn writes_recorded_before_a_grow_reach_the_grown_page() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::indices(&device, GRAIN, false);
        let mut uploads = super::super::upload::Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        let (page, start) = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
        uploads.buffer(
            &mut encoder,
            arena.buffer(page),
            start * 4,
            &7u32.to_le_bytes(),
        );
        // The page is full: the next range grows it, in the same encoder.
        let (grown, next) = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
        assert_eq!(grown, page);
        uploads.buffer(
            &mut encoder,
            arena.buffer(grown),
            next * 4,
            &9u32.to_le_bytes(),
        );
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        assert_eq!(read(&device, &queue, arena.buffer(page), start * 4), 7);
        assert_eq!(read(&device, &queue, arena.buffer(page), next * 4), 9);
    }

    /// An arena of one page of 16 MiB with a word written at its start and too little room left
    /// for its larger buffer not to be asked for; `None` where buffers are not made ahead.
    fn nearly_full(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<(Arena, u32, u64)> {
        const SLOTS: u64 = AHEAD_MIN_BYTES / 4;
        let mut arena = Arena::indices(device, SLOTS, false);
        if !arena.makes_ahead {
            return None;
        }
        let (page, start) = alloc(&mut arena, device, queue, GRAIN).unwrap();
        queue.write_buffer(arena.buffer(page), start * 4, &7u32.to_le_bytes());
        assert!(arena.ahead.is_none(), "a page with room asks for nothing");
        let rest = SLOTS - SLOTS / AHEAD_FREE_PART;
        assert_eq!(alloc(&mut arena, device, queue, rest).unwrap().0, page);
        assert!(arena.ahead.is_some());
        Some((arena, page, start))
    }

    /// A page moves into its larger buffer before it is full, or where it fills up first, with
    /// what it holds, and gives its old buffer back once.
    #[test]
    fn a_nearly_full_page_moves_into_a_buffer_made_ahead() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        for fills_up_first in [false, true] {
            let Some((mut arena, page, start)) = nearly_full(&device, &queue) else {
                eprintln!("no buffers made ahead here: skipped");
                return;
            };
            if fills_up_first {
                let left = AHEAD_MIN_BYTES / 4 / AHEAD_FREE_PART;
                assert_eq!(alloc(&mut arena, &device, &queue, left).unwrap().0, page);
            } else {
                let asked = std::time::Instant::now();
                while !arena.ahead_ready() {
                    assert!(asked.elapsed().as_secs() < 30, "the buffer never came");
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let mut encoder = device.create_command_encoder(&Default::default());
                arena.grow_ahead(&device, &mut encoder);
                queue.submit([encoder.finish()]);
            }
            // A quarter larger.
            assert_eq!(arena.buffer(page).size(), 20 << 20);
            assert_eq!(read(&device, &queue, arena.buffer(page), start * 4), 7);
            assert!(!arena.ahead_ready());
            let left: Vec<u64> = arena.trim().iter().map(wgpu::Buffer::size).collect();
            assert_eq!(left, [16 << 20]);
            assert!(arena.trim().is_empty());
        }
    }

    /// A buffer whose page has gone is dropped, and without video memory for one the page
    /// stays as it is until it is full.
    #[test]
    fn a_buffer_made_ahead_is_not_used_for_another_page() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let Some((mut arena, page, _)) = nearly_full(&device, &queue) else {
            eprintln!("no buffers made ahead here: skipped");
            return;
        };
        let used = AHEAD_MIN_BYTES / 4 - AHEAD_MIN_BYTES / 4 / AHEAD_FREE_PART + GRAIN;
        let asked = std::time::Instant::now();
        while !arena.ahead_ready() {
            assert!(asked.elapsed().as_secs() < 30, "the buffer never came");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        arena.release(page, 0, used);
        assert_eq!(arena.trim().len(), 1);
        assert!(!arena.ahead_ready() && arena.ahead.is_none());
        // It is given back like the page's own.
        let left: Vec<u64> = arena.trim().iter().map(|b| b.size()).collect();
        assert_eq!(left, [20 << 20]);

        let mut arena = Arena::indices(&device, AHEAD_MIN_BYTES / 4, false);
        let (page, _) = alloc(&mut arena, &device, &queue, used).unwrap();
        arena.video_memory_full = true;
        alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        let asked = std::time::Instant::now();
        while !matches!(&arena.ahead, Some(a) if matches!(a.buffer, AheadBuffer::Refused)) {
            assert!(!arena.ahead_ready(), "there was no memory for it");
            assert!(asked.elapsed().as_secs() < 30, "no answer came");
        }
        assert_eq!(arena.buffer(page).size(), AHEAD_MIN_BYTES);
        alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        assert!(
            matches!(&arena.ahead, Some(a) if matches!(a.buffer, AheadBuffer::Refused)),
            "it is not asked for again"
        );
        // Nor once the page is full and cannot grow either.
        let more = AHEAD_MIN_BYTES / 4 / AHEAD_FREE_PART;
        assert!(alloc(&mut arena, &device, &queue, more).is_none());
        alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        assert!(matches!(&arena.ahead, Some(a) if matches!(a.buffer, AheadBuffer::Refused)));

        // Nor when the page filled up before the answer came.
        let mut arena = Arena::indices(&device, AHEAD_MIN_BYTES / 4, false);
        alloc(&mut arena, &device, &queue, used).unwrap();
        arena.video_memory_full = true;
        alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        assert!(alloc(&mut arena, &device, &queue, more).is_none());
        assert!(matches!(&arena.ahead, Some(a) if matches!(a.buffer, AheadBuffer::Refused)));
    }

    /// Released together, every range of a page leaves it one free range (a far teleport
    /// empties the arena at once), while a page keeping some ranges frees only the others.
    #[test]
    fn ranges_released_at_once_free_exactly_their_vertices() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 4, GRAIN, false);
        arena.page_limit = 4 * GRAIN;
        let ranges: Vec<(u32, u64)> = (0..8)
            .map(|_| alloc(&mut arena, &device, &queue, GRAIN).unwrap())
            .collect();
        let (first, second) = (ranges[0].0, ranges[7].0);
        assert_ne!(first, second);
        // All four of the first page, the middle two of the second.
        let released: Vec<(u32, u64, u64)> = ranges
            .iter()
            .enumerate()
            .filter(|&(i, _)| i < 4 || i == 5 || i == 6)
            .map(|(_, &(page, start))| (page, start, GRAIN))
            .collect();
        arena.release_all(released);
        let free = |page: u32| -> Vec<(u64, u64)> {
            let free = &arena.pages[page as usize].as_ref().unwrap().free.ranges;
            free.iter().map(|(&start, &len)| (start, len)).collect()
        };
        assert_eq!(free(first), vec![(0, 4 * GRAIN)]);
        assert_eq!(free(second), vec![(ranges[5].1, 2 * GRAIN)]);
        // The emptied page takes a whole page's range again, without growing.
        let pages = arena.pages.iter().flatten().count();
        assert_eq!(arena.alloc_existing(4 * GRAIN), Some((first, 0)));
        assert_eq!(arena.pages.iter().flatten().count(), pages);
    }

    #[test]
    fn a_sparse_page_empties_into_the_others_and_is_reclaimed() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 4, GRAIN, false);
        arena.page_limit = 4 * GRAIN;
        // Eight ranges fill two pages, each holding its own number.
        let ranges: Vec<(u32, u64)> = (0..8)
            .map(|i| {
                let range = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
                queue.write_buffer(
                    arena.buffer(range.0),
                    range.1 * 4,
                    &(100 + i as u32).to_le_bytes(),
                );
                range
            })
            .collect();
        assert_eq!(arena.pages.iter().flatten().count(), 2);
        let (first, second) = (ranges[0].0, ranges[7].0);
        assert_ne!(first, second);
        // Fragmented: one range live in the first page, two in the second.
        for (i, &(page, start)) in ranges.iter().enumerate() {
            if ![0, 6, 7].contains(&i) {
                arena.release(page, start, GRAIN);
            }
        }
        // Dense enough arenas, and ones without room elsewhere, are left alone.
        assert_eq!(arena.sparsest_from(u64::MAX), None);
        assert_eq!(arena.sparsest_from(0), Some(first));
        arena.close(first);
        assert_eq!(
            arena.sparsest_from(0),
            None,
            "one page is emptied at a time"
        );
        // New ranges avoid the closing page though it has room.
        let (page, extra) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        assert_eq!(page, second);
        arena.release(page, extra, GRAIN);
        // Its live range moves, data included, and the page goes back.
        let (page, start) = ranges[0];
        let to = arena.alloc_existing(GRAIN).unwrap();
        assert_eq!(to.0, second);
        let mut encoder = device.create_command_encoder(&Default::default());
        arena.copy(&mut encoder, (page, start), to, GRAIN);
        queue.submit([encoder.finish()]);
        arena.release(page, start, GRAIN);
        assert_eq!(read(&device, &queue, arena.buffer(to.0), to.1 * 4), 100);
        // Emptied but not trimmed yet: it stays closed, so uploads can't refill it.
        assert_eq!(arena.closing(), Some(page));
        let refill = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        assert_ne!(refill.0, page);
        arena.release(refill.0, refill.1, GRAIN);
        let before = arena.bytes();
        arena.trim();
        assert_eq!(arena.bytes(), before - 4 * GRAIN * 4);
        assert_eq!(arena.closing(), None);
        // The others kept their ranges.
        for i in [6, 7] {
            let (page, start) = ranges[i];
            assert_eq!(
                read(&device, &queue, arena.buffer(page), start * 4),
                100 + i as u32
            );
        }
    }

    /// The renderer's half of that compaction (`move_off_page`) moves what each
    /// section holds in the section arena, data and all. Split, that is its
    /// solid quads alone, and nothing of a section without any, whose (0, 0)
    /// names no range of page 0; else solid and translucent quads together,
    /// `translucent_at` along. GPU culling's records of the sections with solid
    /// quads move with them.
    #[test]
    fn compaction_moves_what_sections_hold_in_the_section_arena() {
        let _gpu = crate::gfx::test_gpu::lock();
        use super::super::{Part, SectionGpu, gpu_culling, move_off_page};
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let stride = std::mem::size_of::<crate::mesher::TerrainVertex>() as u64;
        let section = |(page, start), translucent_at, solid, translucent| SectionGpu {
            page,
            start,
            translucent_at,
            ..crate::gfx::tests::section(solid, translucent, None)
        };
        for split in [true, false] {
            let mut arena = Arena::new(&device, stride, 4 * GRAIN, false);
            arena.page_limit = 4 * GRAIN;
            // Page 0: two sections' grains and two free ones; page 1: one taken.
            let (_, a) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
            let (_, b) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
            let (_, rest) = alloc(&mut arena, &device, &queue, 2 * GRAIN).unwrap();
            assert_eq!(alloc(&mut arena, &device, &queue, GRAIN), Some((1, 0)));
            arena.release(0, rest, 2 * GRAIN);
            // Split, a grain of solid quads each (the first's translucent ones, and
            // all of a water section's, in the translucent arena); else a grain of
            // solid and translucent quads, and one of translucent quads alone.
            let q = (GRAIN / 4) as u32;
            let mut sections = if split {
                vec![
                    section((0, a), (0, 0), q, q),
                    section((0, 0), (0, GRAIN), 0, q),
                    section((0, b), (0, 0), q, 0),
                ]
            } else {
                vec![
                    section((0, a), (0, a + GRAIN / 2), q / 2, q / 2),
                    section((0, b), (0, b), 0, q),
                ]
            };
            // A range's first and last vertex hold its section's number, and the
            // first translucent one of a mixed range that plus 100.
            let write = |(page, at): (u32, u64), value: usize| {
                let bytes = (value as u32).to_le_bytes();
                queue.write_buffer(arena.buffer(page), at * stride, &bytes);
            };
            for (i, s) in sections.iter().enumerate() {
                if let Some((page, start, len)) = s.vertex_ranges(split).0 {
                    write((page, start), i);
                    write((page, start + len - 1), i);
                    if !split && s.solid > 0 && s.translucent > 0 {
                        write(s.translucent_at, 100 + i);
                    }
                }
            }
            let before: Vec<_> = sections
                .iter()
                .map(|s| (s.page, s.start, s.translucent_at))
                .collect();
            // The sections with solid quads have records, on page 0, each with
            // its cell's box.
            let mut records = gpu_culling::Records::default();
            for (i, s) in sections.iter_mut().enumerate() {
                if s.solid > 0 {
                    s.gpu_id = Some(records.insert(s.record((i as i32, 0, 0), None)));
                }
            }
            let recorded = records.live() as u32;
            assert_eq!(records.page_sections(), [recorded], "split {split}");
            arena.close(0);
            let mut encoder = device.create_command_encoder(&Default::default());
            let meshes = sections.iter_mut();
            let mut budget = u64::MAX;
            assert!(move_off_page(
                &mut arena,
                &mut encoder,
                None,
                Some(&mut records),
                meshes,
                0,
                Part::Section { split },
                &mut budget
            ));
            queue.submit([encoder.finish()]);
            let word =
                |(page, at): (u32, u64)| read(&device, &queue, arena.buffer(page), at * stride);
            for (i, s) in sections.iter().enumerate() {
                // Its record names its solid quads where they are now, its box kept.
                let record = (s.solid > 0).then(|| s.record((i as i32, 0, 0), None));
                let held = s.gpu_id.and_then(|id| records.at(id));
                assert_eq!(held, record.as_ref(), "split {split}, section {i}");
                let Some((page, start, len)) = s.vertex_ranges(split).0 else {
                    assert_eq!(
                        (s.page, s.start, s.translucent_at),
                        before[i],
                        "split {split}"
                    );
                    continue;
                };
                assert_eq!(page, 1, "split {split}");
                assert_eq!(word((page, start)), i as u32);
                assert_eq!(word((page, start + len - 1)), i as u32);
                if !split {
                    assert_eq!(s.translucent_at, (page, start + u64::from(s.solid) * 4));
                    if s.solid > 0 {
                        assert_eq!(word(s.translucent_at), 100 + i as u32);
                    }
                }
            }
            // Page 0's count went to page 1 with them.
            assert_eq!(records.page_sections(), [0, recorded], "split {split}");
            // Page 0 empties without a range given twice, and page 1 took a grain
            // per section moved: one is left.
            arena.trim();
            assert!(!arena.has_page(0), "split {split}");
            assert!(arena.alloc_existing(GRAIN).is_some(), "split {split}");
            assert_eq!(arena.alloc_existing(GRAIN), None, "split {split}");
        }
    }

    /// Flat draws find a section's origin by the id its blocks name, in the section arena's
    /// tables and, split, in the translucent arena's (`flat::TRANSLUCENT_KEYS`). Translucent
    /// quads a shrink moves (`move_off_page`) keep naming their section, or flat draws would
    /// put them at another section's origin.
    #[test]
    fn moved_translucent_quads_keep_their_section_s_flat_id() {
        let _gpu = crate::gfx::test_gpu::lock();
        use super::super::{Part, SectionGpu, flat, move_off_page, upload::Uploads};
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                "@vertex fn vs() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }
                 @fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }"
                    .into(),
            ),
        });
        let terrain_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        });
        let pipeline = |layout: &wgpu::PipelineLayout, label: &str, _: &str, _: &str, _, _, _| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = &pipeline;
        let solid = |layout: &wgpu::PipelineLayout, label: &str, _: &str, _: &str, _| {
            super::super::SolidPipeline {
                plain: pipeline(layout, label, "", "", None, None, true),
                hdr: None,
                msaa: None,
            }
        };
        let mut flat = flat::Flat::new(
            &device,
            &terrain_layout,
            4 * GRAIN,
            0,
            false,
            pipeline,
            solid,
        )
        .expect("flat terrain test pipelines");
        let stride = std::mem::size_of::<crate::mesher::TerrainVertex>() as u64;
        let mut translucent = Arena::translucent(&device, stride, 4 * GRAIN);
        translucent.page_limit = 4 * GRAIN;
        flat.set_translucent_page_vertices(translucent.page_vertices());
        let mut uploads = Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        // Page 0: another section's grain, then this one's two; page 1: a grain taken.
        let (_, other) = alloc(&mut translucent, &device, &queue, GRAIN).unwrap();
        let (_, at) = alloc(&mut translucent, &device, &queue, 2 * GRAIN).unwrap();
        let (_, rest) = alloc(&mut translucent, &device, &queue, GRAIN).unwrap();
        assert_eq!(
            alloc(&mut translucent, &device, &queue, GRAIN),
            Some((1, 0))
        );
        translucent.release(0, rest, GRAIN);
        let key = |page: u32| page + flat::TRANSLUCENT_KEYS;
        let other_id = flat.add(&device, &mut encoder, &mut uploads, key(0), other, GRAIN);
        // Its solid quads in the section arena's page 0, its translucent ones here.
        let id = flat.add(&device, &mut encoder, &mut uploads, 0, 0, GRAIN);
        flat.place(
            &device,
            &mut encoder,
            &mut uploads,
            id,
            key(0),
            at,
            2 * GRAIN,
        );
        let q = (GRAIN / 4) as u32;
        let mut section = SectionGpu {
            translucent_at: (0, at),
            flat_id: Some(id),
            ..crate::gfx::tests::section(q, 2 * q, None)
        };
        translucent.close(0);
        let mut budget = u64::MAX;
        assert!(move_off_page(
            &mut translucent,
            &mut encoder,
            Some((&mut flat, &device, &mut uploads)),
            None,
            std::iter::once(&mut section),
            0,
            Part::Translucent,
            &mut budget
        ));
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        let (page, start) = section.translucent_at;
        assert_eq!(page, 1);
        assert_eq!(section.flat_id, Some(id));
        let named =
            |page: u32, grain: u64| read(&device, &queue, flat.blocks(key(page)), grain * 4);
        for grain in start / GRAIN..(start / GRAIN + 2) {
            assert_eq!(named(1, grain), id, "grain {grain} of its new range");
        }
        // The section arena's table and the other section's grain are untouched.
        assert_eq!(read(&device, &queue, flat.blocks(0), 0), id);
        assert_eq!(named(0, other / GRAIN), other_id);
    }

    /// Draws bind a large page up to the end of its last range in use, a grain at
    /// least: wgpu clears what a binding covers and nothing wrote when the frame is
    /// submitted, so a grown page bound whole had its new tail cleared on the GPU.
    #[test]
    fn large_pages_are_bound_up_to_their_last_range_in_use() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::translucent(&device, 24, GRAIN);
        let ranges: Vec<_> = (0..6)
            .map(|_| alloc(&mut arena, &device, &queue, GRAIN).unwrap())
            .collect();
        // The sixth grain grew the page from five to seven (a quarter more, in grains).
        assert_eq!(arena.buffer(0).size(), 7 * GRAIN * 24);
        assert_eq!(arena.binding(0).size(), 6 * GRAIN * 24);
        // A free range before the last in use stays bound, none after it; an empty
        // page binds a grain (wgpu refuses an empty slice).
        for range in &ranges[1..5] {
            arena.release(0, range.1, GRAIN);
        }
        assert_eq!(arena.binding(0).size(), 6 * GRAIN * 24);
        arena.release(0, ranges[5].1, GRAIN);
        assert_eq!(arena.binding(0).size(), GRAIN * 24);
        arena.release(0, ranges[0].1, GRAIN);
        assert_eq!(arena.binding(0).size(), GRAIN * 24);
    }

    #[test]
    fn empty_pages_are_reclaimed_without_moving_live_ranges() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 4, GRAIN, false);
        arena.page_limit = 2 * GRAIN;
        assert_eq!(arena.bytes(), 0);
        let (first, a) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        let (_, b) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        let (live, c) = alloc(&mut arena, &device, &queue, 2 * GRAIN).unwrap();
        let buffer = arena.buffer(live).clone();
        let data = [1u8, 2, 3, 4];
        queue.write_buffer(&buffer, c * 4, &data);
        assert_eq!(arena.bytes(), 4 * GRAIN * 4);
        arena.release(first, a, GRAIN);
        arena.trim();
        assert_eq!(arena.bytes(), 4 * GRAIN * 4);
        arena.release(first, b, GRAIN);
        arena.trim();
        assert_eq!(arena.bytes(), 2 * GRAIN * 4);
        assert_eq!(arena.buffer(live), &buffer);
        let (reused, d) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        assert_eq!(reused, first);

        let (tx, rx) = std::sync::mpsc::channel();
        wgpu::util::DownloadBuffer::read_buffer(
            &device,
            &queue,
            &arena.buffer(live).slice(c * 4..c * 4 + 4),
            move |result| tx.send(result.unwrap().to_vec()).unwrap(),
        );
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert_eq!(rx.recv().unwrap(), data);
        arena.release(reused, d, GRAIN);
        arena.release(live, c, 2 * GRAIN);
        arena.trim();
        assert_eq!(arena.bytes(), 0);
        assert!(arena.pages.is_empty());
    }

    /// Every arena's pages stay within its cap and the device's limits: the
    /// whole-page storage bindings of flat draws and shader packs included.
    #[test]
    fn pages_stay_within_their_caps_and_the_device_limits() {
        let _gpu = crate::gfx::test_gpu::lock();
        let devices = devices();
        if devices.is_empty() {
            eprintln!("no GPU adapter: skipped");
            return;
        }
        let bytes = |a: &Arena| a.page_vertices() * a.stride;
        for (device, _) in &devices {
            let limits = device.limits();
            for storage in [false, true] {
                for arena in [
                    Arena::new(device, 24, GRAIN, storage),
                    Arena::indices(device, GRAIN, storage),
                ] {
                    assert!(bytes(&arena) <= PAGE_BYTES.min(limits.max_buffer_size));
                    let binding = limits.max_storage_buffer_binding_size;
                    assert!(!storage || bytes(&arena) <= binding);
                }
            }
            for large in [
                Arena::translucent(device, 24, GRAIN),
                Arena::translucent_indices(device, GRAIN),
            ] {
                assert!(bytes(&large) <= LARGE_PAGE_BYTES.min(limits.max_buffer_size));
                assert!(!large.usage.contains(wgpu::BufferUsages::STORAGE));
            }
        }
    }

    /// The translucent arena comes with the split layout alone, and only then
    /// are the index pages large, unless flat draws (`flat`) bind them as
    /// storage. Otherwise, as while a shader pack's terrain draws flat (gfx's
    /// `translucent_split`), translucent quads keep to the section arena.
    #[test]
    fn translucent_arenas_follow_the_layout() {
        let _gpu = crate::gfx::test_gpu::lock();
        let devices = devices();
        if devices.is_empty() {
            eprintln!("no GPU adapter: skipped");
            return;
        }
        let mut exercised = false;
        for (device, _) in &devices {
            let limits = device.limits();
            let large = limits.max_buffer_size > PAGE_BYTES;
            exercised |= large;
            for flat in [false, true] {
                for split in [false, true] {
                    let case = format!("large {large}, flat {flat}, split {split}");
                    let (indices, translucent) =
                        Arena::translucent_arenas(device, 24, flat, split, false);
                    assert_eq!(translucent.is_some(), split, "{case}");
                    let bytes = indices.page_vertices() * 4;
                    let storage = indices.usage.contains(wgpu::BufferUsages::STORAGE);
                    assert_eq!(storage, flat, "{case}");
                    assert!(!storage || bytes <= limits.max_storage_buffer_binding_size);
                    assert_eq!(bytes > PAGE_BYTES, split && !flat && large, "{case}");
                    if let Some(t) = translucent {
                        // Flat draws bind them as storage.
                        let binds = !flat || limits.max_storage_buffer_binding_size > PAGE_BYTES;
                        assert_eq!(
                            t.page_vertices() * 24 > PAGE_BYTES,
                            large && binds,
                            "{case}"
                        );
                    }
                }
            }
        }
        if !exercised {
            eprintln!("buffers end at PAGE_BYTES here: large pages not exercised");
        }
    }

    /// Large pages grow by a quarter, up to `PAGE_BYTES` per step so they never
    /// over-allocate by hundreds of MiB.
    #[test]
    fn large_pages_grow_by_bounded_steps() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::translucent(&device, 24, GRAIN);
        // Exercise the policy past the test device's own buffer limit.
        arena.page_limit = LARGE_PAGE_BYTES / 24 / GRAIN * GRAIN;
        let step = PAGE_BYTES / 24;
        assert_eq!(arena.grown(1 << 18, GRAIN), 5 << 16);
        assert_eq!(arena.grown(1 << 18, 1 << 18), 1 << 19);
        assert_eq!(arena.grown(step, GRAIN), step + step / 4);
        assert_eq!(arena.grown(5 * step, GRAIN), 6 * step);
        assert_eq!(arena.grown(5 * step, step + GRAIN), 6 * step + GRAIN);
        assert_eq!(
            arena.grown(arena.page_limit - GRAIN, GRAIN),
            arena.page_limit
        );
    }

    /// A large page far larger than its ranges in use moves into a new page of their
    /// size (`begin_shrink`) over frames, through `move_off_page`: a budget a call,
    /// its first range whatever its size, data and all, while new ranges, writes and
    /// releases go on around the moves in one encoder, as the renderer records them.
    /// The other range of each mesh stays; the emptied page takes no new range until
    /// `trim` returns it. Translucent vertices and sorted indices alike.
    #[test]
    fn a_large_page_moves_into_one_of_the_size_its_ranges_get() {
        let _gpu = crate::gfx::test_gpu::lock();
        use super::super::{Part, SectionGpu, begin_shrink, move_off_page};
        // Where system memory could take the new page, it must not.
        let Some((device, queue)) = device_with(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS) else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        for (mut arena, part) in [
            (Arena::translucent(&device, 24, GRAIN), Part::Translucent),
            (Arena::translucent_indices(&device, GRAIN), Part::Indices),
        ] {
            let indices = matches!(part, Part::Indices);
            let stride = arena.stride;
            // 64 quads a mesh: their vertices, or their sorted indices.
            let len: u64 = if indices { 64 * 6 } else { 64 * 4 };
            let span = len.next_multiple_of(GRAIN);
            // Its range here at `at`; the other one names a page that is not there.
            let mesh = |at: (u32, u64), solid: u32, translucent: u32| SectionGpu {
                translucent_at: if indices { (7, 7) } else { at },
                sorted_indices: (translucent > 0).then_some(if indices { at } else { (7, 7) }),
                ..crate::gfx::tests::section(solid, translucent, None)
            };
            let mut uploads = super::super::upload::Uploads::new(&device);
            let mut encoder = device.create_command_encoder(&Default::default());
            // As the renderer writes: through a belt, in the encoder's order.
            let mut write = |encoder: &mut _, buffer: &wgpu::Buffer, at: u64, value: u32| {
                uploads.buffer(encoder, buffer, at * stride, &value.to_le_bytes())
            };
            // Sixteen meshes with their number at both ends of their range, and one
            // of solid quads alone (nothing here).
            let mut meshes: Vec<(u32, SectionGpu)> = (0..16)
                .map(|i| {
                    let at = arena.alloc(&device, &mut encoder, len).unwrap();
                    write(&mut encoder, arena.buffer(at.0), at.1, i);
                    write(&mut encoder, arena.buffer(at.0), at.1 + len - 1, i);
                    (i, mesh(at, 0, 64))
                })
                .collect();
            meshes.push((99, mesh((0, 0), 64, 0)));
            // A range no mesh holds (the renderer's shared quad indices), which the
            // caller moves itself: it must not keep the page from shrinking.
            let loose = indices.then(|| arena.alloc(&device, &mut encoder, len).unwrap());
            let held_loose = loose.map(|(page, _)| (page, len));
            let extra = if indices { span } else { 0 };
            // Grown past `SHRINK_MIN_BYTES` in the same encoder (the writes before
            // reach the grown buffer), then mostly freed, as after a teleport.
            let big = (64u64 << 20).div_ceil(stride);
            let at = arena.alloc(&device, &mut encoder, big).unwrap();
            arena.release(at.0, at.1, big);
            for (_, s) in meshes.extract_if(.., |(i, _)| ![0, 3, 6, 9, 12, 99].contains(i)) {
                let (page, start, n) = part.of(&s).unwrap();
                arena.release(page, start, n);
            }
            // No video memory for the new page: nothing changes, nothing spills.
            arena.video_memory_full = true;
            let held = meshes.iter_mut().map(|(_, s)| s);
            assert_eq!(
                begin_shrink(
                    &mut arena,
                    &device,
                    held,
                    part,
                    held_loose,
                    Arena::oversized
                ),
                Some(false)
            );
            assert_eq!((arena.closing(), arena.pages.len()), (None, 1));
            assert!(!arena.spilled);
            arena.video_memory_full = false;
            let held = meshes.iter_mut().map(|(_, s)| s);
            assert_eq!(
                begin_shrink(
                    &mut arena,
                    &device,
                    held,
                    part,
                    held_loose,
                    Arena::oversized
                ),
                Some(true)
            );
            assert_eq!(arena.closing(), Some(0));
            // A quarter more than the ranges in use, rounded up to `GRAIN`.
            let used = 5 * span + extra;
            let target = (used + used / 4).next_multiple_of(GRAIN);
            if let Some((page, start)) = loose {
                arena.release(page, start, len);
            }
            assert_eq!(arena.pages[1].as_ref().unwrap().capacity, target);
            // New ranges go to the new page meanwhile.
            let upload = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
            assert_eq!(upload.0, 1);
            write(&mut encoder, arena.buffer(1), upload.1, 77);
            // Moves what page 0 holds within `budget`: how many meshes page 1 has then.
            let moved = |arena: &mut Arena,
                         encoder: &mut _,
                         meshes: &mut [(u32, SectionGpu)],
                         budget: &mut u64| {
                let held = meshes.iter_mut().map(|(_, s)| s);
                assert!(move_off_page(
                    arena, encoder, None, None, held, 0, part, budget
                ));
                let on = |s: &SectionGpu| part.of(s).is_some_and(|r| r.0 == 1);
                meshes.iter().filter(|(_, s)| on(s)).count()
            };
            let mut budget = 2 * len * stride;
            let on = moved(&mut arena, &mut encoder, &mut meshes, &mut budget);
            assert_eq!((on, budget), (2, 0));
            // Out of budget, a call still moves its first range.
            let on = moved(&mut arena, &mut encoder, &mut meshes, &mut budget);
            assert_eq!(on, 3);
            // The sorter writes where #0 is now; a mesh still on the old page goes.
            let (page, start, _) = part.of(&meshes[0].1).unwrap();
            write(&mut encoder, arena.buffer(page), start, 100);
            let gone = meshes
                .iter()
                .position(|(_, s)| part.of(s).is_some_and(|r| r.0 == 0));
            let (page, start, n) = part.of(&meshes.remove(gone.unwrap()).1).unwrap();
            arena.release(page, start, n);
            budget = u64::MAX;
            let on = moved(&mut arena, &mut encoder, &mut meshes, &mut budget);
            assert_eq!(on, 4);
            // Emptied, it stays closed until `trim`.
            assert_eq!((arena.used(0), arena.closing()), (0, Some(0)));
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            let word = |page, at: u64| read(&device, &queue, arena.buffer(page), at * stride);
            for (i, s) in &meshes {
                let Some((page, start, n)) = part.of(s) else {
                    // Solid quads alone: as it was.
                    let at = if indices { (7, 7) } else { (0, 0) };
                    assert_eq!((*i, s.translucent_at, s.sorted_indices), (99, at, None));
                    continue;
                };
                assert_eq!(page, 1);
                assert_eq!(word(page, start), if *i == 0 { 100 } else { *i });
                assert_eq!(word(page, start + n - 1), *i);
                // Its other range stays where it was.
                assert!(s.translucent_at == (7, 7) || s.sorted_indices == Some((7, 7)));
            }
            assert_eq!(word(upload.0, upload.1), 77);
            arena.trim();
            assert!(!arena.has_page(0));
            assert_eq!(arena.closing(), None);
            assert_eq!(arena.bytes(), target * stride);
        }
    }

    /// Large pages shrink when a page of their ranges in use (`1.25x` up to
    /// `PAGE_BYTES` more, at least the first page's size) halves them or is
    /// `SHRINK_MIN_BYTES` smaller: at the smallest page that shrinks and at the
    /// largest.
    #[test]
    fn large_pages_shrink_when_that_halves_them_or_saves_a_page() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::translucent(&device, 24, 1 << 18);
        arena.page_limit = LARGE_PAGE_BYTES / 24 / GRAIN * GRAIN;
        let (limit, step, saving) = (arena.page_limit, PAGE_BYTES / 24, SHRINK_MIN_BYTES / 24);
        // `oversized` looks at the counts only: a small buffer stands in.
        let buffer = try_create(&device, "Stand-in page", 4, wgpu::BufferUsages::VERTEX).unwrap();
        let mut shrinks = |capacity: u64, used: u64, host: bool| {
            let free = FreeList::from_ranges(BTreeMap::from([(used, capacity - used)]));
            let buffer = buffer.clone();
            arena.pages = vec![Some(Page {
                sources: None,
                looks: None,
                buffer,
                capacity,
                free,
                host,
            })];
            arena.oversized().map(|(_, to)| to)
        };
        let least = (64u64 << 20).div_ceil(24).next_multiple_of(GRAIN);
        let most = least * 2 / 5 / GRAIN * GRAIN;
        let most_target = (most + most / 4).next_multiple_of(GRAIN);
        assert_eq!(shrinks(least, most, false), Some(most_target));
        assert_eq!(shrinks(least, most + GRAIN, false), None);
        let used = (limit - step - saving) / GRAIN * GRAIN;
        let target = (used + step).next_multiple_of(GRAIN);
        assert_eq!(shrinks(limit, used, false), Some(target));
        assert_eq!(shrinks(limit, used + GRAIN, false), None);
        // The page it leads to, holding the same, is not oversized.
        assert_eq!(shrinks(target, used, false), None);
        // Not below the first page's size; smaller pages and empty ones stay.
        assert_eq!(shrinks(least, GRAIN, false), Some(1 << 18));
        assert_eq!(shrinks(least - GRAIN, GRAIN, false), None);
        assert_eq!(shrinks(least, 0, false), None);
        // One in system memory goes back to video memory; none while one closes.
        assert_eq!(shrinks(least, most, true), Some(most_target));
        arena.closing = Some(0);
        assert_eq!(arena.oversized(), None);
    }

    /// A section page that travel grew to the limit, holding what a settled view keeps,
    /// moves into a page a quarter larger than its ranges (#24131); a page more than
    /// half in use, one that would save less than `SHRINK_MIN_BYTES`, the page it
    /// leads to and an empty one stay.
    #[test]
    fn a_settled_section_page_grown_by_travel_shrinks_to_its_ranges() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 4, GRAIN, false);
        arena.page_limit = PAGE_BYTES / 4;
        let (limit, mib) = (arena.page_limit, (1u64 << 20) / 4);
        // `settled_oversized` looks at the counts only: a small buffer stands in.
        let buffer = try_create(&device, "Stand-in page", 4, wgpu::BufferUsages::VERTEX).unwrap();
        let mut shrinks = |capacity: u64, used: u64| {
            let free = FreeList::from_ranges(BTreeMap::from([(used, capacity - used)]));
            let buffer = buffer.clone();
            arena.pages = vec![Some(Page {
                sources: None,
                looks: None,
                buffer,
                capacity,
                free,
                host: false,
            })];
            arena.settled_oversized().map(|(_, to)| to)
        };
        // As measured after a flight at render distance 12: 256 MiB for about 105 MiB.
        let used = 105 * mib;
        let target = (used + used / 4).next_multiple_of(GRAIN);
        assert_eq!(shrinks(limit, used), Some(target));
        // The page it leads to, holding the same, is not oversized.
        assert_eq!(shrinks(target, used), None);
        // More than half in use: compaction's to keep.
        assert_eq!(shrinks(limit, limit / 2 + GRAIN), None);
        // Saving less than `SHRINK_MIN_BYTES` (100 MiB for 40: 60 MiB) is not worth a move.
        assert_eq!(shrinks(100 * mib, 40 * mib), None);
        assert_eq!(shrinks(limit, 0), None);
        arena.closing = Some(0);
        assert_eq!(arena.settled_oversized(), None);
    }

    /// A page shrunk again and again keeps a low index: the page each shrink opens
    /// takes the index the one before it left (#24131), instead of one more each time,
    /// which past `visbuffer::MAX_PAGES` would turn the visibility buffer off.
    #[test]
    fn repeated_shrinks_reuse_the_vacant_page_index() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 4, GRAIN, false);
        assert!(arena.open_page(&device, GRAIN));
        let mut live = 0;
        arena.pages[live]
            .as_mut()
            .unwrap()
            .free
            .take(GRAIN)
            .unwrap();
        for _ in 0..100 {
            // A shrink: a new page takes the range, the old one empties, `trim` returns it.
            arena.close(live as u32);
            assert!(arena.open_page(&device, GRAIN));
            let (to, start) = arena.alloc_moved(GRAIN).unwrap();
            assert_ne!(to as usize, live);
            arena.release(live as u32, 0, GRAIN);
            assert_eq!(arena.trim().len(), 1);
            assert_eq!(arena.closing(), None);
            assert_eq!(start, 0);
            live = to as usize;
            assert!(live < 2, "the index stays low: {live}");
            assert!(arena.pages.len() <= 2);
        }
    }

    /// While a pack reads quad sources, a shrink's new page without them is refused,
    /// and nothing changes: moving ranges into it would lose their sources (#24131).
    #[test]
    fn a_page_opened_without_its_sources_is_refused() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        // A stride small enough that the page's own buffer can be made past them.
        let mut arena = Arena::new(&device, 2, GRAIN, false);
        arena.sources_enabled = true;
        assert!(arena.open_page(&device, GRAIN));
        assert!(arena.sources(0).is_some());
        // Sources past the device's largest storage binding cannot be made.
        let past =
            (device.limits().max_storage_buffer_binding_size / 2 + 1).next_multiple_of(GRAIN);
        assert!(!arena.open_page(&device, past));
        assert_eq!(arena.pages.len(), 1);
    }

    #[test]
    fn clearing_an_arena_releases_buffers_and_can_allocate_again() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        for mut arena in [
            Arena::new(&device, 28, GRAIN, false),
            Arena::translucent(&device, 24, GRAIN),
            Arena::indices(&device, GRAIN, false),
            Arena::translucent_indices(&device, GRAIN),
        ] {
            alloc(&mut arena, &device, &queue, GRAIN).unwrap();
            assert_eq!(arena.bytes(), arena.stride * GRAIN);
            arena.clear();
            assert_eq!(arena.bytes(), 0);
            assert_eq!(alloc(&mut arena, &device, &queue, GRAIN), Some((0, 0)));
            assert_eq!(arena.bytes(), arena.stride * GRAIN);
        }
    }

    #[test]
    fn free_ranges_coalesce() {
        let mut free = FreeList::new(4 * GRAIN);
        let a = free.take(GRAIN).unwrap();
        let b = free.take(2 * GRAIN).unwrap();
        let c = free.take(GRAIN).unwrap();
        assert_eq!((a, b, c), (0, GRAIN, 3 * GRAIN));
        assert_eq!(free.take(1), None);
        free.give(a, GRAIN);
        free.give(c, GRAIN);
        // Two holes of one grain: a two-grain request does not fit.
        assert_eq!(free.take(2 * GRAIN), None);
        free.give(b, 2 * GRAIN);
        assert_eq!(free, FreeList::new(4 * GRAIN));
    }

    #[test]
    fn many_ranges_given_at_once_coalesce_as_one_by_one() {
        let fill = || {
            let mut free = FreeList::new(1 << 30);
            let taken: Vec<(u64, u64)> = (0..500u64)
                .map(|i| {
                    let len = GRAIN * (1 + i * 7 % 5);
                    (free.take(len).unwrap(), len)
                })
                .collect();
            for &(start, len) in taken.iter().step_by(3) {
                free.give(start, len);
            }
            (free, taken)
        };
        // Every other range of those still taken, in a scattered order.
        let (mut one_by_one, taken) = fill();
        let (mut at_once, _) = fill();
        let mut given: Vec<(u64, u64)> = (0..taken.len())
            .filter(|i| i % 3 != 0 && i % 2 == 0)
            .map(|i| taken[i])
            .collect();
        given.sort_by_key(|&(start, _)| start.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        assert!(given.len() >= 64);
        for &(start, len) in &given {
            one_by_one.give(start, len);
        }
        at_once.give_all(given);
        assert_eq!(at_once, one_by_one);
        // The rest too: everything is free again, in one range.
        let rest: Vec<(u64, u64)> = (0..taken.len())
            .filter(|i| i % 3 != 0 && i % 2 != 0)
            .map(|i| taken[i])
            .collect();
        at_once.give_all(rest);
        assert_eq!(at_once, FreeList::new(1 << 30));
    }

    #[test]
    fn first_fit_reuses_the_lowest_hole() {
        let mut free = FreeList::new(8 * GRAIN);
        let a = free.take(GRAIN).unwrap();
        let _b = free.take(GRAIN).unwrap();
        free.give(a, GRAIN);
        assert_eq!(free.take(GRAIN), Some(a));
    }

    #[test]
    fn free_list_tracks_total_and_max_bound_across_misses_and_coalescing() {
        let mut free = FreeList::new(6 * GRAIN);
        let ranges: Vec<_> = (0..6).map(|_| free.take(GRAIN).unwrap()).collect();
        assert_eq!((free.total, free.max_bound), (0, 0));
        assert_eq!(free.take(GRAIN), None);
        // Alternating holes of 1 grain each: total is 3 grains, largest single hole is 1 grain.
        for i in [0usize, 2, 4] {
            free.give(ranges[i], GRAIN);
        }
        assert_eq!(free.total, 3 * GRAIN);
        assert_eq!(free.take(2 * GRAIN), None);
        // Miss tightened `max_bound` below 2 grains without breaking 1-grain allocations.
        assert!(free.max_bound < 2 * GRAIN);
        // Giving back range 1 coalesces 0..3*GRAIN and raises `max_bound`.
        free.give(ranges[1], GRAIN);
        assert_eq!(free.total, 4 * GRAIN);
        assert!(free.max_bound >= 3 * GRAIN);
        assert_eq!(free.take(3 * GRAIN), Some(0));
        assert_eq!(free.total, GRAIN);
        assert_eq!(free.max_bound, GRAIN);
    }

    fn read(device: &wgpu::Device, queue: &wgpu::Queue, buffer: &wgpu::Buffer, offset: u64) -> u32 {
        let (tx, rx) = std::sync::mpsc::channel();
        wgpu::util::DownloadBuffer::read_buffer(
            device,
            queue,
            &buffer.slice(offset..offset + 4),
            move |result| tx.send(result.unwrap().to_vec()).unwrap(),
        );
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        u32::from_le_bytes(rx.recv().unwrap()[..4].try_into().unwrap())
    }

    #[test]
    fn full_video_memory_spills_to_system_memory() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device_with(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS) else {
            return;
        };
        if !device
            .features()
            .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
        {
            crate::gfx::test_gpu::skip_or_fail("adapter lacks MAPPABLE_PRIMARY_BUFFERS");
            return;
        }
        let mut arena = Arena::indices(&device, GRAIN, false);
        let (page, start) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        queue.write_buffer(arena.buffer(page), start * 4, &7u32.to_le_bytes());
        arena.video_memory_full = true;
        assert_eq!(arena.host_bytes(), 0);
        // The full page can't grow in video memory: it moves to system
        // memory with its contents, and new ranges come from there.
        let (grown, next) = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        assert!(arena.spilled);
        assert_eq!(grown, page);
        assert!(
            arena
                .buffer(page)
                .usage()
                .contains(wgpu::BufferUsages::MAP_WRITE)
        );
        queue.write_buffer(arena.buffer(grown), next * 4, &9u32.to_le_bytes());
        assert_eq!(read(&device, &queue, arena.buffer(page), start * 4), 7);
        assert_eq!(read(&device, &queue, arena.buffer(grown), next * 4), 9);
        // Compaction never moves terrain into a page in system memory.
        assert!(arena.pages[page as usize].as_ref().unwrap().host);
        assert_eq!(arena.alloc_moved(GRAIN), None);
        assert_eq!(arena.host_bytes(), arena.buffer(page).size());
        arena.clear();
        assert_eq!(arena.host_bytes(), 0);
    }

    /// When video memory is full and the arena spills, a closing host page
    /// can empty into another host page so compaction still returns system
    /// memory after the view shrinks (#19332). A closing video-memory page
    /// still never moves into system memory.
    #[test]
    fn host_pages_accept_compacted_ranges_from_another_host_page() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device_with(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS) else {
            return;
        };
        if !device
            .features()
            .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
        {
            crate::gfx::test_gpu::skip_or_fail("adapter lacks MAPPABLE_PRIMARY_BUFFERS");
            return;
        }
        let mut arena = Arena::new(&device, 4, GRAIN, false);
        arena.page_limit = 2 * GRAIN;
        arena.video_memory_full = true;
        // Two full pages, both in system memory (video memory is full).
        let (first, _) = alloc(&mut arena, &device, &queue, 2 * GRAIN).unwrap();
        let (second, _) = alloc(&mut arena, &device, &queue, 2 * GRAIN).unwrap();
        assert_ne!(first, second);
        assert!(arena.pages[first as usize].as_ref().unwrap().host);
        assert!(arena.pages[second as usize].as_ref().unwrap().host);
        // The view shrank: each page gives half its ranges back.
        arena.release(first, 0, GRAIN);
        arena.release(second, 0, GRAIN);
        arena.close(first);
        assert_eq!(
            arena.alloc_moved(GRAIN),
            Some((second, 0)),
            "a closing host page empties into another host page"
        );
    }

    /// A compaction starts only when the arena is at least half free: an arena that is merely
    /// sparse is left alone, so steady-state play does not close and copy pages for no measured
    /// gain (#19332 review).
    #[test]
    fn a_mostly_full_arena_is_not_compacted() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device_with(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS) else {
            return;
        };
        if !device
            .features()
            .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
        {
            crate::gfx::test_gpu::skip_or_fail("adapter lacks MAPPABLE_PRIMARY_BUFFERS");
            return;
        }
        let mut arena = Arena::new(&device, 6, GRAIN, false);
        arena.page_limit = 2 * GRAIN;
        // Three pages of two ranges; one range goes back, so a sixth of the arena is free.
        let (first, _) = alloc(&mut arena, &device, &queue, 2 * GRAIN).unwrap();
        let (second, _) = alloc(&mut arena, &device, &queue, 2 * GRAIN).unwrap();
        let (third, _) = alloc(&mut arena, &device, &queue, 2 * GRAIN).unwrap();
        assert_ne!(first, second);
        assert_ne!(second, third);
        arena.release(first, 0, GRAIN);
        assert_eq!(
            arena.sparsest_from(0),
            None,
            "under half free the arena is left alone"
        );
        // Free one more page's worth: now the arena is at least half free and compaction runs.
        arena.release(second, 0, 2 * GRAIN);
        arena.release(third, 0, GRAIN);
        assert!(
            arena.sparsest_from(0).is_some(),
            "at least half free, a page is emptied"
        );
    }

    #[test]
    fn settled_compaction_reclaims_a_page_below_half_free() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 4, GRAIN, false);
        arena.page_limit = 4 * GRAIN;
        // Four pages of four ranges; the first page keeps one range, and the
        // next two each leave one range free. Total free space is under half.
        let ranges: Vec<_> = (0..16)
            .map(|i| {
                let range = alloc(&mut arena, &device, &queue, GRAIN).unwrap();
                queue.write_buffer(
                    arena.buffer(range.0),
                    range.1 * 4,
                    &(100 + i as u32).to_le_bytes(),
                );
                range
            })
            .collect();
        assert_eq!(arena.pages.iter().flatten().count(), 4);
        let first = ranges[0].0;
        assert!(ranges[..4].iter().all(|(page, _)| *page == first));
        for i in [1, 2, 3, 4, 8] {
            let (page, start) = ranges[i];
            arena.release(page, start, GRAIN);
        }
        assert_eq!(arena.sparsest_from(0), None, "the view is still loading");
        assert_eq!(
            arena.sparsest_after_settle_from(0),
            Some(first),
            "once settled, the ranges fit in space on the other pages"
        );

        arena.close(first);
        let (page, start) = ranges[0];
        let to = arena.alloc_moved(GRAIN).unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        arena.copy(&mut encoder, (page, start), to, GRAIN);
        queue.submit([encoder.finish()]);
        arena.release(page, start, GRAIN);
        assert_eq!(read(&device, &queue, arena.buffer(to.0), to.1 * 4), 100);
        let before = arena.bytes();
        arena.trim();
        assert_eq!(arena.bytes(), before - 4 * GRAIN * 4);
        assert_eq!(arena.pages.iter().flatten().count(), 3);
    }

    #[test]
    fn no_memory_left_is_not_an_error() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let mut arena = Arena::indices(&device, GRAIN, false);
        alloc(&mut arena, &device, &queue, GRAIN).unwrap();
        arena.video_memory_full = true;
        // Without mappable primary buffers nothing can spill: the request
        // fails, and the arena keeps what it has.
        assert_eq!(alloc(&mut arena, &device, &queue, GRAIN), None);
        assert_eq!(arena.bytes(), GRAIN * 4);
        arena.release(0, 0, GRAIN);
        assert_eq!(alloc(&mut arena, &device, &queue, GRAIN), Some((0, 0)));
    }

    /// While looks are on, a page holds at most the slots whose looks fit the device's largest
    /// storage binding (here a stand-in of 8 grains, `look_limit`): the newest page grows up
    /// to it and ranges past it take a new page, each page with its looks, which read back.
    /// A page past the limit when looks turn on (a translucent page made without them) makes
    /// the arena say its ranges no longer hold; dropped, its new pages keep to the limit.
    #[test]
    fn pages_with_looks_keep_within_the_storage_binding() {
        use crate::mesher::QuadLook;
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let limit = 8 * GRAIN;
        // An empty arena's most changes too: what is sized by it follows.
        let mut empty = Arena::translucent(&device, 24, GRAIN);
        empty.look_limit = limit;
        assert!(
            !empty.set_looks(&device, true),
            "an empty arena's limit changed"
        );
        assert!(empty.set_looks(&device, true), "the same limit");
        assert!(!empty.set_looks(&device, false), "back to its own");
        let mut arena = Arena::translucent(&device, 24, GRAIN);
        arena.look_limit = limit;
        // Made without looks, past the limit.
        let (page, _) = alloc(&mut arena, &device, &queue, 12 * GRAIN).unwrap();
        assert!(arena.looks(page).is_none() && arena.used(page) == 12 * GRAIN);
        assert!(!arena.set_looks(&device, true), "a page past the limit");
        assert_eq!(arena.page_vertices(), limit);
        drop(arena.clear());
        let mut uploads = super::super::upload::Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut ranges = Vec::new();
        for i in 0..12u32 {
            let (page, start) = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
            let looks = vec![QuadLook([0x0400_0000 | i, i]); GRAIN as usize];
            arena.write_looks(&mut encoder, &mut uploads, page, start, GRAIN, &looks);
            ranges.push((page, start, looks[0]));
        }
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        let pages: Vec<u32> = (0..arena.pages.len() as u32).collect();
        assert_eq!(pages, [0, 1], "the ranges past the limit took a new page");
        for &page in &pages {
            let p = arena.pages[page as usize].as_ref().unwrap();
            assert!(p.capacity <= limit, "page {page}: {} slots", p.capacity);
            let looks = arena.looks(page).expect("every page has its looks");
            assert_eq!(looks.size(), p.capacity * LOOK_BYTES);
        }
        for (page, start, look) in ranges {
            let buffer = arena.looks(page).unwrap();
            let range = start * LOOK_BYTES..(start + GRAIN) * LOOK_BYTES;
            let (tx, rx) = std::sync::mpsc::channel();
            wgpu::util::DownloadBuffer::read_buffer(&device, &queue, &buffer.slice(range), {
                move |r| tx.send(r.unwrap().to_vec()).unwrap()
            });
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let held: Vec<QuadLook> = bytemuck::pod_collect_to_vec(&rx.recv().unwrap());
            assert!(held.iter().all(|&l| l == look), "page {page} at {start}");
        }
        // Without looks again, pages are as large as before.
        assert!(!arena.set_looks(&device, false));
        assert_eq!(arena.page_vertices(), arena.plain_limit);
    }

    /// A new page whose looks don't fit at the capacity it prefers is made just large enough
    /// for the section, looks and all, as when its buffer doesn't fit.
    #[test]
    fn a_new_page_without_memory_for_its_looks_is_made_just_large_enough() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 24, 64 * GRAIN, false);
        arena.set_looks(&device, true);
        arena.look_memory = Some(GRAIN);
        let (page, _) = alloc(&mut arena, &device, &queue, GRAIN).expect("a page of the section");
        let p = arena.pages[page as usize].as_ref().unwrap();
        assert_eq!(p.capacity, GRAIN);
        assert_eq!(arena.looks(page).unwrap().size(), GRAIN * LOOK_BYTES);
        // With room for both, the page takes the capacity it prefers.
        let mut roomy = Arena::new(&device, 24, 64 * GRAIN, false);
        roomy.set_looks(&device, true);
        let (page, _) = alloc(&mut roomy, &device, &queue, GRAIN).unwrap();
        assert_eq!(
            roomy.pages[page as usize].as_ref().unwrap().capacity,
            64 * GRAIN
        );
    }

    #[test]
    fn write_sources_stores_one_source_a_quad() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 24, 4 * GRAIN, false);
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut uploads = super::super::upload::Uploads::new(&device);
        let (page, start) = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
        let sources: Vec<_> = (0..(GRAIN / 4) as u32)
            .map(|i| crate::mesher::TerrainSource::new(200 + i, [4, 5, 6], 7, true))
            .collect();
        arena.write_sources(
            &device,
            &mut encoder,
            &mut uploads,
            page,
            start,
            GRAIN,
            &sources,
        );
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        wgpu::util::DownloadBuffer::read_buffer(
            &device,
            &queue,
            &arena
                .sources(page)
                .unwrap()
                .slice(start * 2..(start + GRAIN) * 2),
            move |r| tx.send(r.unwrap().to_vec()).unwrap(),
        );
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let read: Vec<crate::mesher::TerrainSource> =
            bytemuck::pod_collect_to_vec(&rx.recv().unwrap());
        assert_eq!(read, sources);
    }

    /// A page that grows keeps every range's sources, one record a quad (#19605): a quarter of
    /// them came along, and the rest of the page's faces lost their block (`mc_Entity` -1).
    #[test]
    fn a_grown_page_keeps_every_quads_sources() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 24, 4 * GRAIN, false);
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut uploads = super::super::upload::Uploads::new(&device);
        // Four ranges fill the first page; a fifth grows it.
        let mut written = Vec::new();
        for n in 0..5u32 {
            let (page, start) = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
            let sources: Vec<_> = (0..(GRAIN / 4) as u32)
                .map(|i| crate::mesher::TerrainSource::new(1000 * (n + 1) + i, [1, 2, 3], 4, false))
                .collect();
            arena.write_sources(
                &device,
                &mut encoder,
                &mut uploads,
                page,
                start,
                GRAIN,
                &sources,
            );
            written.push((page, start, sources));
        }
        assert!(
            written.iter().all(|w| w.0 == written[0].0),
            "one page, grown"
        );
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        for (n, (page, start, sources)) in written.iter().enumerate() {
            let buffer = arena.sources(*page).unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            wgpu::util::DownloadBuffer::read_buffer(
                &device,
                &queue,
                &buffer.slice(start * 2..(start + GRAIN) * 2),
                move |r| tx.send(r.unwrap().to_vec()).unwrap(),
            );
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let read: Vec<crate::mesher::TerrainSource> =
                bytemuck::pod_collect_to_vec(&rx.recv().unwrap());
            assert_eq!(&read, sources, "range {n} at {start}");
        }
    }

    #[test]
    fn no_pack_packed_sections_keep_sources_disabled() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut arena = Arena::new(&device, 24, 4 * GRAIN, false);
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut uploads = super::super::upload::Uploads::new(&device);
        let (page, start) = arena.alloc(&device, &mut encoder, GRAIN).unwrap();
        arena.write_sources(&device, &mut encoder, &mut uploads, page, start, 4, &[]);
        assert!(arena.sources(page).is_none());
    }
}
