//! The installed mods, who is subscribed to what, and the crash marks around a call.
use crate::*;

// no wire: installed hook trait objects and shared dispatch ownership are process-local.
/// One native mod, with its bundle's `[mod] id` and hook implementation.
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct ModEntry {
    pub(crate) id: &'static str,
    pub(crate) hooks: Box<dyn Hooks>,
    /// Whether the game loaded it as a wasm module: what its registrations are checked against,
    /// whatever the module says of itself.
    pub(crate) wasm: bool,
}

impl ModEntry {
    /// Bind a hook implementation to its nonempty bundle id.
    pub fn new(id: &'static str, hooks: Box<dyn Hooks>) -> Self {
        assert!(!id.is_empty(), "native mod id must not be empty");
        Self {
            id,
            hooks,
            wasm: false,
        }
    }

    /// Bind a loaded wasm module's hook proxy to its bundle id.
    // hidden: the wasm runtime's side, not part of the mod surface
    #[doc(hidden)]
    pub fn wasm(id: &'static str, hooks: Box<dyn Hooks>) -> Self {
        Self {
            wasm: true,
            ..Self::new(id, hooks)
        }
    }

    /// Marks the thread as inside this mod's `hook` until the guard drops, so a panic in it
    /// names both. A trait injection's generated dispatch calls it.
    // hidden: a game-side helper, not part of the mod surface
    #[doc(hidden)]
    pub fn enter(&self, hook: &'static str) -> crate::content::crash::ModGuard {
        mark_mod(self.id, hook)
    }

    /// The first client-side hook this mod subscribes to, by name: the game refuses a
    /// `side = "server"` mod that has one.
    pub(crate) fn client_hook(&self) -> Option<&'static str> {
        client_hook_name(self.hooks.subscribed())
    }
}

/// The first client-side hook among `subscribed` that the game asks, by name, in catalog order.
pub(crate) fn client_hook_name(subscribed: &[Option<HookId>]) -> Option<&'static str> {
    generated::CLIENT_HOOKS
        .iter()
        .find(|(id, _)| crate::parts::heard(subscribed).any(|s| s as usize == *id as usize))
        .map(|(_, name)| *name)
}

// no wire: installed hook trait objects and shared dispatch ownership are process-local.
/// The ordered list of named mods shared by the client and server.
pub type Mods = Arc<[ModEntry]>;

