//! Registration of server-owned code registries. The game allocates names and
//! checks layouts. It never interprets the mod's value type.
use super::*;
use crate::{
    MAX_DATAPACK_ENTRY_BYTES, MAX_SNAPSHOT_BYTES, MAX_SNAPSHOT_ENTRIES, MAX_SNAPSHOT_REGISTRIES,
    ModRegistrySink,
};
use horizon_mod_runtime::registry_keys::Names;

struct Binding {
    registry: String,
    owner: &'static str,
    layout: u64,
    declare: bool,
    sink: Arc<dyn ModRegistrySink>,
}

struct Contribution {
    registry: String,
    owner: &'static str,
    layout: u64,
    id: String,
    bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct PendingRegistries {
    bindings: Vec<Binding>,
    entries: Vec<Contribution>,
    next: HashMap<String, u32>,
    bytes: usize,
}

impl PendingRegistries {
    /// A mod can extend an earlier registry and then refuse registration. Do
    /// not clone all the previously contributed Wire payloads at each boundary.
    pub(crate) fn checkpoint(&self) -> impl FnOnce(&mut Self) + use<> {
        let bindings = self.bindings.len();
        let entries = self.entries.len();
        let next = self.next.clone();
        let bytes = self.bytes;
        move |pending| {
            pending.bindings.truncate(bindings);
            pending.entries.truncate(entries);
            pending.next = next;
            pending.bytes = bytes;
        }
    }

    fn charge(&mut self, bytes: usize) -> bool {
        if bytes > MAX_SNAPSHOT_BYTES - self.bytes {
            return false;
        }
        self.bytes += bytes;
        true
    }
}

impl PartRegistrar {
    fn check_registry(
        &mut self,
        registry: &str,
        layout: Option<u64>,
        declare: bool,
    ) -> Option<u64> {
        let owner = self.mod_id;
        let reason = if mod_vocab::__private::parts_installation::parts_installed() {
            "the registry table is already frozen"
        } else if mod_vocab::__private::parts_installation::loaded_mods()
            .get(owner)
            .is_some_and(|package| package.side() == crate::Side::Client)
        {
            "server registries require a server or both-side mod"
        } else if registry == crate::HOLDER_SET_TYPES_REGISTRY
            || crate::Identifier::parse_namespaced(registry).is_none_or(|key| {
                key.namespace() == "minecraft" || declare && key.namespace() != owner
            })
        {
            "invalid, reserved or foreign registry name"
        } else if layout.is_none() {
            "the value type contains a handler resource"
        } else {
            return layout;
        };
        self.refused
            .push(format!("mod {owner} code registry {registry:?}: {reason}"));
        None
    }
}

impl ModRegistriesRegistrar for PartRegistrar {
    fn bind_mod_registry(
        &mut self,
        registry: &str,
        layout: Option<u64>,
        declare: bool,
        sink: Arc<dyn ModRegistrySink>,
    ) {
        let Some(layout) = self.check_registry(registry, layout, declare) else {
            return;
        };
        let pending = &mut self.mod_registries;
        if pending.bindings.len() >= MAX_SNAPSHOT_ENTRIES || !pending.charge(registry.len()) {
            self.refused.push(format!(
                "mod {} code registry {registry}: too many readers or too much data",
                self.mod_id
            ));
            return;
        }
        pending.bindings.push(Binding {
            registry: registry.to_owned(),
            owner: self.mod_id,
            layout,
            declare,
            sink,
        });
    }

