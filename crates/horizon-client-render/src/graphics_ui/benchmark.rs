use super::{Group, Item, Page, Row, Sheet, Value, lang};
use std::sync::Arc;

pub(super) const NAME: &str = "Graphics Benchmark";
pub(super) const ABOUT: &str = "Find the render distance and graphics API that suit this computer. Results stay on this computer.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BenchmarkPreset {
    Performance,
    Balanced,
    Quality,
}

impl BenchmarkPreset {
    fn name(self) -> &'static str {
        match self {
            Self::Performance => "Performance",
            Self::Balanced => "Balanced",
            Self::Quality => "Quality",
        }
    }

    fn agent_id(self) -> &'static str {
        match self {
            Self::Performance => "graphics-benchmark-apply-performance",
            Self::Balanced => "graphics-benchmark-apply-balanced",
            Self::Quality => "graphics-benchmark-apply-quality",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BenchmarkAction {
    Quick,
    Thorough,
    Apply(BenchmarkPreset),
    Undo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BenchmarkRow {
    Action(BenchmarkAction),
    Result(usize),
    Status,
    /// A line of text in the presets, or a card's button.
    Note(usize),
}

#[derive(Clone, Debug, Default)]
pub struct BenchmarkView {
    pub status: &'static str,
    /// Percent done while the one-time benchmark world is generating.
    pub progress: Option<u32>,
    pub can_start: bool,
    pub can_undo: bool,
    pub presets: Vec<BenchmarkPresetView>,
    pub results: Vec<BenchmarkResult>,
}

/// Why a preset has the render distance it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BenchmarkReason {
    /// The 1% low holds 60 FPS.
    Holds60,
    /// The 1% low holds 60 FPS and the average holds the display's refresh rate.
    HoldsRefresh { hz: u32 },
    /// The display's refresh rate can't be held on average.
    RefreshUnreachable { hz: u32 },
    /// Even the lowest render distance can't hold 60 FPS.
    FastestBelow60,
}

#[derive(Clone, Debug)]
pub struct BenchmarkPresetView {
    pub preset: BenchmarkPreset,
    pub render_distance: u32,
    pub reason: BenchmarkReason,
    /// Beyond the distances the benchmark measured.
    pub estimated: bool,
    /// What applying changes, from the settings now; empty when they already match.
    pub changes: Vec<BenchmarkChange>,
}

#[derive(Clone, Debug)]
pub struct BenchmarkResult {
    pub api: String,
    pub render_distance: u32,
    pub outcome: BenchmarkOutcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BenchmarkLimit {
    Cpu,
    Gpu,
    Even,
    Unknown,
}

#[derive(Clone, Debug)]
pub enum BenchmarkOutcome {
    Pending,
    Failed(&'static str),
    Measured {
        average: f64,
        average_range: [f64; 2],
        low: f64,
        low_range: [f64; 2],
        stutters: u32,
        limit: BenchmarkLimit,
    },
}

#[derive(Clone, Debug)]
pub struct BenchmarkChange {
    pub setting: &'static str,
    pub before: String,
    pub after: String,
}

/// One plain sentence on what a preset is for.
fn reason(preset: &BenchmarkPresetView) -> String {
    let text = match (preset.reason, preset.preset) {
        (BenchmarkReason::FastestBelow60, _) => lang::get(
            "Even the shortest view can't reach 60 FPS here. This is the smoothest this PC can do.",
        ),
        (BenchmarkReason::HoldsRefresh { hz }, _) => lang::tr(
            "Smooth on your %s Hz screen, and never below 60 FPS.",
            &[&hz.to_string()],
        ),
        (BenchmarkReason::RefreshUnreachable { hz }, _) => lang::tr(
            "Your %s Hz screen is too fast to match, so this is the smoothest setting.",
            &[&hz.to_string()],
        ),
        (BenchmarkReason::Holds60, BenchmarkPreset::Quality) => {
            lang::get("Sees as far as possible while staying above 60 FPS.")
        }
        (BenchmarkReason::Holds60, _) => {
            lang::get("Smoothest play: a short view, always above 60 FPS.")
        }
    };
    if preset.estimated {
        lang::tr("%s Estimated, not measured.", &[&text])
    } else {
        text
    }
}

/// "Vulkan · Render Distance 16".
fn trial_name(result: &BenchmarkResult) -> String {
    lang::tr(
        "%s · Render Distance %s",
        &[&result.api, &result.render_distance.to_string()],
    )
}

/// What a card says in a few words under its distance.
fn tag(preset: &BenchmarkPresetView) -> String {
    match (preset.reason, preset.preset) {
        (BenchmarkReason::FastestBelow60, _) => lang::get("Fastest possible"),
        (BenchmarkReason::RefreshUnreachable { .. }, _) => lang::get("Same as Performance"),
        (BenchmarkReason::HoldsRefresh { hz }, _) => {
            lang::tr("Smooth at %s Hz", &[&hz.to_string()])
        }
        (BenchmarkReason::Holds60, BenchmarkPreset::Quality) => lang::get("Sees the furthest"),
        (BenchmarkReason::Holds60, _) => lang::get("Smoothest play"),
    }
}

const GREEN: u32 = crate::menu_style::hud_colour(0x55ff55, 255);
const ORANGE: u32 = crate::menu_style::hud_colour(0xffaa00, 255);
const RED: u32 = crate::menu_style::hud_colour(0xff5555, 255);

/// Green where 60 FPS holds, orange where it plays but dips, red where it doesn't.
fn fps_colour(low: f64) -> u32 {
    if low >= 60.0 {
        GREEN
    } else if low >= 30.0 {
        ORANGE
    } else {
        RED
    }
}

fn preset_colour(reason: BenchmarkReason) -> u32 {
    match reason {
        BenchmarkReason::Holds60 | BenchmarkReason::HoldsRefresh { .. } => GREEN,
        BenchmarkReason::RefreshUnreachable { .. } => ORANGE,
        BenchmarkReason::FastestBelow60 => RED,
    }
}

fn range(fps: f64, range: [f64; 2]) -> String {
    if (range[1] - range[0]).abs() < 0.5 {
        format!("{fps:.0}")
    } else {
        format!("{fps:.0} ({:.0}–{:.0})", range[0], range[1])
    }
}

pub(super) fn sheet(view: &Arc<BenchmarkView>) -> Sheet<Page, Item> {
    use BenchmarkAction::*;
    let action = |which, name: String, help: String, id, live| {
        let mut row = Row::new(
            Item::Benchmark(BenchmarkRow::Action(which)),
            name,
            Value::Press,
        )
        .about(help)
        .live(live);
        row.agent_id = Some(id);
        row
    };
    let status = match view.progress {
        Some(percent) => lang::tr(
            "%s (%s%%)",
            &[&lang::get(view.status), &percent.to_string()],
        ),
        None => lang::get(view.status),
    };
    let controls = vec![
        Row::new(
            Item::Benchmark(BenchmarkRow::Status),
            lang::get("Benchmark status"),
            Value::Read(status),
        ),
        action(
            Quick,
            lang::get("Find my best settings"),
            lang::get("A short check of a few render distances and each graphics API."),
            "graphics-benchmark-quick",
            view.can_start,
        ),
        action(
            Thorough,
            lang::get("Run thorough benchmark"),
            lang::get(
                "Measures more render distances up to 64 and repeats each measurement. This takes several minutes.",
            ),
            "graphics-benchmark-thorough",
            view.can_start,
        ),
        action(
            Undo,
            lang::get("Undo benchmark settings"),
            lang::get("Restore the settings from before the last preset was applied."),
            "graphics-benchmark-undo",
            view.can_undo,
        ),
    ];
    let mut groups = Vec::new();
    // Three cards side by side: the button, the distance, and a few words on what it is for.
    let mut presets = Vec::new();
    let count = view.presets.len();
    let on_line = |presets: &mut Vec<Row<Item>>, line: Vec<Row<Item>>| {
        presets.extend(
            line.into_iter()
                .enumerate()
                .map(|(i, row)| row.slot(i, count)),
        );
    };
    let (mut buttons, mut distances, mut tags) = (Vec::new(), Vec::new(), Vec::new());
    for (i, preset) in view.presets.iter().enumerate() {
        let tint = preset_colour(preset.reason);
        let changes = if preset.changes.is_empty() {
            lang::get("These are already your settings.")
        } else {
            let list: Vec<String> = preset
                .changes
                .iter()
                .map(|c| lang::tr("%s: %s → %s", &[&lang::get(c.setting), &c.before, &c.after]))
                .collect();
            lang::tr(
                "Changes only %s. A different graphics API takes effect the next time you start Horizon.",
                &[&list.join(", ")],
            )
        };
        buttons.push(
            action(
                Apply(preset.preset),
                lang::get(preset.preset.name()),
                format!("{} {changes}", reason(preset)),
                preset.preset.agent_id(),
                view.can_start && !preset.changes.is_empty(),
            )
            .tint(tint),
        );
        let distance = preset.render_distance.to_string();
        let shown = if preset.estimated {
            lang::tr("%s chunks (est.)", &[&distance])
        } else {
            lang::tr("%s chunks", &[&distance])
        };
        let note = |text: String, tint| {
            let mut row =
                Row::new(Item::Benchmark(BenchmarkRow::Note(i)), text, Value::Note).live(false);
            row.tint = tint;
            row
        };
        distances.push(note(shown, Some(tint)));
        tags.push(note(tag(preset), None));
    }
    if count > 0 {
        presets.push(
            Row::new(
                Item::Benchmark(BenchmarkRow::Note(usize::MAX)),
                lang::get("Pick one. A longer view shows more world but is harder on your PC."),
                Value::Note,
            )
            .live(false),
        );
        on_line(&mut presets, buttons);
        on_line(&mut presets, distances);
        on_line(&mut presets, tags);
    }
    let mut results = Vec::new();
    for (i, result) in view.results.iter().enumerate() {
        let (value, tint, details) = match &result.outcome {
            BenchmarkOutcome::Pending => (lang::get("Measuring…"), None, String::new()),
            BenchmarkOutcome::Failed(reason) => (lang::get(reason), Some(RED), String::new()),
            BenchmarkOutcome::Measured {
                average,
                average_range,
                low,
                low_range,
                stutters,
                limit,
            } => {
                let limit = match limit {
                    BenchmarkLimit::Cpu => lang::get("Held back by the processor."),
                    BenchmarkLimit::Gpu => lang::get("Held back by the graphics card."),
                    BenchmarkLimit::Even => {
                        lang::get("Processor and graphics card are evenly loaded.")
                    }
                    BenchmarkLimit::Unknown => String::new(),
                };
                let stutters = if *stutters == 0 {
                    lang::get("No stutters.")
                } else {
                    lang::tr("%s stutters.", &[&stutters.to_string()])
                };
                let details = [
                    lang::tr(
                        "Average %s FPS; the slowest 1%% of frames run at %s FPS.",
                        &[&range(*average, *average_range), &range(*low, *low_range)],
                    ),
                    stutters,
                    limit,
                ]
                .join(" ");
                (
                    lang::tr(
                        "%s FPS | %s 1%% FPS",
                        &[&format!("{average:.0}"), &format!("{low:.0}")],
                    ),
                    Some(fps_colour(*low)),
                    details,
                )
            }
        };
        let mut row = Row::new(
            Item::Benchmark(BenchmarkRow::Result(i)),
            trial_name(result),
            Value::Read(value),
        )
        .about(details);
        row.tint = tint;
        results.push(row);
    }
    groups.push(Group {
        name: "Benchmark controls",
        rows: controls,
    });
    if !presets.is_empty() {
        groups.push(Group {
            name: "Recommended settings",
            rows: presets,
        });
    }
    if !results.is_empty() {
        groups.push(Group {
            name: "How each test went",
            rows: results,
        });
    }
    Sheet {
        id: Page::Benchmark,
        name: lang::get(NAME),
        about: lang::get(ABOUT),
        warning: None,
        groups,
        listed: true,
        heading: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(preset: BenchmarkPreset, changes: usize) -> BenchmarkPresetView {
        BenchmarkPresetView {
            preset,
            render_distance: 40,
            reason: BenchmarkReason::Holds60,
            estimated: false,
            changes: (0..changes)
                .map(|_| BenchmarkChange {
                    setting: "Render Distance",
                    before: "12".into(),
                    after: "40".into(),
                })
                .collect(),
        }
    }

    fn rows(sheet: &Sheet<Page, Item>) -> Vec<&Row<Item>> {
        sheet.groups.iter().flat_map(|g| &g.rows).collect()
    }

    #[test]
    fn the_presets_sit_side_by_side_and_only_one_that_changes_something_is_live() {
        let view = Arc::new(BenchmarkView {
            can_start: true,
            presets: vec![
                preset(BenchmarkPreset::Performance, 1),
                preset(BenchmarkPreset::Balanced, 0),
                preset(BenchmarkPreset::Quality, 1),
            ],
            ..BenchmarkView::default()
        });
        let sheet = sheet(&view);
        let find = |p| {
            *rows(&sheet)
                .iter()
                .find(|r| r.id == Item::Benchmark(BenchmarkRow::Action(BenchmarkAction::Apply(p))))
                .unwrap()
        };
        let (performance, balanced, quality) = (
            find(BenchmarkPreset::Performance),
            find(BenchmarkPreset::Balanced),
            find(BenchmarkPreset::Quality),
        );
        assert_eq!(
            [performance.slot, balanced.slot, quality.slot],
            [Some((0, 3)), Some((1, 3)), Some((2, 3))]
        );
        assert_eq!(
            [performance.live, balanced.live, quality.live],
            [true, false, true]
        );
    }

    #[test]
    fn a_trial_is_one_coloured_row_with_its_details_on_hover() {
        let view = Arc::new(BenchmarkView {
            results: vec![BenchmarkResult {
                api: "DirectX 12".into(),
                render_distance: 16,
                outcome: BenchmarkOutcome::Measured {
                    average: 92.0,
                    average_range: [88.0, 95.0],
                    low: 61.0,
                    low_range: [58.0, 63.0],
                    stutters: 3,
                    limit: BenchmarkLimit::Gpu,
                },
            }],
            ..BenchmarkView::default()
        });
        let sheet = sheet(&view);
        let trial = rows(&sheet).into_iter().last().unwrap();
        assert_eq!(trial.name, "DirectX 12 · Render Distance 16");
        assert_eq!(trial.value, Value::Read("92 FPS | 61 1% FPS".into()));
        assert_eq!(trial.tint, Some(GREEN));
        assert!(trial.about.contains("88–95") && trial.about.contains("graphics card"));
    }
}
