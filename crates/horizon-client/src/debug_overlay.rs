//! What the F3 screen's entries report (26.4 `DebugEntry*`), for the layout in
//! `debug_layout`, which draws it last, over any screen, at the debug GUI scale.
use crate::{
    debug_layout::{Displayer, Fact, Group},
    hud::{Blend, HudBatch, HudVertex},
    text::Text,
};
use horizon_client_render::gfx::pack_timing::{Counters, DetailSupport, PartsMode, PassCounters};
use horizon_core::java_number;
use std::time::{Duration, Instant};

/// How long the painted overlay is reused: 20 times a second, the tick rate most of its lines
/// change at or below (fps once a second, memory twice).
const REPAINT: Duration = Duration::from_millis(50);
/// Least time between frames timed for the overlay's GPU lines. Their medians still span about
/// 1.5 s of samples.
pub const GPU_TIMING_GAP: Duration = Duration::from_millis(100);

/// The overlay's painted vertices between rebuilds: copying them is far cheaper than formatting
/// its lines and laying out their glyphs each frame. Their blend runs are kept too: a resource
/// pack's `core/gui` draws the boxes behind the lines only through them.
#[derive(Default)]
pub struct PaintCache {
    vertices: Vec<HudVertex>,
    blends: Vec<(std::ops::Range<u32>, Blend)>,
    /// When they were painted, and for what layout (see [`PaintCache::replay`]).
    painted: Option<(Instant, PaintLayout)>,
}

/// What the painted vertices depend on besides the lines: the framebuffer size, the GUI scale's
/// bits and `Font::epoch` (glyphs move in the atlas when it changes).
pub type PaintLayout = ([u32; 2], u32, u64);

impl PaintCache {
    /// Draws the kept overlay into `batch`, while it is recent and painted for this `layout`.
    /// `false`: it is to be painted again.
    #[must_use]
    pub fn replay(&self, now: Instant, layout: PaintLayout, batch: &mut HudBatch) -> bool {
        let fresh = self
            .painted
            .is_some_and(|(at, painted)| painted == layout && now.duration_since(at) < REPAINT);
        if fresh {
            batch.replay(&self.vertices, &self.blends);
        }
        fresh
    }
    /// Keeps what was painted into `batch` from vertex `first` on.
    pub fn store(&mut self, now: Instant, layout: PaintLayout, batch: &HudBatch, first: usize) {
        self.vertices.clear();
        self.vertices.extend_from_slice(&batch.vertices[first..]);
        self.blends.clear();
        self.blends.extend(batch.blends_since(first));
        self.painted = Some((now, layout));
    }
}

/// Horizon's own lines: the shader pack's GPU time, then its costliest passes (`passes`: each
/// pass's median milliseconds, in the order they run).
pub fn shader_pass_lines(passes: &[(String, f32)]) -> Vec<String> {
    labelled_pass_lines("Shader pack GPU", passes)
}

/// `label` and the passes' total, then the costliest passes by GPU time.
pub fn labelled_pass_lines(label: &str, passes: &[(String, f32)]) -> Vec<String> {
    const SHOWN: usize = 8;
    if passes.is_empty() {
        return Vec::new();
    }
    let total: f32 = passes.iter().map(|p| p.1).sum();
    let mut lines = vec![format!(
        "{label}: {} ms in {} passes",
        java_number::format_fixed(f64::from(total), 2),
        passes.len()
    )];
    let mut costliest: Vec<&(String, f32)> = passes.iter().collect();
    costliest.sort_by(|a, b| b.1.total_cmp(&a.1));
    lines.extend(costliest.iter().take(SHOWN).map(|(name, ms)| {
        format!(
            "{name}: {} ms",
            java_number::format_fixed(f64::from(*ms), 2)
        )
    }));
    if costliest.len() > SHOWN {
        let rest: f32 = costliest[SHOWN..].iter().map(|p| p.1).sum();
        lines.push(format!(
            "{} more: {} ms",
            costliest.len() - SHOWN,
            java_number::format_fixed(f64::from(rest), 2)
        ));
    }
    lines
}

/// `n` in three digits and an SI suffix: `512`, `83.0k`, `6.30M`, `1.20G`.
pub fn compact_count(n: u64) -> String {
    let (mut value, mut unit) = (n as f64, 0);
    while value >= 999.5 && unit < 4 {
        value /= 1000.0;
        unit += 1;
    }
    let suffix = ["", "k", "M", "G", "T"][unit];
    match value {
        _ if unit == 0 => n.to_string(),
        v if v < 9.995 => format!("{}{suffix}", java_number::format_fixed(v, 2)),
        v if v < 99.95 => format!("{}{suffix}", java_number::format_fixed(v, 1)),
        v => format!("{}{suffix}", java_number::format_fixed(v, 0)),
    }
}

