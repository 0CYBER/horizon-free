//! Multi-noise biome resolution over an imported immutable parameter table.
//! Vanilla biome JSON codecs and built-in preset builders remain separate work.
use super::{
    DecodeError,
    climate::{
        ClimateIndex, ClimateSampler, ClimateSearch, ClimateVolume, IndexError, Parameter,
        ParameterPoint, TargetPoint, quantize,
    },
    density::identifier,
};
use horizon_core::density::{SampleError, SamplerContext};

/// Identity within an immutable biome registry snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BiomeId(pub u32);

#[derive(Debug)]
pub enum BiomeError {
    Decode(DecodeError),
    Index(IndexError),
    Sample(SampleError),
    OutsideVolume,
}
impl std::fmt::Display for BiomeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decode(e) => e.fmt(f),
            Self::Index(e) => e.fmt(f),
            Self::Sample(e) => e.fmt(f),
            Self::OutsideVolume => f.write_str("biome query is outside the prepared quart volume"),
        }
    }
}
impl std::error::Error for BiomeError {}
impl From<DecodeError> for BiomeError {
    fn from(e: DecodeError) -> Self {
        Self::Decode(e)
    }
}
impl From<IndexError> for BiomeError {
    fn from(e: IndexError) -> Self {
        Self::Index(e)
    }
}
impl From<SampleError> for BiomeError {
    fn from(e: SampleError) -> Self {
        Self::Sample(e)
    }
}

/// One quantized preset row, decoded straight from the input text. Rows are
/// JSON objects only: the pre-streaming decode read fields off a `Value` map,
/// so a positional array row was rejected there and must stay rejected (a
/// derived `Deserialize` would also accept the sequence form).
struct QuantizedEntry {
    coordinates: [[i64; 2]; 6],
    offset: i64,
    biome: String,
}
impl<'de> serde::Deserialize<'de> for QuantizedEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::{self, IgnoredAny, MapAccess, Visitor};
        enum Field {
            Coordinates,
            Offset,
            Biome,
            Ignored,
        }
        struct FieldVisitor;
        impl<'de> Visitor<'de> for FieldVisitor {
            type Value = Field;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("`coordinates`, `offset` or `biome`")
            }
            fn visit_str<E>(self, value: &str) -> Result<Field, E>
            where
                E: de::Error,
            {
                Ok(match value {
                    "coordinates" => Field::Coordinates,
                    "offset" => Field::Offset,
                    "biome" => Field::Biome,
                    _ => Field::Ignored,
                })
            }
        }
        impl<'de> serde::Deserialize<'de> for Field {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                deserializer.deserialize_identifier(FieldVisitor)
            }
        }
        struct EntryVisitor;
        impl<'de> Visitor<'de> for EntryVisitor {
            type Value = QuantizedEntry;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object with `coordinates`, `offset` and `biome`")
            }
            fn visit_map<A>(self, mut map: A) -> Result<QuantizedEntry, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut coordinates = None;
                let mut offset = None;
                let mut biome = None;
                while let Some(field) = map.next_key()? {
                    match field {
                        Field::Coordinates => {
                            if coordinates.is_some() {
                                return Err(de::Error::duplicate_field("coordinates"));
                            }
                            coordinates = Some(map.next_value()?);
                        }
                        Field::Offset => {
                            if offset.is_some() {
                                return Err(de::Error::duplicate_field("offset"));
                            }
                            offset = Some(map.next_value()?);
                        }
                        Field::Biome => {
                            if biome.is_some() {
                                return Err(de::Error::duplicate_field("biome"));
                            }
                            biome = Some(map.next_value()?);
                        }
                        Field::Ignored => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(QuantizedEntry {
                    coordinates: coordinates
                        .ok_or_else(|| de::Error::missing_field("coordinates"))?,
                    offset: offset.ok_or_else(|| de::Error::missing_field("offset"))?,
                    biome: biome.ok_or_else(|| de::Error::missing_field("biome"))?,
                })
            }
        }
        deserializer.deserialize_map(EntryVisitor)
    }
}

