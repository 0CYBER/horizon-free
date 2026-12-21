use crate::{VelocityConfig, VelocityRule, VelocityScope};
use horizon_core::provenance::{Actor, Location, Minted};
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    time::Instant,
};

const BUCKET_S: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Subject {
    Player(u128),
    Chunk(u32, i32, i32),
}

impl Subject {
    fn of(scope: VelocityScope, m: &Minted) -> Option<Self> {
        match (scope, m.actor, m.at) {
            (
                VelocityScope::Player,
                Actor::Player { uuid, .. } | Actor::Command { by: Some(uuid) },
                _,
            ) => Some(Self::Player(uuid)),
            (
                VelocityScope::Chunk,
                _,
                Location::Block {
                    dim,
                    pos: [x, _, z],
                    ..
                },
            ) => Some(Self::Chunk(dim, x.div_euclid(16), z.div_euclid(16))),
            _ => None,
        }
    }
}

type Key = (Subject, usize);

#[derive(Default)]
struct Window {
    // Only nonempty buckets are stored. The front is replaced as buckets expire.
    buckets: VecDeque<(u64, [u64; BUCKET_S])>,
    total: u64,
    touched: u64,
    alerted: Option<u64>,
}

impl Window {
    fn expire(&mut self, first_second: u64) {
        let (oldest, boundary) = bucket_position(first_second);
        while self
            .buckets
            .front()
            .is_some_and(|&(bucket, _)| bucket < oldest)
        {
            let Some((_, counts)) = self.buckets.pop_front() else {
                break;
            };
            self.total = self
                .total
                .saturating_sub(counts.into_iter().fold(0u64, u64::saturating_add));
        }
        if let Some((bucket, counts)) = self.buckets.front_mut()
            && *bucket == oldest
        {
            for count in &mut counts[..boundary] {
                self.total = self.total.saturating_sub(std::mem::take(count));
            }
        }
    }
}

fn bucket_position(second: u64) -> (u64, usize) {
    (
        second / BUCKET_S as u64,
        (second % BUCKET_S as u64) as usize,
    )
}

pub(crate) struct VelocityTracker {
    start: Instant,
    window_s: u64,
    max_windows: usize,
    evicted_windows: u64,
    rules: Vec<VelocityRule>,
    by_item: HashMap<String, Vec<usize>>,
    windows: HashMap<Key, Window>,
    expiry: BTreeSet<(u64, Key)>,
}

impl VelocityTracker {
    pub(crate) fn new(config: &VelocityConfig) -> Self {
        let rules = if config.enabled {
            config.rule.clone()
        } else {
            Vec::new()
        };
        let mut by_item = HashMap::<_, Vec<_>>::new();
        for (index, rule) in rules.iter().enumerate() {
            for item in rule.items.iter().collect::<std::collections::HashSet<_>>() {
                by_item.entry(item.clone()).or_default().push(index);
            }
        }
        Self {
            start: Instant::now(),
            window_s: config.window_s,
            max_windows: config.max_windows,
            evicted_windows: 0,
            rules,
            by_item,
            windows: HashMap::new(),
            expiry: BTreeSet::new(),
        }
    }

    fn first_second(&self, now: u64) -> u64 {
        now.saturating_sub(self.window_s.saturating_sub(1))
    }

    fn evict(&mut self, now: u64) {
        while self
            .expiry
            .first()
            .is_some_and(|&(touched, _)| touched.saturating_add(self.window_s) <= now)
        {
            let Some((_, key)) = self.expiry.pop_first() else {
                break;
            };
            self.windows.remove(&key);
        }
    }

    fn enforce_capacity(
        max_windows: usize,
        windows: &mut HashMap<Key, Window>,
        expiry: &mut BTreeSet<(u64, Key)>,
        evicted_windows: &mut u64,
        key: Key,
        protected: &[Key],
        protected_extra: &[Key],
    ) -> bool {
        if max_windows == 0 {
            return false;
        }
        if windows.contains_key(&key) {
            return true;
        }
        while windows.len() >= max_windows {
            let Some(&victim) = expiry
                .iter()
                .find(|(_, k)| !protected.contains(k) && !protected_extra.contains(k))
            else {
                return false;
            };
            expiry.remove(&victim);
            if windows.remove(&victim.1).is_some() {
                *evicted_windows = evicted_windows.saturating_add(1);
            }
        }
        true
    }