/// F3's detail lines: each pass's parts, then the six passes with the most fragments and their segments.
pub fn pass_detail_lines(
    parts: &[(String, Vec<(String, f32)>)],
    counters: &[(String, PassCounters)],
    support: DetailSupport,
) -> Vec<String> {
    const SHOWN: usize = 6;
    let tr = |key: &str, args: &[&dyn std::fmt::Display]| Text::tr(key, args).plain();
    let mode = match support.parts {
        PartsMode::InsidePasses => "horizon.debug.pass_detail.inside_passes",
        PartsMode::SeparatePasses => "horizon.debug.pass_detail.separate_passes",
    };
    let mut lines = vec![tr("horizon.debug.pass_detail.title", &[&tr(mode, &[])])];
    for (pass, parts) in parts {
        for (part, ms) in parts {
            let ms = java_number::format_fixed(f64::from(*ms), 2);
            lines.push(tr("horizon.debug.pass_detail.part", &[pass, part, &ms]));
        }
    }
    if !support.counters {
        lines.push(tr("horizon.debug.pass_detail.no_counters", &[]));
        return lines;
    }
    let per_pixel = |fragments: u64, pixels: u64| match support.fragment_unit {
        Some(unit) if pixels > 0 => {
            java_number::format_fixed(unit.pixels_of(fragments) as f64 / pixels as f64, 2)
        }
        _ => "?".to_owned(),
    };
    let line = |name: &str, c: &Counters, pixels: u64| {
        let (fragments, vertices) = (c.fragment_shader_invocations, c.vertex_shader_invocations);
        tr(
            "horizon.debug.pass_detail.counters",
            &[
                &name,
                &compact_count(fragments),
                &per_pixel(fragments, pixels),
                &compact_count(vertices),
                &compact_count(c.clipper_primitives_out),
                &compact_count(c.clipper_invocations),
            ],
        )
    };
    let mut busiest: Vec<&(String, PassCounters)> = counters.iter().collect();
    busiest.sort_by_key(|c| std::cmp::Reverse(c.1.total.fragment_shader_invocations));
    for (pass, c) in busiest.into_iter().take(SHOWN) {
        lines.push(line(pass, &c.total, c.pixels));
        for (part, counted) in &c.parts {
            lines.push(format!("  {}", line(part, counted, c.pixels)));
        }
    }
    lines
}

/// `Mth.wrapDegrees`.
fn wrap_degrees(angle: f32) -> f32 {
    let wrapped = angle % 360.0;
    if wrapped >= 180.0 {
        wrapped - 360.0
    } else if wrapped < -180.0 {
        wrapped + 360.0
    } else {
        wrapped
    }
}

/// `DebugEntryPosition` for a camera at `pos` looking `yaw`/`pitch` in `dimension` with
/// `forced` force-loaded chunks.
pub fn position(
    d: &mut Displayer,
    pos: [f64; 3],
    yaw: f32,
    pitch: f32,
    dimension: &str,
    forced: usize,
) {
    let block = pos.map(|v| v.floor() as i32);
    let (cx, sy, cz) = (block[0] >> 4, block[1] >> 4, block[2] >> 4);
    // Direction.fromYRot: floor(yRot / 90 + 0.5) & 3 as a 2D data value.
    let (direction, towards) = match ((f64::from(yaw) / 90.0 + 0.5).floor() as i32) & 3 {
        0 => ("south", "Towards positive Z"),
        1 => ("west", "Towards negative X"),
        2 => ("north", "Towards negative Z"),
        _ => ("east", "Towards positive X"),
    };
    let fixed = java_number::format_fixed;
    let mut fact = |name: &str, value: Fact| d.fact(Group::Position, name, value);
    fact(
        "XYZ",
        Fact::default()
            .value(fixed(pos[0], 3))
            .text(" / ")
            .value(fixed(pos[1], 5))
            .text(" / ")
            .value(fixed(pos[2], 3)),
    );
    fact(
        "Block",
        Fact::default()
            .value(block[0])
            .text(" ")
            .value(block[1])
            .text(" ")
            .value(block[2]),
    );
    fact(
        "Chunk",
        Fact::default()
            .value(cx)
            .text(" ")
            .value(sy)
            .text(" ")
            .value(cz)
            .text(" [")
            .value(cx & 31)
            .text(" ")
            .value(cz & 31)
            .text(" in ")
            .value(format_args!("r.{}.{}.mca", cx >> 5, cz >> 5))
            .text("]"),
    );
    fact(
        "Facing",
        Fact::default()
            .value(direction)
            .text(" (")
            .value(towards)
            .text(") (")
            .value(fixed(f64::from(wrap_degrees(yaw)), 1))
            .text(" / ")
            .value(fixed(f64::from(wrap_degrees(pitch)), 1))
            .text(")"),
    );
    fact("Dimension", Fact::default().value(dimension));
    if forced > 0 {
        fact("Forced Chunks", Fact::default().value(forced));
    }
}