pub(crate) struct Installed {
    pub(crate) mods: Mods,
    pub(crate) subscribers: horizon_mod_runtime::subscribers::Subscribers,
    pub(crate) disabled: Box<[std::sync::atomic::AtomicBool]>,
    /// Built on first use, after the loader has published the package namespaces.
    pub(crate) attachment_owners: OnceLock<std::collections::HashMap<String, usize>>,
    /// The poison sets of the hooks whose dispatch isolates every listener
    /// (arismoko/horizon#2414 ruling): a listener that unwound is skipped by that one hook
    /// for the rest of the session. One set per hook, filled only on a panic;
    /// `poison_free` answers through one atomic load, so a dispatch with no
    /// poison pays nothing.
    poisons: std::sync::Mutex<Option<Box<[Option<std::collections::HashSet<&'static str>>]>>>,
    poison_free: std::sync::atomic::AtomicBool,
}

impl Installed {
    pub(crate) fn new(mods: Mods) -> Self {
        // Each hook's subscribers are ordered once here: by the priority their `#[listener]`
        // gives, then in dependency order.
        let subscriptions = mods.iter().enumerate().flat_map(|(index, entry)| {
            let listeners = entry.hooks.listeners();
            crate::parts::heard(entry.hooks.subscribed()).map(move |hook| {
                let listener = listeners
                    .iter()
                    .find(|listener| listener.hook.is_some_and(|id| id as usize == hook as usize));
                horizon_mod_runtime::subscribers::Subscription {
                    index,
                    hook: hook as usize,
                    priority: listener.map_or(0, |listener| listener.priority),
                    receives_cancelled: listener.is_some_and(|listener| listener.receive_cancelled),
                }
            })
        });
        let subscribers = horizon_mod_runtime::subscribers::Subscribers::new(
            generated::HOOK_COUNT,
            mods.len(),
            subscriptions,
        );
        let disabled = mods
            .iter()
            .map(|_| std::sync::atomic::AtomicBool::new(false))
            .collect();
        Self {
            mods,
            subscribers,
            disabled,
            attachment_owners: OnceLock::new(),
            poisons: std::sync::Mutex::new(None),
            poison_free: std::sync::atomic::AtomicBool::new(true),
        }
    }
}

pub(crate) static MODS: OnceLock<Installed> = OnceLock::new();

#[cfg(any(test, feature = "testing"))]
thread_local! {
    pub(crate) static TEST_MODS: std::cell::Cell<Option<&'static Installed>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn installed() -> Option<&'static Installed> {
    #[cfg(any(test, feature = "testing"))]
    if let Some(installed) = TEST_MODS.get() {
        return Some(installed);
    }
    MODS.get()
}

/// Per-hook "some installed mod subscribes, or a mixin patched it" bits for the production
/// `listened` fast path: set by `note_patched` at startup and by `install`, which the OnceLock
/// admits exactly once per process, both before any tick runs. One relaxed load answers `listened` with no OnceLock read and no pointer chase
/// through `Installed` into the subscriber starts. Tests keep the table lookup below: their
/// thread-local installs can replace the list, which shared bits could not follow.
#[cfg(not(any(test, feature = "testing")))]
static LISTENED_BITS: [std::sync::atomic::AtomicBool; generated::HOOK_COUNT] =
    [const { std::sync::atomic::AtomicBool::new(false) }; generated::HOOK_COUNT];

/// Install the process-wide ordered list of mods.
pub(crate) fn install(mods: Mods) -> &'static Installed {
    let installed = Installed::new(mods);
    #[cfg(any(test, feature = "testing"))]
    {
        // Tests can replace the list; mods() keeps its static slice lifetime.
        let installed = Box::leak(Box::new(installed));
        TEST_MODS.set(Some(installed));
        installed
    }
    #[cfg(not(any(test, feature = "testing")))]
    {
        assert!(MODS.set(installed).is_ok(), "trait mods are installed once");
        let installed = MODS.get().unwrap();
        for hook in 0..generated::HOOK_COUNT {
            // Only ever set: `note_patched` may have opened a patched hook's bit already.
            if installed.subscribers.contains_any(hook) {
                LISTENED_BITS[hook].store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        installed
    }
}

/// Mark `id`'s listener of `hook` poisoned for the session (arismoko/horizon#2414 ruling):
/// it is skipped by that one hook alone — its other hooks and Parts are
/// untouched, unlike a whole-mod disable. Called only from a listener's
/// `catch_unwind` handler, so an installation is always in place.
pub(crate) fn poison(hook: generated::HookId, id: &'static str) {
    let installed = installed().expect("a poison lands inside a dispatch");
    let mut poisons = installed.poisons.lock().unwrap();
    let sets =
        poisons.get_or_insert_with(|| std::vec![None; generated::HOOK_COUNT].into_boxed_slice());
    sets[hook as usize]
        .get_or_insert_with(std::collections::HashSet::new)
        .insert(id);
    installed
        .poison_free
        .store(false, std::sync::atomic::Ordering::Release);
}

/// Whether `id`'s listener of `hook` is poisoned for the session.
pub(crate) fn poisoned(hook: generated::HookId, id: &str) -> bool {
    // One atomic load on the usual path: the sets only fill on a panic.
    installed().is_some_and(|installed| {
        !installed
            .poison_free
            .load(std::sync::atomic::Ordering::Acquire)
            && installed
                .poisons
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|poisons| poisons[hook as usize].as_ref())
                .is_some_and(|poisoned| poisoned.contains(id))
    })
}

/// The process-wide list in dispatch order, or an empty list before installation.
pub(crate) fn mods() -> &'static [ModEntry] {
    installed().map_or(&[], |installed| &installed.mods)
}

/// The hooks whose native function a native mixin patched, by `HookId`: only ever set, never
/// cleared, so a later or partial report adds to the table instead of replacing it.
static PATCHED: OnceLock<Box<[std::sync::atomic::AtomicBool]>> = OnceLock::new();

thread_local! {
    #[cfg(any(test, feature = "testing"))]
    static TEST_PATCHED: std::cell::Cell<Option<&'static [std::sync::atomic::AtomicBool]>> = const { std::cell::Cell::new(None) };
}

/// Which of `hooks` (native function paths, in `HookId` order) a patched copy of `targets` names,
/// matched on the impl type and function: a mixin row may leave out the hook's area module.
fn patched_hooks<'a>(hooks: &[&str], targets: impl Iterator<Item = &'a str>) -> Box<[bool]> {
    fn tail(path: &str) -> String {
        let path = path.replace(' ', "");
        let mut parts = path.rsplitn(3, "::");
        let name = parts.next().unwrap_or_default();
        let ty = parts.next().unwrap_or_default();
        // `Game<'_>` and `Game` are one type; a `<Type as Trait>` segment keeps its trait apart.
        let ty = if ty.starts_with('<') {
            ty
        } else {
            ty.split('<').next().unwrap_or_default()
        };
        format!("{ty}::{name}")
    }
    let targets: std::collections::HashSet<String> = targets.map(tail).collect();
    hooks
        .iter()
        .map(|hook| targets.contains(&tail(hook)))
        .collect()
}

