use super::LIVING_TEMPLATES;
use super::entity_sounds::EntitySounds;
use serde::Deserialize;
use std::collections::BTreeMap;

/// an entity type the mod adds: a copy of a vanilla template's. A thrown one
/// is thrown from `item` and drawn as it; a living one is its template's mob
/// with other `attributes`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EntityType {
    /// `<mod id>:<path>`.
    #[serde(skip)]
    pub id: String,
    /// one of [`super::ENTITY_TEMPLATES`]: a thrown projectile or a living
    /// mob, including every hostile mob template.
    pub template: String,
    /// Renderer shadow overrides; omitted values inherit the template.
    #[serde(default, deserialize_with = "deserialize_shadow")]
    pub shadow_radius: Option<f32>,
    #[serde(default, deserialize_with = "deserialize_shadow")]
    pub shadow_strength: Option<f32>,
    /// a thrown type's: one of the mod's own items, which throws it. A
    /// living type has none.
    #[serde(default)]
    pub item: Option<String>,
    /// a thrown type's: what a hit deals to an entity, as `thrown` damage.
    #[serde(default)]
    pub damage: f32,
    /// a living type's default attribute values that differ from its
    /// template's, by attribute id (`minecraft:max_health`): the template's
    /// own attributes only, checked against its row in `entity-types.json`
    /// when the content root builds.
    #[serde(default)]
    pub attributes: BTreeMap<String, f64>,
    /// passenger attachment points (`passenger_attachments`).
    #[serde(default, deserialize_with = "deserialize_passenger_attachments")]
    pub passenger_attachments: Vec<[f32; 3]>,
    /// Omitted slots inherit the template selection.
    #[serde(default)]
    pub sounds: EntitySounds,
    /// a living type's box width in blocks, given with `height` as
    /// `EntityType.Builder.sized(width, height)` takes them. Both omitted,
    /// the type keeps its template's box and eyes.
    #[serde(default, deserialize_with = "deserialize_width")]
    pub width: Option<f32>,
    /// a living type's box height in blocks, given with `width`. Its eyes are
    /// then vanilla's default for the box, `0.85 * height`.
    #[serde(default, deserialize_with = "deserialize_height")]
    pub height: Option<f32>,
    /// Whether a living type is allowed in Peaceful (`EntityType.isAllowedInPeaceful`).
    /// Omitted inherits the template's value; `null` and non-booleans are refused, and
    /// thrown types cannot set it.
    #[serde(default, deserialize_with = "deserialize_allowed_in_peaceful")]
    pub allowed_in_peaceful: Option<bool>,
    /// A living type's constant `Entity.isPushable` answer. Omitted inherits the template's rule.
    #[serde(default, deserialize_with = "deserialize_is_pushable")]
    pub is_pushable: Option<bool>,
    /// A living type can leave `LivingEntity.doPush` empty by setting this to false.
    #[serde(default, deserialize_with = "deserialize_do_push")]
    pub do_push: Option<bool>,
    /// Whether a living type is always a baby: `Mob.isBaby()` answers true
    /// whatever the mob's age. Omitted or false is not always a baby; `null`
    /// and non-booleans are refused, and thrown types cannot set it.
    #[serde(default, deserialize_with = "deserialize_baby")]
    pub baby: Option<bool>,
    /// A living type's experience reward multiplier (`getExperienceReward`),
    /// applied to the template's reward, truncated to an integer and capped at
    /// 1,000,000. Omitted is 1.0; finite and 0 or more. Thrown types cannot set
    /// it.
    #[serde(default, deserialize_with = "deserialize_experience_multiplier")]
    pub experience_multiplier: Option<f64>,
    /// Additional raid spawns for regular waves one through seven, followed
    /// by the bonus wave (whose number depends on the raid's difficulty).
    #[serde(default, deserialize_with = "deserialize_raid_waves")]
    pub raid_waves: Option<[u8; 8]>,
}