    fn add_mod_registry_entry(
        &mut self,
        registry: &str,
        layout: Option<u64>,
        name: &str,
        bytes: Option<Vec<u8>>,
    ) -> Option<u32> {
        let layout = self.check_registry(registry, layout, false)?;
        let owner = self.mod_id;
        let pending = &mut self.mod_registries;
        let count = pending.next.get(registry).copied().unwrap_or_default();
        let reason = if crate::Identifier::parse_namespaced(name)
            .is_none_or(|id| id.namespace() != owner || id.namespace() == "minecraft")
        {
            "invalid entry name or wrong namespace"
        } else if count as usize >= MAX_SNAPSHOT_ENTRIES
            || (count == 0 && pending.next.len() >= MAX_SNAPSHOT_REGISTRIES)
        {
            "too many registries or entries"
        } else if let Some(bytes) = bytes
            && bytes.len() <= MAX_DATAPACK_ENTRY_BYTES
            && pending.charge(registry.len() + name.len() + bytes.len())
        {
            pending.next.insert(registry.to_owned(), count + 1);
            pending.entries.push(Contribution {
                registry: registry.to_owned(),
                owner,
                layout,
                id: name.to_owned(),
                bytes,
            });
            return Some(count);
        } else {
            "value encoding failed or exceeds the registry budget"
        };
        self.refused.push(format!(
            "mod {owner} code registry {registry} entry {name:?}: {reason}"
        ));
        None
    }
}

struct Batch {
    owner: &'static str,
    layout: u64,
    names: Names,
    entries: Vec<(String, Vec<u8>)>,
    bytes: usize,
}

impl Batch {
    fn checked<'a>(
        batches: &'a mut HashMap<String, Self>,
        key: &str,
        owner: &str,
        layout: u64,
    ) -> Result<&'a mut Self, String> {
        let batch = batches
            .get_mut(key)
            .ok_or_else(|| format!("mod {owner} uses undeclared code registry {key}"))?;
        if batch.layout != layout {
            return Err(format!(
                "code registry {key}: value Wire layout differs between {} and {owner}",
                batch.owner
            ));
        }
        Ok(batch)
    }
}