/// Record the native functions mixins patched, so a hook a mixin injects into counts as listened.
/// Each call adds to what earlier calls recorded.
pub(crate) fn note_patched<'a>(targets: impl Iterator<Item = &'a str>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let fresh = || {
        (0..generated::HOOK_COUNT)
            .map(|_| AtomicBool::new(false))
            .collect()
    };
    #[cfg(any(test, feature = "testing"))]
    let flags = TEST_PATCHED.get().unwrap_or_else(|| {
        let flags: &'static [AtomicBool] = Box::leak(fresh());
        TEST_PATCHED.set(Some(flags));
        flags
    });
    #[cfg(not(any(test, feature = "testing")))]
    let flags = PATCHED.get_or_init(fresh);
    for (hook, hit) in patched_hooks(&generated::HOOK_TARGETS, targets)
        .iter()
        .enumerate()
    {
        if *hit {
            flags[hook].store(true, Ordering::Relaxed);
            #[cfg(not(any(test, feature = "testing")))]
            LISTENED_BITS[hook].store(true, Ordering::Relaxed);
        }
    }
}

/// Whether a mixin patched `hook`'s native function. It keeps the hook's gates open even when
/// the mod that brought the mixin is switched off: the patched copy is installed either way.
pub(crate) fn patched(hook: generated::HookId) -> bool {
    #[cfg(any(test, feature = "testing"))]
    if let Some(flags) = TEST_PATCHED.get() {
        return flags[hook as usize].load(std::sync::atomic::Ordering::Relaxed);
    }
    PATCHED
        .get()
        .is_some_and(|flags| flags[hook as usize].load(std::sync::atomic::Ordering::Relaxed))
}

#[inline]
pub(crate) fn listened(hook: generated::HookId) -> bool {
    #[cfg(not(any(test, feature = "testing")))]
    return LISTENED_BITS[hook as usize].load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(any(test, feature = "testing"))]
    {
        patched(hook)
            || installed()
                .is_some_and(|installed| installed.subscribers.contains_any(hook as usize))
    }
}

pub(crate) fn listening_mods(hook: generated::HookId) -> Vec<&'static str> {
    installed().map_or_else(Vec::new, |installed| {
        installed
            .subscribers
            .indices(hook as usize)
            .map(|index| installed.mods[index].id)
            .collect()
    })
}

pub(crate) fn enabled_listened(hook: generated::HookId) -> bool {
    patched(hook)
        || installed().is_some_and(|installed| {
            installed
                .subscribers
                .indices(hook as usize)
                .any(|index| !installed.disabled[index].load(std::sync::atomic::Ordering::Relaxed))
        })
}

/// Whether the installed mod `id` is switched on.
pub(crate) fn mod_enabled(id: &str) -> bool {
    installed().is_none_or(|installed| {
        (installed.mods.iter().zip(&*installed.disabled))
            .filter(|(entry, _)| entry.id == id)
            .all(|(_, disabled)| !disabled.load(std::sync::atomic::Ordering::Relaxed))
    })
}

