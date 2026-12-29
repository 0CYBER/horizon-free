//! Resolve named hook registrations once for the whole game, including each wasm group.
//! Only the code of a listener stays on the registering mod's target.
use super::*;
use horizon_mod_runtime::subscribers::{Subscribers, Subscription};
use std::cell::Cell;

pub(crate) struct PendingModHook {
    name: &'static str,
    owner: &'static str,
    index: usize,
    signature: ModHookSignature,
    event: String,
    options: Listen,
    listener: Option<Arc<dyn ModHookCall>>,
}

impl ModHooksRegistrar for PartRegistrar {
    fn register_mod_hook(
        &mut self,
        name: &'static str,
        signature: ModHookSignature,
        event: &str,
        options: Listen,
        listener: Option<Arc<dyn ModHookCall>>,
    ) {
        let owner = self.mod_id;
        let Some(id) = crate::Identifier::parse_namespaced(name) else {
            self.refused
                .push(format!("mod {owner} registered invalid hook name {name:?}"));
            return;
        };
        if listener.is_none() && id.namespace() != owner {
            self.refused.push(format!(
                "mod {owner} cannot declare mod hook {name:?} in another mod's namespace"
            ));
            return;
        }
        if signature.resource {
            self.refused.push(format!("mod {owner} hook {name:?}: event {event} contains a resource handle, which cannot travel as event data"));
            return;
        }
        if signature.side == ModHookSide::Client
            && mod_vocab::__private::parts_installation::loaded_mods()
                .get(owner)
                .is_some_and(|p| p.side() == crate::Side::Server)
        {
            self.refused.push(format!(
                "server-only mod {owner} registered client hook {name:?}"
            ));
            return;
        }
        self.mod_hooks.push(PendingModHook {
            name,
            owner,
            index: self.mod_index,
            signature,
            event: event.to_owned(),
            options,
            listener,
        });
    }
}

struct Listener {
    owner: &'static str,
    index: usize,
    callback: Arc<dyn ModHookCall>,
    options: Listen,
}

struct Ordered {
    name: &'static str,
    signature: ModHookSignature,
    listeners: Vec<Listener>,
    subscribers: Subscribers,
}

impl PartRegistrar {
    /// Resolve after every mod has registered, so a listener can precede a declaration,
    /// and a mod that refused its own registration leaves neither behind.
    pub(crate) fn resolve_mod_hooks(&mut self) -> HashMap<&'static str, ModHookRoute> {
        let mut hooks = std::collections::BTreeMap::<_, Vec<_>>::new();
        for entry in self.mod_hooks.drain(..) {
            hooks.entry(entry.name).or_default().push(entry);
        }
        let mut routes = HashMap::with_capacity(hooks.len());
        for (name, entries) in hooks {
            let mut declarations = entries.iter().filter(|e| e.listener.is_none());
            let Some(declaration) = declarations.next() else {
                self.refused.push(format!(
                    "mod {} listens to undeclared mod hook {name:?}",
                    entries[0].owner
                ));
                continue;
            };
            for duplicate in declarations {
                self.refused.push(format!(
                    "mod hook {name:?} declared twice by {} and {}",
                    declaration.owner, duplicate.owner
                ));
            }
            let signature = declaration.signature;
            let mut listeners = Vec::new();
            for entry in &entries {
                let Some(callback) = &entry.listener else {
                    continue;
                };
                if entry.signature != signature {
                    self.refused.push(format!(
                        "mod hook {name:?} declared by {} with {} ({signature:?}), but {} listens with {} ({:?})",
                        declaration.owner, declaration.event, entry.owner, entry.event, entry.signature
                    ));
                    continue;
                }
                listeners.push(Listener {
                    owner: entry.owner,
                    index: entry.index,
                    callback: callback.clone(),
                    options: entry.options,
                });
            }
            // Registration walks mods in dependency order. A subscriber here indexes one
            // registration, so two listeners of the same mod stay distinct and in order.
            let subscribers = Subscribers::new(
                1,
                listeners.len(),
                listeners.iter().enumerate().map(|(index, l)| Subscription {
                    index,
                    hook: 0,
                    priority: l.options.priority,
                    receives_cancelled: l.options.receive_cancelled,
                }),
            );
            let mut owners: Vec<_> = listeners.iter().map(|listener| listener.index).collect();
            owners.dedup();
            routes.insert(
                name,
                ModHookRoute {
                    signature,
                    owners,
                    dispatch: Arc::new(Ordered {
                        name,
                        signature,
                        listeners,
                        subscribers,
                    }),
                },
            );
        }
        routes
    }
}

