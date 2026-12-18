use super::{Entry, TagLayers};
use std::{borrow::Cow, collections::HashMap};

impl TagLayers {
    /// `TagLoader.build`: resolve one registry's layered tags once, in
    /// dependency order (`DependencySorter.orderByDependencies`, which uses
    /// `isCyclic` to avoid cycle-closing edges). `TagLoader.tryBuildTag`
    /// fails a tag when one of its entries is missing and required
    /// (`TagEntry.build` returns `!required`): a `#tag` that isn't defined or
    /// failed itself, or an element `known` doesn't have
    /// (`ElementLookup.fromFrozenRegistry`). `TagLoader.build` publishes only
    /// the tags that built, so a failed tag is omitted here, as the registry
    /// binds it after the reload; a tag that built empty stays, with no
    /// members. A missing optional entry adds nothing, and a removal never
    /// fails its tag.
    ///
    /// The sorter adds required edges first, then optional ones, each only
    /// when it would not close a cycle (`addDependencyIfNotCyclic`), and
    /// builds in postorder, so a required `#tag` whose target was not
    /// published before it fails its tag, while an optional (or removal)
    /// reference to a not-yet-built tag just adds/removes nothing. A cycle
    /// through optional or removal references therefore publishes its tags,
    /// truncated at the dropped back-edges; only a cycle through required
    /// references fails every tag on it, whose required dependents then
    /// fail in turn. Admission mirrors `DependencySorter.isCyclic` and
    /// `worldgen::tags`: a visited-set DFS per candidate edge.
    ///
    /// The build traversal is O(V + E), plus the work of applying members
    /// in entry order for successfully built tags.
    pub fn resolve_all(
        raw: HashMap<String, Self>,
        known: impl Fn(&str) -> bool,
    ) -> HashMap<String, Vec<String>> {
        let (names, layers): (Vec<_>, Vec<_>) = raw.into_iter().unzip();
        let index: HashMap<_, _> = names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.as_str(), i))
            .collect();
        // `DependencySorter.orderByDependencies`: required (non-removal)
        // edges are admitted for every tag before any optional or removal
        // edge is considered, each only when the target does not already
        // reach the source through admitted edges. Dropping exactly the
        // cycle-closing edges keeps every other ordering constraint, so an
        // optional ring retains a spanning chain instead of no edges.
        let mut admitted: Vec<Vec<usize>> = vec![Vec::new(); names.len()];
        for mandatory in [true, false] {
            for (tag, layer) in layers.iter().enumerate() {
                for entry in &layer.0 {
                    if (entry.required && !entry.remove) != mandatory {
                        continue;
                    }
                    let Some(child) = entry
                        .id
                        .strip_prefix('#')
                        .and_then(|name| index.get(name).copied())
                    else {
                        continue;
                    };
                    if !admitted[tag].contains(&child) && !reaches(&admitted, child, tag) {
                        admitted[tag].push(child);
                    }
                }
            }
        }
        let mut seen = vec![false; names.len()];
        let order = postorder(0..names.len(), &admitted, |tag| {
            !std::mem::replace(&mut seen[tag], true)
        });

        let mut resolved = vec![Vec::<String>::new(); names.len()];
        let mut failed = vec![false; names.len()];
        let mut built = vec![false; names.len()];
        for tag in order {
            let missing: Vec<&str> = layers[tag]
                .0
                .iter()
                .filter(|entry| entry.required && !entry.remove)
                .map(|Entry { id, .. }| id.as_str())
                .filter(|id| match id.strip_prefix('#') {
                    Some(name) => index
                        .get(name)
                        .is_none_or(|&child| child == tag || !built[child]),
                    None => !known(id),
                })
                .collect();
            if !missing.is_empty() {
                log::error!(
                    "Couldn't load tag {} as it is missing following references: {}",
                    names[tag],
                    missing.join(", ")
                );
                failed[tag] = true;
                continue;
            }
            resolved[tag] = layers[tag].build_ordered(
                |name| {
                    let members = index
                        .get(name)
                        .map_or(&[][..], |&id| resolved[id].as_slice());
                    members.iter().map(|id| Cow::Borrowed(id.as_str()))
                },
                &known,
            );
            built[tag] = true;
        }

        names
            .into_iter()
            .zip(resolved)
            .zip(failed)
            .filter_map(|((name, members), failed)| (!failed).then_some((name, members)))
            .collect()
    }
}

/// `DependencySorter.isCyclic`: whether `target` is reachable from `from`
/// through admitted dependency edges.
fn reaches(edges: &[Vec<usize>], from: usize, target: usize) -> bool {
    let mut visited = vec![false; edges.len()];
    let mut pending = vec![from];
    visited[from] = true;
    while let Some(tag) = pending.pop() {
        #[cfg(test)]
        super::work_budget::check_step();
        for &child in &edges[tag] {
            if child == target {
                return true;
            }
            if !visited[child] {
                visited[child] = true;
                pending.push(child);
            }
        }
    }
    false
}