/// Switch an installed trait mod's subsequent dispatches on or off.
pub(crate) fn set_mod_enabled(id: &str, on: bool) -> bool {
    let Some(installed) = installed() else {
        return false;
    };
    let mut found = false;
    for (entry, disabled) in installed.mods.iter().zip(&*installed.disabled) {
        if entry.id == id {
            if disabled.swap(!on, std::sync::atomic::Ordering::Release) == on {
                MODS_SWITCHED.fetch_add(1, std::sync::atomic::Ordering::Release);
                if !on {
                    horizon_mod_runtime::water_tickets::remove_owner(id);
                }
            }
            found = true;
        }
    }
    found
}

/// How many times a mod was switched on or off: what a kept capability compares to tell that a
/// provider may have come or gone (`BlockCapabilityCache`).
static MODS_SWITCHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The count of mod switches so far.
pub(crate) fn mods_switched() -> u64 {
    MODS_SWITCHED.load(std::sync::atomic::Ordering::Acquire)
}

/// Notify capability caches that a provider registration was disabled.
pub(crate) fn bump_mods_switched() {
    MODS_SWITCHED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Whether an installed mod subscribes to an injected hook.
// hidden: a game-side helper, not part of the mod surface
#[doc(hidden)]
pub fn subscribed_by(index: usize, hook: Option<generated::HookId>) -> bool {
    hook.is_some_and(|hook| {
        installed().is_some_and(|installed| {
            index < installed.mods.len()
                && !installed.disabled[index].load(std::sync::atomic::Ordering::Relaxed)
                && installed.subscribers.contains(hook as usize, index)
        })
    })
}

pub(crate) fn mod_index_on(index: usize) -> bool {
    installed().is_none_or(|installed| {
        installed
            .disabled
            .get(index)
            .is_none_or(|disabled| !disabled.load(std::sync::atomic::Ordering::Relaxed))
    })
}

/// `mods` in order, each marked as running `hook` until the next one is (or the loop ends), so a
/// panic in it names the mod. The generated dispatch loops over it.
pub fn entered_registration<'a>(
    mods: &'a [ModEntry],
    hook: &'static str,
) -> impl Iterator<Item = &'a dyn Hooks> + 'a {
    Entered {
        mods: mods.iter(),
        hook,
        guard: None,
        scope: None,
    }
}

pub(crate) fn entered(
    hook_id: generated::HookId,
    hook: &'static str,
) -> impl Iterator<Item = &'static dyn Hooks> {
    entered_subscribers(hook_id, hook).map(|entry| &*entry.hooks)
}

/// [`entered`] with each mod's own `[mod] id`, for a hook that names the mod that answered.
pub(crate) fn entered_with_id(
    hook_id: generated::HookId,
    hook: &'static str,
) -> impl Iterator<Item = (&'static str, &'static dyn Hooks)> {
    entered_subscribers(hook_id, hook).map(|entry| (entry.id, &*entry.hooks))
}

/// [`entered_with_id`] for the one mod whose `[mod] id` is `owner`: the hook is not called on any
/// other mod, so they are never handed what the event carries. For a hook that names the mod it
/// asks (`owner = "<argument>"` with `answered_by = "mod"`).
pub(crate) fn entered_owned_with_id<'a>(
    hook_id: generated::HookId,
    hook: &'static str,
    owner: &'a str,
) -> impl Iterator<Item = (&'static str, &'static dyn Hooks)> + 'a {
    let mut crash_guard = crate::dispatch_scope::ModGuard::empty();
    let scope = crate::dispatch_scope::snapshot();
    listening(hook_id)
        .filter(move |(_, entry)| entry.id == owner)
        .map(move |(_, entry)| {
            scope.replace(
                &mut crash_guard,
                crate::content::crash::ModCall {
                    id: entry.id,
                    hook,
                    part: None,
                },
            );
            (entry.id, &*entry.hooks)
        })
}