/// `DebugEntrySectionPosition` for the feet block.
pub fn section_position(d: &mut Displayer, block: [i32; 3]) {
    let [x, y, z] = block.map(|v| v & 15);
    d.fact(
        Group::Position,
        "Section-Relative",
        Fact::default().value(format_args!("{x:02} {y:02} {z:02}")),
    );
}

/// `VideoMode.refreshRateLabel`: whole rates without decimals.
pub fn refresh_rate_label(hz: f64) -> String {
    if hz == hz.round() {
        format!("{}", hz as i64)
    } else {
        java_number::format_fixed(hz, 2)
    }
}

/// `DeviceInfo.vendorName` for a PCI vendor id.
pub fn vendor_name(id: u32) -> String {
    match id {
        0x10de => "NVIDIA Corporation".into(),
        0x1002 | 0x1022 => "AMD".into(),
        0x8086 => "Intel".into(),
        0x106b => "Apple".into(),
        0x5143 => "Qualcomm".into(),
        0x13b5 => "ARM".into(),
        0x10005 => "Mesa".into(),
        0 => "unknown".into(),
        other => format!("{other:#06x}"),
    }
}

/// The overlay's scale against the GUI scale and the scaled screen size it
/// lays out in. `debugGuiScale`: -1 keeps the GUI scale, 0 (the default) is
/// half the largest automatic scale, n is `calculateScale(n)`; only a scale
/// below the GUI scale applies.
pub fn scale(
    framebuffer: [i32; 2],
    gui_scale: i32,
    option: i32,
    unicode: bool,
    gui_size: [i32; 2],
) -> (f32, [i32; 2]) {
    let scale = match option {
        -1 => gui_scale,
        // Half the automatic scale, truncated (`DebugScreenOverlay`'s
        // `maxGuiScale / 2`): an odd automatic scale halves down, so a
        // 1280x720 window (auto 3) draws the overlay at a third of the GUI
        // scale. Even scales are unchanged.
        0 => crate::window::calculate_scale(framebuffer, 0, unicode) / 2,
        n => crate::window::calculate_scale(framebuffer, n, unicode),
    };
    if scale < gui_scale && scale > 0 {
        (
            scale as f32 / gui_scale as f32,
            [framebuffer[0] / scale, framebuffer[1] / scale],
        )
    } else {
        (1.0, gui_size)
    }
}

/// `DebugEntryLookingAtState.extractInfo`: the position, the state's
/// registered name, then each property (`true` green, `false` red).
pub fn state<'a>(
    d: &mut Displayer,
    group: Group,
    pos: [i32; 3],
    name: &str,
    properties: impl IntoIterator<Item = (&'a str, &'a str)>,
) {
    let coordinates = Fact::default()
        .value(pos[0])
        .text(", ")
        .value(pos[1])
        .text(", ")
        .value(pos[2]);
    d.fact(group, "Coordinates", coordinates);
    d.fact(group, "Type", Fact::default().value(name));
    for (key, value) in properties {
        let fact = match value {
            // Written as text, so `ARGB.color` of the component and not the value style.
            "true" => Fact::default().colored(value, 0x00_FF00),
            "false" => Fact::default().colored(value, 0xFF_0000),
            _ => Fact::default().value(value),
        };
        d.fact(group, key, fact);
    }
}

/// `DebugEntryLookingAt.addTagEntries`: `#` and each tag holding `id`.
/// Vanilla walks a hash set; these are sorted, so the order holds still.
pub fn tag_lines<'a>(
    tags: impl IntoIterator<Item = (&'a String, &'a std::collections::HashSet<String>)>,
    id: &str,
) -> Vec<String> {
    let mut out: Vec<String> = tags
        .into_iter()
        .filter(|(_, members)| members.contains(id))
        .map(|(tag, _)| format!("#{tag}"))
        .collect();
    out.sort();
    out
}

/// `DebugEntryHeightmap.HEIGHTMAP_NAMES`.
fn heightmap_name(kind: horizon_world::heightmap::HeightmapType) -> &'static str {
    use horizon_world::heightmap::HeightmapType::*;
    match kind {
        WorldSurfaceWg => "(WG) Surface",
        WorldSurface => "Surface",
        OceanFloorWg => "(WG) Ocean Floor",
        OceanFloor => "Ocean Floor",
        MotionBlocking => "Motion",
        MotionBlockingNoLeaves => "Motion (w/o Leaves)",
    }
}

