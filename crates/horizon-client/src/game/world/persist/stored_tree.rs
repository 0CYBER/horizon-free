//! Entities of a chunk's stored record that are somewhere else now, taken out of it one by one: a vehicle and its
//! riders are one tree there, and only some of them may have moved on.
use super::{ChunkKey, Game, Tag, collect_tag_uuids, entity_nbt};
use horizon_client::Result;
use horizon_client::fast_hash::FxHashSet;
use std::collections::{HashMap, HashSet};

type Uuids = FxHashSet<[i32; 4]>;

fn overlaps(tree: &Tag, written: &Uuids) -> bool {
    entity_nbt::uuid(tree).is_some_and(|id| written.contains(&id))
        || entity_nbt::riders(tree).any(|rider| overlaps(rider, written))
}

/// Merge stored trees into the selected columns. Match held columns against their
/// own live trees and unloaded columns against the batch. Drop and return unreadable keys.
///
/// `skipped` says that a chunk will not be written although it is in `chunks`: whoever is only there stays in the
/// record that has them, as does whoever this save doesn't know to be anywhere.
pub(super) fn merge(
    chunks: &mut Vec<(ChunkKey, Vec<Tag>)>,
    merge_keys: &HashSet<ChunkKey>,
    held: &HashSet<ChunkKey>,
    mut read: impl FnMut(ChunkKey) -> Result<Vec<Tag>>,
    skipped: impl Fn(ChunkKey) -> bool,
    originals: &mut HashMap<ChunkKey, Vec<Tag>>,
) -> Vec<ChunkKey> {
    let mut stored: HashMap<ChunkKey, Vec<Tag>> = HashMap::new();
    let mut unread = Vec::new();
    for &(key, _) in chunks.iter().filter(|(key, _)| merge_keys.contains(key)) {
        match read(key) {
            Ok(record) if record.is_empty() => {}
            Ok(record) => {
                stored.insert(key, record);
            }
            Err(e) => {
                log::warn!(
                    "regions: failed to read existing entities for limbo merge in chunk ({}, {}): {e}",
                    key.0,
                    key.1
                );
                unread.push(key);
            }
        }
    }
    chunks.retain(|(key, _)| !unread.contains(key));
    if stored.is_empty() {
        return unread;
    }
    let mut written = Uuids::default();
    if stored.keys().any(|key| !held.contains(key)) {
        for (key, tags) in chunks.iter() {
            if skipped(*key) || (held.contains(key) && merge_keys.contains(key)) {
                continue;
            }
            for tag in tags {
                collect_tag_uuids(tag, &mut written);
            }
        }
    }
    for (key, tags) in chunks {
        if let Some(record) = stored.remove(key) {
            // A write to another region file can fail independently.
            let mut merged = if held.contains(key) {
                let mut local = Uuids::default();
                for tag in tags.iter() {
                    collect_tag_uuids(tag, &mut local);
                }
                without(record, &local)
            } else {
                for tree in &record {
                    if overlaps(tree, &written) {
                        originals.entry(*key).or_default().push(tree.clone());
                    }
                }
                without(record, &written)
            };
            merged.append(tags);
            *tags = merged;
        }
    }
    unread
}

/// The `stored` entities that are none of `elsewhere`. Copies of one that is not stay as they are: a load takes the
/// first it can use (`uuid_admission_refused`), and which that is can't be told here.
///
/// Whoever rode an entity that is taken out stays, as an entity of its own with its own riders: vanilla saves a
/// rider's `Pos` in the world, not on its vehicle, and a vehicle that goes away only makes its riders get off
/// (`Entity.setRemoved`). An entity whose UUID does not read is kept.
fn without(stored: Vec<Tag>, elsewhere: &Uuids) -> Vec<Tag> {
    let mut out = Vec::with_capacity(stored.len());
    for tree in stored {
        let mut got_off = Vec::new();
        out.extend(rest_of(tree, elsewhere, &mut got_off));
        out.append(&mut got_off);
    }
    out
}

/// What is left of `tree` with its root, if that stays. The riders of those who do not are added to `got_off`.
fn rest_of(mut tree: Tag, elsewhere: &Uuids, got_off: &mut Vec<Tag>) -> Option<Tag> {
    let kept = entity_nbt::uuid(&tree).is_none_or(|uuid| !elsewhere.contains(&uuid));
    for &key in entity_nbt::rider_keys(&tree) {
        if let Tag::Compound(c) = &mut tree
            && let Some(Tag::List(riders)) = c.get_mut(&key.into())
            && !riders.is_empty()
        {
            let mut rest = Vec::with_capacity(riders.len());
            for rider in std::mem::take(riders) {
                rest.extend(rest_of(rider, elsewhere, got_off));
            }
            if !kept {
                got_off.append(&mut rest);
            } else if rest.is_empty() {
                c.remove(&key.into());
            } else {
                *riders = rest;
            }
        }
    }
    kept.then_some(tree)
}

