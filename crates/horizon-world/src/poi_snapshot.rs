//! World-owned POI identities and compiled custom block-state membership.
use super::{PoiType, saved_poi};
use crate::chunk::BlockState;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

/// A POI identity scoped to one prepared snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoiIdentity {
    Vanilla(PoiType),
    Custom(u32),
}
impl From<PoiType> for PoiIdentity {
    fn from(value: PoiType) -> Self {
        Self::Vanilla(value)
    }
}
impl PoiIdentity {
    pub fn is_job(self) -> bool {
        match self {
            Self::Vanilla(p) => p.is_job(),
            Self::Custom(_) => true,
        }
    }
    pub fn max_tickets(self) -> usize {
        match self {
            Self::Vanilla(p) => p.max_tickets(),
            Self::Custom(_) => 1,
        }
    }
    pub fn valid_range(self) -> i32 {
        match self {
            Self::Vanilla(p) => p.valid_range(),
            Self::Custom(_) => 1,
        }
    }
}

/// Contiguous table of distinct strings referenced by `u32` IDs.
#[derive(Debug, Default)]
struct StringTable {
    bytes: String,
    ends: Vec<u32>,
}

impl StringTable {
    fn get(&self, id: u32) -> &str {
        let idx = id as usize;
        let start = if idx == 0 {
            0
        } else {
            self.ends[idx - 1] as usize
        };
        let end = self.ends[idx] as usize;
        &self.bytes[start..end]
    }

    fn push(&mut self, text: &str) -> Result<u32, String> {
        let id = u32::try_from(self.ends.len()).map_err(|_| "POI string table exhausted")?;
        let end = self
            .bytes
            .len()
            .checked_add(text.len())
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| "POI string table exhausted".to_string())?;
        self.bytes.push_str(text);
        self.ends.push(end);
        Ok(id)
    }

    fn shrink_to_fit(&mut self) {
        self.bytes.shrink_to_fit();
        self.ends.shrink_to_fit();
    }
}

fn intern(
    strings: &mut StringTable,
    pool: &mut HashMap<String, u32>,
    text: &str,
) -> Result<u32, String> {
    if let Some(&id) = pool.get(text) {
        return Ok(id);
    }
    let id = strings.push(text)?;
    pool.insert(text.to_owned(), id);
    Ok(id)
}

/// Custom membership is resolved before publication, never on a villager tick.
/// A custom state packed for retention: its block name and property key/value strings are
/// indexed into the snapshot's contiguous `StringTable`, and its property pairs live in a
/// flat `Vec<(u32, u32)>`. Ordered identically to `BlockState` (`BlockProperties` compares
/// pair by pair as strings), so binary search on `states` answers lookups identically.
#[derive(Clone, Copy, Debug)]
struct PackedState {
    name: u32,
    prop_start: u32,
    prop_len: u32,
    identity: PoiIdentity,
}

impl PackedState {
    fn props<'a>(&self, all_props: &'a [(u32, u32)]) -> &'a [(u32, u32)] {
        let start = self.prop_start as usize;
        let end = start + self.prop_len as usize;
        &all_props[start..end]
    }

    fn cmp_packed(
        &self,
        other: &Self,
        strings: &StringTable,
        all_props: &[(u32, u32)],
    ) -> Ordering {
        if self.name != other.name {
            match strings.get(self.name).cmp(strings.get(other.name)) {
                Ordering::Equal => {}
                ord => return ord,
            }
        }
        let a = self.props(all_props);
        let b = other.props(all_props);
        for (&(ak, av), &(bk, bv)) in a.iter().zip(b.iter()) {
            if ak != bk {
                match strings.get(ak).cmp(strings.get(bk)) {
                    Ordering::Equal => {}
                    ord => return ord,
                }
            }
            if av != bv {
                match strings.get(av).cmp(strings.get(bv)) {
                    Ordering::Equal => {}
                    ord => return ord,
                }
            }
        }
        a.len().cmp(&b.len())
    }

    /// Compare this packed state against a queried `BlockState`, in `BlockState` order.
    fn cmp_block(
        &self,
        state: &BlockState,
        strings: &StringTable,
        all_props: &[(u32, u32)],
    ) -> Ordering {
        match strings.get(self.name).cmp(state.name.as_str()) {
            Ordering::Equal => {}
            other => return other,
        }
        let mut theirs = state.properties.iter();
        for &(key, value) in self.props(all_props) {
            match theirs.next() {
                Some((other_key, other_value)) => {
                    match strings
                        .get(key)
                        .cmp(other_key.as_str())
                        .then_with(|| strings.get(value).cmp(other_value.as_str()))
                    {
                        Ordering::Equal => {}
                        other => return other,
                    }
                }
                None => return Ordering::Greater,
            }
        }
        if theirs.next().is_some() {
            Ordering::Less
        } else {
            Ordering::Equal
        }
    }
}