    pub(crate) fn record(&mut self, m: &Minted) -> Vec<String> {
        self.record_at(m, self.start.elapsed().as_secs())
    }

    fn record_at(&mut self, m: &Minted, now: u64) -> Vec<String> {
        self.evict(now);
        let Some(indices) = self.by_item.get(m.item.as_ref()) else {
            return Vec::new();
        };
        let oldest = self.first_second(now);
        let (bucket, second) = bucket_position(now);
        let mut alerts = Vec::new();
        const INLINE_PROTECTED: usize = 8;
        let mut protected_inline = [const { None::<Key> }; INLINE_PROTECTED];
        let mut protected_len = 0usize;
        let mut protected_extra = Vec::new();
        for &index in indices {
            let rule = &self.rules[index];
            if !rule.sources.is_empty()
                && !rule.sources.iter().any(|source| source.matches(m.source))
            {
                continue;
            }
            let Some(subject) = Subject::of(rule.per, m) else {
                continue;
            };
            let max = rule.max;
            let key = (subject, index);
            let mut inline_slice = [key; INLINE_PROTECTED];
            let mut n_inline = 0usize;
            for slot in &protected_inline[..protected_len] {
                if let Some(k) = *slot {
                    inline_slice[n_inline] = k;
                    n_inline += 1;
                }
            }
            if !Self::enforce_capacity(
                self.max_windows,
                &mut self.windows,
                &mut self.expiry,
                &mut self.evicted_windows,
                key,
                &inline_slice[..n_inline],
                &protected_extra,
            ) {
                continue;
            }
            if protected_len < INLINE_PROTECTED {
                protected_inline[protected_len] = Some(key);
                protected_len += 1;
            } else {
                protected_extra.push(key);
            }
            let window = self.windows.entry(key).or_default();
            self.expiry.remove(&(window.touched, key));
            self.expiry.insert((now, key));
            window.touched = now;
            window.expire(oldest);
            if window
                .buckets
                .back()
                .is_none_or(|(last, _)| *last != bucket)
            {
                window.buckets.push_back((bucket, [0; BUCKET_S]));
            }
            if let Some((_, counts)) = window.buckets.back_mut() {
                counts[second] = counts[second].saturating_add(u64::from(m.count));
            }
            window.total = window.total.saturating_add(u64::from(m.count));
            if window.total > u64::from(max)
                && window
                    .alerted
                    .is_none_or(|at| now.saturating_sub(at) >= self.window_s)
            {
                window.alerted = Some(now);
                let evicted = if self.evicted_windows > 0 {
                    format!(", evicted={}", self.evicted_windows)
                } else {
                    String::new()
                };
                alerts.push(format!(
                    "{subject:?} rule {} minted {} in {}s (limit {}, source={:?}{evicted})",
                    index + 1,
                    window.total,
                    self.window_s,
                    max,
                    m.source
                ));
            }
        }
        alerts
    }