fn deserialize_raid_waves<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<[u8; 8]>, D::Error> {
    use serde::de::{Error, MapAccess, Visitor};

    struct Waves;
    impl<'de> Visitor<'de> for Waves {
        type Value = [u8; 8];

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a raid_waves object with wave numbers 1 through 7 or bonus")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut waves = [0; 8];
            while let Some(key) = map.next_key::<String>()? {
                let slot = match key.as_bytes() {
                    [n @ b'1'..=b'7'] => usize::from(n - b'1'),
                    b"bonus" => 7,
                    _ => {
                        return Err(A::Error::custom(format!(
                            "raid_waves key {key:?} must be 1 through 7 or bonus"
                        )));
                    }
                };
                if waves[slot] != 0 {
                    return Err(A::Error::custom(format!(
                        "duplicate raid_waves key {key:?}"
                    )));
                }
                let count = map
                    .next_value::<u8>()
                    .map_err(|e| A::Error::custom(format!("raid_waves[{key:?}]: {e}")))?;
                if !(1..=16).contains(&count) {
                    return Err(A::Error::custom(format!(
                        "raid_waves[{key:?}] must be 1 through 16"
                    )));
                }
                waves[slot] = count;
            }
            if waves == [0; 8] {
                return Err(A::Error::custom("raid_waves must name at least one wave"));
            }
            Ok(waves)
        }
    }
    d.deserialize_map(Waves).map(Some)
}

fn deserialize_passenger_attachments<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<[f32; 3]>, D::Error> {
    use serde_json::Value;
    match Value::deserialize(d)? {
        Value::Number(n) => Ok(vec![[0.0, n.as_f64().unwrap_or(0.0) as f32, 0.0]]),
        Value::Array(a) if a.len() == 3 && a.iter().all(|v| v.is_number()) => {
            let p = [
                a[0].as_f64().unwrap_or(0.0) as f32,
                a[1].as_f64().unwrap_or(0.0) as f32,
                a[2].as_f64().unwrap_or(0.0) as f32,
            ];
            Ok(vec![p])
        }
        Value::Array(a) => a
            .into_iter()
            .map(|v| match v {
                Value::Number(n) => Ok([0.0, n.as_f64().unwrap_or(0.0) as f32, 0.0]),
                Value::Array(coords) if coords.len() == 3 => Ok([
                    coords[0]
                        .as_f64()
                        .ok_or_else(|| serde::de::Error::custom("expected float"))?
                        as f32,
                    coords[1]
                        .as_f64()
                        .ok_or_else(|| serde::de::Error::custom("expected float"))?
                        as f32,
                    coords[2]
                        .as_f64()
                        .ok_or_else(|| serde::de::Error::custom("expected float"))?
                        as f32,
                ]),
                _ => Err(serde::de::Error::custom(
                    "expected attachment point [x, y, z] or height y",
                )),
            })
            .collect(),
        _ => Err(serde::de::Error::custom(
            "expected attachment point or list",
        )),
    }
}

impl EntityType {
    /// whether the type copies a living mob ([`LIVING_TEMPLATES`]).
    pub fn is_living(&self) -> bool {
        LIVING_TEMPLATES.contains(&self.template.as_str())
    }

    /// Only the vanilla subclasses of Raider can join a wave.
    pub(super) fn validate_raid_waves(&self, name: &str) -> Result<(), String> {
        if self.raid_waves.is_some()
            && !matches!(
                self.template.as_str(),
                "minecraft:pillager"
                    | "minecraft:vindicator"
                    | "minecraft:evoker"
                    | "minecraft:illusioner"
                    | "minecraft:witch"
                    | "minecraft:ravager"
            )
        {
            return Err(format!(
                "{name}: raid_waves requires a Raider template (got {})",
                self.template
            ));
        }
        Ok(())
    }
}