fn postorder(
    roots: impl IntoIterator<Item = usize>,
    edges: &[Vec<usize>],
    mut enter: impl FnMut(usize) -> bool,
) -> Vec<usize> {
    enum Step {
        Enter(usize),
        Exit(usize),
    }

    let mut order = Vec::new();
    let mut pending = Vec::new();
    for root in roots {
        pending.push(Step::Enter(root));
        while let Some(step) = pending.pop() {
            #[cfg(test)]
            super::work_budget::check_step();
            match step {
                Step::Enter(tag) if enter(tag) => {
                    pending.push(Step::Exit(tag));
                    pending.extend(edges[tag].iter().rev().copied().map(Step::Enter));
                }
                Step::Exit(tag) => order.push(tag),
                Step::Enter(_) => {}
            }
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tag_layers::work_budget;
    use serde_json::{Value, json};

    fn layers(values: Value) -> TagLayers {
        TagLayers::from_file(&json!({"values": values}))
    }

    #[test]
    fn cycle_rejects_its_tags_and_dependents_but_keeps_unrelated_tags() {
        let resolved = TagLayers::resolve_all(
            HashMap::from([
                (
                    "minecraft:a".into(),
                    layers(json!(["minecraft:stick", "#b"])),
                ),
                (
                    "minecraft:b".into(),
                    layers(json!(["minecraft:dirt", "#a"])),
                ),
                (
                    "minecraft:c".into(),
                    layers(json!(["minecraft:apple", "#a"])),
                ),
                ("minecraft:d".into(), layers(json!(["minecraft:stone"]))),
                (
                    "minecraft:e".into(),
                    layers(json!(["minecraft:sand", "#c"])),
                ),
            ]),
            |_| true,
        );
        for id in ["minecraft:a", "minecraft:b", "minecraft:c", "minecraft:e"] {
            assert!(!resolved.contains_key(id), "{id}");
        }
        assert_eq!(resolved["minecraft:d"], ["minecraft:stone"]);
    }

    #[test]
    fn optional_only_cycle_builds_truncated_tags() {
        let resolved = TagLayers::resolve_all(
            HashMap::from([
                (
                    "minecraft:a".into(),
                    layers(json!([
                        "minecraft:stick",
                        {"id": "#minecraft:b", "required": false}
                    ])),
                ),
                (
                    "minecraft:b".into(),
                    layers(json!([
                        "minecraft:dirt",
                        {"id": "#minecraft:a", "required": false}
                    ])),
                ),
                (
                    "minecraft:c".into(),
                    layers(json!(["minecraft:apple", "#minecraft:a"])),
                ),
            ]),
            |_| true,
        );
        // Neither tag fails: the sorter drops whichever optional edge would
        // close the cycle, so one tag builds before the other and expands
        // nothing for the back-reference, the other expands the first.
        let a = &resolved["minecraft:a"];
        let b = &resolved["minecraft:b"];
        assert!(a.contains(&"minecraft:stick".to_string()), "{a:?}");
        assert!(b.contains(&"minecraft:dirt".to_string()), "{b:?}");
        assert_ne!(
            a.contains(&"minecraft:dirt".to_string()),
            b.contains(&"minecraft:stick".to_string()),
            "exactly one tag is truncated: a={a:?} b={b:?}"
        );
        // A required dependent of a cycle member still resolves.
        let c = &resolved["minecraft:c"];
        assert!(c.contains(&"minecraft:apple".to_string()), "{c:?}");
        assert!(c.contains(&"minecraft:stick".to_string()), "{c:?}");
        assert_eq!(
            c.contains(&"minecraft:dirt".to_string()),
            a.contains(&"minecraft:dirt".to_string()),
            "c expands a as published: c={c:?} a={a:?}"
        );
    }

    #[test]
    fn optional_three_tag_ring_keeps_the_chain_the_sorter_retains() {
        // `a -> b -> c -> a`, all optional. The sorter drops exactly one
        // ring edge (whichever `HashMap` order offers last), retaining a
        // chain, so the published sizes are 1, 2 and 3 members: the first
        // tag built expands nothing, the last expands everything.
        let resolved = TagLayers::resolve_all(
            HashMap::from([
                (
                    "minecraft:a".into(),
                    layers(json!([
                        "minecraft:stick",
                        {"id": "#minecraft:b", "required": false}
                    ])),
                ),
                (
                    "minecraft:b".into(),
                    layers(json!([
                        "minecraft:dirt",
                        {"id": "#minecraft:c", "required": false}
                    ])),
                ),
                (
                    "minecraft:c".into(),
                    layers(json!([
                        "minecraft:apple",
                        {"id": "#minecraft:a", "required": false}
                    ])),
                ),
            ]),
            |_| true,
        );
        let own_element = |tag: &str| match tag {
            "minecraft:a" => "minecraft:stick",
            "minecraft:b" => "minecraft:dirt",
            _ => "minecraft:apple",
        };
        let tags = ["minecraft:a", "minecraft:b", "minecraft:c"];
        for tag in tags {
            assert!(
                resolved[tag].contains(&own_element(tag).to_string()),
                "{tag}: {:?}",
                resolved[tag]
            );
        }
        let mut sizes: Vec<usize> = tags.iter().map(|tag| resolved[*tag].len()).collect();
        sizes.sort_unstable();
        assert_eq!(sizes, [1, 2, 3], "{resolved:?}");
        let single = tags
            .iter()
            .copied()
            .find(|tag| resolved[*tag].len() == 1)
            .expect("one tag builds first");
        assert_eq!(
            resolved[single],
            [own_element(single).to_string()],
            "{resolved:?}"
        );
        let middle = tags
            .iter()
            .copied()
            .find(|tag| resolved[*tag].len() == 2)
            .expect("one tag builds second");
        assert!(
            resolved[middle].contains(&resolved[single][0]),
            "{resolved:?}"
        );
        let full = tags
            .iter()
            .copied()
            .find(|tag| resolved[*tag].len() == 3)
            .expect("one tag builds last");
        for tag in tags {
            assert!(
                resolved[full].contains(&own_element(tag).to_string()),
                "{resolved:?}"
            );
        }
    }

    #[test]
    fn required_three_ring_still_fails_every_tag() {
        // A cycle through required references only: the sorter drops one
        // required edge for ordering, the first-built tag then misses its
        // required reference to the unpublished next tag and fails, and
        // the failure cascades around the ring.
        let resolved = TagLayers::resolve_all(
            HashMap::from([
                (
                    "minecraft:a".into(),
                    layers(json!(["minecraft:stick", "#minecraft:b"])),
                ),
                (
                    "minecraft:b".into(),
                    layers(json!(["minecraft:dirt", "#minecraft:c"])),
                ),
                (
                    "minecraft:c".into(),
                    layers(json!(["minecraft:apple", "#minecraft:a"])),
                ),
            ]),
            |_| true,
        );
        assert!(resolved.is_empty(), "{resolved:?}");
    }

    #[test]
    fn mixed_required_optional_cycles_build_truncated_like_the_sorter() {
        // `#x` required, `#y` optional back to `#x`: `y` builds first and
        // its optional reference to the not-yet-built `x` adds nothing.
        let resolved = TagLayers::resolve_all(
            HashMap::from([
                (
                    "minecraft:x".into(),
                    layers(json!(["minecraft:stick", "#minecraft:y"])),
                ),
                (
                    "minecraft:y".into(),
                    layers(json!([
                        "minecraft:dirt",
                        {"id": "#minecraft:x", "required": false}
                    ])),
                ),
                (
                    "minecraft:p".into(),
                    layers(json!([
                        "minecraft:stone",
                        {"id": "#minecraft:q", "required": false}
                    ])),
                ),
                (
                    "minecraft:q".into(),
                    layers(json!(["minecraft:sand", "#minecraft:p"])),
                ),
            ]),
            |_| true,
        );
        assert_eq!(resolved["minecraft:y"], ["minecraft:dirt"]);
        assert_eq!(
            resolved["minecraft:x"],
            ["minecraft:stick", "minecraft:dirt"]
        );
        assert_eq!(resolved["minecraft:p"], ["minecraft:stone"]);
        assert_eq!(
            resolved["minecraft:q"],
            ["minecraft:sand", "minecraft:stone"]
        );
    }

    #[test]
    fn removal_only_cycle_builds_without_failing() {
        let mut a = layers(json!(["minecraft:stone", "minecraft:dirt"]));
        a.push(&json!({"values": [], "remove": ["#minecraft:b"]}));
        let mut b = layers(json!(["minecraft:dirt", "minecraft:apple"]));
        b.push(&json!({"values": [], "remove": ["#minecraft:a"]}));
        let resolved = TagLayers::resolve_all(
            HashMap::from([("minecraft:a".into(), a), ("minecraft:b".into(), b)]),
            |_| true,
        );
        // A removal never fails its tag: whichever builds second removes the
        // first tag's members from its own list, the first removes nothing.
        let a = &resolved["minecraft:a"];
        let b = &resolved["minecraft:b"];
        assert!(
            (a == &["minecraft:stone", "minecraft:dirt"] && b == &["minecraft:apple"])
                || (b == &["minecraft:dirt", "minecraft:apple"] && a == &["minecraft:stone"]),
            "a={a:?} b={b:?}"
        );
    }

    #[test]
    fn self_reference_rejects_its_tag() {
        let resolved = TagLayers::resolve_all(
            HashMap::from([(
                "minecraft:a".into(),
                layers(json!(["minecraft:stick", "#a"])),
            )]),
            |_| true,
        );
        assert!(!resolved.contains_key("minecraft:a"));
    }

    #[test]
    fn optional_missing_and_empty_references_contribute_no_members() {
        let resolved = TagLayers::resolve_all(
            HashMap::from([
                ("minecraft:empty".into(), layers(json!([]))),
                (
                    "minecraft:a".into(),
                    layers(json!([
                        "stick",
                        {"id": "#unknown", "required": false},
                        {"id": "not_an_item", "required": false},
                        "#empty",
                        "apple"
                    ])),
                ),
            ]),
            |id| id != "minecraft:not_an_item",
        );
        assert_eq!(
            resolved["minecraft:a"],
            ["minecraft:stick", "minecraft:apple"]
        );
        // A tag that built empty is still published, unlike a failed one.
        assert_eq!(resolved["minecraft:empty"], Vec::<String>::new());
    }

    #[test]
    fn missing_required_reference_fails_the_tag_and_tags_requiring_it() {
        let mut removes_missing = layers(json!(["stone"]));
        removes_missing.push(&json!({"values": [], "remove": ["not_a_block", "#typo"]}));
        let resolved = TagLayers::resolve_all(
            HashMap::from([
                (
                    "minecraft:mineable/pickaxe".into(),
                    layers(json!(["stone", "not_a_block"])),
                ),
                (
                    "minecraft:typo_ref".into(),
                    layers(json!(["dirt", "#typo"])),
                ),
                (
                    "minecraft:requires_failed".into(),
                    layers(json!(["dirt", "#mineable/pickaxe"])),
                ),
                (
                    "minecraft:optional_failed".into(),
                    layers(json!([
                        "dirt",
                        {"id": "#mineable/pickaxe", "required": false}
                    ])),
                ),
                ("minecraft:removes_missing".into(), removes_missing),
            ]),
            |id| id != "minecraft:not_a_block",
        );
        for id in [
            "minecraft:mineable/pickaxe",
            "minecraft:typo_ref",
            "minecraft:requires_failed",
        ] {
            assert!(!resolved.contains_key(id), "{id}");
        }
        assert_eq!(resolved["minecraft:optional_failed"], ["minecraft:dirt"]);
        assert_eq!(resolved["minecraft:removes_missing"], ["minecraft:stone"]);
    }

    #[test]
    fn dense_cycle_has_bounded_traversal_work() {
        const TAGS: usize = 128;
        let tags = (0..TAGS)
            .map(|tag| {
                let references: Vec<_> = (0..TAGS)
                    .filter(|&other| other != tag)
                    .map(|other| format!("#test:cycle/{other}"))
                    .chain(["stick".into()])
                    .collect();
                (format!("test:cycle/{tag}"), layers(json!(references)))
            })
            .collect();

        // Admission runs a visited-set DFS per candidate edge (at most
        // TAGS pops each, as in `worldgen::tags`), plus the postorder;
        // 2*TAGS^3 bounds both for this graph.
        let resolved = work_budget::with_limit(2 * TAGS * TAGS * TAGS, || {
            TagLayers::resolve_all(tags, |_| true)
        });
        assert!(resolved.is_empty());
    }

    #[test]
    fn deep_diamond_dag_has_linear_traversal_work() {
        const DEPTH: usize = 40;
        let mut tags = HashMap::new();
        for depth in 0..DEPTH {
            for side in ["left", "right"] {
                tags.insert(
                    format!("test:{side}/{depth}"),
                    layers(json!([format!("#test:join/{}", depth + 1)])),
                );
            }
            tags.insert(
                format!("test:join/{depth}"),
                layers(json!([
                    format!("#test:left/{depth}"),
                    format!("#test:right/{depth}")
                ])),
            );
        }
        tags.insert(
            format!("test:join/{DEPTH}"),
            layers(json!(["stick", "dirt"])),
        );

        // Admission DFS pops are bounded by one visited set per reference
        // (`4 * DEPTH` references, at most `tags.len()` pops each), plus
        // the postorder steps the old bound covered.
        let resolved = work_budget::with_limit((tags.len() + 4 * DEPTH) * tags.len(), || {
            TagLayers::resolve_all(tags, |_| true)
        });
        assert_eq!(
            resolved["test:join/0"],
            ["minecraft:stick", "minecraft:dirt"]
        );
    }
}