/// A hook's enabled subscribers in dispatch order (descending priority, then dependency order),
/// each marked as running `hook` until the next one is (or the loop ends), so a panic in it
/// names the mod.
pub(crate) fn entered_subscribers(
    hook_id: generated::HookId,
    hook: &'static str,
) -> impl Iterator<Item = &'static ModEntry> {
    let mut crash_guard = crate::dispatch_scope::ModGuard::empty();
    let scope = crate::dispatch_scope::snapshot();
    listening(hook_id).map(move |(_, entry)| {
        scope.replace(
            &mut crash_guard,
            crate::content::crash::ModCall {
                id: entry.id,
                hook,
                part: None,
            },
        );
        entry
    })
}

pub(crate) fn mark_mod(id: &'static str, hook: &'static str) -> crate::content::crash::ModGuard {
    crate::content::crash::enter_native_mod(crate::content::crash::ModCall {
        id,
        hook,
        part: None,
    })
}

/// The parts in `parts`, each marked as running `hook` as `entered` marks a mod, with its
/// type, so a panic in it names the mod, the hook and the part.
pub(crate) fn entered_parts<'a, P: ?Sized>(
    parts: &'a [Attached<P>],
    hook: &'static str,
) -> impl Iterator<Item = &'a P> {
    let mut guard = crate::dispatch_scope::ModGuard::empty();
    let scope = crate::dispatch_scope::snapshot();
    parts
        .iter()
        .filter(|attached| mod_index_on(attached.mod_index))
        .map(move |attached| {
            // The last part's mark goes first, as in `Entered`.
            scope.replace(
                &mut guard,
                crate::content::crash::ModCall {
                    id: attached.mod_id,
                    hook,
                    part: Some(attached.type_name),
                },
            );
            &*attached.part
        })
}

/// Asks one Part of an `undo_declined` hook in a transaction of its own, which stands only when
/// the Part took the moment. True when it did.
pub(crate) fn taken_alone(
    host: &mut dyn ServerHost,
    ask: impl FnOnce(&mut dyn ServerHost) -> Flow,
) -> bool {
    run_transaction(host, |host, _| match ask(host) {
        Flow::Cancel => Ok(()),
        Flow::Continue => Err(()),
    })
    .is_ok()
}

pub(crate) struct Entered<'a> {
    pub(crate) mods: std::slice::Iter<'a, ModEntry>,
    pub(crate) hook: &'static str,
    pub(crate) guard: Option<crate::content::crash::ModGuard>,
    scope: Option<crate::dispatch_scope::Scope>,
}

impl<'a> Iterator for Entered<'a> {
    type Item = &'a dyn Hooks;

    fn next(&mut self) -> Option<Self::Item> {
        // The last mod's mark goes first, so the next one's puts back what was there before.
        drop(self.guard.take());
        let entry = self.mods.next()?;
        self.guard = Some(
            self.scope
                .get_or_insert_with(crate::dispatch_scope::snapshot)
                .enter(crate::content::crash::ModCall {
                    id: entry.id,
                    hook: self.hook,
                    part: None,
                }),
        );
        Some(&*entry.hooks)
    }
}

/// Whether a mod claims a cancellable hook.
///
/// A mod still told once an earlier one cancelled marks its method `#[listener(receive_cancelled)]`
/// and reads the event's `cancelled` field, which it may set back to `false`:
///
/// ```
/// use mod_api::{ClientHost, Flow, Hooks, RenderGuiPreEvent};
/// #[derive(Default)]
/// struct Gui;
/// #[mod_api::horizon_mod]
/// impl Hooks for Gui {
///     #[listener(priority = -10, receive_cancelled)]
///     fn render_gui_pre(&self, _: &dyn ClientHost, event: &mut RenderGuiPreEvent) -> Flow {
///         event.cancelled = false;
///         Flow::Continue
///     }
/// }
/// ```
///
/// A hook no mod can cancel has no cancel to receive, so the option doesn't compile there:
///
/// ```compile_fail
/// use mod_api::{ClientHost, ClientTickPreEvent, Hooks};
/// #[derive(Default)]
/// struct Ticker;
/// #[mod_api::horizon_mod]
/// impl Hooks for Ticker {
///     #[listener(receive_cancelled)]
///     fn client_tick_pre(&self, _: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {}
/// }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum Flow {
    /// Go on to the next listener and then the game's own behaviour.
    Continue,
    /// Stop here; the game's own behaviour does not run.
    Cancel,
}