    pub(crate) fn top(&mut self) -> Vec<String> {
        let now = self.start.elapsed().as_secs();
        self.evict(now);
        let oldest = self.first_second(now);
        let mut top: Vec<_> = self
            .windows
            .iter_mut()
            .map(|(&key, window)| {
                window.expire(oldest);
                (window.total, key)
            })
            .collect();
        top.sort_unstable_by(|a, b| b.cmp(a));
        top.into_iter()
            .filter(|(count, _)| *count > 0)
            .take(5)
            .map(|(count, (subject, index))| {
                format!(
                    "velocity {subject:?} rule {}: {count}/{}",
                    index + 1,
                    self.rules[index].max
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::provenance::{MintSource, StackId};

    #[test]
    fn provenance_velocity_keeps_the_unexpired_part_of_the_boundary_bucket() {
        let mut tracker = VelocityTracker::new(&VelocityConfig::default());
        let mut mint = Minted {
            tick: 0,
            id: StackId::NONE,
            item: "minecraft:diamond".into(),
            count: 256,
            source: MintSource::BlockBreak,
            actor: Actor::Player {
                uuid: 7,
                creative: false,
                op: 0,
            },
            at: Location::PlayerSlot { player: 7, slot: 0 },
        };
        assert!(tracker.record_at(&mint, 9).is_empty());
        mint.count = 1;
        assert_eq!(tracker.record_at(&mint, 600).len(), 1);
        tracker.record_at(&mint, 609);
        assert_eq!(tracker.windows.values().next().unwrap().total, 2);
    }

    #[test]
    fn provenance_velocity_respects_source_window_and_expiry() {
        let config = VelocityConfig {
            window_s: 20,
            ..VelocityConfig::default()
        };
        let mut tracker = VelocityTracker::new(&config);
        let mut mint = Minted {
            tick: 1,
            id: StackId::NONE,
            item: "minecraft:diamond".into(),
            count: 256,
            source: MintSource::Fishing,
            actor: Actor::Player {
                uuid: 7,
                creative: false,
                op: 0,
            },
            at: Location::Block {
                dim: 0,
                pos: [0, 0, 0],
                slot: 0,
            },
        };
        assert!(tracker.record_at(&mint, 0).is_empty());
        assert!(tracker.windows.is_empty());
        mint.source = MintSource::BlockBreak;
        assert!(tracker.record_at(&mint, 0).is_empty());
        mint.count = 1;
        assert_eq!(tracker.record_at(&mint, 1).len(), 1);
        assert!(tracker.record_at(&mint, 11).is_empty());
        assert!(tracker.record_at(&mint, 20).is_empty());
        mint.count = 257;
        assert_eq!(tracker.record_at(&mint, 21).len(), 1);
        tracker.evict(41);
        assert!(tracker.windows.is_empty());
        assert!(tracker.expiry.is_empty());
    }

    #[test]
    fn velocity_tracker_bounds_windows_by_evicting_oldest() {
        let config = VelocityConfig {
            max_windows: 2,
            ..VelocityConfig::default()
        };
        let mut tracker = VelocityTracker::new(&config);
        for (i, uuid) in [1u128, 2, 3].into_iter().enumerate() {
            let mint = Minted {
                tick: i as u64,
                id: StackId::NONE,
                item: "minecraft:diamond".into(),
                count: 1,
                source: MintSource::BlockBreak,
                actor: Actor::Player {
                    uuid,
                    creative: false,
                    op: 0,
                },
                at: Location::PlayerSlot {
                    player: uuid,
                    slot: 0,
                },
            };
            tracker.record_at(&mint, i as u64 + 1);
        }
        assert_eq!(tracker.windows.len(), 2);
        assert_eq!(tracker.expiry.len(), 2);
        assert_eq!(tracker.evicted_windows, 1);
        assert!(!tracker.windows.contains_key(&(Subject::Player(1), 0)));
        assert!(tracker.windows.contains_key(&(Subject::Player(2), 0)));
        assert!(tracker.windows.contains_key(&(Subject::Player(3), 0)));
    }

    #[test]
    fn velocity_tracker_saturates_and_handles_non_monotonic_time() {
        let mut tracker = VelocityTracker::new(&VelocityConfig::default());
        let mint = Minted {
            tick: 0,
            id: StackId::NONE,
            item: "minecraft:diamond".into(),
            count: u32::MAX,
            source: MintSource::BlockBreak,
            actor: Actor::Player {
                uuid: 42,
                creative: false,
                op: 0,
            },
            at: Location::PlayerSlot {
                player: 42,
                slot: 0,
            },
        };
        let alerts = tracker.record_at(&mint, 100);
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].contains("source=BlockBreak"));
        assert!(tracker.record_at(&mint, 50).is_empty());
    }

    #[test]
    fn velocity_tracker_protects_current_call_windows_from_eviction() {
        let mut rule = VelocityConfig::default().rule[0].clone();
        rule.max = 2;
        let config = VelocityConfig {
            max_windows: 1,
            rule: vec![rule.clone(), rule],
            ..VelocityConfig::default()
        };
        let mut tracker = VelocityTracker::new(&config);
        let mint = Minted {
            tick: 0,
            id: StackId::NONE,
            item: "minecraft:diamond".into(),
            count: 1,
            source: MintSource::BlockBreak,
            actor: Actor::Player {
                uuid: 99,
                creative: false,
                op: 0,
            },
            at: Location::PlayerSlot {
                player: 99,
                slot: 0,
            },
        };
        assert!(tracker.record_at(&mint, 1).is_empty());
        assert!(tracker.record_at(&mint, 2).is_empty());
        assert_eq!(tracker.record_at(&mint, 3).len(), 1);
        assert_eq!(tracker.windows.len(), 1);
    }

    #[test]
    fn config_rejects_zero_max_windows() {
        let toml = "[antidupe.velocity]\nmax_windows = 0\n";
        let err = crate::parse_section(toml).unwrap_err();
        assert!(err.contains("max_windows"));
    }
}
