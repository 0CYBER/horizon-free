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
