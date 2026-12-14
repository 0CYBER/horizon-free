//! A synced registry entry carries its holder sets in vanilla's forms: a pack
//! enchantment's NeoForge set objects (`neoforge:or`...) are resolved to the
//! id list a vanilla client decodes. A list too large for the client to read
//! (`neoforge:any` over a modpack's items) goes as a tag of its own instead.
use serde_json::Value;
type Entries = Vec<((String, String), Value, bool)>;

/// A tag the server makes for a resolved set too large to send as a list: (registry, tag
/// name, member ids). It goes out with the registries' tags (`ClientboundUpdateTagsPacket`).
pub(super) type BoundTag = (String, String, Vec<String>);

/// The namespace of the tags made for resolved sets.
const BOUND_TAG_NAMESPACE: &str = "horizon";

/// Bind objects against the same complete defaults and ordered tags as gameplay.
/// A bound entry that a client could not read under vanilla's network NBT quota
/// (`ByteBufCodecs.TAG`, `NbtAccounter.defaultQuota`) names its resolved sets as tags,
/// which `HolderSetCodec` decodes as `#tag` like any vanilla enchantment's; those tags are
/// returned for the tag sync.
pub(super) fn expand_enchantments(
    entries: &mut Entries,
    resources: &std::path::Path,
    overlay: &horizon_world::loot::PackOverlay,
    defaults: &horizon_world::item_defaults::ItemDefaults,
) -> Result<Vec<BoundTag>, String> {
    use crate::enchant::HolderSetBinding;
    if !entries
        .iter()
        .any(|(_, value, _)| HolderSetBinding::needed(value))
    {
        return Ok(Vec::new());
    }
    let enchantments = entries
        .iter()
        .map(|((ns, path), _, _)| format!("{ns}:{path}"))
        .collect();
    let binding = HolderSetBinding::load(resources, overlay, defaults, enchantments)
        .map_err(|e| e.to_string())?;
    let mut tags = Vec::new();
    for ((ns, path), value, _) in entries {
        let bound: Vec<&str> = ["supported_items", "primary_items", "exclusive_set"]
            .into_iter()
            .filter(|field| value[*field].is_object())
            .collect();
        binding
            .bind(&format!("{ns}:{path}"), value)
            .map_err(|e| e.to_string())?;
        if bound.is_empty() || client_reads(&super::json_to_nbt(value)) {
            continue;
        }
        for field in bound {
            let registry = match field {
                "exclusive_set" => "minecraft:enchantment",
                _ => "minecraft:item",
            };
            let name = format!("{BOUND_TAG_NAMESPACE}:enchantment/{ns}/{path}/{field}");
            let members = match value[field].take() {
                Value::Array(ids) => ids
                    .into_iter()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            };
            value[field] = Value::String(format!("#{name}"));
            tags.push((registry.to_owned(), name, members));
        }
    }
    Ok(tags)
}

