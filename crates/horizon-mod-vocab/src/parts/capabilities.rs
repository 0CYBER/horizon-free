use super::*;
pub(crate) type Capabilities<P> = HashMap<&'static str, HashMap<Box<str>, Vec<CapabilityPart<P>>>>;

/// A capability provider a mod registered: a [`BlockProviderOf`], [`ItemProviderOf`] or
/// [`EntityProviderOf`].
#[derive(Clone)]
pub(crate) struct CapabilityPart<P> {
    pub(crate) mod_id: &'static str,
    pub(crate) mod_index: usize,
    /// The handler type it gives, for refusing a capability name answered with two.
    pub(crate) type_name: Arc<str>,
    /// Asked ahead of the game's own provider.
    pub(crate) before_game: bool,
    /// Its place among every mod's registrations, which orders a block's providers and those of
    /// the block entity type standing there as one list.
    pub(crate) order: usize,
    /// Set if this provider registration panicked during a lookup; skipped thereafter.
    pub(crate) disabled: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) discovery: Option<Arc<dyn crate::BlockCapabilityDiscovery>>,
    pub(crate) provider: P,
}

/// A capability provider whose handler type is a mod's own (a key a library's `[api]` crate
/// publishes), erased: only mods linked with that crate know its handler type.
// hidden: the registrar's erased provider, not part of the mod surface
// exhaustive: its fields are private, so mods cannot build or destructure it
// no wire: transfers the handler name and a retained provider resource id, reporting unsupported handlers rather than serializing the native Any object.
#[doc(hidden)]
#[derive(Clone)]
pub struct OwnProvider {
    /// The `Arc` of the provider trait object, which a lookup of that handler type downcasts:
    /// a wasm mod's, in the game or another group, is the game's proxy, which no lookup takes.
    pub(crate) provider: Arc<dyn Any + Send + Sync>,
    pub(crate) handler: Arc<str>,
}

impl OwnProvider {
    /// What a mod whose SDK has no such handler type gets: no lookup takes it.
    #[cold]
    fn unknown(handler: &str) -> Self {
        Self {
            provider: crate::wire::Unsupported::shared(),
            handler: handler.into(),
        }
    }
}

/// The registrar's table, as the game reads it.
pub(crate) struct InstalledProviders {
    _identity: u8,
}

// A nonzero-sized static has a unique address even alongside custom unit tables.
#[allow(non_upper_case_globals)]
pub(crate) static InstalledProviders: InstalledProviders = InstalledProviders { _identity: 0 };

#[derive(PartialEq)]
struct Discovery {
    level: Option<crate::LevelRef>,
    pos: [i32; 3],
    side: Option<crate::Direction>,
    // Each registration belongs to exactly one capability.
    registration: *const std::sync::atomic::AtomicBool,
}

thread_local! {
    static ACTIVE: RefCell<Vec<Discovery>> = const { RefCell::new(Vec::new()) };
}

struct DiscoveryGuard;

impl DiscoveryGuard {
    fn enter(call: Discovery) -> Option<Self> {
        ACTIVE.with_borrow_mut(|stack| {
            if stack.contains(&call) {
                return None;
            }
            stack.push(call);
            Some(Self)
        })
    }
}

impl Drop for DiscoveryGuard {
    fn drop(&mut self) {
        ACTIVE.with_borrow_mut(|stack| {
            stack.pop();
        });
    }
}

fn disable_provider(part: &CapabilityPart<BlockProviderOf>, payload: Box<dyn Any + Send>) {
    part.disabled.store(true, Ordering::Release);
    crate::runtime::bump_mods_switched();
    // A mod can panic with an object whose destructor itself panics.
    if let Err(second) = crate::content::crash::catch_in_recovery_scope(|| drop(payload)) {
        std::mem::forget(second);
    }
}

pub(crate) fn next<P: Clone>(
    table: &Capabilities<P>,
    name: &str,
    id: &str,
    index: &mut u32,
) -> Option<(P, &'static str, bool)> {
    next_provider(table.get(name)?.get(id)?, index)
}