/// Whether a subscriber of a cancel hook is still told once the event is cancelled: the generated
/// dispatch of an event the game hands over cancelled returns early without one.
pub(crate) fn receives_cancelled(hook: generated::HookId) -> bool {
    installed().is_some_and(|installed| installed.subscribers.receives_cancelled(hook as usize))
}

/// Whether `filter` (a packet type id, with `minecraft:` optional) names `id`.
fn packet_filter_names(id: &Identifier, filter: &str) -> bool {
    let (namespace, path) = match filter.split_once(':') {
        Some(("", path)) => ("minecraft", path),
        Some(parts) => parts,
        None => ("minecraft", filter),
    };
    id.namespace() == namespace && id.path() == path
}

/// Both the encode decision and dispatch consult the enabled mods' selections.
fn client_packet_listeners(id: &Identifier) -> impl Iterator<Item = &'static ModEntry> {
    listening(generated::HookId::ClientPacketBody).filter_map(move |(_, entry)| {
        entry
            .hooks
            .client_packet_body_packets()
            .is_none_or(|paths| paths.iter().any(|filter| packet_filter_names(id, filter)))
            .then_some(entry)
    })
}

pub(crate) fn client_packet_body_listened(id: &Identifier) -> bool {
    patched(generated::HookId::ClientPacketBody) || client_packet_listeners(id).next().is_some()
}

pub(crate) fn entered_client_packet_body(
    packet: &ClientPacket,
) -> impl Iterator<Item = &'static dyn Hooks> {
    let mut scope = ListenerScope::new();
    client_packet_listeners(&packet.id).map(move |entry| scope.enter(entry, "client_packet_body"))
}

/// Selections paired with the mod id for diagnostics at startup.
pub(crate) fn client_packet_body_selections() -> Vec<(&'static str, &'static str)> {
    let mut selections = Vec::new();
    if let Some(installed) = installed() {
        for index in installed
            .subscribers
            .indices(generated::HookId::ClientPacketBody as usize)
        {
            let entry = &installed.mods[index];
            if let Some(paths) = entry.hooks.client_packet_body_packets() {
                selections.extend(paths.iter().map(|filter| (entry.id, filter.as_str())));
            }
        }
    }
    selections
}

/// Whether `entry`'s native `serverbound_packet_body` listener selects `packet`; a listener with
/// no packet selection hears all packets.
pub(crate) fn packet_filter_matches(entry: &ModEntry, packet: &ClientPacket) -> bool {
    entry
        .hooks
        .serverbound_packet_body_packets()
        .is_none_or(|paths| {
            paths
                .iter()
                .any(|filter| packet_filter_names(&packet.id, filter))
        })
}

/// Whether any installed `serverbound_packet_body` listener hears `packet`.
pub(crate) fn serverbound_packet_body_listened(packet: &ClientPacket) -> bool {
    patched(generated::HookId::ServerboundPacketBody)
        || installed().is_some_and(|installed| {
            installed
                .subscribers
                .indices(generated::HookId::ServerboundPacketBody as usize)
                .any(|index| packet_filter_matches(&installed.mods[index], packet))
        })
}

/// The packet selections of the installed `serverbound_packet_body` listeners: whether any
/// listener hears every packet, and the selected packet type ids of the others.
pub(crate) fn serverbound_packet_body_filters() -> (bool, Vec<&'static str>) {
    let hook = generated::HookId::ServerboundPacketBody;
    if patched(hook) {
        return (true, Vec::new());
    }
    let mut all = false;
    let mut paths = Vec::new();
    if let Some(installed) = installed() {
        for index in installed.subscribers.indices(hook as usize) {
            match installed.mods[index]
                .hooks
                .serverbound_packet_body_packets()
            {
                None => {
                    all = true;
                    break;
                }
                Some(selection) => paths.extend_from_slice(selection),
            }
        }
    }
    if all {
        paths.clear();
    }
    (all, paths)
}