/// Whether a client reads `tag` as network NBT: written within the network limits, then read
/// back under vanilla's 2 MiB `NbtAccounter` heap quota.
fn client_reads(tag: &horizon_core::nbt::Tag) -> bool {
    horizon_core::nbt::write_network(tag, horizon_core::nbt::Limits::network())
        .ok()
        .is_some_and(|bytes| horizon_core::nbt::Tag::from_network_bytes(&bytes, None).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_set_object_reaches_clients_as_ids_and_plain_forms_are_untouched() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("items.json"),
            json!({"minecraft:stick": {}, "minecraft:iron_sword": {}, "test:custom": {}})
                .to_string(),
        )
        .unwrap();
        let files = vec![(
            "tags/minecraft:item/swords".to_owned(),
            vec![
                json!({"values": ["test:custom", "minecraft:iron_sword"]})
                    .to_string()
                    .into_bytes(),
            ],
        )];
        let overlay = horizon_world::loot::PackOverlay {
            conditions: &horizon_world::conditions::LoadConditions::vanilla(),
            files: &files,
            hidden: &[],
        };
        let mut entries = vec![
            (
                ("test".to_owned(), "sticky".to_owned()),
                json!({"supported_items": {"type": "neoforge:or",
                    "values": ["#minecraft:swords", "minecraft:stick"]},
                    "primary_items": {"type": "neoforge:any"},
                    "exclusive_set": {"type": "neoforge:any"}}),
                true,
            ),
            (
                ("test".to_owned(), "plain".to_owned()),
                json!({"supported_items": "#minecraft:swords"}),
                true,
            ),
        ];
        let defaults = horizon_world::item_defaults::read(root.path()).unwrap();
        expand_enchantments(&mut entries, root.path(), &overlay, &defaults).unwrap();
        assert_eq!(
            entries[0].1["supported_items"],
            json!(["test:custom", "minecraft:iron_sword", "minecraft:stick"])
        );
        assert_eq!(
            entries[0].1["primary_items"],
            json!(["minecraft:iron_sword", "minecraft:stick", "test:custom"])
        );
        assert_eq!(
            entries[0].1["exclusive_set"],
            json!(["test:plain", "test:sticky"])
        );
        assert_eq!(entries[1].1["supported_items"], json!("#minecraft:swords"));
    }

    /// `neoforge:any` over a modpack's items resolves to a list past what a client reads under
    /// vanilla's 2 MiB network quota (54,000 items came to 2.49 MB in one pack): the
    /// entry names a tag of its own instead, and the tag holds the resolved items.
    #[test]
    fn a_set_past_the_network_quota_goes_as_a_tag() {
        let root = tempfile::tempdir().unwrap();
        let items: serde_json::Map<String, Value> = (0..25_000)
            .map(|i| (format!("test:a_rather_long_item_name_{i:05}"), json!({})))
            .collect();
        std::fs::write(
            root.path().join("items.json"),
            Value::Object(items).to_string(),
        )
        .unwrap();
        let overlay = horizon_world::loot::PackOverlay {
            conditions: &horizon_world::conditions::LoadConditions::vanilla(),
            files: &[],
            hidden: &[],
        };
        let mut entries = vec![(
            ("test".to_owned(), "wide".to_owned()),
            json!({"description": "x", "supported_items": {"type": "neoforge:any"}}),
            true,
        )];
        let defaults = horizon_world::item_defaults::read(root.path()).unwrap();
        let bound = expand_enchantments(&mut entries, root.path(), &overlay, &defaults).unwrap();
        let name = "horizon:enchantment/test/wide/supported_items";
        assert_eq!(entries[0].1["supported_items"], json!(format!("#{name}")));
        assert!(client_reads(&super::super::json_to_nbt(&entries[0].1)));
        let [(registry, tag, members)] = bound.as_slice() else {
            panic!("one tag: {bound:?}")
        };
        assert_eq!(
            (registry.as_str(), tag.as_str(), members.len()),
            ("minecraft:item", name, 25_000)
        );

        let dynamic = horizon_protocol::registry::Dynamic {
            registries: std::collections::HashMap::from([(
                "minecraft:item".to_owned(),
                members.iter().rev().map(|m| (m.clone(), None)).collect(),
            )]),
            ..Default::default()
        };
        let mut tags = horizon_protocol::packets::configuration::UpdateTags {
            registries: Vec::new(),
        };
        super::super::SyncData::merge_bound_tags(
            &mut tags,
            &horizon_protocol::registry::Builtin::default(),
            &dynamic,
            &bound,
        );
        let sent = &tags.registries[0];
        assert_eq!(
            (sent.registry.as_str(), sent.tags[0].name.as_str()),
            ("minecraft:item", name)
        );
        assert_eq!(sent.tags[0].ids.len(), 25_000);
        assert_eq!(
            sent.tags[0].ids[0], 24_999,
            "members go by their network ids"
        );
    }
}