/// The most providers one capability may have for one block or one block entity type: a
/// position's lookup keeps its place in both lists in the one `u32` cursor, 16 bits each.
pub(crate) const MAX_PROVIDERS_AT: usize = u16::MAX as usize;

/// The next enabled provider of two lists asked as one, `first` and `second` (a block entity
/// type's and a block's): those asked ahead of the game, then the others, each group in
/// registration order across both lists. `index` holds the place in each list, `first`'s in
/// its low 16 bits and `second`'s in its high ones, so each step looks at the two lists' next
/// provider and takes one, past disabled ones, as [`next_provider`] does for one list.
pub(crate) fn next_merged_ref<'a, P>(
    first: &'a [CapabilityPart<P>],
    second: &'a [CapabilityPart<P>],
    index: &mut u32,
) -> Option<&'a CapabilityPart<P>> {
    // Each list is already in this order: those ahead of the game first, by registration.
    let rank = |part: &CapabilityPart<P>| (!part.before_game, part.order);
    let (mut at_first, mut at_second) = (*index & 0xffff, *index >> 16);
    loop {
        let part = match (first.get(at_first as usize), second.get(at_second as usize)) {
            (Some(a), Some(b)) if rank(b) < rank(a) => {
                at_second += 1;
                b
            }
            (Some(a), _) => {
                at_first += 1;
                a
            }
            (None, Some(b)) => {
                at_second += 1;
                b
            }
            (None, None) => return None,
        };
        *index = at_first | at_second << 16;
        if crate::mod_index_on(part.mod_index)
            && !part.disabled.load(std::sync::atomic::Ordering::Acquire)
        {
            return Some(part);
        }
    }
}

pub(crate) fn next_merged<P: Clone>(
    first: &[CapabilityPart<P>],
    second: &[CapabilityPart<P>],
    index: &mut u32,
) -> Option<(P, &'static str, bool)> {
    next_merged_ref(first, second, index)
        .map(|part| (part.provider.clone(), part.mod_id, part.before_game))
}

/// A provider by its handler type: one case for each handler type `mod_api`'s keys name
/// (generated from them), and [`OwnProvider`] for a mod's own.
#[allow(missing_docs)]
pub(crate) mod providers_of {
    use super::*;
    // The keys' handler types and contexts, as the generated cases name them.
    #[allow(unused_imports)]
    use crate::*;
    include!(concat!(
        env!("OUT_DIR"),
        "/capability_providers_generated.rs"
    ));
}

/// Who answers a capability: a mod's provider, the game's own, or nobody.
pub(crate) enum Answer<T: ?Sized> {
    Mod(Capability<T>),
    Game,
    Nobody,
}

/// The handler `answer` names: a mod's, or `game`, the game's own when it answered.
pub(crate) fn answered<T: ?Sized>(
    answer: Answer<T>,
    game: Option<Box<T>>,
) -> Option<Capability<T>> {
    match answer {
        Answer::Mod(found) => Some(found),
        Answer::Game => game.map(|handler| Capability {
            handler,
            owner: None,
        }),
        Answer::Nobody => None,
    }
}

/// Asks the providers `next` gives (advancing a registration cursor in dispatch order: those
/// registered `before_game`, then the others), and the game's own (`game`: whether it answers) between the
/// two, in the fork's chosen order (NeoForge's javadoc doesn't state one between mods'
/// providers and the game's); the first to answer wins. `get` takes a provider of this
/// capability's handler type out of its case: a provider of a mod's own type the asker isn't
/// linked with is passed over.
pub(crate) fn ask_providers<O, P: ?Sized + 'static, T: ?Sized>(
    host: &mut dyn ServerHost,
    next: impl Fn(&mut u32) -> Option<(O, &'static str, bool)>,
    get: impl Fn(&O) -> Option<&Arc<P>>,
    call: impl Fn(&P, &mut dyn ServerHost) -> Option<Box<T>>,
    game: impl FnOnce(&mut dyn ServerHost) -> bool,
) -> Answer<T> {
    let mut game = Some(game);
    let mut index = 0;
    while let Some((provider, owner, before_game)) = next(&mut index) {
        if !before_game
            && let Some(game) = game.take()
            && game(host)
        {
            return Answer::Game;
        }
        if let Some(handler) = get(&provider).and_then(|provider| call(provider, host)) {
            return Answer::Mod(Capability {
                handler,
                owner: Some(owner),
            });
        }
    }
    match game.is_some_and(|game| game(host)) {
        true => Answer::Game,
        false => Answer::Nobody,
    }
}