thread_local! {
    // All posts route through the game, including a wasm listener re-entering another hook.
    static DEPTH: Cell<u8> = const { Cell::new(0) };
}

struct Posting;
impl Drop for Posting {
    fn drop(&mut self) {
        DEPTH.set(DEPTH.get() - 1);
    }
}

impl Ordered {
    fn fire(
        &self,
        mut host: HostSide<'_>,
        event: &[u8],
        mut cancelled: bool,
    ) -> Option<(Vec<u8>, bool)> {
        if DEPTH.get() >= 32 {
            log::warn!("refusing nested mod hook {} at depth 32", self.name);
            return None;
        }
        DEPTH.set(DEPTH.get() + 1);
        let _posting = Posting;
        let can_cancel = self.signature.contract == ModHookContract::Cancel;
        cancelled &= can_cancel;
        let mut updated: Option<Vec<u8>> = None;
        for subscription in self.subscribers.subscribers(0) {
            if cancelled && !subscription.receives_cancelled {
                continue;
            }
            let listener = &self.listeners[subscription.index];
            if !mod_vocab::__private::mod_index_on(listener.index) {
                continue;
            }
            let _guard = mod_vocab::__private::enter(listener.owner, self.name);
            let input = updated.as_deref().unwrap_or(event);
            let reply = match host.reborrow() {
                HostSide::Server(h) => listener.callback.server(h, input, cancelled),
                HostSide::Client(h) => listener.callback.client(h, input, cancelled),
            };
            let Some((bytes, stop)) = reply else {
                // A failed remote callback must unwind the same transaction as a
                // panicking native listener. Its writes must not commit on a no-op reply.
                if let HostSide::Server(h) = &host
                    && h.transaction_lifecycle() == TransactionLifecycle::Open
                {
                    panic!(
                        "mod {} did not answer {} in an open transaction",
                        listener.owner, self.name
                    );
                }
                return None;
            };
            updated = Some(bytes);
            cancelled = can_cancel && stop;
        }
        Some((updated.unwrap_or_else(|| event.to_vec()), cancelled))
    }
}