/// `DebugEntryHeightmap`: every type's `getHeight` (the highest block it counts) in the client
/// chunk, or for a type clients are not sent, in the server chunk; both when they differ.
pub fn heightmaps(
    d: &mut Displayer,
    client: impl Fn(horizon_world::heightmap::HeightmapType) -> i32,
    server: Option<&dyn Fn(horizon_world::heightmap::HeightmapType) -> i32>,
) {
    for kind in horizon_world::heightmap::HeightmapType::ALL {
        let mut fact = Fact::default();
        if kind.send_to_client() {
            let here = client(kind);
            fact = match server.map(|h| h(kind)).filter(|there| *there != here) {
                Some(there) => fact
                    .value(here)
                    .text(" (client), ")
                    .value(there)
                    .text(" (server)"),
                None => fact.value(here),
            };
        } else if let Some(server) = server {
            fact = fact.value(server(kind));
        }
        d.fact(Group::Heightmap, heightmap_name(kind), fact);
    }
}

/// `MobCategory.getDebugName`, in `MobCategory.values()` order.
const CATEGORY_NAMES: [&str; 8] = [
    "Monsters",
    "Creatures",
    "Ambients",
    "Axolotls",
    "UG Water Creatures",
    "Water Creatures",
    "Water Ambients",
    "Misc",
];

/// `DebugEntrySpawnCounts`: the spawnable chunks of the last spawn state,
/// then each category's count.
pub fn spawn_counts(d: &mut Displayer, chunks: i32, counts: &[i32; 8]) {
    d.fact(Group::SpawnCounts, "Chunks", Fact::default().value(chunks));
    for (name, n) in CATEGORY_NAMES.into_iter().zip(counts) {
        d.fact(Group::SpawnCounts, name, Fact::default().value(n));
    }
}

/// `DebugEntryLocalDifficulty` with `DifficultyInstance.getSpecialMultiplier`.
pub fn local_difficulty(d: &mut Displayer, effective: f32) {
    let special = if effective < 2.0 {
        0.0
    } else if effective > 4.0 {
        1.0
    } else {
        (effective - 2.0) / 2.0
    };
    let fixed = |v: f32| java_number::format_fixed(f64::from(v), 2);
    d.fact(
        Group::Misc,
        "Local Difficulty",
        Fact::default()
            .value(fixed(effective))
            .text(" // ")
            .value(fixed(special)),
    );
}

/// `DebugEntryGpuUtilization`: past 100% in red.
pub fn gpu_utilization(d: &mut Displayer, utilization: f64) {
    let fact = if utilization > 100.0 {
        Fact::default().colored("100%", 0xFF_0000)
    } else {
        Fact::default().value(utilization.round() as i64).text("%")
    };
    d.fact(Group::Misc, "GPU Utilization", fact);
}

/// `DebugEntrySoundMood`: `Library.getChannelDebugString` (the static and the streaming
/// channels) and the mood.
pub fn sounds(d: &mut Displayer, used: [usize; 2], max: [usize; 2], mood: f32) {
    let channels = Fact::default()
        .value(used[0])
        .text("/")
        .value(max[0])
        .text(" static + ")
        .value(used[1])
        .text("/")
        .value(max[1])
        .text(" streaming");
    d.fact(Group::Misc, "Sounds", channels);
    let mood = java_number::format_fixed(f64::from(mood * 100.0), 2);
    d.fact(Group::Misc, "Mood", Fact::default().value(mood).text("%"));
}

/// `DebugEntrySoundCache`: the decoded buffers and their size, in MiB
/// rounded up.
pub fn sound_cache(d: &mut Displayer, buffers: usize, bytes: usize) {
    let mib = (bytes as f64 / 1024.0 / 1024.0).ceil() as i64;
    let fact = Fact::default()
        .value(buffers)
        .text(" buffers, ")
        .value(mib)
        .text(" MiB");
    d.fact(Group::Misc, "Sound Cache", fact);
}

/// `DebugEntryLight` without the server's values
/// (`DEBUG_SHOW_SERVER_DEBUG_VALUES` is off): the raw brightness is the
/// brighter of the two at the feet.
pub fn light(d: &mut Displayer, sky: u8, block: u8) {
    let fact = Fact::default()
        .value(sky.max(block))
        .text(" (")
        .value(sky)
        .text(" sky, ")
        .value(block)
        .text(" block)");
    d.fact(Group::Misc, "Light", fact);
}

/// Process memory (Horizon has no JVM heap): anonymous resident memory (on Windows,
/// the private working set or an approximation), total resident memory, and the
/// machine's physical memory. The historical field names are kept for native mods.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessMemory {
    pub used: u64,
    pub allocated: u64,
    pub max: u64,
}