impl EntityType {
    pub(super) fn validate_thrown_attachments_and_sounds(&self, name: &str) -> Result<(), String> {
        if self.shadow_radius.is_some() || self.shadow_strength.is_some() {
            return Err(format!(
                "{name}: only a living type has renderer shadow overrides"
            ));
        }
        if !self.passenger_attachments.is_empty() {
            return Err(format!(
                "{name}: only a living type has passenger attachments (its template is {})",
                self.template
            ));
        }
        if self.sounds != EntitySounds::default() {
            return Err(format!(
                "{name}: only a living type has sounds (its template is {})",
                self.template
            ));
        }
        if self.width.is_some() || self.height.is_some() {
            return Err(format!(
                "{name}: only a living type has a width and height (its template is {})",
                self.template
            ));
        }
        for (field, value) in [
            ("allowed_in_peaceful", self.allowed_in_peaceful),
            ("is_pushable", self.is_pushable),
            ("do_push", self.do_push),
            ("baby", self.baby),
        ] {
            if value.is_some() {
                return Err(format!(
                    "{name}: only a living type has {field} (its template is {})",
                    self.template
                ));
            }
        }
        if self.experience_multiplier.is_some() {
            return Err(format!(
                "{name}: only a living type has experience_multiplier (its template is {})",
                self.template
            ));
        }
        Ok(())
    }

    /// A living type's declared box: `width` and `height` both or neither,
    /// each finite and above 0.
    pub(super) fn validate_box(&self, name: &str) -> Result<(), String> {
        match (self.width, self.height) {
            (None, None) => Ok(()),
            (Some(width), Some(height)) => {
                for (field, value) in [("width", width), ("height", height)] {
                    if !(value.is_finite() && value > 0.0) {
                        return Err(format!("{name}: {field} is a finite number above 0"));
                    }
                }
                Ok(())
            }
            (Some(_), None) => Err(format!("{name}: width is given without height")),
            (None, Some(_)) => Err(format!("{name}: height is given without width")),
        }
    }

    /// The eye height of a declared box, `EntityDimensions.scalable`'s default
    /// (`height * 0.85F`, in float arithmetic); None when the type keeps its
    /// template's box.
    pub fn eye_height(&self) -> Option<f32> {
        self.width.and(self.height).map(|height| height * 0.85)
    }

    /// A living type's always-baby and experience multiplier numbers: the
    /// multiplier is finite and zero or above.
    pub(super) fn validate_baby_and_experience(&self, name: &str) -> Result<(), String> {
        if let Some(multiplier) = self.experience_multiplier
            && !(multiplier.is_finite() && multiplier >= 0.0)
        {
            return Err(format!(
                "{name}: experience_multiplier is a finite number 0 or more"
            ));
        }
        Ok(())
    }
}

/// A box side read as a number of any size and narrowed to `f32` as `sized` takes it, so
/// one past `f32` becomes infinite and is refused by [`EntityType::validate_box`] naming
/// the field, whatever float parsing serde_json was built with.
/// A value that is not a number is refused naming `field`.
fn deserialize_side<'de, D: serde::Deserializer<'de>>(
    d: D,
    field: &str,
) -> Result<Option<f32>, D::Error> {
    let value = f64::deserialize(d)
        .map_err(|e| serde::de::Error::custom(format!("{field} is not a number: {e}")))?;
    Ok(Some(value as f32))
}
fn deserialize_width<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    deserialize_side(d, "width")
}
fn deserialize_height<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    deserialize_side(d, "height")
}

fn deserialize_flag<'de, D: serde::Deserializer<'de>>(
    d: D,
    field: &str,
) -> Result<Option<bool>, D::Error> {
    let value = bool::deserialize(d)
        .map_err(|e| serde::de::Error::custom(format!("{field} is not a boolean: {e}")))?;
    Ok(Some(value))
}

fn deserialize_allowed_in_peaceful<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<bool>, D::Error> {
    deserialize_flag(d, "allowed_in_peaceful")
}

fn deserialize_is_pushable<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<bool>, D::Error> {
    deserialize_flag(d, "is_pushable")
}

fn deserialize_do_push<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    deserialize_flag(d, "do_push")
}

fn deserialize_baby<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    deserialize_flag(d, "baby")
}

fn deserialize_experience_multiplier<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<f64>, D::Error> {
    let value = f64::deserialize(d).map_err(|e| {
        serde::de::Error::custom(format!("experience_multiplier is not a number: {e}"))
    })?;
    Ok(Some(value))
}