impl Game<'_> {
    /// Whoever is not in the level yet of `tag`, the saved tree of a mod's entity, as [`without`] leaves them. `None`
    /// when nobody of the tree is in the level, or its type is not registered: then it loads as it is.
    pub(super) fn rest_of_general_tree(
        &self,
        tag: &Tag,
        data: &mut entity_nbt::EntityData,
    ) -> Option<Vec<Tag>> {
        let kind = entity_nbt::kind(tag)?;
        crate::game::general::general_type_catalog().slot(&kind)?;
        let mut live = Uuids::default();
        collect_tag_uuids(tag, &mut live);
        live.retain(|&uuid| self.uuid_admission_refused(Some(uuid)));
        (!live.is_empty()).then(|| {
            data.reorder_anonymous([std::slice::from_ref(tag)], |[trees]| without(trees, &live));
            without(vec![tag.clone()], &live)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HORSE: i32 = 1;
    const ZOMBIE: i32 = 2;
    const CHICKEN: i32 = 3;
    const COW: i32 = 4;

    /// A stored entity, with a field this code knows nothing of.
    fn entity(n: i32, riders: Vec<Tag>) -> Tag {
        let mut tag = Tag::compound([
            ("UUID", Tag::IntArray(vec![0, 0, 0, n])),
            ("kept", Tag::Int(n * 10)),
        ]);
        if let Tag::Compound(c) = &mut tag
            && !riders.is_empty()
        {
            c.insert("Passengers".into(), Tag::List(riders));
        }
        tag
    }

    /// A cow by itself, and a chicken on a zombie on a horse.
    fn record() -> Vec<Tag> {
        let zombie = entity(ZOMBIE, vec![entity(CHICKEN, vec![])]);
        vec![entity(COW, vec![]), entity(HORSE, vec![zombie])]
    }

    fn record_without(elsewhere: &[i32]) -> Vec<Tag> {
        without(record(), &elsewhere.iter().map(|&n| [0, 0, 0, n]).collect())
    }

    #[test]
    fn a_rider_that_moved_on_leaves_its_vehicles_stored() {
        let horse = entity(HORSE, vec![entity(ZOMBIE, vec![])]);
        assert_eq!(record_without(&[CHICKEN]), [entity(COW, vec![]), horse]);
    }

    #[test]
    fn a_vehicle_that_moved_on_leaves_its_riders_stored() {
        let zombie = entity(ZOMBIE, vec![entity(CHICKEN, vec![])]);
        assert_eq!(record_without(&[HORSE]), [entity(COW, vec![]), zombie]);
    }

    #[test]
    fn the_middle_of_a_stack_that_moved_on_leaves_the_other_two_stored() {
        assert_eq!(
            record_without(&[ZOMBIE]),
            [COW, HORSE, CHICKEN].map(|n| entity(n, vec![]))
        );
        // The chicken still rides the zombie, elsewhere.
        assert_eq!(
            record_without(&[ZOMBIE, CHICKEN]),
            [COW, HORSE].map(|n| entity(n, vec![]))
        );
    }

    /// A mod's entity keeps the mobs riding it in a list of their own.
    #[test]
    fn whoever_rode_a_mods_entity_is_told_apart_from_it() {
        let robot = |riders: Vec<Tag>| {
            let mut robot = entity(HORSE, vec![]);
            if let Tag::Compound(c) = &mut robot {
                c.insert("id".into(), Tag::String("mymod:robot".into()));
                if !riders.is_empty() {
                    c.insert("HorizonMobPassengers".into(), Tag::List(riders));
                }
            }
            robot
        };
        let zombie = entity(ZOMBIE, vec![entity(CHICKEN, vec![])]);
        let ridden = robot(vec![zombie.clone(), entity(COW, vec![])]);
        let rest = |gone: &[i32]| {
            let gone = gone.iter().map(|&n| [0, 0, 0, n]).collect();
            without(vec![ridden.clone()], &gone)
        };
        assert_eq!(rest(&[HORSE]), [zombie, entity(COW, vec![])]);
        assert_eq!(
            rest(&[ZOMBIE]),
            [robot(vec![entity(COW, vec![])]), entity(CHICKEN, vec![])]
        );
        assert_eq!(rest(&[ZOMBIE, CHICKEN, COW]), [robot(vec![])]);
    }

    #[test]
    fn a_record_nobody_left_stays_as_it_is() {
        assert_eq!(record_without(&[]), record());
        assert_eq!(record_without(&[99]), record());
        let mut no_uuid = record();
        no_uuid.push(Tag::compound([("kept", Tag::Int(1))]));
        no_uuid.push(Tag::compound([("Passengers", Tag::List(vec![]))]));
        assert_eq!(without(no_uuid.clone(), &Uuids::default()), no_uuid);
    }

    #[test]
    fn stored_copies_of_one_that_is_not_written_all_stay() {
        let mut twice = record();
        twice.push(entity(ZOMBIE, vec![]));
        assert_eq!(without(twice.clone(), &Uuids::default()), twice);
        // The same in two records of one save, which writes somebody else in both chunks.
        let live = [(A, 98), (B, 99)].map(|(key, n)| (key, vec![entity(n, vec![])]));
        let stored = [(A, record()), (B, twice.clone())];
        let disk = saved(&stored, &live, None, false);
        for ((key, mut expected), (_, new)) in stored.into_iter().zip(live) {
            expected.extend(new);
            assert_eq!(disk[&key], expected);
        }
    }

    const A: ChunkKey = (0, 0);
    const B: ChunkKey = (9, 0);

    /// Saves `live` over `stored`, where the record of a chunk of `broken` does not read: what is in the save then.
    /// B is a chunk the level holds when `b_held`.
    fn saved(
        stored: &[(ChunkKey, Vec<Tag>)],
        live: &[(ChunkKey, Vec<Tag>)],
        broken: Option<ChunkKey>,
        b_held: bool,
    ) -> HashMap<ChunkKey, Vec<Tag>> {
        let mut disk: HashMap<_, _> = stored.iter().cloned().collect();
        let mut chunks = live.to_vec();
        let (unheld, held) = if b_held {
            (HashSet::from([A]), HashSet::from([B]))
        } else {
            (HashSet::from([A, B]), HashSet::new())
        };
        merge(
            &mut chunks,
            &unheld,
            &held,
            |key| {
                if broken == Some(key) {
                    return Err("unreadable".into());
                }
                Ok(disk.get(&key).cloned().unwrap_or_default())
            },
            |key| broken == Some(key),
            &mut HashMap::new(),
        );
        disk.extend(chunks.into_iter().filter(|(key, _)| broken != Some(*key)));
        disk
    }

    #[test]
    fn a_repaired_column_is_merged_separately() {
        let cow = entity(COW, vec![]);
        let horse = entity(HORSE, vec![]);
        let mut chunks = vec![(A, vec![horse.clone()]), (B, vec![cow.clone()])];
        let failed = merge(
            &mut chunks,
            &HashSet::from([A, B]),
            &HashSet::from([B]),
            |key| Ok(if key == A { vec![cow.clone()] } else { vec![] }),
            |_| false,
            &mut HashMap::new(),
        );
        assert!(failed.is_empty());
        assert_eq!(chunks[0], (A, vec![cow, horse]));
    }

    /// The zombie on the horse in A; one of them is back in A at the stop, the other one in B.
    #[test]
    fn whoever_is_written_in_another_chunk_leaves_the_record_too() {
        let ridden = vec![
            entity(COW, vec![]),
            entity(HORSE, vec![entity(ZOMBIE, vec![])]),
        ];
        for b_held in [false, true] {
            for (back, away) in [(HORSE, ZOMBIE), (ZOMBIE, HORSE)] {
                let live = [
                    (A, vec![entity(back, vec![])]),
                    (B, vec![entity(away, vec![])]),
                ];
                let disk = saved(&[(A, ridden.clone())], &live, None, b_held);
                assert_eq!(disk[&A], [COW, back].map(|n| entity(n, vec![])));
                assert_eq!(disk[&B], [entity(away, vec![])]);
            }
        }
    }

    #[test]
    fn whoever_is_in_a_chunk_that_is_not_written_stays_in_the_record() {
        let ridden = vec![entity(HORSE, vec![entity(ZOMBIE, vec![])])];
        let live = [
            (A, vec![entity(HORSE, vec![])]),
            (B, vec![entity(ZOMBIE, vec![])]),
        ];
        for b_held in [false, true] {
            let disk = saved(&[(A, ridden.clone())], &live, Some(B), b_held);
            assert_eq!(disk[&A], [ZOMBIE, HORSE].map(|n| entity(n, vec![])));
        }
    }
}
