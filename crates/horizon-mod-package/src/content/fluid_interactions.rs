//! Fluid reactions a mod declares, one per file in `data/<id>/horizon/fluid_interaction/`.
use super::namespaced_id;
use serde::Deserialize;

/// Which cell of the two that touch changes.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FluidContact {
    /// The other block is beside or above the source fluid, whose own block changes.
    Side,
    /// The other block is below the source fluid and changes.
    Down,
}

/// What `source` makes of a fluid or a block it touches, as lava makes stone of water.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FluidInteraction {
    /// The fluid that reacts, vanilla's or a mod's, still or flowing.
    pub source: String,
    pub contact: FluidContact,
    /// The fluid it touches, still or flowing. Either this or `block`.
    pub fluid: Option<String>,
    /// The block it touches, in any state.
    pub block: Option<String>,
    /// The block the changed cell becomes, in its default state.
    pub result: String,
    /// What a side reaction makes where the source fluid flows, `result` when unset.
    pub flowing_result: Option<String>,
}

const VANILLA_FLUIDS: [&str; 2] = ["minecraft:water", "minecraft:lava"];

impl FluidInteraction {
    pub fn check(&self) -> Result<(), String> {
        let ids = [
            ("source", Some(&self.source)),
            ("fluid", self.fluid.as_ref()),
            ("block", self.block.as_ref()),
            ("result", Some(&self.result)),
            ("flowing_result", self.flowing_result.as_ref()),
        ];
        for (field, id) in ids {
            if id.is_some_and(|id| !namespaced_id(id)) {
                return Err(format!(
                    "{field} is a namespaced identifier (namespace:path)"
                ));
            }
        }
        if self.fluid.is_some() == self.block.is_some() {
            return Err("name either a fluid or a block it touches".into());
        }
        if self.fluid.as_ref() == Some(&self.source) {
            return Err("a fluid does not react with itself".into());
        }
        if self.contact == FluidContact::Down {
            if self.block.as_ref() == Some(&self.result) {
                return Err("result is the block it already is".into());
            }
            if self.flowing_result.is_some() {
                return Err("flowing_result is for a side reaction".into());
            }
        }
        if self.reserved() {
            return Err(format!(
                "{} with {} is vanilla's own reaction",
                self.source,
                self.with()
            ));
        }
        Ok(())
    }

    /// Between water and lava, and of either beside blue ice, vanilla decides.
    fn reserved(&self) -> bool {
        let vanilla = |id: &str| VANILLA_FLUIDS.contains(&id);
        vanilla(&self.source)
            && (vanilla(self.with())
                || self.contact == FluidContact::Side && self.with() == "minecraft:blue_ice")
    }

    fn with(&self) -> &str {
        self.fluid
            .as_deref()
            .or(self.block.as_deref())
            .unwrap_or_default()
    }

    /// Why the two can't both load: the same contact would have two answers.
    pub fn clash(&self, other: &Self) -> Option<String> {
        (self.source == other.source
            && self.contact == other.contact
            && self.fluid == other.fluid
            && self.block == other.block)
            .then(|| {
                format!(
                    "the reaction of {} with {} is declared twice",
                    self.source,
                    self.with()
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{MANIFEST_TEXT, hmod};
    use super::*;

    fn read(rules: &[&str]) -> Result<Vec<FluidInteraction>, String> {
        let names: Vec<_> = (0..rules.len())
            .map(|i| format!("data/ruby/horizon/fluid_interaction/r{i}.json"))
            .collect();
        let files: Vec<(&str, &[u8])> = names
            .iter()
            .zip(rules)
            .map(|(name, rule)| (name.as_str(), rule.as_bytes()))
            .collect();
        hmod("fluid-interactions", MANIFEST_TEXT, &files).map(|c| c.fluid_interactions)
    }

    #[test]
    fn declared_reactions_load_and_unclear_or_vanilla_ones_are_refused() {
        let lava_oil = r#"{"source":"minecraft:lava","contact":"side","fluid":"ruby:oil","result":"minecraft:obsidian","flowing_result":"ruby:slag"}"#;
        let oil_ice = r#"{"source":"ruby:oil","contact":"down","block":"minecraft:blue_ice","result":"ruby:tar"}"#;
        let oil_lava = r#"{"source":"ruby:oil","contact":"side","fluid":"minecraft:lava","result":"ruby:tar"}"#;
        // Beside stone the fluid itself turns to stone; below, stone to stone is nothing.
        let oil_stone = r#"{"source":"ruby:oil","contact":"side","block":"minecraft:stone","result":"minecraft:stone"}"#;
        let rules = read(&[lava_oil, oil_ice, oil_lava, oil_stone]).unwrap();
        assert_eq!(
            rules[0],
            FluidInteraction {
                source: "minecraft:lava".into(),
                contact: FluidContact::Side,
                fluid: Some("ruby:oil".into()),
                block: None,
                result: "minecraft:obsidian".into(),
                flowing_result: Some("ruby:slag".into()),
            }
        );
        assert_eq!(rules[1].contact, FluidContact::Down);

        let other_result = lava_oil.replace("minecraft:obsidian", "minecraft:stone");
        let twice = read(&[lava_oil, &other_result]).unwrap_err();
        assert!(twice.contains("declared twice"), "{twice}");

        for (fields, why) in [
            (
                r#""source":"minecraft:lava","contact":"side","fluid":"minecraft:water""#,
                "vanilla's own",
            ),
            (
                r#""source":"minecraft:lava","contact":"down","fluid":"minecraft:water""#,
                "vanilla's own",
            ),
            (
                r#""source":"minecraft:lava","contact":"side","block":"minecraft:blue_ice""#,
                "vanilla's own",
            ),
            (
                r#""source":"minecraft:water","contact":"side","block":"minecraft:blue_ice""#,
                "vanilla's own",
            ),
            (
                r#""source":"ruby:oil","contact":"side""#,
                "either a fluid or a block",
            ),
            (
                r#""source":"ruby:oil","contact":"side","fluid":"a:b","block":"a:c""#,
                "either a fluid or a block",
            ),
            (
                r#""source":"ruby:oil","contact":"side","fluid":"ruby:oil""#,
                "with itself",
            ),
            (
                r#""source":"ruby:oil","contact":"down","block":"ruby:tar""#,
                "already is",
            ),
            (
                r#""source":"ruby:oil","contact":"down","fluid":"a:b","flowing_result":"a:c""#,
                "side reaction",
            ),
            (
                r#""source":"oil","contact":"side","fluid":"a:b""#,
                "namespaced",
            ),
            (
                r#""source":"ruby:oil","contact":"up","fluid":"a:b""#,
                "unknown variant",
            ),
        ] {
            let refused = read(&[&format!(r#"{{{fields},"result":"ruby:tar"}}"#)]).unwrap_err();
            assert!(refused.contains(why), "{fields}: {refused}");
        }
    }
}