// Provider handles can be asked after a reentrant fixture replacement. In a
// test retain just the selected providers, with their shared disable flags.
#[repr(transparent)]
pub(crate) struct ProviderList<P: 'static>(
    #[cfg(any(test, feature = "testing"))] Vec<CapabilityPart<P>>,
    #[cfg(not(any(test, feature = "testing")))] &'static [CapabilityPart<P>],
);

impl<P> std::ops::Deref for ProviderList<P> {
    type Target = [CapabilityPart<P>];

    fn deref(&self) -> &Self::Target {
        #[cfg(any(test, feature = "testing"))]
        return &self.0;
        #[cfg(not(any(test, feature = "testing")))]
        self.0
    }
}

#[cfg(any(test, feature = "testing"))]
pub(crate) fn provider_list<P: Clone>(parts: &[CapabilityPart<P>]) -> ProviderList<P> {
    ProviderList(parts.to_vec())
}
#[cfg(not(any(test, feature = "testing")))]
pub(crate) fn provider_list<P>(parts: &'static [CapabilityPart<P>]) -> ProviderList<P> {
    ProviderList(parts)
}

/// Borrow the installed block-entity and block provider slices when `table` is the process's
/// `InstalledProviders`. Returns `None` for custom or WASM-guest provider tables.
pub(crate) fn installed_block_providers(
    table: &'static dyn crate::CapabilityProviders,
    name: &str,
    kind: Option<crate::BlockEntityTypeKey>,
    block: Option<crate::BlockKey>,
) -> Option<(ProviderList<BlockProviderOf>, ProviderList<BlockProviderOf>)> {
    if !std::ptr::eq(
        table as *const dyn crate::CapabilityProviders as *const (),
        (&InstalledProviders as &dyn crate::CapabilityProviders)
            as *const dyn crate::CapabilityProviders as *const (),
    ) {
        return None;
    }
    let keys = &installed()?.keys;
    let kind = kind.and_then(crate::content::registry_keys::block_entity_type_name);
    let block = block.and_then(crate::content::registry_keys::block_id);
    Some((
        provider_list(providers_at(&keys.capabilities, name, kind)),
        provider_list(providers_at(&keys.block_capabilities, name, block)),
    ))
}

/// Ask borrowed block-entity and block provider slices for a capability handler, catching
/// provider panics inside the recovery scope, disabling the panicking registration, and
/// continuing to the next candidate.
pub(crate) fn ask_block_providers_ref<T: ?Sized + 'static>(
    host: &mut dyn ServerHost,
    (entity_parts, block_parts): (
        &[CapabilityPart<BlockProviderOf>],
        &[CapabilityPart<BlockProviderOf>],
    ),
    at: BlockSide,
    crossing: Option<&super::BlockCrossing<T>>,
    game: impl FnOnce(&mut dyn ServerHost) -> bool,
) -> Answer<T> {
    let mut game = Some(game);
    let mut index = 0;
    while let Some(part) = next_merged_ref(entity_parts, block_parts, &mut index) {
        if !part.before_game
            && let Some(game) = game.take()
            && game(host)
        {
            return Answer::Game;
        }
        let Some(provider) = part.provider.get::<T>(crossing) else {
            continue;
        };
        let _guard = crate::mark_mod(part.mod_id, "block_capability");
        let Some(_active) = DiscoveryGuard::enter(Discovery {
            level: Some(at.level),
            pos: at.pos,
            side: at.side,
            registration: Arc::as_ptr(&part.disabled),
        }) else {
            continue;
        };
        match crate::content::crash::catch_in_recovery_scope(|| provider.provide(host, at)) {
            Ok(Some(handler)) => {
                return Answer::Mod(Capability {
                    handler,
                    owner: Some(part.mod_id),
                });
            }
            Ok(None) => {}
            Err(payload) => disable_provider(part, payload),
        }
    }
    match game.is_some_and(|game| game(host)) {
        true => Answer::Game,
        false => Answer::Nobody,
    }
}

