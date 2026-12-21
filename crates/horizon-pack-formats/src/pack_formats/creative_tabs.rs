//! Polytone's creative tab modifiers (wiki "Creative Tab Modifiers") on the engine's
//! [`horizon_client_render::pack_hooks::TabModifier`].
use horizon_client_render::pack_hooks;
use horizon_polytone::creative_tabs::TabModifier;
use std::path::Path;

struct Modifier(TabModifier);

impl pack_hooks::TabModifier for Modifier {
    fn aims_at(&self, tab: &str) -> bool {
        self.0.targets.matches(tab, |_| false)
    }

    fn apply(&self, items: &mut Vec<String>, in_tag: &dyn Fn(&str, &str) -> bool) {
        self.0.apply(items, in_tag);
    }

    fn icon(&self) -> Option<&str> {
        self.0.icon.as_deref()
    }

    fn name(&self) -> Option<&serde_json::Value> {
        self.0.name.as_ref()
    }
}

/// The modifiers of the packs merged at `root`, in load order.
pub fn read(root: &Path) -> Vec<Box<dyn pack_hooks::TabModifier>> {
    TabModifier::read_all(root)
        .into_iter()
        .map(|m| Box::new(Modifier(m)) as _)
        .collect()
}

#[cfg(test)]
mod tests {
    use horizon_client_render::pack_hooks::PackFormats;
    use serde_json::json;

    #[test]
    fn the_formats_hook_reads_a_pack_modifier_as_an_engine_modifier() {
        let dir =
            std::env::temp_dir().join(format!("pack-formats-creative-tabs-{}", std::process::id()));
        let folder = dir.join("assets/demo/polytone/creative_tab_modifiers/nested");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("fight.json"),
            r#"{
                "targets": ["minecraft:combat"],
                "icon": {"id": "demo:star", "count": 1},
                "name": {"text": "Fight"},
                "removals": [{"type": "tag_match", "tag": "swords"}],
                "additions": [{"items": ["demo:stick"], "before": true, "predicate": {"type": "true"}}]
            }"#,
        )
        .unwrap();
        let modifiers = crate::pack_formats::Formats.creative_tab_modifiers(&dir);
        assert_eq!(modifiers.len(), 1);
        let m = &modifiers[0];
        assert!(m.aims_at("minecraft:combat"));
        assert!(!m.aims_at("minecraft:tools"));
        assert_eq!(m.icon(), Some("demo:star"));
        assert_eq!(m.name(), Some(&json!({"text": "Fight"})));
        let mut items: Vec<String> = ["demo:sword", "demo:apple"].map(String::from).into();
        m.apply(&mut items, &|item, tag| {
            tag == "minecraft:swords" && item == "demo:sword"
        });
        assert_eq!(items, ["demo:stick", "demo:apple"]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