#[derive(Debug)]
pub struct MultiNoiseBiomeSource {
    parameters: ClimateIndex<String>,
}
impl MultiNoiseBiomeSource {
    pub fn new(entries: Vec<(ParameterPoint, String)>) -> Result<Self, BiomeError> {
        let entries = entries
            .into_iter()
            .map(|(point, name)| Ok((point, identifier(&name)?)))
            .collect::<Result<_, DecodeError>>()?;
        Ok(Self {
            parameters: ClimateIndex::new(entries)?,
        })
    }
    /// Horizon's quantized import format, not the vanilla biome definition
    /// codec: [{"coordinates":[[min,max]; six],"offset":long,"biome":id}].
    /// Built-in numeric tables stay private and are authenticated by the runner.
    pub fn from_quantized_json(json: &str) -> Result<Self, BiomeError> {
        // Stream the rows into typed entries instead of materialising a
        // serde_json::Value DOM (one map and eight arrays per row) only to
        // read the same fields back out. Unknown fields are still ignored
        // and every malformed shape still fails to decode.
        let raw: Vec<QuantizedEntry> = serde_json::from_str(json).map_err(DecodeError::from)?;
        let entries = raw
            .into_iter()
            .map(|entry| {
                (
                    ParameterPoint {
                        coordinates: std::array::from_fn(|i| {
                            let [min, max] = entry.coordinates[i];
                            Parameter::new(min, max)
                        }),
                        offset: entry.offset,
                    },
                    entry.biome,
                )
            })
            .collect();
        Self::new(entries)
    }
    pub fn parameters(&self) -> &ClimateIndex<String> {
        &self.parameters
    }
    pub fn resolver<'a>(&'a self, climate: &'a ClimateSampler) -> BiomeResolver<'a> {
        BiomeResolver {
            climate,
            search: self.parameters.searcher(),
            quantized: [([0.0; 6], TargetPoint::from_values([0.0; 6])); 16],
        }
    }
}
#[derive(Debug)]
pub struct BiomeResolver<'a> {
    climate: &'a ClimateSampler,
    search: ClimateSearch<'a, String>,
    /// The climate last asked in each of a chunk's columns, and quantized: only the depth
    /// changes along most columns.
    quantized: [([f32; 6], TargetPoint); 16],
}
impl<'a> BiomeResolver<'a> {
    pub fn sample(
        &mut self,
        context: &mut SamplerContext,
        quart: [i32; 3],
    ) -> Result<&'a str, BiomeError> {
        Ok(self
            .search
            .find(self.climate.sample(context, quart)?)?
            .as_str())
    }
    pub fn prepare_volume(
        &self,
        context: &mut SamplerContext,
        minimum: [i32; 3],
        extents: [i32; 3],
    ) -> Result<ClimateVolume, BiomeError> {
        Ok(self.climate.sample_volume(context, minimum, extents)?)
    }
    pub(crate) fn prepare_volume_with_buffers(
        &self,
        context: &mut SamplerContext,
        minimum: [i32; 3],
        extents: [i32; 3],
        storage: &mut [Vec<f32>; 6],
    ) -> Result<ClimateVolume, BiomeError> {
        Ok(self
            .climate
            .sample_volume_with_buffers(context, minimum, extents, storage)?)
    }
    /// Query order shares the same previous-leaf state as scalar resolution.
    pub fn sample_prepared(
        &mut self,
        volume: &ClimateVolume,
        quart: [i32; 3],
    ) -> Result<&'a str, BiomeError> {
        let values = volume.values(quart).ok_or(BiomeError::OutsideVolume)?;
        let column = ((quart[0] & 3) << 2 | (quart[2] & 3)) as usize;
        let (known, target) = &mut self.quantized[column];
        // Equal floats quantize to equal numbers: the two zeros as well.
        if [0, 1, 2, 3, 5].iter().all(|&i| known[i] == values[i]) {
            target.depth = quantize(values[4]);
        } else {
            (*known, *target) = (values, TargetPoint::from_values(values));
        }
        let target = *target;
        Ok(self.search.find_in_column(target, column)?.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::MultiNoiseBiomeSource;

    #[test]
    fn quantized_rows_must_be_objects_not_positional_arrays() {
        // The Value-DOM decode this replaced rejected non-object rows, so a
        // positional [coordinates, offset, biome] array stays an error even
        // though serde's derived struct decode would accept it.
        assert!(
            MultiNoiseBiomeSource::from_quantized_json(
                r#"[[[[0,0],[0,0],[0,0],[0,0],[0,0],[0,0]],0,"left"]]"#
            )
            .is_err()
        );
        assert!(
            MultiNoiseBiomeSource::from_quantized_json(
                r#"[{"coordinates":[[0,0],[0,0],[0,0],[0,0],[0,0],[0,0]],"offset":0,"biome":"left"}]"#
            )
            .is_ok()
        );
    }
}