/// Query whether any enabled provider (mod or built-in) offers block capability `key` at
/// `(pos, side)` on read-only view `level`, without constructing a handler or loading chunks.
///
/// Providers are asked in [`LevelRef::capability`]'s exact order (`before_game`, then `builtin`,
/// then regular). Each provider runs under its owning mod's crash mark inside a recovery scope;
/// a panicking provider registration is disabled for the session and lookup continues.
pub fn has_block_capability<T: ?Sized + 'static>(
    key: &CapabilityKey<T>,
    level: &dyn crate::LevelHost,
    level_ref: Option<crate::LevelRef>,
    pos: [i32; 3],
    side: Option<crate::Direction>,
    state: crate::BlockState,
    block_id: &str,
    block_entity_kind: Option<&str>,
    block_entity_ref: Option<crate::BlockEntityRef>,
    builtin: impl FnOnce() -> bool,
) -> bool {
    let Some(installed) = installed() else {
        return builtin();
    };
    let keys = &installed.keys;
    let entity_parts = providers_at(&keys.capabilities, key.name, block_entity_kind);
    let block_parts = providers_at(&keys.block_capabilities, key.name, Some(block_id));
    if entity_parts.is_empty() && block_parts.is_empty() {
        return builtin();
    }
    let mut builtin = Some(builtin);
    let mut index = 0;
    while let Some(part) = next_merged_ref(entity_parts, block_parts, &mut index) {
        if !part.before_game
            && let Some(builtin) = builtin.take()
            && builtin()
        {
            return true;
        }
        let Some(provider) = &part.discovery else {
            continue;
        };
        if part.provider.get::<T>(key.crossing.as_ref()).is_none() {
            continue;
        }
        let _guard = crate::mark_mod(part.mod_id, "block_capability");
        let Some(_active) = DiscoveryGuard::enter(Discovery {
            level: level_ref,
            pos,
            side,
            registration: Arc::as_ptr(&part.disabled),
        }) else {
            continue;
        };
        match crate::content::crash::catch_in_recovery_scope(|| {
            provider.offers(level, pos, side, state, block_entity_ref)
        }) {
            Ok(true) => return true,
            Ok(false) => {}
            Err(payload) => disable_provider(part, payload),
        }
    }
    builtin.is_some_and(|builtin| builtin())
}

/// CapabilityProviders operations for capabilities.
// hidden: per-kind lookup implementation, exposed for generated provider bindings
#[doc(hidden)]
pub trait CapabilitiesCapabilityProviders {
    /// Resolve a mod event through the same game-owned registration table on either target.
    fn mod_hook(
        &self,
        _name: &str,
        _signature: crate::ModHookSignature,
    ) -> Result<Option<Arc<dyn crate::ModHookCall>>, crate::ModHookError> {
        Err(crate::ModHookError::Undeclared)
    }

    /// Whether any mod registered capability `name` for the things `by` names. This presence
    /// check includes disabled mods; enumeration skips their providers.
    fn provided(&self, by: ProvidedBy, name: &str) -> bool;
    /// Known block capability names in declaration/discovery order.
    fn block_capability_names(&self) -> Vec<String>;
    /// Whether this capability was explicitly marked safe to forward.
    fn block_capability_proxyable(&self, name: &str) -> bool;
    /// Known block capability names explicitly marked safe to forward, in discovery order.
    fn block_capability_proxyable_names(&self) -> Vec<String>;
    /// How many times a mod was switched on or off, as the game counts it: a kept capability
    /// compares it to tell that a provider may have come or gone (`BlockCapabilityCache`).
    fn mods_switched(&self) -> u64;
    /// The next enabled implementation of a library-defined Part kind, in
    /// registration order. A custom capability table has no such Parts by default.
    fn next_mod_part(
        &self,
        _name: &str,
        _identity: u64,
        _holder: PartHolder,
        _index: &mut u32,
    ) -> Option<Box<dyn ExtensionHandler>> {
        None
    }
}