impl ModHookCall for Ordered {
    fn server(
        &self,
        host: &mut dyn ServerHost,
        event: &[u8],
        cancelled: bool,
    ) -> Option<(Vec<u8>, bool)> {
        if !matches!(self.signature.side, ModHookSide::Server | ModHookSide::Both) {
            return None;
        }
        self.fire(HostSide::Server(host), event, cancelled)
    }
    fn client(
        &self,
        host: &mut dyn ClientHost,
        event: &[u8],
        cancelled: bool,
    ) -> Option<(Vec<u8>, bool)> {
        if !matches!(self.signature.side, ModHookSide::Client | ModHookSide::Both) {
            return None;
        }
        self.fire(HostSide::Client(host), event, cancelled)
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::{FakeHost, with_mods};
    use crate::{
        Flow, HookBoth, HookClient, Hooks, HostSide, HostTransaction, Listen, ModEntry, ModHook,
        ModHookCall, ModHookError, Registrar, RegistrationContext, ServerHost,
    };
    use std::sync::Arc;

    struct Plugin(fn(&mut dyn Registrar, &RegistrationContext));
    #[mod_api::__subscriptions]
    impl Hooks for Plugin {
        fn register(&self, r: &mut dyn Registrar, cx: &RegistrationContext) {
            (self.0)(r, cx);
        }
    }

    fn install(plugins: Vec<ModEntry>, run: impl FnOnce()) -> Result<(), Vec<String>> {
        with_mods(plugins.into(), || {
            crate::__private::part_tests::install_parts_fixture(crate::__private::mods())?;
            run();
            Ok(())
        })
    }

    static TIME: ModHook<u32> = ModHook::server("clock:time");

    #[test]
    fn registration_requires_one_owner_and_a_matching_declaration() {
        let plugins = [
            ModEntry::new(
                "clock",
                Box::new(Plugin(|r, _| {
                    TIME.declare_hook(r);
                    TIME.declare_hook(r);
                    ModHook::<Arc<dyn ModHookCall>>::server("clock:object").declare_hook(r);
                })),
            ),
            ModEntry::new(
                "addon",
                Box::new(Plugin(|r, _| {
                    ModHook::<u32>::server("other:time").declare_hook(r);
                    ModHook::<u32>::server("bad").declare_hook(r);
                    ModHook::<u32>::server("absent:time").listen(r, Listen::default(), |_, _| {});
                    ModHook::<i32>::server("clock:time").listen(r, Listen::default(), |_, _| {});
                    ModHook::<u32, HookClient>::client("clock:time").listen(
                        r,
                        Listen::default(),
                        |_, _| {},
                    );
                    ModHook::<u32>::server("clock:time").replacing().listen(
                        r,
                        Listen::default(),
                        |_, _| {},
                    );
                })),
            ),
        ];
        let errors = install(plugins.into(), || {}).unwrap_err();
        for words in [
            &["clock:time", "twice"][..],
            &["clock:object", "resource"],
            &["addon", "other:time", "namespace"],
            &["addon", "bad", "invalid"],
            &["addon", "absent:time", "undeclared"],
            &["addon", "clock:time", "i32", "u32"],
            &["addon", "clock:time", "Server", "Client"],
            &["addon", "clock:time", "Listen", "Replace"],
        ] {
            assert!(
                errors.iter().any(|e| words.iter().all(|w| e.contains(*w))),
                "{words:?}: {errors:?}"
            );
        }
    }

    #[test]
    fn a_self_refused_mod_leaves_no_declaration_or_listener() {
        let plugins = [
            ModEntry::new(
                "clock",
                Box::new(Plugin(|r, cx| {
                    TIME.declare_hook(r);
                    ModHook::<u32>::server("absent:time").listen(r, Listen::default(), |_, _| {});
                    cx.refuse("missing tables");
                })),
            ),
            ModEntry::new(
                "addon",
                Box::new(Plugin(|r, _| {
                    TIME.listen(r, Listen::default(), |_, _| {});
                })),
            ),
        ];
        let errors = install(plugins.into(), || {}).unwrap_err();
        assert!(errors.iter().any(|e| e.contains("missing tables")));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("undeclared") && e.contains("clock:time"))
        );
        assert!(!errors.iter().any(|e| e.contains("absent:time")));
    }

    #[test]
    fn a_matching_key_without_listeners_keeps_the_event_but_unknown_and_wrong_keys_fail() {
        let publisher = ModEntry::new("clock", Box::new(Plugin(|r, _| TIME.declare_hook(r))));
        install(vec![publisher], || {
            let mut host = FakeHost::new();
            let mut t = 59;
            assert!(!TIME.listened(&host));
            assert_eq!(TIME.post(&mut host, &mut t), Ok(Flow::Continue));
            assert_eq!(t, 59);
            let unknown = ModHook::<u32>::server("clock:missing");
            assert_eq!(
                unknown.post(&mut host, &mut t),
                Err(ModHookError::Undeclared)
            );
            let other = ModHook::<i32>::server("clock:time");
            assert_eq!(
                other.post(&mut host, &mut -1),
                Err(ModHookError::Incompatible)
            );
        })
        .unwrap();
    }

    #[test]
    fn either_side_collects_in_order_and_the_last_client_replacement_wins() {
        static LOG: ModHook<Vec<u32>, HookBoth> = ModHook::both("clock:log").collecting();
        static HAND: ModHook<Option<u32>, HookClient> = ModHook::client("clock:hand").replacing();
        let publisher = ModEntry::new(
            "clock",
            Box::new(Plugin(|r, _| {
                LOG.declare_hook(r);
                HAND.declare_hook(r);
                LOG.listen(r, Listen::default(), |host, times| {
                    times.push(match host {
                        HostSide::Server(_) => 1,
                        HostSide::Client(_) => 2,
                    });
                });
                HAND.listen(r, Listen::default(), |_, hand| *hand = Some(11));
                HAND.listen(r, Listen::priority(5), |_, hand| *hand = Some(8));
            })),
        );
        install(vec![publisher], || {
            let mut host = FakeHost::new();
            let mut times = Vec::new();
            LOG.post(HostSide::Client(&mut host), &mut times).unwrap();
            LOG.post(HostSide::Server(&mut host), &mut times).unwrap();
            assert_eq!(times, [2, 1]);
            let mut hand = None;
            HAND.post(&mut host, &mut hand).unwrap();
            assert_eq!(hand, Some(11));
        })
        .unwrap();
    }

    #[test]
    fn nested_posts_share_one_depth_limit_and_restore_it_on_return() {
        static OTHER: ModHook<u32> = ModHook::server("clock:other");
        fn tick(host: &mut dyn ServerHost, count: &mut u32) {
            *count += 1;
            let next = if *count % 2 == 1 { &OTHER } else { &TIME };
            let result = next.post(host, count);
            if let Err(error) = result {
                assert_eq!(error, ModHookError::Unanswered);
            }
        }
        let publisher = ModEntry::new(
            "clock",
            Box::new(Plugin(|r, _| {
                TIME.declare_hook(r);
                OTHER.declare_hook(r);
                TIME.listen(r, Listen::default(), tick);
                OTHER.listen(r, Listen::default(), tick);
            })),
        );
        install(vec![publisher], || {
            let mut host = FakeHost::new();
            for _ in 0..2 {
                let mut count = 0;
                TIME.post(&mut host, &mut count).unwrap();
                assert_eq!(count, 32);
            }
        })
        .unwrap();
    }

    #[test]
    fn a_malformed_reply_keeps_the_event_intact_and_aborts_an_open_transaction() {
        struct Broken;
        impl ModHookCall for Broken {
            fn server(&self, _: &mut dyn ServerHost, _: &[u8], _: bool) -> Option<(Vec<u8>, bool)> {
                // A valid u32 followed by an invalid trailing byte.
                Some((vec![7, 0, 0, 0, 0], false))
            }
            fn client(
                &self,
                _: &mut dyn crate::ClientHost,
                _: &[u8],
                _: bool,
            ) -> Option<(Vec<u8>, bool)> {
                unreachable!()
            }
        }
        let publisher = ModEntry::new(
            "clock",
            Box::new(Plugin(|r, _| {
                TIME.declare_hook(r);
                r.register_mod_hook(
                    "clock:time",
                    crate::ModHookSignature::of(&TIME),
                    "u32",
                    Listen::default(),
                    Some(Arc::new(Broken)),
                );
            })),
        );
        install(vec![publisher], || {
            let mut world = FakeHost::new();
            let mut t = 59;
            assert_eq!(
                TIME.post(&mut world, &mut t),
                Err(ModHookError::InvalidEvent)
            );
            assert_eq!(t, 59);
            let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                world.transaction(|host, _| {
                    let _ = TIME.post(host, &mut t);
                    Ok::<_, ()>(())
                })
            }));
            assert!(panic.is_err());
            assert_eq!(t, 59);
            assert_eq!(world.journal.closed(), [(1, false)]);
        })
        .unwrap();
    }

    #[test]
    fn a_listener_uses_the_posters_transaction_and_its_panic_aborts_it() {
        let publisher = ModEntry::new(
            "clock",
            Box::new(Plugin(|r, _| {
                TIME.declare_hook(r);
                TIME.listen(r, Listen::default(), |host, t| {
                    assert!(host.transaction_current().is_some());
                    if *t == 0 {
                        panic!("clock stopped");
                    }
                    *t -= 1;
                });
            })),
        );
        install(vec![publisher], || {
            let mut world = FakeHost::new();
            let host: &mut dyn ServerHost = &mut world;
            let mut t = 1;
            host.transaction(|host, _| TIME.post(host, &mut t)).unwrap();
            assert_eq!(t, 0);
            let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                host.transaction(|host, _| TIME.post(host, &mut t))
            }));
            assert!(panic.is_err());
            assert_eq!(world.journal.closed(), [(1, true), (1, false)]);
        })
        .unwrap();
    }
}
