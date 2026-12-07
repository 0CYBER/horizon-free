//! F3's `Biome builder` line: `MultiNoiseBiomeSource.addDebugInfo` and the
//! `OverworldBiomeBuilder.getDebugStringFor*` bands it names.
use super::{TargetPoint, quantize, unquantize};

/// The upper ends of `OverworldBiomeBuilder.temperatures`' five bands.
const TEMPERATURES: [f32; 5] = [-0.45, -0.15, 0.2, 0.55, 1.0];
/// The upper ends of `OverworldBiomeBuilder.humidities`' five bands.
const HUMIDITIES: [f32; 5] = [-0.35, -0.1, 0.1, 0.3, 1.0];
/// The upper ends of `OverworldBiomeBuilder.erosions`' seven bands.
const EROSIONS: [f32; 7] = [-0.78, -0.375, -0.2225, 0.05, 0.45, 0.55, 1.0];
/// The upper ends of the builder's continentalness ranges, from mushroom
/// fields to mid inland; anything past them is far inland.
const CONTINENTALNESS: [(f32, &str); 6] = [
    (-1.05, "Mushroom fields"),
    (-0.455, "Deep ocean"),
    (-0.19, "Ocean"),
    (-0.11, "Coast"),
    (0.03, "Near inland"),
    (0.3, "Mid inland"),
];

/// `NoiseRouterData.peaksAndValleys` (`TerrainProvider.peaksAndValleys`):
/// weirdness folded into peaks and valleys.
pub fn peaks_and_valleys(weirdness: f32) -> f32 {
    -((weirdness.abs() - 0.666_666_7).abs() - 0.333_333_34) * 3.0
}

/// `OverworldBiomeBuilder.getDebugStringForPeaksAndValleys`.
pub fn peaks_and_valleys_name(pv: f32) -> &'static str {
    if pv < peaks_and_valleys(0.05) {
        "Valley"
    } else if pv < peaks_and_valleys(0.266_666_68) {
        "Low"
    } else if pv < peaks_and_valleys(0.4) {
        "Mid"
    } else if pv < peaks_and_valleys(0.566_666_66) {
        "High"
    } else {
        "Peak"
    }
}

/// `OverworldBiomeBuilder.getDebugStringForContinentalness`: the first range
/// whose `Climate.Parameter.max` lies above the quantized value.
pub fn continentalness_name(continentalness: f32) -> &'static str {
    let value = quantize(continentalness);
    CONTINENTALNESS
        .iter()
        .find(|(max, _)| value < quantize(*max))
        .map_or("Far inland", |(_, name)| name)
}

/// `OverworldBiomeBuilder.getDebugStringForNoiseValue`: the index of the
/// first band whose maximum lies above the quantized value, or `?`.
fn band_name(value: f32, maxima: &[f32]) -> String {
    let value = quantize(value);
    maxima
        .iter()
        .position(|max| value < quantize(*max))
        .map_or_else(|| "?".to_owned(), |index| index.to_string())
}

/// `MultiNoiseBiomeSource.addDebugInfo`: the climate sampled at the feet's
/// quart, unquantized and named by the Overworld biome builder's bands.
pub fn biome_builder_line(target: TargetPoint) -> String {
    let pv = peaks_and_valleys(unquantize(target.weirdness));
    format!(
        "Biome builder PV: {} C: {} E: {} T: {} H: {}",
        peaks_and_valleys_name(pv),
        continentalness_name(unquantize(target.continentalness)),
        band_name(unquantize(target.erosion), &EROSIONS),
        band_name(unquantize(target.temperature), &TEMPERATURES),
        band_name(unquantize(target.humidity), &HUMIDITIES),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_names_each_climate_band_like_the_biome_builder() {
        // Quantized climate values, picked inside known bands of
        // OverworldBiomeBuilder's parameter arrays.
        let target = TargetPoint {
            temperature: 1500,      // 0.15: band 2 (-0.15..0.2)
            humidity: -2000,        // -0.2: band 1 (-0.35..-0.1)
            continentalness: -1500, // -0.15: coast (-0.19..-0.11)
            erosion: 5000,          // 0.5: band 5 (0.45..0.55)
            depth: 0,
            weirdness: 0, // PV -1: valley
        };
        assert_eq!(
            biome_builder_line(target),
            "Biome builder PV: Valley C: Coast E: 5 T: 2 H: 1"
        );
        // A band's maximum belongs to the next band; past the last one is far
        // inland, and a value at or past every band's top is `?`.
        let edge = TargetPoint {
            temperature: 10_000,
            humidity: -3500,
            continentalness: 3000,
            erosion: -10_000,
            depth: 0,
            weirdness: 6667, // PV ≈ 1: peak
        };
        assert_eq!(
            biome_builder_line(edge),
            "Biome builder PV: Peak C: Far inland E: 0 T: ? H: 1"
        );
    }
}