impl PendingRegistries {
    pub(crate) fn seal(
        self,
        datapacks: &[crate::DatapackRegistryDeclaration],
    ) -> Result<HashMap<String, Names>, String> {
        let mut batches = HashMap::<String, Batch>::new();
        for binding in self.bindings.iter().filter(|binding| binding.declare) {
            let key = &binding.registry;
            let owner = binding.owner;
            if let Some(other) = batches.get(key) {
                return Err(format!(
                    "code registry {key} declared twice by {} and {owner}",
                    other.owner
                ));
            }
            if let Some(other) = datapacks.iter().find(|other| other.key == *key) {
                return Err(format!(
                    "mod {owner} code registry {key} conflicts with a datapack registry of {}",
                    other.mod_id
                ));
            }
            if batches.len() >= MAX_SNAPSHOT_REGISTRIES {
                return Err(format!(
                    "mod {owner} code registry {key}: too many registries"
                ));
            }
            batches.insert(
                key.clone(),
                Batch {
                    owner,
                    layout: binding.layout,
                    names: Names::default(),
                    entries: Vec::new(),
                    bytes: 0,
                },
            );
        }
        for entry in self.entries {
            let key = &entry.registry;
            let batch = Batch::checked(&mut batches, key, entry.owner, entry.layout)?;
            let slot = batch.names.request(entry.owner, &entry.id)? as usize;
            if slot != batch.entries.len() {
                return Err(format!(
                    "code registry {key} entry {} registered twice by {} and {}",
                    entry.id,
                    batch.names.requesters(slot)[0],
                    entry.owner
                ));
            }
            batch.bytes += entry.id.len() + entry.bytes.len() + 8;
            batch.entries.push((entry.id, entry.bytes));
        }

        // Check the whole fan-out before any receiver runs. Many readers of
        // one table cost one copy per reader, including readers in other guests.
        let mut remaining = MAX_SNAPSHOT_BYTES;
        for binding in &self.bindings {
            let key = &binding.registry;
            let batch = Batch::checked(&mut batches, key, binding.owner, binding.layout)?;
            remaining = remaining.checked_sub(batch.bytes).ok_or_else(|| {
                format!(
                    "mod {} code registry {key}: reader copies exceed the registry budget",
                    binding.owner
                )
            })?;
        }
        for binding in &self.bindings {
            let entries = &batches[&binding.registry].entries;
            let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                binding.sink.stage_entries(entries)
            }))
            .ok()
            .flatten()
            .map(|n| n as usize);
            if decoded != Some(entries.len()) {
                let name = decoded
                    .and_then(|n| entries.get(n))
                    .map_or("table", |e| e.0.as_str());
                return Err(format!(
                    "mod {} could not decode code registry {} entry {name}",
                    binding.owner, binding.registry
                ));
            }
        }
        for binding in self.bindings {
            if !std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                binding.sink.publish_entries()
            }))
            .unwrap_or(false)
            {
                return Err(format!(
                    "mod {} could not publish code registry {}",
                    binding.owner, binding.registry
                ));
            }
        }
        Ok(batches
            .into_iter()
            .map(|(key, batch)| (key, batch.names))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ModRegistry, ModRegistryReader, testing::FakeHost};

    const GASES: ModRegistry<u32> = ModRegistry::new("base:gas");
    const FUELS: ModRegistry<u32> = ModRegistry::new("base:fuel");

    fn install(r: PartRegistrar) -> Result<(), Vec<String>> {
        super::super::install_registrar(r, &crate::__private::part_tests::rule_schema())
    }

    fn failure(r: PartRegistrar) -> String {
        install(r).unwrap_err().join("\n")
    }

    #[test]
    fn sealing_fills_only_this_loads_readers_and_never_retargets_a_reused_slot() {
        crate::testing::with_parts_scope(|| {
            let host = FakeHost::new();
            let mut first = PartRegistrar::new("base");
            let r = &mut first as &mut dyn Registrar;
            let old = r.declare_registry(&GASES);
            let xenon = r.register(&GASES, "base:xenon", 54).unwrap();
            assert!(old.get(&host, &xenon).is_none());
            install(first).unwrap();
            assert_eq!(old.get(&host, &xenon), Some(&54));

            let mut late = PartRegistrar::new("base");
            let _ = (&mut late as &mut dyn Registrar).register(&GASES, "base:late", 55);
            assert!(failure(late).contains("frozen"));
            crate::testing::with_parts_scope(|| {
                crate::testing::rebuild_parts(|| {
                    let mut next = PartRegistrar::new("base");
                    let r = &mut next as &mut dyn Registrar;
                    let new = r.declare_registry(&GASES);
                    let fuels = r.declare_registry(&FUELS);
                    let argon = r.register(&GASES, "base:argon", 18).unwrap();
                    r.register(&FUELS, "base:argon", 0).unwrap();
                    install(next)?;
                    assert_eq!(new.get(&host, &xenon), None);
                    assert_eq!(new.get(&host, &argon), Some(&18));
                    assert_eq!(fuels.get(&host, &argon), None);
                    assert_eq!(fuels.by_name(&host, argon.name()), Some(&0));
                    assert_eq!(
                        crate::__private::mod_registry_contains("base:gas", "base:xenon"),
                        Some(false)
                    );
                    Ok::<_, Vec<String>>(())
                })
            })
            .unwrap();
            assert_eq!(old.get(&host, &xenon), Some(&54));
            assert_eq!(
                crate::__private::mod_registry_contains("base:gas", "base:xenon"),
                Some(true)
            );
        });
    }

    #[test]
    fn registry_and_entry_names_must_belong_to_their_authors() {
        for name in ["other:gas", "minecraft:item", "base:BAD", "gas", "base:"] {
            let mut raw = PartRegistrar::new("base");
            let key = ModRegistry::<u32>::new(name);
            (&mut raw as &mut dyn Registrar).declare_registry(&key);
            let message = failure(raw);
            assert!(
                message.contains(name) && message.contains("base"),
                "{message}"
            );
        }
        let mut raw = PartRegistrar::new("base");
        (&mut raw as &mut dyn Registrar).declare_registry(&GASES);
        raw.mod_id = "addon";
        assert!(
            (&mut raw as &mut dyn Registrar)
                .register(&GASES, "base:stolen", 7)
                .is_none()
        );
        let message = failure(raw);
        assert!(
            message.contains("addon") && message.contains("base:stolen"),
            "{message}"
        );
    }

    #[test]
    fn a_name_cannot_be_declared_twice_or_shared_with_a_datapack_registry() {
        let mut twice = PartRegistrar::new("base");
        let r = &mut twice as &mut dyn Registrar;
        r.declare_registry(&GASES);
        r.declare_registry(&GASES);
        assert!(failure(twice).contains("base:gas declared twice"));

        let mut pack = PartRegistrar::new("base");
        let r = &mut pack as &mut dyn Registrar;
        r.declare_datapack_registry(
            "gas",
            crate::DatapackRegistrySync::Required,
            vec![crate::DatapackField::required(
                "amount",
                crate::DatapackFieldKind::Int { min: 0, max: 10 },
            )],
        )
        .unwrap();
        r.declare_registry(&GASES);
        let message = failure(pack);
        assert!(
            message.contains("base:gas") && message.contains("datapack"),
            "{message}"
        );
    }

    #[test]
    fn duplicate_entry_names_abort_the_whole_installation() {
        let mut raw = PartRegistrar::new("base");
        let r = &mut raw as &mut dyn Registrar;
        let reader = r.declare_registry(&GASES);
        r.register(&GASES, "base:xenon", 54).unwrap();
        let _ = r.register(&GASES, "base:xenon", 55);
        let message = failure(raw);
        assert!(
            message.contains("base:xenon") && message.contains("base:gas"),
            "{message}"
        );
        assert_eq!(reader.iter(&FakeHost::new()).len(), 0);
    }

    #[test]
    fn readers_and_contributors_must_agree_with_the_declared_wire_layout() {
        for reader in [false, true] {
            let mut raw = PartRegistrar::new("base");
            (&mut raw as &mut dyn Registrar).declare_registry(&GASES);
            raw.mod_id = "addon";
            let wrong = ModRegistry::<i32>::new("base:gas");
            let r = &mut raw as &mut dyn Registrar;
            if reader {
                r.read_registry(&wrong);
            } else {
                let _ = r.register(&wrong, "addon:value", -1);
            }
            let message = failure(raw);
            assert!(
                message.contains("base:gas")
                    && message.contains("addon")
                    && message.contains("layout"),
                "{message}"
            );
        }
    }

    #[test]
    fn a_missing_declaration_and_a_handler_hidden_inside_a_value_are_refused() {
        let mut missing = PartRegistrar::new("addon");
        (&mut missing as &mut dyn Registrar).read_registry(&GASES);
        let message = failure(missing);
        assert!(
            message.contains("undeclared") && message.contains("base:gas"),
            "{message}"
        );

        let mut resource = PartRegistrar::new("base");
        let key = ModRegistry::<Option<Arc<dyn crate::BlockPart>>>::new("base:callbacks");
        (&mut resource as &mut dyn Registrar).declare_registry(&key);
        assert!(failure(resource).contains("handler resource"));
    }

    #[test]
    fn a_bad_value_in_a_later_table_publishes_neither_reader() {
        let mut raw = PartRegistrar::new("base");
        let r = &mut raw as &mut dyn Registrar;
        let first = r.declare_registry(&GASES);
        r.register(&GASES, "base:xenon", 54).unwrap();
        r.declare_registry(&FUELS);
        let layout = crate::wire::resource_layout::<u32>().0;
        // A valid u32 followed by an unconsumed byte.
        let _ = r.add_mod_registry_entry(
            "base:fuel",
            Some(layout),
            "base:coal",
            Some(vec![1, 0, 0, 0, 1]),
        );
        let message = failure(raw);
        assert!(
            message.contains("base:coal") && message.contains("base:fuel"),
            "{message}"
        );
        assert!(first.by_name(&FakeHost::new(), "base:xenon").is_none());
    }

    #[test]
    fn rollback_restores_slots_and_removes_readers_and_contributions() {
        crate::testing::with_parts_scope(|| {
            let mut raw = PartRegistrar::new("base");
            let reader: ModRegistryReader<u32> =
                (&mut raw as &mut dyn Registrar).declare_registry(&GASES);
            raw.mod_id = "addon";
            let rollback = raw.registration_checkpoint();
            let r = &mut raw as &mut dyn Registrar;
            let cancelled = r.read_registry(&GASES);
            r.register(&GASES, "addon:old", 2).unwrap();
            rollback(&mut raw);
            let key = (&mut raw as &mut dyn Registrar)
                .register(&GASES, "addon:new", 3)
                .unwrap();
            install(raw).unwrap();
            let host = FakeHost::new();
            assert_eq!(reader.get(&host, &key), Some(&3));
            assert_eq!(reader.iter(&host).collect::<Vec<_>>(), [("addon:new", &3)]);
            assert_eq!(cancelled.iter(&host).len(), 0);
        });
    }

    #[test]
    fn a_client_only_package_cannot_add_server_values() {
        let addon = crate::PackageInfo::new(
            "addon".to_owned(),
            "1".to_owned(),
            crate::PackageKind::Code,
            crate::Side::Client,
            vec!["addon".to_owned()],
            vec![],
        );
        crate::load_state::with_test_package_inventory(vec![addon], || {
            let mut raw = PartRegistrar::new("base");
            (&mut raw as &mut dyn Registrar).declare_registry(&GASES);
            raw.mod_id = "addon";
            let _ = (&mut raw as &mut dyn Registrar).register(&GASES, "addon:helium", 2);
            let message = failure(raw);
            assert!(
                message.contains("addon") && message.contains("server"),
                "{message}"
            );
        });
    }
}