#[derive(Debug, Default)]
pub struct PoiSnapshot {
    names: Vec<Arc<str>>,
    by_name: HashMap<Arc<str>, u32>,
    /// Every distinct block name and property key/value used by `states`, stored once.
    strings: StringTable,
    /// Flat `(key_id, value_id)` pairs into `strings`, sliced by each `PackedState`.
    props: Vec<(u32, u32)>,
    /// Custom states sorted in `BlockState` order, as the `BTreeMap` this replaces ordered them.
    states: Vec<PackedState>,
}
impl PoiSnapshot {
    /// Compile all custom types in canonical order before assigning their slots.
    pub fn prepare(mut types: Vec<(String, Vec<BlockState>)>) -> Result<Self, String> {
        types.sort_by(|a, b| a.0.cmp(&b.0));
        let mut snapshot = Self::default();
        let mut pool = HashMap::new();
        for (name, states) in types {
            snapshot.add_unsorted(&name, states, &mut pool)?;
        }
        drop(pool);
        snapshot.finalize()?;
        Ok(snapshot)
    }
    pub fn resolve(&self, name: &str) -> Option<PoiIdentity> {
        PoiType::from_id(name)
            .map(PoiIdentity::Vanilla)
            .or_else(|| self.by_name.get(name).copied().map(PoiIdentity::Custom))
    }
    pub fn name(&self, poi: PoiIdentity) -> Option<&str> {
        match poi {
            PoiIdentity::Vanilla(p) => Some(p.id()),
            PoiIdentity::Custom(i) => self.names.get(i as usize).map(Arc::as_ref),
        }
    }
    pub fn custom(&self, state: &BlockState) -> Option<PoiIdentity> {
        if self.states.is_empty() {
            None
        } else {
            self.states
                .binary_search_by(|packed| packed.cmp_block(state, &self.strings, &self.props))
                .ok()
                .map(|i| self.states[i].identity)
        }
    }
    pub fn classify(&self, state: &BlockState) -> Option<PoiIdentity> {
        saved_poi(state)
            .map(PoiIdentity::Vanilla)
            .or_else(|| self.custom(state))
    }
    pub fn add(
        &mut self,
        name: &str,
        states: impl IntoIterator<Item = BlockState>,
    ) -> Result<(), String> {
        let mut pool: HashMap<String, u32> = (0..self.strings.ends.len() as u32)
            .map(|id| (self.strings.get(id).to_owned(), id))
            .collect();
        self.add_unsorted(name, states, &mut pool)?;
        drop(pool);
        self.finalize()
    }

    fn add_unsorted(
        &mut self,
        name: &str,
        states: impl IntoIterator<Item = BlockState>,
        pool: &mut HashMap<String, u32>,
    ) -> Result<(), String> {
        if name.starts_with("minecraft:") {
            return Err(format!("reserved POI {name}"));
        }
        let index = if let Some(index) = self.by_name.get(name) {
            *index
        } else {
            let index = u32::try_from(self.names.len()).map_err(|_| "POI slots exhausted")?;
            let shared: Arc<str> = Arc::from(name);
            self.names.push(Arc::clone(&shared));
            self.by_name.insert(shared, index);
            index
        };
        let identity = PoiIdentity::Custom(index);
        for state in states {
            if let Some(vanilla) = saved_poi(&state) {
                return Err(format!(
                    "{} already belongs to {}",
                    state.name,
                    vanilla.id()
                ));
            }
            let name_id = intern(&mut self.strings, pool, &state.name)?;
            let prop_start =
                u32::try_from(self.props.len()).map_err(|_| "POI property table exhausted")?;
            for (key, value) in state.properties.iter() {
                let key_id = intern(&mut self.strings, pool, key)?;
                let value_id = intern(&mut self.strings, pool, value)?;
                self.props.push((key_id, value_id));
            }
            let prop_len = u32::try_from(self.props.len() - prop_start as usize)
                .map_err(|_| "POI property table exhausted")?;
            self.states.push(PackedState {
                name: name_id,
                prop_start,
                prop_len,
                identity,
            });
        }
        Ok(())
    }