/// Every packet type id the installed `serverbound_packet_body` listeners select, each with its
/// mod's id.
pub(crate) fn serverbound_packet_body_selections() -> Vec<(&'static str, &'static str)> {
    let hook = generated::HookId::ServerboundPacketBody;
    let mut selections = Vec::new();
    if let Some(installed) = installed() {
        for index in installed.subscribers.indices(hook as usize) {
            let module = &installed.mods[index];
            if let Some(packets) = module.hooks.serverbound_packet_body_packets() {
                selections.extend(packets.iter().map(|packet| (module.id, *packet)));
            }
        }
    }
    selections
}

/// A cancel hook's enabled subscribers in dispatch order, each with whether it is still told
/// once the event is cancelled. Unlike [`entered`], nothing is marked: the dispatch enters only
/// the mods it calls, through [`ListenerScope::enter`].
pub(crate) fn listening(
    hook_id: generated::HookId,
) -> impl Iterator<Item = (bool, &'static ModEntry)> {
    installed().into_iter().flat_map(move |installed| {
        installed
            .subscribers
            .subscribers(hook_id as usize)
            .filter(move |subscriber| {
                !installed.disabled[subscriber.index].load(std::sync::atomic::Ordering::Relaxed)
            })
            .map(move |subscriber| {
                (
                    subscriber.receives_cancelled,
                    &installed.mods[subscriber.index],
                )
            })
    })
}

/// Marks the thread as inside `entry`'s `hook` until the guard drops, and hands back its hooks.
/// One reusable instrumentation slot for loops that filter cancellation or ownership.
pub(crate) struct ListenerScope {
    scope: crate::dispatch_scope::Scope,
    guard: crate::dispatch_scope::ModGuard,
}
impl ListenerScope {
    pub(crate) fn new() -> Self {
        Self {
            scope: crate::dispatch_scope::snapshot(),
            guard: crate::dispatch_scope::ModGuard::empty(),
        }
    }
    #[inline]
    pub(crate) fn enter(
        &mut self,
        entry: &'static ModEntry,
        hook: &'static str,
    ) -> &'static dyn Hooks {
        self.scope.replace(
            &mut self.guard,
            crate::content::crash::ModCall {
                id: entry.id,
                hook,
                part: None,
            },
        );
        &*entry.hooks
    }
}