impl CapabilitiesCapabilityProviders for InstalledProviders {
    fn mod_hook(
        &self,
        name: &str,
        signature: crate::ModHookSignature,
    ) -> Result<Option<Arc<dyn crate::ModHookCall>>, crate::ModHookError> {
        super::mod_hooks::lookup(name, signature)
    }

    fn next_mod_part(
        &self,
        name: &str,
        identity: u64,
        holder: PartHolder,
        index: &mut u32,
    ) -> Option<Box<dyn ExtensionHandler>> {
        super::mod_parts::next_mod_part(name, identity, holder, index)
    }

    fn provided(&self, by: ProvidedBy, name: &str) -> bool {
        installed().is_some_and(|installed| match by {
            ProvidedBy::BlockEntity => installed.keys.capabilities.contains_key(name),
            ProvidedBy::Block => installed.keys.block_capabilities.contains_key(name),
            ProvidedBy::Item => installed.keys.item_capabilities.contains_key(name),
            ProvidedBy::Entity => {
                installed.keys.entity_capabilities.contains_key(name)
                    || installed.keys.entity_living_capabilities.contains_key(name)
                    || installed.keys.entity_all_capabilities.contains_key(name)
            }
        })
    }
    fn block_capability_names(&self) -> Vec<String> {
        match installed() {
            Some(installed) => installed
                .keys
                .block_capability_order
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            None => providers_of::builtin_block_capabilities()
                .into_iter()
                .map(|(name, _)| name.to_owned())
                .collect(),
        }
    }
    fn block_capability_proxyable(&self, name: &str) -> bool {
        match installed() {
            Some(installed) => installed
                .keys
                .block_capability_metadata
                .get(name)
                .is_some_and(|(_, proxyable)| *proxyable == Some(true)),
            None => {
                crate::parts::installation::builtin_block_capability_proxyable(name) == Some(true)
            }
        }
    }
    fn block_capability_proxyable_names(&self) -> Vec<String> {
        match installed() {
            Some(installed) => installed
                .keys
                .block_capability_order
                .iter()
                .filter(|name| self.block_capability_proxyable(name))
                .map(|name| (*name).to_owned())
                .collect(),
            None => providers_of::builtin_block_capabilities()
                .into_iter()
                .filter(|(name, _)| self.block_capability_proxyable(name))
                .map(|(name, _)| name.to_owned())
                .collect(),
        }
    }
    fn mods_switched(&self) -> u64 {
        crate::runtime::mods_switched()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    struct Empty;
    #[mod_api::__subscriptions]
    impl Hooks for Empty {}

    #[test]
    fn merged_cursor_exhausts_both_halves_without_wrapping_past_disabled_entries() {
        install(
            vec![
                ModEntry::new("enabled", Box::new(Empty)),
                ModEntry::new("disabled", Box::new(Empty)),
            ]
            .into(),
        );
        assert!(set_mod_enabled("disabled", false));
        let providers: Vec<_> = (0..65_535)
            .map(|order| CapabilityPart {
                mod_id: if order == 65_533 {
                    "disabled"
                } else {
                    "enabled"
                },
                mod_index: if order == 65_533 { 1 } else { 0 },
                type_name: "test:handler".into(),
                before_game: false,
                order,
                disabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                discovery: None,
                provider: order,
            })
            .collect();
        for high_half in [false, true] {
            let (first, second) = if high_half {
                (&[][..], providers.as_slice())
            } else {
                (providers.as_slice(), &[][..])
            };
            let mut cursor = 0;
            let mut count = 0;
            let mut last = None;
            while let Some((provider, owner, before_game)) = next_merged(first, second, &mut cursor)
            {
                assert_eq!(owner, "enabled");
                assert!(!before_game);
                count += 1;
                last = Some(provider);
            }
            assert_eq!(count, 65_534);
            assert_eq!(last, Some(65_534));
            assert_eq!(cursor, if high_half { 0xffff_0000 } else { 0x0000_ffff });
            assert_eq!(next_merged(first, second, &mut cursor), None);
            assert_eq!(cursor, if high_half { 0xffff_0000 } else { 0x0000_ffff });
        }
    }
}

#[cfg(test)]
#[path = "capabilities/revision_tests.rs"]
mod revision_tests;