fn deserialize_shadow<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
    let value = f32::deserialize(d)?;
    if !value.is_finite() || value < 0.0 {
        return Err(serde::de::Error::custom(
            "shadow value must be finite and nonnegative",
        ));
    }
    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use crate::{Package, content::Content};

    const MANIFEST: &str = r#"id = "bird"
name = "Bird"
version = "1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#;

    /// One entity type file `data/bird/horizon/entity_type/mob.json` read
    /// as a package's content (an item `bird:gem` beside it, for thrown types).
    fn read(file: &str) -> Result<Content, String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("box.hmod");
        let files: &[(&str, &[u8])] = &[
            (
                "data/bird/horizon/item/gem.json",
                br#"{"template": "minecraft:diamond"}"#,
            ),
            ("data/bird/horizon/entity_type/mob.json", file.as_bytes()),
        ];
        std::fs::write(&path, Package::write_files(MANIFEST, files).unwrap()).unwrap();
        let package = Package::read(&path).unwrap();
        Content::read(&path, &package.manifest)
    }

    /// A living type declares its box as `sized(width, height)` does: both
    /// read, its eyes `0.85 * height` in float arithmetic; both omitted, none.
    #[test]
    fn a_living_type_reads_its_declared_box() {
        let content = read(r#"{"template": "minecraft:zombie", "width": 1.4, "height": 0.9}"#);
        let t = &content.unwrap().entity_types[0];
        assert_eq!((t.width, t.height), (Some(1.4), Some(0.9)));
        assert_eq!(t.eye_height(), Some(0.9f32 * 0.85f32));
        let content = read(r#"{"template": "minecraft:zombie"}"#).unwrap();
        let t = &content.entity_types[0];
        assert_eq!((t.width, t.height, t.eye_height()), (None, None, None));
    }

    /// A box that is not one is refused naming the file and the field: a side
    /// at 0 or below, past `f32` or not a number, one side without the other, a box on a
    /// thrown type and a misspelt field.
    #[test]
    fn a_bad_box_is_refused_naming_the_file_and_the_field() {
        let name = "data/bird/horizon/entity_type/mob.json";
        let zombie = |rest: &str| format!(r#"{{"template": "minecraft:zombie"{rest}}}"#);
        let snowball = |rest: &str| {
            format!(r#"{{"template": "minecraft:snowball", "item": "bird:gem"{rest}}}"#)
        };
        for (file, why) in [
            (
                zombie(r#", "width": 0, "height": 1.8"#),
                "width is a finite number above 0",
            ),
            (
                zombie(r#", "width": 0.6, "height": -1"#),
                "height is a finite number above 0",
            ),
            (
                zombie(r#", "width": 1e100, "height": 1.8"#),
                "width is a finite number above 0",
            ),
            (
                zombie(r#", "width": "1.4", "height": 1.8"#),
                "width is not a number",
            ),
            (
                zombie(r#", "width": 0.6, "height": null"#),
                "height is not a number",
            ),
            (zombie(r#", "width": 0.6"#), "width is given without height"),
            (
                zombie(r#", "height": 1.8"#),
                "height is given without width",
            ),
            (
                zombie(r#", "widht": 0.6, "height": 1.8"#),
                "unknown field `widht`",
            ),
            (
                snowball(r#", "width": 0.6, "height": 0.6"#),
                "only a living type has a width and height",
            ),
        ] {
            let error = read(&file).unwrap_err();
            assert!(
                error.contains(name) && error.contains(why),
                "{file}: {error}"
            );
        }
        // the thrown type itself, with no box, still loads.
        read(&snowball("")).unwrap();
    }

    #[test]
    fn shadow_admission_rejects_negative_and_nonfinite_values_with_filename() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shadow.hmod");
        let name = "data/bird/horizon/entity_type/mob.json";
        let manifest = r#"id = "bird"
name = "Bird"
version = "1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#;
        for key in ["shadow_radius", "shadow_strength"] {
            for value in ["-1", "1e100", "1e999", "NaN"] {
                let file = format!(r#"{{"template":"minecraft:zombie","{key}":{value}}}"#);
                std::fs::write(
                    &path,
                    Package::write_files(manifest, &[(name, file.as_bytes())]).unwrap(),
                )
                .unwrap();
                let package = Package::read(&path).unwrap();
                let error = Content::read(&path, &package.manifest).unwrap_err();
                assert!(error.contains(name), "{error}");
            }
        }
    }

    /// Every living template loads, including the hostile mob templates the
    /// content mods ask for (creeper, enderman, stray, wither skeleton, bogged,
    /// parched and every other hostile mob).
    #[test]
    fn hostile_mob_templates_are_living_and_include_creeper_enderman_and_skeletons() {
        for template in [
            "minecraft:creeper",
            "minecraft:enderman",
            "minecraft:stray",
            "minecraft:wither_skeleton",
            "minecraft:bogged",
            "minecraft:parched",
            "minecraft:spider",
            "minecraft:blaze",
            "minecraft:zombified_piglin",
            "minecraft:warden",
        ] {
            let content = read(&format!(r#"{{"template": "{template}"}}"#)).unwrap();
            let t = &content.entity_types[0];
            assert!(t.is_living(), "{template}");
            assert_eq!(t.template, template);
        }
        for template in crate::content::LIVING_TEMPLATES {
            assert!(
                crate::content::ENTITY_TEMPLATES.contains(&template),
                "{template}"
            );
            let content = read(&format!(r#"{{"template": "{template}"}}"#)).unwrap();
            assert!(content.entity_types[0].is_living(), "{template}");
        }
    }

    #[test]
    fn only_raider_templates_accept_named_raid_waves_and_bounded_counts() {
        for template in [
            "pillager",
            "vindicator",
            "evoker",
            "illusioner",
            "witch",
            "ravager",
        ] {
            let file = format!(
                r#"{{"template":"minecraft:{template}","raid_waves":{{"1":1,"7":16,"bonus":2}}}}"#
            );
            assert_eq!(
                read(&file).unwrap().entity_types[0].raid_waves,
                Some([1, 0, 0, 0, 0, 0, 16, 2])
            );
        }
        for (template, waves) in [
            ("zombie", r#"{"1":1}"#),
            ("snowball", r#"{"1":1}"#),
            ("witch", "null"),
            ("witch", "{}"),
            ("witch", "[1]"),
            ("witch", r#"{"0":1}"#),
            ("witch", r#"{"8":1}"#),
            ("witch", r#"{"01":1}"#),
            ("witch", r#"{"1":1,"1":2}"#),
            ("witch", r#"{"bonus":0}"#),
            ("witch", r#"{"1":-1}"#),
            ("witch", r#"{"1":17}"#),
            ("witch", r#"{"1":1.5}"#),
            ("witch", r#"{"1":"2"}"#),
        ] {
            let file = format!(r#"{{"template":"minecraft:{template}","raid_waves":{waves}}}"#);
            let error = read(&file).unwrap_err();
            assert!(
                error.contains("entity_type/mob.json") && error.contains("raid_waves"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_living_type_can_be_always_a_baby_with_an_experience_multiplier() {
        let content = read(
            r#"{"template": "minecraft:creeper", "baby": true, "width": 0.3, "height": 0.85, "experience_multiplier": 2.5}"#,
        )
        .unwrap();
        let t = &content.entity_types[0];
        assert_eq!(t.baby, Some(true));
        assert_eq!(t.experience_multiplier, Some(2.5));
        assert_eq!(t.eye_height(), Some(0.85f32 * 0.85f32));

        let plain = read(r#"{"template": "minecraft:creeper"}"#).unwrap();
        let plain = &plain.entity_types[0];
        assert_eq!((plain.baby, plain.experience_multiplier), (None, None));
        let adult = read(r#"{"template": "minecraft:creeper", "baby": false}"#).unwrap();
        assert_eq!(adult.entity_types[0].baby, Some(false));
        let zero =
            read(r#"{"template": "minecraft:creeper", "experience_multiplier": 0}"#).unwrap();
        assert_eq!(zero.entity_types[0].experience_multiplier, Some(0.0));
    }

    #[test]
    fn baby_and_experience_multiplier_refuse_bad_values_and_thrown_types() {
        let name = "data/bird/horizon/entity_type/mob.json";
        let creeper = |rest: &str| format!(r#"{{"template": "minecraft:creeper"{rest}}}"#);
        let snowball = |rest: &str| {
            format!(r#"{{"template": "minecraft:snowball", "item": "bird:gem"{rest}}}"#)
        };
        for (file, why) in [
            (creeper(r#", "baby": null"#), "baby is not a boolean"),
            (creeper(r#", "baby": "true""#), "baby is not a boolean"),
            (creeper(r#", "baby": 1"#), "baby is not a boolean"),
            (
                creeper(r#", "experience_multiplier": null"#),
                "experience_multiplier is not a number",
            ),
            (
                creeper(r#", "experience_multiplier": "2.5""#),
                "experience_multiplier is not a number",
            ),
            (
                creeper(r#", "experience_multiplier": -1"#),
                "experience_multiplier is a finite number 0 or more",
            ),
            (
                creeper(r#", "experience_multiplier": 1e999"#),
                "experience_multiplier",
            ),
            (snowball(r#", "baby": true"#), "only a living type has baby"),
            (
                snowball(r#", "baby": false"#),
                "only a living type has baby",
            ),
            (
                snowball(r#", "experience_multiplier": 2.5"#),
                "only a living type has experience_multiplier",
            ),
        ] {
            let error = read(&file).unwrap_err();
            assert!(
                error.contains(name) && error.contains(why),
                "{file}: {error}"
            );
        }
    }

    #[test]
    fn push_rules_require_booleans_on_living_types() {
        let name = "data/bird/horizon/entity_type/mob.json";
        for key in ["is_pushable", "do_push"] {
            for value in ["null", "0", r#""false""#] {
                let file = format!(r#"{{"template":"minecraft:zombie","{key}":{value}}}"#);
                let error = read(&file).unwrap_err();
                assert!(
                    error.contains(name) && error.contains(&format!("{key} is not a boolean")),
                    "{error}"
                );
            }
            for value in [false, true] {
                let file = format!(
                    r#"{{"template":"minecraft:snowball","item":"bird:gem","{key}":{value}}}"#
                );
                let error = read(&file).unwrap_err();
                assert!(
                    error.contains(name)
                        && error.contains(&format!("only a living type has {key}")),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn allowed_in_peaceful_reads_booleans_and_refuses_invalid_or_thrown() {
        let name = "data/bird/horizon/entity_type/mob.json";
        assert_eq!(
            read(r#"{"template": "minecraft:zombie"}"#)
                .unwrap()
                .entity_types[0]
                .allowed_in_peaceful,
            None
        );
        assert_eq!(
            read(r#"{"template": "minecraft:zombie", "allowed_in_peaceful": true}"#)
                .unwrap()
                .entity_types[0]
                .allowed_in_peaceful,
            Some(true)
        );
        assert_eq!(
            read(r#"{"template": "minecraft:villager", "allowed_in_peaceful": false}"#)
                .unwrap()
                .entity_types[0]
                .allowed_in_peaceful,
            Some(false)
        );
        for (file, why) in [
            (
                r#"{"template": "minecraft:zombie", "allowed_in_peaceful": null}"#,
                "allowed_in_peaceful is not a boolean",
            ),
            (
                r#"{"template": "minecraft:zombie", "allowed_in_peaceful": "false"}"#,
                "allowed_in_peaceful is not a boolean",
            ),
            (
                r#"{"template": "minecraft:zombie", "allowed_in_peaceful": 0}"#,
                "allowed_in_peaceful is not a boolean",
            ),
            (
                r#"{"template": "minecraft:snowball", "item": "bird:gem", "allowed_in_peaceful": false}"#,
                "only a living type has allowed_in_peaceful",
            ),
        ] {
            let error = read(file).unwrap_err();
            assert!(
                error.contains(name) && error.contains(why),
                "{file}: {error}"
            );
        }
    }
}