#[test]
fn attachment_changes_follow_the_enabled_package_owning_an_extra_namespace() {
    use crate::testing::FakeHost;
    use std::sync::Mutex;

    struct Watch(&'static str, Arc<Mutex<Vec<(&'static str, String)>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Watch {
        fn attachment_changed(&self, _: HostSide<'_>, event: &mut AttachmentChangedEvent<'_>) {
            self.1
                .lock()
                .unwrap()
                .push((self.0, event.namespace.to_owned()));
        }
    }
    let package = PackageInfo::new(
        "machines".into(),
        "1".into(),
        PackageKind::Code,
        Side::Both,
        vec!["machines".into(), "motors".into()],
        vec![],
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mods = ["other", "machines"].map(|id| ModEntry::new(id, Box::new(Watch(id, seen.clone()))));
    world::phase::with_test_package_inventory(vec![package], || {
        testing::with_dispatch(Vec::from(mods).into(), || {
            let notify = |namespace| {
                if let Some(owner) = __private::attachment_listener(namespace) {
                    dispatch_attachment_changed(
                        HostSide::Client(&mut FakeHost::new()),
                        Holder::Level,
                        namespace,
                        "speed",
                        owner,
                    );
                }
            };
            notify("absent");
            notify("motors");
            assert!(__private::set_mod_enabled("machines", false));
            notify("motors");
            notify("other");
        });
    });
    assert_eq!(
        *seen.lock().unwrap(),
        [
            ("machines", "motors".to_owned()),
            ("other", "other".to_owned())
        ]
    );
}

#[cfg(test)]
mod patched_tests {
    #[test]
    fn a_mixin_on_a_hook_function_marks_only_that_hook() {
        let hooks = [
            "horizon_client::game::native_hooks::base::Game<'_>::native_player_chat",
            "horizon_client::game::native_hooks::shared::Game<'_>::native_living_incoming_damage",
            "horizon_client::game::native_hooks::level::GameLevel<'_>::native_player_chat",
        ];
        let rows = ["horizon_client::game::native_hooks::Game < '_ >::native_player_chat"];
        assert_eq!(
            *super::patched_hooks(&hooks, rows.into_iter()),
            [true, false, false]
        );
        let rows = ["game::Game::native_player_chat"];
        assert_eq!(
            *super::patched_hooks(&hooks, rows.into_iter()),
            [true, false, false]
        );
    }

    #[test]
    fn a_patched_hook_is_listened_with_no_subscriber_and_others_are_not() {
        use crate::generated::{HOOK_TARGETS, HookId};
        let target = |hook: HookId| HOOK_TARGETS[hook as usize];
        // No trait mod is installed on this test thread.
        assert!(!super::listened(HookId::ClientChat));
        assert!(!crate::__private::has_part_hook(HookId::CraftingRemainder));
        super::note_patched([target(HookId::ClientChat)].into_iter());
        // A later report adds to the first instead of replacing it.
        super::note_patched([target(HookId::CraftingRemainder)].into_iter());
        assert!(super::listened(HookId::ClientChat));
        assert!(super::enabled_listened(HookId::ClientChat));
        assert!(crate::__private::has_part_hook(HookId::CraftingRemainder));
        assert!(crate::__private::has_scoped_hook(HookId::CraftingRemainder));
        // The per-key gates answer true too, so a caller that re-checks the
        // key (item, menu, block entity, block) still calls the patched
        // native function with no part attached.
        assert!(crate::__private::item_listens(
            HookId::CraftingRemainder,
            "minecraft:stone"
        ));
        assert!(!crate::__private::item_listens(
            HookId::ClientChatReceived,
            "minecraft:stone"
        ));
        assert!(!super::listened(HookId::ClientChatReceived));
        assert!(!crate::__private::has_part_hook(HookId::ClientChatReceived));
    }

    #[test]
    fn every_per_key_gate_opens_for_a_patched_hook_only() {
        use crate::__private as gate;
        use crate::generated::{HOOK_TARGETS, HookId};
        let key = crate::BlockKey(0);
        let gates = |hook: HookId| {
            [
                ("item", gate::item_listens(hook, "minecraft:stone")),
                ("menu", gate::menu_listens(hook, "minecraft:furnace")),
                (
                    "block entity",
                    gate::block_entity_listens(hook, "minecraft:furnace"),
                ),
                ("block key", gate::block_key_listens(hook, key)),
                (
                    "worldgen block key",
                    gate::worldgen_block_key_listens(hook, key),
                ),
                (
                    "entity part",
                    gate::entity_part_hooked(hook, "test", "minecraft:pig"),
                ),
                (
                    "block entity part",
                    gate::block_entity_part_hooked(hook, "test", "minecraft:furnace"),
                ),
            ]
        };
        let patched = HookId::CraftingRemainder;
        for (name, open) in gates(patched) {
            assert!(!open, "{name} gate before the patch");
        }
        super::note_patched([HOOK_TARGETS[patched as usize]].into_iter());
        for (name, open) in gates(patched) {
            assert!(open, "{name} gate of the patched hook");
        }
        for (name, open) in gates(HookId::ClientChatReceived) {
            assert!(!open, "{name} gate of an unpatched hook");
        }
    }

    #[test]
    fn a_patched_scene_tick_makes_a_block_entity_type_tick_with_no_part() {
        use crate::generated::{HOOK_TARGETS, HookId};
        crate::parts::install_input(Default::default());
        crate::content::registry_keys::resolve_block_entity_types(["minecraft:furnace"], |_| {
            Some(())
        })
        .unwrap();
        let ticker = || crate::__private::scene_block_entity_ticker("minecraft:furnace");
        let known = crate::content::registry_keys::block_entity_type_key("minecraft:furnace");
        assert!(known.is_some());
        assert!(ticker().is_none());
        super::note_patched([HOOK_TARGETS[HookId::BlockEntitySceneTick as usize]].into_iter());
        assert_eq!(ticker(), known);
    }
}