impl ProcessMemory {
    /// From `/proc/self/status` and `/proc/meminfo` on Linux, the process's
    /// counters on Windows; `None` elsewhere.
    pub fn read() -> Option<Self> {
        if cfg!(target_os = "linux") {
            let status = std::fs::read_to_string("/proc/self/status").ok()?;
            let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
            return Self::parse(&status, &meminfo);
        }
        let [used, allocated, max] = horizon_threads::process_memory::usage()?;
        Some(Self {
            used,
            allocated,
            max: max.max(1),
        })
    }
    fn parse(status: &str, meminfo: &str) -> Option<Self> {
        let kib = |text: &str, key: &str| -> Option<u64> {
            let line = text.lines().find(|l| l.starts_with(key))?;
            Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? * 1024)
        };
        Some(Self {
            used: kib(status, "RssAnon:")?,
            allocated: kib(status, "VmRSS:")?,
            max: kib(meminfo, "MemTotal:")?.max(1),
        })
    }
}

/// Read process memory twice a second. Keep the historical positive-resident-growth
/// counter for native mod compatibility; it is not an allocation rate and is not
/// displayed by F3.
#[derive(Debug, Default)]
pub struct MemoryMeter {
    last: Option<(std::time::Instant, ProcessMemory)>,
    rate: i64,
}

impl MemoryMeter {
    pub fn report(&mut self, d: &mut Displayer) {
        let now = std::time::Instant::now();
        let memory = match self.last {
            Some((at, memory)) if now.duration_since(at).as_millis() < 500 => memory,
            last => {
                let Some(memory) = ProcessMemory::read() else {
                    return;
                };
                if let Some((at, before)) = last
                    && memory.used >= before.used
                {
                    let seconds = now.duration_since(at).as_secs_f64();
                    self.rate = ((memory.used - before.used) as f64 / seconds).round() as i64;
                }
                self.last = Some((now, memory));
                memory
            }
        };
        memory_facts(d, memory, self.rate);
    }
}