    fn finalize(&mut self) -> Result<(), String> {
        let strings = &self.strings;
        let props = &self.props;
        // Stable sort preserves insertion order among equal states so conflict errors
        // always name the earlier owner.
        self.states.sort_by(|a, b| a.cmp_packed(b, strings, props));
        let mut deduped = false;
        let mut write = 0usize;
        for read in 0..self.states.len() {
            let cur = self.states[read];
            if write > 0
                && self.states[write - 1].cmp_packed(&cur, &self.strings, &self.props)
                    == Ordering::Equal
            {
                let prev = self.states[write - 1];
                if prev.identity != cur.identity {
                    return Err(format!(
                        "{} already belongs to {}",
                        self.strings.get(prev.name),
                        self.name(prev.identity).unwrap_or("unknown POI")
                    ));
                }
                deduped = true;
                continue;
            }
            self.states[write] = cur;
            write += 1;
        }
        self.states.truncate(write);
        if deduped {
            let total_props: usize = self.states.iter().map(|s| s.prop_len as usize).sum();
            let mut compact = Vec::with_capacity(total_props);
            for state in &mut self.states {
                let new_start = compact.len() as u32;
                let old_start = state.prop_start as usize;
                let old_end = old_start + state.prop_len as usize;
                compact.extend_from_slice(&self.props[old_start..old_end]);
                state.prop_start = new_start;
            }
            self.props = compact;
        }
        self.names.shrink_to_fit();
        self.by_name.shrink_to_fit();
        self.strings.shrink_to_fit();
        self.props.shrink_to_fit();
        self.states.shrink_to_fit();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn state(name: &str, props: &[(&str, &str)]) -> BlockState {
        BlockState {
            name: name.into(),
            properties: props
                .iter()
                .map(|&(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[test]
    fn custom_poi_slots_are_canonical() {
        for names in [["test:z", "other:a"], ["other:a", "test:z"]] {
            let snapshot = PoiSnapshot::prepare(
                names
                    .into_iter()
                    .map(|name| (name.into(), vec![state(name, &[])]))
                    .collect(),
            )
            .unwrap();
            assert_eq!(snapshot.resolve("other:a"), Some(PoiIdentity::Custom(0)));
            assert_eq!(snapshot.resolve("test:z"), Some(PoiIdentity::Custom(1)));
            assert_eq!(
                snapshot.custom(&state("test:z", &[])),
                Some(PoiIdentity::Custom(1))
            );
        }
    }

    #[test]
    fn cmp_block_matches_btree_order_with_properties() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PoiSnapshot>();

        let entries = vec![
            ("mod:p0", state("mod:block_a", &[])),
            ("mod:p1", state("mod:block_a", &[("a", "1")])),
            ("mod:p2", state("mod:block_a", &[("a", "1"), ("b", "1")])),
            ("mod:p3", state("mod:block_a", &[("a", "1"), ("b", "2")])),
            (
                "mod:p4",
                state("mod:block_a", &[("a", "1"), ("b", "1"), ("c", "0")]),
            ),
            ("mod:p5", state("mod:block_a", &[("a", "2")])),
            ("mod:p6", state("mod:block_a", &[("b", "1")])),
            ("mod:p7", state("mod:block_b", &[("a", "1")])),
            ("mod:p8", state("mod:block_b", &[])),
        ];

        // Feed in strictly descending order to exercise sorting and prefix comparisons.
        let mut descending = entries.clone();
        descending.reverse();
        let mut btree = BTreeMap::new();
        let types: Vec<(String, Vec<BlockState>)> = descending
            .iter()
            .map(|(poi, st)| ((*poi).to_string(), vec![st.clone()]))
            .collect();
        let snapshot = PoiSnapshot::prepare(types).unwrap();
        for (poi, st) in &entries {
            let id = snapshot.resolve(poi).unwrap();
            btree.insert(st.clone(), id);
        }

        // Internal packed order matches BTreeMap<BlockState, PoiIdentity> order.
        let expected_ids: Vec<PoiIdentity> = btree.values().copied().collect();
        let actual_ids: Vec<PoiIdentity> = snapshot.states.iter().map(|s| s.identity).collect();
        assert_eq!(actual_ids, expected_ids);

        // Every present state and nearby missing probes match BTreeMap lookups.
        let probes = [
            state("mod:block_a", &[]),
            state("mod:block_a", &[("a", "0")]),
            state("mod:block_a", &[("a", "1")]),
            state("mod:block_a", &[("a", "1"), ("b", "0")]),
            state("mod:block_a", &[("a", "1"), ("b", "1")]),
            state("mod:block_a", &[("a", "1"), ("b", "1"), ("c", "0")]),
            state("mod:block_a", &[("a", "1"), ("b", "1"), ("c", "1")]),
            state("mod:block_a", &[("a", "1"), ("b", "2")]),
            state("mod:block_a", &[("a", "2")]),
            state("mod:block_a", &[("a", "2"), ("b", "1")]),
            state("mod:block_a", &[("b", "1")]),
            state("mod:block_b", &[]),
            state("mod:block_b", &[("a", "1")]),
            state("mod:block_b", &[("a", "1"), ("b", "1")]),
            state("mod:block_c", &[]),
        ];
        for probe in &probes {
            assert_eq!(
                snapshot.custom(probe),
                btree.get(probe).copied(),
                "mismatch for {probe:?}"
            );
        }
    }

    #[test]
    fn duplicate_and_conflicting_states_preserve_semantics() {
        let s = state("mod:workstation", &[("facing", "north"), ("level", "1")]);
        let snapshot =
            PoiSnapshot::prepare(vec![("mod:smith".into(), vec![s.clone(), s.clone()])]).unwrap();
        assert_eq!(snapshot.states.len(), 1);
        assert_eq!(snapshot.props.len(), 2);
        assert_eq!(snapshot.custom(&s), Some(PoiIdentity::Custom(0)));

        let err = PoiSnapshot::prepare(vec![
            ("mod:alpha".into(), vec![s.clone()]),
            ("mod:beta".into(), vec![s]),
        ])
        .unwrap_err();
        assert!(err.contains("already belongs to mod:alpha"), "err={err}");
    }
}