/// F3's two process-memory facts. The historical rate parameter is retained for
/// native mods, but resident-memory growth does not measure allocation churn.
pub fn memory_facts(d: &mut Displayer, m: ProcessMemory, _rate: i64) {
    let mib = |bytes: u64| format!("{:03}", bytes / 1024 / 1024);
    let percent = |bytes: u64| format!("{:2}", bytes * 100 / m.max);
    let used = Fact::default()
        .value(percent(m.used))
        .text("% ")
        .value(mib(m.used))
        .text("/")
        .value(mib(m.max))
        .text("MiB");
    d.fact(Group::Memory, "Used", used);
    let allocated = Fact::default()
        .value(percent(m.allocated))
        .text("% ")
        .value(mib(m.allocated))
        .text("MiB");
    d.fact(
        Group::Memory,
        crate::lang::get("horizon.debug.memory.resident"),
        allocated,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client_render::gfx::pack_timing;

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_painted_overlay_is_replayed_until_stale_or_laid_out_again() {
        let layout = ([1920, 1080], 2.0f32.to_bits(), 5);
        let start = Instant::now();
        let mut cache = PaintCache::default();
        assert!(!cache.replay(start, layout, &mut HudBatch::scratch([4, 2])));
        let mut painted = HudBatch::scratch([4, 2]);
        quads(&mut painted, 1, Blend::Alpha);
        cache.store(start, layout, &painted, 0);
        let just_before = start + Duration::from_millis(49);
        let replayed = |cache: &PaintCache, now, layout| {
            let mut batch = HudBatch::scratch([4, 2]);
            let fresh = cache.replay(now, layout, &mut batch);
            fresh.then_some(batch.vertices.len())
        };
        assert_eq!(replayed(&cache, just_before, layout), Some(6));
        // Stale after a twentieth of a second, so the stats keep moving.
        assert_eq!(replayed(&cache, start + REPAINT, layout), None);
        // Another window size, GUI scale or glyph layout repaints at once.
        for other in [
            ([1280, 720], layout.1, layout.2),
            (layout.0, 3.0f32.to_bits(), layout.2),
            (layout.0, layout.1, 6),
        ] {
            assert_eq!(replayed(&cache, just_before, other), None);
        }
        // A smaller repaint leaves nothing of the last one behind.
        cache.store(start, layout, &HudBatch::scratch([4, 2]), 0);
        assert_eq!(replayed(&cache, start, layout), Some(0));
    }

    fn quads(batch: &mut HudBatch, count: usize, blend: Blend) {
        let start = batch.vertices.len();
        for i in 0..count * 6 {
            batch.vertices.push(HudVertex {
                pos: [(start + i) as f32, 2.0],
                uv: [0.0; 2],
                color: 7,
                depth: 0.0,
                glint_uv: [0.0; 2],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
        batch.blend_since(start, blend);
    }

    /// With a pack's `core/gui`, the boxes behind the lines are `GuiFill` runs. A replayed frame
    /// has the runs of a painted one, whatever the HUD before the overlay ends with (#29925).
    #[test]
    fn a_replayed_overlay_keeps_its_blend_runs() {
        let gui = Blend::GuiFill(crate::hud::GuiFill::Alpha, None);
        let layout = ([1920, 1080], 2.0f32.to_bits(), 5);
        let now = Instant::now();
        let overlay = |batch: &mut HudBatch| {
            quads(batch, 2, gui);
            quads(batch, 3, Blend::Alpha);
            quads(batch, 1, gui);
            quads(batch, 1, Blend::Invert);
        };
        let huds: [&[(usize, Blend)]; 4] = [
            &[],
            &[(2, Blend::Alpha)],
            // The overlay's first box joins this run.
            &[(1, Blend::Alpha), (1, gui)],
            &[(1, gui), (1, Blend::Invert)],
        ];
        let hud = |runs: &[(usize, Blend)]| {
            let mut batch = HudBatch::scratch([4, 2]);
            for &(count, blend) in runs {
                quads(&mut batch, count, blend);
            }
            batch
        };
        for before in huds {
            let mut painted = hud(before);
            let first = painted.vertices.len();
            overlay(&mut painted);
            let mut cache = PaintCache::default();
            cache.store(now, layout, &painted, first);
            // The HUD may have changed since.
            for after in huds {
                let mut expected = hud(after);
                overlay(&mut expected);
                let mut replayed = hud(after);
                assert!(cache.replay(now, layout, &mut replayed));
                assert_eq!(
                    replayed.blends, expected.blends,
                    "{before:?} then {after:?}"
                );
                let kept = &replayed.vertices[hud(after).vertices.len()..];
                assert_eq!(
                    bytemuck::cast_slice::<_, u8>(kept),
                    bytemuck::cast_slice::<_, u8>(&painted.vertices[first..])
                );
            }
        }
    }

    #[test]
    fn counts_read_in_three_digits_with_an_si_suffix() {
        for (n, want) in [
            (0, "0"),
            (999, "999"),
            (1000, "1.00k"),
            (83_049, "83.0k"),
            (999_999, "1.00M"),
            (6_300_000, "6.30M"),
            (1_200_000_000, "1.20G"),
        ] {
            assert_eq!(compact_count(n), want, "{n}");
        }
    }

    fn counted(fragments: u64, parts: &[(&str, u64)]) -> PassCounters {
        let c = |fragment_shader_invocations| Counters {
            vertex_shader_invocations: 1000,
            clipper_invocations: 400,
            clipper_primitives_out: 300,
            fragment_shader_invocations,
        };
        PassCounters {
            total: c(fragments),
            pixels: 1000,
            parts: parts.iter().map(|p| (p.0.to_owned(), c(p.1))).collect(),
        }
    }

    #[test]
    fn pass_detail_lines_list_parts_then_the_six_busiest_passes_with_segments() {
        let support = DetailSupport {
            parts: PartsMode::InsidePasses,
            encoder_stamps: true,
            counters: true,
            fragment_unit: Some(pack_timing::FragmentUnit::Quad),
        };
        let parts = vec![("GPU culling".to_owned(), vec![("cull".to_owned(), 0.3141)])];
        let mut counters: Vec<(String, PassCounters)> = (1..=7)
            .map(|i| (format!("P{i}"), counted(i * 100, &[])))
            .collect();
        counters[2].1 = counted(1_000_000, &[("a", 600_000), ("b", 400_000)]);
        let (lines, _) = crate::lang::scoped(crate::lang::Language::load(&[], "en_us"), || {
            pass_detail_lines(&parts, &counters, support)
        });
        assert_eq!(
            lines,
            [
                "Horizon pass detail (timestamps inside passes)",
                "GPU culling › cull: 0.31 ms",
                "P3: 1.00M fragments, 4000.00 per pixel, 1.00k vertices, 300 of 400 triangles kept",
                "  a: 600k fragments, 2400.00 per pixel, 1.00k vertices, 300 of 400 triangles kept",
                "  b: 400k fragments, 1600.00 per pixel, 1.00k vertices, 300 of 400 triangles kept",
                "P7: 700 fragments, 2.80 per pixel, 1.00k vertices, 300 of 400 triangles kept",
                "P6: 600 fragments, 2.40 per pixel, 1.00k vertices, 300 of 400 triangles kept",
                "P5: 500 fragments, 2.00 per pixel, 1.00k vertices, 300 of 400 triangles kept",
                "P4: 400 fragments, 1.60 per pixel, 1.00k vertices, 300 of 400 triangles kept",
                "P2: 200 fragments, 0.80 per pixel, 1.00k vertices, 300 of 400 triangles kept",
            ]
        );
    }

    #[test]
    fn pass_detail_lines_say_so_when_the_device_has_no_counters() {
        let support = DetailSupport {
            parts: PartsMode::SeparatePasses,
            encoder_stamps: false,
            counters: false,
            fragment_unit: None,
        };
        let (lines, _) = crate::lang::scoped(crate::lang::Language::load(&[], "en_us"), || {
            pass_detail_lines(&[], &[], support)
        });
        assert_eq!(
            lines,
            [
                "Horizon pass detail (separate passes, adds GPU time)",
                "GPU counters: Vulkan only"
            ]
        );
    }

    #[test]
    fn looking_at_text_matches_vanilla() {
        let props = [
            ("facing", "north"),
            ("lit", "true"),
            ("waterlogged", "false"),
        ];
        let mut d = Displayer::default();
        state(
            &mut d,
            Group::LookingAtBlock,
            [1, -2, 3],
            "minecraft:furnace",
            props,
        );
        assert_eq!(
            d.facts_of(Group::LookingAtBlock),
            [
                "Coordinates: 1, -2, 3",
                "Type: minecraft:furnace",
                "facing: north",
                "lit: true",
                "waterlogged: false",
            ]
        );
        let tags: std::collections::HashMap<String, std::collections::HashSet<String>> = [
            ("minecraft:logs", vec!["minecraft:oak_log"]),
            ("minecraft:dirt", vec!["minecraft:dirt"]),
            ("minecraft:burnable", vec!["minecraft:oak_log"]),
        ]
        .into_iter()
        .map(|(t, m)| (t.to_owned(), m.into_iter().map(str::to_owned).collect()))
        .collect();
        assert_eq!(
            tag_lines(&tags, "minecraft:oak_log"),
            lines(&["#minecraft:burnable", "#minecraft:logs"])
        );
    }

    #[test]
    fn world_facts_match_vanilla() {
        use horizon_world::heightmap::HeightmapType::*;
        let client = |k| match k {
            WorldSurface => 70,
            MotionBlocking => 69,
            _ => 68,
        };
        let server = |k| match k {
            MotionBlocking => 66,
            OceanFloor | OceanFloorWg => 64,
            other => client(other),
        };
        let mut d = Displayer::default();
        heightmaps(&mut d, client, Some(&server));
        assert_eq!(
            d.facts_of(Group::Heightmap),
            [
                "(WG) Surface: 68",
                "Surface: 70",
                "(WG) Ocean Floor: 64",
                "Ocean Floor: 64",
                "Motion: 69 (client), 66 (server)",
                "Motion (w/o Leaves): 68",
            ]
        );
        let mut d = Displayer::default();
        heightmaps(&mut d, client, None);
        assert_eq!(d.facts_of(Group::Heightmap)[3], "Ocean Floor: ");
        spawn_counts(&mut d, 289, &[3, 10, 1, 0, 0, 2, 4, 0]);
        assert_eq!(
            d.facts_of(Group::SpawnCounts)[..3],
            ["Chunks: 289", "Monsters: 3", "Creatures: 10"]
        );
        local_difficulty(&mut d, 1.5);
        local_difficulty(&mut d, 2.25);
        light(&mut d, 12, 14);
        assert_eq!(
            d.facts_of(Group::Misc),
            [
                "Local Difficulty: 1.50 // 0.00",
                "Local Difficulty: 2.25 // 0.13",
                "Light: 14 (12 sky, 14 block)",
            ]
        );
    }

    #[test]
    fn performance_facts_match_vanilla() {
        let mut d = Displayer::default();
        gpu_utilization(&mut d, 42.4);
        gpu_utilization(&mut d, 130.0);
        sounds(&mut d, [3, 1], [247, 8], 0.256);
        sound_cache(&mut d, 12, 3 * 1024 * 1024 + 1);
        assert_eq!(
            d.facts_of(Group::Misc),
            [
                "GPU Utilization: 42%",
                "GPU Utilization: 100%",
                "Sounds: 3/247 static + 1/8 streaming",
                "Mood: 25.60%",
                "Sound Cache: 12 buffers, 4 MiB",
            ]
        );
        let mib = 1024 * 1024;
        let memory = ProcessMemory {
            used: 512 * mib,
            allocated: 900 * mib,
            max: 16384 * mib,
        };
        let (_, missed) = crate::lang::scoped(crate::lang::Language::load(&[], "en_us"), || {
            memory_facts(&mut d, memory, 40 * mib as i64);
        });
        assert!(missed.is_empty(), "{missed:?}");
        assert_eq!(
            d.facts_of(Group::Memory),
            [
                "Used:  3% 512/16384MiB",
                "Resident memory (RSS):  5% 900MiB",
            ]
        );
        let status = "Name:\thorizon\nVmRSS:\t  2048 kB\nRssAnon:\t  1024 kB\n";
        assert_eq!(
            ProcessMemory::parse(status, "MemTotal:       8192 kB\n"),
            Some(ProcessMemory {
                used: 1024 * 1024,
                allocated: 2048 * 1024,
                max: 8192 * 1024,
            })
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_memory_lines_show_on_windows() {
        let m = ProcessMemory::read().expect("Windows reports the process's memory");
        assert!(
            0 < m.used && m.used <= m.allocated && m.allocated <= m.max,
            "{m:?}"
        );
        let mut d = Displayer::default();
        MemoryMeter::default().report(&mut d);
        assert_eq!(d.facts_of(Group::Memory).len(), 2);
    }

    #[test]
    fn position_facts_match_vanilla() {
        // The issue's vanilla screenshot (#376).
        let mut d = Displayer::default();
        position(
            &mut d,
            [108.5, 104.0, -51.5],
            -1.0,
            7.1,
            "minecraft:overworld",
            0,
        );
        section_position(&mut d, [108, 104, -52]);
        assert_eq!(
            d.facts_of(Group::Position),
            [
                "XYZ: 108.500 / 104.00000 / -51.500",
                "Block: 108 104 -52",
                "Chunk: 6 6 -4 [6 28 in r.0.-1.mca]",
                "Facing: south (Towards positive Z) (-1.0 / 7.1)",
                "Dimension: minecraft:overworld",
                "Section-Relative: 12 08 12",
            ]
        );
        let mut d = Displayer::default();
        position(
            &mut d,
            [1.0005, 64.0, 0.0],
            450.0,
            0.0,
            "minecraft:the_nether",
            2,
        );
        let facts = d.facts_of(Group::Position);
        assert_eq!(facts[0], "XYZ: 1.001 / 64.00000 / 0.000");
        assert_eq!(facts[3], "Facing: west (Towards negative X) (90.0 / 0.0)");
        assert_eq!(facts[5], "Forced Chunks: 2");
        assert_eq!(refresh_rate_label(165.0), "165");
        assert_eq!(refresh_rate_label(59.94), "59.94");
    }

    #[test]
    fn debug_scale_is_half_the_automatic_scale() {
        // The issue's window: 854x709 at GUI scale 2 draws F3 at scale 1.
        assert_eq!(
            scale([854, 709], 2, 0, false, [427, 355]),
            (0.5, [854, 709])
        );
        // 1920x1080 at GUI scale 4: auto is 4, so F3 is at 2.
        assert_eq!(
            scale([1920, 1080], 4, 0, false, [480, 270]),
            (0.5, [960, 540])
        );
        // A window whose automatic scale is odd: 1280x720 is 3, whose half
        // truncates to 1 (`maxGuiScale / 2`), a third of the GUI scale.
        assert_eq!(
            scale([1280, 720], 3, 0, false, [427, 240]),
            (1.0 / 3.0, [1280, 720])
        );
        // A GUI scale already at or under the debug scale is kept.
        assert_eq!(
            scale([1920, 1080], 2, 0, false, [960, 540]),
            (1.0, [960, 540])
        );
        assert_eq!(
            scale([1920, 1080], 3, -1, false, [640, 360]),
            (1.0, [640, 360])
        );
    }

    #[test]
    fn shader_pass_lines_list_the_costliest_passes_first() {
        assert!(shader_pass_lines(&[]).is_empty());
        let passes: Vec<(String, f32)> = (0..10).map(|i| (format!("p{i}"), i as f32)).collect();
        let lines = shader_pass_lines(&passes);
        assert_eq!(lines[0], "Shader pack GPU: 45.00 ms in 10 passes");
        assert_eq!(lines[1], "p9: 9.00 ms");
        assert_eq!(lines[8], "p2: 2.00 ms");
        assert_eq!(lines[9], "2 more: 1.00 ms");
    }

    #[test]
    fn overlay_and_refresh_labels_round_decimal_midpoints_half_up() {
        assert_eq!(refresh_rate_label(1.005), "1.01");
        assert_eq!(compact_count(1_005), "1.01k");
        assert_eq!(compact_count(10_250), "10.3k");
        assert_eq!(compact_count(102_500), "103k");
    }
}
